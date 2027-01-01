# ADR 0036: Threat model for setting up a new device

- Status: Accepted by the owner on 2026-12-30, for the file transfer only. The findings of a review by Claude on
  2026-12-30 are applied; it was not an independent audit by a person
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
of Replace could leave sessions on both computers or lose data. A
[spike](../../.spektacular/specs/20261228200002-new-device-later.md#spike-result-copied-logins-2026-12-29)
with test accounts then showed that copied logins work for what it tested, with requirements.

## Decision

1. Phase 1 transfers only a list with no passwords or tokens: accounts (provider, server,
   address), Flatpak apps and allow-listed settings. Signing in stays each provider's own flow.
2. The list is carried by an unencrypted file, and in no other way. The file is readable only by
   its owner, saving it shows a warning, and the new computer suggests deleting it afterwards.
   The owner accepted that it is unencrypted.
3. The reader treats the list as untrusted and checks values as well as names, by the
   [rules in the spec](../../.spektacular/specs/20261228200001-new-device-transfer-list.md#values).
4. Typed-code pairing is not approved here. It needs a new revision of this record, once its
   [design](../../.spektacular/specs/20261228200002-new-device-later.md#typed-code-pairing)
   without identity keys exists.
5. An app whose remote the new computer lacks is listed as plain text for manual setup, with no
   install button or link.
6. Replace is not approved here. It is gated on the spike's requirements, on the problems under
   [Must solve before Replace](../../.spektacular/specs/20261228200002-new-device-later.md#must-solve-before-replace),
   and on a new revision of this record.

Added 2026-12-30, at the owner's request ("allow transfer from a normal gnome installation"):

- The list also names the GNOME Shell extensions that are on. The new computer turns on Tuna's
  equivalent from a table of its own; a name in the list selects a row and is written nowhere.
- The old computer may be any GNOME one, with the app as a Flatpak that only saves. Its sandbox
  reads the computer's `/usr`, the person's dconf database and extensions, and the Flatpak
  installations, all read-only, and has no permission to run programs there or to write settings.
  It can read every setting the person has, and writes only the list, through the file portal.

## Threat model for phase 1

Assets: the list (it reveals addresses, servers and apps) and the integrity of the new
computer.

| Attacker | Guarantee | Not covered |
|---|---|---|
| Reader of a lost or copied file | Gets no password or token; server addresses carry no credentials, query or fragment | A secret in a server path that the person reviewed and kept. Learns addresses, servers and apps; can use them for phishing |
| Author or editor of a file | Cannot run commands, add a Flatpak remote, set a key or value outside the rules, name a file to load, or offer a server without `https`; the person sees apps and each server's real host before applying | A person who confirms an attacker's server or an unwanted app from a known remote |
| Another process of the same user | None; the owner accepted this for phase 1 | Native processes of the same user can read or change the list and the settings. This follows [ADR 0010](0010-same-uid-trusted-identity.md), accepted for v1 on 2026-12-30 |

## Alternatives

- **Build Replace first.** Rejected for now: it moves every credential, with open ways to
  duplicate or lose them.
- **Encrypt the file with a passphrase.** Not chosen: it holds no password or token, and the
  person would have to carry one more secret between the computers.
- **Pair over the network in phase 1.** Deferred: its guarantees would come from ADR 0023's
  handshake, which must change first because a new computer has no identity key.
- **Send Wi-Fi passwords in phase 1.** Rejected: it makes the file carry secrets.
- **QR and an Android app first.** Deferred: a new platform before the list exists.

## Consequences

- People still sign in to each account on the new computer.
- The person has to carry the file, even between two computers on one network.

## Evidence

No transfer code exists. Checked for the review on 2026-12-30:

- libxkbcommon 1.6.0 compiled a keymap from a file outside its directory when given a layout
  name with `../`. `apply_keyboard_settings` in `crates/compositor/src/windows.rs` passes layout
  names to it unchanged. This was not tried in a Tuna session.
- `flatpak install` opens a first argument ending in `.flatpakref` as a file or URL
  ([source](https://github.com/flatpak/flatpak/blob/main/app/flatpak-builtins-install.c)). This
  was read, not run.
- `crates/assist` takes a p2panda `VerifyingKey` from each side
  (`crates/assist/src/pairing.rs`).
