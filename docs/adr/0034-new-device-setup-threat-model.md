# ADR 0034: Threat model for setting up a new device

- Status: Proposed; needs the owner's security review
- Date: 2026-12-29
- Owner: project
- Related: [#3569](https://github.com/tuna-os/tuna-desktop/issues/3569),
  [ADR 0023](0023-remote-assistance-pairing-handshake.md) (pairing handshake),
  [ADR 0010](0010-same-uid-trusted-identity.md) (same-user trust limits),
  [phase 1 spec](../../.spektacular/specs/20261228200001-new-device-transfer-list.md),
  [later work](../../.spektacular/specs/20261228200002-new-device-later.md)

## Context

The owner's goal has two modes: Replace moves login sessions to a new computer and wipes
them from the old one; Add copies none. An independent review found that the first drafts
of Replace could leave sessions on both computers or lose data, and that whether a copied
login works at all is untested.

## Decision

1. Phase 1 transfers only a list with no secrets: accounts (provider, server, address),
   Flatpak apps and allow-listed settings. Signing in stays each provider's own flow.
2. The list is carried by file first, then over a typed-code pairing on the local network.
3. The reader treats the list as untrusted, however it arrived.
4. Replace is gated on a spike on copied logins, on the problems under
   [Must solve before Replace](../../.spektacular/specs/20261228200002-new-device-later.md#must-solve-before-replace),
   and on a new revision of this record.

## Threat model for phase 1

Assets: the list (it reveals addresses, servers and apps) and the integrity of the new
computer.

| Attacker | Guarantee | Not covered |
|---|---|---|
| Reader of a lost or copied file | Gets no credential | Learns addresses, servers and apps; can use them for phishing |
| Author or editor of a file | Cannot run commands, add a Flatpak remote or set a key outside the allow-list; the person sees apps and servers before applying | A person who confirms an attacker's server or an unwanted app from a known remote |
| Passive listener during pairing | Cannot read the list or test guesses of the code | That a setup is happening, addresses, timing |
| Active man in the middle | Cannot join or alter a pairing without the code; guesses are limited | Blocking or delaying |
| Person who talks the owner into typing their code | The old computer shows the list before sending | A person who confirms anyway receives the list |
| Sandboxed app | Cannot start a pairing | Native processes of the same user (ADR 0010) |

## Alternatives

- **Build Replace first.** Rejected for now: it moves every credential on a premise that
  is untested, with open ways to duplicate or lose them.
- **Send Wi-Fi passwords in phase 1.** Rejected: it makes the file and the pairing carry
  secrets.
- **QR and an Android app first.** Deferred: a new platform before the list exists.

## Consequences

- People still sign in to each account on the new computer.
- Typed pairing needs `crates/assist` changed so it does not require p2panda identity
  keys. That code was reviewed as it is, so the change needs a new security review.
- Two computers with no shared network use the file.

## Evidence

None from running code. `crates/assist` takes a p2panda `VerifyingKey` from each side
(`crates/assist/src/pairing.rs`).
