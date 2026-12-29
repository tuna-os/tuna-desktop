---
created_date: "2026-12-28"
document_status: draft
---

# Feature: 20261228200003-new-device-sign-ins

## Overview

When someone sets up a new computer and scans a QR code with a device they already use, their settings and account list move across, and each account signs in with as little typing as its service allows. This spec covers the sign-ins part of the epic [tuna-desktop#3569](https://github.com/tuna-os/tuna-desktop/issues/3569). It is written for the person setting up the device, who should be told plainly what moved, what they approve on the old device, and what they must do again.

"Old device" means the phone, or the computer being replaced. "New device" means the computer being set up.

**One scan cannot make every login appear on the new device.** Only configuration and a few shared secrets can be copied. A login is a session that a service issued to one device, and the new device needs its own.

## What happens per service

Three outcomes are possible:

- **Copied**: sent from the old device to the new one.
- **Approve**: the new device gets its own new credential, and the person approves it on the old device without typing a password.
- **Sign in**: the person signs in on the new device. Only the server and address are copied, to prefill the form.

"Today" means with code that exists now. "Target" means after the slices below. "Never copy" means Tuna must not offer it, even as an option.

| What | Today | Target | What is copied | Tokens and keys |
|---|---|---|---|---|
| Matrix chat app (Mandelbrot) | Approve, with its own QR scan, on servers that support it (not rehearsed by us) | Approve, from the one pairing | Server name; cross-signing and message backup keys, by the Matrix protocol | Never copy tokens or the crypto store |
| Matrix in Online Accounts | Sign in (browser) | Approve | Server and Matrix ID | Never copy tokens or device keys |
| `tuna-identityd` identity key | Sign in, then type the recovery key | Open question 2 | Nothing today | Never copy the Matrix token |
| Nextcloud | Sign in (browser) | Approve | Server URL, login name | Never copy the app password |
| Google | Sign in (browser) | Sign in, address prefilled; the person may confirm with the phone through Google | Address | Never copy tokens |
| Microsoft 365 | Sign in (browser) | Same as Google | Address, tenant | Never copy tokens |
| Stalwart and other OpenID Connect | Sign in (browser) | Approve where the provider and client both have the device grant; otherwise one browser sign-in | Server, address | Never copy tokens |
| Password-only accounts (IMAP, SMTP, WebDAV) | Sign in | Sign in; see open question 5 | Server settings | A password is not a token, but Tuna does not copy it by default |
| SSH | Manual | Approve: new key, old device installs the public half | `~/.ssh/config`, `known_hosts` | Never copy private keys |
| GitHub (`gh`, Git) | Approve, by typing a code on github.com | Approve; the page opens for you, the code is still confirmed | User name, host | Never copy tokens |
| Wi-Fi, from an old Linux computer | Manual | Copied | Network name and password | Personal network passwords may be copied; 802.1X credentials are not |
| Wi-Fi, from an Android phone | Manual, or scan the phone's Wi-Fi share QR | Same: an ordinary app cannot read saved passwords | Nothing automatic | — |
| Flatpak app sessions | Sign in | Sign in, or the app's own device linking | App list and non-secret settings | Never copy `~/.var/app` secrets, cookies or keyrings |
| Password manager | Sign in, or the vendor's own approval | Same, offered first in the flow | Which manager, server URL, address | Never copy vaults' unlock keys or sessions |
| Passkeys | Stay where they are | Use the phone through FIDO cross-device; add a new passkey where the platform can | Nothing | Never copy passkey private keys |

## Findings

### Matrix

**The protocol.**

- [MSC4108](https://github.com/matrix-org/matrix-spec-proposals/pull/4108) is QR sign-in: an existing client helps a new one through the OAuth 2.0 device grant, then sends it the secrets. It was still open on 2026-12-28, labelled proposed-final-comment-period with disposition merge.
- Its secure channel was split into [MSC4388](https://github.com/matrix-org/matrix-spec-proposals/pull/4388), merged as a proposal on 2026-11-18. It is not in a numbered spec release that we could confirm (latest: [v1.20](https://spec.matrix.org/latest/); unverified).
- The device grant is [MSC4341](https://github.com/matrix-org/matrix-spec-proposals/pull/4341), merged.
- **What is transferred** (`m.login.secrets`): the master, self-signing and user-signing cross-signing keys, and the key backup decryption key with its version. The access token is issued to the new device by the server; the existing device never sees it.
- **What is not transferred:** the secret storage (4S) recovery key, or any other secret.
- The existing device must be a Matrix client that holds all three cross-signing keys.
- The protocol requires a two-digit check code that the person types on the device that generated the QR code.
- It also warns of remote phishing: a person tricked into scanning an attacker's code hands over their keys. It asks native clients to gate the grant behind a biometric check.

**Support.**

| Piece | State on 2026-12-28 |
|---|---|
| Synapse with MAS | The 2024 mailbox is served with `experimental_features.msc4108_enabled` ([config code](https://github.com/element-hq/synapse/blob/develop/synapse/config/experimental.py)). MSC4388 is experimental; the [pull request to stabilise it](https://github.com/element-hq/synapse/pull/20680) is a draft. |
| Spindle | Serves both mailboxes ([`rendezvous.rs`](https://github.com/tuna-os/spindle/blob/main/crates/spindle-server/src/rendezvous.rs)) and the device grant in its built-in provider ([`oidc.rs`](https://github.com/tuna-os/spindle/blob/main/crates/spindle-server/src/oidc.rs)); with MAS, MAS supplies the grant. Its [MSC list](https://github.com/tuna-os/spindle/blob/main/docs/mscs.md) says the integrated rehearsal with MAS and clients is still pending. An end-to-end QR sign-in against the built-in provider is unverified. |
| matrix-rust-sdk | Has both sides (`login_with_qr_code`, `grant_login_with_qr_code`), also in its [FFI bindings](https://github.com/matrix-org/matrix-rust-sdk/blob/main/bindings/matrix-sdk-ffi/src/client.rs). The default wire format is MSC4108's; MSC4388 is behind `unstable-msc4388`. |
| Mandelbrot | A signed-in Mandelbrot generates a code ([`link_device_subpage.rs`](https://github.com/tuna-os/mandelbrot/blob/main/src/account_settings/user_session/link_device_subpage.rs)); a new one scans it ([`qr_code_page.rs`](https://github.com/tuna-os/mandelbrot/blob/main/src/login/qr_code_page.rs)), so the new computer needs a camera. |
| Element X on the phone | Speaks the 2024 format according to Spindle's source comments. Which directions each platform offers is unverified. |

Older design text says Spindle has no device grant ([accounts-collab-office.md](../../docs/design/accounts-collab-office.md)) and a rehearsal note says it has no QR sign-in. Both are out of date.

**What the Online Accounts provider lacks** ([tuna-os/gnome-online-accounts](https://github.com/tuna-os/gnome-online-accounts), `tuna/3.58`):

- It signs in only with the authorization code grant and PKCE, and registers only `authorization_code` and `refresh_token`. It needs the device grant: registration, polling, and a way to hand the verification link to the pairing.
- It has no end-to-end encryption store, so it cannot receive cross-signing secrets. Either `tuna-identityd`, which has `matrix-sdk-crypto`, takes the new-device side of MSC4108 and then stores the account in Online Accounts, or the provider learns to run it and pass the secrets on. Whether `Manager.AddAccount` is enough for the first is unverified.

**What `tuna-identityd` needs.**

- Cross-signing: with the secrets from MSC4108 it can sign its device without the recovery key.
- The p2panda identity key is backed up in 4S, which MSC4108 does not open. Today `UseRecoveryKey` is the only way to restore it ([`service.rs`](../../crates/identityd/src/service.rs)).
- The epic owner comment leaves open whether devices share that key or each has its own. That decision settles this.

**One grant per Matrix device.** The chat app and Online Accounts are separate Matrix devices and must not share a token ([accounts-collab-office.md](../../docs/design/accounts-collab-office.md)). Each needs its own grant, so the flow must run them in turn under one approval screen.

### Nextcloud

- [Login Flow v2](https://docs.nextcloud.com/server/latest/developer_manual/client_apis/LoginFlow/index.html) gives the client a login URL and a poll token. The client polls until the person approves in a browser, then receives its own app password, once. The URL is valid for 20 minutes.
- The browser and the client are independent in the protocol, so the new device can keep the poll token and send only the login URL to the old device. This cross-device use is inferred from the protocol; test it against a real server, including one behind `user_oidc`.
- Online Accounts already runs Login Flow v2 (`goaowncloudprovider.c`), but opens the page on the same machine. It needs a way to hand the URL to the pairing.
- Each app password can be revoked alone.

### Google

- The device grant allows only `openid`, `email`, `profile`, `drive.appdata`, `drive.file`, `youtube` and `youtube.readonly` ([Google](https://developers.google.com/identity/protocols/oauth2/limited-input-device)). Gmail, Calendar and Contacts are not on the list.
- So the phone cannot approve a full Google account with a device code. Online Accounts signs in through a browser on the new computer with GNOME's own client.
- What works: the flow opens that sign-in with the address prefilled (needs the `login_hint` patch described in [accounts-cloud-login.md](../../docs/design/accounts-cloud-login.md)). The person may then confirm with a Google prompt or a passkey on the phone; which Google offers is up to Google (unverified).
- Relaying the authorization code through the phone would mean a Tuna app receiving redirects for GNOME's client. Not proposed.

### Microsoft 365

- Microsoft has a [device grant](https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-device-code), but tenants can block it, Microsoft ships a [managed policy that does](https://learn.microsoft.com/en-us/entra/identity/conditional-access/managed-policies), and new tenants using [security defaults](https://learn.microsoft.com/en-us/entra/fundamentals/security-defaults) block it from 2026-07-01.
- Online Accounts' Microsoft provider uses a browser redirect. Whether its client registration even permits the device grant is unverified.
- Use the browser sign-in. Do not build on device codes here.

### Stalwart and generic OpenID Connect

- Stalwart is the reference provider ([accounts-sso.md](../../docs/design/accounts-sso.md)) and supports the device grant ([Stalwart](https://stalw.art/docs/auth/oauth/openid-connect)).
- The grant is per client. The mail, calendar and contacts provider that would use it is not built yet.
- Where one browser sign-in at the identity provider answers the other services' pages, offer that: one sign-in, then "Continue" clicks, as in accounts-sso.md's group flow.
- A provider without the device grant falls back to a browser sign-in.

### SSH keys

- The new device makes its own key with a passphrase held by the keyring, and sends the public key to the old device.
- An old computer that already has access can add it to `authorized_keys` on each listed host, after the person confirms the list. A phone can do this only for services with an API, unless it has its own SSH access.
- Certificates from an SSH CA, FIDO security keys and [Tailscale SSH](https://tailscale.com/docs/features/tailscale-ssh) need no new `authorized_keys` entry, or none at all.

### GitHub

- GitHub supports the [device grant](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps#device-flow); [`gh auth login`](https://cli.github.com/manual/gh_auth_login) uses it and can upload an SSH key.
- A key can be added with [`POST /user/keys`](https://docs.github.com/en/rest/users/keys) and the `write:public_key` scope.
- GitHub is not an Online Accounts provider here (accounts-sso.md), so this is offered only when `gh` or a Git host is in the old device's list.

### Wi-Fi

- NetworkManager stores secrets either system-wide or through a user's secret agent ([secret flags](https://networkmanager.dev/docs/api/latest/secrets-flags.html)). An old Linux computer can read them with the person's authorisation.
- Android gives ordinary apps targeting Android 10 or later no list of saved networks ([WifiManager](https://developer.android.com/reference/android/net/wifi/WifiManager#getConfiguredNetworks())). Android Settings can show a share QR code per network.
- Whether the new computer can scan that code during setup is unverified. How an offline computer reaches the phone at all is the network part of the epic, not this spec.

### Flatpak app sessions

- App data lives under `~/.var/app` and may hold cookies and tokens. Copying it would clone sessions.
- Apps that use the [Secret portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.impl.portal.Secret.html) encrypt with a key held on the host, so their files are useless without it.
- Some apps have their own linking, which gives a new session, for example [Signal](https://support.signal.org/hc/en-us/articles/360008216551-Installing-Signal). Offer the app's own flow; do not imitate it.
- Browser sessions are left to the browser's own sync (unverified for each browser).

### Password managers

- [Bitwarden "log in with device"](https://bitwarden.com/help/log-in-with-device) lets a signed-in app approve a new one. A [vendor post](https://bitwarden.com/blog/access-your-bitwarden-vault-without-a-password) limits it to devices already used with the account (unverified), so a new computer may need the master password once.
- [1Password](https://support.1password.com/qr-code-security) signs a new device in from a QR code shown by a signed-in one. The new device scans, so it needs a camera.
- Others are unverified.
- Signing in to the password manager early makes the remaining "Sign in" rows quick. Offer it first.

### Passkeys

- A passkey on the phone can sign in on the computer by FIDO cross-device (hybrid) transport: the computer shows a QR code, the phone scans and approves. It needs Bluetooth and a browser or platform that implements it.
- On Linux, the experimental Credential portal [merged into xdg-desktop-portal](https://github.com/flatpak/xdg-desktop-portal/pull/1889) on 2026-11-06, with [credentialsd](https://github.com/linux-credentials/credentialsd) as the reference service. Whether a stable release ships it yet is unverified. Which browsers on our image do hybrid today is unverified.
- [Credential Exchange](https://fidoalliance.org/download-credential-exchange-specifications): the format (CXF) is a Proposed Standard; the protocol (CXP) is still a 2024 working draft. Phone platforms move credentials between apps on one device; we found no Linux or cross-device implementation (unverified).
- So Tuna does not move passkeys. Passkeys synced by a password manager arrive when it signs in. Device-bound ones stay, and the person adds another for the new computer where possible.

### Why tokens are never copied

- Two holders of one rotating refresh token look like theft. The server may revoke both ([RFC 9700, 4.14](https://www.rfc-editor.org/rfc/rfc9700.html#section-4.14)).
- A copied session cannot be revoked for one device alone.
- Some tokens are bound to the client or device that got them.
- The same holds for the keyring file: it is a bundle of tokens.

## Requirements

- [ ] **An honest list before anything is sent**
  Before approving, the person sees every item marked Copied, Approve or Sign in, and can untick any of them.
- [ ] **One pairing carries the approvals**
  After the single pairing scan, sign-in links and requests travel over the pairing channel; the person does not scan a new code per service, except where a vendor's own flow requires it.
- [ ] **Each sign-in is a new session**
  Every account on the new device has its own token, app password, device ID or key.
- [ ] **No token, cookie, keyring or private key is copied**
  The only secrets sent are Wi-Fi passwords, and the Matrix cross-signing and backup keys through the Matrix protocol.
- [ ] **Every approval needs presence**
  The old device asks for a biometric or password check before it grants an account or sends a secret.
- [ ] **The approval names what is being granted**
  The old device shows the service, the account and the new device's name, and refuses to open a sign-in link whose host does not belong to the account's server or listed identity provider without showing that host.
- [ ] **A failed or blocked service does not stop the others**
  It is listed as "Sign in" with the reason.
- [ ] **A finished list**
  At the end the person sees what is signed in, what is left to do, and where to revoke each session.

## Constraints

- Code that moves secrets needs a threat model and a security review first (epic slice 1; authentication work stays human-gated).
- Sign-ins use each service's own flow. Tuna does not reuse another vendor's client ID or capture its redirects.
- MSC4108's check code and warnings are not skipped because the data travelled over the pairing channel.
- The phone app never acts in the background.

## Acceptance Criteria

- [ ] **The list matches the outcome**
  In a test with one account per supported service, each item ends in the state it was marked with, or with a stated reason.
- [ ] **Sessions are separate**
  Each service's session list shows a new entry for the new device; revoking it leaves the old device signed in.
- [ ] **Nothing forbidden on the wire**
  A test that records the decrypted pairing messages finds no access token, refresh token, app password, cookie or private key other than the permitted ones.
- [ ] **Matrix arrives verified**
  Against Spindle and against Synapse with MAS, the new chat device is cross-signed, reads old encrypted messages from backup, and the person typed no password or recovery key on the new device.
- [ ] **Online Accounts Matrix works by approval**
  Settings on the new device shows the Matrix account after an approval on the old one, with a device ID distinct from the chat app's.
- [ ] **Nextcloud works by approval**
  Files appear on the new device after approving on the old one, with no password typed on the new one.
- [ ] **Blocked device grant degrades**
  A provider that refuses the device grant leads to a browser sign-in with the address filled in.
- [ ] **SSH**
  A chosen host accepts the new key, the old key is unchanged, and no private key left either device.
- [ ] **Refusal sends nothing**
  Cancelling the biometric check or unticking an item leaves no credential and no session for it.

## Technical Approach

- One list of items with a kind (copy, approve, sign in), produced by the old device from Online Accounts and app-specific readers.
- "Approve" has one shape: the new device starts the service's own flow and sends a link over the pairing channel; the old device opens it; the new device polls. This fits the device grant and Login Flow v2.
- Matrix is the exception that needs a Matrix client on the old side. Carry MSC4108's QR payload over the pairing channel and keep its secure channel and check code, instead of inventing a transfer for cross-signing keys. A Tuna phone app can either hand off to the Matrix app the person already has, or embed matrix-rust-sdk and become a key-holding device; see open question 1.
- Do Matrix first: its verified identity can then vouch for the rest.

## Success Metrics

- Passwords and recovery keys typed on the new device, for accounts marked "Approve": zero.
- Copied tokens, cookies or private keys: zero.

## Slices

1. Threat model for these flows, with the security review (part of the epic's ADR).
2. The item list and the finished list: accounts move as server and address only, then "Sign in" with prefill. Useful with no new protocol.
3. Nextcloud approval: hand off Login Flow v2's URL from Online Accounts.
4. Rehearse Matrix QR sign-in with Mandelbrot and Element X against Spindle (built-in provider and MAS) and Synapse with MAS; file what fails.
5. Device grant in the Online Accounts Matrix provider.
6. MSC4108 new-device side for Online Accounts and `tuna-identityd`, after the device-key ADR.
7. SSH and GitHub.
8. Wi-Fi from an old computer (with the epic's network slice).
9. Device grant for Stalwart, with the OAuth mail provider from accounts-sso.md phase 1b.

## Non-Goals

- Moving passkeys, password vaults, browser sessions or app databases.
- Kerberos tickets, VPN private keys and client certificates.
- Signing in to the computer itself (see [accounts-cloud-login.md](../../docs/design/accounts-cloud-login.md)).
- The transport, pairing, tailnet enrolment and the transfer of apps and settings, which belong to other parts of the epic.

## Open Questions

1. **Who grants Matrix from a phone?** Handing off to an existing Matrix app keeps keys out of our app but may cost a second scan. A Tuna app with matrix-rust-sdk gives one scan but holds cross-signing keys on the phone.
2. **The p2panda identity key.** MSC4108 does not carry it or open 4S. Type the recovery key once, give each device its own key (the epic's ADR), or find a standard way for a verified device to share it. Sending the recovery key over our own channel is not proposed.
3. **The check code.** MSC4108 requires the person to type it. Does the pairing's own confirmation code justify anything less? Default: no.
4. **A new computer with no camera and an old computer as the granter.** Both Mandelbrot and Signal-style flows assume a scanner. Does the pairing channel cover it in all directions?
5. **Plain passwords.** Online Accounts holds passwords for some account types. Should an opt-in, per-item copy be allowed, or must they always be retyped? Default: retype.
6. **Where the old device is lost or broken**, every "Approve" row becomes "Sign in". Is that enough, with recovery keys as they are today?
7. **Workspace and tenant policy.** Managed accounts may refuse new devices. Do we only report it?
