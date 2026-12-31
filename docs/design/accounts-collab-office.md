# Accounts, collaboration and the office suite

Status: **accepted**, 2026-12-05. The owner's answers to the open
questions are recorded in [Decisions](#decisions). Phase 0 has code
behind it; phase 1 is under way.

Single sign-on across mail, Matrix and Nextcloud (one sign-in, one
"Add account" from an address) extends this plan in
[accounts-sso.md](accounts-sso.md), as phase 1b. Signing in to the
computer with Google or a server account is researched in
[accounts-cloud-login.md](accounts-cloud-login.md). Both are open: the
owner has not decided them.

The owner asked how to bring
[tuna-os/gtk-office-suite](https://github.com/tuna-os/gtk-office-suite)
into Tuna Desktop, together with p2panda and a Matrix ID, and whether to
remake GNOME Online Accounts (GOA), working towards where upstream is
going. This document answers in four parts: what upstream is doing, what
we should build, how the suite plugs in, and the order to do it in. The
owner's rule applies throughout: build it completely in Tuna first, then
upstream the parts that proved themselves.

Labels: **merged** (shipped or in a release), **proposed** (an open issue,
merge request or spec proposal), **idea** (a talk, blog post or
discussion, with no code).

## Summary

- **Do not remake GOA.** Upstream GOA is maintained but shrinking: it
  removes providers every cycle, keeps tokens away from third-party apps,
  and has said no to a Matrix or Fediverse provider. A Tuna rewrite of the
  `org.gnome.OnlineAccounts` daemon would be a fork with no way back.
- **Add, beside GOA, a small Tuna Accounts layer**, in three pieces:
  1. a **Matrix provider in our GOA fork**, so a Matrix account appears in
     Settings → Online Accounts on the unchanged D-Bus API, signing in
     through the Matrix OAuth 2.0 API (MAS and Spindle);
  2. **`tuna-identityd`**, a Rust service that binds a p2panda key to that
     Matrix ID and checks other people's bindings through Matrix
     cross-signing;
  3. an **accounts portal prototype**, so Flatpak apps get the identity
     and verified collaborators, never a token.
- **The suite already chose Matrix** for identity and sharing (its ADR 0013,
  RFC-0005, RFC-0006). Tuna Accounts gives it the one sign-in its own
  documents say is missing. p2panda becomes a second, peer-to-peer binding
  only after the suite's p2panda spike is re-run on p2panda 0.8.
- **Phase 0 lands this week:** Ohio preinstalls Letters, Tables and Decks
  from FlatPark, the signed remote Ohio already carries, with no file-type defaults while the
  suite is pre-alpha.

## Where upstream is going

### GNOME Online Accounts

**Merged.** These are the changes since GOA 3.50, from GOA's
[NEWS](https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/raw/master/NEWS):

- **Providers removed** in 3.45 to 3.56:
  - Facebook, Foursquare and Flickr;
  - Last.fm, Media Server, Google Photos and Google Cloud Print in 3.50;
  - Windows Live in 3.56
    ([announcement](https://discourse.gnome.org/t/gnome-online-accounts-to-remove-window-live-by-gnome-49/27662)).
- **Sign-in and dialogs (3.50).**
  - Sign-in moved from an embedded WebKit view to the system browser, with
    a `goa-oauth2://` redirect.
  - The dialogs moved to GTK4 and libadwaita (`GoaBackend` 2.0).
  - PKCE arrived for Google and Microsoft in 3.50.1.
- **Providers added.**
  - WebDAV became a base provider, with Nextcloud as a branded WebDAV
    provider, in 3.50.
  - Microsoft 365 arrived in 3.50 and gained mail, calendar and contacts
    in 3.52.
  - Nextcloud Login Flow v2 arrived in 3.56.
- **The OAuth2 redirect handler** became a D-Bus service in 3.54.
- **3.58 (GNOME 50):**
  - a `[providers] disable=` key in `goa.conf`;
  - Kerberos password changes;
  - the Google Files feature switched off, because gvfs deprecated its
    Google backend. [ADR 0017](../adr/0017-google-drive-gvfs-backend.md)
    decides how Drive is to return.

  3.58.1 (April 2026) is the latest release; master has had only
  translations since.

**Proposed.**

- [!287](https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/merge_requests/287)
  (draft) is a generic collection provider. In
  [#178](https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/issues/178)
  (OIDC for Nextcloud) the maintainer wrote that "no work has started on
  OIDC support", and that a provider's base class *is* its authentication
  method.
- [#438](https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/issues/438)
  asks for third-party use. The maintainer's answer: `GoaBackend` "doesn't
  have a stable API… more a sub-library of GNOME Settings", and "it's more
  the direct use of authorization tokens that we want to be careful
  about".
- [#468](https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/issues/468)
  is open with no fix merged: the PKCE `code_verifier` is seeded from
  `time(NULL)`.
- [#249](https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/issues/249),
  a Mastodon/ActivityPub provider, was closed. GOA "is needed for
  integration of core GNOME applications… not for third party services".
  No Matrix provider has been proposed.

**Idea.**

- In
  [GOA and the STF](https://andyholmes.ca/posts/goa-and-stf-part-1/)
  (2023), the maintainer wrote that GOA's future "has less to do with
  accounts and services than it does with security and content".
- In [GNOME 46 and beyond](https://andyholmes.ca/posts/gnome-46-and-beyond/)
  he wrote that "it's not yet clear what form GNOME Online Accounts will
  take or how applications will interact with it" in a sandbox-friendly
  ecosystem.

**Reading.** GOA is heading towards fewer providers and less token
handing. Providers that do survive are reached through system services
such as evolution-data-server and gvfs, not through apps holding OAuth
tokens. A Matrix provider would go against the stated scope (#249), so
we should expect to carry one downstream rather than land it upstream.

### Portals and credentials

**Merged.**

- The `Account` portal's `GetUserInformation` returns only the local user's
  id, name and picture. It has nothing to do with online accounts.
- The **Secret portal** hands each sandboxed app its own secret, which the
  app uses to encrypt its own store. oo7 uses it automatically inside
  Flatpak.
- **oo7 replaced gnome-keyring in GNOME 51**
  ([release notes](https://release.gnome.org/51/),
  [gnome-build-meta#1253](https://gitlab.gnome.org/GNOME/gnome-build-meta/-/work_items/1253)).
  gnome-session starts oo7's Secret portal backend
  ([gnome-session!177](https://gitlab.gnome.org/GNOME/gnome-session/-/merge_requests/177)).
  [oo7 0.7.0](https://github.com/linux-credentials/oo7) (November 2026)
  is under linux-credentials. Fedora 45 switches as well
  ([change](https://fedoraproject.org/wiki/Changes/oo7_Secrets_Service_Provider)).
  Ohio already ships oo7 (`bluefin/oo7-passwd-pam.bst`).
- An **experimental Credentials portal** for WebAuthn,
  `org.freedesktop.portal.experimental.Credential`, merged to
  xdg-desktop-portal main on 2026-11-06
  ([#1889](https://github.com/flatpak/xdg-desktop-portal/pull/1889)). It
  is in no release yet.

**Proposed.** There is no online-accounts, OAuth or identity portal in
xdg-desktop-portal: nothing in its issues or pull requests mentions one.
FIDO ([#989](https://github.com/flatpak/xdg-desktop-portal/issues/989))
and PKCS#11
([#662](https://github.com/flatpak/xdg-desktop-portal/issues/662)) are the
open credential requests.

### Local-first: p2panda and Modal

**Merged.**

- **p2panda 0.8.2** (2026-11-25) has eleven crates
  ([repository](https://github.com/p2panda/p2panda)). It is pre-1.0 and
  says so.
- **Identity** is an Ed25519 key per node
  ([`identity.rs`](https://github.com/p2panda/p2panda/blob/main/p2panda-core/src/identity.rs)).
- **Data** is single-writer append-only logs of signed operations, synced
  by log height. p2panda does not choose the CRDT.
- **Groups.**
  - `p2panda-auth` is a group CRDT with Pull/Read/Write/Manage. Groups
    nest, and that nesting is how p2panda models multi-device.
  - `p2panda-encryption` provides group and message encryption.
  - `p2panda-spaces` combines the two. 0.8 added cross-signing between
    X3DH and Ed25519 keys, and key-bundle rotation
    ([changelog](https://github.com/p2panda/p2panda/blob/main/CHANGELOG.md)).
- **Transport** is iroh (QUIC, relays, hole punching), iroh-gossip, and
  mDNS on the local network. Topics are secret 32-byte values found
  through private set intersection.
- **Reflection** (formerly Aardvark), `cx.modal.Reflection` 0.5.0 on
  Flathub Beta
  ([repository](https://github.com/p2panda/reflection)):
  - It is a Loro text editor on p2panda.
  - Its identity is one key per install, kept through oo7 in the Secret
    portal.
  - A collaborator shows up as an animal pseudonym.
  - It shares a document by pasting a hex invite code.
  - It does not encrypt yet ("not using p2panda Spaces").
- **Nothing links a p2panda key to an outside identity.** Neither
  p2panda's code nor its issues do it, and nothing ties it to Matrix.

**Proposed / funded.**

- The NLnet
  [p2panda System Service](https://nlnet.nl/project/p2panda-systemservice/)
  grant is for background peer-to-peer sync for GNOME apps that "will
  expose a general sync API via an XDG Desktop Portal".
- At GUADEC 2026,
  [Towards a Local-First Desktop](https://events.gnome.org/event/306/contributions/1689/)
  announced a prototype system sync service.
- Tobias Bernard's
  [GUADEC 2026 post](https://blogs.gnome.org/tbernard/2026/08/19/guadec-2026/)
  plans two portals: a **Contacts portal** that "would just manage P2P
  identities", and a **Sync portal**. He adds that "all plans are subject
  to change".
- The [FOSDEM 2026 talk](https://archive.fosdem.org/2026/schedule/event/MCVBNK-p2panda-modal-reflection/)
  put "networking permissions, node trust, multi-device support, and
  identity through an address book" in the OS service.

No code for the service or the portals was public on 2026-12-05.

**Reading.** GNOME's local-first people plan an OS-level identity and
contacts service for peer-to-peer keys. They have no answer yet for *who*
a key belongs to beyond an address book. Tying a p2panda key to a
verified Matrix ID is the piece we can bring to that table.

### Matrix

**In the spec.**

- **The OAuth 2.0 API** arrived in spec v1.15 (June 2025): MSC3861 with
  MSC2964, 2965, 2966, 2967 and 4254. It covers:
  - discovery through `GET /_matrix/client/v1/auth_metadata`;
  - dynamic client registration;
  - the authorization code grant with PKCE;
  - refresh tokens and revocation.
- **v1.18** added the account-management URL (MSC4191), OAuth-aware
  clients (MSC3824) and the RFC 8628 device authorization grant (MSC4341).
- **v1.16** added custom profile fields (MSC4133): public, namespaced JSON
  per user.
- **Cross-signing and secret storage** (4S, MSC1946) have been in the
  spec since v1.1. 4S keeps encrypted secrets of any namespaced type in
  account data.

  [spec v1.19](https://spec.matrix.org/v1.19/client-server-api/#oauth-20-api)

- **matrix.org moved to MAS** in April 2025
  ([blog](https://matrix.org/blog/2025/04/morg-now-running-mas/)).

**Proposed.**

- QR login and E2EE setup, MSC4108, is in proposed FCP.
- `login_hint` is MSC4198.
- Rich status is MSC4426 or MSC4320.
- Extra stripped state on invites is MSC4565.
- Cryptographic and portable identities are MSC4080 and MSC4348.

  [matrix-spec-proposals](https://github.com/matrix-org/matrix-spec-proposals)

No MSC attaches an outside key to a user. P2P Matrix
([arewep2pyet](https://arewep2pyet.com/)) is still "not yet".

**Spindle** at `cbe4594b`:

- **Delegated auth.** It serves MSC3861 both ways: through its built-in
  OIDC provider, or through an unmodified MAS
  ([delegated-auth.md](https://github.com/tuna-os/spindle/blob/main/docs/delegated-auth.md)
  in tuna-os/spindle). Discovery, registration, PKCE S256, refresh and
  revocation are all there. Its built-in provider does **not** offer the
  device code grant.
- **Profiles and keys.** It implements MSC4133 profile fields,
  cross-signing upload, account data and key backup.

## Tuna today

**Ohio ships upstream GOA unchanged** (goa-daemon 3.58.1 in
[the 24-hour soak journal](../soak/2026-10-31-24h/session.journal)).

- gnome-control-center's Online Accounts panel and `gvfs-goa` ship with
  it. The shell's `gio::VolumeMonitor`
  (`crates/shell-common/src/removable_media.rs`) loads gvfs's volume
  monitors, including the GOA one, so Nextcloud and WebDAV accounts show
  up as mounts.
- No Tuna code talks to GOA.
- The Settings audit records Online Accounts as needing qualification
  ([gnome-settings-audit.md](../gnome-settings-audit.md), #362; parity row
  [P-ST-10](../parity/P-ST-10.md)).

**Extension API v1** (#1505, open; plan in
[extension-ports.md](../extension-ports.md)) offers five capabilities:
`add-indicator`, `add-panel-menu`, `add-quick-settings-toggle`,
`send-notification` and `supersede-tray-items`. An extension is
out-of-process with the user's own privileges, as
[security-model.md](../security-model.md) scopes it.

**Search providers.** Tuna Desktop already loads
`org.gnome.Shell.SearchProvider2` providers from every data directory's
`gnome-shell/search-providers` (`crates/shell-common/src/providers.rs`).
Flatpak-exported providers are picked up through `XDG_DATA_DIRS`.

### The office suite

Repository: [tuna-os/gtk-office-suite](https://github.com/tuna-os/gtk-office-suite),
read at `c3e8773b`.

**Apps.** All ship as Flatpaks:
- on [FlatPark](https://flatpark.org), branch `stable`. It is GPG-signed,
  and Ohio already carries it through projectbluefin/common.
- on the tuna-os OCI remote, `oci+https://tunaos.org/flatpak`, branch
  `master`. It is unsigned; see
  [tuna-os/flatpak-index#25](https://github.com/tuna-os/flatpak-index/issues/25).

| App | What it is | State |
|---|---|---|
| Letters (`org.tunaos.letters`) | word processor | **Pre-alpha**: the README says not to use any app for real work, and the render tables say "not yet usable for everyday documents" |
| Tables (`org.tunaos.tables`) | spreadsheet | Pre-alpha, as above |
| Decks (`org.tunaos.decks`) | presentations | Pre-alpha, as above |
| Lifafa | mail, a fork of Hylki | Uses GOA. Its Flatpak holds `--talk-name=org.gnome.OnlineAccounts` and `--talk-name=org.freedesktop.secrets` |
| Mandelbrot (`org.tunaos.mandelbrot`) | Matrix chat and calls, a fork of Fractal | Supports OAuth 2.0 and QR login |

**Desktop integration already in the Flatpaks:**

- the desktop files' `MimeType` lines (ODF, OOXML, Markdown, CSV);
- a `SearchProvider2` per app over its recent files;
- `org.tunaos.suite.thumbnailer`, which renders the first page with
  `suite-convert` and is shipped by Letters;
- `xdg-templates` and the desktop `Actions=` are not done yet
  (INTEGRATION-PLAN B3).

**Collaboration.**

- [RFC-0001](https://github.com/tuna-os/gtk-office-suite/blob/main/docs/rfc/0001-crdt-collaboration.md)
  is accepted: Loro, behind a `collab` cargo feature that is off by
  default.
- [RFC-0005](https://github.com/tuna-os/gtk-office-suite/blob/main/docs/rfc/0005-collaboration-in-the-apps.md)
  (draft) puts the transport in a `collabd` sidecar process. The two
  bindings in the apps are **Matrix** and **Durable Streams**.
- **iroh/p2panda was ruled out**, on
  [Spike C](https://github.com/tuna-os/gtk-office-suite/blob/main/docs/rfc/0004-spike-c-results.md)
  against p2panda **0.7.1**:
  - `p2panda-spaces` took 81 s to read 1,000 entries;
  - `p2panda-blobs` was an empty crate;
  - spaces could not change a role.
- [ADR 0013](https://github.com/tuna-os/gtk-office-suite/blob/main/docs/adr/0013-one-matrix-account.md)
  makes the sidecar a second Matrix device of the same account, with no
  shared keys. It leaves "Matrix OIDC versus a GOA entry" open because
  "GOA has no Matrix provider today".
- [RFC-0006](https://github.com/tuna-os/gtk-office-suite/blob/main/docs/rfc/0006-suite-desktop-integration.md)
  (draft) makes tuna-desktop the target desktop and keeps GNOME as the
  baseline. Its rule 3 says GOA/GVFS gaps are fixed in the platform,
  downstream, not worked around in each app.

This proposal is that platform fix.

## Recommendation

### Options considered

| Option | For | Against |
|---|---|---|
| A. Remake GOA: a Tuna daemon that owns `org.gnome.OnlineAccounts` and reimplements its providers | One codebase we control | Settings' panel links `GoaBackend` in-process, so the panel would need a fork too. We would track every provider's server-side changes alone. Upstream is shrinking GOA, not replacing it, so nothing would ever flow back. |
| B. Upstream GOA only, Matrix sign-in in each app | No downstream code | Every app signs in separately, the problem ADR 0013 records. Flatpak apps keep `--talk-name=org.gnome.OnlineAccounts` (Lifafa), which hands any app every token. |
| **C. GOA plus a thin Tuna layer (recommended)** | Settings, Evolution, gvfs and Lifafa keep working unchanged. The Matrix provider is one downstream patch on GOA's own base classes. The identity and portal work lines up with Modal's planned Contacts portal. | We carry a GOA patch, as Ohio already carries an Orca patch. The portal needs consent UI in the portal backend. |

### Architecture

```
            Settings → Online Accounts (unchanged gnome-control-center)
                              │ GoaBackend (in-process)
                              ▼
 ┌──────────── goa-daemon (tuna-os/gnome-online-accounts fork) ────────────┐
 │ upstream providers (Google, Microsoft 365, Nextcloud/WebDAV, IMAP, …)   │
 │ + Matrix provider: discovery, dynamic registration, PKCE, loopback      │
 │   redirect, refresh. Exposes org.gnome.OnlineAccounts.{Account,         │
 │   OAuth2Based} and a new org.gnome.OnlineAccounts.Matrix interface      │
 └───────────────▲─────────────────────────────────▲───────────────────────┘
                 │ token for the identity device   │ host-only, as today
                 │                                 │ (evolution, gvfs)
        ┌────────┴──────────┐            ┌─────────┴──────────┐
        │  tuna-identityd   │◄──────────►│ tuna-accounts      │
        │  matrix-sdk-crypto│  verify    │ portal (prototype) │◄── Flatpak apps
        │  p2panda key      │  bindings  │ org.tunaos.portal. │    (Letters,
        │  oo7 storage, 4S  │            │ Accounts           │     Mandelbrot,
        └─────────┬─────────┘            └────────────────────┘     Reflection…)
                  │ profile field org.tunaos.p2panda.keys (signed)
                  ▼
         the person's homeserver (Spindle, Synapse+MAS)
```

#### 1. The Matrix provider, in our GOA fork

The fork is `tuna-os/gnome-online-accounts`. Ohio carries it as numbered
patches with `Upstream-Status`, the way it carries Orca.

- **Sign-in.** Use the Matrix OAuth 2.0 API, spec v1.15 or later:
  - find the server through `.well-known`, then `auth_metadata`;
  - register dynamically as a `native` client with
    `client_uri=https://tunaos.org/accounts`;
  - redirect to the RFC 8252 loopback, `http://127.0.0.1/callback` on any
    port, which both MAS and Spindle accept;
  - use PKCE S256 and refresh tokens;
  - log out through the `revocation_endpoint`.

  GOA's `goa-oauth2://` redirect cannot be used: MAS requires a private-use
  scheme to be the reverse DNS of the `client_uri` host. A homeserver
  without `auth_metadata` (legacy auth only) is refused with a clear
  message. We do not add password login.
- **Device.** The account owns one Matrix device with a client-chosen ID,
  `TUNA` plus random characters, and the display name "Tuna Accounts on
  <hostname>". The token is that device's token. The
  [spec](https://spec.matrix.org/v1.19/client-server-api/#allocated-scope-tokens)
  treats a device as one Olm identity, so this token is never lent to a
  chat client.
- **D-Bus.** The API stays `org.gnome.OnlineAccounts`, so existing clients
  see an ordinary account. Matrix account objects add one interface,
  `org.gnome.OnlineAccounts.Matrix`, with these read-only properties:
  - `UserId`
  - `HomeserverUrl`
  - `DeviceId`
  - `AccountManagementUrl` (MSC4191)
- **Features.** The provider offers a single "Chat" feature switch, which
  maps to GOA's `ChatDisabled`. Nothing else in GOA changes.
- **Prerequisite.** Fix #468, the PKCE seed, in the fork, and send the
  same fix upstream: it is a security fix that stands on its own.

#### 2. `tuna-identityd`

A Rust user service, a new `tuna-identityd` crate in tuna-desktop's
workspace. It is the only process that uses the GOA Matrix account's device
keys.

- **Keys.** It creates one p2panda Ed25519 identity per person. The
  private key is kept with oo7 on the host, and backed up into Matrix 4S
  under `org.tunaos.p2panda.identity`, so a second machine restores the
  same key after the usual recovery-key prompt. This meets RFC-0001's
  first need, "one person across two machines", without copying a seed by
  hand.
- **Binding.** It publishes a binding as the MSC4133 profile field
  `org.tunaos.p2panda.keys`:

  ```json
  {"keys": [{"p2panda": "<ed25519 hex>", "created": 1733390000}],
   "user_id": "@alice:example.org",
   "device_id": "TUNAxxxx",
   "signatures": {"@alice:example.org": {"ed25519:TUNAxxxx": "<sig>"}},
   "p2panda_signature": "<sig of user_id by the p2panda key>"}
  ```

  The chain runs master key → self-signing key → the identity device's key
  → the binding, and the p2panda key signs the Matrix ID back. Every link
  is in the spec except the last two signatures, which are ours. Apps add
  their own public keys in `app_keys`, each signed by its own private key
  ([ADR 0033](../adr/0033-app-keys-in-identity-binding.md)). A peer
  trusts the binding only if **its own** user-signing key has signed
  Alice's master key, that is, after SAS or QR verification in any Matrix
  client. Otherwise the peer is shown as unverified, never silently
  trusted.
- **What it answers.** It serves `org.tunaos.Identity1` on the session bus
  (host only):
  - `WhoAmI`
  - `ResolveKey(p2panda_key)`, which returns `(user_id, verified)` for
    the identity key or an app's
  - `ResolveIdentityKey(p2panda_key)`, the same for the identity key only
  - `ResolveUser(user_id)`, which returns its keys, the identity key first,
    and whether they are verified
  - `AddAppKey`, for the portal only, and `RemoveAppKey` and `ListAppKeys`
  - `ListAccounts()`, the Matrix IDs signed in to Online Accounts, and
    `SetAccount(user_id)`, which chooses the one to bind and remembers it.
    Without a choice the first is bound. The p2panda key stays the same, so
    a switch is refused while the current ID still publishes it
  - `Changed` signals
- **Why not reuse a p2panda nested group?** Nested groups model several
  devices inside p2panda. They do not say whose devices they are. The
  Matrix binding is that missing piece, and it can feed Modal's Contacts
  portal when that exists.

#### 3. The accounts portal, as a prototype

`org.tunaos.portal.Accounts` is a session-bus service. It identifies a
caller the way xdg-desktop-portal does (`/proc/<pid>/root/.flatpak-info`)
and asks for consent through a shell dialog, as the Screenshot portal
does in tuna-desktop. Flatpak apps reach it with
`--talk-name=org.tunaos.portal.Accounts`.

| Method | Returns | Consent |
|---|---|---|
| `GetIdentity()` | Matrix user id, display name, avatar, homeserver URL, p2panda public key | Once per app, kept in the permission store and revocable (a Settings → Apps row is part of phase 3) |
| `ResolveCollaborators([keys or user ids])` | for each one: user id, display name, `verified` | Same grant as `GetIdentity` |
| `AddAppKey(p2panda_key, signature)` | whether the key is public now; adds the app's **own** public key to the identity ([ADR 0033](../adr/0033-app-keys-in-identity-binding.md)) | The `GetIdentity` grant, and a second one that says the key is published; once per app, revocable |
| `RemoveAppKey()` | nothing; removes the calling app's key | None |
| `SignIn(authorization_url, hint)` | nothing; opens the app's **own** OAuth authorization request (its client id and PKCE, for its own device) in the browser, with the user prefilled as an MSC4198 `login_hint` where the server supports it. `hint` is a Matrix user id, or the account address (`alice@example.org`) that a [group of accounts](accounts-sso.md#additions-to-phase-3-the-accounts-portal) shares, sent as it is; empty means the signed-in user | Empty `hint`: same grant as `GetIdentity`. A user or address the app names itself: none; the browser's sign-in page is the consent |

It never returns a token, the identity's private key, or another app's
data. That follows the maintainer's concern in GOA #438 and ADR 0013's
"no token crosses". An app that needs Matrix itself, like Mandelbrot or
`collabd`, still holds its own device. `SignIn` only removes the typing.
It refuses an authorization URL that is not `https://`, has no host, is
longer than 4096 bytes, has a fragment or an unencoded character, or already
carries a `login_hint`, `access_token`, `refresh_token`, `token` or
`password` parameter. The app chooses the host that receives the
`login_hint`, so the portal fills in the signed-in user only for an app that
holds the `GetIdentity` grant; otherwise any app could learn who is signed in
by opening a page of its own.

Once it has been used in Tuna, the method set becomes a proposal to
xdg-desktop-portal, coordinated with Modal's Contacts portal so that there
are not two identity portals.

### What goes upstream, and when

| Piece | Where | When |
|---|---|---|
| GOA #468 fix (PKCE verifier from a CSPRNG) | GNOME/gnome-online-accounts MR | Phase 1, as soon as it is tested in the fork; a security fix needs no design agreement |
| Matrix provider | GOA MR, or an issue that links our patch | After phase 1 has users. It goes against #249's scope, so lead with the use case (local-first identity), not "add Matrix" |
| Accounts / identity portal | xdg-desktop-portal discussion, then a PR | After phase 3, jointly with Modal's Contacts portal |
| Matrix-bound p2panda identity | p2panda issue / Modal discussion; possibly an MSC for signed external keys | After phase 3 |
| Profile field `org.tunaos.p2panda.keys` | MSC (generic "signed external keys" field) | Only if a second implementation wants it |

## The office suite in Tuna Desktop

### Files, types, search and thumbnails

- **File types.** The Flatpak desktop files already claim ODF, OOXML,
  Markdown and CSV. Ohio adds **no** `mimeapps.list` default while the
  suite's README says pre-alpha. The apps appear under Open With, and
  where nothing else claims a type they open it anyway.
  - Flip the defaults when the suite's generated README status says
    "usable" for that app. Ohio's
    [test_desktop_defaults.py](https://github.com/tuna-os/ohio/blob/testing/scripts/test_desktop_defaults.py)
    pins
    the "no default" rule, so flipping it is a deliberate change.
- **Search.** Each app's `SearchProvider2` is exported by Flatpak and
  loaded by the shell (`crates/shell-common/src/providers.rs`).
  - The phase 0 proofs show the tuna-os OCI builds export all three
    providers' `.ini` files and D-Bus service files on Ohio, but the
    FlatPark builds Ohio installs do not. FlatPark's manifests need to
    ship them.
  - The 20-second service idle timeout and D-Bus activation from the
    sandbox are untested there (INTEGRATION-PLAN B1).
- **Thumbnails.** `org.tunaos.suite.thumbnailer` runs `suite-convert`,
  but **Flatpak 1.18 does not export it**: the phase 0 proof found no
  `thumbnailers` directory under `/var/lib/flatpak/exports/share`. Files
  therefore shows no previews for suite documents. The fix is a host-side
  thumbnailer entry in Ohio whose `Exec` is
  `flatpak run --command=suite-convert org.tunaos.letters …`, or a
  `suite-convert` built into the image; either is a phase 1 side task in
  Ohio.
- **Templates and New in Files.**
  - Files' New Document menu reads only `~/Templates`, so the suite adds
    desktop `Actions=` ("New Document", "New Spreadsheet", "New
    Presentation"; INTEGRATION-PLAN B3).
  - Ohio seeds `~/Templates` with three empty files on first login, one
    per app (a user unit, guarded by a stamp file, so it never overwrites
    a file and never runs twice).
- **Open With from mail and chat.**
  - Lifafa opens an attachment in the right app, and offers to put it back
    when it is saved (A2).
  - Mandelbrot's `share-file` action covers Share to Room (A3).

  Both are in the suite's own plan.

### Shipping in Ohio

- **Flatpak preinstall, not built in.** The suite releases from its own
  CI several times a week, and Flatpak updates it independently of the
  image.
  - Building it into the image would tie every app fix to an Ohio image
    build, and would need its Rust crates vendored into BuildStream.
  - Ohio already preinstalls Dakota's Flathub set the same way
    (`flatpak-preinstall.service`, `/usr/share/flatpak/preinstall.d`).
- **The remote is FlatPark**, and the suite comes from its `stable`
  branch.
  - FlatPark is GPG-signed: its `.flatpakrepo` carries a `GPGKey`, and the
    repository publishes `summary.sig`.
  - Ohio already ships it, in `/usr/share/flatpak/remotes.d`, from
    projectbluefin/common. Its filter denies only a list of Flathub
    duplicates, none of them the suite's apps.
  - So Ohio adds no remote, and nothing holds the suite back from
    `:stable`.
  - The unsigned tuna-os OCI remote is not used.
- **GNOME Text Editor** is preinstalled from Flathub, and made the
  `text/plain` default through `tuna-mimeapps.list`. The session is
  `XDG_CURRENT_DESKTOP=Tuna:GNOME`, so GIO reads that file before the
  generic lists. This stops `.txt` files opening in Letters, which also
  claims `text/plain`.
- **Mandelbrot and Lifafa** are not preinstalled for now.

### Collaboration: p2panda, Matrix IDs, invites, presence

The suite's own decisions stand:

- Loro is the CRDT;
- the file is the record;
- collaboration is off by default;
- `collabd` is a sidecar with its own lockfile;
- Matrix is a binding.

This proposal adds identity and a peer-to-peer path under them.

1. **Collaborators are named by Matrix ID.**
   - `collabd` asks `tuna-identityd` (on the host) or the accounts portal
     (in Flatpak) to resolve every peer key it sees.
   - The collaborator list shows a display name and avatar, with a
     verified badge only when cross-signing says so.
   - An unverified peer is labelled with its key fingerprint and is never
     given a guessed name.
2. **p2panda becomes a binding again, behind a gate.**
   - Re-run Spike C (`dcp-p2p`) on p2panda 0.8.2.
   - The exit is the same 11 `dcp-conformance` journeys, plus the spaces
     read time at 1,000 entries under 2 s (it was 81 s on 0.7.1).
   - If the spike passes, the binding uses p2panda's group encryption.
     Group members are the collaborators' Matrix-bound p2panda keys, so
     revoking a Matrix ID's access removes that ID's key from the group.
   - If the spike fails, Matrix stays the only always-available binding,
     and p2panda waits for Modal's Sync portal.
3. **Invites go over Matrix.** A share sends an
   `org.tunaos.document.invite` event into a DM or the document's room:

   ```json
   {"type": "org.tunaos.document.invite",
    "content": {"body": "Alice invited you to edit Budget.ods",
                "doc_id": "…", "title": "Budget.ods",
                "mime": "application/vnd.oasis.opendocument.spreadsheet",
                "bindings": {"matrix": "!room:example.org",
                             "p2panda": {"topic": "<hex>", "bootstrap": "<node id>"}}}}
   ```

   - Clients that do not know the event type show `body`.
   - Mandelbrot renders it as an Open card that launches the right app.
   - The p2panda topic is secret, so the invite goes only into an
     end-to-end encrypted room.
4. **Presence in the shell.** This is a Tuna extension, "Collaboration",
   on API v1:
   - an `add-panel-menu` indicator shows open shared documents and who is
     in each;
   - `send-notification` reports an incoming invite.
   - It reads `tuna-identityd` and the apps' sessions; it holds no token.
   - Matrix status text (`m.presence` `status_msg`, watching MSC4426) is a
     later row.
   - Calls from a document stay Mandelbrot's job (A4).

## Security and privacy

**Where each secret lives:**

- **GOA tokens** are the Matrix device's refresh and access tokens. GOA
  keeps them in the host keyring: oo7 on Ohio, as for every GOA account.
  - Only goa-daemon refreshes them.
  - Only `tuna-identityd` uses the device's Olm state, which is in its own
    store and encrypted with a key from oo7.
- **The p2panda private key** is in oo7 on the host. Its only copy off the
  machine is the 4S backup, encrypted with the person's recovery key. The
  portal never returns it.
- **Sandboxed apps** keep their own secrets through the Secret portal:
  Mandelbrot's and `collabd`'s Matrix sessions, and per-app p2panda keys
  if an app wants its own.
- **Lifafa's grants.** `--talk-name=org.gnome.OnlineAccounts` and
  `org.freedesktop.secrets` are the grants the portal exists to retire.
  Removing them is tracked in the suite, not here.

**Consent.**

- Adding the account is the Settings flow, with the browser sign-in page
  as the consent.
- Publishing the binding is a switch, off until the person turns it on,
  because the field is public on the homeserver.
- Each app's first `GetIdentity` asks, and grants are listed and
  revocable.
- Adding an app's key asks separately, and says the key becomes public.
- Collaboration in the apps stays off by default (RFC-0001), and network
  permission stays the manifest's question (RFC-0005 section 4.1).

**What the homeserver learns:**

- the binding, which is public and links a p2panda key to the Matrix ID;
- that a "Tuna Accounts" device exists;
- invites, inside end-to-end encrypted rooms.

What it does not learn: document content on the p2panda path, or who
edits with whom peer to peer.

**Threats.**

- **A malicious homeserver** can replace the profile field. Verification
  catches this, because the server cannot forge the device signature
  under a master key the peer has verified.
- **A stolen GOA token** gives the attacker Alice's account API, but not
  her cross-signing private keys, which stay in 4S. Revoking the device
  through the account-management URL ends it.
- **A compromised `collabd`** holds only its own device and the
  collaborator list the portal gave it. That is the ADR 0013 property,
  kept.
- **The same-UID limit.** Any host process running as the user can talk
  to `org.tunaos.Identity1` and `goa-daemon`, exactly as it can talk to
  GOA today. [ADR 0010](../adr/0010-same-uid-trusted-identity.md) governs
  this. The portal is a boundary only for sandboxed apps.

## Roadmap

Each phase is abandonable. Phases 0 and 1 have no dependency on p2panda.

### Phase 0: this week

Tracked in [tuna-os/ohio#50](https://github.com/tuna-os/ohio/issues/50).

- **Ohio** preinstalls Letters, Tables and Decks from FlatPark, with no
  file-type defaults, and GNOME Text Editor as the `text/plain` default
  ([tuna-os/ohio#51](https://github.com/tuna-os/ohio/pull/51)).
  - Proof: `flatpak preinstall` inside the published Ohio image installs
    the three apps.
  - Proof: `flatpak preinstall` ran inside the published Ohio `testing`
    image (20261205, Flatpak 1.18.4) with the element's three files in
    place, and nothing else added.
    - The suite installed from `flatpark`, branch `stable`, on the GNOME 51
      runtime from Flathub.
    - Text Editor installed from Flathub.
    - FlatPark's commits verified against its key.
    - In a `Tuna:GNOME` session, `gio mime text/plain` names Text Editor.
    - DOCX still opens in Letters, which is the only app that claims it.
    - An app the person uninstalled is not put back.
  - Gap: FlatPark's builds export neither the suite's search providers nor
    its thumbnailer. The tuna-os OCI builds export the search providers;
    neither exports the thumbnailer. This is tracked on the suite side
    ([tuna-os/gtk-office-suite#2775](https://github.com/tuna-os/gtk-office-suite/issues/2775)
    follow-up).
- **This document**, plus tracking issues for each phase.

### Phase 1: Matrix in Online Accounts (2 to 3 weeks)

Tracked in #1546.

- Create the `tuna-os/gnome-online-accounts` fork. Ohio carries it as
  patches.
- Fix #468 and send the fix upstream.
- Add the Matrix provider and the `org.gnome.OnlineAccounts.Matrix`
  interface.

Exit: in an Ohio VM, add an account against Spindle (built-in provider)
and against Synapse+MAS (a test server, never reilly.asia), then:

- the account shows in Settings;
- `GetAccessToken` refreshes;
- removing the account revokes the device;
- a journey records it.

### Phase 1b: one sign-in for a server

Designed in [accounts-sso.md](accounts-sso.md#phase-1b-one-sign-in-for-a-server-new-3-to-4-weeks).
It depends on phase 1 only.

### Phase 2: `tuna-identityd` (3 weeks)

Tracked in #1547.

Build the key, the oo7 storage, the 4S backup, the signed binding, and
`ResolveKey` / `ResolveUser`. SAS happens in a Matrix client, and the
daemon only reads its result, the cross-signing signatures.

Exit: two VMs with two accounts.

- Before SAS verification, B sees A's key as unverified.
- After verification, it is verified.
- After A's profile field is tampered with server-side, it is unverified
  again.
- A second machine of A restores the same key from 4S.

### Phase 3: accounts portal prototype (2 to 3 weeks)

Tracked in #1548. The prototype has landed, with
`scripts/tuna-accounts-portal-proof` as its proof. The Settings row is
follow-up work in tuna-os/ohio. `scripts/tuna-accounts-flatpak-proof`
(#2457) repeats the proof with an installed Flatpak, the real consent
dialog and a real browser. The upstream proposal continues under phase 5
(#1549).

Build `org.tunaos.portal.Accounts`, the consent dialog in the shell, and
the grants in Settings.

Exit:

- a Flatpak test app gets `GetIdentity` after consent, and nothing after
  revocation;
- `SignIn` opens a prefilled browser sign-in for the app's own device;
- no token appears in any reply (asserted).

### Phase 4: the suite on Tuna Accounts (suite repository)

Tracked in [tuna-os/gtk-office-suite#2775](https://github.com/tuna-os/gtk-office-suite/issues/2775).

- `collabd` resolves collaborators through the portal.
- Mandelbrot reads the identity hint from the portal instead of its
  ADR 0013 actions.
- Invites are `org.tunaos.document.invite` events, with Mandelbrot's
  Open card.
- Re-run Spike C on p2panda 0.8.2 as the gate for the p2panda binding.

Exit: the RFC-0005 P3 journeys, with collaborators named by Matrix ID.

### Phase 5: presence and upstream

Tracked in #1549.

- The Collaboration extension, after #1505 merges.
- The upstream proposals in the table above.
- Talk with Modal about the Contacts portal.

## Decisions

The owner's answers, 2026-12-05:

1. **Carry the Matrix provider** as a permanent Ohio patch on the
   tuna-os GOA fork. Send the PKCE fix (#468) upstream once it is proven.
2. **p2panda is for identity now.** It becomes a sync method only if the
   Spike C re-run on 0.8.2 passes.
3. **Preinstall only Letters, Tables and Decks**, plus GNOME Text Editor
   as the `.txt` default. Mandelbrot and Lifafa stay out for now.
4. **The unsigned tuna-os remote was acceptable on `testing` only.** The
   suite then turned out to be on FlatPark, which is signed, so Ohio uses
   that and no gating is needed. Signing the tuna-os remote stays tracked
   in
   [tuna-os/flatpak-index#25](https://github.com/tuna-os/flatpak-index/issues/25).
5. **Publishing the key binding is opt-in**, off by default.
6. **Spindle gets the device authorization grant** in its built-in
   provider
   ([tuna-os/spindle#1002](https://github.com/tuna-os/spindle/issues/1002)),
   for adding an account during Initial Setup.
