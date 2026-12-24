//! What a helper believes of the announcements on its LAN. Anyone can send
//! one, with any address or relay URL in it (ADR 0023, requirements 13
//! and 14). These are pure functions: the mDNS events come in step 3b.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use iroh::EndpointAddr;
use sha2::{Digest, Sha256};

/// How many waiting hosts a helper lists. Later ones are ignored.
pub const MAX_HOSTS: usize = 16;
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

    /// A prefix of 0, or one too long for the address, contains nothing.
    fn contains(&self, other: IpAddr) -> bool {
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

/// The announced addresses that are on a local subnet. Relay URLs and every
/// other address are dropped.
pub fn local_addresses(announced: &EndpointAddr, subnets: &[Subnet]) -> Vec<SocketAddr> {
    let mut kept = Vec::new();
    for address in announced.ip_addrs() {
        // An IPv4-mapped IPv6 address is judged, and dialled, as IPv4.
        let ip = address.ip().to_canonical();
        let usable = address.port() != 0
            && !ip.is_unspecified()
            && !ip.is_multicast()
            && ip != IpAddr::V4(Ipv4Addr::BROADCAST)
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
#[derive(Debug, Default)]
pub struct HostList {
    subnets: Vec<Subnet>,
    hosts: Vec<FoundHost>,
}

impl HostList {
    pub fn new(subnets: Vec<Subnet>) -> Self {
        Self {
            subnets,
            hosts: Vec::new(),
        }
    }

    pub fn hosts(&self) -> &[FoundHost] {
        &self.hosts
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
        for host in &mut self.hosts {
            if host.invitation == invitation && host.endpoint_key != endpoint_key {
                host.contested = true;
                contested = true;
            }
        }
        let known = self
            .hosts
            .iter_mut()
            .find(|h| h.invitation == invitation && h.endpoint_key == endpoint_key);
        if let Some(host) = known {
            for address in addresses {
                if host.addresses.len() < MAX_ADDRESSES && !host.addresses.contains(&address) {
                    host.addresses.push(address);
                }
            }
        } else if self.hosts.len() < MAX_HOSTS {
            self.hosts.push(FoundHost {
                invitation,
                endpoint_key,
                addresses: addresses.into_iter().take(MAX_ADDRESSES).collect(),
                contested,
            });
        }
    }
}
