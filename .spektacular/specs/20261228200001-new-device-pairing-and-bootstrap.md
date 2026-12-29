---
created_date: "2026-12-28"
document_status: draft
---

# Feature: 20261228200001-new-device-pairing-and-bootstrap

Part of epic [tuna-os/tuna-desktop#3569](https://github.com/tuna-os/tuna-desktop/issues/3569).
This spec covers pairing, transport, the first network, tailnet enrolment and the
Android app. Facts about outside software were read on 2026-12-28 from the linked
pages. *(unverified)* marks what was not checked. Nothing here has been run.

## Overview

A person scans a QR code and their new computer is paired with their old device (an
Android phone or an existing laptop), gets a network, joins their tailnet and is ready
to receive their configuration and sign-ins. It replaces retyping Wi-Fi passwords,
pairing codes and long URLs on a fresh machine. The old device is the source and the
approver.

The owner decided on 2026-12-28 on two modes, chosen on the new device:

- **Replace this machine** (computer to computer): login sessions move to the new
  computer and are then wiped from the old one. The phone only introduces and notifies.
- **Add a device** (both stay in use): no sessions are copied; each sign-in is new and
  approved on the old device.

The [sign-ins spec](20261228200003-new-device-sign-ins.md) defines both, including the
Replace handover. This spec gives them the same pairing and channel.

## Roles and who scans what

Three roles: the **new device**, the **source** (holds the configuration) and the
**broker** (has a camera and approves). A phone can be source and broker. With an old
laptop as source, the phone can be broker only.

| Case | Shows | Scans or types | Data path |
|---|---|---|---|
| Phone → new laptop (**main path**) | New laptop: QR | Phone scans | Phone → new |
| Old laptop → new laptop, with the phone (**neither laptop needs a camera**) | Old laptop: QR; then new laptop: QR | Phone scans both, one after the other | Old → new directly, after the phone introduces them |
| Old laptop with a working camera → new laptop | New laptop: QR | Old laptop scans | Old → new |
| No phone, no usable camera | New laptop: 10-character code | Typed on the old laptop | Old → new |

Rules:

- **The phone always scans.** Laptops only ever need to display, which they can.
- **With no phone, the new device shows and the old one scans or types.** There is one
  direction to learn and to test. A laptop webcam pointed at a laptop screen is
  awkward, so typing is offered beside scanning, never only after it fails.
- **Introduction.** The phone pairs with each laptop separately, then gives each the
  other's ephemeral endpoint key and a fresh one-time secret. The laptops run the same
  handshake with each other. The phone is trusted to introduce honestly; configuration
  does not pass through it.
- **The old device does nothing unasked.** It shows a QR or scans one only after the
  person chooses "Set up another device" and unlocks again.

"Scan a QR from my old device and then on my target device" is the second row. From a
phone alone it is one scan.

## Threat model

Assets: the setup list (accounts, servers, apps), Wi-Fi passwords, the owner's ability
to approve sign-ins and tailnet devices, the integrity of the new device and, in
Replace, **every session and key on the old computer**. Tricking the owner into moving
those to an attacker's machine is covered in the
[sign-ins spec](20261228200003-new-device-sign-ins.md#tricking-someone-into-moving-everything).

| Attacker | Must be guaranteed | Not covered |
|---|---|---|
| Passive listener on the network or radio | Learns no secret, list or credential; nothing to check a guess of the code against | That a setup is happening, addresses, timing |
| Active man in the middle | Cannot join or change a pairing without the QR secret or code | Blocking or delaying |
| **Phisher who gets the person to scan their QR** ("set up your device") | The phone refuses anything but a local-network or setup-AP peer, accepts the QR only through its own scanner, shows what will be sent and asks for biometric unlock | An attacker on the same LAN who also persuades the person. The check code does not help here: the attacker shows their own screen |
| Someone who photographs the new device's QR and pairs first (**rogue broker**) | One use only; the new device acts on nothing until the check code from *the owner's* phone is typed on it | An attacker who also gets their code typed |
| Rogue broker or source that does pair | The new device shows every proposed change (network, control server, SSH keys, apps) and applies nothing without confirmation there | A person who confirms without reading |
| Rogue new device (bad image, evil maid) | It receives only what was listed and approved; it gets no stored phone credential | What it does with what it was given. Revoke it per service |
| Thief of the phone | The app holds no tailnet, Matrix or service credential; a send needs a fresh biometric or screen-lock check | The phone's browser sessions and other apps |
| Another process of the same user, on a laptop | A sandboxed app cannot start or join a setup | Native same-user processes ([ADR 0010](../../docs/adr/0010-same-uid-trusted-identity.md)) |

QR device linking is a real phishing target: Russian-aligned actors used malicious
Signal linking codes
([GTIG, 2025](https://cloud.google.com/blog/topics/threat-intelligence/russia-targeting-signal-messenger)),
and device-code phishing is in active use
([Microsoft, 2025](https://www.microsoft.com/en-us/security/blog/2025/02/13/storm-2372-conducts-device-code-phishing-campaign)).
[RFC 10027](https://www.rfc-editor.org/rfc/rfc10027.html) is the current best practice
for cross-device flows. A QR code alone proves no proximity; FIDO's hybrid transport
adds a BLE advertisement for that reason
([CTAP 2.2 §11.5](https://fidoalliance.org/specs/fido-v2.2-ps-20250714/fido-client-to-authenticator-protocol-v2.2-ps-20250714.html)).
Here, reaching the new device only over the local link stands in for it.

## Options compared

### Pairing handshake

| Design | Notes | Verdict |
|---|---|---|
| **CPace, as [ADR 0023](../../docs/adr/0023-remote-assistance-pairing-handshake.md), over a 128-bit QR secret or the typed code** | One handshake for both entry methods; code exists and was reviewed (not by an independent person) | **Recommended** |
| QR secret sent as a token over QUIC pinned to the QR's key | Simplest, but needs a second design for typed codes | No |
| Public key in the QR, then a check code ([MSC4108](https://github.com/matrix-org/matrix-spec-proposals/pull/4108), [MSC4388](https://github.com/matrix-org/matrix-spec-proposals/blob/main/proposals/4388-secure-qr-channel.md): ECIES, then HPKE) | Built for a rendezvous server; anyone who reads the QR can connect. We borrow its "type the scanner's code on the displayer" step | Borrow |
| SPAKE2 ([RFC 9382](https://www.rfc-editor.org/rfc/rfc9382)), as in [Magic Wormhole](https://magic-wormhole.readthedocs.io/en/latest/welcome.html) | Sound design; ADR 0023 found the Rust crate unaudited and not to the RFC | No |
| [UKEY2](https://github.com/google/ukey2) with a compared string, as Android [Nearby Connections](https://developers.google.com/nearby/connections/android/manage-connections) | Depends on the person comparing; Nearby itself needs Google Play services | No |
| Apple Quick Start | Proprietary proximity pairing; internals *(unverified)* | Not reusable |
| FIDO hybrid (QR secret + BLE proof + tunnel) | Right anti-phishing model, but needs BLE on both and a tunnel service | Later, if remote setup is ever wanted |

**tuna-remote** ([repository](https://github.com/tuna-os/tuna-remote)) pairs with an
8-character code, Argon2id and a public rendezvous and relay. It is not a PAKE, has had
no security review, and its README says two computers cannot yet complete a real
session over the internet. Do not reuse its pairing. Its consent UX, audit log and
hostile-peer tests are worth borrowing.

### Transport

| Option | Verdict |
|---|---|
| **iroh over IP, LAN and setup AP only, no relay, no outside lookup** | **Recommended.** Same `Minimal` preset and limits as `tuna-assisted`; pins iroh 1.7.0, the [current release](https://github.com/n0-computer/iroh/releases/latest) |
| iroh with relays | Works across networks, but removes the local-only anti-phishing property; ADR 0023 also requires a new decision for internet use of the CPace crates |
| [iroh-ble-transport](https://github.com/mcginty/iroh-ble-transport) | Experimental, on an [unstable iroh feature](https://docs.iroh.computer/transports/bluetooth), AGPL, Android 13+. No |
| Wi-Fi Aware | Linux support is still arriving ([cfg80211 data path, 2026-02](https://lwn.net/Articles/1059533); [wpa_supplicant patches, 2026-04](https://lists.infradead.org/pipermail/hostap/2026-April/044670.html)); NetworkManager support *(unverified)*. No |
| Own BLE GATT channel for Wi-Fi credentials | A second protocol and attack surface. Only if the setup AP proves unreliable |

### First network for the new device

An ordinary Android app cannot read saved Wi-Fi passwords:
[`getConfiguredNetworks`](https://developer.android.com/reference/android/net/wifi/WifiManager#getConfiguredNetworks())
returns an empty list to apps targeting Android 10 or later. So the epic's "Wi-Fi: sent
over iroh" holds for a **laptop** source, but a phone source needs the person to type
the password or share it from Android Settings.

| Way | Needs | Verdict |
|---|---|---|
| Already online (cable, or joined in Initial Setup) | Nothing | **First** |
| New device's camera reads the phone's Wi-Fi share QR ([Android Settings](https://support.google.com/android/answer/9075847)) | A camera on the new device | **First**; no app needed |
| Type the password on the new device | Nothing | **Always offered** |
| Ethernet cable between two laptops, or USB tethering from the phone | A cable | Documented fallback |
| **New device raises a temporary setup AP**; its QR also carries SSID and passphrase; the phone joins ([`WifiNetworkSpecifier`](https://developer.android.com/reference/android/net/wifi/WifiNetworkSpecifier)) and sends the Wi-Fi details | A card that does AP mode (per model, *unverified*) | **Recommended** for no-camera, no-network; second slice |
| Phone's [local-only hotspot](https://developer.android.com/develop/connectivity/wifi/localonlyhotspot) | A channel to tell the new device its credentials, which it does not have. No internet either | No |

The setup AP has a useful side effect: whoever joins is in radio range, though Wi-Fi
range is wide and a relay can stretch it. Replace uses a hotspot between the two
computers as [proximity evidence](20261228200003-new-device-sign-ins.md#proximity-check)
when Bluetooth is missing, with its name and password derived from the pairing secret
rather than shown in a QR. Wi-Fi strings
follow the [`WIFI:` URI, WPA3 spec §7](https://www.wi-fi.org/system/files/WPA3%20Specification%20v4.0.pdf),
which percent-encodes where the older de-facto format uses backslashes; read both.

### Tailnet enrolment

| Way | Stored credential | Result | Verdict |
|---|---|---|---|
| **Login URL sent to the phone, opened in its browser** ([QR login](https://tailscale.com/docs/features/access-control/device-management/how-to/set-up-qr-code); `tailscale up --json` gives [`AuthURL`](https://github.com/tailscale/tailscale/blob/main/cmd/tailscale/cli/up.go)) | None | Owned by the person | **Recommended** |
| [Auth key](https://tailscale.com/docs/features/access-control/auth-keys) minted by the phone | API token (all the user's rights, ≤ 90 days) or [OAuth client](https://tailscale.com/docs/features/oauth-clients) | OAuth-minted keys must be [tagged](https://tailscale.com/docs/reference/trust-credentials), so the laptop is not the person's | No |
| Phone [approves through the API](https://api.tailscale.com/api/v2?outputOpenapiSchema=true) (`POST /device/{id}/authorized`, `devices:core`) | Token or OAuth client that can also remove devices | One tap | No by default |
| One-off auth key pasted by the person | None kept | Works headless | Manual option |

If [device approval](https://tailscale.com/docs/features/access-control/device-management/device-approval)
is on, an Owner, Admin or IT admin still approves in the admin console; the phone links
there.

**Headscale.** Web registration needs an admin to approve with the CLI or API, or OIDC
([docs](https://headscale.net/stable/ref/registration/)). With OIDC the flow matches
Tailscale's. Without it, the phone shows the `headscale auth register` command; the app
does not store a Headscale API key. Latest stable is
[0.29.9](https://github.com/juanfont/headscale/releases/latest);
[0.30.0-beta.1](https://github.com/juanfont/headscale/releases/tag/v0.30.0-beta.1) adds
optional device approval.

A control server controls who can reach the machine. A proposed server other than
Tailscale's is shown on the new device and confirmed there.

### Android app

| Option | Verdict |
|---|---|
| **Kotlin and Compose UI over our own Rust protocol crate via [UniFFI](https://github.com/mozilla/uniffi-rs), built with [cargo-ndk](https://crates.io/crates/cargo-ndk)** | **Recommended.** One handshake and wire format for phone and desktop |
| Kotlin with the official [`iroh-android`](https://repo1.maven.org/maven2/computer/iroh/iroh-android/maven-metadata.xml) 2.0.0 AAR | Official since iroh 1.0; [2.0.0](https://github.com/n0-computer/iroh-ffi/releases/tag/v2.0.0) (2026-12-21) is on iroh 1.7.0 and UniFFI 0.33. Still needs our own native library for CPace, so two copies of iroh. mDNS does not appear in its sources |
| Flutter or Tauri | Another stack and still a Rust bridge; no gain |
| Web app | A browser cannot open iroh's direct UDP paths *(unverified)*, and we use no relay |
| Extend KDE Connect or Valent | Different trust model and transport |

Platform facts the app must meet:

- Native libraries need
  [16 KB page alignment](https://developer.android.com/guide/practices/page-sizes).
- iroh needs the Android context set up before an endpoint is made
  ([iroh-ffi `android_init.rs`](https://github.com/n0-computer/iroh-ffi/blob/main/src/android_init.rs)).
  The app closes its endpoint when it leaves the foreground
  ([Kotlin guide](https://docs.iroh.computer/languages/kotlin); that page's install
  notes are older than the AAR).
- Targeting Android 17 requires
  [`ACCESS_LOCAL_NETWORK`](https://developer.android.com/privacy-and-security/local-network-permission).
- [Developer verification](https://developer.android.com/developer-verification/guides)
  goes global from January 2027
  ([announcement](https://developer.android.com/blog/posts/android-developer-verification-2027));
  register, or sideloading users need the advanced flow. This affects F-Droid and APK
  downloads too.
- Approval uses a per-use Keystore key with
  [`BiometricPrompt`](https://developer.android.com/privacy-and-security/keystore)
  (biometric or screen lock), so the minimum is Android 11.

## Requirements

- [ ] **Scan to pair**
  A person can pair a new device by scanning its QR code once with the phone.
- [ ] **Introduce two laptops**
  A person can pair an old laptop with a new one by scanning each with the phone,
  with no camera on either laptop.
- [ ] **Pair without any camera or phone**
  A person can pair two laptops by typing a one-time code shown on the new one.
- [ ] **Confirm intent**
  The new device (and any laptop the phone scans) acts on nothing until the code shown
  on the scanning device is typed on it.
- [ ] **One use, short life**
  A QR or code works for one pairing and expires within 10 minutes.
- [ ] **Local only**
  Pairing uses the local link or the setup AP, and no relay, lookup or cloud service.
- [ ] **Nothing sent without a list and an unlock**
  The source shows what will be sent, lets the person leave items out, and requires a
  fresh unlock.
- [ ] **Nothing applied silently**
  In Add, the new device shows what it was offered and applies it only after confirmation
  there. In Replace there is one confirmation, on the old computer; the new one has
  already chosen Replace, takes the check code and names the computer it receives from.
- [ ] **Get online**
  A person can get the new device online by each recommended way above, and can always
  type the password instead.
- [ ] **Join the tailnet by approving, not by copying a key**
  A person can sign the new device into Tailscale or Headscale from the phone, or skip
  it.
- [ ] **Recover from interruption**
  Losing the connection, closing the app or changing network leaves no open
  invitation or setup AP, and the person can start again.
- [ ] **Leave a record**
  Both sides list what was sent and applied, with where to revoke each item.

## Constraints

- No code that moves a secret merges before an ADR and its security review.
- Epic principles: biometric or password unlock, an explicit list, no background
  operation. In Add, fresh sign-ins and new keys; Replace moves them, per the owner's
  decision.
- Replace accepts peers only on a directly connected link, never a tunnel or routed
  address. It also needs
  [proximity evidence](20261228200003-new-device-sign-ins.md#proximity-check): Bluetooth,
  else a direct Wi-Fi hotspot between the two computers, else a direct cable. A shared
  network or an encrypted tunnel does not count.
- The app stores no tailnet, Matrix, Nextcloud or Google credential.
- No new cryptographic primitive. CPace crates stay pinned as ADR 0023 has them.
- The QR is read only by the app's or desktop's own scanner; no deep link or intent
  starts a pairing.
- Setup must still complete by hand, with no old device.

## Acceptance Criteria

- [ ] **Phone pairing**
  In a two-machine test, one scan and one typed check code pair the devices; a wrong
  check code pairs nothing and ends the invitation.
- [ ] **Introduced pairing**
  With no camera attached to either VM, a phone (or test broker) reads both QRs and the
  laptops exchange a list directly; a packet capture shows none of it passing through
  the broker.
- [ ] **Typed pairing**
  With the old and new machines on one network, the typed code pairs them; five wrong
  codes end the invitation.
- [ ] **Refusals**
  Reused, expired and altered QRs fail; a QR naming a public address or relay is
  refused; a second broker cannot join a claimed invitation.
- [ ] **Network proof**
  A capture shows no relay, lookup or gateway-mapping traffic, and no identifying
  material in mDNS.
- [ ] **Consent**
  Cancelling the unlock sends nothing; items left out never leave the source; in Add,
  declining on the new device changes nothing.
- [ ] **Network bootstrap**
  An offline VM or laptop gets online by typing, by Wi-Fi QR and (slice 4) by setup AP,
  which is gone afterwards in success and failure cases.
- [ ] **Tailnet**
  A device joins Tailscale and a Headscale with OIDC from the phone, and no key or
  token is found in the app's storage. A non-default control server is shown first.
- [ ] **Real hardware**
  The main path and the introduced path pass with one physical Android phone and two
  physical laptops. VM results alone do not qualify it.

## Technical Approach

- A new Rust crate holds the setup protocol, shared by desktop and phone. Factor the
  CPace and key confirmation out of `crates/assist`: today it requires p2panda identity
  keys and signatures, which a new device does not have. Use a new protocol name, ALPN
  and invitation type; this changes reviewed code and needs a new review.
- The displaying side is ADR 0023's *host* (counts attempts), the scanning side the
  *helper* (confirms first). Keep requirements 9, 11, 12 and 13 of that ADR, and its
  subnet-bound sockets.
- QR payload: format version, ephemeral endpoint key, invitation identifier, secret,
  private addresses, expiry, and optionally the setup AP. Binary, app-only.
- The check code is derived from the confirmed session key; four to six digits.
- After pairing, exchange new long-lived device public keys, so the p2panda device
  group (#3569 comment) can add the new device later. The pairing itself keeps nothing.
- A privileged step on the new device runs NetworkManager and `tailscale up`; it takes
  fixed operations, not commands. Do not turn on Tailscale SSH.
- Open the login URL only if its host is the expected control server.
- Tailscale is not on every image (Dakota leaves it off,
  [extension-ports](../../docs/extension-ports.md)); hide the step when it is absent.
- App in `android/` in this repository, with path-filtered CI, so protocol changes land
  in one commit ([ADR 0004](../../docs/adr/0004-no-split-preserve-seams.md)).

## Slices

1. **ADR and threat model**, with security review. Gate for the rest.
2. **Protocol crate and laptop-to-laptop typed code**, moving the app and account lists.
   No camera, no new network.
3. **Android app: scan, check code, approve, send**, on an existing network; then the
   introducer role for two laptops.
4. **First network**: Wi-Fi QR reading and typed entry in Initial Setup, then the setup
   AP after testing AP mode on target laptops.
5. **Tailnet enrolment** from the phone (login URL), with Headscale.
6. **Laptop scanning with a webcam**, offering in Initial Setup and at the greeter, and
   the record and revoke view.

## Success Metrics

- From first scan to online and on the tailnet, a person types at most the check code
  and, for a phone source on a new network, the Wi-Fi password.
- No secret typed on the new device for a service that offers cross-device approval.
- Every advertised path has a reproducible test or is marked unqualified.

## Non-Goals

- Matrix, Nextcloud, Google and SSH sign-ins, and the Replace handover (sign-ins spec).
- Device keys, device groups and removal on p2panda.
- Setup across the internet, iPhone, or backup.

## Open questions

1. Replace moves far more data than a setup list. Is Wi-Fi fast enough, or should the
   screen suggest a cable? *(not measured)*
2. Is a 4-to-6 digit typed check code acceptable friction, or is "these match" enough?
3. Replace has a proximity check. Should Add have it too, against a phisher on the
   same network?
4. Does AP mode, and switching back, work on the laptops Tuna targets?
5. Networks that isolate clients (guest, hotel): is the setup AP the answer, or is a
   relay ever acceptable?
6. Is `android/` in this repository right, or a separate repository like tuna-mail?
7. Who holds the Android developer identity and signing key, and which channel ships
   first?
8. Should an admin who wants one-tap tailnet approval be able to add an API credential?
9. Lost phone: nothing in this spec needs revoking on the app itself; is that still true
   once the device group exists?
10. Are there enough bytes in a comfortably scannable QR for all local addresses plus
    the AP? *(unverified)*
11. How long a Tailscale login URL stays valid *(unverified)*, and what the screen does
    when it expires.
