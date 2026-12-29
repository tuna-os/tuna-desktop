---
created_date: "2026-12-28"
document_status: draft
---

# Feature: 20261228200002-new-device-group-and-sync

## Overview

Part of epic [#3569](https://github.com/tuna-os/tuna-desktop/issues/3569). This spec covers the **device identity and sync layer**: what happens after a new device has been paired. iroh and the QR code make the first connection. From then on the person's devices form a **device group** on p2panda. The group records which devices are the person's, removes lost ones, keeps the setup list (accounts, apps, settings, Wi-Fi) in step, and lets an old device hand its configuration and logins to a new one.

The owner's requirement (2026-12-28) is that **the old device, a phone or a laptop, transfers all configuration and logins to the new one**. This spec meets it: every login the old device can legitimately provide ends up working on the new device without retyping, and every item that cannot is named. "Transfer" does not always mean "copy the same token" (see [Logins](#logins-how-each-kind-reaches-the-new-device)).

Pairing, network bring-up, tailnet enrolment and the per-service sign-in screens are other parts of the epic. This spec defines only what they can rely on from the group.

## Recommendation

1. **Give every device its own key.** Do not use one shared identity key as the device identity.
2. **Keep the existing person identity** (`tuna-identityd`'s p2panda key, bound to the Matrix ID) for "who is this person" towards other people. It does not decide which devices are in the group.
3. **Use p2panda for membership and for the shared, non-secret records**, over iroh.
4. **Never put secrets in the replicated log.** The log holds a reference. The secret moves directly between two current members, sealed to the receiver.
5. **Matrix secret storage is a recovery aid**, not the sync layer.
6. **Gate the choice of `p2panda-spaces` on a measurement** (slice 1). The fallback is `p2panda-auth` plus `p2panda-encryption` directly.

### Own device keys against one shared identity key

| | One shared identity key on every device | A key per device in a group |
|---|---|---|
| Removing a lost device | Impossible without replacing the person's identity everywhere | Remove one member; the others carry on |
| Telling devices apart | Cannot: they are the same author, the same network node | Each change is signed by the device that made it |
| Transport and logs | One key is at once the iroh node ID, the log author and the group actor in p2panda ([`credentials.rs`](https://github.com/p2panda/p2panda/blob/main/p2panda/src/credentials.rs)), so two devices sharing it would collide on both (inference, not tested) | Matches p2panda's model; nested groups are its documented multi-device pattern ([spaces README](https://github.com/p2panda/p2panda/blob/main/p2panda-spaces/README.md)) |
| Private keys moving | The seed is copied to every new machine | Never moves. Matches the epic principle |
| Work needed | None: it is today's behaviour | A new group, enrolment, removal and recovery |

The gtk-office-suite spike reached the same point: with p2panda, "a key is a device" ([RFC-0007](https://github.com/tuna-os/gtk-office-suite/blob/main/docs/rfc/0007-p2panda-messaging.md)).

### Alternatives for the sync layer

| Option | What it gives | Why not as the sync layer |
|---|---|---|
| **p2panda** (recommended; owner direction) | Offline-first signed logs, group membership with roles and removal, group encryption, sync over iroh | Pre-1.0, no audit, catch-up cost (below) |
| Matrix account data and secret storage (4S) | Works when the other device is off; already used for the identity key backup (`crates/identityd/src/backup.rs`) | Needs a Matrix account and server. No device membership: whoever has the recovery key reads everything, and it cannot be revoked per device. Our own schema and conflict handling would be needed. [Spec: secret storage](https://spec.matrix.org/v1.19/client-server-api/#secret-storage) |
| [Keyhive](https://github.com/inkandswitch/keyhive) | Capability delegation and continuous group key agreement, designed for local-first | Its README says pre-alpha, not for production, unaudited. Its [threat model](https://github.com/inkandswitch/keyhive/blob/main/design/threat_model.md) records that a revoked member can currently re-insert a key. Revisit later |
| Plain [iroh-docs](https://github.com/n0-computer/iroh-docs) (0.101.0) | Small signed key-value sync on iroh, simple and fast for tiny data (speed not measured) | Writing is granted by sharing one namespace key, so there is no per-device removal. Membership, encryption for members and revocation would all be ours to design. Not in [iroh-ffi](https://github.com/n0-computer/iroh-ffi)'s Kotlin bindings |

## State of p2panda (read 2026-12-28)

- **Version.** 0.8.3, released 2026-12-08 ([releases](https://github.com/p2panda/p2panda/releases)). 0.8.0 through 0.8.3 landed within a month. The [README](https://github.com/p2panda/p2panda/blob/main/README.md) says the APIs are not stable for production before 1.0. tuna-desktop already depends on `p2panda-core` 0.8.3 and `iroh` 1.7.0.
- **Format churn.** 0.8.1 moved ciphertext and key bundles into the operation body; 0.8.3 fixed a database migration broken since 0.8.0 ([CHANGELOG](https://github.com/p2panda/p2panda/blob/main/CHANGELOG.md)).
- **`p2panda-auth`.** Group CRDT with Pull, Read, Write and Manage levels, nested groups, and a "strong removal" resolver. Two managers removing each other at once are both removed ([README](https://github.com/p2panda/p2panda/blob/main/p2panda-auth/README.md)). The resolver may change to "apply all removes" ([#1669](https://github.com/p2panda/p2panda/issues/1669)). Its source notes that group-as-manager is not yet supported in concurrent resolution ([`resolver.rs`](https://github.com/p2panda/p2panda/blob/main/p2panda-auth/src/group/resolver.rs)).
- **`p2panda-encryption`.** A data scheme (shared group key, rotated on removal, old keys kept) and a message scheme (ratchet, forward secrecy). **Not audited**; group control messages are **unencrypted**, so someone on the path can see which keys are members ([README](https://github.com/p2panda/p2panda/blob/main/p2panda-encryption/README.md)).
- **`p2panda-spaces`.** Combines the two, using **only the data scheme** ([`Cargo.toml`](https://github.com/p2panda/p2panda/blob/main/p2panda-spaces/Cargo.toml)). So there is no forward secrecy for content, and a newly added member can read the history. Pre-key bundles last 90 days and rotate at 60 ([`config.rs`](https://github.com/p2panda/p2panda/blob/main/p2panda-spaces/src/config.rs)).
- **High-level `p2panda` crate.** `Node` with `create_group` and `create_space`, add, remove, promote, demote, and a compact member encoding meant for QR codes (0.8.0). The store is SQLite; we found no at-rest encryption in `p2panda-store`. The sync block list for removed members is kept in memory and rebuilt on subscribe ([`authoriser.rs`](https://github.com/p2panda/p2panda/blob/main/p2panda/src/spaces/authoriser.rs)).
- **Performance.** gtk-office-suite [re-measured 0.8.2](https://github.com/tuna-os/gtk-office-suite/blob/main/docs/rfc/0004-spike-c-p2panda-082-results.md) on one machine, loopback: a reader caught up on 100 spaces entries in about 0.65 s, 300 in about 7 s, and **1,000 in 95 to 102 s with 359 to 462 MB received**. The cause, an in-memory orderer that keeps every message, was still in the source. 0.8.3 was not measured, and the low-level binding used there is not the `Node` API. The same report measured that content published by a member that has not yet applied a removal is readable by the removed member.
- **Android.** No official Kotlin bindings. [p2panda-ffi](https://github.com/p2panda/p2panda-ffi) targets Python, Go and Node.js; [p2panda-gobject](https://github.com/p2panda/p2panda-gobject) targets GLib. Open Android-related items: network change notification ([#1266](https://github.com/p2panda/p2panda/issues/1266)) and DNS resolver control ([#1672](https://github.com/p2panda/p2panda/issues/1672)). iroh itself publishes Kotlin bindings ([iroh-ffi](https://github.com/n0-computer/iroh-ffi)). **Not verified:** that p2panda 0.8.3 builds and runs on Android.
- **Use in tuna-os.** [tuna-remote](https://github.com/tuna-os/tuna-remote) pins 0.8.3 and uses `p2panda-auth`, `-discovery`, `-encryption` (HPKE), `-net` and `-store` behind one [boundary module](https://github.com/tuna-os/tuna-remote/blob/main/crates/tuna-remote-protocol/src/p2panda_boundary.rs). It does not use `p2panda-spaces`.

## Design

### Keys and binding

| Key | Where | Purpose |
|---|---|---|
| Device key (p2panda signing key and identity key) | One per device, made there, never leaves it. Desktop: Secret Service through oo7. Android: wrapped by the Android Keystore | iroh node ID, log author, group member |
| Person identity key | As today: oo7, backed up to 4S as `org.tunaos.p2panda.identity` | Towards **other people**: the signed Matrix binding `org.tunaos.p2panda.keys` |
| Matrix cross-signing keys and `tuna-identityd`'s Matrix device | As today, one Matrix device per machine | Verifying the binding |

- A device joins only when a current member adds it, after the pairing code is confirmed and the old device is unlocked.
- The group's founding record is signed by the person identity key, so a device that restored that key from 4S can tell the person's own group from another. That signature never grants membership.
- **Device keys and the group are not published** in the Matrix profile. The binding stays as it is, including [PR #3566](https://github.com/tuna-os/tuna-desktop/pull/3566)'s app keys ([ADR 0033](https://github.com/tuna-os/tuna-desktop/blob/main/docs/adr/0033-app-keys-in-identity-binding.md), proposed).
- ADR 0033 leaves a limit: the last machine to publish drops the others' app keys. The group fixes the input to that: each device records its app public keys in the group, so whichever device publishes can publish the union, using only entries authored by current members. Each app signature is still checked as ADR 0033 says.

### What is synced

| Item | In the replicated records | Secret part |
|---|---|---|
| Devices | Name, type, added when and by which device, last seen | none |
| Online accounts | Provider, address, server, enabled features | tokens and passwords |
| Apps | Flatpak app ID, remote, branch, installed or removed | app data: not synced |
| Settings | An explicit allowlist of GSettings keys. Machine-specific keys (displays, input hardware, power) are excluded | none allowed |
| Wi-Fi | SSID, security type, autoconnect | PSK or enterprise password |
| SSH and service keys | Public keys and where they are authorised | private keys never move |

Records are last-writer-wins per item, with deletions kept as markers. The person can turn each category off per device.

### How secrets are protected

- A record says that a secret exists, with its kind and version. It never contains the secret.
- A member that needs it asks another member over a direct, authenticated iroh stream. The sender checks that the requester is a **current** member in its own state, seals the secret to that device (HPKE, as tuna-remote does), and sends it once. The relay sees only encrypted traffic.
- The receiver stores it in its own keyring or in NetworkManager, never in the p2panda store.
- A secret that is deleted or changed is not left behind in an append-only history.
- A device can be marked "keep a copy of passwords", so that a phone can act as the old device when the laptop is gone. It is off until the person turns it on.
- The p2panda store holds key material without at-rest encryption, so it lives in a directory readable only by its service, and the private device key is kept in the keyring rather than the database. **Not verified:** that the `Node` API allows this without persisting the key in the store.

### Logins: how each kind reaches the new device

| Kind | Examples | How | Revocable alone |
|---|---|---|---|
| Fresh session approved from the old device | Matrix (QR sign-in, [MSC4108](https://github.com/matrix-org/matrix-spec-proposals/pull/4108), in proposed final comment period), Nextcloud Login Flow v2, Tailscale, a new SSH key | New session or key on the new device; approved on the old one; nothing typed | Yes |
| Reusable secret | Wi-Fi password, app passwords, IMAP password, keyring items | Copied as above | Only by changing the password |
| Copy-only session | OAuth refresh tokens where no second sign-in can be approved, browser cookies, app session files | Copied only when the person ticks it, labelled "shared with your old device" | No, and a provider that rotates tokens may sign one device out |
| Must not be copied | Device keys, Matrix crypto store, Tailscale node key, `machine-id`, passkeys or keys held in a TPM or security key | Never. Listed as "set up again", with the step to take | n/a |

This departs from the epic principle "tokens are not copied" only in the third row. It is how "all logins" is met where no fresh sign-in exists, and needs the owner's confirmation (open question 1).

**Limits of a phone as the old device.** An Android app cannot read other apps' logins, and we assume it cannot read saved Wi-Fi passwords (not verified). A phone can transfer what it holds as a group member and can approve fresh sign-ins. It cannot collect logins it never had.

### Adding, removing, losing, recovering

- **Add.** Pairing over iroh exchanges the new device's member bundle; the old device adds it with Manage access; the new device reports each item as done, needs you, or cannot.
- **Remove.** Any current device can remove another. Removal stops sync and secret requests from that key and rotates the group key. It does not erase what the device already has. The screen says so and lists what to change: Wi-Fi passwords, copied sessions, app passwords.
- **Lost or stolen.** Removal, plus a checklist built from the records: revoke the Matrix device, remove the Tailscale node, delete its SSH key from servers, change the listed passwords. Offer to replace the person identity key and recovery key, because the lost device held the identity seed.
- **A thief with an unlocked device** has Manage access and can try to remove the others. Under strong removal, two devices removing each other are both removed. The answer is **start a new group** from a trusted device and re-enrol the rest. Nothing in a serverless design lets one manager always win.
- **All devices lost.** Restore the person identity from 4S, start a new group, sign in again. Optionally (open question 3) restore the non-secret setup list from an encrypted snapshot in Matrix account data.
- **Long offline.** A device back after its pre-keys expired publishes new ones before it can be re-keyed (behaviour not verified).

## Threat model

Assets: the device keys, the person identity key, the secrets in the table above, the membership list and the setup list.

| Attacker | Guarantee | Not covered |
|---|---|---|
| Someone on the network or a relay | Cannot read records or secrets; cannot add a device | Sees addresses, timing, sizes, and group control messages, which name member keys |
| Someone who photographs the QR code | Cannot join without the code confirmed on both screens and approval on the old device | Delaying or blocking pairing |
| Removed or lost device | Gets no later records or secrets from devices that know of the removal | What it already holds. A device that has **not yet heard** of the removal may still send it records (measured upstream). Secret transfer checks membership at the sender, which narrows but does not close this |
| Thief of an unlocked member device | Destructive actions ask for local authentication first | Code running as that user can read keys and act as the device ([ADR 0010](../../docs/adr/0010-same-uid-trusted-identity.md)) |
| Malicious homeserver | Cannot join the group, which does not depend on Matrix for membership. Cannot read a 4S snapshot without the recovery key | Withholding or replaying account data; replaying an older binding (ADR 0033) |
| Sandboxed app | No access to the group, its keys or secrets | An app the person approved keeps its own key and data |
| Holder of the recovery key | Can restore the identity and any snapshot | Cannot by that alone join the group |

A security review of this design and of the code that moves secrets is required before release (epic slice 1).

## Requirements

- [ ] **A key per device**
  Each device makes its own key, which never leaves it.
- [ ] **Person approval to join**
  A device joins only after a code is confirmed on both devices and the old device is unlocked, and never in the background.
- [ ] **All configuration and logins offered**
  A transfer offers every account, app, allowed setting, Wi-Fi network and login the old device holds, all selected by default except copy-only sessions, and lists exactly what will be sent.
- [ ] **A result for every item**
  The new device reports each item as done, needs an action, or cannot be transferred, with the reason. Nothing is silently skipped.
- [ ] **Fresh sign-in where possible**
  A new session or key is made wherever the service allows approval from the old device.
- [ ] **Secrets outside the log**
  No password, token or private key is ever written to the replicated log, a profile field or any log file.
- [ ] **Secrets only between current members**
  A secret is sent directly, sealed to one current member.
- [ ] **Ongoing sync**
  Later changes to synced items reach the other devices when they can connect, including after being offline.
- [ ] **Removal**
  Any device can remove another, and the person is told what removal does not undo and what to change.
- [ ] **Recovery**
  The person can start a new group from one trusted device, or from none with the recovery key, without losing their Matrix identity.
- [ ] **Works without Matrix**
  Grouping, sync and transfer work with no Matrix account and no server of ours.
- [ ] **One isolated dependency**
  p2panda types stay behind one crate, with exact version pins, and stored data is versioned.

## Constraints

- p2panda is pre-1.0 and unaudited. No claim of audited or forward-secret sync is made.
- iroh stays the transport; the pairing handshake ([ADR 0023](../../docs/adr/0023-remote-assistance-pairing-handshake.md)) is reused, not redesigned.
- `tuna-identityd` stays the only holder of the person identity key.
- ADR 0010 applies: native processes of the same user are not defended against.
- Delivery between two devices needs both online at the same time. No store-and-forward is assumed.

## Acceptance Criteria

Tests run on two or three disposable VMs, plus an Android emulator or device for the phone criteria.

- [ ] **Join** Device B joins A's group after code confirmation; with a wrong code or no approval it receives no record.
- [ ] **Distinct keys** A and B have different keys, and B's private key appears nowhere on A or in traffic captured in the clear inside the test.
- [ ] **Transfer report** With a seeded account list, three apps, ten settings, two Wi-Fi networks, one app password, one Matrix account and one copy-only session, B ends with each item present and working or listed as needing an action.
- [ ] **No secrets at rest in the log** After the transfer, a search of every group database and service log for the seeded secret values finds nothing.
- [ ] **Sync after offline** A setting and an app changed on A while B is off appear on B within 30 s of B coming back on the same network.
- [ ] **Removal** After A removes B, later records and secrets do not reach B, including after B restarts and reconnects.
- [ ] **Stale member** With three devices, a test records what a removed device can get from one that has not heard of the removal. No secret is sent once the sender has applied it.
- [ ] **Mutual removal** Concurrent removal by two devices ends in a documented state, and starting a new group from one of them works.
- [ ] **Total loss** A fresh VM with the recovery key restores the identity key and starts a new group.
- [ ] **No Matrix** The join, transfer and sync criteria pass with no Matrix account.
- [ ] **Size** A group of 5 devices with 500 items and 2,000 past changes lets a new device catch up in under 30 s using under 50 MB, on loopback on the CI runner.
- [ ] **Phone** A phone member approves a fresh sign-in and hands a stored Wi-Fi password to a new laptop.

## Technical Approach

Non-binding direction.

- A user service (for example `tuna-deviced`) owns the p2panda node, the store and the group, and serves a host-only D-Bus API. Initial Setup, Settings and the greeter are its clients. Sandboxed apps get nothing.
- A `tuna-devicegroup` crate is the only place that imports p2panda, as in tuna-remote.
- Start with the `Node` API and one space. **Keep the space small:** publish only changes, and start a new epoch (new space, same members, current values only) after a measured message count, initially 200. If slice 1 shows this cannot meet the size criterion, use `p2panda-auth` for membership, `p2panda-encryption`'s data scheme for records, and our own latest-value exchange over iroh.
- Persist what must survive a restart (including removed members) rather than relying on in-memory block lists.
- For Android, share the Rust crate through UniFFI. Where that fails, the phone stays a broker over iroh in the first release and joins the group later.
- Record the device-key and group decision as an ADR, as the #3569 comment asks.

## Slices

1. **Spike and ADR.** Three nodes with the 0.8.3 `Node` API: add, remove, concurrent removal, catch-up time and bytes at 100, 500 and 2,000 changes, key storage, and an `aarch64-linux-android` build. Go or no-go on spaces.
2. **Laptop-to-laptop group.** Device key, join over the iroh pairing, account and app lists, device list.
3. **Secret channel.** Direct sealed transfer; Wi-Fi and keyring items; security review.
4. **Settings and ongoing sync.** Allowlist, per-category switches, offline merge.
5. **Removal and recovery.** Remove, lost-device checklist, new group, identity key replacement.
6. **All logins.** Per-service fresh sign-in (with the epic's Matrix, Nextcloud, Tailscale slices), then copy-only sessions if confirmed.
7. **Phone as a member.** Android binding, approve, keep a copy of passwords.
8. **App keys across devices** (with ADR 0033), and the optional 4S snapshot.

## Success Metrics

- In a scripted two-VM transfer, the person types no password or recovery key.
- Every seeded item is accounted for: working, needs action, or cannot, with 0 silent omissions.
- 0 secret values found in group databases and logs.
- The size criterion holds on each p2panda upgrade, checked in CI.

## Non-Goals

- Pairing UI, network bring-up, tailnet enrolment and the Android app's design.
- Copying home directory files, documents or app data. It may be a separate spec (open question 4).
- Sharing a group with other people; document collaboration; chat.
- A hosted relay or store-and-forward node.
- Remote wipe of a removed device.
- Changing the binding wire format.

## Open Questions

1. **Owner:** may copy-only sessions (browser cookies, OAuth refresh tokens) be copied, ticked by hand? "All logins" needs it; the epic principle forbids it. This spec assumes yes, off by default.
2. Should the person identity key stop being present on every device once the group exists, so that losing a device does not expose it? It would change how `tuna-identityd` and pairing sign.
3. Should a non-secret setup snapshot go into Matrix account data under 4S for total loss? Size limits are not verified.
4. Does "all config" include app data (`~/.config`, `~/.var/app`)? Flatpak apps using the Secret portal encrypt with a per-app secret, which would have to move with them (not verified).
5. Is a phone that cannot run p2panda acceptable in the first release as a broker only?
6. Should an always-on home machine be a member, to cover devices that are never online together?
7. Which browsers and apps count for "logins"? Each needs its own exporter; none has been surveyed.
8. Ask p2panda upstream about orderer pruning for spaces, and an audit date. An audit by Radically Open Security was described as pending in [February 2025](https://p2panda.org/2025/02/24/group-encryption.html); we found no report.
