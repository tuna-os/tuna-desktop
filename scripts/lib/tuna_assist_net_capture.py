"""Judges the packet capture of scripts/tuna-assist-net-proof (ADR 0023, 3c-i).

An allow list: between the two sides there may be ARP, ICMP, IGMP, the join of
the IPv6 mDNS group, the pairing over UDP and mDNS to its IPv4 group, and
nothing else. The mDNS may hold
only requirement 6's fields from the host and only queries from the helper.
What a negative check needs to have seen is required too, so that an empty or
partial capture fails.
"""

import ipaddress
import re
import struct
from dataclasses import dataclass, field

MDNS_GROUP = ipaddress.IPv4Address("224.0.0.251")
MDNS_PORT = 5353
SERVICE = "_tuna-assist._udp.local"
INSTANCE = r"[a-z2-7]{52}"  # An endpoint key in lower-case base32.
USER_DATA = re.compile(rb"user-data=[0-9a-f]{32}")

TYPE_A, TYPE_PTR, TYPE_TXT, TYPE_SRV = 1, 12, 16, 33


@dataclass
class Config:
    host: ipaddress.IPv4Address
    helper: ipaddress.IPv4Address
    gateway: ipaddress.IPv4Address  # Also the DNS server of both sides.
    stopped_at: float  # When the invitation had stopped waiting.
    canaries: dict = field(default_factory=dict)  # What it is -> bytes.


class Malformed(Exception):
    pass


def read_pcap(data):
    """The (time, frame) pairs of a pcap file of Ethernet frames."""
    if len(data) < 24:
        raise Malformed("no pcap header")
    order = {b"\xd4\xc3\xb2\xa1": "<", b"\xa1\xb2\xc3\xd4": ">"}.get(data[:4])
    if order is None or struct.unpack(order + "I", data[20:24])[0] != 1:
        raise Malformed("not a pcap of Ethernet frames")
    packets, at = [], 24
    while at < len(data):
        if at + 16 > len(data):
            raise Malformed("a truncated record header")
        seconds, micros, held, length = struct.unpack(order + "IIII", data[at:at + 16])
        at += 16
        if held != length or at + held > len(data):
            raise Malformed("a truncated packet")
        packets.append((seconds + micros / 1e6, data[at:at + held]))
        at += held
    return packets


def _name(message, at):
    """A DNS name and the offset after it."""
    labels, end, jumps = [], None, 0
    while True:
        length = message[at]
        if length & 0xC0 == 0xC0:
            jumps += 1
            if jumps > 16:
                raise Malformed("a compression loop")
            end = end or at + 2
            at = (length & 0x3F) << 8 | message[at + 1]
            continue
        if length & 0xC0:
            raise Malformed("a bad label")
        at += 1
        if not length:
            return ".".join(labels), end or at
        label = message[at:at + length]
        if len(label) != length or b"." in label:
            raise Malformed("a bad label")
        labels.append(label.decode("ascii"))
        at += length


def _record(message, at, sender):
    """Checks one record of a host's answer and returns what it names."""
    name, at = _name(message, at)
    kind, klass, _ttl, length = struct.unpack("!HHIH", message[at:at + 10])
    at += 10
    end = at + length
    if klass != 1 or end > len(message):
        raise Malformed(f"a bad record of {name}")
    instance = re.fullmatch(rf"({INSTANCE})\.{re.escape(SERVICE)}", name)
    if kind == TYPE_PTR and name == SERVICE:
        target, stop = _name(message, at)
        match = re.fullmatch(rf"({INSTANCE})\.{re.escape(SERVICE)}", target)
        if match and stop == end:
            return ("instance", match[1]), end
    elif kind == TYPE_SRV and instance:
        priority, weight, port = struct.unpack("!HHH", message[at:at + 6])
        target, stop = _name(message, at + 6)
        if (priority, weight) == (0, 0) and stop == end \
                and target == f"{instance[1]}-{port}.local":
            return ("instance", instance[1]), end
    elif kind == TYPE_TXT and instance:
        text = message[at:end]
        if text and text[0] == len(text) - 1 and USER_DATA.fullmatch(text[1:]):
            return ("user-data", bytes(text[1:])), end
    elif kind == TYPE_A and length == 4 and message[at:end] == sender.packed:
        match = re.fullmatch(rf"({INSTANCE})-\d{{1,5}}\.local", name)
        if match:
            return ("instance", match[1]), end
    raise Malformed(f"a record requirement 6 does not allow: type {kind} of {name!r}")


def read_mdns(message, sender):
    """("query", []) or ("answer", [named fields]). Raises on anything else."""
    try:
        ident, flags, questions, answers, authorities, additionals = \
            struct.unpack("!6H", message[:12])
        at, named = 12, []
        if ident:
            raise Malformed("a message identifier")
        if flags == 0:
            if (questions, answers, authorities, additionals) != (1, 0, 0, 0):
                raise Malformed("a query that holds more than one question")
            name, at = _name(message, at)
            if name != SERVICE or struct.unpack("!HH", message[at:at + 4]) != (TYPE_PTR, 1):
                raise Malformed(f"a query for {name!r}")
            at += 4
            kind = "query"
        elif flags == 0x8400:
            if questions or authorities or not answers:
                raise Malformed("an answer with questions or authorities")
            for _ in range(answers + additionals):
                value, at = _record(message, at, sender)
                named.append(value)
            kind = "answer"
        else:
            raise Malformed(f"flags {flags:#06x}")
        if at != len(message):
            raise Malformed("bytes after the message")
    except (struct.error, IndexError, UnicodeDecodeError) as error:
        raise Malformed(f"a truncated or unreadable message: {error}") from error
    return kind, named


def joins_ipv6_mdns(packet):
    """An MLDv2 report from a link with no address, of the group ff02::fb
    alone. The mDNS crate joins it although there is no IPv6 here."""
    hop_by_hop = bytes([58, 0, 5, 2, 0, 0, 1, 0])
    group = ipaddress.IPv6Address("ff02::fb").packed
    if len(packet) != 40 + 8 + 8 + 20 or packet[6] != 0 or any(packet[8:24]) \
            or packet[24:40] != ipaddress.IPv6Address("ff02::16").packed \
            or struct.unpack("!H", packet[4:6])[0] != len(packet) - 40:
        return False
    report = packet[48:]
    # One record, with no sources and no further data, to or from exclude mode.
    return (packet[40:48] == hop_by_hop and report[0] == 143 and report[6:8] == b"\0\1"
            and report[8] in (3, 4) and report[9:12] == bytes(3) and report[12:] == group)


def analyze(packets, config):
    """The violations, each "rule: what". None means the capture passes."""
    violations, seen, named = [], set(), {"instance": set(), "user-data": set()}
    sides = {config.host: "host", config.helper: "helper"}

    def wrong(rule, what):
        violations.append(f"{rule}: {what}")

    for time, frame in packets:
        lowered = frame.lower()
        for what, needle in config.canaries.items():
            if needle.lower() in lowered:
                wrong("canary", f"{what} is in a packet")
        ethertype = frame[12:14]
        if ethertype == b"\x08\x06" and len(frame) >= 42:
            for at in (28, 38):  # The sender's and the target's address.
                address = ipaddress.IPv4Address(frame[at:at + 4])
                if address not in sides:
                    wrong("gateway", f"ARP about {address}")
            continue
        ip = frame[14:]
        if ethertype == b"\x86\xdd" and joins_ipv6_mdns(ip):
            continue
        if ethertype != b"\x08\x00" or len(ip) < 20 or ip[0] >> 4 != 4:
            wrong("other", f"a frame of type {ethertype.hex()}")
            continue
        header, total = (ip[0] & 15) * 4, struct.unpack("!H", ip[2:4])[0]
        source, target = (ipaddress.IPv4Address(ip[at:at + 4]) for at in (12, 16))
        protocol, body = ip[9], ip[header:total]
        flow = f"{source} -> {target}, protocol {protocol}"
        if struct.unpack("!H", ip[6:8])[0] & 0x3FFF or total > len(ip):
            wrong("other", f"a fragment or truncated packet: {flow}")
            continue
        if protocol == 2 and source in {*sides, config.gateway} \
                and target in ipaddress.IPv4Network("224.0.0.0/24"):
            continue
        if source not in sides:
            wrong("other", f"an unexpected sender: {flow}")
            continue
        ports = struct.unpack("!HH", body[:4]) if protocol in (6, 17) and len(body) >= 8 else ()
        if 53 in ports:
            wrong("dns", f"{flow}, ports {ports}")
        elif protocol == 17 and ports and target == MDNS_GROUP and ports == (MDNS_PORT,) * 2:
            side = sides[source]
            try:
                kind, values = read_mdns(body[8:], source)
            except Malformed as error:
                wrong("mdns-field" if side == "host" else "helper-not-query", f"{side}: {error}")
                continue
            if kind == "query":
                # None is required before that: the mDNS crate drops its own
                # query in a round in which it heard one.
                if side == "helper" and time > config.stopped_at:
                    seen.add("a helper query after the invitation stopped waiting")
            elif side == "helper":
                wrong("helper-not-query", "the helper sent records")
            elif time > config.stopped_at:
                wrong("after-stop", f"a host record {time - config.stopped_at:.2f} s later")
            else:
                for key, value in values:
                    named[key].add(value)
                if any(key == "user-data" for key, _ in values):
                    seen.add("a host announcement")
        elif target in sides and target != source:
            if protocol == 17 and ports and MDNS_PORT not in ports:
                seen.add(f"pairing traffic from the {sides[source]}")
            elif protocol != 1:
                wrong("other", f"{flow}, ports {ports}")
        elif target.is_multicast or target == ipaddress.IPv4Address("255.255.255.255"):
            wrong("other", f"multicast or broadcast that is not mDNS: {flow}, ports {ports}")
        else:
            wrong("gateway", f"{flow}, ports {ports}")

    for key, values in named.items():
        if len(values) > 1:
            wrong("mdns-field", f"more than one {key} for one invitation")
    for control in (
        "a host announcement",
        "a helper query after the invitation stopped waiting",
        "pairing traffic from the host",
        "pairing traffic from the helper",
    ):
        if control not in seen:
            wrong("missing-control", f"the capture has no {control}")
    return violations


def between(packets, one, other, start, end):
    """How many UDP datagrams, mDNS aside, `one` sent `other` and `other` sent
    `one` from `start` to `end`."""
    sent = {(one, other): 0, (other, one): 0}
    for time, frame in packets:
        ip = frame[14:]
        if not start <= time <= end or frame[12:14] != b"\x08\x00" or len(ip) < 20 \
                or ip[9] != 17:
            continue
        flow = tuple(ipaddress.IPv4Address(ip[at:at + 4]) for at in (12, 16))
        header = (ip[0] & 15) * 4
        if flow in sent and len(ip) >= header + 8 \
                and MDNS_PORT not in struct.unpack("!HH", ip[header:header + 4]):
            sent[flow] += 1
    return sent[(one, other)], sent[(other, one)]


@dataclass
class Reached:
    """What one canary address was sent."""

    packets: int = 0
    first: float = None
    last: float = None
    sizes: set = field(default_factory=set)  # Of the UDP payloads.


def analyze_probes(packets, victim, subnet, on, off, control=False):
    """Judges what `victim` sent after a hostile peer offered it the canaries
    `on` its subnet and `off` it, each an (address, port).

    Returns the violations and what reached each canary. Nothing of the
    victim's may leave the subnet. A canary on it must have been probed, or
    nothing shows that the offer arrived. A `control` is a victim with a
    default route: its probes off the subnet must be seen instead.
    """
    violations = []
    reached = {canary: Reached() for canary in (*on, *off)}

    for time, frame in packets:
        ethertype, ip = frame[12:14], frame[14:]
        if ethertype == b"\x08\x06" and len(frame) >= 42:
            sender, target = (ipaddress.IPv4Address(frame[at:at + 4]) for at in (28, 38))
            if sender == victim and target not in subnet and not control:
                violations.append(f"off-subnet: ARP for {target}")
            continue
        if ethertype == b"\x86\xdd" and joins_ipv6_mdns(ip):
            continue
        if ethertype != b"\x08\x00" or len(ip) < 20 or ip[0] >> 4 != 4:
            violations.append(f"other: a frame of type {ethertype.hex()}")
            continue
        source, target = (ipaddress.IPv4Address(ip[at:at + 4]) for at in (12, 16))
        if source != victim or target.is_multicast:
            continue
        header, protocol = (ip[0] & 15) * 4, ip[9]
        if protocol == 17 and len(ip) >= header + 8:
            canary = (target, struct.unpack("!H", ip[header + 2:header + 4])[0])
            if canary in reached:
                seen = reached[canary]
                seen.packets += 1
                seen.first = time if seen.first is None else seen.first
                seen.last = time
                seen.sizes.add(struct.unpack("!H", ip[header + 4:header + 6])[0] - 8)
        if target not in subnet and not control:
            violations.append(f"off-subnet: protocol {protocol} to {target}")

    for canary in (*on, *off) if control else on:
        if not reached[canary].packets:
            violations.append(f"missing-control: no probe of {canary[0]}:{canary[1]}")
    return violations, reached


def judge_probe_counts(reached, canaries, bound, ceiling):
    """Judges how many datagrams each of `canaries` was sent against `bound`,
    the most ADR 0023 allows for an address.

    Returns what to print and the violations. A count above `bound` is
    "over-bound". It is only a violation above `ceiling`, the count measured
    when the bound was last known to be missed (ADR 0037, question 5), so that
    the gate refuses a rise and says when the bound is met again. A canary
    that was never probed is a violation in the caller, not here.
    """
    lines, violations = [], []
    for canary in canaries:
        count = reached[canary].packets
        where = f"{canary[0]}:{canary[1]}"
        if count <= bound:
            lines.append(f"within-bound: {where} was sent {count} datagrams, at most {bound}")
        elif count <= ceiling:
            lines.append(f"over-bound: {where} was sent {count} datagrams, over {bound} "
                         f"(known up to {ceiling}, ADR 0037 question 5)")
        else:
            violations.append(f"over-bound: {where} was sent {count} datagrams, over {bound} "
                              f"and over the {ceiling} known")
    return lines, violations


def dropped_some(listed):
    """Whether an `nft list` of a router's chain shows a counter that counted a
    packet. A listing with no counter shows nothing."""
    return any(int(count) for count in re.findall(r"counter packets (\d+) ", listed))


# How many datagrams each way between the two NATs show a session on a direct
# path: each side sends `alive` twice a second, so this is a few seconds of it.
DIRECT_DATAGRAMS = 5


@dataclass
class NatConfig:
    """The two-NAT internet path (ADR 0037, step 3b), as seen between the NATs
    and the relay."""

    relay: ipaddress.IPv4Address
    https_port: int
    quic_port: int  # QUIC address discovery.
    gateway: ipaddress.IPv4Address  # Also the DNS server of every machine.
    nats: tuple  # The public addresses of the host's and the helper's router.
    private: tuple  # The addresses behind them, which a peer may be told.
    direct: bool  # Whether a direct path between the NATs is the case.
    alpn: bytes  # The session's.


def analyze_nat(packets, config):
    """The violations, each "rule: what". None means the capture passes.

    Nothing goes anywhere but to the test relay and, in the direct case, to the
    other NAT. One thing more is let through: UDP to a private address of the
    other side, which is a NAT traversal probe of an address the peer named.

    That no session ALPN is on the direct path cannot be seen from the bytes of
    a QUIC handshake, which are encrypted. What is required is that no
    handshake is on it at all: no long-header packet.
    """
    violations, seen = [], set()
    nats = set(config.nats)
    machines = {config.relay, config.gateway, *nats}
    opened, sent = set(), {}

    def wrong(rule, what):
        violations.append(f"{rule}: {what}")

    for _, frame in packets:
        ethertype, ip = frame[12:14], frame[14:]
        if ethertype == b"\x08\x06" and len(frame) >= 42:
            for at in (28, 38):
                address = ipaddress.IPv4Address(frame[at:at + 4])
                if address not in machines:
                    wrong("other-server", f"ARP about {address}")
            continue
        if ethertype != b"\x08\x00" or len(ip) < 20 or ip[0] >> 4 != 4:
            wrong("other", f"a frame of type {ethertype.hex()}")
            continue
        header, total = (ip[0] & 15) * 4, struct.unpack("!H", ip[2:4])[0]
        source, target = (ipaddress.IPv4Address(ip[at:at + 4]) for at in (12, 16))
        protocol, body = ip[9], ip[header:total]
        flow = f"{source} -> {target}, protocol {protocol}"
        if struct.unpack("!H", ip[6:8])[0] & 0x3FFF or total > len(ip):
            wrong("other", f"a fragment or truncated packet: {flow}")
            continue
        if protocol == 1:
            if source not in machines or target not in machines:
                wrong("other-server", flow)
            continue
        if protocol not in (6, 17) or len(body) < (20 if protocol == 6 else 8):
            wrong("other", flow)
            continue
        ports = struct.unpack("!HH", body[:4])
        flow += f", ports {ports}"
        payload = body[(body[12] >> 4) * 4 if protocol == 6 else 8:]
        if 53 in ports:
            wrong("dns", flow)
        elif protocol == 6 and {source, target} - nats == {config.relay}:
            from_nat = source in nats
            if (ports[1] if from_nat else ports[0]) != config.https_port:
                wrong("plain-http", f"{flow}: not the relay's TLS port")
            elif b"HTTP/1." in payload:
                wrong("plain-http", f"{flow}: a request or answer in the clear")
            elif from_nat and payload and (source, ports[0]) not in opened:
                opened.add((source, ports[0]))
                if payload[:2] == b"\x16\x03":
                    seen.add(f"TLS to the relay from {source}")
                else:
                    wrong("plain-http", f"{flow}: it does not open with a TLS handshake")
        elif protocol == 17 and source in nats and target == config.relay \
                and ports[1] == config.quic_port:
            if payload and payload[0] & 0x80:
                seen.add(f"a long-header packet to the relay from {source}")
        elif protocol == 17 and source == config.relay and target in nats \
                and ports[0] == config.quic_port:
            continue
        elif protocol == 17 and source in nats and target in nats - {source}:
            if not config.direct:
                wrong("peer-udp", flow)
                continue
            sent[source] = sent.get(source, 0) + 1
            if config.alpn in payload:
                wrong("alpn", flow)
            if payload and payload[0] & 0x80:
                wrong("handshake", f"{flow}: a long-header packet")
        elif protocol == 17 and source in nats and target in config.private:
            continue
        else:
            wrong("other-server", flow)

    for nat in config.nats:
        for control in (f"TLS to the relay from {nat}",
                        f"a long-header packet to the relay from {nat}"):
            if control not in seen:
                wrong("missing-control", f"the capture has no {control}")
        if config.direct and sent.get(nat, 0) < DIRECT_DATAGRAMS:
            wrong("missing-control", f"{sent.get(nat, 0)} datagrams from {nat} to the other")
    return violations
