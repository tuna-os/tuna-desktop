# ADR 0022: Attended remote assistance over p2panda

- Status: Accepted for the invitation slice, as directed on
  [#1825](https://github.com/tuna-os/tuna-desktop/issues/1825). The mechanism
  is revisable.
- Date: 2026-12-23
- Owner: project
- Related: [#1825](https://github.com/tuna-os/tuna-desktop/issues/1825),
  [design](../design/remote-assist.md),
  [ADR 0004](0004-no-split-preserve-seams.md) (one repository),
  [ADR 0011](0011-lock-auth-and-capture-grant-lifecycle.md) (capture grants),
  [ADR 0023](0023-remote-assistance-pairing-handshake.md) (pairing handshake,
  accepted), [capture security](../capture-security.md)

## Context

GNOME can serve a desktop over RDP, but it has no equivalent of Windows Quick
Assist: a short code that lets one chosen person help, once, with the consent
of the person at the machine. The design proposes that product layer over
p2panda and left four questions to the owner. This record answers them and
fixes the rules for the first slice.

## Decision

1. **Relays: a setting with no default relay.** The first networked slice is
   LAN-only. Internet use and any relay choice wait for slice 4 of the design.
2. **Attended help only.** Unattended access is out of scope and needs its own
   ADR.
3. **Host UI: a small standalone app first.** A Settings row may follow
   [#367](https://github.com/tuna-os/tuna-desktop/issues/367).
4. **A helper on other desktops is a test client only** until the host side
   works.
5. **The crate stays in this workspace** (ADR 0004) and imports no workspace
   crate, so a later split is a file move. The one exception is the transport,
   `crates/assisted`, which imports `tuna-assist` for the handshake; the two
   would move together.
6. **The short code is never exposed to offline guessing.** The networked slice
   must not derive a publicly discoverable topic, or a value a guess can be
   checked against offline, directly from the code. It must use a reviewed
   password-authenticated key exchange or an equivalent, and prove possession
   of both p2panda identity keys. That handshake gets its own security review
   and is not part of this slice.

**The invitation.** `crates/assist` (`tuna-assist`) is a library with only this:

- A code is ten characters of Crockford base32 (50 bits) from the operating
  system's secure random source, shown as `XXXXX-XXXXX`. Reading one accepts
  lower case, spaces and hyphens, and takes O as 0 and I or L as 1. Any other
  character or length is refused.
- An invitation belongs to the host's key and can be claimed for 10 minutes
  on a monotonic clock. It is waiting, claimed by one helper key, or ended:
  cancelled, expired, or after too many wrong codes.
- The right code binds the invitation to the helper's key and is consumed.
  Every later claim is refused, also from the same key. The host's own key is
  refused.
- Codes are compared in constant time. The fifth wrong code ends the
  invitation, whichever keys the wrong codes came from. Text that is not a
  well-formed code never reaches the comparison and is not counted.
- The 10 minutes limit the wait for a helper. A claim made in time stays bound
  until the host cancels it.
- Debug output and errors never contain the code.

*Since this record:* the pairing handshake of
[ADR 0023](0023-remote-assistance-pairing-handshake.md) replaced the comparison
of codes. A run counts as a wrong code when it begins, unless it claims the
invitation, and only a run that has authenticated the helper's key can claim.

**What a claim is not.**

- It does not authenticate the helper's key. The caller must have done that,
  and no transport does so yet.
- It is not consent. The library has no "may view" or "may control" state.
  Consent to share the screen or accept input stays with the desktop portal.

## Consequences

- Nothing is user-visible, networked or installed after this slice.
- Anyone who can reach a waiting invitation can end it with five wrong codes.
  That is preferred to more guesses: the host creates a new one. The networked
  slice decides who can reach it.
- Ten characters are longer to read aloud than Quick Assist's six digits. This
  replaces the design's "two words and a number", which was never verified.
- The errors tell the host why a claim was refused. The security review of the
  handshake decides how much of that a remote peer may learn.
