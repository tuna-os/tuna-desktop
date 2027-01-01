# ADR 0037: Remote assistance over the internet

- Status: Proposed, not accepted as a whole. Questions 1 to 3 are accepted with
  the proposed answers for delivery step 2 only, by an agent's ruling on the
  maintainer's behalf, not an independent audit. Questions 4 to 7 are not
  decided: they belong to the owner. Step 2's library is built, and step 3's is being built to get its
  measurements ([step 3a](#step-3a-what-is-built)), and has an agent's
  [security review](#security-review-of-step-3); internet use is not
  built
- Date: 2026-12-30
- Owner: project
- Related: [#1825](https://github.com/tuna-os/tuna-desktop/issues/1825),
  [ADR 0022](0022-attended-remote-assistance.md),
  [ADR 0023](0023-remote-assistance-pairing-handshake.md),
  [ADR 0028](0028-remote-assistance-consent-and-view-only.md),
  [ADR 0030](0030-remote-assistance-control.md),
  [design](../design/remote-assist.md#delivery-slices)

This is slice 4 of the design: attended help between two machines that are not on the same LAN.
Unattended access, files and clipboard are not part of it. Facts about p2panda-net 0.8.3,
p2panda-discovery 0.8.3 and iroh, iroh-relay and iroh-dns 1.7.0 were read from the published crate
source on 2026-12-30. *(to verify)* marks what was not checked. Nothing was run over a network for
this record.

## Context

Today's path is LAN-only by construction. The host announces over mDNS, both endpoints listen only
on local subnets with no default route and no relay
([`wire.rs`](../../crates/assisted/src/wire.rs)), and a session ends if a path leaves those subnets.
Over the internet there is no mDNS, and three earlier rulings stop at the LAN:

- the unaudited CPace and mDNS crates
  ([ADR 0023](0023-remote-assistance-pairing-handshake.md#security-review));
- NAT traversal probes and replies off the subnet
  ([limits of step 3a](0023-remote-assistance-pairing-handshake.md#limits-of-step-3a));
- remote input reaching unlocked shell prompts
  ([ADR 0030](0030-remote-assistance-control.md#answers)).

## Decision (proposed)

### 1. Plain iroh, not p2panda-net

The issue names p2panda, so both were weighed. `p2panda-core` still supplies the identity keys.

| | Plain iroh (proposed) | p2panda-net 0.8.3 |
|---|---|---|
| Finding the other side | The helper is given the host's endpoint key and dials it through the relay | Its address book and discovery, which start from a node already known or from mDNS. Two strangers on the internet still have to be given a node ID *(to verify that there is no other bootstrap)* |
| A rendezvous from a short code | None | A `Topic`. Discovery compares topics as salted BLAKE3 hashes (`psi_hash.rs`), and the responder sends its hashes to a peer that sends half a salt. A topic derived from the code could then be guessed offline |
| Relay | `RelayMode::Custom` | `relay_url` on its builder |
| Listening addresses | Chosen per endpoint | One IPv4 and one IPv6 bind address |
| Router port mapper (UPnP, PCP, NAT-PMP) | Turned off, as today | No option; on by default ([ADR 0023](0023-remote-assistance-pairing-handshake.md#transport)) |
| Extra state | None | An address book with an SQLite store |
| Code shared with the LAN path | Handshake, session and path handling | Handshake; the endpoint would be a second stack |

p2panda-net is built for groups that stay in touch and sync data. This is one connection between two
people, once.

### 2. The invitation carries the host's key

An internet invitation is text that the host's app shows and the person sends by chat or mail, or
as a QR code. It holds a version, the host's endpoint key (32 bytes), the invitation identifier (16
bytes) and the code.

- The endpoint key and the identifier are random, new for each invitation and independent of the
  code. The code is still used only as the CPace password.
- **Nothing is published.** No DNS, pkarr, DHT, topic or rendezvous server. The presets `N0` and
  `N0DisableRelay` stay forbidden. Nothing that the relay or an observer sees derives from the code,
  except the PAKE shares and confirmations inside the encrypted connection.
- The cost: about 90 characters in base32, too long to read out on the phone. The ten-character
  code alone stays the LAN's.
- Whoever reads the whole invitation can claim it first, as with the code today. The host's prompt
  still names them, and the person can refuse.
- The helper's endpoint key is new for every run (requirement 12 of ADR 0023). The other
  requirements of ADR 0023 stay: no 0-RTT, one run per typed invitation, no automatic retry, five
  attempts. Requirements 6 and 13 concern mDNS and do not apply.

### 3. The relay is a setting with no default

- The setting holds one relay URL and an optional access token. TunaOS runs and pays for no relay,
  ships none, and this record chooses no public relay service.
- **The URL must be `https`.** The setting refuses every other scheme, with no exception for tests.
  iroh-relay also accepts `http` and `ws`, and would then send the access token and everything
  meant for the relay without TLS. The certificate must chain to the Mozilla roots that iroh
  compiles in, so a relay with a self-signed or private-CA certificate does not work. Verification
  is never turned off.
- Two iroh defaults are turned off for internet sessions. The captive portal check asks the relay
  host for `/generate_204` over plain `http`, whatever the URL says (`NetReportConfig`). The DNS
  resolver falls back to public resolvers when the system's fail, so it is built without that
  fallback (`Builder::dns_resolver`).
- **With no relay set, behaviour stays LAN-only as today**: the same endpoints, subnets, path check
  and mDNS. The app does not offer internet help.
- With a relay set, internet help is still off by default. The person chooses it for one invitation,
  and that invitation is not also announced on the LAN.
- The helper uses only the relay of their own setting, never one named by an invitation, so the
  invitation carries no URL. Both sides therefore set the same relay, for example one run by a
  family member or an employer. A different one fails to connect, and the app says to compare the
  settings.
- The relay forwards the connection and helps both sides find a direct path. When no direct path
  works, the whole session goes through it, and its operator pays for that traffic.

### 4. The connection

- An internet endpoint listens on the default route as well. The port mapper stays off.
- The off-subnet check of ADR 0028 cannot apply: the peer is off the subnet by intent. In an
  internet session a path may be the configured relay or any IP address. The LAN check is unchanged.
- The session stays one authenticated QUIC connection with no resume, the 60 minute limit, the
  consent prompts and every ending of ADR 0028 and 0030.
- The 1.5 s silence limit and the 64 KiB send window were chosen for a LAN. By arithmetic, 64 KiB
  per round trip of 150 ms is about 3.5 Mbit/s, under the encoder's 4 Mbit/s. Step 3 measures both
  and changes them only for internet sessions if needed.

### 5. View only at first

An internet session refuses `control-request`. The LAN acceptance of control is not carried over;
see [decision 6](#what-must-be-decided-to-accept-this).

## Threats

The rows of [ADR 0028](0028-remote-assistance-consent-and-view-only.md#threats), for the internet:

| Attacker | Guarantee | Not covered |
|---|---|---|
| Malicious helper holding the invitation | Sees nothing before both prompts; sends no input; can only ask for a keyframe, stay or leave | Recording what is shown; talking the person into it |
| Helper posing as someone else | Only a verified Matrix ID gets the mark | A person who accepts an unknown fingerprint; a look-alike Matrix ID. Support scams are a larger risk when the caller can be anywhere; the prompt should say so |
| Helper flooding the host | Control messages capped at 1 KiB and rate limited, one helper per invitation | Ending the invitation or session (denial of help) |
| Malicious host | Only the host named by the invitation; capped video and two messages | A bug in the VP8 decoder; a misleading picture |
| Attacker without the invitation | QUIC is authenticated to both endpoint keys and encrypted; the host's key is random and published nowhere | Blocking or delaying traffic; seeing that traffic flows |
| Off-subnet leak | None: traffic leaves the LAN by intent | A paired peer can move its path |

The rows of [ADR 0030](0030-remote-assistance-control.md#5-threats-this-adds). They matter only if
control is later allowed, and until then an internet session accepts no input:

| Threat | Over the internet |
|---|---|
| A helper takes control that the person did not allow | As on the LAN: the press, the caller check and the portal's dialog |
| Input replayed or injected | It travels on the authenticated session. A relay or anyone on the path cannot read, change or add input |
| Input flood, stuck keys | The same bounds and releases. A slow or stalled link can delay a key release until control ends *(to verify)* |
| The pointer leaves the shared monitor | As on the LAN: the service confines it, the compositor does not |
| A dangerous key or button | As on the LAN |
| The helper types a password or confirms a polkit prompt | Remote input reaches unlocked shell prompts, polkit and consent windows included. This was **accepted for attended LAN use only** |
| The person cannot tell that control is on | As on the LAN |
| A same-user process asks for input | As on the LAN |

What is new on the internet:

| Subject | What happens |
|---|---|
| What the relay learns | Both sides' public addresses and endpoint keys, when they connect, how long, and how much traffic flows through it. The session is encrypted end to end. The outer layer of a QUIC handshake can be read by whoever carries it, the ALPN included, so the relay can tell that this is remote help. It can drop or delay everything. What else iroh sends it, such as its address and reachability probes, is *(to verify)* |
| What a network observer learns | That a machine talks to the relay: its DNS lookup, its address and the server name in the TLS setup. The first packets of iroh's address discovery with the relay name iroh (ALPN `/iroh-qad/0`). On a direct path: both public addresses, timing and volume, but not the session's ALPN, because the handshake goes through the relay and direct paths are added to the established connection. This relies on TLS to the relay: without it an observer would read what the relay reads, and the access token. No screen, input, code or identity key |
| Online guessing | A run is counted only for the right invitation identifier (`pairing.rs` checks it first), so guessing needs the endpoint key and the identifier: in practice, having seen the invitation. Five attempts against 50 bits, about 1 in 2^47.7, then it ends, and the same person can end it on purpose. The relay operator learns the key and not the identifier, so cannot spend attempts, but can connect and hold the few places for unstarted connections |
| Path check | It no longer limits where a session goes. The protection that remains is the authenticated connection and the consent prompts. The migration limit of ADR 0028 no longer matters |
| Unaudited crates | `pakery-cpace`, `pakery-core` and `pakery-crypto` were **accepted for LAN only**. The mDNS crates are not used on this path. Of iroh, only the TLS setup was reviewed, and the relay and hole-punching code now faces the internet |
| NAT traversal probes | A peer can name addresses before it proves the code, and the other side probes them. With a default route, that includes any internet address and the machine's own networks, its gateway included. ADR 0023 measured 10 datagrams of 35 bytes per address from the host and 18 from the helper, at most 32 addresses a round, and no limit on rounds within the run's 10 s |
| The host's own addresses | A peer that reaches the endpoint may be told the host's local addresses before it proves the code *(to verify)* |
| Replies | A datagram with a spoofed source is answered there *(from the source, not tested)* |

## Delivery steps: one pull request each

Gate names are proposals. Each step routes its gate with `scripts/ci-select-lanes` and cites it in
the [ledger row](../parity/P-EX-ASSIST.md).

| Step | Content and tests | Gate and lane | Security review |
|---|---|---|---|
| 1 | No new behaviour. The built `tuna-assist-app`, as host and as helper, each against the real `tuna-assisted`: pair, consent, a frame shown, control asked, granted and its input received, stop, end. Two network namespaces as in `scripts/tuna-assist-net-proof`, Xvfb and AT-SPI; identity and portal are stand-ins. Control (asked, granted, input and stop, with a stand-in EIS server) is in the script and has not yet run in CI | `G-ASSIST-APPS-JOINED`, `desktop-proofs` | No: test only |
| 2 | The invitation text and the relay setting, as library code with no network use. Cargo tests: round trip, every malformed input, an `http`, `ws` or other non-`https` relay URL refused, no code or access token in errors or debug output, no relay means LAN only | `G-ASSIST-INTERNET-TICKET`, `desktop-proofs` | Yes |
| 3 | The internet endpoint and path rule. A local test relay, with TLS from a test root that only the test trusts, and two namespaces behind separate NATs: a direct path, a relay-only path, a wrong code, no relay set. A capture shows no traffic to any other server, no plain `http` to the relay and no session ALPN on the direct path, and a hostile peer's probes are counted. Silence limit and send window measured with added delay | `G-ASSIST-INTERNET-NAT`, `desktop-proofs` | Yes |
| 4 | `org.tunaos.Assist1`: invite and join over the internet, off unless chosen. Private-bus tests: the LAN path is unchanged, no mDNS announcement, `control-request` is refused in an internet session | `G-ASSIST-INTERNET-SERVICE`, `desktop-proofs` | Yes |
| 5 | The apps: the relay setting, the choice on the host, the warning, the field for the invitation. State tests and AT-SPI journeys; step 1's test gains an internet run | `G-ASSIST-INTERNET-APPS`, `gtk-shell` and `desktop-proofs` | Yes, the prompts |
| 6 | The two-VM run across NAT: two installed images behind separate NATs, a relay between them, one direct and one relay-only run. **Connect time** is measured from the helper's press to the first frame shown, over several runs, and kept with the captures in a dated directory. No threshold until there are numbers | `G-ASSIST-INTERNET-VM`, `marlin-vm`. That its runners can boot two guests at once is *(to verify)* | No new code path; the results are reviewed |

### Step 3a: what is built

The first part of step 3 is in
[`internet_path`](../../crates/assisted/src/internet_path.rs), a crate-private
module that is compiled only for tests until step 4 calls it: no normal build
contains it, so the service, the `tuna-assisted` binary, D-Bus and the apps
cannot call it. It is being built to get step 3's measurements, by an agent's ruling on the maintainer's behalf. That ruling
decides none of questions 4 to 7 and accepts neither the unaudited crates nor
the NAT traversal probes for internet use.

Built:

- An endpoint on the default route with the one relay of the setting and its
  token, from `presets::Minimal`. No address lookup or mDNS; the port mapper
  and captive portal check are off; the DNS resolver reads the system's and has
  no public fallback. iroh 1.7.0 offers a switch for each of these. With no
  relay set it is an error before anything is bound.
- The HTTPS latency probes of the relay stay on.
- The existing pairing and session run over it, with no subnet check. The
  helper finds the host by its endpoint key and the helper's own relay.
- A host is returned only once the relay has taken it, within 10 s.
- iroh keeps its own copy of the access token and does not wipe it.

Tested on loopback (`G-ASSIST-INTERNET-PATH`), with both endpoints stripped of
IP transports: a wrong code, then a pairing and session through the relay
alone; a relay certificate from an untrusted root refused; an unset relay. The
test relay's root is made in the test and only test code trusts it. Verification
is never turned off. The tests do not observe that the captive portal check or
the DNS fallback is off.

Not covered by these tests: NAT traversal, which step 3b does.

### Step 3b: the two-NAT proof

`G-ASSIST-INTERNET-NAT`
([`scripts/tuna-assist-internet-nat-proof`](../../scripts/tuna-assist-internet-nat-proof))
runs the
[role tests](../../crates/assisted/src/internet_path/tests/nat.rs), which do
nothing unless the script sets their environment: a host and
a helper, each on a private subnet behind a router namespace that masquerades
and takes nothing unasked in, and a relay with QUIC address discovery on a
bridge that both routers reach. No namespace links to the machine's network.
The relay's certificate is from a root made for the run, which only the test
code trusts. It passed in the checkout of the worker that wrote it; it has not
yet run in CI (`desktop-proofs` is skipped on pull requests).

- With UDP between the two NATs dropped at each router: a wrong code is
  refused, a pairing and session work, and after 5 s both sides have only the
  relay path. Each router counted dropped packets.
- Without the drop: both sides' selected path becomes one to the other NAT's
  address, and the session goes on over it.

The captures are taken between the routers and the relay. They show no traffic
to a server other than the test relay, no unicast DNS, no TCP to the relay but
TLS on its `https` port, and on the direct path no QUIC long-header packet. A
handshake needs one, and the ALPN in it is encrypted, so that absence is what
is shown, not a search for the ALPN's bytes alone. Each router also sends UDP
to the other side's private address, which the peer named: traversal probes
that leave the local network, as question 5 describes. The script prints how
many datagrams; it does not judge them. Simulated masquerading NATs do not show
how often hole punching works on real routers.

The probe count and the measurements with added delay are step 3c. Internet use is not built.

### Step 3c: the measurements

The same script and gate, four more cases. The numbers are from runs in the checkout of the worker
that wrote them, not yet from CI, and CI judges none of them.

**A hostile peer's probes.** A hostile helper against the test host, and a hostile host against the
test helper, each offering four canary addresses before the code is proved: on the victim's subnet
its gateway and one other address, off it a private address (`10.99.0.9`) and a public-range one
(`203.0.113.9`). The capture is on the router's link to the victim, where the real destinations
show. A datagram that the script itself sends off the subnet is seen there, so a count of zero
could not pass unnoticed.

| Victim | Datagrams to each of the four | Size (UDP payload) | Duration | On the LAN, [ADR 0023](0023-remote-assistance-pairing-handshake.md#limits-of-step-3a) |
|---|---|---|---|---|
| Host | 19 | 35 bytes | 9.15 s | 10 over 4.1 s |
| Helper | 22 | 35 bytes | 9.31 s | 18 over 9.1 s |

- **Nothing holds them to the subnet.** The private and public addresses off it were probed as often
  as the gateway.
- **More than on the LAN.** Question 5 names the counts of ADR 0023 as its bounds, and both are
  higher here. A round has at most 9 datagrams to an address (from the source), so each victim ran
  at least three rounds. The sizes are the same. The LAN proof, run on the same machine, gave
  ADR 0023's 10 and 18 again.
- Not measured: the cap of 32 addresses a round, a peer with its own QUIC code that starts rounds at
  will, more than one connection, and IPv6.

Question 5 is not decided here.

**Delay.** `netem` adds 75 ms to what leaves each router, so the round trip between host and helper
is about 150 ms on the relay-only and on the direct path (the sessions reported 151 to 155 ms). The
host offers synthetic video for 10 s: 30 frames a second of 16,666 bytes, the encoder's 4 Mbit/s.
A frame with no place waiting is dropped, as in the service. Three runs:

| Path | Frames that arrived, of 300 | Rate at the helper | Session |
|---|---|---|---|
| Relay only | 249 to 250 | 3.37 to 3.39 Mbit/s | Lasted |
| Direct | 252 to 254 | 3.41 to 3.43 Mbit/s | Lasted |

- The 1.5 s silence limit held for both.
- **The 64 KiB send window holds the video below the encoder's rate.** With the delay set to 0 for
  one run, all 300 frames arrived on both paths, at 4.00 Mbit/s. A window of 64 KiB over 150 ms
  allows about 3.5 Mbit/s. Neither value is changed here.
- Not measured: loss, jitter, a bandwidth limit, longer sessions, real encoder output with its
  keyframes, and real routers.

Not done: an independent audit by a person, and what the
[security review](#security-review-of-step-3) lists as not checked. The known-vulnerability check
is [done](#known-vulnerability-check), by an agent. Questions 4 to 7 are not decided, and belong to
the owner. Internet use is not built.

### Security review of step 3

An agent reviewed the step 3 code on 2027-01-01, by a ruling on the maintainer's behalf. **It is not
an independent audit by a person, and it does not decide questions 4 to 7.** Reviewed:
`internet_path.rs` and its tests, the pairing and session code it calls with no subnet check, the
two-NAT proof, its capture analysis and its hostile peers. Of iroh 1.7.0 only the settings and
paths named here were read.

**Checked**

1. *Reach.* `internet_path` is `#[cfg(test)]` and crate-private, and no service, binary, D-Bus or
   app code names it. A debug build of `tuna-assisted` does not hold its error texts. The
   invitation and relay setting types of step 2 are exported, and nothing outside the module and
   their tests uses them.
2. *TLS.* The default roots are the compiled-in Mozilla set. The only call that changes them is in
   test code, and `iroh-relay`, `rcgen` and `rustls` are named as development dependencies only
   (resolver 2). `insecure_skip_verify` needs iroh's `test-utils` feature, which no normal build of
   the workspace enables. An untrusted relay certificate is refused by a test.
3. *Secrets.* A new test runs a wrong code and a pairing through the relay and finds neither the
   token nor the code in the trace log. `InvitationCode` and the relay setting redact themselves.
4. *No relay set.* `builder` returns before an endpoint builder exists; the test sees the error.
   **Only read from source, not observed:** that nothing is bound then; that the address lookup is
   cleared and mDNS never started; that the port mapper is disabled and its feature not built; that
   the captive portal check is off; and that the resolver has no public fallback.
5. *Without the subnet check*, as below.
6. *The proof*, as below.
7. *Pins.* `iroh` =1.7.0, `iroh-mdns-address-lookup` =0.6.1, `swarm-discovery` =0.6.6,
   `pakery-core`, `pakery-cpace` and `pakery-crypto` =0.6.2. `iroh-relay`, `iroh-base` and
   `iroh-dns` are held only by `Cargo.lock` in a normal build. `curve25519-dalek` is required as
   5.1.0 or later for the CPace crates, and 5.1.1 is locked. A 4.1.4 copy is also in the build,
   through `p2panda-core`'s `ed25519-dalek` 2, not through CPace. The draft's ristretto255 vector
   test was run and passed. The [known-vulnerability check](#known-vulnerability-check) was run
   later, and found none for these crates.

**Fixed**

- `format!("{:?}", session)` printed the relay access token: `Session` derived `Debug`, and an iroh
  endpoint's output includes its relay configuration. It now shows only the role and the end. No
  shipped build had a token to print.
- The two-NAT proof reported that a router had dropped UDP when its rules listing held no counter
  at all. It now requires a counter above zero.

**What a hostile peer can do with no subnet check**

Before the code is proved, a peer needs the host's endpoint key, which the relay sees. From source:

- At most 4 connections without a message 1 at a time, each for at most 10 s, with one
  bidirectional stream, no other streams or datagrams, and messages of at most 1 KiB. iroh's default
  receive windows still apply.
- **Fixed after this review:** the host used to have no limit on how many such connections follow
  one another in the invitation's 10 minutes, so that a peer could keep all 4 places and deny
  pairing. On the internet path the host now counts each connection when it accepts it, until its message 1
  comes, and refuses new ones once 16 are counted, so at most 16 in all (`MAX_UNSTARTED_TOTAL` in `host.rs`), until the invitation ends. The
  limit is the invitation's: a right helper is refused too after it, so a peer can still deny
  pairing, but only by spending the invitation, not by holding places for 10 minutes. The LAN path
  has none, and its values and timings are unchanged. A test (`connections_that_never_start_are_
  refused_once_an_invitation_has_served_enough`) failed without the limit. **The probe counts below
  are per connection, so at most 16 connections' worth per invitation now.**
- A run counts against the 5 attempts only with the right invitation identifier.
- It could offer up to 32 addresses for NAT traversal, and the other side probes them, off the
  subnet too. The internet endpoint now accepts 8 (see Question 5).

After the code is proved, the peer has a session on any path: silence limit 1.5 s, lifetime
60 minutes, 20 control messages a second. Nothing in this code refuses `control-request`, and the
returned host can still be told to announce on the LAN. Step 4 must do both (decisions 3 and 5).

**Question 5.** Step 3c measured **more probes than the ADR 0023 bounds that the recommendation
depends on: 19 and 22 datagrams per address against 10 and 18**, addresses off the subnet included.
So the proposed condition for "yes" is not met as written, and the alternative this record states
is an iroh change before step 4. The question stays undecided. What iroh 1.7.0's public API can
and cannot do (read from the source in the cargo registry, not run):

- **Candidate addresses: can be lowered, to 8.** The default is `MAX_QNT_ADDRESSES = 32`
  (`iroh/src/socket.rs`), set in `QuicTransportConfigBuilder::new` and changed by
  `QuicTransportConfigBuilder::max_remote_nat_traversal_addresses` (`iroh/src/endpoint/quic.rs`),
  which ignores values under `MAX_MULTIPATH_PATHS = 8`. The internet endpoint now sets 8
  (`MAX_PROBED_ADDRESSES` in `internet_path.rs`), so a hostile peer has at most 8 addresses probed
  rather than 32. The LAN endpoint is unchanged. The proof offers 4, so it does not measure this.
- **Probes per address: cannot be lowered.** A round sends up to `MAX_NAT_PROBE_ATTEMPTS = 9`
  probes to each address (`noq-proto/src/n0_nat_traversal.rs`, line 32, `pub(crate)`, with the
  backoff in `State::retry_delay`), and iroh starts a round again whenever the candidates change
  (`RemoteStateActor::do_holepunching` in `iroh/src/socket/remote_map/remote_state.rs`). Neither
  has a setting. The measured 19 and 22 are at least three rounds.
- **Non-global addresses: cannot be kept off.** iroh 1.7.0 has no filter on the addresses that a
  peer offers: `grep` finds no `is_global`, `is_private` or similar test in
  `iroh/src/socket/remote_map/`, and `ProbeState` is set for every accepted address in
  `noq-proto/src/n0_nat_traversal.rs` (the remote address table, about lines 560 to 575 and 810
  to 820, and `next_probe_addr`). `Endpoint` has no hook for it.

**The iroh change before step 4** that this question names, so that it is written down and not
patched here: in `noq-proto` 1.7.0, `n0_nat_traversal.rs`, make `MAX_NAT_PROBE_ATTEMPTS`
configurable through `TransportConfig` (for the bounds, 3 or fewer rounds of 3, or fewer than 9 an
address in all), and skip, in the functions that add a remote address (`add_remote_address` and
the table code near the lines above) or in `next_probe_addr`, any address that is not global
unless a setting allows it; then expose both in iroh's `QuicTransportConfigBuilder`. Until then the
proof (`scripts/tuna-assist-internet-nat-proof`) **judges** each canary's count against 10 (host)
and 18 (helper) and fails above the measured 19 and 22, so a rise is refused and the miss is
printed as `over-bound`. Its ceilings are to be removed when the change lands.

**What the proof does not show** (recorded, not changed)

- The captures are between the routers and the relay. mDNS and port mapper traffic stay on a LAN,
  so no capture there could show them. The hostile cases capture the victim's LAN link but do not
  judge multicast.
- The relay is named by an IP address, so no name is ever looked up: "no unicast DNS" does not show
  that the public fallback is off.
- The direct case's count of datagrams between the NATs could be met by probes alone. That the
  session took the path rests on the role tests reading the selected path. The handshake check
  covers only datagrams between the two NAT addresses.
- The delayed session's rate and whether it lasted, and the datagrams to private addresses, are
  printed and not judged. The probe counts are now judged, against the ceilings of Question 5. The hostile peers use iroh, not their own QUIC code.
- The proof was not run for this review (the machine lacked `ip`, `nft` and `tcpdump`).

**For step 4**, besides the two above: never `Debug`-print an iroh `Endpoint`, endpoint builder or
`RelayConfig`, which include the token. iroh keeps an unwiped copy of it and logs the relay URL, so
a secret in the URL's path or query can reach the log.

A run over real home networks with a relay someone set up is manual evidence for the same dated
directory. The simulated NATs do not show how often hole punching works.

### Known-vulnerability check

Run by an agent on 2027-01-01, on the workspace `Cargo.lock` at this commit. It is not an
independent audit by a person, and it does not decide questions 4 to 7. A known-vulnerability
check finds only what has been reported: it does not show that the crates are free of flaws.

- **`cargo audit` 0.23.0** (installed from crates.io), RustSec advisory database commit
  `2323c63f77d3` of 2027-01-01 (1,728 advisories), against 940 crates. Result: **no
  vulnerabilities**, and 14 warnings (unmaintained or unsound): `atomic-polyfill`, `cgmath`
  (two), `chrono`, `paste` and `heapless` 0.7.17 (eight). None is an `iroh`, `swarm-discovery`,
  `pakery` or `curve25519-dalek` crate. The repository's `.cargo/audit.toml` still ignores
  RUSTSEC-2026-0620, for `curve25519-dalek` 4.1.x. Its advisory lists 4.1.4 as patched, so with
  4.1.4 locked that ignore is no longer needed. It is left alone here.
- **OSV** (`api.osv.dev`, `/v1/querybatch`, crates.io, on the same day), each the version in
  `Cargo.lock`: `iroh` 1.7.0, `iroh-relay` 1.7.0, `iroh-base` 1.7.0, `iroh-dns` 1.7.0,
  `iroh-mdns-address-lookup` 0.6.1, `swarm-discovery` 0.6.6, `pakery-core` 0.6.2, `pakery-cpace`
  0.6.2, `pakery-crypto` 0.6.2, `curve25519-dalek` 5.1.1 and `curve25519-dalek` 4.1.4: **no
  advisory for any of them.** The API does not report a database version.
- RUSTSEC-2026-0620 (AVX-512) is fixed in 4.1.4 and 5.1.0 and later. 5.1.1 and 4.1.4 are the
  locked versions, so it does not apply. The requirement of 5.1.0 or later for the CPace crates
  stands.
- Not done: the vectors were not run again, and crates that are not named above (`noq`,
  `noq-proto`, `rustls`, the relay's) were covered only by `cargo audit`.

## What must be decided to accept this

Decisions 4 to 6 are security policy, which is the owner's.

Questions 1, 2 and 3 are accepted with the proposed answers for delivery step 2, the library with no
network use ([#1825](https://github.com/tuna-os/tuna-desktop/issues/1825)). This is an agent's ruling
on the maintainer's behalf, not an independent audit. Questions 4, 5, 6 and 7 are **not** decided.

| # | Question | Proposed answer |
|---|---|---|
| 1 | p2panda-net or plain iroh? | Plain iroh. Look at p2panda-net again if help ever needs contacts that persist |
| 2 | Is a long pasted or scanned invitation acceptable, with no rendezvous server? | Yes. A short spoken code over the internet needs a server that someone runs |
| 3 | Must both sides set the same relay? | Yes. An invitation never chooses which server the helper's machine contacts |
| 4 | Are the unaudited CPace crates acceptable beyond the LAN? | Yes, for attended help, with the pins kept and the vectors and known vulnerabilities checked again in step 3's review. The host runs the exchange only for a caller that names the invitation identifier. *Ready for the owner: the known-vulnerability check is [done](#known-vulnerability-check) and found none; the vectors passed in step 3's review and are not run again; the cap on pre-proof connections is built. Not decided, and an agent's work, not an audit.* |
| 5 | Are NAT traversal probes to any address acceptable, with the path check gone? | Decide on step 3's measurements. The recommendation is yes if the probes stay within the bounds above; otherwise iroh needs a change before step 4. *Ready for the owner: the probes exceed the bounds (19 and 22 against 10 and 18); iroh's API can lower the offered addresses to 8, now set, but not the 9 probes a round or non-global addresses, so the [named iroh change](#security-review-of-step-3) is the alternative. The proof judges the counts. Not decided* |
| 6 | May remote input reach unlocked shell prompts over the internet? | Not decided here, and not assumed. Ship view only. Control needs its own ruling: either accept the risk for attended internet use, or first make the prompts refuse remote input, with its own gate *(to verify that the compositor can tell this input from other remote desktop input)* |
| 7 | Is an agent's security review enough for each step? | Yes for view only, recorded as not an independent audit. Ask for an audit by a person before control over the internet |

## Consequences

- Help works across networks only for people who have, or are given, a relay.
- The LAN path keeps its limits and behaviour.
- The first version is view only, which is less than Quick Assist.
