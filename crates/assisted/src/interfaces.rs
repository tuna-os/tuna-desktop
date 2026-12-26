//! Which of this machine's addresses the service listens on, and whose
//! subnets it takes to be local.

use std::net::IpAddr;
use std::path::Path;

use crate::discovery::{Subnet, MAX_ADDRESSES};

// Linux's interface flags, `IFF_*` in `<net/if.h>`.
const UP: u32 = 0x1;
const BROADCAST: u32 = 0x2;
const LOOPBACK: u32 = 0x8;
const POINT_TO_POINT: u32 = 0x10;
const RUNNING: u32 = 0x40;
const NO_ARP: u32 = 0x80;

/// The local-network subnets of this machine's interfaces, at most
/// [`MAX_ADDRESSES`]: a helper keeps no more. See [`share`] for which.
pub(crate) fn lan_subnets() -> Vec<Subnet> {
    let interfaces = netdev::get_interfaces()
        .iter()
        .map(|interface| {
            // Only TUN and TAP devices have this file. A TAP device has the
            // flags of an Ethernet card, but is usually a tunnel.
            let tun = Path::new("/sys/class/net")
                .join(&interface.name)
                .join("tun_flags")
                .exists();
            let v4 = interface.ipv4.iter();
            let v6 = interface.ipv6.iter();
            let addresses: Vec<(IpAddr, u8)> = v4
                .map(|net| (net.addr().into(), net.prefix_len()))
                .chain(v6.map(|net| (net.addr().into(), net.prefix_len())))
                .collect();
            usable(interface.flags, tun, &addresses)
        })
        .collect();
    share(interfaces)
}

/// At most [`MAX_ADDRESSES`] of each interface's subnets: one of every
/// interface first, so that one with many addresses cannot leave another out,
/// then the rest. IPv4 comes first in both rounds.
fn share(mut interfaces: Vec<Vec<Subnet>>) -> Vec<Subnet> {
    let v6 = |subnet: &Subnet| subnet.address().is_ipv6();
    for subnets in &mut interfaces {
        // Stable: the order within a family is kept.
        subnets.sort_by_key(v6);
    }
    let firsts = interfaces.iter().filter_map(|s| s.first());
    let mut rest: Vec<_> = interfaces.iter().flat_map(|s| s.iter().skip(1)).collect();
    rest.sort_by_key(|subnet| v6(subnet));
    firsts.chain(rest).take(MAX_ADDRESSES).copied().collect()
}

/// The subnets of one interface that may be listened on. The interface must
/// be up and connected to a broadcast network with ARP, so neither loopback
/// nor point-to-point, and no tunnel.
fn usable(flags: u32, tun: bool, addresses: &[(IpAddr, u8)]) -> Vec<Subnet> {
    let needed = UP | RUNNING | BROADCAST;
    let refused = LOOPBACK | POINT_TO_POINT | NO_ARP;
    if tun || flags & needed != needed || flags & refused != 0 {
        return Vec::new();
    }
    addresses
        .iter()
        .filter(|&&(address, prefix)| prefix != 0 && is_local(address))
        .map(|&(address, prefix)| Subnet::new(address, prefix))
        .collect()
}

/// Whether an address cannot be reached from beyond the local network:
/// private or link-local IPv4, or unique local IPv6. An IPv6 link-local
/// address is left out, because an announcement cannot say which interface it
/// is on.
fn is_local(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => address.is_private() || address.is_link_local(),
        IpAddr::V6(address) => address.is_unique_local(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ETHERNET: u32 = UP | RUNNING | BROADCAST;

    fn address(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn only_connected_broadcast_interfaces_that_are_no_tunnel_are_listened_on() {
        let own = [(address("192.168.1.2"), 24)];
        assert_eq!(
            usable(ETHERNET, false, &own),
            [Subnet::new(own[0].0, own[0].1)]
        );
        assert_eq!(usable(ETHERNET, true, &own), [], "a TUN or TAP device");
        for missing in [UP, RUNNING, BROADCAST] {
            assert_eq!(usable(ETHERNET & !missing, false, &own), [], "{missing:#x}");
        }
        for extra in [LOOPBACK, POINT_TO_POINT, NO_ARP] {
            assert_eq!(usable(ETHERNET | extra, false, &own), [], "{extra:#x}");
        }
    }

    #[test]
    fn only_local_network_addresses_are_listened_on() {
        let local = [
            "10.1.2.3",
            "172.16.0.9",
            "192.168.1.2",
            "169.254.3.4",
            "fd00::2",
        ];
        for text in local {
            let found = usable(ETHERNET, false, &[(address(text), 16)]);
            assert_eq!(found.len(), 1, "{text}");
        }
        let other = [
            "0.0.0.0",
            "127.0.0.1",
            "8.8.8.8",
            "100.64.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fe80::1",
            "2001:db8::1",
            "::ffff:192.168.1.2",
        ];
        for text in other {
            let found = usable(ETHERNET, false, &[(address(text), 16)]);
            assert_eq!(found, [], "{text}");
        }
        let boundless = [(address("192.168.1.2"), 0)];
        assert_eq!(usable(ETHERNET, false, &boundless), []);
    }

    fn subnets(addresses: &[&str]) -> Vec<Subnet> {
        let subnet = |text: &&str| Subnet::new(address(text), 24);
        addresses.iter().map(subnet).collect()
    }

    #[test]
    fn every_interface_gets_a_place_before_any_gets_a_second() {
        let crowded: Vec<_> = (1..=9).map(|n| format!("10.0.{n}.1")).collect();
        let crowded: Vec<_> = crowded.iter().map(String::as_str).collect();
        let interfaces = vec![
            subnets(&crowded),
            subnets(&["fd00::1", "192.168.1.2"]),
            subnets(&["fd00::2"]),
        ];
        let shared = share(interfaces);
        assert_eq!(shared.len(), MAX_ADDRESSES);
        // One each, IPv4 first, then the rest.
        let first = subnets(&["10.0.1.1", "192.168.1.2", "fd00::2", "10.0.2.1"]);
        assert_eq!(shared[..4], first);
    }

    #[test]
    fn places_left_over_go_to_ipv4_first() {
        let interfaces = vec![
            subnets(&["10.0.0.1", "fd00::1"]),
            Vec::new(),
            subnets(&["192.168.1.2", "192.168.2.2"]),
        ];
        let expected = subnets(&["10.0.0.1", "192.168.1.2", "192.168.2.2", "fd00::1"]);
        assert_eq!(share(interfaces), expected);
    }
}
