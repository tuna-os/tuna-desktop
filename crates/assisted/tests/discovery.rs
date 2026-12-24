//! What a helper believes of the announcements on its LAN (ADR 0023,
//! requirements 13 and 14).

use std::net::{IpAddr, SocketAddr};

use iroh::{EndpointAddr, RelayUrl, SecretKey, TransportAddr};
use tuna_assisted::{label, local_addresses, HostList, Subnet, MAX_ADDRESSES, MAX_HOSTS};

fn subnets() -> Vec<Subnet> {
    vec![
        Subnet::new("192.168.1.20".parse().unwrap(), 24),
        Subnet::new("fe80::1".parse().unwrap(), 64),
    ]
}

fn socket(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

fn host(seed: u8, addresses: &[&str]) -> EndpointAddr {
    EndpointAddr::from_parts(
        SecretKey::from_bytes(&[seed; 32]).public(),
        addresses.iter().map(|a| TransportAddr::Ip(socket(a))),
    )
}

#[test]
fn relay_urls_and_addresses_outside_the_local_subnets_are_dropped() {
    let mut announced = host(
        1,
        &[
            "192.168.1.9:4000",
            "192.168.2.9:4000",
            "203.0.113.5:4000",
            "127.0.0.1:4000",
            "[fe80::9]:4000",
            "[2001:db8::9]:4000",
            "[::ffff:192.168.1.10]:4000",
            "[::ffff:203.0.113.5]:4000",
            "192.168.1.255:4000",
            "192.168.1.11:0",
        ],
    );
    let relay: RelayUrl = "https://relay.example.org".parse().unwrap();
    announced.addrs.insert(TransportAddr::Relay(relay));
    let mut kept = local_addresses(&announced, &subnets());
    kept.sort_unstable();
    assert_eq!(
        kept,
        [
            socket("192.168.1.9:4000"),
            socket("192.168.1.10:4000"),
            socket("[fe80::9]:4000"),
        ]
    );
}

#[test]
fn an_empty_or_boundless_subnet_admits_nothing() {
    let announced = host(1, &["192.168.1.9:4000", "203.0.113.5:4000"]);
    assert!(local_addresses(&announced, &[]).is_empty());
    let everything = Subnet::new(IpAddr::from([0, 0, 0, 0]), 0);
    assert!(local_addresses(&announced, &[everything]).is_empty());
}

#[test]
fn the_hosts_and_their_addresses_are_capped() {
    let mut list = HostList::new(subnets());
    let many: Vec<String> = (1..=40).map(|n| format!("192.168.1.{n}:4000")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    for seed in 0..u8::try_from(MAX_HOSTS + 5).unwrap() {
        list.add([seed; 16], &host(seed, &many));
    }
    assert_eq!(list.hosts().len(), MAX_HOSTS);
    assert!(list
        .hosts()
        .iter()
        .all(|h| h.addresses().len() == MAX_ADDRESSES));
}

#[test]
fn a_host_with_no_local_address_is_not_listed() {
    let mut list = HostList::new(subnets());
    list.add([1; 16], &host(1, &["203.0.113.5:4000"]));
    assert!(list.hosts().is_empty());
}

#[test]
fn the_label_comes_from_the_invitation_and_the_endpoint_key() {
    let first = label([1; 16], [2; 32]);
    assert_eq!(first, label([1; 16], [2; 32]));
    assert_ne!(first, label([3; 16], [2; 32]));
    assert_ne!(first, label([1; 16], [3; 32]));
    assert_eq!(first.len(), 9);
    assert!(first
        .chars()
        .all(|c| c == '-' || "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(c)));
    let mut list = HostList::new(subnets());
    let announced = host(1, &["192.168.1.9:4000"]);
    list.add([1; 16], &announced);
    assert_eq!(
        list.hosts()[0].label(),
        label([1; 16], *announced.id.as_bytes())
    );
}

#[test]
fn one_identifier_with_two_endpoint_keys_is_warned_about_and_not_chosen() {
    let mut list = HostList::new(subnets());
    list.add([1; 16], &host(1, &["192.168.1.9:4000"]));
    list.add([1; 16], &host(1, &["192.168.1.10:4000"]));
    list.add([2; 16], &host(3, &["192.168.1.12:4000"]));
    assert_eq!(list.hosts().len(), 2);
    assert!(list.hosts().iter().all(|h| !h.is_contested()));

    list.add([1; 16], &host(2, &["192.168.1.11:4000"]));
    // Both stay listed, both warned about.
    assert_eq!(list.hosts().len(), 3);
    let contested: Vec<bool> = list.hosts().iter().map(|h| h.is_contested()).collect();
    assert_eq!(contested, [true, false, true]);
}

#[test]
fn a_full_list_still_warns_about_a_second_endpoint_key() {
    let mut list = HostList::new(subnets());
    for seed in 0..u8::try_from(MAX_HOSTS).unwrap() {
        list.add([seed; 16], &host(seed, &["192.168.1.9:4000"]));
    }
    list.add([0; 16], &host(200, &["192.168.1.10:4000"]));
    assert_eq!(list.hosts().len(), MAX_HOSTS);
    assert!(list.hosts()[0].is_contested());
}
