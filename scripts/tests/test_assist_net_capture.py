#!/usr/bin/env python3
"""The capture rules of the attended-help network proof, on synthetic packets,
how the proof gets the privileges it needs, and how CI loads netem."""

import importlib.machinery
import importlib.util
import ipaddress
import os
import struct
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lib"))
import tuna_assist_net_capture as capture  # noqa: E402


def load_proof():
    path = str(Path(__file__).resolve().parents[1] / "tuna-assist-net-proof")
    loader = importlib.machinery.SourceFileLoader("assist_net_proof", path)
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
    loader.exec_module(module)
    return module


proof = load_proof()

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

    def test_the_traffic_of_a_session_is_counted_each_way_within_its_time(self):
        packets = [
            (10.0, udp(HOST, HELPER, (4000, 40000))),
            (11.0, udp(HELPER, HOST, (40000, 4000))),
            (12.0, udp(HELPER, HOST, (40000, 4000))),
            (12.0, mdns(HELPER, query())),
            (12.0, udp(HOST, RELAY, (4000, 443))),
            (12.0, arp(HOST, HELPER)),
            (30.0, udp(HOST, HELPER, (4000, 40000))),
        ]
        self.assertEqual(capture.between(packets, HOST, HELPER, 9.0, 20.0), (1, 2))
        self.assertEqual(capture.between(packets, HOST, HELPER, 13.0, 20.0), (0, 0))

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

    def test_a_helper_that_heard_the_host_before_it_had_to_ask_passes(self):
        # The mDNS crate drops its own query in a round in which it heard one.
        packets = [p for at, p in enumerate(good()) if at != 3]
        self.assertEqual(capture.analyze(packets, CONFIG), [])

    def test_each_missing_positive_control_fails(self):
        self.assertEqual(len(capture.analyze([], CONFIG)), 4)
        for gone in (1, 4, 5, 6):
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


SUBNET = ipaddress.IPv4Network("10.231.0.0/24")
ON = (ipaddress.IPv4Address("10.231.0.9"), 41000)
OFF = (ipaddress.IPv4Address("203.0.113.9"), 41002)


class Probes(unittest.TestCase):
    """What a victim sends when a hostile peer offers it canary addresses."""

    def judge(self, *extra, control=False, on=True):
        packets = [(1.0, udp(HOST, HELPER, (4000, 40000)))]
        if on:
            packets += [(2.0, udp(HOST, ON[0], (4000, ON[1]))),
                        (5.5, udp(HOST, ON[0], (4000, ON[1])))]
        return capture.analyze_probes(
            packets + list(extra), HOST, SUBNET, [ON], [OFF], control=control)

    def rules(self, violations):
        return {v.split(":")[0] for v in violations}

    def test_probes_to_the_subnet_are_counted_and_allowed(self):
        violations, reached = self.judge()
        self.assertEqual(violations, [])
        self.assertEqual(reached, {ON: capture.Reached(2, 2.0, 5.5, {1}), OFF: capture.Reached()})

    def test_the_size_of_each_datagram_to_a_canary_is_recorded(self):
        longer = udp(HOST, ON[0], (4000, ON[1]), b"x" * 35)
        _, reached = self.judge((6.0, longer))
        self.assertEqual(reached[ON].sizes, {1, 35})

    def test_a_probe_off_the_subnet_is_refused(self):
        violations, reached = self.judge((3.0, udp(HOST, OFF[0], (4000, OFF[1]))))
        self.assertEqual(self.rules(violations), {"off-subnet"})
        self.assertEqual(reached[OFF].packets, 1)

    def test_any_packet_of_the_victim_off_the_subnet_is_refused(self):
        for frame in (
            udp(HOST, RELAY, (4000, 443)),
            udp(HOST, OFF[0], (4000, 1)),
            ipv4(HOST, OFF[0], 1, bytes(8)),
            arp(HOST, OFF[0]),
        ):
            violations, _ = self.judge((3.0, frame))
            self.assertEqual(self.rules(violations), {"off-subnet"}, violations)

    def test_what_the_attacker_sends_is_not_held_against_the_victim(self):
        violations, _ = self.judge((3.0, udp(HELPER, OFF[0], (40000, OFF[1]))))
        self.assertEqual(violations, [])

    def test_multicast_of_the_victim_passes(self):
        violations, _ = self.judge((3.0, mdns(HOST, query())), (3.0, mld()))
        self.assertEqual(violations, [])

    def test_an_unreadable_frame_is_refused(self):
        violations, _ = self.judge((3.0, bytes(12) + b"\x86\xdd" + bytes(40)))
        self.assertEqual(self.rules(violations), {"other"})

    def test_probe_counts_are_judged_against_the_bound_and_the_known_ceiling(self):
        reached = {ON: capture.Reached(10), OFF: capture.Reached(19)}
        lines, violations = capture.judge_probe_counts(reached, [ON, OFF], 10, 19)
        self.assertEqual(violations, [])
        self.assertTrue(lines[0].startswith("within-bound"))
        self.assertTrue(lines[1].startswith("over-bound"))
        reached[OFF].packets = 20
        _, violations = capture.judge_probe_counts(reached, [ON, OFF], 10, 19)
        self.assertEqual(self.rules(violations), {"over-bound"})

    def test_no_probe_at_all_is_not_a_pass(self):
        violations, _ = self.judge(on=False)
        self.assertEqual(self.rules(violations), {"missing-control"})

    def test_a_control_must_see_the_off_subnet_probe(self):
        violations, _ = self.judge(control=True)
        self.assertEqual(self.rules(violations), {"missing-control"})
        violations, _ = self.judge((3.0, udp(HOST, OFF[0], (4000, OFF[1]))), control=True)
        self.assertEqual(violations, [])


NAT_RELAY = ipaddress.IPv4Address("198.51.100.10")
NAT_HOST = ipaddress.IPv4Address("198.51.100.2")
NAT_HELPER = ipaddress.IPv4Address("198.51.100.3")
NAT_GATEWAY = ipaddress.IPv4Address("198.51.100.1")
PRIVATE = ipaddress.IPv4Address("192.168.20.2")
RESOLVER = ipaddress.IPv4Address("9.9.9.9")
HELLO = b"\x16\x03\x01\x00\x10hello"


def tcp(source, target, ports, payload=b""):
    header = struct.pack("!HHIIBBHHH", *ports, 1, 1, 5 << 4, 0x18, 1000, 0, 0)
    return ipv4(source, target, 6, header + payload)


def natted(direct):
    packets = [(1.0, arp(NAT_HOST, NAT_RELAY))]
    for port, nat in ((40000, NAT_HOST), (40001, NAT_HELPER)):
        packets += [
            (1.0, tcp(nat, NAT_RELAY, (port, 443))),
            (1.0, tcp(nat, NAT_RELAY, (port, 443), HELLO)),
            (1.0, tcp(NAT_RELAY, nat, (443, port), b"\x17\x03\x03 reply")),
            (1.0, udp(nat, NAT_RELAY, (port, 7842), b"\xc0 initial")),
        ]
    # A probe of the address the peer named as its own.
    packets.append((2.0, udp(NAT_HOST, PRIVATE, (40000, 40001), b"\x40 probe")))
    if direct:
        for _ in range(capture.DIRECT_DATAGRAMS):
            packets.append((3.0, udp(NAT_HOST, NAT_HELPER, (40000, 40001), b"\x40 data")))
            packets.append((3.0, udp(NAT_HELPER, NAT_HOST, (40001, 40000), b"\x40 data")))
    return packets


def nat_config(direct):
    return capture.NatConfig(NAT_RELAY, 443, 7842, NAT_GATEWAY, (NAT_HOST, NAT_HELPER),
                             (PRIVATE,), direct, b"tuna-session-alpn")


class Nat(unittest.TestCase):
    def refused(self, rule, *extra, direct=False, packets=None):
        packets = natted(direct) if packets is None else packets
        violations = capture.analyze_nat(packets + list(extra), nat_config(direct))
        self.assertTrue(violations, "the capture passed")
        self.assertEqual({v.split(":")[0] for v in violations}, {rule}, violations)

    def test_both_cases_pass(self):
        for direct in (False, True):
            self.assertEqual(capture.analyze_nat(natted(direct), nat_config(direct)), [])

    def test_no_other_server(self):
        self.refused("other-server", (4.0, udp(NAT_HOST, RESOLVER, (40000, 443))))
        self.refused("other-server", (4.0, tcp(NAT_HOST, RESOLVER, (40000, 443))))
        self.refused("other-server", (4.0, udp(NAT_HOST, NAT_RELAY, (40000, 3478))))
        self.refused("other-server", (4.0, arp(NAT_HOST, RESOLVER)))
        self.refused("other-server", (4.0, udp(RESOLVER, NAT_HOST, (1, 2))))

    def test_no_unicast_dns(self):
        self.refused("dns", (4.0, udp(NAT_HOST, RESOLVER, (40000, 53))))
        self.refused("dns", (4.0, udp(NAT_HELPER, NAT_GATEWAY, (40000, 53))))

    def test_no_plain_http_to_the_relay(self):
        self.refused("plain-http", (4.0, tcp(NAT_HOST, NAT_RELAY, (40002, 80))))
        self.refused("plain-http", (4.0, tcp(NAT_HOST, NAT_RELAY, (40002, 443),
                                             b"GET /generate_204 HTTP/1.1")))
        # A flow that does not open with a TLS handshake.
        self.refused("plain-http", (4.0, tcp(NAT_HOST, NAT_RELAY, (40002, 443), b"hello")))

    def test_the_relay_case_has_nothing_between_the_nats(self):
        self.refused("peer-udp", (4.0, udp(NAT_HOST, NAT_HELPER, (40000, 40001), b"\x40")))

    def test_no_handshake_or_alpn_on_the_direct_path(self):
        self.refused("handshake", (4.0, udp(NAT_HELPER, NAT_HOST, (40001, 40000), b"\xc0 x")),
                     direct=True)
        self.refused("alpn", (4.0, udp(NAT_HELPER, NAT_HOST, (40001, 40000),
                                       b"\x40 tuna-session-alpn")), direct=True)

    def test_what_a_negative_check_needs_must_have_been_seen(self):
        for direct in (False, True):
            packets = [p for p in natted(direct) if p[1][26:30] != NAT_HELPER.packed]
            self.refused("missing-control", direct=direct, packets=packets)
        # A direct case in which nothing went between the NATs.
        self.refused("missing-control", direct=True, packets=natted(False))


class RouterDrops(unittest.TestCase):
    CHAIN = "chain forward {\n ct state new drop\n %s\n}"
    RULE = 'oifname "wan" meta l4proto udp counter packets %d bytes %d drop'

    def test_a_counted_drop_is_seen(self):
        self.assertTrue(capture.dropped_some(self.CHAIN % (self.RULE % (7, 441))))

    def test_nothing_dropped_or_no_counter_is_not(self):
        self.assertFalse(capture.dropped_some(self.CHAIN % (self.RULE % (0, 0))))
        self.assertFalse(capture.dropped_some(self.CHAIN % ""))


class Privileges(unittest.TestCase):
    # CapEff of root on a machine, and in a container with SYS_ADMIN added to
    # the default set, as on the tuna-ci runner pods: no NET_ADMIN.
    FULL = 0x000001FFFFFFFFFF
    POD = 0x00000000A82425FB
    SUDO = {"SUDO_UID": "1001", "SUDO_GID": "118"}

    def plan(self, euid, effective, environ):
        status = f"Name:\tpython3\nCapPrm:\t{self.FULL:016x}\nCapEff:\t{effective:016x}\n"
        return proof.privileges(euid, status, environ)

    def test_root_that_may_configure_the_network_uses_it(self):
        self.assertEqual(self.plan(0, self.FULL, self.SUDO), (None, False))

    def test_a_user_makes_a_user_namespace(self):
        self.assertEqual(self.plan(1001, 0, {}), (None, True))
        # Inherited variables are not a reason to change user.
        self.assertEqual(self.plan(1001, 0, self.SUDO), (None, True))

    def test_root_of_a_runner_pod_goes_back_to_the_user_that_called_sudo(self):
        # Only that user's namespace can write the user's own directories.
        self.assertEqual(self.plan(0, self.POD, self.SUDO), ((1001, 118), True))

    def test_each_capability_the_proof_needs_counts(self):
        for bit in (12, 13, 21):  # NET_ADMIN, NET_RAW, SYS_ADMIN.
            with self.subTest(bit=bit):
                self.assertEqual(self.plan(0, self.FULL & ~(1 << bit), {}), (None, True))

    def test_root_without_a_caller_stays_root_in_a_user_namespace(self):
        for environ in ({}, {"SUDO_UID": "0", "SUDO_GID": "0"}):
            self.assertEqual(self.plan(0, self.POD, environ), (None, True))


class NetemInCi(unittest.TestCase):
    """desktop-proofs runs on hosted runners and on pods that cannot load a
    module. Loading netem must not stop the step before the proof."""

    def load_netem(self, environment, loads_after_install=False):
        """The step's module commands, under `bash -e` as Actions runs them."""
        workflow = Path(__file__).resolve().parents[2] / ".github/workflows/ci.yml"
        step = workflow.read_text().split(
            "- name: Verify the attended-help internet path across two NATs\n")[1]
        block = step[step.index("          sudo modprobe"):step.index("          cargo test")]
        with tempfile.TemporaryDirectory() as work:
            apt = Path(work, "scripts/ci-apt-get")
            apt.parent.mkdir()
            apt.write_text('#!/bin/sh\necho "$*" >> apt.log\n'
                           + ("touch installed\n" if loads_after_install else "exit 100\n"))
            apt.chmod(0o755)
            stubs = 'sudo() { "$@"; }\nmodprobe() { test -e installed; }\n'
            done = subprocess.run(
                ["bash", "-ec", stubs + textwrap.dedent(block) + "echo reached the proof\n"],
                cwd=work, capture_output=True, text=True, timeout=30,
                env={"PATH": os.environ["PATH"], "RUNNER_ENVIRONMENT": environment})
            log = Path(work, "apt.log")
            return done, log.read_text() if log.exists() else ""

    def test_a_pod_goes_on_without_the_module_and_installs_nothing(self):
        done, installed = self.load_netem("self-hosted")
        self.assertIn("reached the proof", done.stdout, done.stderr)
        self.assertEqual(installed, "")

    def test_a_hosted_runner_installs_the_module_package(self):
        done, installed = self.load_netem("github-hosted", loads_after_install=True)
        self.assertIn("reached the proof", done.stdout, done.stderr)
        self.assertIn("linux-modules-extra-", installed)
        self.assertNotIn("was not loaded", done.stdout)

    def test_a_missing_package_leaves_the_verdict_to_the_proof(self):
        done, _ = self.load_netem("github-hosted")
        self.assertIn("reached the proof", done.stdout, done.stderr)
        self.assertIn("was not loaded", done.stdout)


if __name__ == "__main__":
    unittest.main()
