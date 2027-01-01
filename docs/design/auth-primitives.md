# Auth primitives: what a Tuna-owned authentication stack would be made of

Status: **decided, 2026-12-10: Tuna builds its own login and authentication
stack** (not authd, not SSSD). The owner's words: "Make the SSO thing the
roll your own one". The code lives in
[tuna-os/tuna-auth](https://github.com/tuna-os/tuna-auth). Nothing is
enabled in Ohio or any image until the outside security review in
[Risks](#risks), item 1.

On 2026-12-10 the owner also widened the scope: "Tuna-desktop should
support open standards and protocols for SSO and ideally freeipa and sssd
(AD) too along with MDM future". Our stack is the consumer and self-hosted
path; enterprise directories (FreeIPA, Active Directory) work through SSSD,
side by side with it ([Coexistence with SSSD](#coexistence-with-sssd-freeipa-and-active-directory)).
MDM is a future design: [mdm.md](mdm.md).

### Why our own

The comparison that led here is kept as background in
[accounts-cloud-login.md](accounts-cloud-login.md#login-mechanism-authd-vs-sssd-vs-our-own).
In short:

- **It is the only option that does both of the owner's cases.** Google
  login and login with our own server. SSSD's `idp` provider does Entra ID
  and Keycloak only. authd cannot use Spindle, and it needs a downstream
  adapter for its own `com.ubuntu.authd.gdm` protocol that stock GNOME
  does not speak.
- **No new greeter protocol.** The PAM module speaks SSSD's
  `authSelection` JSON on `gdm-switchable-auth`, which gnome-shell 51 and
  our greeter (#1164) already draw. So it also works under stock GNOME.
- **No NSS module.** Users come through systemd's userdb varlink API.
- **It leaves room for homed users**, which neither alternative does.
- **The cost is accepted:** about two months of work, and a root
  authentication path we own. The design narrows that path to a relay of
  a few hundred lines, and nothing ships before an outside review.

**The Kanidm-resolver variant is not taken.** Kanidm's AI/LLM policy
forbids LLM-written contributions, so a provider written by our agents
could only be a fork we could never upstream. We build the greenfield
variant, contribute nothing to Kanidm, and copy none of its code. Depending
on its published crates under their licence (for example
`kanidm-hsm-crypto`, MPL-2.0, GPL-compatible) stays allowed.

The owner asked:

> Let's add all the primitives for authentication and authorization.
> Supporting OIDC passkeys etc. if we were to make our own I'm sure a lot
> of the pieces already exist.

They do. Most primitives have a mature component we can adopt unchanged.
The pieces we would write are glue: a broker, a thin PAM shim, a userdb
provider and the UI. The two biggest findings:

- **Kanidm's Unix resolver already has the shape we need.** Its
  `IdProvider` trait (MPL-2.0, Rust) has device-authorization-grant, PIN
  and offline steps, and it keeps a TPM-bound offline cache. It is being
  split into generic "sparkle" PAM/NSS layers
  ([kanidm#4280](https://github.com/kanidm/kanidm/pull/4280), 2026-04-29).
  Himmelblau builds on Kanidm's crates.
  - Kanidm's [AI/LLM policy](https://github.com/kanidm/kanidm/blob/master/book/src/developers/ai_llm_policy.md)
    forbids LLM-generated code and documentation, so an agent-written
    provider could never go upstream there. It could only be a downstream
    fork, or be written by a person.
- **GNOME 51 already defines the prompt protocol.** gnome-shell 51 draws
  password, smartcard, passkey and web-login (QR) mechanisms from SSSD's
  `authSelection` JSON on the `gdm-switchable-auth` PAM service. It ignores
  the protocol name. A Tuna PAM module that speaks that JSON needs no
  greeter change and works under stock GNOME.

Labels: **merged** (released), **proposed** (open PR, issue or draft),
**idea** (no code). Versions were checked on 2026-12-09.

## Layers

```
 UI (session side, unprivileged)
   tuna-greeter + lock screen ─ Initial Setup page ─ Settings → Users/Apps
        │ GDM UserVerifier (D-Bus): CustomJSON authSelection, PAM queries
 ───────┼───────────────────────────────────────────────────────────────
 Login plumbing (root, in the caller's process)
   Linux-PAM ── pam_tuna.so  (Rust cdylib: relays only, no network, no parsing)
        │ varlink (/run/tuna-auth/pam)
 ───────┼───────────────────────────────────────────────────────────────
 Broker (system service, its own user, sandboxed, network allowed)
   tuna-idbroker: OIDC device / loopback flows, Matrix device grant,
   ID-token checks, allowlist, offline cache (TPM-sealed),
   io.systemd.UserDatabase provider, token refresh and revocation
        │ varlink (/run/tuna-auth/tasks)          │ /run/systemd/userdb/
 ───────┼─────────────────────────────────────────┼──────────────────────
 Privileged tasks (root, tiny)                    │ nss-systemd → every
   tuna-idtasks: create the home (or ask homed),  │ getpwnam() caller
   nothing else                                   ▼
 ───────────────────────────────────────────────────────────────────────
 Adopted unchanged: systemd (userdb, homed, cryptenroll, creds), polkit,
 oo7, fprintd, libfido2 / pam_u2f, OpenSC / p11-kit, tpm2-tss,
 xdg-desktop-portal (+ experimental Credential portal), credentialsd
```

**The candidate daemon split.**

- **`pam_tuna.so`.** The only code that runs as root inside GDM's worker,
  `sudo` or `login`. It:
  - opens a varlink connection;
  - forwards PAM items and conversation messages both ways, including
    GDM's CustomJSON blob as opaque bytes;
  - returns the broker's verdict.

  There is no OAuth, no JSON parsing beyond framing, and no network. This
  is the pattern of authd's exec wrapper
  ([pam/README.md](https://github.com/canonical/authd/blob/main/pam/README.md))
  and of `pam_systemd_home`, which talks to homed over D-Bus.
- **`tuna-idbroker`.** A system service with its own user, not root, with
  `ProtectSystem=strict`, its state directory and `/dev/tpmrm0` access only.
  It holds every network and parsing surface.
- **`tuna-idtasks`.** Root, and only for what needs root: creating a home
  (or asking systemd-homed to), with the UID the broker allocated. This is
  Kanidm's split between `kanidm-unixd` and `kanidm-unixd-tasks`
  ([Kanidm book](https://kanidm.github.io/kanidm/stable/integrations/pam_and_nsswitch.html)).
- **Group membership** comes from the broker's userdb records, so nothing
  ever writes `/etc/passwd` or `/etc/group`.

The working names avoid "tuna-authd", which would be confused with
Canonical's authd.

**The main alternative for the broker** (not taken on 2026-12-10; see
[Why our own](#why-our-own)) was a downstream `IdProvider` for
Kanidm's resolver: an OpenID Connect provider and a Matrix provider beside
Kanidm's own.

- What it reuses:
  - the resolver daemon and the tasks daemon;
  - the TPM-bound cache;
  - the PAM and NSS modules;
  - the PIN steps.
- What it costs:
  - carrying a fork of an MPL-2.0 codebase we cannot upstream to;
  - teaching `pam_sparkle` (or our shim in front of the resolver) the GDM
    JSON.

Both variants are tracked in the broker issue.

## The primitives

Each entry gives the component to reuse, its license, language, maturity
and packaging, what is missing, and the glue we would write. "Fedora"
means Fedora 45 (mdapi, 2026-12-09); Ohio builds from source in
BuildStream either way.

### Authentication factors

#### Local password

- **Reuse.**
  - For local users: Linux-PAM `pam_unix` with yescrypt.
  - For IdP users: a local password set after the first online login,
    hashed with Argon2id (`argon2` crate, MIT/Apache-2.0) and sealed to the
    TPM (below).
  - Precedent: authd asks for exactly this
    ([login-gdm.md](https://github.com/canonical/authd/blob/main/docs/howto/login-gdm.md)),
    and so does Kanidm's resolver (`SetupPin` and `Pin` in
    [`interface.rs`](https://github.com/kanidm/kanidm/blob/master/unix_integration/resolver_common/src/idprovider/interface.rs)).
- **Gap.** None in components.
- **Glue.**
  - The broker's "set a local password" step.
  - A quality check (`libpwquality`, as authd uses).
  - Change and reset from Settings → Users.

#### PIN

- **Reuse.**
  - A PIN is a short local password whose brute-force protection comes
    from the TPM's dictionary-attack lockout, not from its length:
    Himmelblau's Hello PIN, and Kanidm's `SetupPin` and `Pin` with
    `hsm_type = tpm`.
  - `kanidm-hsm-crypto` 0.4 (MPL-2.0, Rust, 0.29M downloads) wraps that.
    Kanidm's resolver and Himmelblau both use it (Himmelblau's
    `Cargo.toml`).
- **Gap.** A PIN without a TPM is just a weak password: refuse it there.
- **Glue.** PIN setup in Initial Setup and Settings; a TPM presence check.

#### OpenID Connect: device flow and browser flow

- **Reuse.**
  - [`openidconnect`](https://github.com/ramosbugs/openidconnect-rs) 4.1.0
    (MIT, 19.9M downloads) and [`oauth2`](https://github.com/ramosbugs/oauth2-rs)
    5.0.0 (MIT/Apache-2.0, 71.5M). Both cover the device grant (RFC 8628),
    PKCE, discovery and ID-token verification.
  - The browser and loopback flow already exists in our GOA fork's Matrix
    provider, for in-session use.
- **Gap.**
  - The greeter has no browser, so login uses the device flow only. The
    browser flow is for in-session sign-ins (GOA, the SSO group).
  - Google's device flow allows only `openid`, `email` and `profile`
    ([Google](https://developers.google.com/identity/protocols/oauth2/limited-input-device)).
  - Spindle's built-in provider issues no ID token. The broker would use
    the Matrix device grant (MSC4341, spindle#1002) and `whoami` instead,
    and record `@alice:example.org` as the identity.
- **Glue.** Provider profiles: generic OpenID Connect, Google (with the
  `hd` hosted-domain claim for Workspace allowlists), and Matrix.

#### FIDO2 and passkeys as a login factor

- **Reuse.**
  - [`pam_u2f`](https://developers.yubico.com/pam-u2f/) (BSD-2-Clause, C,
    Yubico; Fedora 1.4.0) on [libfido2](https://github.com/Yubico/libfido2)
    (BSD-2-Clause, C; Fedora 1.17.0). It is local-only: a mapping file of
    credential IDs and public keys.
  - systemd-homed: `homectl --fido2-device` uses FIDO2 `hmac-secret` to
    unlock a LUKS-per-home
    ([homectl](https://www.freedesktop.org/software/systemd/man/latest/homectl.html)).
  - SSSD `sssd-passkey` (Fedora 2.13.2): assertion against a public key
    stored in IdM, AD or LDAP; not for local users
    ([design](https://sssd.io/design-pages/passkey_authentication.html)).
  - GNOME 51's switchable prompt has a passkey role, with PIN entry and a
    "touch the key" message (`authServicesSSSDSwitchable.js`).
  - Rust: [`ctap-hid-fido2`](https://github.com/gebogebogebo/ctap-hid-fido2)
    3.6.1 (MIT), [`authenticator`](https://github.com/mozilla/authenticator-rs)
    0.5.0 (MPL-2.0, Mozilla), `fido2-rs` 0.6.0 (MIT, a libfido2 binding).
- **Done for local users.** [login-passkeys.md](../login-passkeys.md) uses
  pam_u2f at the login screen and the lock screen.
- **Gap.** Nothing binds a security key to an IdP user. pam_u2f knows
  local users only, and SSSD needs a directory.
- **Glue.** The broker enrols a key for an IdP user (credential ID and
  public key, or an `hmac-secret` salt) in its own store. It offers a
  `passkey` mechanism in the `authSelection` JSON, so the existing prompt
  draws it. Where the user is homed, use homed's own FIDO2 unlock instead.

#### FIDO2 and passkeys as a platform authenticator for apps and browsers

- **Reuse.**
  - [credentialsd](https://github.com/linux-credentials/credentialsd)
    (LGPL-3.0-only, Rust, linux-credentials). It is a credential service,
    a reference UI and a Firefox extension. Its README says "Proposal" and
    marks its browser features experimental. It has RPMs on OBS for Fedora
    and openSUSE, and an AUR package (0.4.0).
  - [libwebauthn](https://github.com/linux-credentials/libwebauthn)
    (LGPL-2.1+, Rust) underneath it:
    - USB HID, BLE, opt-in NFC, and hybrid (caBLE v2, QR over BLE);
    - **a TPM platform authenticator is "planned, not yet implemented"**.
  - xdg-desktop-portal's experimental Credential portal (#1889), merged on
    2026-11-06. Its commit message says "the bulk of the processing is
    deferred to credentialsd". It is behind an experimental flag and in no
    release yet.
  - [#989](https://github.com/flatpak/xdg-desktop-portal/issues/989), the
    older FIDO request, is still open.
  - Server side: [`webauthn-rs`](https://github.com/kanidm/webauthn-rs)
    0.6.2 (MPL-2.0, Kanidm). Authenticator side:
    [`passkey`](https://github.com/1Password/passkey-rs) 0.6.0
    (MIT/Apache-2.0, 1Password).
- **Gap.** A platform authenticator whose keys live in the TPM; a
  shipped portal; browser support beyond an experimental extension.
- **Glue.**
  - Ship credentialsd and the portal backend as an Ohio experiment.
  - Our consent UI in the shell, as the Screenshot portal does.
  - The TPM authenticator is libwebauthn's planned work. We would contribute
    to it, not write our own.

#### TPM2-bound secrets

- **Reuse.**
  - [tpm2-tss](https://github.com/tpm2-software/tpm2-tss) (BSD-2-Clause,
    C; Fedora 4.2.3).
  - [`tss-esapi`](https://github.com/parallaxsecond/rust-tss-esapi) 7.7.0
    (Apache-2.0).
  - `kanidm-hsm-crypto` (above).
  - `systemd-creds` for the broker's own secrets, such as an OAuth client
    secret.
  - `systemd-cryptenroll --tpm2-device` for the disk
    ([man](https://www.freedesktop.org/software/systemd/man/latest/systemd-cryptenroll.html)).
- **Gap.** None in components.
- **Glue.**
  - Seal the offline cache key to the TPM, with a PCR policy that matches
    Ohio's disk unlock.
  - A no-TPM fallback ("soft", as Kanidm's `hsm_type` has).

#### Smartcards and PKCS#11

- **Reuse.**
  - [OpenSC](https://github.com/OpenSC/OpenSC) 0.27.1 (LGPL-2.1, C) and
    p11-kit 0.26.6.
  - GDM's `gdm-smartcard` service, which our greeter already runs (#1164).
  - `homectl --pkcs11-token-uri` for homed.
  - [`cryptoki`](https://github.com/parallaxsecond/rust-cryptoki) 0.12.1
    (Apache-2.0).
- **Gap.** None for local or homed users. For IdP users, certificate
  mapping is a directory feature (SSSD). We would not do it.
- **Glue.** None at first: leave smartcards on the existing GDM path.

#### Fingerprint

- **Reuse.** [fprintd](https://fprint.freedesktop.org/) (GPL-2.0, C;
  Fedora 1.94.5) and `pam_fprintd`. GDM 51 no longer logs in with a
  fingerprint; it only unlocks (greeter notes, #1164).
- **Gap.** A fingerprint does not unlock the keyring or a homed home.
- **Glue.** None for login. For unlocking, keep the current lock-screen
  path.

#### Recovery keys

- **Reuse.** `systemd-cryptenroll --recovery-key` for the disk;
  `homectl --recovery-key` for a homed home.
- **Gap.** Recovering an IdP user when both the IdP and the local password
  are lost.
- **Glue.** A recovery-key step in Initial Setup that covers the disk and,
  if homed, the home. The local admin account stays as the last resort.

### Identity and the user database

#### NSS and userdb

- **Reuse.**
  - systemd's [User/Group Record Lookup API](https://systemd.io/USER_GROUP_API/):
    - a service binds a varlink socket in `/run/systemd/userdb/` and
      answers `io.systemd.UserDatabase.GetUserRecord`, `GetGroupRecord` and
      `GetMemberships`;
    - `nss-systemd` "will automatically synthesize NSS records" for every
      `getpwnam()` caller;
    - records are JSON [user records](https://systemd.io/USER_RECORD/).
  - systemd v262.2 (GPL-2.0 and LGPL-2.1, C).
  - Rust varlink: [`zlink`](https://github.com/z-galaxy/zlink) 0.9.1 (MIT,
    the zbus team) or `varlink` 13.0.0 (MIT/Apache-2.0).
- **Gap.** None. We write no NSS module.
- **Glue.** The broker's userdb provider. It answers for its UID range and
  returns `NoRecordFound` for everything else, as the API requires.

#### UID allocation

- **Reuse.** userdb's per-socket UID-range hints (the `user.userdb.uid`
  xattr, Linux 7.1+, an optimisation only). Kanidm maps a stable attribute
  to a UID (`uid_attr_map`), and authd uses ranges in `authd.yaml`.
- **Gap.** A range that does not collide with homed (60001–60513) or with
  container ranges.
- **Glue.** A fixed Tuna range; the UID allocated once per `(issuer, sub)`
  and stored. It is never derived from an email address, which can change
  owner.

#### Home creation, and systemd-homed

- **Reuse.**
  - Plain homes: the tasks daemon, with `/etc/skel` and SELinux labels, as
    `kanidm-unixd-tasks` does.
  - systemd-homed: LUKS per home, unlocked by the password, a FIDO2
    `hmac-secret` or a PKCS#11 token, plus a recovery key. `homectl`'s
    manual lists no TPM2 option for homes.
  - `pam_systemd_home` unlocks at login.
- **Gap.**
  - homed owns its users' records itself (`io.systemd.Home`), so an IdP
    user who is also a homed user needs the broker to create the homed
    record and *not* serve a second record for the same UID.
  - homed has no notion of an outside identity.
- **Glue.**
  - Option 1, plain homes, is simplest.
  - Option 2: the first login creates a homed user whose secret is the
    local password, with the broker keeping only the `(issuer, sub)` link.
    That is unresearched beyond the manual.

#### The offline credential cache

- **Reuse.** Kanidm's resolver cache: users, groups and TPM-bound
  credentials, with `hsm_type = tpm_if_possible`. Or our own store, using
  `kanidm-hsm-crypto`.
- **Gap.** A policy for how long a cached identity may log in without
  seeing the IdP.
- **Glue.** A maximum offline age, and "deny if the IdP says disabled",
  checked whenever the IdP is reachable (authd's behaviour).

### Login plumbing

#### PAM

- **Reuse.** Linux-PAM. Rust bindings: `pam-sys` 0.5.6 (MIT/Apache-2.0,
  0.9M downloads, last release 2023), `nonstick` 0.1.2 (MIT, 2026) and
  `pamsm` 0.5.5 (GPL-3.0, so unsuitable). Kanidm's `pam_sparkle_common`
  shows a maintained Rust PAM module.
- **Gap.** A small, audited relay module.
- **Glue.**
  - `pam_tuna.so`.
  - PAM stacks for `gdm-switchable-auth`, `login` and `sudo`, written so
    that a missing broker falls through to `pam_unix`.

#### GNOME 51's switchable prompt

- **Reuse.**
  - SSSD's [passwordless GDM](https://sssd.io/design-pages/passwordless_gdm.html)
    JSON: an `authSelection` with `mechanisms` (password, smartcard,
    passkey, `eidp` web login with `initPrompt`, `linkPrompt`, `uri` and
    `code`) and a `priority` list; the reply is `authSelection` with
    `status: "Ok"`.
  - gnome-shell's
    [`authServicesSSSDSwitchable.js`](https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/main/js/gdm/authServicesSSSDSwitchable.js)
    (2026-07-31) reads it on `gdm-switchable-auth` and draws `eidp` with
    `webLogin.js`.
- **Gap.** The JSON is specified by SSSD's design page and gnome-shell's
  code, not a standalone spec.
- **Glue.** The broker builds the JSON, and the shim forwards it. Golden
  tests against gnome-shell's parser.

#### Our greeter and the lock screen

- **Reuse.** `crates/greeter` already implements the switchable protocol,
  web login with a QR code, passkey, smartcard and secret queries (#1164).
  The lock screen shares the `tuna-auth-prompt` machine.
- **Gap.**
  - Re-authenticating at the lock screen for an IdP user: the local
    password or PIN, never a device flow.
  - What the lock screen does when the IdP has disabled the user
    mid-session.
- **Glue.**
  - The broker offers only offline factors on the lock screen's PAM
    service.
  - A broker signal that ends or locks the session on "disabled" (a policy
    question).

### Authorization

#### polkit

- **Reuse.**
  - [polkit](https://github.com/polkit-org/polkit) (LGPL-2.0+, C; latest
    128, Fedora 127).
  - Since polkit 126, rules are JavaScript run by duktape ("mozjs dropped
    in favor of duktape", polkit NEWS), in `/etc/polkit-1/rules.d`. They
    check `subject.isInGroup()`.
- **Gap.** None in polkit.
- **Glue.**
  - Admin is membership of `wheel`, served by the broker's userdb
    `GetMemberships`.
  - Possibly a Tuna rules file for actions an IdP user should never get
    without a local admin.

#### Admin policy and the allowlist

- **Reuse.**
  - authd's model: `allowed_users` (`OWNER`, `ALL` or names), `owner`,
    `owner_extra_groups`.
  - Kanidm's `pam_allowed_login_groups` and its group mapping
    (`has_map_group` in the provider trait).
  - Google's `hd` claim names a Workspace user's domain
    ([Google OpenID Connect](https://developers.google.com/identity/openid-connect/openid-connect)).
- **Gap.** A domain allowlist. Neither authd nor Kanidm has one.
- **Glue.** `/etc/tuna/auth.d/*.toml`:

  ```toml
  [[provider]]
  id = "example"
  issuer = "https://mail.example.org/"
  allow = ["owner", "domain:example.org", "group:family"]
  admin = ["owner", "group:admins"]   # mapped to wheel
  offline_max_days = 30
  ```

  Initial Setup writes it, Settings → Users edits it, and the broker
  enforces it at every online check.

#### Portal grants and the accounts portal

- **Reuse.** xdg-desktop-portal's permission store
  (`org.freedesktop.impl.portal.PermissionStore`), and our accounts portal
  from phase 3 (#1548), which keeps its grants there.
- **Gap.** None new: the portal's design already covers consent and
  revocation.
- **Glue.** Settings → Apps lists portal grants (phase 3).

### Secrets and credentials

#### oo7 and the Secret Service

- **Reuse.** [oo7](https://github.com/linux-credentials/oo7) 0.7.3 (MIT,
  Rust): the Secret Service and Secret portal backend in GNOME 51, already
  in Ohio with its PAM module (`bluefin/oo7-passwd-pam.bst`).
- **Gap.** **Keyring unlock after a passwordless login.** oo7's PAM module
  unlocks with the login password. A device-flow, passkey or PIN login has
  none, so the keyring stays locked and the session asks.
- **Glue.** Options:
  1. Always unlock with the local password or PIN. This works today,
     because the PIN is a PAM password.
  2. The broker releases a TPM-sealed keyring secret after any successful
     factor, and hands it to oo7 through `PAM_AUTHTOK`.
  3. An oo7 feature to unlock with a TPM-bound key.

  The second and third need oo7-side review. This is a real gap.

  **Decision (#1702, 2026-12):** option 1 now. The login keyring is
  created and unlocked with the local password, or the TPM-locked PIN, as
  `pam_oo7` does today. `pam_tuna.so` does not set `PAM_AUTHTOK`, so a
  device-flow or passkey login with no password leaves the keyring locked
  and the session prompts. Long term, propose a TPM-bound unlock upstream
  to oo7 (option 3). Consider option 2 only if upstream declines, and only
  after the #1695 security review, because it widens `pam_tuna.so`'s
  secret surface.

#### GOA tokens

- **Reuse.** GOA keeps its tokens in the keyring.
  [accounts-sso.md](accounts-sso.md) covers the services.
- **Gap.** The login token cannot seed GOA: Google binds tokens to their
  client, and its device flow has no Gmail scopes.
- **Glue.** The first-session prompt
  ([accounts-cloud-login.md](accounts-cloud-login.md#googles-limits)). It
  stays gated on #1692 and `login_hint` support in
  tuna-os/gnome-online-accounts.

#### A credentials portal

- **Reuse.** The experimental Credential portal (#1889) and credentialsd
  (above).
- **Gap.** It is unreleased and experimental. FIDO in the sandbox (#989)
  is still open.
- **Glue.** An Ohio experiment only, behind the portal's experimental flag.

### Session and lifecycle

- **Token refresh.**
  - Reuse: `oauth2`'s refresh.
  - Glue: the broker refreshes its own login tokens. Kanidm's resolver has
    an online/offline state machine (`attempt_online`, `mark_offline`) to
    copy.
- **Revocation.**
  - Reuse: RFC 7009 at the IdP.
  - Glue: removing an IdP user from the machine revokes the broker's
    tokens, locks the userdb record and keeps the home until an admin
    deletes it.
- **Disabled at the IdP while offline.**
  - Reuse: authd's rule, denied when reachable and allowed offline unless
    forced.
  - Glue: `offline_max_days`, and a check at every unlock that has a
    network.
- **Device registration.**
  - Reuse: RFC 7591 dynamic registration (Stalwart; Spindle for Matrix).
    Himmelblau does Entra device join.
  - Glue: one OAuth client per machine, named "Tuna login on <hostname>",
    so that an IdP shows and revokes the machine. Google needs a
    pre-registered Tuna client instead (open question in
    accounts-cloud-login.md).

## Open standards we commit to

Every boundary that leaves our own code uses an open, published format.
The one private format is the framing between `pam_tuna.so` and the
broker, which is internal to one package and versioned
([tuna-auth-proto](https://github.com/tuna-os/tuna-auth/blob/main/crates/tuna-auth-proto/src/lib.rs)).

| Area | Standard | Where we use it |
|---|---|---|
| Sign-in to an IdP | OpenID Connect Core and Discovery | broker: discovery, ID-token validation, JWKS rotation |
| Login without a browser | OAuth 2.0 Device Authorization Grant (RFC 8628) | greeter QR login, generic OIDC and Stalwart |
| Login with a browser | Authorization code + PKCE (RFC 7636), loopback redirect (RFC 8252) | in-session sign-ins, Initial Setup |
| Token lifecycle | Revocation (RFC 7009), dynamic client registration (RFC 7591) | removing a user; one client per machine |
| Matrix | Matrix client-server API; OAuth 2.0 device grant for Matrix (MSC4341, MSC4108 for QR) plus `whoami` | Spindle login |
| Enterprise directories | Kerberos 5 / GSSAPI (RFC 4120, RFC 2743), SPNEGO (RFC 4559), LDAP (RFC 4511) | through SSSD, never in our broker |
| SAML | only behind an IdP that turns it into OIDC (Stalwart cannot; Kanidm, Authentik and Keycloak can) | we never speak SAML at the login screen |
| Security keys and passkeys | FIDO2 (CTAP 2.1) and WebAuthn Level 3 | login factor (#1699), app passkeys (#1700) |
| Provisioning | SCIM 2.0 (RFC 7643/7644), only if an IdP pushes users; not planned for login | — |
| User records | systemd JSON user records, `io.systemd.UserDatabase` varlink | the broker's userdb provider |
| The login prompt | SSSD's `authSelection` JSON on GDM's `gdm-switchable-auth` | the same format SSSD uses, so one greeter renders both |
| Secrets | freedesktop Secret Service | oo7 |

## Coexistence with SSSD (FreeIPA and Active Directory)

The owner wants enterprise directories to work too. They work through
SSSD and realmd, unchanged, next to our stack. Our broker never speaks
Kerberos or LDAP; SSSD never sees our users.

### Who owns a user

Every account has exactly one owner, decided by its name and its UID:

| Owner | Names | UIDs | Served through |
|---|---|---|---|
| Local (`/etc/passwd`) | local names | 1000–60000 | `files` |
| systemd-homed | homed names | 60001–60513 | `systemd` (userdb) |
| SSSD (FreeIPA, AD) | names in a joined realm (`alice@corp.example`, or short names if the domain says so) | the realm's ID range | `sss` |
| tuna-idbroker | names in a provider domain the broker is configured for, and users it has provisioned | the Tuna range | `systemd` (userdb) |

- **UID ranges.** FreeIPA picks a random 200,000-ID base up to about
  2,000,000,000 at install; SSSD's AD ID mapping defaults to
  200,000–2,000,200,000. systemd reserves 524288–1879048191 for containers
  and 2147352576–2147418111 for "foreign" UIDs. A Tuna range just above
  SSSD's defaults, for example 2,000,300,000–2,000,499,999, clears all of
  them. This is a proposal for #1697, to check against
  [systemd's UID and GID ranges](https://systemd.io/UIDS-GIDS/) before it
  is fixed. The broker refuses to start if `sssd.conf` configures an
  overlapping range.
- **Names.** A domain belongs to one owner. The broker refuses a provider
  whose domain is also an SSSD domain or realm on the machine. At first
  login it looks the name up through NSS (without its own userdb socket)
  and refuses to provision a name that already exists anywhere.
- **The broker answers `UserUnknown` at once** for any name it does not
  own, with no network call, so a stack falls through to `pam_sss` or
  `pam_unix` without delay.

### The PAM stack when both are present

```
# gdm-switchable-auth, login, sudo (auth), sketch
auth  [success=done user_unknown=ignore authinfo_unavail=ignore ignore=ignore default=die]  pam_tuna.so
auth  [success=done user_unknown=ignore authinfo_unavail=ignore default=die]  pam_sss.so  forward_pass
auth  sufficient  pam_unix.so  try_first_pass
auth  required    pam_deny.so
```

- `pam_tuna` goes first because it is fast for strangers (above), and so
  that a broker failure for one of *its* users is fatal (`default=die`)
  instead of falling through to a password module that might know the
  same name. That is what "fail closed for its own users" means.
- `user_unknown` and `authinfo_unavail` fall through: a user who is not
  ours, or a broker that is not running, goes to SSSD and then
  `pam_unix`.
- On Fedora-family systems authselect writes `pam_sss` lines into
  `system-auth`. Ohio has no authselect; we ship the stack files
  ourselves, generated for "Tuna only", "SSSD only" and "both".
- `account` and `session` follow the same order. `pam_sss` keeps
  `pam_mkhomedir` or oddjob for directory users; `tuna-idtasks` does the
  same for ours.

### Joining a domain: realmd

- **GNOME Settings → Users → Add User → Enterprise Login** calls realmd
  over D-Bus (`org.freedesktop.realmd`). `realm join` is the same from a
  terminal.
- **Active Directory:** realmd uses `adcli` to join and configures SSSD
  (`id_provider = ad`) and Kerberos.
- **FreeIPA:** realmd runs `ipa-client-install` (the `freeipa-client`
  package), which configures SSSD (`id_provider = ipa`), Kerberos and
  certificates.
- realmd installs missing packages through PackageKit. On a bootc image
  it cannot, so the image must already ship `sssd`, `realmd`, `adcli`,
  the Kerberos client tools and `freeipa-client`. Ohio ships none of them
  today (tuna-os/ohio#116).

### Kerberos single sign-on into the session

- **The ticket.** `pam_sss` stores a TGT at login, in SSSD's KCM cache
  (`KRB5CCNAME=KCM:`, `sssd-kcm`). `pam_krb5` is the alternative where
  SSSD is not used.
- **GOA's Kerberos provider** ("Enterprise Login") shows and renews the
  ticket (`goa-identity-service`), and GOA hands it to apps that ask.
- **Browsers** use SPNEGO (`Negotiate`) for intranet sites: Firefox needs
  `network.negotiate-auth.trusted-uris` and Chromium
  `AuthServerAllowlist`, set by policy ([mdm.md](mdm.md)). A Flatpak
  browser needs access to the KCM socket, which is a sandbox gap to
  research.
- Our own users get no Kerberos ticket. Their single sign-on is the OIDC
  path in [accounts-sso.md](accounts-sso.md).

### SSSD's prompts at our greeter

SSSD (2.10 and later, `pam_json_services = gdm-switchable-auth`) sends the
same `authSelection` JSON our broker sends, with these mechanisms:

- `password`;
- `smartcard` (PIN, and a choice of certificate);
- `passkey` (PIN, then "touch the key");
- `eidp`, the external IdP web login, for `id_provider = idp` (Entra ID,
  Keycloak): a URI, a code and a QR.

Our greeter (#1164) must render all four, from SSSD as well as from our
broker (#1751). Its implementation follows gnome-shell's
`authServicesSSSDSwitchable.js`. Its unit tests (`sssd_golden.rs`) render
the golden requests of tuna-os/tuna-auth's FreeIPA and AD test plan
(tuna-os/tuna-auth#2) and produce the replies recorded there; a login with a
real SSSD behind GDM has not been tested.

## Summary table

| Primitive | Reused component (license, language) | Gap | Tuna glue |
|---|---|---|---|
| Local password | pam_unix; `argon2`; authd and Kanidm precedent | none | set and change flows |
| PIN | `kanidm-hsm-crypto` (MPL-2.0, Rust), TPM lockout | no TPM, no PIN | setup UI |
| OIDC device / browser | `openidconnect`, `oauth2` (MIT, Rust); GOA fork loopback | Spindle issues no ID token | provider profiles; Matrix device grant |
| FIDO2 login | pam_u2f, libfido2 (BSD-2, C); homed FIDO2; GNOME passkey prompt | no key ↔ IdP-user binding | broker enrolment; `passkey` mechanism |
| Passkeys for apps | credentialsd (LGPL-3.0), libwebauthn (LGPL-2.1+), portal #1889 | no TPM platform authenticator; experimental | [a browser host](../passkeys.md), opt-in in Ohio |
| TPM2 secrets | tpm2-tss (BSD-2), `tss-esapi` (Apache-2.0), systemd-creds | none | sealing policy matched to disk unlock |
| Smartcard | OpenSC, p11-kit, GDM `gdm-smartcard` | IdP cert mapping | none at first |
| Fingerprint | fprintd (GPL-2.0) | no keyring or home unlock | none |
| Recovery | systemd-cryptenroll, homectl recovery keys | lost IdP and password | Initial Setup step |
| User database | systemd userdb + nss-systemd; `zlink` (MIT) | none | userdb provider |
| UID / homes | userdb ranges; homed; Kanidm tasks pattern | homed ↔ IdP link | range, tasks daemon |
| Offline cache | Kanidm resolver cache, TPM-bound | max-age policy | policy |
| PAM | Linux-PAM; `pam-sys`, `nonstick` | audited relay | `pam_tuna.so` |
| Prompt | SSSD JSON + gnome-shell 51 switchable; our greeter | no standalone spec | JSON builder, golden tests |
| polkit | polkit 126+ duktape rules | none | wheel via userdb membership |
| Allowlist | authd / Kanidm models; Google `hd` claim | domain allowlist | `/etc/tuna/auth.d` |
| Portal grants | permission store; accounts portal (#1548) | none | Settings → Apps |
| Keyring | oo7 + PAM | **passwordless unlock** | local password or PIN now; TPM-bound unlock upstream in oo7 later |
| Lifecycle | `oauth2`, RFC 7009, RFC 7591 | Google needs a fixed client | broker state machine |

## Risks

1. **A root authentication path is ours.** A bug in `pam_tuna.so` or the
   PAM stacks is a bypass or a local root. The relay design narrows it, but
   it needs an outside security review before any default use.
2. **Upstreaming.** Kanidm forbids LLM-authored code and docs, so the
   Kanidm-based variant can only be a downstream fork or human-written.
   Himmelblau allows AI-assisted work, but it is Entra-only. The
   greenfield variant has no upstream at all. Only the prompt JSON is
   shared with upstream (SSSD, GNOME).
3. **Keyring unlock without a password** has no existing answer, short of
   always using the local password or PIN. That is the chosen interim
   (#1702); a TPM-bound unlock is to be proposed to oo7.
4. **Platform passkeys are early.** credentialsd calls itself a proposal,
   the portal is experimental and unreleased, and the TPM authenticator is
   planned. Ohio ships it opt-in, for browsers only: [passkeys.md](../passkeys.md).
5. **homed and IdP users** do not compose today: two sources of user
   records for one UID.
6. **Maintenance.** The broker parses network input as a privileged-adjacent
   service, for the life of the product, by a small team.

## Work items

Each is an issue under the tracking issue #1695. Since the 2026-12-10
decision they are approved for implementation in tuna-os/tuna-auth, in
this order: wire protocol and PAM shim (#1696), broker skeleton, userdb
provider (#1697), OIDC device flow, offline cache and PIN (#1698), Matrix
device grant. None is enabled in an image before the security review.

| Layer | Issue |
|---|---|
| Broker and PAM shim: daemon split, varlink protocol, Kanidm-resolver variant vs greenfield | #1696 |
| User database: userdb provider, UID range, homes, homed | #1697 |
| Offline cache, local password and PIN, TPM sealing | #1698 |
| FIDO2 and passkeys as a login factor | #1699 |
| Platform authenticator for apps (credentialsd, Credential portal) | #1700 |
| Authorization: polkit, allowlist, IdP groups to wheel | #1701 |
| Keyring unlock without a password; GOA hand-off | #1702 |
| Session lifecycle: refresh, revocation, offline-disabled, device registration | #1703 |
| Prompt: GDM JSON mechanisms from a Tuna PAM module; lock-screen re-auth | #1704 |
