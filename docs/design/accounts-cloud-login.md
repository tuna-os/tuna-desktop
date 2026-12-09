# Accounts: signing in to the computer with Google or a server account

Status: **proposed**, 2026-12-09. Design only. A companion to
[accounts-sso.md](accounts-sso.md), which covers signing in to
*services* once a session is running. This document covers the login
screen.

The owner asked:

> Could we enable logging in to a Google account from the login? Like a
> Chromebook?

## Summary

- **Yes, with authd, and our greeter is most of the way there.** Canonical's
  [authd](https://github.com/canonical/authd) (LGPL-3.0) signs a person in
  at the login screen with Google, Microsoft Entra ID or a generic OpenID
  Connect provider:
  - the sign-in is the OAuth device-code flow, shown as a QR code and a
    code;
  - authd creates the local user on first login;
  - it then asks for a local password, which it uses for later and offline
    logins.

  Its Google broker accepts **personal Google accounts as well as
  Workspace** ([Canonical](https://ubuntu.com/blog/google-authd-broker-ubuntu-desktop-server)).
- **Our greeter already draws the device-code screen.** `crates/greeter`
  renders GDM 51's web-login prompt (QR code, URL, login code) for SSSD's
  `eidp` mechanism (#1164). authd talks to the shell through its own
  CustomJSON protocol, `com.ubuntu.authd.gdm`. Ubuntu supports that
  protocol through its gnome-shell patch series. We would implement it in
  the greeter instead, and patch no gnome-shell.
- **It is not a Chromebook.** Google allows only `openid`, `email` and
  `profile` (plus two Drive and two YouTube scopes) in the device flow
  ([Google](https://developers.google.com/identity/protocols/oauth2/limited-input-device)),
  so the login cannot also open Gmail or Calendar. After the first login,
  the session offers to add the same address to Online Accounts, which is a
  second, browser sign-in. The same holds for a server account: login, then
  the SSO group flow, prefilled.
- **Recommendation: build it as an opt-in phase after phase 1b,** with the
  generic OpenID Connect broker against the family server first and Google
  second. Do not make it the default way to set up a Tuna machine.

## What exists

### authd (Canonical)

**Merged** (in the Ubuntu 26.04 archive; a PPA on 24.04):

- **Parts.** A daemon, PAM and NSS modules, and brokers over D-Bus
  ([architecture](https://ubuntu.com/docs/authd/stable-docs/explanation/authd-architecture/)).
  The brokers live in the same repository (`brokers/`, with `google`,
  `msentraid` and `oidc` configuration variants) and ship as snaps:
  `authd-google`, `authd-msentraid`, `authd-oidc`
  ([install](https://ubuntu.com/docs/authd/stable-docs/howto/install-authd/)).
- **Flows.** Google uses the device-code flow only. Entra ID uses the
  device code, or Entra's own passwordless and MFA flow
  ([authentication flows](https://github.com/canonical/authd/blob/main/docs/reference/authentication-flows.md)).
- **Local password.** "Upon successful authentication, the user is
  prompted to enter a local password. This password can be used for
  offline authentication" ([login-gdm.md](https://github.com/canonical/authd/blob/main/docs/howto/login-gdm.md)). It is checked
  against `libpwquality`, and only a salted hash is stored.
- **Offline.** If the provider is unreachable, the local password still
  logs in, unless `force_access_check_with_provider` is set. When the
  provider *is* reachable, a disabled or removed account is denied
  ([security.md](https://github.com/canonical/authd/blob/main/docs/explanation/security.md)).
- **Who may sign in.** `allowed_users` takes `OWNER` (the default), `ALL`
  or named users. If `owner` is unset, the first person to log in becomes
  the owner. `owner_extra_groups` (for example `wheel`) makes the owner an
  administrator ([configure-authd.md](https://github.com/canonical/authd/blob/main/docs/howto/configure-authd.md)). We found no
  domain-pattern option.
- **GDM.** The PAM module speaks the GDM CustomJSON protocol
  `com.ubuntu.authd.gdm` ([extension.h](https://github.com/canonical/authd/blob/main/pam/internal/gdm/extension.h), [gdm.proto](https://github.com/canonical/authd/blob/main/pam/internal/gdm/gdm.proto)).
  On Ubuntu Desktop "authd requires a gnome-shell version that contains
  its integration patch".
- **Outside Ubuntu.** It is packaged as debs and snaps. We found only a
  CentOS source-git spec, and no Fedora package.

### Himmelblau (Entra ID only)

[Himmelblau](https://github.com/himmelblau-idm/himmelblau) (GPL-3.0, Rust;
3.1.16, 2026-12-09) does Entra ID and Intune: PAM and NSS, the device flow
with a QR code from `verification_uri_complete`, a Hello-style PIN, and
Intune compliance. It has packages for Fedora, openSUSE, Debian, Ubuntu and
NixOS. It is the better choice for a managed Entra fleet. It has no Google
or generic OpenID Connect support, so it does not answer the owner's
question.

### SSSD's identity-provider support

SSSD 2.11 added `id_provider = idp`, which uses the device flow at login
([SSSD](https://sssd.io/docs/idp/idp-introduction.html)). It supports
Keycloak and Entra ID only, because it reads users and groups through each
provider's own REST API. Our greeter already handles its `eidp` prompt.
That covers Keycloak and Entra fleets with no Tuna code, but not Google,
Stalwart or Spindle.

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
- **Tokens are bound to the client that got them.** A login token from
  authd's Google client cannot become a token for GOA's Google client.

So **GOA cannot be seeded from the login token.** The realistic flow is:
log in with Google at the greeter, then on the first session a
notification "Add this Google account to Online Accounts?". That runs GOA's
Google sign-in in the browser with the address prefilled. Prefilling needs
a small fork patch to pass `login_hint` to the Google provider.

## Our greeter

`tuna-greeter` is a GDM greeter: it drives GDM's `UserVerifier` on D-Bus
in place of gnome-shell's login dialog.

- `crates/greeter/src/conversation.rs` maps GDM's PAM conversation to the
  shared AuthPrompt machine: `SecretInfoQuery` and `InfoQuery` become
  queries, `ChoiceQuery` becomes a choice list, `Info` and `Problem` become
  messages. It speaks SSSD's CustomJSON `auth-mechanisms` protocol.
- `crates/greeter/src/auth_ui.rs` draws the web-login prompt: a message,
  a QR code of the URL, the URL, "Login code", and Cancel and Done.
- The quick settings at the greeter show the network, so Wi-Fi can be
  joined before a first online login.

What authd needs from the greeter:

1. **An adapter for `com.ubuntu.authd.gdm`**, beside the SSSD one in
   `conversation.rs`. It covers:
   - broker selection, a choice list ("Local password", "Google",
     "example.org");
   - authentication-mode selection;
   - the device-code mode, drawn with the existing web-login widgets;
   - the "create a local password" step, drawn as secret queries, as the
     greeter already does to change an expired SSSD password.

   The protocol is defined in `gdm.proto`. Ubuntu's gnome-shell patch
   series is the reference for the order of requests.
2. **Plain PAM fallback.** Without the CustomJSON extension, authd's PAM
   module falls back to text prompts, which the greeter already shows. That
   is enough for a first test, but not a usable QR code.
3. **Tests.** A fake authd in the greeter's unit tests, as the SSSD passkey
   and expiry cases do (`a5764d501`), and a proof lane that logs in with
   authd's example broker in a VM.

## Machine and account model

- **Opt-in at Initial Setup.** A new page asks "How will you sign in?":
  - **A password on this computer** (the default, as today);
  - **Your example.org account**, offered when the network is up and the
    person typed an address whose domain publishes an issuer (discovery
    from [accounts-sso.md](accounts-sso.md#discovery-from-one-address));
  - **Google**.

  Picking an online account writes the broker configuration with
  `owner = <that address>` and `owner_extra_groups = wheel`. The first
  login is then at the greeter, by QR code, and only that address can
  become the owner. We never leave `owner` unset, because then whoever logs
  in first owns the machine.
- **More people.** The owner adds addresses in Settings → Users ("Add a
  Google user" or "Add an example.org user"), which appends to
  `allowed_users`. `ALL` is never the default.
- **Admin control.** On a managed machine the broker configuration is
  shipped by the administrator. For Workspace, restricting the Google OAuth
  client to the organisation is a Google-side setting. A domain allowlist
  in authd itself would be an upstream feature request.
- **Offline, PIN and fallback.** The local password authd asks for after
  the first device-code login is the offline credential. A PIN is allowed
  if the `libpwquality` policy allows it. The owner keeps the choice to set
  `force_access_check_with_provider` (secure, but locks out offline) or not
  (the default: the local password works offline). A local password account
  stays available for recovery.
- **The keyring.** oo7's PAM module unlocks the login keyring with the
  login password. A device-code login has no password, so the first
  session's keyring is created at the local-password step, and later
  logins with the local password unlock it as today.
- **LUKS and TPM.** The disk is unlocked before the greeter. A
  Chromebook-like start needs TPM2 automatic unlock. Otherwise the person
  types a LUKS passphrase before they ever see the QR code. Ohio's TPM
  enrolment is a precondition, not part of this phase.
- **systemd-homed: no.** A homed user's home is encrypted with that user's
  own password, and authd users are NSS users with ordinary homes. We do
  not combine the two.

## The same model with our own provider

authd's generic `oidc` broker needs an OpenID Connect provider with the
device grant:

| Provider | Device grant | ID token | Works with authd-oidc |
|---|---|---|---|
| Stalwart (reference IdP in accounts-sso.md) | yes ([docs](https://stalw.art/docs/auth/oauth/openid-connect)) | yes | yes |
| Spindle built-in | yes (spindle#1002, closed) | no | **no**; it would need the general-IdP scope that accounts-sso.md leaves to the owner |
| Kanidm | not listed in its docs | yes | no |

With Stalwart as the IdP, "log in with your example.org account" works
the same way as Google:

1. a QR code at the greeter;
2. a local password;
3. a session.

On first login a notification offers "Set up alice@example.org's
services". That is the SSO group flow, prefilled. Because the device-code
sign-in happened on a phone, the laptop's browser has no IdP session yet,
so that flow asks for the password once more, and the remaining services
pass through. This costs one more sign-in than a Chromebook.

## Where it sits

**Phase 6: sign in to the computer (new; after phase 1b; 3 to 4 weeks).**

- **Ohio**:
  - build authd and its `oidc` and `google` brokers from source as
    BuildStream elements: no snaps;
  - PAM and NSS configuration;
  - the broker configuration written by Initial Setup;
  - TPM2 unlock as a stated precondition.
- **tuna-desktop**:
  - the `com.ubuntu.authd.gdm` adapter in `crates/greeter`;
  - the Initial Setup page;
  - the first-session prompt that starts the GOA Google sign-in or the SSO
    group flow with the address;
  - a proof lane that uses authd's example broker.
- **GOA fork**: pass `login_hint` to the Google provider.
- **Google**: register a "TVs and Limited Input devices" client for Tuna.
  It uses only non-sensitive scopes, so it needs no restricted-scope
  review.

Exit: in an Ohio VM with TPM2 unlock:

- a fresh install picks "example.org account" in Initial Setup;
- the greeter shows the QR code, and the login completes against a
  throwaway Stalwart;
- the local password is set, and a second login works with the network
  off;
- the first session's prompt creates the SSO group;
- the same, separately, with a Google test account.

## Decisions for the owner

1. **Whether to do this at all, and when.** The recommendation is phase 6,
   opt-in, after phase 1b. A local password stays the default setup.
2. **Carry authd.** That means building authd and its brokers in Ohio and
   carrying a `com.ubuntu.authd.gdm` adapter in our greeter. The
   alternative is SSSD's `idp` provider, which needs no greeter work, but it
   cannot do Google or our own server.
3. **Register a Tuna Google client** (device type), and accept Google's
   brand verification for it.
4. **The offline default.** Should a disabled account still log in while
   the provider is unreachable? authd's default is yes; the alternative is
   `force_access_check_with_provider`.
