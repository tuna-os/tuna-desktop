---
created_date: "2026-12-28"
document_status: draft
---

# Feature: 20261228200001-new-device-transfer-list

Phase 1 of epic [tuna-os/tuna-desktop#3569](https://github.com/tuna-os/tuna-desktop/issues/3569).
Threat model: [ADR 0036](../../docs/adr/0036-new-device-setup-threat-model.md).
Everything after phase 1 is in [later work](20261228200002-new-device-later.md).
Nothing here has been built or run.

## Overview

A person setting up a new computer gets a **transfer list** from the old one: which
accounts they have, which apps and a few settings. The new computer installs the apps,
applies the settings and offers **Sign in** for each account with the address filled in.

The list holds no password, token, cookie, key, keyring item, Wi-Fi password or app data,
and server addresses are cut down so that they do not carry one ([values](#values)). It is
still private: it names addresses, servers and apps. Both computers stay as they are, so
no session can end up on two.

The owner's two modes are still the goal: **Replace** moves sessions to the new computer
and wipes them from the old one; **Add** copies none. This phase is useful for both and
does neither's hard part.

## The list

A small versioned file.

| Part | Contents | On the new computer |
|---|---|---|
| Accounts | Provider, server, address | "Sign in" per account, prefilled |
| Apps | Flatpak app ID, remote name, branch | Install from a remote the new computer already has; otherwise list as text |
| Settings | The keys below | Apply |
| Extensions | GNOME Shell extension names | Turn on Tuna's equivalent, from a table in the reader; name those with none |

Settings allow-list, enforced by the reader as well as the writer:

| Schema | Keys |
|---|---|
| `org.gnome.desktop.interface` | `color-scheme`, `accent-color`, `text-scaling-factor`, `clock-format`, `cursor-size` |
| `org.gnome.desktop.input-sources` | `sources`, `xkb-options` |
| `org.gnome.desktop.peripherals.touchpad` | `natural-scroll`, `tap-to-click` |
| `org.gnome.desktop.wm.preferences` | `button-layout`, `num-workspaces` |
| `org.gnome.desktop.interface` (more) | `show-battery-percentage`, `enable-hot-corners`, `clock-show-weekday`, `clock-show-seconds` |
| `org.gnome.shell`, `org.gnome.mutter`, night light | `favorite-apps`, `dynamic-workspaces`, `night-light-enabled` |
| Extension settings Tuna reads under the same names | Dock, Caffeine and Blur my Shell keys, listed in `crates/transfer-list/src/setting.rs` |

An extension's name is never used as a key, path or program: what turns on is the reader's own
table (`crates/transfer-list/src/extension.rs`). Custom Command Menu's commands are not
carried. Added 2026-12-30 at the owner's request, so that a list can be saved on any GNOME
computer.

No key that holds a command or a file path is allowed. Adding a key is a reviewed change.

### Values

An allowed key or field can still hold a hostile value. The reader checks every value before
showing it, whatever the writer did, and refuses the item if a check fails.

| Field | Accepted |
|---|---|
| Keyboard layouts and variants (`sources`, type `xkb`) | Only names in the installed XKB registry. Never `/`, `..` or other include syntax: libxkbcommon 1.6.0 loads a file outside its own directory for a layout named `../../<path>` |
| Input methods (`sources`, type `ibus`) | Only engines already installed. No other source type |
| `xkb-options` | Only options in the installed XKB registry |
| `button-layout` | Only GNOME's button names, `:` and `,` |
| `favorite-apps` | At most 100 launcher file names ending in `.desktop`, never a path |
| Extension name | `name@domain` in letters, digits, `.`, `_` and `-`; at most 128 bytes and 128 names |
| Other settings | The schema's type, and a range or list of values fixed in the reader |
| Flatpak remote | Exactly the name of a remote already configured. Never a URL, a path, or a name ending in `.flatpakref` or `.flatpak`, which `flatpak install` opens as a source of its own |
| Flatpak app ID and branch | Flatpak's own syntax for each; an app, not a runtime. Never passed where it can be read as an option |
| Provider | One this version supports |
| Server | `https` only, a host and an optional port. A user name, password, query or fragment refuses the item. A path is allowed only where the provider needs one |
| Address | One address of the provider's form, with no control or text-direction characters |

The format sets a maximum file size, number of items and length for each field, checked before
parsing further.

The writer applies the same rules. Private calendar and file links can hold a token in the
path or query, so it drops the query and fragment, and shows any path it keeps for the person
to review. An account whose server cannot be reduced safely is listed by provider and address
only.

## Carrying it: by file only

The old computer saves the list; the person carries it on a USB stick or any way they like;
the new one opens it. It needs no shared network and no pairing.

The file is not encrypted. It is created readable only by its owner; the save screen says that
it names addresses, servers and apps, which helps phishing; and after applying it the new
computer suggests deleting it. The file does not prove who wrote it.

Sending the list over the local network with a typed code is
[later work](20261228200002-new-device-later.md#typed-code-pairing) and needs its own security
review.

## Requirements

- [ ] **Show before sending**
  The old computer shows every item and lets the person leave any out.
- [ ] **No secrets**
  The list is built only from the fields above. Credentials inside a server URL are
  removed, and so are queries and fragments.
- [ ] **Treat the list as untrusted**
  The new computer refuses unknown versions, oversized input and keys outside the
  allow-list or [values](#values) outside the rules, never adds a Flatpak remote, and never
  runs anything named in the list.
- [ ] **Confirm before applying**
  The person sees the apps, settings and servers and confirms. Each server's real host is
  shown prominently, with an internationalised name also in its ASCII form.
- [ ] **Prefilled sign-in**
  Each account opens its provider's own sign-in with server and address filled in.
- [ ] **A result for every item**
  Done, needs sign-in, or not available, with the reason. One failure does not stop the
  rest.
- [ ] **Works by hand**
  Setup completes with no old computer and no list.

## Constraints

- No authentication code of our own, and no network transfer.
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
- [ ] **Hostile values**
  Each of these is refused, and nothing is installed, added or applied for it: a keyboard
  layout named as a path, a remote that is a URL or a `.flatpakref` path, an app ID starting
  with `-`, `https://cloud.example.com@evil.example`, and an `http` server.
- [ ] **Private file**
  The saved file is readable only by its owner where the file system supports that, and the
  save screen shows the warning.
- [ ] **Prefill**
  For each supported provider the sign-in opens with the address filled in, or the
  spec records that it cannot.

## Technical Approach

- Read accounts from Online Accounts. Which fields give the server for each provider is
  to be checked.
- Prefill needs provider changes: Google needs a `login_hint` patch in the Online Accounts
  fork ([accounts-cloud-login.md](../../docs/design/accounts-cloud-login.md)); the others
  are unverified.

## Slices

1. List format, export and import by file, apps and settings.
2. Accounts with prefilled sign-in, one provider at a time.

Typed-code pairing and Replace are not part of this phase. See
[later work](20261228200002-new-device-later.md).

## Success Metrics

- After a transfer, the person types only passwords and whatever each sign-in asks.
- Every item on the old computer is done, needs sign-in or is explained.

## Non-Goals

Any secret; Wi-Fi; files; app data; typed-code pairing; Replace; the Android app; the device
group; erasing the old computer. See [later work](20261228200002-new-device-later.md).

## Owner decisions (2026-12-30)

- An unencrypted file is acceptable, with the protections under
  [Carrying it](#carrying-it-by-file-only).
- Other non-sandboxed programs of the same user are not defended against.
- Apps from a remote the new computer lacks are listed for manual setup, as plain text with
  the app ID and remote name, and no install button or link.

## Open questions

1. Which providers and which Matrix account records can be listed and prefilled?
