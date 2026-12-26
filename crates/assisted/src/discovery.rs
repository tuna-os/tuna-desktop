//! What a helper believes of the announcements on its LAN. Anyone can send
//! one, with any address or relay URL in it (ADR 0023, requirements 13
//! and 14). Nothing here touches the network: [`LanBrowser`](crate::LanBrowser)
//! feeds it the mDNS events.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use iroh::EndpointAddr;
use iroh_mdns_address_lookup::DiscoveryEvent;
use sha2::{Digest, Sha256};

use crate::mdns::parse_invitation;

/// How many waiting hosts a helper lists. Later ones wait for a place.
pub const MAX_HOSTS: usize = 16;
/// How many announcements are remembered, listed or not. Further ones are
/// ignored.
const MAX_HEARD: usize = 64;
/// How many addresses are kept for one host.
pub const MAX_ADDRESSES: usize = 8;

/// A subnet one of this machine's interfaces is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subnet {
    address: IpAddr,
    prefix: u8,
}

impl Subnet {
    pub fn new(address: IpAddr, prefix: u8) -> Self {
        Self { address, prefix }
    }

    pub(crate) fn address(&self) -> IpAddr {
        self.address
    }

    pub(crate) fn prefix(&self) -> u8 {
        self.prefix
    }

    /// A prefix of 0, or one too long for the address, contains nothing.
    pub(crate) fn contains(&self, other: IpAddr) -> bool {
        let (own, other, width) = match (self.address, other) {
            (IpAddr::V4(own), IpAddr::V4(other)) => {
                (u128::from(own.to_bits()), u128::from(other.to_bits()), 32)
            }
            (IpAddr::V6(own), IpAddr::V6(other)) => (own.to_bits(), other.to_bits(), 128),
            _ => return false,
        };
        if self.prefix == 0 || self.prefix > width {
            return false;
        }
        let host_bits = u32::from(width - self.prefix);
        if (own ^ other) >> host_bits != 0 {
            return false;
        }
        // An IPv4 subnet's last address is its broadcast address.
        let broadcast = width == 32 && host_bits > 1 && other.trailing_ones() >= host_bits;
        !broadcast
    }
}

/// The announced addresses that are on a local subnet. Relay URLs, IPv6
/// link-local addresses and every other address are dropped.
pub fn local_addresses(announced: &EndpointAddr, subnets: &[Subnet]) -> Vec<SocketAddr> {
    let mut kept = Vec::new();
    for address in announced.ip_addrs() {
        // An IPv4-mapped IPv6 address is judged, and dialled, as IPv4.
        let ip = address.ip().to_canonical();
        let usable = address.port() != 0
            && !ip.is_unspecified()
            && !ip.is_multicast()
            && ip != IpAddr::V4(Ipv4Addr::BROADCAST)
            // It cannot be dialled without the interface it is on, which
            // neither an announcement nor a `Subnet` says.
            && !matches!(ip, IpAddr::V6(v6) if v6.is_unicast_link_local())
            && subnets.iter().any(|subnet| subnet.contains(ip));
        let address = SocketAddr::new(ip, address.port());
        if usable && !kept.contains(&address) {
            kept.push(address);
        }
    }
    kept
}

/// The short label both screens show to tell waiting invitations apart:
/// `XXXX-XXXX`. It is neither a secret nor proof of the host.
pub fn label(invitation: [u8; 16], endpoint_key: [u8; 32]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let digest = Sha256::new()
        .chain_update(b"org.tunaos.assist.label.v1\n")
        .chain_update(invitation)
        .chain_update(endpoint_key)
        .finalize();
    let mut text: String = digest
        .iter()
        .take(8)
        .map(|byte| char::from(ALPHABET[usize::from(byte % 32)]))
        .collect();
    text.insert(4, '-');
    text
}

/// A waiting host with at least one local address. Only a [`HostList`] makes
/// one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundHost {
    invitation: [u8; 16],
    endpoint_key: [u8; 32],
    addresses: Vec<SocketAddr>,
    contested: bool,
}

impl FoundHost {
    pub fn invitation(&self) -> [u8; 16] {
        self.invitation
    }

    pub fn endpoint_key(&self) -> [u8; 32] {
        self.endpoint_key
    }

    pub fn addresses(&self) -> &[SocketAddr] {
        &self.addresses
    }

    pub fn label(&self) -> String {
        label(self.invitation, self.endpoint_key)
    }

    /// This invitation identifier was announced with two endpoint keys, so
    /// someone copied it. Warn the person; do not choose for them.
    pub fn is_contested(&self) -> bool {
        self.contested
    }
}

/// The hosts announced on the LAN, filtered and capped, in the order first
/// seen.
///
/// Once an identifier is seen with two endpoint keys, each host announcing it
/// stays warned about until it leaves, even if the other leaves first.
#[derive(Debug, Default)]
pub struct HostList {
    subnets: Vec<Subnet>,
    /// The first [`MAX_HOSTS`] are listed. The rest still count as copies of
    /// an identifier, and move up when a listed one leaves.
    heard: Vec<FoundHost>,
}

impl HostList {
    pub fn new(subnets: Vec<Subnet>) -> Self {
        Self {
            subnets,
            heard: Vec::new(),
        }
    }

    pub fn hosts(&self) -> &[FoundHost] {
        &self.heard[..self.heard.len().min(MAX_HOSTS)]
    }

    /// Records one mDNS event, and says whether the list changed.
    ///
    /// A discovery carries everything its endpoint key announces now, so it
    /// replaces what was heard from that key before. One with no readable
    /// invitation identifier or no local address removes the host. Relay URLs
    /// are never read.
    pub fn apply(&mut self, event: &DiscoveryEvent) -> bool {
        let before = self.hosts().to_vec();
        match event {
            DiscoveryEvent::Discovered { endpoint_info, .. } => {
                let key = *endpoint_info.endpoint_id.as_bytes();
                let announced = endpoint_info.to_endpoint_addr();
                let addresses = local_addresses(&announced, &self.subnets);
                let invitation = endpoint_info
                    .user_data()
                    .and_then(|data| parse_invitation(data.as_ref()))
                    .filter(|_| !addresses.is_empty());
                let known = self
                    .heard
                    .iter_mut()
                    .find(|h| h.endpoint_key == key && Some(h.invitation) == invitation);
                if let Some(host) = known {
                    // In place, so that it keeps its position.
                    host.addresses = addresses.into_iter().take(MAX_ADDRESSES).collect();
                } else {
                    self.remove(key);
                    if let Some(invitation) = invitation {
                        self.add(invitation, &announced);
                    }
                }
            }
            DiscoveryEvent::Expired { endpoint_id } => self.remove(*endpoint_id.as_bytes()),
            // The enum is non-exhaustive: an event we do not know changes
            // nothing.
            _ => {}
        }
        self.hosts() != before
    }

    fn remove(&mut self, endpoint_key: [u8; 32]) {
        self.heard.retain(|host| host.endpoint_key != endpoint_key);
    }

    /// Records an announcement of `invitation` by the endpoint in `announced`.
    pub fn add(&mut self, invitation: [u8; 16], announced: &EndpointAddr) {
        let addresses = local_addresses(announced, &self.subnets);
        if addresses.is_empty() {
            return;
        }
        let endpoint_key = *announced.id.as_bytes();
        // Before the cap: a full list must not hide a copied identifier.
        let mut contested = false;
        for host in &mut self.heard {
            if host.invitation == invitation && host.endpoint_key != endpoint_key {
                host.contested = true;
                contested = true;
            }
        }
        let known = self
            .heard
            .iter_mut()
            .find(|h| h.invitation == invitation && h.endpoint_key == endpoint_key);
        if let Some(host) = known {
            for address in addresses {
                if host.addresses.len() < MAX_ADDRESSES && !host.addresses.contains(&address) {
                    host.addresses.push(address);
                }
            }
        } else if self.heard.len() < MAX_HEARD {
            self.heard.push(FoundHost {
                invitation,
                endpoint_key,
                addresses: addresses.into_iter().take(MAX_ADDRESSES).collect(),
                contested,
            });
        }
    }
}
