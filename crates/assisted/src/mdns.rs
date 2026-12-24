//! mDNS on the LAN: a host announces its waiting invitation, and a helper
//! listens (ADR 0023, "Transport" and requirements 6, 9, 13 and 14).
//!
//! The tests of this module use a stand-in for the mDNS crate or read its
//! settings. They do not show what reaches a network.

use iroh::address_lookup::{AddrFilter, AddressLookup, UserData};
use iroh::{Endpoint, SecretKey};
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup, MdnsAddressLookupBuilder};
use n0_future::{Stream, StreamExt};

use crate::discovery::{FoundHost, HostList, Subnet};
use crate::wire::RunError;

/// Our own mDNS service, `_tuna-assist._udp.local.`, never the crate's
/// default.
pub const SERVICE_NAME: &str = "tuna-assist";

/// An invitation identifier as announced: 32 lower-case hex digits.
fn user_data(invitation: [u8; 16]) -> UserData {
    format!("{:032x}", u128::from_be_bytes(invitation))
        .parse()
        .expect("32 bytes are within the limit")
}

/// Reads exactly what [`user_data`] writes. Anyone on the LAN can send this
/// text, so nothing else is accepted.
pub(crate) fn parse_invitation(text: &str) -> Option<[u8; 16]> {
    let digits = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    if text.len() != 32 || !text.bytes().all(digits) {
        return None;
    }
    u128::from_str_radix(text, 16).ok().map(u128::to_be_bytes)
}

fn host_lookup() -> MdnsAddressLookupBuilder {
    MdnsAddressLookup::builder()
        .service_name(SERVICE_NAME)
        .addr_filter(AddrFilter::ip_only())
}

fn helper_lookup() -> MdnsAddressLookupBuilder {
    MdnsAddressLookup::builder()
        .service_name(SERVICE_NAME)
        .advertise(false)
}

/// An invitation being announced. Dropping it stops that.
pub(crate) struct Announcing {
    endpoint: Endpoint,
}

impl Drop for Announcing {
    fn drop(&mut self) {
        // The endpoint holds the only handle on the lookup, and the lookup
        // stops when its last handle goes. A closed endpoint has dropped it.
        if let Ok(lookups) = self.endpoint.address_lookup() {
            lookups.clear();
        }
    }
}

/// Announces `invitation` on the LAN under `endpoint`'s key.
pub(crate) fn announce(endpoint: &Endpoint, invitation: [u8; 16]) -> Result<Announcing, RunError> {
    let lookup = host_lookup()
        .build(endpoint.id())
        .map_err(|error| RunError::Endpoint(error.to_string()))?;
    publish_through(endpoint, invitation, lookup)
}

fn publish_through(
    endpoint: &Endpoint,
    invitation: [u8; 16],
    lookup: impl AddressLookup + 'static,
) -> Result<Announcing, RunError> {
    let lookups = endpoint
        .address_lookup()
        .map_err(|error| RunError::Endpoint(error.to_string()))?;
    // Before the lookup is added, so that nothing is published without it.
    endpoint.set_user_data_for_address_lookup(Some(user_data(invitation)));
    lookups.add(lookup);
    Ok(Announcing {
        endpoint: endpoint.clone(),
    })
}

/// A helper's view of the invitations waiting on its LAN, while the person
/// looks for one. It announces nothing, and it never pairs: the person chooses
/// a host and types the code (ADR 0023, requirement 9).
///
/// The lookup belongs to no endpoint, so iroh cannot use its unfiltered
/// addresses (requirement 13). [`pair`](crate::pair) gets only those a
/// [`HostList`] kept.
pub struct LanBrowser {
    _lookup: MdnsAddressLookup,
    events: Box<dyn Stream<Item = DiscoveryEvent> + Send + Unpin>,
    list: HostList,
}

impl LanBrowser {
    /// Starts to listen. `subnets` are those of this machine's interfaces,
    /// which the caller reads. It must be called inside a tokio runtime.
    pub async fn start(subnets: Vec<Subnet>) -> Result<Self, RunError> {
        // A key of its own, used for nothing else: the crate wants one to
        // tell its own announcements from others.
        let lookup = helper_lookup()
            .build(SecretKey::generate().public())
            .map_err(|error| RunError::Endpoint(error.to_string()))?;
        let events = Box::new(lookup.subscribe().await);
        Ok(Self {
            _lookup: lookup,
            events,
            list: HostList::new(subnets),
        })
    }

    pub fn hosts(&self) -> &[FoundHost] {
        self.list.hosts()
    }

    /// Waits until the list changes, and returns it. `None` means that
    /// discovery has stopped.
    ///
    /// Call it for as long as the list is shown: the mDNS crate drops events,
    /// removals too, when they are not read.
    pub async fn changed(&mut self) -> Option<&[FoundHost]> {
        loop {
            let event = self.events.next().await?;
            if self.list.apply(&event) {
                return Some(self.list.hosts());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use iroh::address_lookup::EndpointData;

    use super::*;
    use crate::wire;

    #[test]
    fn the_invitation_identifier_is_announced_as_hex_and_read_strictly() {
        let mut id = [0; 16];
        id[1] = 0x0f;
        id[15] = 0xa0;
        let text = user_data(id);
        assert_eq!(text.as_ref(), "000f00000000000000000000000000a0");
        assert_eq!(parse_invitation(text.as_ref()), Some(id));
        for bad in ["", "0f", &"A".repeat(32), &"a".repeat(31), &"a".repeat(33)] {
            assert_eq!(parse_invitation(bad), None, "{bad}");
        }
        assert_eq!(parse_invitation(&format!("+{}", "a".repeat(31))), None);
    }

    #[test]
    fn both_sides_use_our_service_name_and_only_the_host_advertises() {
        assert_ne!(SERVICE_NAME, "irohv1");
        // The builder has no getters; its debug output names every setting.
        for (builder, advertise) in [(host_lookup(), true), (helper_lookup(), false)] {
            let settings = format!("{builder:?}");
            assert!(
                settings.contains("service_name: \"tuna-assist\""),
                "{settings}"
            );
            assert!(
                settings.contains(&format!("advertise: {advertise}")),
                "{settings}"
            );
        }
    }

    /// Keeps what an endpoint publishes, in place of the mDNS crate.
    #[derive(Debug, Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<EndpointData>>>);

    impl AddressLookup for Recorder {
        fn publish(&self, data: &EndpointData) {
            self.0.lock().unwrap().push(data.clone());
        }
    }

    #[tokio::test]
    async fn an_announcement_holds_the_identifier_and_addresses_and_ends_when_dropped() {
        let loopback = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let endpoint = wire::endpoint(Some(loopback), Vec::new()).await.unwrap();
        let recorder = Recorder::default();
        let announcing = publish_through(&endpoint, [7; 16], recorder.clone()).unwrap();
        // The endpoint finds its addresses on its own time.
        let published = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let last = recorder.0.lock().unwrap().last().cloned();
                match last {
                    Some(data) if data.ip_addrs().next().is_some() => break data,
                    _ => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            }
        })
        .await
        .unwrap();
        for data in recorder.0.lock().unwrap().iter() {
            assert_eq!(data.user_data(), Some(&user_data([7; 16])));
            assert_eq!(data.relay_urls().count(), 0);
        }
        assert_eq!(
            published.ip_addrs().copied().collect::<Vec<_>>(),
            endpoint.bound_sockets()
        );

        assert_eq!(Arc::strong_count(&recorder.0), 2);
        drop(announcing);
        assert!(endpoint.address_lookup().unwrap().is_empty());
        assert_eq!(Arc::strong_count(&recorder.0), 1, "the lookup is dropped");
        endpoint.close().await;
    }

    /// Needs multicast on this machine, which CI is not relied on to have.
    #[tokio::test]
    #[ignore = "needs multicast; run with --ignored"]
    async fn a_helper_hears_a_host_announce_and_stop() {
        let endpoint = wire::endpoint(None, Vec::new()).await.unwrap();
        // Whatever subnet each of the host's own addresses is on.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let subnets: Vec<Subnet> = endpoint
            .addr()
            .ip_addrs()
            .map(|a| Subnet::new(a.ip(), if a.is_ipv4() { 32 } else { 128 }))
            .collect();
        let mut browser = LanBrowser::start(subnets).await.unwrap();
        let announcing = announce(&endpoint, [7; 16]).unwrap();
        let wait = Duration::from_secs(60);
        let hosts = tokio::time::timeout(wait, browser.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(hosts[0].invitation(), [7; 16]);
        assert_eq!(hosts[0].endpoint_key(), *endpoint.id().as_bytes());
        drop(announcing);
        tokio::time::timeout(wait, async {
            while !browser.changed().await.unwrap().is_empty() {}
        })
        .await
        .unwrap();
        endpoint.close().await;
    }
}
