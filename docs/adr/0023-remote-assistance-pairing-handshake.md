# ADR 0023: Pairing handshake for remote assistance

- Status: Proposed; needs a security review before any code
- Date: 2026-12-23
- Owner: project
- Related: [#1825](https://github.com/tuna-os/tuna-desktop/issues/1825),
  [ADR 0022](0022-attended-remote-assistance.md) (decision 6 asks for this
  record), [ADR 0004](0004-no-split-preserve-seams.md) (one repository),
  [ADR 0010](0010-same-uid-trusted-identity.md) (same-user trust limits),
  [design](../design/remote-assist.md)

Nothing here is implemented. Facts about crates and specifications were read on 2026-12-23 from
crates.io, the published crate source, the RFC Editor, the IETF datatracker and the Arch, Fedora
and nixpkgs package data. *(to verify)* marks what was not checked.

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
| `pakery-cpace` with `pakery-crypto` | 0.6.2 (2026-10-26) | MIT OR Apache-2.0 | Repository states it is not independently audited | No | States draft 21 for ristretto255, though one line of its crate documentation still says draft 18. The repository's tests carry the draft's B.3 vectors; the generator, K and session key values match the draft's text, but the tests were not run here |
| `opaque-ke` | 4.0.1 (2025-11-03); 5.0.0-pre.0 (2026-11-13) | Apache-2.0 OR MIT | Yes: NCC Group, June 2021, on 0.5.0, with fixes in 1.2.0. Later releases are not covered by that statement | Yes, as part of its key exchange | States it is based on RFC 9807; conformance *(to verify)* |

## Decision (proposed)

**Use CPace**, in initiator/responder mode, with ristretto255 and SHA-512, over the normalised
code. Then confirm the key in both directions, then have each p2panda identity key sign the
transcript. We design no new primitive.

The proposed crate is `pakery-cpace`: of the balanced candidates checked, only it targets the
current text. It is young (first released 2026-03), little used and unaudited, so the review must
read its CPace and ristretto255 code, and we pin the exact version. If the review rejects it, the
fallback is another implementation that passes the draft's vectors, not one of the older variants.

The PAKE password is the ten canonical characters, upper case, without the hyphen. The helper is
the initiator. iroh's TLS has already proved both endpoint keys, so each side knows them before
message 1.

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

### Requirements

1. **Transcript.** It binds a protocol name and version, both roles, both p2panda identity keys,
   both transport endpoint keys, and an invitation identifier of 16 random bytes drawn
   independently of the code. CPace's channel identifier holds the name, version and endpoint keys
   in role order. Its session identifier (`sid`) is **new for every run**: the invitation
   identifier, then the helper's nonce. Both sides thus add randomness, as draft 21, section 10.9,
   suggests, and the host refuses a nonce already used with this invitation. The host's nonce is
   its associated data. The confirmation keys derive from this `sid` and CPace's output key. The
   identity signatures cover all of that, both CPace shares and both identity keys. Every
   variable-length field is length-prefixed.
2. **Roles.** Host and helper differ in every keyed or signed message. A side refuses its own
   share, endpoint key or identity key coming back.
3. **Authentication.** Neither side treats the peer as authenticated, shows its identity or
   records a claim until key confirmation *and* the peer's identity signature have both succeeded.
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
    use and are absent from errors and debug output.

### Accepted trade-off

Anyone on the LAN can end a waiting invitation with five attempts, in about a second, and can do
it again to the next one. **This is still accepted**, as in ADR 0022: the attacker gains no
access, the host is told why, and the alternative is more guesses. On a hostile network the
feature may simply not work.

## Gaps in today's code

### `Invitation::claim` compares a typed code

[`Invitation::claim`](../../crates/assist/src/invitation.rs) takes the code the helper typed. In a
PAKE the host never receives it. The library needs this shape instead:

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

[The interface](../../crates/identityd/src/service.rs) has no signing method. Two ways to add one:

| | Sign each transcript (recommended) | Vouch for a session key |
|---|---|---|
| What is signed | One pairing: this peer, these endpoints, this invitation | A temporary key, which then signs pairings |
| If it leaks | Useless elsewhere | Lets its holder act as the person until it expires |
| Cost | One D-Bus call per pairing | Expiry by wall clock, and a chain for the peer to check |

We recommend a method that takes fields, never a message to sign:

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
bus's `ProcessFD` where there is one, is the installed, root-owned `tuna-assisted`. That stops
sandboxed apps and processes that only claim the name. It does not stop a native process of the
same user, which can start the real binary with `LD_PRELOAD`.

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
we pin both exactly and the review covers them. Their source shows that they can meet requirement
6, but not with the defaults:

- Both sides set our `service_name` (default `irohv1`). The host's instance name is its endpoint
  key, and the invitation identifier goes, as text, in iroh's user data, published as a TXT
  attribute. The rest is the endpoint's addresses, and a relay URL if it has one; ours has none.
- The helper sets `advertise(false)` (default on): it publishes nothing, but still sends queries.
- The host removes the lookup when the invitation stops waiting, even if a connection lives on.

**Runtime and toolchain.** p2panda-net and iroh both need tokio, so `tuna-assisted` stays its own
process, away from `tuna-identityd`. p2panda-net 0.8.3 declares `rust-version` 1.96; iroh 1.7.0 and
the mDNS crate declare 1.91. Most CI jobs use rustup's `stable`, 1.100.1 today, which
`measured-coverage.yml` pins. The packaging jobs in `ci.yml` use the distribution's Rust: 1.100.1
in Arch and Fedora 45, and 1.99.1 in the nixpkgs that `flake.lock` pins. All are new enough today;
step 3 checks again, because those jobs would build `tuna-assisted`.

**No relay and no outside service.** The endpoint starts from iroh's `Minimal` preset, with
`RelayMode::Disabled`, the port mapper disabled, and the mDNS crate as the only address lookup. The
`N0` preset is forbidden, and so is `N0DisableRelay`: despite its name it still publishes to and
resolves from Number 0's DNS service. The gate in step 3 must prove this on the network, not from
the configuration.

## Delivery order after the review: one pull request per step, each with tests and a gate

1. **The handshake as a transport-free state machine** in `crates/assist`, with the new attempt
   API. Not installed. Tests: wrong code, reflection, swapped identity key, changed transcript,
   replay, a reused helper nonce, a different `sid` in each run of one invitation, early abort,
   expiry during the handshake, and the CPace draft's ristretto255 vectors.
2. **The signing method** in `tuna-identityd`. Tests: the exact signed bytes, bad lengths and
   roles, a refused caller, and no overlap with binding signatures.
3. **The `tuna-assisted` service** with LAN discovery. A CI proof runs two instances on an isolated
   network: they pair and a wrong code does not. A packet capture shows no relay, unicast DNS or
   gateway traffic, only requirement 6's fields in the host's mDNS records, no record once the
   invitation stops waiting, and only queries from the helper.

## Consequences

- The parity row [P-EX-ASSIST](../parity/P-EX-ASSIST.md) does not change until code lands.
  Consent, viewing, control and internet use remain later slices.
- We take on an unaudited cryptography crate, or wait for a better one, and two mDNS crates.

## Questions for the security review

1. Is CPace draft 21 the right choice before its RFC is published? *Proposed: yes. Pin the draft
   version in the protocol name, and recheck the vectors when the RFC appears.*
2. Are `pakery-cpace` 0.6.2 and the two mDNS crates acceptable without an audit, after a review of
   the code we use? *Proposed: yes, for LAN-only use, with exact version pins.*
3. Should the helper confirm first, although a false host then gets one guess per typed code?
   *Proposed: yes, with 50 bits and no automatic retry.*
4. Do endpoint keys in the channel identifier and a `sid` per run bind the PAKE to the QUIC
   connection, or is a TLS exporter value also needed? *Proposed: enough, because iroh
   authenticates both keys, the host's key is made for one invitation and no `sid` repeats.*
5. May identity keys be sent only after key confirmation, covered by the signatures but not the
   PAKE? *Proposed: yes. It hides them from anyone without the code.*
6. Is counting an attempt before message 2, with at most two at once, the right rule? *Proposed:
   yes.*
7. How does a helper choose between several waiting invitations, when mDNS names nobody?
   *Proposed: both screens show a short label made from the public invitation identifier, and the
   person picks it. The label is not a secret.*
8. Is a caller check that does not stop native processes of the same user enough for the signing
   method? *Proposed: yes, within ADR 0010's limits.*
