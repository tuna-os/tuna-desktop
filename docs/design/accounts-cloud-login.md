# Accounts: signing in to the computer with Google or a server account

Status: **mechanism decided, 2026-12-10: our own** ("Make the SSO thing
the roll your own one"), built in
[tuna-os/tuna-auth](https://github.com/tuna-os/tuna-auth). **Reference
provider decided, 2026-12-10: Stalwart** ("My stuff can be stalwart"; see
[accounts-sso.md](accounts-sso.md#the-self-hosted-stack-decided-stalwart)).
Enterprise directories (FreeIPA, AD) stay on SSSD, side by side
([coexistence](#coexistence-with-sssd)). It stays opt-in and enabled in no
image until the security review in #1695. The comparison below is kept as
background for the decision. A companion to
[accounts-sso.md](accounts-sso.md), which covers signing in to
*services* once a session is running. This document covers the login
screen.

The owner asked:

> Could we enable logging in to a Google account from the login? Like a
> Chromebook?

## Summary

- **Technically yes, by three possible routes.** The routes are
  [compared below](#login-mechanism-authd-vs-sssd-vs-our-own):
  - **Canonical's authd** does Google, including personal accounts. It
    needs a greeter adapter and a packaging effort, because it ships as
    debs and snaps.
  - **SSSD's identity-provider support** needs no greeter work, but it does
    only Entra ID and Keycloak.
  - **A Tuna-built module** could do exactly what we want, including
    Spindle, but the whole security surface would be ours.
- **GNOME 51 already has the screen.** Its login dialog draws a QR code,
  URL and login code for a "web login" mechanism (`webLogin.js`, driven by
  `authServicesSSSDSwitchable.js`), and our greeter mirrors it (#1164).
  gnome-shell reads any CustomJSON `authSelection` message on the
  `gdm-switchable-auth` PAM service, whatever the protocol name. SSSD
  speaks that message; authd speaks its own.
- **It is not a Chromebook.** Google allows only `openid`, `email` and
  `profile` (plus two Drive and two YouTube scopes) in the device flow
  ([Google](https://developers.google.com/identity/protocols/oauth2/limited-input-device)),
  so the login cannot also open Gmail or Calendar.
  - After the first login, the session would offer to add the same address
    to Online Accounts: a second, browser sign-in.
  - A server account works the same way: login, then the SSO group flow,
    prefilled.
- **Decided on 2026-12-10: our own.** The reasons are in
  [auth-primitives.md](auth-primitives.md#why-our-own): it is the only
  option that does Google *and* our own server, it needs no new greeter
  protocol, and it works under stock GNOME. Still open: the Google
  client, and the offline default ([Open questions](#open-questions)).

## What exists

### authd (Canonical)

**Merged** (in the Ubuntu 26.04 archive; a PPA on 24.04):

- **Parts.** A daemon, PAM and NSS modules, and brokers over D-Bus
  ([architecture](https://ubuntu.com/docs/authd/stable-docs/explanation/authd-architecture/)).
  The brokers live in the same repository (`brokers/`, with `google`,
  `msentraid` and `oidc` configuration variants), and Ubuntu ships them as
  snaps: `authd-google`, `authd-msentraid`, `authd-oidc`
  ([install](https://ubuntu.com/docs/authd/stable-docs/howto/install-authd/)).
- **Flows.** Google uses the device-code flow only. Entra ID uses the
  device code, or Entra's own passwordless and MFA flow
  ([authentication flows](https://github.com/canonical/authd/blob/main/docs/reference/authentication-flows.md)).
- **Local password.** "Upon successful authentication, the user is
  prompted to enter a local password. This password can be used for
  offline authentication"
  ([login-gdm.md](https://github.com/canonical/authd/blob/main/docs/howto/login-gdm.md)).
  It is checked against `libpwquality`, and only a salted hash is stored.
- **Offline.** If the provider is unreachable, the local password still
  logs in, unless `force_access_check_with_provider` is set. When the
  provider *is* reachable, a disabled or removed account is denied
  ([security.md](https://github.com/canonical/authd/blob/main/docs/explanation/security.md)).
- **Who may sign in.**
  - `allowed_users` takes `OWNER` (the default), `ALL` or named users.
  - If `owner` is unset, the first person to log in becomes the owner.
  - `owner_extra_groups` (for example `wheel`) makes the owner an
    administrator
    ([configure-authd.md](https://github.com/canonical/authd/blob/main/docs/howto/configure-authd.md)).
  - We found no domain-pattern option.

### Himmelblau (Entra ID only)

[Himmelblau](https://github.com/himmelblau-idm/himmelblau) (GPL-3.0, Rust;
3.1.16, 2026-12-09) does Entra ID and Intune:

- PAM and NSS;
- the device flow, with a QR code from `verification_uri_complete`;
- a Hello-style PIN;
- Intune compliance.

It has packages for Fedora, openSUSE, Debian, Ubuntu and NixOS. It has no
Google or generic OpenID Connect support, so it is not a candidate for the
owner's question, but it would be one for a managed Entra fleet.

### Google's limits

- **Device-flow scopes.** The device flow allows only `openid`, `email`,
  `profile`, `drive.appdata`, `drive.file`, `youtube` and `youtube.readonly`
  ([Google](https://developers.google.com/identity/protocols/oauth2/limited-input-device)).
  Neither Gmail nor Calendar is on the list.
- **Gmail scopes are restricted.** A client that asks for them needs
  Google's restricted-scope verification, including a security assessment
  ([Google](https://developers.google.com/identity/protocols/oauth2/production-readiness/restricted-scope-verification)).
  GOA's Google provider uses GNOME's own client, which already has that
  standing.
- **Tokens are bound to the client that got them.** A login token from a
  login client cannot become a token for GOA's Google client.

So **GOA cannot be seeded from the login token**, whichever mechanism is
chosen. The realistic flow is: log in with Google at the greeter, then a
first-session notification, "Add this Google account to Online Accounts?".
That runs GOA's Google sign-in in the browser with the address prefilled.
Prefilling needs a small GOA fork patch to pass `login_hint` to the Google
provider.

## Our greeter

`tuna-greeter` is a GDM greeter: it drives GDM's `UserVerifier` on D-Bus
in place of gnome-shell's login dialog.

- `crates/greeter/src/conversation.rs` maps GDM's PAM conversation to the
  shared AuthPrompt machine:
  - `SecretInfoQuery` and `InfoQuery` become queries;
  - `ChoiceQuery` becomes a choice list;
  - `Info` and `Problem` become messages;
  - SSSD's CustomJSON `authSelection` on `gdm-switchable-auth` becomes
    the mechanism list, as gnome-shell 51's
    [`authServicesSSSDSwitchable.js`](https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/main/js/gdm/authServicesSSSDSwitchable.js)
    does.
- `crates/greeter/src/auth_ui.rs` draws the web-login prompt, as
  gnome-shell's
  [`webLogin.js`](https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/main/js/gdm/webLogin.js)
  does: a message, a QR code of the URL, the URL, "Login code", and Cancel
  and Done.
- The quick settings at the greeter show the network, so Wi-Fi can be
  joined before a first online login.

## Login mechanism: authd vs SSSD vs our own

*Background. The owner chose "our own" on 2026-12-10; the comparison
is kept as the record of why.*

### authd

- **Architecture.**
  - A Go daemon (`authd`) keeps a local database of users and groups, and
    talks to brokers over D-Bus. Each broker is a separate service per
    provider, and calls flow only from the daemon to the broker.
  - The PAM and NSS modules talk to the daemon over gRPC
    ([architecture](https://ubuntu.com/docs/authd/stable-docs/explanation/authd-architecture/)).
  - The NSS module is Rust (`nss/Cargo.toml`).
  - The PAM module has two builds
    ([pam/README.md](https://github.com/canonical/authd/blob/main/pam/README.md)):
    - `pam_authd.so`, "a native Go shared library loaded directly by the GDM
      PAM worker via the `gdm-authd` PAM service";
    - `pam_authd_exec.so`, a C wrapper that runs a Go helper for `sshd`,
      `su` and `sudo`, "where loading a Go shared library would cause
      threading hangs".
- **GDM protocol.** It uses GDM's CustomJSON PAM extension with its own
  protocol name, `com.ubuntu.authd.gdm`, defined in
  [`gdm.proto`](https://github.com/canonical/authd/blob/main/pam/internal/gdm/gdm.proto).
  It runs on its own PAM service, `gdm-authd`, not `gdm-switchable-auth`.
  Ubuntu's gnome-shell carries an `ubuntu-authd` patch series to draw it.
  On Ubuntu Desktop "authd requires a gnome-shell version that contains its
  integration patch"
  ([install](https://ubuntu.com/docs/authd/stable-docs/howto/install-authd/)).
  Upstream gnome-shell does not speak it, so our greeter would need an
  adapter. The adapter would cover:
  - broker selection;
  - mode selection;
  - the device code, drawn with the existing web-login widgets;
  - the local-password step, drawn as secret queries, as the greeter
    already does to change an expired SSSD password.
- **License.** LGPL-3.0, with GPL-3.0 parts (`COPYING`, `COPYING.LESSER`).
- **Maturity and cadence.**
  - The repository was created in June 2023.
  - It is still 0.x: 0.7.2, 2026-11-23.
  - There have been twelve releases in 2026 (`debian/changelog`).
  - The configuration and protocol are still moving between minors.
- **Outside Ubuntu.**
  - Ubuntu is the only documented target.
  - We found no Fedora, Arch or NixOS package; only a spec file in a
    CentOS source-git mirror.
  - Fedora's package named `authd` is an unrelated RFC 1413 ident daemon.
- **Packaging for Ohio without snaps.**
  - The daemon, the PAM and NSS modules and the brokers all build from the
    one repository (Go and Rust). Ohio already builds Go elements
    (`elements/core/syncthing-go.bst`).
  - The work is:
    - vendoring the Go and Cargo dependencies;
    - installing each broker with its D-Bus service file and the
      `/etc/authd/brokers.d` declaration the snaps normally provide;
    - PAM files for `gdm-authd` and the system stack;
    - `nsswitch.conf` entries.
  - It is unproven: every documented install uses snaps.
- **Users, UIDs and homes.**
  - Users exist only in authd's database, served through NSS. They are
    never written to `/etc/passwd`, and "tools like `usermod`, `userdel`,
    and `groupmod` ... may not work consistently"
    ([user-management.md](https://github.com/canonical/authd/blob/main/docs/explanation/user-management.md)).
  - `authctl` manages them.
  - UID and GID ranges are set in `/etc/authd/authd.yaml`.
  - Homes are created under `home_base_dir` (default `/home`).
  - Not checked: AccountsService and Settings → Users with such users.
- **Offline.** The local password, with the `force_access_check_with_provider`
  switch, as above.
- **Providers.**
  - Google, personal and Workspace
    ([Canonical](https://ubuntu.com/blog/google-authd-broker-ubuntu-desktop-server)).
  - Entra ID.
  - A generic OpenID Connect provider with the device grant: Keycloak is
    documented. Stalwart has the device grant and ID tokens, but is
    untested.
  - Not Spindle's built-in provider, which issues no ID token.

### SSSD

- **The identity-provider back end.**
  - `id_provider = idp` arrived in SSSD 2.11.0 (June 2025)
    ([sssd-devel](https://lists.fedorahosted.org/archives/list/sssd-devel@lists.fedorahosted.org/2025/6/)).
  - It reads users and groups through the provider's own REST API, with a
    client that has directory read rights, and authenticates with the RFC
    8628 device grant
    ([SSSD](https://sssd.io/docs/idp/idp-introduction.html)).
  - `idp_type` takes only `entra_id` and `keycloak:<base URI>`
    ([sssd-idp(5)](https://man.archlinux.org/man/sssd-idp.5.en)).
  - Fedora 44 and 45 ship SSSD 2.13.2; rawhide has 2.14.0 beta 2.
- **Google and generic OpenID Connect.** No. There is no `idp_type` for
  Google or for a generic provider, because SSSD needs a directory API
  beyond OpenID Connect to list users and groups.
  - Stalwart, Authentik and Spindle are not supported.
  - Keycloak is.
  - An IdM (FreeIPA) server can delegate its users' login to an outside
    provider, including Google and GitHub, and SSSD then shows the same
    `eidp` prompt
    ([Red Hat](https://docs.redhat.com/en/documentation/red_hat_enterprise_linux/9/html/managing_idm_users_groups_hosts_and_access_control_rules/using-external-identity-providers-to-authenticate-to-idm)).
    That needs an IdM server, which is far heavier than a family server.
- **PAM prompts.** SSSD's PAM responder sends the available mechanisms
  (password, smartcard, passkey, external IdP `eidp`) as JSON over GDM's
  CustomJSON extension. GDM answers with an `authSelection` reply. It is
  enabled with `pam_json_services = gdm-switchable-auth`
  ([design page](https://sssd.io/design-pages/passwordless_gdm.html),
  [RHEL 10](https://docs.redhat.com/en/documentation/red_hat_enterprise_linux/10/html/managing_idm_users_groups_hosts_and_access_control_rules/authentication-mechanism-selection-in-gdm)).
  The GNOME slides cite SSSD 2.12.0 for it.
- **GNOME 51.**
  - gnome-shell gained `authServicesSSSDSwitchable.js` on 2026-07-31
    ("gdm: Add authServicesSSSDSwitchable") and draws the `eidp` mechanism
    with `webLogin.js`.
  - Its handler checks only that the service is `gdm-switchable-auth`. It
    ignores the protocol name (`_handleOnCustomJSONRequest(serviceName,
    _protocol, _version, json)`).
  - Our greeter already does the same (#1164).
- **Offline.** Not documented for the `idp` provider. Credential caching
  is documented for SSSD's password-based providers.
- **Users.** NSS users from SSSD's cache, with `fallback_homedir` and
  `default_shell` set in `sssd.conf`. Access control uses SSSD's usual
  `access_provider`, for example `simple` allow lists.
- **In Ohio.** Ohio builds no SSSD element today.

### Our own

A Tuna module, built the way the two above are, but only for what we
need. Every primitive it would need, with the components to reuse, is in
[auth-primitives.md](auth-primitives.md).

- **Pieces.**
  - **A Rust PAM module**: a thin shim that only relays the conversation
    to a daemon, as authd's exec wrapper and `pam_systemd_home` do, so that
    no OAuth or network code runs inside GDM's worker or `sudo`.
  - **A daemon** (`tuna-idbroker`; the 2026-12-10 decision made this the design). It does:
    - the device grant;
    - ID-token checks, or for Spindle the Matrix device grant (MSC4341)
      plus `whoami`, so Spindle needs no ID tokens;
    - the allowlist;
    - the local-password hash for offline login.
  - **Users through userdb, not an NSS module.** The daemon serves
    `io.systemd.UserDatabase` on a socket in `/run/systemd/userdb/`, and
    `nss-systemd` makes the users visible to every NSS caller
    ([systemd User/Group Record Lookup API](https://systemd.io/USER_GROUP_API/)).
    There is no NSS code of ours.
  - **No new greeter protocol.** The PAM module speaks SSSD's
    `authSelection` JSON on `gdm-switchable-auth`, with an `eidp`
    mechanism (`initPrompt`, `linkPrompt`, `uri`, `code`). Upstream
    gnome-shell 51 and our greeter already draw it. So the same module
    would work under stock GNOME.
- **Scope: a rough estimate, not a plan.**
  - The PAM shim: a few hundred lines.
  - The daemon: a few thousand, reusing an OAuth crate.
  - The userdb provider.
  - The Initial Setup page.
  - Tests and a VM proof lane.

  That is about two months for one person, and then permanent upkeep.
- **Security surface.**
  - PAM modules run as root inside login, GDM and `sudo`, and a bug there
    is a local root or an authentication bypass. Keeping the module a
    relay narrows that, but the daemon is still a root service that parses
    network input (provider metadata, JWTs).
  - The offline cache is a password hash: Argon2id, root-only, per user.
  - The allowlist is root-owned configuration.
  - We would be the only reviewers. SSSD has been in RHEL for over a
    decade; authd has Canonical's team.
- **homed.**
  - A userdb provider can coexist with systemd-homed.
  - Making the account a homed user, whose home is encrypted with the
    local password set after the first online login, is possible in
    principle. It is unresearched.
- **Upstream.** There is no upstream for the module itself. The prompt
  protocol is upstream's (SSSD and GNOME), so if the module proves out, the
  natural path is a generic OpenID Connect `idp_type` proposed to SSSD.

### Shared criteria

| | authd | SSSD `idp` | Our own ([primitives](auth-primitives.md)) |
|---|---|---|---|
| Google, personal | yes | no | yes (device grant, `openid email profile`) |
| Google Workspace | yes | no | yes |
| Entra ID | yes | yes | only if we add it |
| Generic OpenID Connect (Keycloak, Authentik, Stalwart) | yes, with the device grant (Keycloak documented) | Keycloak only | yes |
| Our own server | Stalwart, probably; not Spindle | no | Stalwart and Spindle (Matrix device grant + `whoami`) |
| Greeter work | a `com.ubuntu.authd.gdm` adapter on `gdm-authd` | none (done in #1164) | none, if we speak SSSD's JSON |
| Works under stock GNOME 51 | no (needs Ubuntu's gnome-shell patches) | yes | yes |
| Packaging for Ohio | Go + Rust from one repo; brokers without snaps is untried | C; Ohio has no SSSD element yet | ours, in Rust |
| Users | authd database via NSS; not in `/etc/passwd` | SSSD cache via NSS | userdb via `nss-systemd` |
| Offline | local password; switchable provider check | not documented for `idp` | ours to design (local password) |
| Admin allowlist | `OWNER`, `ALL`, named users; no domain pattern | `access_provider` (for example `simple`) | ours to design |
| First user from Initial Setup | `owner` set from the address | needs a directory to exist first | ours to design |
| LUKS + TPM2 | independent: needs TPM2 unlock before the greeter | same | same |
| systemd-homed | no | no | possible, unresearched |
| Security record | young (2023, 0.x); Go PAM library in GDM's worker | long (RHEL); C | none; all ours |
| Upstreamability of our work | the greeter adapter is Tuna-only | already upstream | none, except a later SSSD `idp_type` proposal |
| Maintenance for a small team | track a fast-moving 0.x project plus a downstream adapter | low, but it cannot do the owner's case | the highest: a root auth path we own |

### What the owner would need answered to decide (answered)

Answered by the 2026-12-10 decisions: our server too (Stalwart, with
Spindle through the Matrix device grant), we own the root-side code but
keep it a relay with an outside review, no downstream authd adapter,
stock GNOME works, and homed stays possible.

1. **Is Google login itself the goal, or "log in with my server" too?** If
   only Entra or Keycloak fleets mattered, SSSD would need no work; neither
   is the owner's case.
2. **Is Spindle as the login provider a requirement?** Only "our own" can
   use Spindle without Spindle issuing ID tokens.
3. **How much root-level authentication code will we own?** "Our own" is
   the most code we would maintain in the most sensitive place.
4. **Do we accept a downstream adapter for a 0.x protocol** (authd's) that
   upstream GNOME does not speak?
5. **Should the result work under stock GNOME too?** SSSD and "our own"
   would; authd would not.
6. **Do we want homed users?** Only "our own" leaves that door open.
7. Still unresearched:
   - authd users with AccountsService and Settings → Users;
   - a no-snap authd broker install;
   - SSSD `idp` offline behaviour;
   - the homed path for "our own".

## Machine and account model (any mechanism)

- **Opt-in at Initial Setup.** A new page would ask "How will you sign
  in?":
  - **A password on this computer** (as today);
  - **Your example.org account**, offered when the domain publishes an
    issuer (discovery from
    [accounts-sso.md](accounts-sso.md#discovery-from-one-address));
  - **Google**.

  Picking an online account fixes the owner to that address before the
  first login. With authd, that is `owner = <address>` and
  `owner_extra_groups = wheel`. An unset owner would let whoever logs in
  first own the machine.
- **More people.** The owner adds addresses in Settings → Users, which
  would need a Settings patch. "Anyone" is never the default.
- **Admin control.** A managed machine ships the configuration. For
  Workspace, restricting the Google OAuth client to the organisation is a
  Google-side setting.
- **Offline, PIN and fallback.**
  - A local password set after the first online login is the offline
    credential. A PIN is allowed if the password-quality policy allows it.
  - Whether a disabled account may still log in while the provider is
    unreachable is an open question.
  - A local password account stays available for recovery.
- **The keyring.** oo7's PAM module unlocks the login keyring with the
  login password. A device-code login has no password, so the keyring is
  created at the local-password step.
- **LUKS and TPM.** The disk is unlocked before the greeter. A
  Chromebook-like start needs TPM2 automatic unlock; otherwise the person
  types a LUKS passphrase before they ever see the QR code.
- **systemd-homed.** It does not combine with authd or SSSD users. It
  might with "our own" (above).

## The same model with our own provider

Stalwart is the reference provider (decided 2026-12-10); our broker
supports any generic OpenID Connect provider plus the Matrix device grant,
so the others below also work where the table says so.

| Provider | Device grant | ID token | authd `oidc` | SSSD `idp` | Our own |
|---|---|---|---|---|---|
| **Stalwart (reference)** | yes ([docs](https://stalw.art/docs/auth/oauth/openid-connect); to be proved in tuna-auth's tests) | yes | probably (untested) | no | yes |
| Spindle built-in | yes (spindle#1002, closed) | no | no | no | yes, through the Matrix device grant and `whoami` |
| Kanidm | not listed in its docs | yes | no | no | no |

With a server account, the login works the same way as Google:

1. a QR code at the greeter;
2. a local password;
3. a session.

On first login a notification would offer "Set up alice@example.org's
services". That is the SSO group flow, prefilled. Because the device-code
sign-in happened on a phone, the laptop's browser has no IdP session yet,
so that flow asks for the password once more, and the remaining services
pass through.

## If it goes ahead

Whichever mechanism is chosen, the shared work is:

- the Initial Setup page;
- the first-session prompt that starts GOA's Google sign-in or the SSO
  group flow;
- the GOA fork's `login_hint` for Google;
- a Tuna Google client of the "TVs and Limited Input devices" type. It uses
  only non-sensitive scopes, so it needs no restricted-scope review.

Per mechanism:

- **authd.**
  - Ohio elements for authd and its brokers, without snaps.
  - The `com.ubuntu.authd.gdm` adapter in `crates/greeter`.
- **SSSD.**
  - An Ohio SSSD element.
  - Nothing in the greeter.
  - Only Entra ID and Keycloak.
- **Our own.**
  - The PAM shim, the daemon, the userdb provider.
  - Nothing in the greeter.

A test that fits all three: in an Ohio VM with TPM2 unlock,

- Initial Setup with a server account;
- a QR login against a throwaway provider;
- a second login with the network off;
- the first-session prompt creates the SSO group;
- the same with a Google test account where the mechanism supports
  Google.

## Coexistence with SSSD

Enterprise logins (FreeIPA, Active Directory, and Entra ID or Keycloak
through SSSD's `id_provider = idp`) use SSSD and realmd, unchanged, next
to our stack. Each user has one owner, decided by name and UID range; the
PAM stack tries `pam_tuna` first, which answers "unknown user" at once for
anyone not its own, then `pam_sss`, then `pam_unix`. SSSD's prompts use
the same `authSelection` JSON, so the greeter renders both. The details
(stack, ranges, realmd joins, Kerberos single sign-on, the prompts) are in
[auth-primitives.md](auth-primitives.md#coexistence-with-sssd-freeipa-and-active-directory).

## Open questions

Decided on 2026-12-10: question 2 (our own). The rest stay open.

1. **Whether to do this at all, and when.**
   - For: the owner asked for it, and GNOME 51 and our greeter already
     have the screen.
   - Against: it gives no mail or calendar access (Google's scope limits),
     and it needs TPM2 unlock to feel like a Chromebook.
   - Leaning, on sequencing only: after SSO phase 1b, which it builds on,
     and opt-in rather than the default.
2. **Which mechanism**: **decided 2026-12-10, our own.** It was authd,
   SSSD or our own. See the table and the
   questions [above](#what-the-owner-would-need-answered-to-decide).
   - The evidence leans away from SSSD for this use, because it cannot do
     Google or our server.
   - Between authd and our own, the trade is a fast-moving downstream
     adapter against owning a root authentication path.
3. **A Tuna Google client.** Registering a device-type client means a
   Google Cloud project in Tuna's name and Google's brand verification for
   the consent screen. Not yet researched: what that verification asks for,
   and who holds the project. The broker's Google profile is not built
   until the owner registers the client; what is needed is listed in #1693.
4. **The offline default.** Should a disabled account still log in while
   the provider is unreachable?
   - authd's default is yes, to avoid lockouts.
   - `force_access_check_with_provider` makes it no, but then offline
     login fails.
