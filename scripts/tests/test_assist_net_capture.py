#!/usr/bin/env python3
"""The capture rules of the attended-help network proof, on synthetic packets."""

import ipaddress
import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lib"))
import tuna_assist_net_capture as capture  # noqa: E402

HOST = ipaddress.IPv4Address("10.231.0.2")
HELPER = ipaddress.IPv4Address("10.231.0.3")
GATEWAY = ipaddress.IPv4Address("10.231.0.1")
RELAY = ipaddress.IPv4Address("93.184.216.34")
STOPPED = 100.0
INSTANCE = "a" * 52
IDENTITY = bytes(range(32))
CONFIG = capture.Config(HOST, HELPER, GATEWAY, STOPPED, {
    "the host name": b"tuna-canary-host",
    "the identity key": IDENTITY[:16],
})


def ipv4(source, target, protocol, body, fragment=0):
    header = struct.pack("!BBHHHBBH", 0x45, 0, 20 + len(body), 0, fragment, 1, protocol, 0)
    return bytes(12) + b"\x08\x00" + header + source.packed + target.packed + body


def udp(source, target, ports, payload=b"x"):
    return ipv4(source, target, 17, struct.pack("!HHHH", *ports, 8 + len(payload), 0) + payload)


def arp(sender, target):
    body = struct.pack("!HHBBH", 1, 0x800, 6, 4, 1) + bytes(6) + sender.packed
    return bytes(12) + b"\x08\x06" + body + bytes(6) + target.packed


def name(text):
    return b"".join(bytes([len(part)]) + part.encode() for part in text.split(".")) + b"\0"


def record(owner, kind, data):
    return name(owner) + struct.pack("!HHIH", kind, 1, 120, len(data)) + data


def query(service=capture.SERVICE):
    return struct.pack("!6H", 0, 0, 1, 0, 0, 0) + name(service) + struct.pack("!HH", 12, 1)


def answer(extra=(), text=b"user-data=" + b"0f" * 16, instance=INSTANCE, address=HOST):
    full = f"{instance}.{capture.SERVICE}"
    records = [
        record(capture.SERVICE, 12, name(full)),
        record(full, 33, struct.pack("!HHH", 0, 0, 4000) + name(f"{instance}-4000.local")),
        record(full, 16, bytes([len(text)]) + text),
        record(f"{instance}-4000.local", 1, address.packed),
        *extra,
    ]
    return struct.pack("!6H", 0, 0x8400, 0, len(records), 0, 0) + b"".join(records)


def mdns(source, message):
    return udp(source, capture.MDNS_GROUP, (5353, 5353), message)


def mld(group="ff02::fb", source="::"):
    """An MLDv2 report that joins one group, behind its hop-by-hop header."""
    report = struct.pack("!BBHHHBBH", 143, 0, 0, 0, 1, 4, 0, 0) \
        + ipaddress.IPv6Address(group).packed
    body = bytes([58, 0, 5, 2, 0, 0, 1, 0]) + report
    header = struct.pack("!IHBB", 6 << 28, len(body), 0, 1)
    return bytes(12) + b"\x86\xdd" + header + ipaddress.IPv6Address(source).packed \
        + ipaddress.IPv6Address("ff02::16").packed + body


def good():
    return [
        (1.0, arp(HELPER, HOST)),
        (1.0, mdns(HOST, answer())),
        (1.0, mdns(HOST, query())),
        (2.0, mdns(HELPER, query())),
        (3.0, udp(HELPER, HOST, (40000, 4000))),
        (3.0, udp(HOST, HELPER, (4000, 40000))),
        (101.0, mdns(HELPER, query())),
    ]


class Capture(unittest.TestCase):
    def refused(self, rule, *extra):
        violations = capture.analyze(good() + list(extra), CONFIG)
        self.assertTrue(violations, "the capture passed")
        self.assertEqual({v.split(":")[0] for v in violations}, {rule}, violations)

    def test_the_expected_traffic_passes(self):
        self.assertEqual(capture.analyze(good(), CONFIG), [])

    def test_a_relay_is_refused(self):
        self.refused("gateway", (4.0, udp(HOST, RELAY, (4000, 443))))
        self.refused("gateway", (4.0, ipv4(HELPER, RELAY, 6, struct.pack("!HH", 40000, 443) + bytes(16))))

    def test_unicast_dns_is_refused(self):
        self.refused("dns", (4.0, udp(HOST, GATEWAY, (40000, 53))))

    def test_gateway_traffic_is_refused(self):
        self.refused("gateway", (4.0, udp(HELPER, GATEWAY, (40000, 5351))))
        self.refused("gateway", (4.0, arp(HOST, GATEWAY)))
        self.refused("gateway", (4.0, ipv4(HOST, GATEWAY, 1, bytes(8))))

    def test_other_multicast_and_other_frames_are_refused(self):
        ssdp = ipaddress.IPv4Address("239.255.255.250")
        self.refused("other", (4.0, udp(HOST, ssdp, (40000, 1900))))
        self.refused("other", (4.0, bytes(12) + b"\x86\xdd" + bytes(40)))
        self.refused("other", (4.0, ipv4(HOST, HELPER, 17, bytes(16), fragment=0x2000)))
        self.refused("other", (4.0, ipv4(HOST, HELPER, 6, bytes(20))))

    def test_only_the_join_of_the_ipv6_mdns_group_passes_over_ipv6(self):
        self.assertEqual(capture.analyze(good() + [(1.0, mld())], CONFIG), [])
        self.refused("other", (4.0, mld("ff02::1:3")))
        self.refused("other", (4.0, mld(source="fe80::1")))
        self.refused("other", (4.0, mld() + b"x"))

    def test_a_field_requirement_6_does_not_name_is_refused(self):
        host_record = record(f"{INSTANCE}-4000.local", 16, b"\x04user")
        for message in (
            answer(extra=[host_record]),
            answer(text=b"user-data=james"),
            answer(text=b"relay=https://relay.example"),
            answer(instance="james-laptop"),
            answer(address=RELAY),
            answer() + b"hidden",
            query("_ssh._tcp.local"),
        ):
            self.refused("mdns-field", (4.0, mdns(HOST, message)))

    def test_a_second_identifier_or_endpoint_is_refused(self):
        self.refused("mdns-field", (4.0, mdns(HOST, answer(text=b"user-data=" + b"1" * 32))))
        self.refused("mdns-field", (4.0, mdns(HOST, answer(instance="b" * 52))))

    def test_an_identifying_string_is_refused(self):
        self.refused("canary", (4.0, udp(HOST, HELPER, (4000, 40000), b"TUNA-canary-HOST")))
        self.refused("canary", (4.0, udp(HELPER, HOST, (40000, 4000), IDENTITY)))

    def test_a_host_record_after_the_invitation_stops_waiting_is_refused(self):
        self.refused("after-stop", (101.0, mdns(HOST, answer())))

    def test_records_from_the_helper_are_refused(self):
        self.refused("helper-not-query", (4.0, mdns(HELPER, answer(address=HELPER))))
        self.refused("helper-not-query", (4.0, mdns(HELPER, query() + b"x")))

    def test_each_missing_positive_control_fails(self):
        self.assertEqual(len(capture.analyze([], CONFIG)), 5)
        for gone in (1, 3, 4, 5, 6):
            packets = [p for at, p in enumerate(good()) if at != gone]
            violations = capture.analyze(packets, CONFIG)
            self.assertEqual(len(violations), 1, (gone, violations))
            self.assertTrue(violations[0].startswith("missing-control:"), violations)

    def test_a_pcap_is_read_and_a_truncated_one_refused(self):
        header = struct.pack("<IHHiIII", 0xA1B2C3D4, 2, 4, 0, 0, 65535, 1)
        data = header + struct.pack("<IIII", 7, 500000, 3, 3) + b"abc"
        self.assertEqual(capture.read_pcap(data), [(7.5, b"abc")])
        for bad in (b"", data[:-1], data + b"x", header + struct.pack("<IIII", 7, 0, 3, 9) + b"abc"):
            with self.assertRaises(capture.Malformed):
                capture.read_pcap(bad)


if __name__ == "__main__":
    unittest.main()
