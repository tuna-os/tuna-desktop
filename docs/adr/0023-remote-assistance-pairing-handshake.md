# ADR 0023: Pairing handshake for remote assistance

- Status: Accepted, with the changes the
  [security review on #1825](https://github.com/tuna-os/tuna-desktop/issues/1825#issuecomment-8017362730)
  required. The pull requests for delivery steps 2 and 3 each need a security review of their code
  before they merge
- Date: 2026-12-23
- Owner: project
- Related: [#1825](https://github.com/tuna-os/tuna-desktop/issues/1825),
  [ADR 0022](0022-attended-remote-assistance.md) (decision 6 asks for this
  record), [ADR 0004](0004-no-split-preserve-seams.md) (one repository),
  [ADR 0010](0010-same-uid-trusted-identity.md) (same-user trust limits),
  [design](../design/remote-assist.md)

Delivery step 1, the handshake library in `crates/assist`, and step 2, the signing method in
`tuna-identityd`, are built. Step 3, the LAN service, ships in parts; in `crates/assisted` the
transport (3a), mDNS discovery (3b-i), both sides of the service (3b-ii) and the proof on an
isolated network (3c-i) are built, as is the check of NAT traversal against a hostile peer that
installation waited for, and installation (3c-ii): the packages install `tuna-assisted`, for LAN use
only. The host app is installed, and shown in the app grid since step 6c
([ADR 0028 step 5b](0028-remote-assistance-consent-and-view-only.md#as-built-step-5b)). A test of the installed `tuna-identityd`
signing for the installed `tuna-assisted` is in place (`G-ASSIST-INSTALLED-SIGN`, under 3c-ii
below). The
review was done by Claude at the maintainer's request; it is [not an independent audit by a
person](#security-review). Facts about crates and specifications were read on 2026-12-23 from
crates.io, the published crate source, the RFC Editor, the IETF datatracker and the Arch, Fedora and
nixpkgs package data. *(to verify)* marks what was not checked.

## Context and threat model

Slice 1a built a one-time code of 50 random bits. Slice 1b must let two machines on a LAN prove to
each other that they know it, and which p2panda identity key each side holds. The host is the
person asking for help.

Assets: the host's screen and input, the code while its invitation waits, and both people's
p2panda identity keys.

| Attacker | The handshake must guarantee | It does not cover |
|---|---|---|
| Passive listener on the LAN | Learns nothing a guess at the code can be checked against, and neither identity key | That a machine waits for help or looks for one that does, its addresses, and timing |
| Active man in the middle | Cannot join or alter a pairing without the code; one guess per run | Blocking or delaying traffic |
| Someone on the LAN who guesses, or ends invitations on purpose | At most five guesses per invitation, about 1 in 2^47.7 | Denial of help: see [the trade-off](#accepted-trade-off) |
| Malicious helper who was given the code | Is bound to an identity key it holds; cannot pose as another key or replay a pairing | What it does once the host consents. The portal asks for consent, and Stop ends it |
| Another process of the same user | A sandboxed app cannot get a pairing signature | A native process of the same user, which ADR 0010 puts out of scope |

Pairing is not consent: the host shares nothing until the portal has asked.

## Options

**SPAKE2** ([RFC 9382](https://www.rfc-editor.org/rfc/rfc9382), informational) is a balanced PAKE,
and the RFC includes key confirmation. It also says that SPAKE2 was not selected in the CFRG's
PAKE competition.

**CPace**
([draft-irtf-cfrg-cpace-21](https://www.ietf.org/archive/id/draft-irtf-cfrg-cpace-21.txt),
2026-04-23) is a balanced PAKE. The datatracker lists it as sent to the RFC Editor. It takes a
channel identifier, a session identifier and associated data as inputs, which is what we need to
bind, and has ristretto255 test vectors. Key confirmation is optional; section 10.4 describes one.

**OPAQUE** ([RFC 9807](https://www.rfc-editor.org/rfc/rfc9807)) is augmented: a server stores a
record that does not reveal the password. A one-time code that the host itself shows on screen
needs no such record.

**No PAKE**: connect over unauthenticated QUIC, then compare fingerprints or a short string by
voice. It needs no PAKE crate, but it relies on two people comparing carefully instead of clicking
through, and a short string also needs a commitment step to resist a man in the middle.

| Crate | Latest release | Licence | States an audit? | Confirms keys? | Follows the specification? |
|---|---|---|---|---|---|
| `spake2` | 0.4.0 (2023-07-28); 0.5.0-pre.0 (2026-01-25) | MIT OR Apache-2.0 | States it was never audited | No | No: an older variant. Its M and N are not RFC 9382's edwards25519 values, and its transcript encoding differs. It links draft 10 and says it is "probably not constant-time" |
| `pake-cpace` | 0.1.8 (2026-12-10) | ISC | Says nothing | No | No: an older variant. It links `draft-haase-cpace-01`, and its domain strings and hash inputs differ from draft 21 |
| `pakery-cpace` with `pakery-crypto` | 0.6.2 (2026-10-26) | MIT OR Apache-2.0 | Repository states it is not independently audited | No | States draft 21 for ristretto255, though one line of its crate documentation still says draft 18. The repository's tests carry the draft's B.3 vectors; the generator, K and session key values match the draft's text. The security review ran the vectors through the crate's public API, and they match |
| `opaque-ke` | 4.0.1 (2025-11-03); 5.0.0-pre.0 (2026-11-13) | Apache-2.0 OR MIT | Yes: NCC Group, June 2021, on 0.5.0, with fixes in 1.2.0. Later releases are not covered by that statement | Yes, as part of its key exchange | States it is based on RFC 9807; conformance *(to verify)* |

## Decision

**Use CPace**, in initiator/responder mode, with ristretto255 and SHA-512, over the normalised
code. Then confirm the key in both directions, then have each p2panda identity key sign the
transcript. We design no new primitive.

The crate is `pakery-cpace`: of the balanced candidates checked, only it targets the
current text. It is young (first released 2026-03), little used and unaudited, so the review read
its CPace and ristretto255 code, and we pin the exact version. If it has to be replaced, the
fallback is another implementation that passes the draft's vectors, not one of the older variants.

`crates/assist` also states `curve25519-dalek` 5.1.0 as its minimum. `pakery-crypto` allows 5.0.0,
which has [RUSTSEC-2026-0620](https://rustsec.org/advisories/RUSTSEC-2026-0620.html): with AVX-512
it can give wrong results on points an attacker chose. `Cargo.lock` already has 5.1.0; the stated
minimum keeps it from going back.

The PAKE password is the ten canonical characters, upper case, without the hyphen. The helper is
the initiator. Message 1 is sent and read only on a completed TLS handshake
([requirement 12](#requirements)), so iroh has proved both endpoint keys by then and each side
knows them.

| # | From | Content |
|---|---|---|
| 1 | Helper | Protocol version, invitation identifier, fresh 16-byte nonce, CPace share |
| 2 | Host | Fresh 16-byte nonce, CPace share |
| 3 | Helper | Key confirmation |
| 4 | Host | Only if 3 is right: key confirmation and host identity key |
| 5 | Helper | Only if 4 is right: helper identity key and signature |
| 6 | Host | Only if 5 is right: signature. The invitation is now claimed |

The helper confirms first, so a false helper learns whether a guess was right only by sending it.
The cost is that a false *host* can check one guess against the helper's confirmation, which is
why requirement 9 also limits the helper's side.

### Key confirmation

Messages 3 and 4 each carry one HMAC-SHA-512 tag, sent whole (64 bytes). `lv_cat` is the draft's
length-prefixed concatenation, `ISK` is the CPace output key and `role` is the sender's, the ASCII
text `helper` or `host`:

```text
key(role) = HMAC-SHA-512(ISK, lv_cat("org.tunaos.assist.pairing.v1", role, sid))
tag(role) = HMAC-SHA-512(key(role), lv_cat(helper share, helper AD, host share, host AD))
```

The host's associated data (AD) is its nonce. The helper's is empty, because its nonce is already in
`sid`, but it still takes its place in the tag. Each direction has its own key and each tag covers
both shares and both AD values, so a tag sent back to its sender, or one for an altered message,
fails. This follows the draft's section 10.4, which derives one key for both directions and has each
tag cover only its sender's message.

### Field order

The exact bytes, as step 1 builds them and step 2 must. `lv_cat` puts a length (unsigned LEB128, one
byte for all of these) before each field:

```text
name           = "org.tunaos.assist.pairing.v1"
version        = one byte, 0x01
sid            = invitation identifier (16) || helper nonce (16)
channel        = lv_cat(name, version, host endpoint key (32), helper endpoint key (32))
handshake_hash = SHA-512(lv_cat(version, sid, host nonce (16), helper share (32), host share (32)))
signed bytes   = name || "\n" ||
                 lv_cat(role, invitation identifier (16),
                        host endpoint key (32), helper endpoint key (32), handshake_hash (64),
                        host identity key (32), helper identity key (32))
```

`role` is the signer's, `host` or `helper`. The other fields keep their order whoever signs. The
tests in `crates/assist/src/pairing/tests.rs` hold fixed values for `handshake_hash` and the signed
bytes. The messages are the table's fields in its order, without lengths, because every field has a
fixed size. A refusal is the single byte 0x00.

### Requirements

1. **Transcript.** It binds a protocol name and version, both roles, both p2panda identity keys,
   both transport endpoint keys, and an invitation identifier of 16 random bytes drawn
   independently of the code. CPace's channel identifier holds the name, version and endpoint keys
   in role order. Its session identifier (`sid`) is **new for every run**: the invitation
   identifier, then the helper's nonce. Both sides thus add randomness, as draft 21, section 10.9,
   suggests, and the host refuses a nonce already used with this invitation. The host's nonce is
   its associated data. The confirmation keys and tags are [as above](#key-confirmation). The
   identity signatures cover all of that, both CPace shares and both identity keys. Every
   variable-length field is length-prefixed.
2. **Roles.** Host and helper differ in every keyed or signed message. A side refuses its own
   share, endpoint key or identity key coming back.
3. **Authentication.** Neither side treats the peer as authenticated, shows its identity or
   records a claim until key confirmation *and* the peer's identity signature have both succeeded.
   Identity signatures are verified strictly (`verify_strict` in `ed25519-dalek`, or equal), so
   weak public keys are refused. `VerifyingKey::verify` in `p2panda-core` 0.8.3 does this; a test
   with a weak key keeps it so.
4. **Domain separation.** The signed message starts with `org.tunaos.assist.pairing.v1` and a
   newline. This can match neither `BACK_SIGNATURE_CONTEXT` (`org.tunaos.p2panda.keys.v1`) in
   `crates/identityd/src/binding.rs`, nor a p2panda 0.8.3 operation header, which is signed as a
   CBOR array and so starts with a different byte.
5. **Nothing from the code.** No byte on the wire or in mDNS derives from the code, except the
   PAKE shares and the confirmations keyed by their result.
6. **mDNS.** The host announces only while an invitation is waiting: a service name, the invitation
   identifier, its addresses and an endpoint key made for that invitation. No user name, host name,
   Matrix ID or long-term identity key. The helper never announces; it only queries for the service
   name while the person looks for a host.
7. **One run, one guess.** A run tests at most one code. The host counts the attempt *before* it
   sends message 2 and never gives it back, so any abort after that counts as a wrong code,
   including a lost connection. Message 2 alone reveals nothing to check, so this is stricter than
   needed, but simple.
8. **Refusal.** The remote peer sees one generic failure, with the same message for a wrong code,
   bad signature, reused nonce, or expired, claimed or busy invitation. The host keeps the detailed
   reason for its own user and never logs the code.
9. **Helper's side.** One typed code is used for one run against one invitation the person chose.
   The helper never retries on its own or tries a code against several announcements: that would
   spend other hosts' attempts and give each false host a guess.
10. **Limits.** A message is at most 1 KiB, checked before it is allocated or parsed. At most two
    runs are in progress per invitation, and a run lasts at most 10 seconds. Connections that have
    not sent message 1 count towards a small fixed cap. A run that ends after the invitation
    expired is refused.
11. **Secrets.** Comparisons are constant-time. The code, scalars and session key are erased after
    use and are absent from errors and debug output. One limit is accepted: `pakery-cpace` does not
   wipe the temporary buffer that holds the code while it derives the generator. The code works once
   and expires. Our own copies must still be wiped.
12. **The connection.** iroh 1.7.0 enables TLS 0-RTT on both sides. Such early data can be replayed
    and arrives before the handshake finishes, so neither side may use `into_0rtt`, and message 1 is
    sent and read only on a completed handshake. Pairing has an ALPN of its own. The helper's
    endpoint key is new for every run, as the host's is for every invitation; otherwise any false
    host could recognise the same helper again.
13. **mDNS addresses are not trusted.** The mDNS crates accept packets from outside the local link,
    and any address or relay URL in them. The helper reads the discovery events, drops relay URLs
    and every address outside its own local subnets, caps the list of hosts, and passes the
    remaining addresses to iroh itself. It does not register the lookup on its endpoint, because
    iroh would then use the unfiltered addresses.
14. **The label.** To choose between waiting invitations, both screens show a short label made from
    the invitation identifier *and* the host's endpoint key. It is neither a secret nor proof of the
    host: anyone on the LAN can copy an identifier. If one identifier appears with two endpoint
    keys, the helper is warned and the software does not choose.

### Accepted trade-off

Anyone on the LAN can end a waiting invitation with five attempts, in about a second, and can do
it again to the next one. **This is still accepted**, as in ADR 0022: the attacker gains no
access, the host is told why, and the alternative is more guesses. On a hostile network the
feature may simply not work.

## Gaps in today's code

### `Invitation::claim` compared a typed code

Closed by step 1. `Invitation::claim` took the code the helper typed, but in a PAKE the host never
receives it. [The library](../../crates/assist/src/invitation.rs) now has this shape instead,
private to the crate, so that only a completed handshake can claim:

```rust
fn begin(&mut self, helper_nonce: [u8; 16], now: Instant) -> Result<Attempt, BeginError>;
fn confirm(&mut self, attempt: Attempt, helper: VerifyingKey, now: Instant)
    -> Result<(), ClaimError>;
fn fail(&mut self, attempt: Attempt, now: Instant);
```

- `begin` refuses a nonce this invitation has seen, before anything is sent. Otherwise it keeps the
  nonce and spends one of the five attempts. `Attempt` cannot be copied, belongs to one invitation,
  and gives the code only to the handshake inside the crate. Dropping it is the same as `fail`.
- `confirm` is called once requirement 3 holds. It keeps today's rules: single use, expiry by the
  time of the call, and the host's own key refused.
- Concurrent attempts are counted when they begin, so there are never more than five runs. When
  all five are spent the invitation ends as `TooManyWrongCodes`, but only after the last pending
  one has failed. The first `confirm` wins and the others are refused as already claimed. `claim`
  is removed.

### `org.tunaos.Identity1` signs nothing

This was the gap before step 2. [The interface](../../crates/identityd/src/service.rs) had no
signing method. There were two ways to add one:

| | Sign each transcript (chosen) | Vouch for a session key |
|---|---|---|
| What is signed | One pairing: this peer, these endpoints, this invitation | A temporary key, which then signs pairings |
| If it leaks | Useless elsewhere | Lets its holder act as the person until it expires |
| Cost | One D-Bus call per pairing | Expiry by wall clock, and a chain for the peer to check |

The method takes fields, never a message to sign:

```text
SignAssistPairing(s role, ay invitation_id, ay host_endpoint, ay helper_endpoint,
                  ay handshake_hash, s peer_identity_key) -> (ay signature)
```

`tuna-identityd` checks each length and the role, puts its own public key in the caller's role,
adds the fixed prefix and signs. `handshake_hash` is the SHA-512 of the version, the run's `sid`,
the host's nonce and both CPace shares. The caller cannot choose the prefix or claim another
identity key.

Only `tuna-assisted` may call it. The service checks the D-Bus sender as the compositor checks the
portal backend (ADR 0010): it owns `org.tunaos.Assist1`, and its executable, read through the
bus's `ProcessFD` where there is one, is the installed, root-owned `tuna-assisted`: the same
path and the same file (device and inode), so that another file mounted there in a namespace of
the caller's own is refused. That stops
sandboxed apps and processes that only claim the name. It does not stop a native process of the
same user, which can start the real binary with `LD_PRELOAD` or with its libraries replaced.

A person has a p2panda key only with a Matrix account in Online Accounts: otherwise `WhoAmI` fails
with `NoAccount`. Slice 1b therefore needs an account on both sides and says so locally. Help
without an account is a later decision.

## Transport

**Use iroh directly for LAN pairing, not p2panda-net**, which is itself built on iroh and which
slice 4 (internet use) looks at again. `p2panda-core` still supplies the identity keys. LAN pairing
needs only QUIC and mDNS, while p2panda-net's endpoint also needs its address book, with an SQLite
store. And p2panda-net 0.8.3 has no option for iroh's port mapper, which is on by default and
probes the gateway (UPnP, PCP, NAT-PMP). iroh can turn it off.

**mDNS is a separate crate**: iroh 1.7.0 has none. We use `iroh-mdns-address-lookup` 0.6.1
(2026-10-20, MIT OR Apache-2.0), as p2panda-net does. It is built on `swarm-discovery` (0.6.6,
2026-11-11, Apache-2.0). Neither states an audit, and both handle unauthenticated LAN packets, so
we pin both exactly; the review read their packet handling and led to requirement 13. Their
source shows that they can meet requirement 6, but not with the defaults:

- Both sides set our `service_name` (default `irohv1`). The host's instance name is its endpoint
  key, and the invitation identifier goes, as text, in iroh's user data, published as a TXT
  attribute. The rest is the endpoint's addresses, and a relay URL if it has one; ours has none.
- The helper sets `advertise(false)` (default on): it publishes nothing, but still sends queries. It
  subscribes to the crate's events and does not add the lookup to its endpoint (requirement 13).
- The host removes the lookup when the invitation stops waiting, even if a connection lives on.

**Runtime and toolchain.** p2panda-net and iroh both need tokio, so `tuna-assisted` stays its own
process, away from `tuna-identityd`. p2panda-net 0.8.3 declares `rust-version` 1.96; iroh 1.7.0 and
the mDNS crate declare 1.91. CI's rustup jobs use the release
`rust-toolchain.toml` pins (1.101.0 when the file was added, #2859). The packaging jobs in `ci.yml`
use the distribution's Rust: 1.100.1 in Arch and Fedora 45, and 1.99.1 in the nixpkgs that
`flake.lock` pins. All are new enough today; step 3 checks again, because those jobs would build
`tuna-assisted`.

**No relay and no outside service.** The endpoint starts from iroh's `Minimal` preset, with
`RelayMode::Disabled` and the port mapper disabled. The host's only address lookup is the mDNS
crate; the helper's endpoint has none. The `N0`
preset is forbidden, and so is `N0DisableRelay`: despite its name it still publishes to and resolves
from Number 0's DNS service. The gate in step 3 must prove this on the network, not from the
configuration.

## Delivery order: one pull request per step, each with tests and a gate

1. **The handshake as a transport-free state machine** in `crates/assist`, with the new attempt
   API. Built. Tests: wrong code, reflection, swapped identity key, changed transcript,
   replay, a reused helper nonce, a different `sid` in each run of one invitation, early abort,
   expiry during the handshake, a weak identity key, a confirmation tag sent back to its sender, and
   the CPace draft's ristretto255 vectors (B.3), the refused points of B.3.11 included. It has no
   network code.
2. **The signing method** in `tuna-identityd`. Built; it admits only the installed
   `tuna-assisted`. Its code needs a security review before it merges.
   Tests: the exact signed bytes, bad lengths and
   roles, a refused caller, and no overlap with binding signatures.
3. **The `tuna-assisted` service** with LAN discovery, in four parts. Each needs its own security
   review before it merges.
   - **3a. The transport**, a library in `crates/assisted` (built). Tests: a pairing
     and a wrong code over loopback, message 1 as early data is not read, the limits, a new helper
     endpoint key in each run, relay URLs and addresses outside the local subnets dropped, the cap
     on hosts, and the warning for one identifier with two endpoint keys.
   - **3b-i. mDNS discovery**, library code in `crates/assisted` (built). Tests,
     with no multicast: the user data and its strict parsing, events into the host list (removal
     and a copied identifier included), the service name and advertise settings, and that
     announcing stops in each ended state. They do not show what reaches a network.
   - **3b-ii. The service**, with `org.tunaos.Assist1`, the local subnets and signing through
     `tuna-identityd`. It is too large for one pull request, so it ships in two:
     - **3b-ii-a. The host side** (built): the `tuna-assisted` binary, which
       starts, cancels and reports one invitation for the connection that asked. Tests, on a
       private bus with stand-ins for `org.tunaos.Identity1` and mDNS: a pairing over loopback,
       no account, a second start, another connection, a caller that leaves, a signing failure,
       and the filter on interfaces and addresses.
     - **3b-ii-b. The helper side** (built): browse, choose and pair. Tests, on
       the same private bus with a stand-in for mDNS browsing: a pairing over loopback, a wrong
       code after exactly one run, no run for an unknown id or a malformed code, another
       connection, a caller that leaves, a contested host, and one pairing at a time. Also, for
       both sides: a cancel, a caller that leaves and a service stop send the refusal, a claim is
       not undone by a later cancel or stop, and each endpoint listens on local subnets only.
   - **3c. The proof on an isolated network and installation**, in two parts:
     - **3c-i. The proof** (built; nothing installed or packaged): `scripts/tuna-assist-net-proof`
       runs two built `tuna-assisted` binaries, each in its own network namespace with a private bus
       and a stand-in `org.tunaos.Identity1`. They pair over a bridge in a third namespace, which is
       also their gateway and DNS server, and a wrong code does not pair. A packet capture shows no
       relay, unicast DNS or gateway traffic, only requirement 6's fields in the host's mDNS records,
       no record once the invitation stops waiting, and only queries from the helper.
     - **3c-ii. Installation** (built): the Arch, Fedora and `.deb` packages install
       `/usr/bin/tuna-assisted`, a D-Bus activation file for `org.tunaos.Assist1` and a systemd
       user unit that nothing enables. `scripts/check-assist-install` checks the installed files
       and the activation (`G-ASSIST-INSTALL`, on the `.deb`). The check it waited for, NAT
       traversal against a malicious peer, is in `scripts/tuna-assist-net-proof` (IPv4), and what
       it measured is [accepted for LAN use only](#limits-of-step-3a).

       `G-ASSIST-INSTALLED-SIGN`, a test in `crates/identityd/tests/contract.rs` that only that gate
       turns on, installs the built `tuna-identityd` and `tuna-assisted` root-owned with mode 0755 in
       `/usr/bin`. With the shipped caller policy, a host and a helper, each with its own session
       bus and Matrix account, pair through `org.tunaos.Assist1`, and each gets the other's
       identity key and Matrix ID; a direct `SignAssistPairing` call from the test process is
       refused. Online Accounts, the Secret Service and the homeserver are stand-ins, and both
       sides share one machine and one network namespace. The test installs built binaries, not
       a package (`G-ASSIST-INSTALL` covers the package), and does not run them through D-Bus
       activation or the systemd units.

### Limits of step 3c-i

- **One run with honest peers, on IPv4.** In this case no peer offers further addresses to probe;
  the hostile cases under "Limits of step 3a" do. The links have no IPv6 address: the mDNS crate also joins
  the IPv6 group, and the proof does not show what it would send there.
- **A stand-in identity service.** The signature does not come from the real `tuna-identityd`, which
  admits only the installed binary. `G-ASSIST-INSTALLED-SIGN` (3c-ii) covers that signature, on
  one machine.
- **One ending.** The invitation stops waiting because a helper claimed it. Cancelling, expiry and
  spent attempts are covered by unit tests with a stand-in for mDNS.
- **The pairing traffic is not decrypted.** The capture is searched for names and identity keys, but
  inside QUIC they would not show.

### Limits of step 3a

- **NAT traversal stays on.** iroh 1.7.0 ignores a request for fewer than 8 traversal addresses, so
  it cannot be switched off. A peer on a connection, before it has proved the code, can give the
  other side addresses to probe, and requirement 13's filter does not see them.
  - **How, from the source** (iroh 1.7.0, noq-proto 1.7.0). The server (the host) sends
    `ADD_ADDRESS`, and the client (the helper) probes those addresses
    (`ClientState::initiate_nat_traversal_round` in `n0_nat_traversal.rs`). The client sends
    `REACH_OUT`, and the server probes those (`ServerState::handle_reach_out`). A probe is a
    `PATH_CHALLENGE` in a datagram of its own. iroh's public `Endpoint::add_external_addr` is
    enough to offer any address.
  - **What keeps probes on the subnet.** A probe names no source address, so iroh sends it only
    from a socket whose subnet holds the destination, or from the default-route socket
    (`Transports::poll_send` in `socket/transports.rs`), and otherwise drops it. `tuna-assisted`
    binds each socket to a local subnet with no default route (`wire::endpoint_on`). The library's
    `PairingHost::bind` and `pair` do not, when given no address; the service uses neither.
  - **Proved on IPv4** by `scripts/tuna-assist-net-proof`, with a hostile helper against the built
    host and a hostile host against the built helper. Each offers two addresses on the subnet that
    are neither peer's, and two off it (one public, one private). No packet of the real side leaves
    the subnet. The same offer to the library with a default route does produce probes off the
    subnet, so the offer arrives and the capture would see them.
  - **Measured on the subnet.** Each probe is a UDP datagram of 35 bytes. The host sent 10 to each
    offered address over 4.1 s (9 of one round, and 1 of a round the helper replaced at once). The
    helper sent 18 to each over 9.1 s: a second round starts after 5 s, until the run's 10 s limit
    ends the connection.
  - **Bound, from the source and not measured.** A round has at most 32 addresses
    (`MAX_QNT_ADDRESSES`) and at most 9 datagrams to each. The peer under attack does not limit the
    number of rounds: a peer with its own QUIC code can start new ones for as long as its connection
    lives, at most 10 s before the code is proved, and can connect again while the invitation waits.
  - **Accepted for LAN use only** (#1825). A hostile peer can name any address and port on a
    subnet the other side listens on, its gateway included. This is an agent's ruling on the
    maintainer's behalf, not an independent audit by a person. It covers these probes and the
    replies in the next item. Internet use needs a new decision.
- **Replies are not held to the subnet.** A datagram that names a source address is sent from that
  socket wherever it goes, so iroh answers a sender whose address is off the subnet, routed there
  or spoofed (`IpConfig::is_valid_send_addr` in `socket/transports/ip.rs`). This comes from reading
  the source and no test covers it. It is not an address offered for NAT traversal. It is accepted
  for LAN use only, by the same ruling.
- **IPv6 is not proved.** The network proof's links have no IPv6 address. The acceptance above
  does not change this.
- **Early data.** A server connection taken after its handshake does not say which streams began
  as early data. The host relies on never taking a connection before then: the data of a replayed
  handshake is never read.

### Limits of step 3b-ii-b

- **It is tested with stand-ins.** The discovery events are made by the test and pairing is over
  loopback, so no test shows what a helper sends on a network or a signature from the real
  `tuna-identityd`.
- **There is no UI.**
- **Any session-bus client can browse and pair**, with a code it was given. A pairing is still not
  consent.
- **Shared subnets only.** The helper listens on each local subnet that holds one of the host's
  addresses, and on no other. A subnet both machines have but do not share, such as a container
  bridge, is bound too and leads nowhere.
- **A stop can come too late.** Stopping ends a run until the helper's last message is sent. After
  that the host may claim, so the helper waits for its answer, up to the run's time limit, and
  reports the result. If that answer is lost, the host is paired and the helper reports a failure.
- **The typed code in D-Bus buffers is not wiped.** The service wipes its own copies; the D-Bus
  library's message buffer, and the caller's copy, are not.

### Limits of step 3b-ii-a

- **It is tested with stand-ins.** No test shows what reaches a network, or a signature from the
  real `tuna-identityd`, which admits only the installed binary.
- **Any session-bus client can invite.** The service admits any connection that can reach
  `org.tunaos.Assist1`, and gives it the code. A pairing is still not consent.
- **No IPv6 link-local addresses.** Neither an announcement nor a subnet says which interface
  one is on, so it cannot be dialled and is dropped.
- **At most eight subnets.** Every interface gets one before any gets a second, IPv4 first. With
  more interfaces than that, the later ones are left out.
- **Addresses are read at the start.** A network that changes while an invitation waits is not
  followed. Only private and link-local IPv4 and unique local IPv6 addresses are used, so a
  network with public addresses only gets no invitation. A virtual bridge that is up, as for
  containers or virtual machines, counts as a local network.
- **mDNS picks its own interfaces.** The filter limits what the endpoint listens on and so what is
  announced, not where the mDNS crate sends.
- **The reply holding the code is not wiped.** The service wipes its own copy; the D-Bus
  library's message buffer is not wiped.

### Limits of step 3b-i

- **Its tests use no multicast.** They do not show what a host or helper sends on a network. Step
  3c-i's capture checks that.
- **A host queries too.** The mDNS crate sends queries for the service name whether or not it
  advertises, so a waiting host does as well as announce.
- **No goodbye.** Stopping drops the crate's sockets without a last packet, so a helper keeps the
  host listed until the crate's own expiry.
- **Events can be lost.** The crate drops events that are not read in time, removals included. A
  stale host then stays listed, and a pairing with it fails.
- **The list is bounded.** A helper remembers 64 announcements and ignores further ones, so a
  flood on the LAN can keep the real host out. This is denial of help, as in the accepted
  trade-off.

## Consequences

- The parity row [P-EX-ASSIST](../parity/P-EX-ASSIST.md) stays partial while only the library exists.
  Consent, viewing, control and internet use remain later slices.
- We take on an unaudited cryptography crate and two unaudited mDNS crates, for LAN use only.
  Internet use needs a new decision.

## Security review

The maintainer asked Claude to do this review. It is not an independent audit by a person.
[The result](https://github.com/tuna-os/tuna-desktop/issues/1825#issuecomment-8017362730) is the
decision on #1825. The review covered:

- the CPace and ristretto255 code of `pakery-cpace`, `pakery-core` and `pakery-crypto` 0.6.2, read
  against draft 21;
- the draft's B.3 vectors, run through the crate's public API: both shares, the session key on both
  sides and the session id match, the invalid and identity points of B.3.11 are refused on both
  sides, and a different password, channel identifier or `sid` gives different keys;
- the packet handling of `swarm-discovery` 0.6.6 and `iroh-mdns-address-lookup` 0.6.1, and the TLS
  setup of iroh 1.7.0, but not the rest of iroh;
- known vulnerabilities (OSV) for these crates and `curve25519-dalek`.

The changes it required are in the text above. Its answers to this record's eight questions:

1. *Is CPace draft 21 the right choice before its RFC is published?* Yes. `v1` in the
   protocol name stands for draft 21. Recheck the vectors when the RFC appears.
2. *Are `pakery-cpace` and the two mDNS crates acceptable without an audit?* Yes, for LAN use only,
   with exact pins, requirement 13 and the `curve25519-dalek` minimum. Internet use needs a new
   decision.
3. *Should the helper confirm first, although a false host then gets one guess per typed code?* Yes,
   with 50 bits and no automatic retry.
4. *Do endpoint keys in the channel identifier and a `sid` per run bind the PAKE to the QUIC
   connection?* Yes, given requirement 12. No TLS exporter value is needed.
5. *May identity keys be sent only after key confirmation, covered by the signatures but not the
   PAKE?* Yes. It hides them from anyone without the code.
6. *Is counting an attempt before message 2, with at most two at once, the right rule?* Yes.
7. *How does a helper choose between several waiting invitations?* By label, as requirement 14 says.
8. *Is a caller check that does not stop native processes of the same user enough for the signing
   method?* Yes, within ADR 0010's limits. A native process of the same user can still get a
   signature.
