# Accounts: single sign-on for mail, Matrix and files

Status: **proposed**, 2026-12-09; **two decisions recorded 2026-12-10**
and **three on 2026-12-23**.

The owner's, 2026-12-10:

- **The identity provider for the owner's own services is Stalwart**
  ("My stuff can be stalwart"). The reference self-hosted stack is
  Stalwart as the IdP plus mail, calendar and contacts; Spindle for
  Matrix, signing in through Stalwart (`[[auth.upstream_oidc]]`); and
  Nextcloud through `user_oidc` against Stalwart. Growing Spindle into a
  general IdP is no longer needed.
- **Signing in to the computer uses our own stack** ("Make the SSO thing
  the roll your own one"),
  [tuna-os/tuna-auth](https://github.com/tuna-os/tuna-auth); see
  [accounts-cloud-login.md](accounts-cloud-login.md). Its broker speaks
  generic OpenID Connect plus the Matrix device grant, so it works with
  Stalwart and with any other standard provider.

Decided under the maintainer's delegated authority on 2026-12-23,
reversible:

- **No "Sign in with Google or GitHub" for every family service** in
  phase 1b. Google stays a GOA account of its own; GitHub is out of scope.
- **The static `/.well-known/tunaos/accounts` file names a Nextcloud**
  ([below](#the-tuna-accounts-document)). When it does not, the flow offers
  an optional field for the Nextcloud URL.
- **A documented "disable in both places" is enough** for phase 1b
  ([checklist](#disabling-a-family-member)). Disabling a person at the
  identity provider does not end their existing Matrix sessions.

The reasons and the evidence are under
[Decisions and open questions](#decisions-and-open-questions). What is
built and what remains is listed under
[phase 1b](#phase-1b-one-sign-in-for-a-server-new-3-to-4-weeks).
This design extends [accounts-collab-office.md](accounts-collab-office.md) and
replaces none of it: GOA stays, the Matrix provider in the
tuna-os/gnome-online-accounts fork stays, and the accounts portal of
phase 3 stays the only way a Flatpak app learns about accounts.
Signing in to the computer itself with Google or a server account is a
separate design: [accounts-cloud-login.md](accounts-cloud-login.md).

The owner asked:

> Can we implement SSO of some kind with gtk office suite. So email and
> matrix and nextcloud etc. get auto logged in. Maybe even logging in with
> a Google GitHub account?

Labels, as in the parent document: **merged** (shipped or released),
**proposed** (an open issue, MR or draft), **idea** (no code).

## Summary

- **"Auto logged in" means one sign-in at an identity provider, then one
  short OAuth flow per service that completes without a password.** Each
  GOA account still gets and keeps its own tokens, for its own service.
  No account, and no app, ever holds a token that opens every service.
- **One "Add account" from an email address.** Settings asks for
  `you@example.org`, discovers the Matrix homeserver, the mail, calendar
  and contacts server and the Nextcloud, shows what it found, and creates
  one GOA account per service, linked as a group. Removing the group
  removes and revokes each one.
- **Google already works** through GOA's Google provider: mail, calendar
  and contacts reach Lifafa today. **GitHub provides no mail, files or
  chat.** It is only useful as an upstream identity at a self-hosted
  provider, and only some providers can use it, because GitHub is OAuth
  2.0 without OpenID Connect.
- **Spindle can send its sign-in to an upstream OpenID Connect provider
  today** (v0.1.9, `[[auth.upstream_oidc]]`). Google is an OpenID Connect
  provider and fits; GitHub does not. Spindle's own built-in provider is
  Matrix-only: it issues no ID tokens, so Nextcloud and a mail server
  cannot use it as their identity provider.
- **A Tuna family server runs Stalwart as its identity provider**
  (decided 2026-12-10), with Spindle and Nextcloud signing in through it.
  Stalwart already implements the IETF profile that lets a mail client
  sign in without a client registered in advance. Spindle's built-in
  provider stays Matrix-only.
- **A new phase, 1b**, after phase 1 and independent of `tuna-identityd`,
  holds the GOA fork patches, a small Settings patch and a test stack. The suite apps change nothing; Lifafa already uses any OAuth mail
  account GOA has.

## What "auto logged in" means

### Three ways to do it

| | One IdP session, one OAuth flow per service (this design) | Token exchange (RFC 8693) | One shared token |
|---|---|---|---|
| How | The person signs in once at the identity provider (IdP); the browser keeps the IdP's session. Each GOA account then runs its own service's sign-in in the browser, and the IdP answers each one from its session: no password, at most a "Continue" click. | GOA signs in once at the IdP and keeps one refresh token. It exchanges it at the IdP's token endpoint for a token per service ([RFC 8693](https://www.rfc-editor.org/rfc/rfc8693)). | One access token whose audience is every service. |
| Tokens held | One set per service, issued by that service's own authorization server. | A master refresh token that mints any service's token, plus the per-service tokens. | One token for everything. |
| Needs from the servers | Each service signs in at the IdP (OpenID Connect relying party). Nothing else. | Every service accepts tokens from one IdP, and the IdP supports token exchange. Spindle's built-in provider issues its own sessions and accepts no outside token; Nextcloud's Login Flow v2 issues app passwords. Neither fits. | Every service accepts the same audience. |
| What a leak costs | One service. | The master token: every service. | Every service. |
| Browser pages | One per service, each finishing on its own. | One. | One. |

Token exchange and the shared token both put a credential that opens
every service in one place. Through `GetAccessToken`, any process that can
talk to `org.gnome.OnlineAccounts` could fetch it, and Lifafa's Flatpak
can talk to it today. That is the concern GOA's maintainer raised in
[GOA #438](https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/issues/438)
("it's more the direct use of authorization tokens that we want to be
careful about") and the rule of the parent document ("never a token").
This design therefore uses neither. A browser page per service is the
cost, and the IdP's session makes each page a pass-through.

### What the person sees

1. Settings → Online Accounts → **Add an account by address**. They type
   `alice@example.org`.
2. Settings shows what discovery found, each with a switch:
   - Chat: `@alice:example.org` on `matrix.example.org`
   - Mail, calendar and contacts: `mail.example.org`
   - Files: `cloud.example.org` (Nextcloud). When discovery names no
     Nextcloud, an optional field takes its URL instead.
3. **Continue** opens the first service's sign-in in the browser. This is
   the one page with a password (or passkey), at the IdP. The other
   services' pages open in turn and close on their own, because the IdP
   already has a session.
4. Settings shows three accounts, each with the subtitle "Part of
   alice@example.org".

### What each service does

| Service | Sign-in GOA runs | What the IdP session does | Token GOA keeps |
|---|---|---|---|
| Matrix (Spindle) | The existing Matrix provider: `auth_metadata`, dynamic registration, PKCE, loopback redirect (phase 1, proven in #1691). | Spindle's authorization page sends the person to the upstream IdP (`[[auth.upstream_oidc]]`), which answers from its session. Spindle then mints its own session for the GOA device. | The Matrix device's tokens, from Spindle. |
| Mail, calendar, contacts (Stalwart) | A new **OAuth mail provider** in the fork (below): discovery, dynamic registration, PKCE, OAUTHBEARER on IMAP and SMTP, bearer on CalDAV and CardDAV. | Stalwart is the IdP, so its own session answers. | Stalwart's tokens, with mail, calendar and contacts scopes. |
| Files (Nextcloud) | GOA's existing Nextcloud provider, Login Flow v2 (GOA 3.56). | Nextcloud's login page redirects to the IdP through `user_oidc`, which answers from its session. Nextcloud issues an app password. | A Nextcloud app password. |

[Nextcloud `user_oidc`](https://github.com/nextcloud/user_oidc) sends the
login page straight to the provider when it is the only one
(`allow_multiple_user_backends` = `0`) and uses PKCE by default. Login Flow
v2 therefore needs no change: the browser page it opens is Nextcloud's
login page, and that page goes to the IdP.

While Spindle's own passwords are on, its sign-in page shows a "Sign in
with …" button per upstream provider, so the Matrix step is one click, not
zero. With `password_login = false` in `[auth]` and exactly one upstream
provider configured, Spindle skips that page and sends the browser straight
to the provider
([delegated-auth.md](https://github.com/tuna-os/spindle/blob/main/docs/delegated-auth.md#upstream-identity-providers-610)),
as MAS does
([MAS docs](https://element-hq.github.io/matrix-authentication-service/setup/sso.html)).
This is on Spindle's main branch. Still to do there: `login_hint` on
Spindle's authorization request (phase 1b).

## Discovery from one address

Discovery results are untrusted input. The OAuth profile for mail says so
for autoconfig data
([draft-ietf-mailmaint-oauth-public-06](https://www.ietf.org/archive/id/draft-ietf-mailmaint-oauth-public-06.html)),
and the same rules apply here:

- https only, no redirects followed to another host;
- every host must be under the address's domain, or named by a document
  on that domain;
- Settings shows each host before anything signs in.

For `alice@example.org`:

| Service | Lookup, in order | Standard |
|---|---|---|
| Matrix | `https://example.org/.well-known/matrix/client` → `m.homeserver.base_url` → `GET /_matrix/client/v1/auth_metadata` → issuer. Proposed user ID `@alice:example.org`; the server's answer is authoritative. | [Matrix spec v1.19](https://spec.matrix.org/v1.19/client-server-api/#oauth-20-api); already in the phase 1 provider |
| Mail, calendar, contacts | 1. PACC: `https://ua-auto-config.example.org/.well-known/user-agent-configuration.json`, checked against the `_ua-auto-config.example.org` TXT digest. It lists IMAP, submission, JMAP, CalDAV, CardDAV and WebDAV, and an `oauth-public.issuer`. 2. Autoconfig: `https://autoconfig.example.org/mail/config-v1.1.xml`, then `https://example.org/.well-known/autoconfig/mail/config-v1.1.xml`, then Thunderbird's ISPDB. Its `<oAuth2>` element carries `issuer` and `scope`. 3. SRV records: `_imaps._tcp`, `_submission._tcp` ([RFC 6186](https://www.rfc-editor.org/rfc/rfc6186)), and `_caldavs._tcp`, `_carddavs._tcp` with `/.well-known/caldav` and `/.well-known/carddav` ([RFC 6764](https://www.rfc-editor.org/rfc/rfc6764)). | [draft-ietf-mailmaint-pacc-05](https://datatracker.ietf.org/doc/html/draft-ietf-mailmaint-pacc) (2026-12-02), [draft-ietf-mailmaint-autoconfig-06](https://www.ietf.org/archive/id/draft-ietf-mailmaint-autoconfig-06.html) |
| OAuth for mail and DAV, when no document named an issuer | IMAP: a failed `AUTHENTICATE OAUTHBEARER` returns an `openid-configuration` location. CalDAV and CardDAV: an unauthenticated request gets a 401 whose `WWW-Authenticate` names the RFC 9728 protected-resource metadata, which names the authorization server. | [RFC 9728](https://www.rfc-editor.org/rfc/rfc9728); draft-ietf-mailmaint-oauth-public |
| Nextcloud | No standard names a Nextcloud. PACC's `webdav` URL says there are files, not that GOA's Nextcloud provider and Login Flow v2 apply. 1. `https://example.org/.well-known/tunaos/accounts` ([below](#the-tuna-accounts-document)). 2. When it is missing, invalid or names no Nextcloud: an optional field where the person types the URL. | Ours (decided 2026-12-23) |

Thunderbird's autoconfig gives no OAuth details yet. Thunderbird hard-codes
its OAuth providers and reads only `<authentication>OAuth2</authentication>`
([autoconfig format](https://wiki.mozilla.org/Thunderbird:Autoconfiguration:ConfigFileFormat));
dynamic registration is an open request
([bug 1602166](https://bugzilla.mozilla.org/show_bug.cgi?id=1602166)).
So for OAuth we use the issuer from PACC, from the autoconfig draft's
`<oAuth2>`, or from the server's own challenge. A domain that publishes
only Thunderbird-era autoconfig gets a password account, as GOA's IMAP
provider does today.

### The Tuna accounts document

Decided 2026-12-23: a static file at
`https://example.org/.well-known/tunaos/accounts` names the Nextcloud, so
that a family server can publish it with no code:

```json
{
  "version": 1,
  "issuer": "https://mail.example.org/",
  "services": {
    "nextcloud": {"url": "https://cloud.example.org/"}
  }
}
```

- It names only what no standard names. Matrix stays with
  `.well-known/matrix/client`, mail with PACC.
- `issuer` is a hint for the consent screen ("these services share one
  sign-in at mail.example.org"). The client never trusts it over a
  service's own metadata.
- `version` is 1. A file with any other version is invalid.
- The file is fetched over https, and a redirect to another host is not
  followed. Every URL in it must be https and under the address's domain.
- **A missing file is never an error.** When the file is missing, invalid
  or names no Nextcloud, the flow offers an optional field for typing the
  Nextcloud URL. Left empty, the group has no Nextcloud.
- If PACC gains a standard way to name a Nextcloud (for example an
  extension member on its `webdav` entry), we read that first and keep this
  file as a fallback.

OpenID Connect's WebFinger issuer discovery
([OIDC Discovery §2](https://openid.net/specs/openid-connect-discovery-1_0.html#IssuerDiscovery))
was the alternative. We do not use it: it needs a server-side handler
rather than a file, and it names only the issuer, not the services.

### The group

- Every account the flow creates carries the same `Group` key, a random
  UUID, in GOA's `accounts.conf`, and the group's address.
- **Removing** any member in Settings asks "Remove all 3 accounts for
  alice@example.org?", with **Remove only this one** as the second choice.
  Removing the group removes each member, and each member's removal revokes
  its own credentials (below).
- **Adding** a service later (for example the server gains a Nextcloud)
  is **Add an account by address** again. Discovery finds the existing
  group and offers only the new service.
- A member that fails to sign in is not created, and Settings lists it with
  **Try again**. The group never falls back to a password without asking.

## Google, GitHub and Microsoft 365

### Google

**Merged, works today.** GOA's Google provider signs in through the
browser with PKCE. On GOA 3.58 it offers mail, calendar and contacts;
Files is off, because gvfs deprecated its Google backend
([GOA NEWS](https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/raw/master/NEWS)).
[ADR 0017](../adr/0017-google-drive-gvfs-backend.md) decides how Drive is to
return.
What that gives the suite now:

- **Lifafa** imports the Google account and reads mail over IMAP with
  XOAUTH2, using a token from GOA's `GetAccessToken` at each connect
  (`lifafa/src/services/goa.rs` in tuna-os/gtk-office-suite). Calendars and
  address books arrive through evolution-data-server, which GOA feeds.
  Lifafa's own builds ship no Google client of their own: Google sign-in in
  Lifafa is GOA (`lifafa/src/services/oauth.rs`).
- **Letters, Tables and Decks** get nothing from it: no Google Drive,
  because Files is off.
- **Mandelbrot** gets nothing: Google has no Matrix.

So "log in with Google" for the suite already means adding Google in
Online Accounts. The phase 1b group flow recognises `gmail.com` and
Google Workspace domains (an MX record at `google.com`) and hands the
address straight to the Google provider, rather than doing PACC discovery.

### GitHub

GitHub provides no mail, files, calendar or chat, so a GitHub account in
GOA would give the suite nothing. GitHub is also OAuth 2.0 without OpenID
Connect: it publishes no discovery document and issues no ID token. MAS's
own documentation says so in its GitHub example ("GitHub doesn't support
OpenID Connect, but it does support OAuth 2.0") and configures it with
`discovery_mode: disabled` and a `userinfo_endpoint`
([MAS upstream providers](https://element-hq.github.io/matrix-authentication-service/setup/sso.html)).

GitHub is therefore out of scope for phase 1b (decided 2026-12-23). It
would only make sense in two places:

1. **As an upstream identity at a self-hosted provider**, so that "Sign in
   with GitHub" creates or opens the family-server account. Each candidate
   in our stack:
   - **MAS**: yes, with the configuration above.
   - **Spindle**: **no, not today.** `[[auth.upstream_oidc]]` reads
     `/.well-known/openid-configuration` and verifies an ID token
     ([`upstream.rs`](https://github.com/tuna-os/spindle/blob/main/crates/spindle-server/src/upstream.rs)). GitHub supplies neither.
     Supporting it would need a MAS-style "OAuth 2.0 plus userinfo" mode,
     which is a Spindle feature decision.
   - **Nextcloud**: through a social-login app, not `user_oidc`, which is
     OpenID Connect only.
   - **Authentik**: yes, as a GitHub source
     ([docs](https://docs.goauthentik.io/tags/github)).
   - **Kanidm**: its documentation covers Kanidm as a provider only, with no
     upstream or social login.
   - **Stalwart**: no. Its "OpenID Connect directory" makes an outside
     provider the directory; it is not a "Sign in with" button.
2. **As a future developer provider** in GOA, for apps such as a Git client.
   That has nothing to do with this design.

### Google as the upstream at a self-hosted provider

Google is an OpenID Connect provider (`https://accounts.google.com`), so
Spindle's `[[auth.upstream_oidc]]` can use it as it stands. Two caveats:

- Google sends no `preferred_username`. `localpart_claim` must name a claim
  that is a valid localpart.
- We have not tested it.

Nextcloud `user_oidc` accepts Google too. Stalwart, as the reference IdP,
does not federate to Google. A family that wants "Sign in with Google" for
every service would need Authentik (or MAS for Matrix alone) in front. The
reference stack gets neither (decided 2026-12-23): Google stays a GOA
account of its own. See
[Decisions and open questions](#decisions-and-open-questions).

### Microsoft 365

GOA's Microsoft 365 provider (`ms_graph`) works with Lifafa, which runs
its mail over Microsoft Graph with GOA's token, because that token is
scoped to Graph rather than IMAP. Some tenants block GOA's and Hylki's
apps. For them Lifafa has its own trusted-client sign-in: the Outlook
client by device code, or Thunderbird's client by the browser
([tuna-os/gtk-office-suite#2733](https://github.com/tuna-os/gtk-office-suite/pull/2733)).

That stays an app-level escape hatch. Putting another vendor's
first-party client IDs into GOA is a policy question for upstream GOA, and
SSO does not need it. A Microsoft 365 address in the group flow goes
to GOA's Microsoft 365 provider, as Google's goes to the Google provider.

## The self-hosted stack (decided: Stalwart)

What a Tuna user, or a family server, runs to get SSO from one sign-in.
The owner decided on 2026-12-10 that Stalwart is the identity provider
for their own services; the evidence that led there is kept below.

```
   alice@example.org
        │  PACC / autoconfig, .well-known/matrix/client,
        │  .well-known/tunaos/accounts
        ▼
 ┌───────────────────── Stalwart (mail.example.org) ─────────────────────┐
 │ IMAP / SMTP / JMAP / CalDAV / CardDAV                                 │
 │ OAuth 2.0 + OpenID Connect provider: the identity provider            │
 │   dynamic registration, PKCE, device grant, ID tokens, userinfo       │
 └──────────▲──────────────────────────────▲─────────────────────────────┘
            │ [[auth.upstream_oidc]]        │ user_oidc
 ┌──────────┴──────────┐         ┌─────────┴──────────┐
 │ Spindle             │         │ Nextcloud          │  (optional)
 │ built-in provider = │         │ Login Flow v2 →    │
 │ the Matrix issuer   │         │ user_oidc → IdP    │
 └─────────────────────┘         └────────────────────┘
```

### The evidence for Stalwart as the identity provider

- **It already implements the mail profile.** Stalwart's built-in
  authorization server implements the IETF open-public-client profile by
  default: discovery, dynamic registration without credentials, the mail,
  calendar, contacts and files scopes, PKCE S256, OAUTHBEARER and XOAUTH2,
  and RFC 9728 challenges
  ([Stalwart: mail clients](https://stalw.art/docs/auth/oauth/mail-clients)).
  So GOA's OAuth mail provider works against any Stalwart with no client
  registered in advance.
- **It is a full OpenID Connect provider.** It issues signed ID tokens,
  serves userinfo, and supports the device grant
  ([Stalwart: OpenID Connect](https://stalw.art/docs/auth/oauth/openid-connect)),
  which is what Spindle's upstream support and Nextcloud's `user_oidc`
  need.
- **The family server already needs a mail server.** Making it the IdP
  adds no service.

### The evidence on the other candidates (background)

| Candidate | Evidence, for this stack |
|---|---|
| **Spindle's built-in provider** | Matrix-only by design. Its discovery offers `code` only, `none` client authentication, no `openid` scope, no ID token, no JWKS. Every token must carry the Matrix API scope and a device scope ([`oidc.rs`](https://github.com/tuna-os/spindle/blob/main/crates/spindle-server/src/oidc.rs): "no JWT machinery, no signing-key rotation surface"). Nextcloud and a mail server cannot use it. It stays the **Matrix issuer**, signing in through the IdP. Making it a general IdP is no longer needed (decided 2026-12-10). |
| **MAS** | A Matrix authentication service: it adds a service and PostgreSQL, and Spindle's built-in provider already covers the Matrix side. It is the right choice only when "Sign in with GitHub" is wanted for Matrix. |
| **Kanidm** | A good dedicated IdP (Rust, PKCE, token exchange, revocation), but one more service. Its documentation lists no dynamic client registration and no device grant. A mail client would then need a client registered in advance per server, or app passwords. |
| **Authentik** | Has GitHub and Google sources, but it is the heaviest option. Pick it only if social login for every service is a requirement. |

Using an outside IdP *with* Stalwart is possible ("OpenID Connect
directory"), but Stalwart warns that clients relying on the mail profile
will not work unless that outside provider fully implements it
([mail clients](https://stalw.art/docs/auth/oauth/mail-clients)). Stalwart
then sees only access tokens, so IMAP falls back to app passwords. That
weighs against putting the IdP anywhere but the mail server, unless the
outside IdP implements the profile.

### Configuration, in outline (for the Stalwart option)

- **Stalwart.** Register two confidential applications, `spindle` and
  `nextcloud`. Publish the PACC document (or autoconfig) with
  `oauth-public.issuer` set to Stalwart.
- **Spindle.**

  ```toml
  [auth]
  builtin_oidc = true
  # Zero clicks: skips Spindle's sign-in page when there is one upstream.
  # Set it only after existing accounts are linked.
  # password_login = false

  [[auth.upstream_oidc]]
  id = "stalwart"
  name = "example.org"
  issuer = "https://mail.example.org/"
  client_id = "spindle"
  client_secret_file = "/run/secrets/stalwart-spindle"
  scopes = ["openid", "profile", "email"]
  localpart_claim = "preferred_username"
  link_existing_by_email = true   # existing accounts: link once by verified email
  ```

- **Nextcloud.** `user_oidc` with Stalwart as the only provider,
  `allow_multiple_user_backends` = `0`.
- **DNS.** The `_ua-auto-config` TXT digest; the Matrix and Tuna
  `.well-known` files on `example.org`.

### Disabling a family member

There is no single switch. Disabling a person at the identity provider
stops new sign-ins, but **it does not end their existing Matrix sessions**,
and a Nextcloud app password does not depend on the identity provider. Do
all three:

1. **Stalwart:** disable the account. This stops mail, calendar and
   contacts, and every new sign-in through the identity provider.
2. **Spindle:** disable the account and end its sessions.
3. **Nextcloud** (if there is one): disable the user and revoke their app
   passwords.

The phase 1b exit runs this stack in throwaway containers, as #1691 ran
Spindle and Synapse+MAS.

## Where it sits in the phases

### Phase 1b: one sign-in for a server (new; 3 to 4 weeks)

It depends on phase 1 only. It does not need `tuna-identityd` or p2panda,
and it can run beside phase 2.

**Status, 2026-12-23.**

| Item | State | Repository |
|---|---|---|
| Matrix provider in GOA (phase 1) | done | tuna-os/ohio (GOA patch queue) |
| Matrix account journey (phase 1) | done: `scripts/tuna-corral-accounts-journey` | this repository |
| Address hint in the accounts portal | done: `crates/portal-accounts` | this repository |
| Straight to the only upstream when passwords are off | done, on main | tuna-os/spindle |
| Discovery | remains | tuna-os/ohio (GOA patch queue) |
| OAuth mail provider | remains | tuna-os/ohio (GOA patch queue) |
| Nextcloud app-password deletion | remains | tuna-os/ohio (GOA patch queue) |
| Group provider and group removal | remains | tuna-os/ohio (GOA patch queue) |
| goa-daemon caller filter ([phase 3 addition](#additions-to-phase-3-the-accounts-portal)) | remains | tuna-os/ohio (GOA patch queue) |
| Settings patch | remains | tuna-os/ohio (Settings patch queue) |
| `login_hint` on the authorization request | remains | tuna-os/spindle |
| Exit journey | remains; needs an Ohio `:testing` image that carries the changes above | this repository |

**GOA fork** (tuna-os/gnome-online-accounts `tuna/3.58`, carried by Ohio as
numbered patches with `Upstream-Status`):

1. **Discovery** (`goadiscovery.c`): the lookups in the table above, with
   their trust rules. It is a library used by the providers below, with unit
   tests against a fake DNS resolver and fake https servers.
2. **OAuth mail provider** (`goamailoauthprovider.c`). It follows
   draft-ietf-mailmaint-oauth-public:
   - issuer from discovery;
   - RFC 8414 metadata;
   - dynamic registration as a public native client;
   - the RFC 8252 loopback redirect, which the Matrix provider already has;
   - PKCE S256 and the RFC 9207 `iss` check;
   - refresh with rotation.

   Features: Mail (OAUTHBEARER, and XOAUTH2 for clients that only speak
   that), Calendar and Contacts (bearer CalDAV and CardDAV). It exposes
   `org.gnome.OnlineAccounts.Mail` and `OAuth2Based`, as the Google
   provider does, so Lifafa and evolution-data-server see an ordinary OAuth
   mail account. On removal it revokes with RFC 7009, through the daemon
   remove hook the fork already has ("daemon: Let a provider clean up
   before an account's data is deleted").
3. **Group provider** ("Add an account by address"). Its add flow:
   - runs discovery;
   - shows the consent list, with an optional Nextcloud URL field when
     discovery named none;
   - runs each member provider's own add flow in turn, prefilled (the Matrix
     provider already takes a `login_hint`);
   - writes the shared `Group` key.

   It creates no account of its own type.
4. **Group removal** in goa-daemon. Removing a member with a `Group` key,
   when the caller asks for the group, removes each member through that
   member's own provider, so each one revokes.
5. **Nextcloud revocation.** On removal the Nextcloud provider deletes its
   app password (`DELETE /ocs/v2.php/core/apppassword`, per Nextcloud's
   [Login Flow docs](https://docs.nextcloud.com/server/latest/developer_manual/client_apis/LoginFlow/index.html)).
   Upstream GOA's provider does not do this today: `goaowncloudprovider.c`
   has no removal step. This patch is worth sending upstream on its own.

**Settings** (a gnome-control-center patch in Ohio's
`patches/gnome-control-center/` queue, the queue
[tuna-os/ohio#101](https://github.com/tuna-os/ohio/pull/101) uses):

- titles and icons for the two new providers. This is the same class of
  fix as the "Other" title patch in #1691;
- the "Part of alice@example.org" subtitle;
- the group question in the remove dialog.

**Suite apps: no change.**

- Lifafa already imports any GOA account that has `OAuth2Based` and an IMAP
  host, and connects with XOAUTH2 and `GetAccessToken`
  (`lifafa/src/services/goa.rs`). Stalwart accepts XOAUTH2.
- Mandelbrot keeps its own sign-in (ADR 0013). In the browser it becomes a
  pass-through, because the IdP session exists.
- Letters, Tables and Decks reach Nextcloud files through gvfs, as today.

**Spindle** (tuna-os/spindle):

- done: go straight to the upstream when it is the only one and passwords
  are off (`password_login = false`), as MAS does;
- remains: `login_hint` (MSC4198) on the authorization request, so the IdP
  page is prefilled.

**To verify early in the phase:** that evolution-data-server's GOA module
sets up CalDAV and CardDAV with a bearer token for an OAuth2 provider type
it does not know. If it does not, add an EDS patch, or keep calendar and
contacts on the Nextcloud account for the first cut.

**Exit.** In an Ohio VM, against throwaway Stalwart, Spindle and Nextcloud
containers (never a production server), **Add an account by address** with
`alice@example.org`, and record a journey that shows:

- one password entry, at Stalwart;
- three accounts in Settings, each with "Part of alice@example.org";
- Lifafa receiving and sending mail with the GOA token;
- the Nextcloud mount in Files;
- `GetAccessToken` refreshing on the Matrix and mail accounts;
- removing the group revoking each credential: the Matrix device is gone,
  the mail refresh token is refused, and the Nextcloud app password gets a
  401.

### Additions to phase 3 (the accounts portal)

- **Built:** `SignIn(hint)` takes the group's address as its hint
  (`crates/portal-accounts`, `G-ACCOUNTS-SIGNIN`). Mandelbrot's
  sign-in, and later `collabd`'s, opens prefilled and passes through on the
  IdP session.
- **A caller filter in goa-daemon** (fork). Today any process that may talk
  to `org.gnome.OnlineAccounts` can call `GetAccessToken` on every account.
  Lifafa's Flatpak has that grant. A group makes this worse: one Flatpak
  could fetch the Matrix device token as well as the mail token.
  - goa-daemon identifies a sandboxed caller as the portal does
    (`/proc/<pid>/root/.flatpak-info`).
  - It answers `GetAccessToken` and `GetPassword` only for accounts whose
    features that app has been granted. For Lifafa that is Mail, Calendar
    and Contacts; never Chat.
  - Host processes are unaffected (ADR 0010, same UID).

  This is the interim step until Lifafa drops `--talk-name` for the
  portal.

## Security

### Consent

- **Discovery shows, then asks.** Nothing signs in until the person has
  seen each host and service and left its switch on.
- **Each service's browser page is that service's consent**, as for every
  GOA account. Stalwart's page names the client, which registered
  dynamically as "Tuna Accounts on <hostname>".
- **The group is a convenience, not a grant.** It gives no app access to
  anything. App access stays the portal's grants (phase 3).

### Revocation

| Member | On removal |
|---|---|
| Matrix | The provider revokes the device; proven in #1691. |
| OAuth mail | RFC 7009 revocation at Stalwart (fork patch 2). |
| Nextcloud | The app password is deleted (fork patch 5). |
| The IdP session | Not ended by removal: it belongs to the browser. The remove dialog links to the IdP's account page ("Sign out of example.org everywhere"). |

If a revocation call fails (the server is down), the account is still
removed locally. The failure is logged, and the dialog says which service
could not be told, with a link to its device or app-password page.

The other direction: when the IdP disables Alice, each service keeps its
own session until it expires or is revoked. Spindle's upstream sign-in
mints an ordinary Spindle session, and we found no back-channel logout from
the upstream in Spindle's documentation. **Disabling a person at the
identity provider therefore does not end their existing Matrix sessions.**
For phase 1b that limit is accepted (decided 2026-12-23), with a
[checklist](#disabling-a-family-member) for the family server's
administrator. Back-channel logout in Spindle is a possible later
improvement and does not block phase 1b.

### When the provider is down

- **Accounts already added keep working.** Spindle's sessions are its own.
  Nextcloud's app password does not depend on the IdP. Mail tokens keep
  working until they expire; with Stalwart as the IdP, mail is down anyway
  when Stalwart is.
- **Refresh fails, then recovers.** GOA marks the account `AttentionNeeded`,
  as for any provider, and Settings offers **Sign in again**. Nothing falls
  back to a password.
- **New sign-ins fail.** The group flow creates the members that worked
  and lists the rest with **Try again**.

### Flatpak apps never get other services' tokens

- The portal (phase 3) returns no tokens at all. `SignIn` starts the app's
  **own** OAuth flow for its own device or client.
- Until Lifafa moves to the portal, the goa-daemon caller filter (phase 3
  addition) limits a sandboxed app to the features it was granted.
- No master token exists to leak. Each account holds only its own
  service's credentials, so a compromised app's reach is the accounts it
  was granted, never the group.

### Same-UID limit

As in the parent document: any host process running as the person can
talk to goa-daemon. The caller filter is a boundary only for sandboxed
apps ([ADR 0010](../adr/0010-same-uid-trusted-identity.md)).

## Decisions and open questions

The owner decided question 1 on 2026-12-10. Questions 2 to 4 were decided
on 2026-12-23 under the maintainer's delegated authority, and are
reversible; the evidence behind each is kept as background. What is still
open is what the phase 1b exit has to prove.

1. **Which identity provider should the reference stack use?**
   **Decided 2026-12-10: Stalwart.** Spindle stays the Matrix issuer and
   signs in through Stalwart (`[[auth.upstream_oidc]]`); Nextcloud uses
   `user_oidc` against Stalwart. Spindle as a general IdP, Kanidm and
   Authentik are no longer candidates for the reference stack. Our login
   broker uses only open standards (OpenID Connect, the device grant,
   PKCE), so a household that runs another standard IdP still works.
   Still to prove: Stalwart with Spindle and with Nextcloud (the phase 1b
   exit), and Stalwart's device grant and ID tokens from the login screen
   (tuna-os/tuna-auth's tests).
2. **Is "Sign in with Google or GitHub" needed for every family service?**
   **Decided 2026-12-23: no, not for phase 1b.** Google stays a GOA account
   of its own (mail, calendar and contacts), and the group flow hands
   Google addresses to the Google provider. GitHub is out of scope. The
   reference stack gets no Authentik or MAS. Revisit if Stalwart gains
   upstream login, or if a household asks for it.

   Background:
   - A yes would have meant Authentik in front of everything, or MAS for
     Matrix alone, or a new OAuth-2.0-plus-userinfo upstream mode in
     Spindle for GitHub. Google already fits Spindle's
     `[[auth.upstream_oidc]]` (untested).
   - Not researched: what family members actually use, and whether
     Stalwart could gain upstream login.
3. **How does discovery name a Nextcloud?**
   **Decided 2026-12-23: the static `/.well-known/tunaos/accounts` file**,
   as [specified above](#the-tuna-accounts-document), with an optional
   field for typing the Nextcloud URL when the file is missing, invalid or
   names no Nextcloud. A missing file is never an error. WebFinger is not
   used. If PACC gains a standard way to name a Nextcloud, that is read
   first and the Tuna file stays as a fallback.

   Background:
   - For the file: it is static, and nothing else names a Nextcloud.
   - Against: it is a Tuna-only convention.
   - The alternatives were a way to say "Nextcloud" in PACC (through
     mailmaint), WebFinger with a Tuna `rel`, and manual entry alone.
4. **Account lifecycle at the family server.**
   **Decided 2026-12-23: a documented "disable in both places" is accepted
   for phase 1b**: Stalwart and Spindle, plus revoking the Nextcloud app
   passwords ([checklist](#disabling-a-family-member)). The limit:
   disabling a person at the identity provider does not end their existing
   Matrix sessions.

   Background:
   - Spindle has no back-channel logout from an upstream. Adding it is a
     possible later improvement and does not block phase 1b.
