---
created_date: "2026-12-28"
document_status: draft
---

# Feature: 20261228200001-new-device-transfer-list

Phase 1 of epic [tuna-os/tuna-desktop#3569](https://github.com/tuna-os/tuna-desktop/issues/3569).
Threat model: [ADR 0034](../../docs/adr/0034-new-device-setup-threat-model.md).
Everything after phase 1 is in [later work](20261228200002-new-device-later.md).
Nothing here has been built or run.

## Overview

A person setting up a new computer gets a **transfer list** from the old one: which
accounts they have, which apps and a few settings. The new computer installs the apps,
applies the settings and offers **Sign in** for each account with the address filled in.

The list holds **no secrets**: no password, token, cookie, key, keyring item, Wi-Fi
password or app data. Both computers stay as they are, so no session can end up on two.

The owner's two modes are still the goal: **Replace** moves sessions to the new computer
and wipes them from the old one; **Add** copies none. This phase is useful for both and
does neither's hard part.

## The list

A small versioned file.

| Part | Contents | On the new computer |
|---|---|---|
| Accounts | Provider, server, address | "Sign in" per account, prefilled |
| Apps | Flatpak app ID, remote name, branch | Install from a remote the new computer already has |
| Settings | The keys below | Apply |

Settings allow-list, enforced by the reader as well as the writer:

| Schema | Keys |
|---|---|
| `org.gnome.desktop.interface` | `color-scheme`, `accent-color`, `text-scaling-factor`, `clock-format`, `cursor-size` |
| `org.gnome.desktop.input-sources` | `sources`, `xkb-options` |
| `org.gnome.desktop.peripherals.touchpad` | `natural-scroll`, `tap-to-click` |
| `org.gnome.desktop.wm.preferences` | `button-layout` |

No key that holds a command or a file path is allowed. Adding a key is a reviewed change.

## Carrying it

1. **By file (first).** The old computer saves the list; the person carries it on a USB
   stick or any way they like; the new one opens it. It needs no shared network and no
   pairing. The file is not encrypted: it names addresses, servers and apps, and the save
   screen says so.
2. **By typed-code pairing (second).** The new computer shows a one-time code, the person
   types it on the old one, and the list goes directly over the local network.

`crates/assist` has the code, the invitation and the CPace handshake, but requires a
p2panda identity key and signature from each side
([ADR 0023](../../docs/adr/0023-remote-assistance-pairing-handshake.md)). A new computer
has none. The handshake needs refactoring so identity proof is separate from code
pairing, with its own protocol name, and a new security review. Remote help must behave
as before.

## Requirements

- [ ] **Show before sending**
  The old computer shows every item and lets the person leave any out.
- [ ] **No secrets**
  The list is built only from the fields above. Credentials inside a server URL are
  removed.
- [ ] **Treat the list as untrusted**
  The new computer refuses unknown versions, oversized input and keys outside the
  allow-list, never adds a Flatpak remote, and never runs anything named in the list.
- [ ] **Confirm before applying**
  The person sees the apps, settings and server names and confirms.
- [ ] **Prefilled sign-in**
  Each account opens its provider's own sign-in with server and address filled in.
- [ ] **A result for every item**
  Done, needs sign-in, or not available, with the reason. One failure does not stop the
  rest.
- [ ] **Works by hand**
  Setup completes with no old computer and no list.

## Constraints

- No authentication code of our own in the file path; pairing code is human-gated and
  needs a security review.
- Pairing is local network only, with no relay or lookup service.
- Every feature pull request adds unit tests and an integration gate.

## Acceptance Criteria

- [ ] **Round trip by file**
  Between two VMs with no network between them, seeded accounts, apps and settings
  arrive, each reported.
- [ ] **Nothing secret**
  With seeded passwords, tokens and a URL containing credentials, none appears in the file.
- [ ] **Hostile list**
  A list with a disallowed key, an unknown remote, an unknown version or an oversized
  field changes nothing it should not.
- [ ] **Prefill**
  For each supported provider the sign-in opens with the address filled in, or the
  spec records that it cannot.
- [ ] **Typed pairing**
  Two VMs on one network pair by code; five wrong codes end the invitation; a capture
  shows no readable list.

## Technical Approach

- Read accounts from Online Accounts. Which fields give the server for each provider is
  to be checked.
- Prefill needs provider changes: Google needs a `login_hint` patch in the Online Accounts
  fork ([accounts-cloud-login.md](../../docs/design/accounts-cloud-login.md)); the others
  are unverified.

## Slices

1. List format, export and import by file, apps and settings.
2. Accounts with prefilled sign-in, one provider at a time.
3. Refactor `crates/assist`, security review, typed-code pairing.

In parallel, **a spike** (run separately) tests whether copied logins work at all between
two machines. It moves no real credentials. **Replace is not designed further or built
until its result is in.**

## Success Metrics

- After a transfer, the person types only passwords and whatever each sign-in asks.
- Every item on the old computer is done, needs sign-in or is explained.

## Non-Goals

Any secret; Wi-Fi; files; app data; Replace; the Android app; the device group; erasing
the old computer. See [later work](20261228200002-new-device-later.md).

## Open questions

1. Which providers and which Matrix account records can be listed and prefilled?
2. Is an unencrypted file acceptable, given that it lists addresses?
3. Should apps installed from a remote the new computer lacks be listed for manual setup?
