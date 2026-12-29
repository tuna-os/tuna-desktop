---
created_date: "2026-12-28"
document_status: draft
---

# Feature: 20261228200003-new-device-sign-ins

## Overview

This spec covers the sign-ins part of the epic [tuna-desktop#3569](https://github.com/tuna-os/tuna-desktop/issues/3569), for the person setting up a new computer. It is also where **Replace this machine** is defined; the [pairing](20261228200001-new-device-pairing-and-bootstrap.md) and [device group](20261228200002-new-device-group-and-sync.md) specs refer here.

The owner decided on 2026-12-28 that moving to a new machine must be easy, with two modes:

| Mode | When | Sessions | Old device afterwards |
|---|---|---|---|
| **Replace this machine** | The old computer is being retired | **Move**: tokens, cookies, keyring items and app data go to the new computer | Those sessions are wiped from it |
| **Add a device** | Both stay in use | **None are copied**: the new device gets its own, approved on the old one | Unchanged |

In both, two machines never share a session. The epic principle "tokens are not copied" now holds for Add only. Some services ask for a sign-in even after a move.

"Old device" means the phone or existing computer you start from. "New device" means the computer being set up. Replace is computer-to-computer only: an Android app cannot read other apps' data, so a phone only introduces the two computers and may be asked to approve.

## What happens per service

- **Moved**: the existing session goes to the new computer (Replace only).
- **Copied**: configuration or a shared secret, kept on both.
- **Approve**: the new device gets its own new credential, approved on the old one without typing a password.
- **Sign in**: the person signs in on the new device; server and address are prefilled.

"Today" means with code that exists now. The other columns are targets. No Moved row has been tried.

| What | Today | Add a device | Replace this machine |
|---|---|---|---|
| Matrix chat app (Mandelbrot) | Approve, with its own QR scan, on servers that support it (not rehearsed by us) | Approve, from the one pairing; cross-signing and backup keys travel by the Matrix protocol | Moved: token, device ID, crypto store and its passphrase |
| Matrix in Online Accounts and `tuna-identityd` | Sign in (browser) | Approve | Moved, the same way |
| `tuna-identityd` identity key | Sign in, then type the recovery key | Open question 2 | Moved (keyring item) |
| Nextcloud | Sign in (browser) | Approve | Moved (app password) |
| Google, Microsoft 365 | Sign in (browser) | Sign in, address prefilled; the person may confirm with the phone through the provider | Moved; the provider may ask again. Managed accounts bound to the old computer: Sign in |
| Stalwart and other OpenID Connect | Sign in (browser) | Approve where provider and client have the device grant, else one browser sign-in | Moved |
| Password-only accounts (IMAP, SMTP, WebDAV) | Sign in | Sign in (open question 5) | Moved |
| SSH keys (`~/.ssh`) | Manual | New key; old device installs the public half | Moved, private keys included |
| GPG keys | Manual | Sign in or set up by hand | Moved |
| GitHub (`gh`, Git) | Approve, by typing a code on github.com | Approve; the page opens for you | Moved |
| Browser profiles | The browser's own sync | The browser's own sync | Moved: profile, cookies, saved passwords and the keyring item that encrypts them. Sites may ask again |
| Flatpak and other app data | Sign in | Sign in, or the app's own device linking; only the app list and settings are sent | Moved: `~/.var/app`, its Secret portal key, and app config and data |
| Other keyring items | Retype | Not copied | Moved |
| Password manager | Sign in, or the vendor's approval | Same, offered first | Moved; the vault locks and asks for its password. It may treat this as a new device |
| Wi-Fi, VPN profiles | Manual | Personal Wi-Fi passwords copied; 802.1X and VPN keys are not | Moved, including 802.1X and VPN keys |
| Files in the home folder | Not transferred | Not transferred | Copied and verified; kept on the old computer unless the person then [erases it](#erasing-the-old-computer) |
| Passkeys, security keys, TPM keys | Stay | Add a new passkey, or use the phone through FIDO cross-device | **Cannot move** (see below) |
| Tailscale | Sign in | New node, approved | New node, approved; the old node is removed |

## Replace this machine

### The flow

1. On the new computer, in Initial Setup: **Replace my old computer**. It is offered only for a new, empty account, so nothing is merged or overwritten.
2. Pair the two computers ([pairing spec](20261228200001-new-device-pairing-and-bootstrap.md)): the phone scans both screens, or a code is typed. Type the check code. The [proximity check](#proximity-check) then runs: with Bluetooth there is nothing to press.
3. The old computer checks what it can before asking: disk space, power, app versions on the new one not older, same user name (app data can hold absolute paths).
4. **One confirmation, on the old computer**, then the password or fingerprint:

   > **Move everything to "Ana's new laptop"?**
   > **Moves, and is removed from this computer:** *n* accounts, *n* apps and their sign-ins, browser, passwords, SSH and GPG keys, Wi-Fi and VPN.
   > **You will sign in again:** Tailscale, …, with the reason for each.
   > **Copied, and also kept here:** your files and settings.
   > Only continue if that computer is in front of you and is yours. Whoever has it gets all your accounts.

   Every line opens to the full list. Everything movable is included; **Change** can leave an item behind, for reasons such as a work account that must stay. Nothing needs ticking.
5. The old computer closes its session, transfers, the new one verifies, the old one wipes, the new one signs in. No further questions.
6. The new computer shows what works, what needs a sign-in, and that the old one is clean.
7. The old computer then offers to [erase itself](#erasing-the-old-computer). The default is no.

### Handover protocol

Refresh tokens rotate and Matrix keys ratchet, so **data is never read while an app is using it, and never used by the new computer while the old one still could**. The old computer ends the graphical session and runs a minimal handover session: only the keyring and the transfer service. The data goes over the pairing's direct iroh channel, never through the p2panda log. Each side writes its state to disk before acting on it.

| State | Old computer | New computer | Interrupted here (power, network, crash) |
|---|---|---|---|
| 1 Copying | Intact, apps stopped | Writes to an encrypted staging area that no app can see | Resume, or cancel: old logs back in unchanged, new deletes staging |
| 2 Verified | Intact | Has checked every item against the manifest's hashes and read the keyring items back | Same |
| 3 Committed | Records that it will never open these sessions again, **then** wipes | Staged, still inert | Old resumes the wipe at boot and offers no rollback. New waits |
| 4 Released | Wiped; sends and shows a signed release | On receiving it, installs the staged data (repeatable) and allows login | New finishes installing at next boot |

- **Never lost:** nothing is wiped before state 2.
- **Never live on both:** the new computer installs nothing before the release, and the old one has destroyed its copy before sending it.
- **The one gap:** the old computer can die after committing but before the release arrives. It can then show the release as a code to type. If it is truly gone, the new computer offers **The old computer is gone**, which needs the password and warns that, if the old one still works, both would hold the same sessions. No two-machine protocol can close this without a person.
- **Verification proves the data arrived intact, not that each service accepts it.** Trying a token would rotate it and spoil rollback. A service that refuses the moved session becomes "Sign in"; the old copy is already gone.
- There is no rollback after state 3. To go back, run Replace from the new computer to the old.

### The wipe is local only

The wipe **deletes files and keyring items. It never signs out, removes an account through an app, or calls a revoke endpoint**: that would kill the session that just moved. So no Matrix logout, no app "sign out" and no Online Accounts removal (which may revoke, unverified).

- It covers every moved credential and app data, including caches and file-system snapshots of them on that computer.
- Deleting does not scrub an SSD. On an encrypted disk, someone with the disk password could in principle recover remnants. To dispose of the computer, erase the disk afterwards.
- It cannot reach external backups. **Restoring an old backup can revive a moved session** and make the server revoke it; the final screen says so.
- Identities that did not move are removed normally, after the release. The old computer leaves the device group, and runs `tailscale logout`. Logout expires the node key but may leave the machine listed: the final screen links to the admin console to delete it, since Tuna stores no API credential. If the old computer cannot reach the control server, its Tailscale state is deleted and the node is listed for the person to remove.

### What can and cannot move

| Thing | Moves? | Why |
|---|---|---|
| Bearer tokens, app passwords, cookies | Yes | Possession is enough |
| Rotating refresh tokens | Yes | One holder at a time, because the session is closed first. Two would look like theft and the server may revoke both ([RFC 9700, 4.14](https://www.rfc-editor.org/rfc/rfc9700.html#section-4.14)) |
| DPoP ([RFC 9449](https://www.rfc-editor.org/rfc/rfc9449)) or certificate-bound ([RFC 8705](https://www.rfc-editor.org/rfc/rfc8705)) tokens | Only if the key is a file or keyring item, which then moves with them | A TPM key cannot be exported: Sign in |
| Sessions bound to a TPM, such as Device Bound Session Credentials | No | Sign in. Whether any browser on our image does this is unverified |
| Sessions bound to IP address or hardware fingerprint | Copied, may be refused | The server decides: Sign in |
| Matrix access token and crypto store | Yes | Software keys. It stays the same Matrix device, so no new verification. The store must never run twice |
| Flatpak Secret portal per-app keys | Yes, with the app data | The host keyring holds them. That an imported item is found again is unverified; without it the app data is unreadable |
| Passkeys and SSH `-sk` keys on a security key | The token moves in your hand; `-sk` key files move | The secret never left the token |
| TPM-held passkeys, keys and credentials | No | Device-bound by design. Listed with how to enrol again, **before** the confirmation |
| Passkeys held in software | With a password manager, yes. A local keyring-backed provider: unverified | |
| Tailscale node key | No | It identifies the machine. The new computer joins as a new node and the old one is removed, so its address changes and rules naming the old node need updating |
| Tuna device key, `machine-id`, SSH host keys, disk and Secure Boot keys, fingerprint templates, Bluetooth pairings | No | They identify this hardware. The new computer has its own |

**Private keys.** Replace moves your keys (SSH, GPG, VPN, client certificates) and the keys that are part of a session (Matrix, DPoP, the person identity key). It is the same person's one computer continuing: after the wipe there is still one copy, and new keys would mean editing every server and losing old encrypted mail and messages. Keys that name the hardware never move.

### Lost, stolen or dead old computer

Move needs the old computer running and unlocked. A lost, stolen or dead one cannot use it: set the new one up with a phone or by hand, sign in again, and here **do** revoke the old sessions at each service. Reading the disk of a dead computer is out of scope for the first version.

### Erasing the old computer

After a successful Replace (released, installed and signed in on the new computer), the old one offers **Erase this whole computer**, home folder included. It is **off by default**: a separate action, never preselected, with its own warning and password or fingerprint. Declining leaves the files there.

- The warning lists what exists only on the old computer and will be lost: items left behind with **Change**, device-bound keys, and files changed or added since the copy.
- It is refused if any file failed verification on the new computer.
- It destroys other user accounts too, so it names them and needs an administrator.
- On an encrypted disk it destroys the encryption keys and reinstalls or resets. On an unencrypted disk it says that deleted data may be recoverable. Neither reaches external backups. The mechanism is not yet chosen or tested.

### Proximity check

Replace needs evidence that the two computers are near each other. Three kinds count, in this order:

| Order | Evidence | Used when | The data goes over |
|---|---|---|---|
| 1 | Bluetooth Low Energy | Both computers have it | Any directly connected link |
| 2 | A direct Wi-Fi link: one computer's temporary hotspot, the other joined to it | Either has no usable Bluetooth | That hotspot only |
| 3 | An Ethernet cable directly between them | Neither of the above works | That cable only |

**Being on the same Wi-Fi or wired network is not evidence, and neither is an encrypted tunnel**, whether through a router, a relay or a tailnet. [iroh](https://github.com/n0-computer/iroh) provides the encrypted tunnel, authenticated with the keys from the pairing: it proves **who** is at the other end, not **where**. p2panda is only the layer for the device group and plays no part in this check or in the move.

The check is never skipped. It runs before the confirmation and again before the commit (state 3); a failure before the commit moves nothing. A computer that can do none of the three cannot use Replace; use Add.

**If both have Bluetooth and the check fails, Tuna does not fall back to Wi-Fi**, which reaches further. It asks to move the computers closer, or for a cable. If Bluetooth is only switched off, Tuna asks to turn it on and restores the setting afterwards.

#### Bluetooth

Over the paired channel the old computer sends a fresh random value; the new one broadcasts a code made from that value and the pairing's session key; the old one must hear it, above a signal strength still to be measured.

#### Direct Wi-Fi

**A hotspot, not Wi-Fi Direct.** NetworkManager can make an [access point](https://networkmanager.dev/docs/api/latest/settings-802-11-wireless.html) with a password we choose. For Wi-Fi Direct its [settings](https://networkmanager.dev/docs/api/latest/settings-wifi-p2p.html) only name a peer to connect to and a WPS method: we found no way there to set up the waiting side or to use a key from the pairing. Doing that would mean driving [`wpa_supplicant`](https://w1.fi/cgit/hostap/plain/wpa_supplicant/README-P2P) behind NetworkManager. Wi-Fi Direct is not used in the first version.

- The new computer raises the hotspot and the old one joins it. If the new one's card cannot, the roles swap.
- **The joiner knows it is the right one** because network name and password are both derived from the pairing secret. Each side computes them; neither is sent or typed. An access point that does not know the password cannot complete the WPA handshake, and iroh then still requires the paired computer's key. WPA3 (SAE) where both sides support it, else WPA2 with the same long random password.
- Link-local addresses only, with no internet sharing and no default route. The transfer socket is bound to that interface, and no other path or relay is accepted.
- The pairing may have used a shared network, or the phone's introduction. That path is dropped for the check and the data.

**The old computer's network.** Joining usually drops its current Wi-Fi, so it is offline, tailnet included, until the transfer ends. A wired connection may stay up but carries none of the transfer. The temporary profile never autoconnects and is removed, and the earlier connection restored, on success, cancel, failure or the next boot. The old computer reconnects after the release, then runs `tailscale logout`.

**Remote help.** Replace does not start while a remote assistance or remote desktop session is active, and none can be started during it: a remote helper must not be able to press the confirmation. Tuna cannot reliably detect third-party screen-sharing tools. Switching network would also cut such a session off.

#### Cable

Accept only that link. It is at least as strong a sign of presence as radio, though software cannot reliably tell a direct cable from a switch.

#### What this does not defend against

- An attacker within radio range. **Wi-Fi reaches further than Bluetooth**, often through several walls or from outside the building, so evidence 2 is weaker than evidence 1.
- **A relay or rogue access point working for the new computer.** If the new computer is the attacker's, they know the password. A device of theirs near the victim can offer the same hotspot and forward everything over the internet, and the old computer cannot tell. A Bluetooth broadcast can be forwarded the same way. There is no distance measurement, and signal strength can be faked with a stronger transmitter.
- **A computer that falsely says it has no Bluetooth**, to get the Wi-Fi check. The old computer's screen says which evidence is being used and why.
- Ownership. It shows a computer is near, never that it is yours.
- A compromised old computer.

A rogue access point run by someone who does **not** know the pairing secret cannot impersonate either computer; it can block or jam.

#### Hardware support, all unverified

Access point mode per card and driver on our target laptops; WPA3 in that mode; 5 GHz, which [regulatory rules](https://wireless.docs.kernel.org/en/latest/en/developers/regulatory.html) may forbid for a hotspot, leaving slower 2.4 GHz; NetworkManager with the `iwd` backend; a link-local-only hotspot and its firewall rules; transfer speed for a large move; and Bluetooth advertising and scanning on the same cards while Wi-Fi is busy.

### Tricking someone into moving everything

This is the worst outcome in the epic: one approval hands every account to the attacker and wipes the owner's copy. Defences:

- Replace starts only from **the old computer's own screen and session**. No QR, link, message or phone action starts it.
- Peers only on a directly connected link: no relay, routed or tunnel (including tailnet) address.
- The [proximity check](#proximity-check).
- No start during a remote assistance session.
- Check code, then the single confirmation naming the new computer, saying what leaves, and asking for password or fingerprint. The default button is Cancel.
- With a phone paired, it shows the same warning and notifies what was moved and to what.

**Not covered:** someone on the same network, such as a fake "IT support" caller with a machine in the office, who talks the owner through every step. Warnings do not stop a coached person. The proximity check does not stop this. Code already running as the user can take everything without this flow ([ADR 0010](../../docs/adr/0010-same-uid-trusted-identity.md)).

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
- In Add, browser sessions are left to the browser's own sync (unverified for each browser).

### Password managers

- [Bitwarden "log in with device"](https://bitwarden.com/help/log-in-with-device) lets a signed-in app approve a new one. A [vendor post](https://bitwarden.com/blog/access-your-bitwarden-vault-without-a-password) limits it to devices already used with the account (unverified), so a new computer may need the master password once.
- [1Password](https://support.1password.com/qr-code-security) signs a new device in from a QR code shown by a signed-in one. The new device scans, so it needs a camera.
- Others are unverified.
- Signing in to the password manager early makes the remaining "Sign in" rows quick. Offer it first.

### Passkeys

- A passkey on the phone can sign in on the computer by FIDO cross-device (hybrid) transport: the computer shows a QR code, the phone scans and approves. It needs Bluetooth and a browser or platform that implements it.
- On Linux, the experimental Credential portal [merged into xdg-desktop-portal](https://github.com/flatpak/xdg-desktop-portal/pull/1889) on 2026-11-06, with [credentialsd](https://github.com/linux-credentials/credentialsd) as the reference service. Whether a stable release ships it yet is unverified. Which browsers on our image do hybrid today is unverified.
- [Credential Exchange](https://fidoalliance.org/download-credential-exchange-specifications): the format (CXF) is a Proposed Standard; the protocol (CXP) is still a 2024 working draft. Phone platforms move credentials between apps on one device; we found no Linux or cross-device implementation (unverified).
- So Tuna moves no hardware-bound passkey. Passkeys synced by a password manager arrive when it signs in. Device-bound ones stay, and the person adds another for the new computer where possible.

### Why Add never copies a session

- Two holders of one rotating refresh token look like theft. The server may revoke both ([RFC 9700, 4.14](https://www.rfc-editor.org/rfc/rfc9700.html#section-4.14)).
- A copied session cannot be revoked for one device alone.
- The same holds for the keyring file: it is a bundle of tokens.

Replace avoids all three by leaving one holder.

## Requirements

Both modes:

- [ ] **Two clear choices**
  The person chooses Replace or Add in plain words, and no session is ever left usable on two machines by a completed or cancelled transfer.
- [ ] **One pairing carries it**
  After the pairing, requests and data travel over its channel; no new code per service except where a vendor requires it.
- [ ] **A failed or blocked service does not stop the others**
  It is listed as "Sign in" with the reason.
- [ ] **A finished list**
  What is signed in, what is left to do, and where to revoke each session.

Replace:

- [ ] **One confirmation**
  Everything movable is selected; one screen lists what moves, what needs a sign-in and what stays, and one unlock approves it.
- [ ] **Proximity**
  Nothing moves without Bluetooth, direct Wi-Fi or direct cable evidence, in that order. A shared network or a tunnel never counts.
- [ ] **Wipe only after verification**
- [ ] **Local wipe, never revocation of a moved session**
- [ ] **Old Tailscale node removed**
  The new computer joins as a new node; the old one is logged out and the person is taken to delete it.
- [ ] **Optional full erase**
  After success, erasing the whole old computer is offered, off by default.
- [ ] **Survives interruption**
  At any point the data is on at least one machine and installed on at most one, except by the warned manual override.
- [ ] **Honest about what cannot move**
  Device-bound items are named before the confirmation.

Add:

- [ ] **Each sign-in is a new session**
  Every account has its own token, app password, device ID or key.
- [ ] **No token, cookie, login keyring item or private key is copied**
  The only secrets sent are Wi-Fi passwords, and the Matrix keys through the Matrix protocol.
- [ ] **Every approval names what it grants**
  After a biometric or password check, showing service, account and device name, and any host that does not belong to the account.

## Constraints

- Code that moves secrets needs a threat model and a security review first (epic slice 1; authentication work stays human-gated).
- In Add, sign-ins use each service's own flow. Tuna does not reuse another vendor's client ID or capture its redirects.
- MSC4108's check code and warnings are not skipped because the data travelled over the pairing channel.
- The phone app never acts in the background.

## Acceptance Criteria

- [ ] **The list matches the outcome**
  With one account per supported service, each item ends as marked, or with a stated reason, in each mode.
- [ ] **Replace moves sessions**
  After a move, seeded accounts, a browser cookie, a Flatpak app using the Secret portal and a Matrix account work on the new machine with no sign-in; the server shows the same sessions, none revoked.
- [ ] **Old machine is clean**
  A search of its file system and snapshots finds none of the seeded secrets, and service logs show no revoke or logout request for a moved session.
- [ ] **Power and network cuts**
  Cutting each side in each handover state ends with the data on one machine, resumable or rolled back, and installed on at most one.
- [ ] **No early use**
  A test server sees no request with a moved token before the release.
- [ ] **Proximity on real hardware**
  In range, the move needs no extra step. With Bluetooth failing on two computers that have it, nothing moves without a cable. With Bluetooth absent, the data goes only over the direct hotspot or a cable. Two computers on one router with neither are refused.
- [ ] **Hotspot identity and cleanup**
  An access point with the same name and a wrong password gets nothing. After success, cancel, failure and power loss the profile is gone and the earlier network is back.
- [ ] **Remote help**
  Replace refuses to start during a remote assistance session.
- [ ] **New node**
  The new computer is a new tailnet node and the old node key is expired.
- [ ] **Erase**
  It never runs without its own confirmation; after it, no seeded file or account remains on the old computer.
- [ ] **One confirmation**
  A default move with Bluetooth needs the pairing, the check code and one confirmation with unlock. Declining the erase offer adds no confirmation.
- [ ] **Add sessions are separate**
  Each service lists a new entry for the new device; revoking it leaves the old one signed in.
- [ ] **Nothing forbidden in Add**
  A record of decrypted messages holds no token, app password, cookie or private key.
- [ ] **Matrix arrives verified (Add)**
  Against Spindle and Synapse with MAS, the new device is cross-signed and reads old messages; nothing typed but the check code.
- [ ] **Nextcloud and SSH by approval (Add)**
  Files appear and a chosen host accepts the new key; no password typed, no private key sent.
- [ ] **Blocked device grant degrades**
  It leads to a browser sign-in with the address filled in.
- [ ] **Refusal sends nothing**
  Cancelling the unlock leaves both machines as they were.

## Technical Approach

- One list of items with a kind (move, copy, approve, sign in), produced by the old device.
- Replace moves whole stores (home app directories, system connections), not one exporter per app, so unknown apps work. Keyring items are exported through the Secret Service and re-imported, because the new login password may differ. System items need a narrow privileged helper on both sides.
- "Approve" has one shape: the new device starts the service's own flow and sends a link over the pairing channel; the old device opens it; the new device polls. This fits the device grant and Login Flow v2.
- Matrix is the exception that needs a Matrix client on the old side. Carry MSC4108's QR payload over the pairing channel and keep its secure channel and check code, instead of inventing a transfer for cross-signing keys. A Tuna phone app can either hand off to the Matrix app the person already has, or embed matrix-rust-sdk and become a key-holding device; see open question 1.
- For Add, do Matrix first: its verified identity can then vouch for the rest.

## Success Metrics

- Replace: one confirmation, and no password typed beyond unlock and login, for every movable item.
- Passwords and recovery keys typed on the new device, for accounts marked "Approve": zero.
- Sessions live on two machines after any test run: zero.

## Slices

1. Threat model for both modes, with the security review (part of the epic's ADR). Gate for moving any secret.
2. The item list and finished list: accounts as server and address, then "Sign in" with prefill.
3. **Replace spike:** move a keyring, a browser profile, a Secret portal app and Mandelbrot between two VMs, to test what survives.
4. **Replace:** handover session, proximity evidence, staging, verification, wipe and release, with the cut tests. Test hotspot mode on target hardware first.
5. Add: Nextcloud approval (Login Flow v2 URL from Online Accounts).
6. Add: rehearse Matrix QR sign-in against Spindle and Synapse with MAS; file what fails.
7. Add: device grant and MSC4108 new-device side for Online Accounts and `tuna-identityd`, after the device-key ADR.
8. Add: SSH and GitHub.
9. Add: Wi-Fi from an old computer; device grant for Stalwart.

## Non-Goals

- Moving hardware-bound keys, or copying any session while both machines stay in use.
- Moving from or to a phone.
- Reading a dead computer's disk (not in the first version).
- Moving between different user accounts, or merging into an account already in use.
- Signing in to the computer itself (see [accounts-cloud-login.md](../../docs/design/accounts-cloud-login.md)).
- The transport and pairing, which belong to the pairing spec.

## Open Questions

1. **Who grants Matrix from a phone (Add)?** Handing off to an existing Matrix app may cost a second scan. A Tuna app with matrix-rust-sdk gives one scan but holds cross-signing keys on the phone.
2. **The p2panda identity key (Add).** MSC4108 does not carry it or open 4S. Type the recovery key once, or share it another way between verified devices?
3. **The check code.** MSC4108 requires the person to type it. Does the pairing's own code justify anything less? Default: no.
4. **A camera-less new computer with an old computer as Matrix granter.** Does the pairing channel cover it in all directions?
5. **Plain passwords in Add.** Allow an opt-in copy? Default: retype.
6. **A new computer can claim to have no Bluetooth** and be checked by Wi-Fi, which reaches further. This spec allows it, so that machines without Bluetooth work. The strict alternative is Bluetooth or cable only.
7. **Managed accounts and tenant policy** may refuse a moved or new device. Do we only report it?
