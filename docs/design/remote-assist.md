# Remote assistance over p2panda

Status: **accepted as the base**, 2026-12-23; written 2026-12-13. Built so far:
the invitation and pairing handshake (`crates/assist`), and its LAN transport,
mDNS discovery and both sides of the `tuna-assisted` service
(`crates/assisted`, steps 3a and 3b of slice 1b). The packages install that
service (step 3c-ii) and the app (`tuna-assist-app`), for LAN use only. Slice 2 is built as far as
[ADR 0028](../adr/0028-remote-assistance-consent-and-view-only.md) goes: steps 1 to 3, 4a, 4b-i,
4b-ii, 5, 6a, 6b and 6c. The service holds the session a pairing leads to, and asks the ScreenCast
portal for the screen after the host's `Allow`, which the host app's consent prompt gives. It
encodes the granted monitor to VP8 and sends it to the paired helper, view only. The helper's app
decodes the frames and shows them. Its gates `G-ASSIST-HOST-APP` and `G-ASSIST-VIEWER` run
against a stand-in service. There is no internet use. Control (slice 3) is accepted in
[ADR 0030](../adr/0030-remote-assistance-control.md), whose steps 1 to 3 are built: the control and
input wire in `crates/assisted` (`G-ASSIST-CONTROL-WIRE`); the `org.tunaos.Assist1` control
methods/signal and unlinked RemoteDesktop portal session (`G-ASSIST-CONTROL-SERVICE`,
`G-ASSIST-CONTROL-CONSENT`); and the input path, by which the service sends a granted helper's keys
and pointer to the compositor through `reis`, after the host's second consent. Its gate against the
real portal and compositor, `G-ASSIST-CONTROL`, passed in CI (the `package-proofs` step of
[run 52817352257](https://github.com/tuna-os/tuna-desktop/actions/runs/52817352257)). Of step 4, the apps' control
UI, the host's side is built (4a: the second prompt, the control line and Stop control, gate
`G-ASSIST-CONTROL-HOST-APP` against a stand-in service). The helper's side (4b) is built: the service handoff
for its input (4b-i, `OpenInput`, gate `G-ASSIST-CONTROL-HELPER-INPUT`) and the **Request
control** button and the viewer's input (4b-ii, gate `G-ASSIST-CONTROL-VIEWER`, against a stand-in
service). The decisions are in
[ADR 0022](../adr/0022-attended-remote-assistance.md) and, for the handshake,
[ADR 0023](../adr/0023-remote-assistance-pairing-handshake.md). Tracking: #1825.

The owner asked for a Linux/GNOME/Tuna equivalent of Windows Quick Assist
and Apple Remote Desktop, on "the latest best tech", with p2panda as the
base:

> p2panda based Windows Quick Assist/Apple Remote Desktop for Linux/gnome/tuna

> Use the latest best tech for remote desktop and remote support. It might
> need to spin off as a separate repo

This document covers four things: what those products actually do, what
we already have, which p2panda crates fit, and a proposed design with
slices. It also answers the spin-off question. Claims marked *(to verify)*
come from memory of the projects, not from a check made for this
document.

Related: [remote-desktop.md](../remote-desktop.md) (the RDP protocol path
this does not replace), [accounts-collab-office.md](accounts-collab-office.md)
(the p2panda identity), [security-model.md](../security-model.md) and
[capture-security.md](../capture-security.md) (consent and revocation).

## The two products are different jobs

**Windows Quick Assist** is attended help. One person shares a six-digit
code. The other enters it. The helper sees the screen and, with a second
consent, controls the keyboard and pointer. The session ends when either
side closes it. There is no account and no unattended access.

**Apple Remote Desktop** is fleet management. An administrator enrols
Macs once, then observes or controls many of them without anyone at the
machine, copies files, runs commands, and reports inventory. It is a
server product, not a consent dialog.

Neither is a protocol. Both are a product layer over a streaming
protocol. On GNOME that protocol layer already exists: gnome-remote-desktop
serves RDP for view, control and clipboard, and
[remote-desktop.md](../remote-desktop.md) records what Tuna supports of it.
What is missing is the product layer: an invitation, a code, the helper's
identity, a consent surface that says who is asking, and a session that
can move between networks.

Our rule for this design: do not write a new screen-streaming protocol.
Build the product layer on the RemoteDesktop and ScreenCast portals, and
use p2panda for the parts it is good at: peer discovery, NAT traversal,
identity, and the invitation that has to reach a person.

## Why p2panda fits the product layer

Checked on 2026-12-13 against p2panda 0.8.3
([repository](https://github.com/p2panda/p2panda), released 2026-12-08) and
its source. p2panda is pre-1.0 and says so.

| We need | p2panda 0.8.3 gives us | Verified in |
|---|---|---|
| A person's long-term key | Ed25519 `SigningKey`/`VerifyingKey`, `sign` and `verify` | `p2panda-core/src/identity.rs:49-196` |
| The same key as Tuna Accounts | `tuna-identityd` already makes one p2panda Ed25519 key per person, stores it in the Secret Service, and binds it to the Matrix ID | `crates/identityd/src/lib.rs`, [accounts-collab-office.md](accounts-collab-office.md#2-tuna-identityd) |
| Reach a peer over the internet without a server we run | iroh QUIC endpoint with a relay map and hole punching, plus an `AddressBook` resolver | `p2panda-net/src/iroh_endpoint/builder.rs:47-82`, `api.rs:130-176` |
| An application protocol of our own | `Endpoint::accept` for our ALPN, `Endpoint::connect` to dial one | `p2panda-net/src/iroh_endpoint/api.rs:130-176` |
| A private rendezvous value | `Topic`, 32 random bytes, discovered by private set intersection | `p2panda-net/src/lib.rs` (Confidential Topic), `p2panda/src/lib.rs` |
| Encrypted group state and membership | `p2panda-auth` (Pull/Read/Write/Manage with conditions) and `p2panda-encryption` | `p2panda-auth/src/lib.rs`, `p2panda-encryption/src/lib.rs` |
| Local network discovery | `MdnsDiscovery` | `p2panda-net/src/iroh_mdns/` |

Two constraints matter just as much:

1. **p2panda does not supply a media path.** `p2panda-blobs` 0.8.3 is a
   content-addressed file transfer store, not a video transport. Its
   `lib.rs` is only a `TODO: Needs refactoring since p2panda-net refactor`.
   It suits diagnostics and file transfer later, not screen frames now.
2. **p2panda-net requires tokio.** p2panda's own examples use
   `#[tokio::main]`, and its crates are Rust edition 2024 with
   `rust-version = "1.96"`. Tuna's identity service deliberately avoids a
   tokio runtime, because zbus's tokio feature would change the whole
   workspace's runtime (`crates/identityd/Cargo.toml`). The remote-assist
   service should be its own process with its own runtime, not a new
   dependency in `tuna-identityd`. LAN pairing would use iroh directly, which
   also needs tokio.
   [ADR 0023](../adr/0023-remote-assistance-pairing-handshake.md#transport)
   compares these Rust versions with each CI toolchain, including the
   distributions' own.

## The gap this fills

A person helping a relative, or an administrator helping a user, needs
three things that RDP-over-a-port does not give:

- **Reach.** Both machines are behind NAT, often on different networks,
  and neither has a public address or a VPN.
- **A rendezvous a human can carry.** Quick Assist's code is six digits.
  An IP address and a port is not a product.
- **Consent that names the helper.** The portal's consent dialog shows a
  share, not a person. A verified identity from Matrix/cross-signing is
  already being built in `tuna-identityd` (`ResolveUser`,
  `ResolveKey`); the helper's `@user:server` can be the thing the consent
  dialog shows.

## Proposed shape

### One new process: `tuna-assisted`

`tuna-assisted` is a session service, like `tuna-identityd`:
no Wayland, GTK or compositor, no workspace crate but `tuna-assist` (the
handshake), and no capture authority of its own. It owns the QUIC endpoint, the invitations, and the helper
session state. The screen and input stay where the security model puts
them: the portal backend, the compositor and grd.

It is not part of `tuna-identityd`. That process holds the person's
keys. The assist service holds a session capability instead, so a
compromise of a helper's session does not reach the key store. It will ask
the identity service for a signature through a narrow D-Bus method
rather than reading the key. `org.tunaos.Identity1.SignAssistPairing` is that
method: it signs only a pairing transcript, only for the installed
`tuna-assisted`, which the packages install
([ADR 0023](../adr/0023-remote-assistance-pairing-handshake.md#orgtunaosidentity1-signs-nothing)).

```text
helper's Tuna Desktop                        helped person's Tuna Desktop
┌───────────────────────┐                   ┌───────────────────────────┐
│ tuna-assisted (helper)│       iroh        │ tuna-assisted (host)      │
│  · invitation code    │ ◄──────────────►  │  · invitation code        │
│  · helper identity    │   encrypted QUIC  │  · host consent state     │
└─────────┬─────────────┘                   └─────────────┬─────────────┘
          │ org.tunaos.Assist1                 local portal │
          │ + org.freedesktop.portal.*      org.freedesktop │
          ▼                                    .portal.*   ▼
   viewer (existing)                        xdg-desktop-portal-gnome
                                              └─ RemoteDesktop/ScreenCast
                                                   └─ compositor grants
```

The wire between the two services carries control only: invitation
offer/answer, consent state, session end, and later file offers. The
media path is the existing RDP one, or a later negotiated transport.

### Invitation

1. The helped person chooses "Share my screen for help" in a small GTK
   app or a Settings row.
2. `tuna-assisted` creates a one-time invitation with a code: ten random
   Crockford base32 characters (50 bits), shown as `XXXXX-XXXXX`. Typing it
   in lower case, with spaces, or with O for 0 and I or L for 1 also works.
   Six digits would be too easy to guess; this code resists online guessing
   because five wrong codes end the invitation. It does not resist offline
   guessing, so nothing derived directly from it may be published: not a
   `Topic`, and not a value a guess can be checked against. How the two
   sides find each other and prove the code is decided in
   [ADR 0023](../adr/0023-remote-assistance-pairing-handshake.md).
3. The code goes to the helper by any channel: a phone call, chat, or
   QR. It is not published anywhere.
4. The helper enters it. The helper's side finds the host over mDNS on a
   shared LAN, or later over p2panda's confidential discovery on a topic
   that is not derived from the code. The direct QUIC connection is end-to-end encrypted by iroh's
   self-certified TLS, and the p2panda identity keys authenticate the
   application handshake on top.

A code is single-use, can be claimed for ten minutes, and binds to one
helper key. The helped person's service refuses a second helper, and its own
key. A claim is not consent: that stays with the portal, below.

### Identity and consent

- The invitation belongs to the helped person's key, but neither the code nor
  the mDNS announcement names it. The helper's side learns that key during
  pairing and shows it, or the Matrix ID it resolves to through
  `org.tunaos.Identity1.ResolveKey`, once the host has proved it.
- The host's consent dialog names the helper. When the helper has a
  verified Matrix binding, it shows `@user:server` and a verified mark.
  When it does not, it shows a key fingerprint and no verified mark. The
  dialog offers "View only" and "View and control", matching the two
  Quick Assist modes, and it is the same consent the portal asks for
  ScreenCast and RemoteDesktop.
- Consent is per session. Nothing persists. Lock revokes it through the
  existing compositor grant lifecycle.
  ([capture-security.md](../capture-security.md), [ADR 0011](../adr/0011-lock-auth-and-capture-grant-lifecycle.md)).
- The shell's existing orange "Stop Screen Sharing" indicator stays the
  user's always-available exit
  ([remote-desktop.md](../remote-desktop.md#gnome-remote-desktop-settings--system--remote-desktop)).
  An assist session must publish through it, never around it.

### Media

Phase A uses the existing local stack on the host: the portal's
ScreenCast and RemoteDesktop sessions, with grd's RDP server where the
image ships it. The helper gets the RDP stream over the p2panda
connection as a carried transport, or over the LAN directly. This keeps
one media implementation and one consent path.

Phase B, only if Phase A shows that RDP-over-QUIC is not good enough, is a
separate decision with its own document. It would evaluate PipeWire
frames encoded with VA-API and sent over an iroh stream, against the
latency and quality that RDP already gives. We do not start here.

[ADR 0028](../adr/0028-remote-assistance-consent-and-view-only.md) (accepted) is that separate
decision. It would replace Phase A: a ScreenCast portal stream encoded by `tuna-assisted`, not
grd's RDP tunnelled over the connection, with a helper prompt before the portal's own.

### What the helper runs

The helper side should be small and portable: the same `tuna-assisted`
service and a GTK viewer using the existing RDP client path. It does not
require Tuna's compositor. It can run on GNOME, KDE, or a Flatpak. A
browser client is out of scope until there is a reason: it needs a
relay, and Tuna does not run one.

## Does this need a separate repository?

**Not yet.** [ADR 0004](../adr/0004-no-split-preserve-seams.md) says a new
crate lands in this workspace by default, and a split needs its own ADR
with a named external consumer.

There is a real extraction seam, and the design preserves it from the
start: the only workspace crate `tuna-assisted` imports is `tuna-assist`, which
would move with it. The likely
external consumers are a GNOME app and a headless helper on other
desktops. When one of them exists, or when the helper needs releases on
its own cadence, the split is a file move, and it gets its own ADR at
that point. Making the repository first would duplicate CI and packaging
before there is a second consumer.

## Delivery slices

Each slice is independently reviewable, and each has the tests
[CONTRIBUTING.md](../../CONTRIBUTING.md#every-feature-ships-with-tests)
requires.

1. **Invitation and identity, no media.** In two parts:
   - **1a. The invitation library** (`crates/assist`, built). The code, single
     use, expiry, cancelling, the limit on wrong codes, and the binding to
     one helper key. The gate is its contract test (`G-ASSIST-*`, ledger row
     [P-EX-ASSIST](../parity/P-EX-ASSIST.md)).
   - **1b. LAN pairing**, with no relay. The handshake is accepted in
     [ADR 0023](../adr/0023-remote-assistance-pairing-handshake.md). Each step
     is one pull request with its own tests and gate, and the code of steps 2
     and 3 each needs a security review before it merges:
     1. The handshake as a transport-free state machine in `crates/assist`
        (built).
     2. The narrow signing method in `tuna-identityd` (built).
     3. The `tuna-assisted` service with LAN discovery, in four parts, each
        with its own security review:
        - **3a** (built): the transport, a library in `crates/assisted`. Its
          gate is `G-ASSIST-LAN-*`, over loopback.
        - **3b-i** (built): mDNS discovery, library code in `crates/assisted`.
          Its gate is `G-ASSIST-LAN-ANNOUNCE` and `G-ASSIST-LAN-DISCOVERY`,
          with no multicast, so it does not show what reaches a network.
        - **3b-ii**: the service, with `org.tunaos.Assist1` and
          signing through `tuna-identityd`, in two pull requests:
          - **3b-ii-a** (built): the host side. It reports the helper's
            verified Matrix ID when one exists, tested with a fake
            `org.tunaos.Identity1`. Its gate is `G-ASSIST-SERVICE`.
          - **3b-ii-b** (built): the helper side: browse, choose and pair. Its
            gate is `G-ASSIST-SERVICE-HELPER`.
        - **3c-i** (built): the capture proof on an isolated network, with
          nothing installed: two instances pair, a wrong code does not, and no
          relay is contacted. Its gate is `G-ASSIST-NET-*`.
        - **3c-ii** (built): installation, checked by `G-ASSIST-INSTALL`. The
          check it required first, NAT traversal against a malicious peer, is
          in the proof above (`G-ASSIST-NET-HOSTILE-*`): over IPv4, neither
          built side probes off its subnet, and both probe addresses on it
          that the peer names. That behaviour, and replies not held to the
          subnet, are accepted for LAN use only. This is an agent's ruling on
          the maintainer's behalf on #1825, not an independent audit by a
          person. IPv6 is not proved, and internet use needs a new decision
          ([ADR 0023](../adr/0023-remote-assistance-pairing-handshake.md#limits-of-step-3a)).
          `G-ASSIST-INSTALLED-SIGN` tests the built `tuna-identityd` signing
          for the built `tuna-assisted`, both installed in `/usr/bin`, with the
          shipped caller policy and stand-in accounts, keyring and homeserver.
          It installs no package and uses no systemd unit.
2. **Consent and view-only.** The host asks for consent, the portal
   grants ScreenCast only, and the helper sees the screen through the
   existing stack. Lock and Stop revoke it. The gate extends the
   portal-security lane: a refused grant produces no frames, and Stop
   withdraws the PipeWire node within the existing two-second bound.
   [ADR 0028](../adr/0028-remote-assistance-consent-and-view-only.md) details this slice and
   splits it into delivery steps. It is accepted by an agent's ruling on the maintainer's behalf,
   not an independent audit by a person. Its step 1, the session channel as a library in
   `crates/assisted`, is built (`G-ASSIST-SESSION`). So is its step 2: `org.tunaos.Assist1` holds
   the session, takes the host's `Allow`, `Refuse` or `End`, and ends it off the local subnets
   (`G-ASSIST-SERVICE-SESSION`, `G-ASSIST-NET-SESSION`). The path check does not see a migrated
   path. So is its step 3: the portal request after `Allow` and its withdrawal (`G-ASSIST-CONSENT`).
   So is step 4a: the frame stream, fed with bytes (`G-ASSIST-FRAMES`).
   So is step 4b-i: the VP8 encoder, tested with test pictures (`G-ASSIST-ENCODE`).
   So is step 4b-ii: after the portal grant the screen is sent to the paired helper, view only
   (`G-ASSIST-VIEW`, passed on `main` in [run 51982194428](https://github.com/tuna-os/tuna-desktop/actions/runs/51982194428)).
   Of its step 5, 5a is built: the host app with the consent prompt, in `crates/assist-app`
   (`G-ASSIST-HOST-APP-LOGIC`). So is 5b: the packages install it (shown in the app grid since step 6c), and a
   journey drives its prompt against a stand-in service (`G-ASSIST-HOST-APP`). So are 6a to 6c: the
   frame handoff, a bounded decoder and the helper's viewer (`G-ASSIST-FRAMES-HANDOFF`,
   `G-ASSIST-DECODE`, `G-ASSIST-VIEWER`).
3. **Control.** Accepted in [ADR 0030](../adr/0030-remote-assistance-control.md). Steps 1 to 3
   are built: the control messages and the input stream in `crates/assisted` (`G-ASSIST-CONTROL-WIRE`),
   and `org.tunaos.Assist1`'s `RequestControl`, `AnswerControl`, `StopControl`, `ControlChanged`, and
   separate unlinked RemoteDesktop portal session (`G-ASSIST-CONTROL-SERVICE`, on a private bus with
   a stand-in portal). Step 2b's gate against the real portal and compositor
   (`G-ASSIST-CONTROL-CONSENT`) passed in
   [run 52674836701](https://github.com/tuna-os/tuna-desktop/actions/runs/52674836701) on commit
   `14f33e91fa`. Step 3, the input path, is built: after the second consent the service sends the
   helper's input to libei/reis and keeps the pointer on the shared monitor. Its gate
   (`G-ASSIST-CONTROL`: key and pointer delivery, none while view-only, release at every ending)
   passed in [run 52817352257](https://github.com/tuna-os/tuna-desktop/actions/runs/52817352257) on commit `262788d1b6`, in the
   `package-proofs` step "Test packaged compositor with actual GNOME 51 portal consent" (the job and
   the run failed for other reasons). It has one monitor, and a rotated monitor was not tried. Step 4a, the host app's second prompt, control line and **Stop control**, is
   built (`G-ASSIST-CONTROL-HOST-APP`, against a stand-in service). Step 4b-i, the service's
   `OpenInput` handoff for the helper's input, is built (`G-ASSIST-CONTROL-HELPER-INPUT`, on a private
   bus with stand-ins). Step 4b-ii, the helper's **Request control** button and viewer input
   (`G-ASSIST-CONTROL-VIEWER`), is built, against a stand-in service: control has not been tested with
   the apps against the real `tuna-assisted`, the host's keyboard layout interprets the codes, and
   shortcuts the helper's own desktop grabs are not sent. Viewing has been: `G-ASSIST-APPS-JOINED`
   runs both apps against the real service, from invitation to a shown picture and End from either
   side, with a stand-in portal and identity service.
4. **Internet use.** The relay setting, which has no default, and a two-VM
   run across NAT with measured connect time, and evidence in a
   dated directory.
   [ADR 0037](../adr/0037-remote-assistance-internet-use.md) proposes the design and its delivery
   steps. It is not accepted as a whole. Its step 1 is a test of the LAN path
   (`G-ASSIST-APPS-JOINED`). Of internet use, step 2's library is built: the invitation text
   and the relay setting (`G-ASSIST-INTERNET-TICKET`). Step 3a's endpoint and path rule
   (`G-ASSIST-INTERNET-PATH`) are compiled only for tests. Step 3b runs them across two
   NATs in namespaces, relay-only and direct, with captures (`G-ASSIST-INTERNET-NAT`). Step 3c
   measures there a hostile peer's probes (19 datagrams to each offered address from the host, 22
   from the helper, off the subnet too) and a 150 ms round trip (the sessions lasted, and 4 Mbit/s
   of synthetic video arrived at about 3.4 Mbit/s). Step 3's security review
   is recorded in ADR 0037, with a known-vulnerability check (`cargo audit` and OSV: none found for
   the iroh, mDNS and CPace crates). It is an agent's, not an independent audit by a person. The
   internet endpoint refuses new connections after 16 that never sent message 1, and accepts 8
   offered addresses instead of 32. The measured probes still exceed the bounds that question 5's
   recommendation depends on: iroh cannot lower the 9 probes a round or keep them off non-global
   addresses, so ADR 0037 names the iroh change, and the proof judges the counts. Questions 4 to 7
   are not decided and belong to the owner. Internet use is not built.
5. **Files and diagnostics, if asked for.** p2panda-blobs is the
   candidate here. This is the only slice that needs it.

## Decisions

The owner questions this document left open were answered on #1825.
[ADR 0022](../adr/0022-attended-remote-assistance.md) records the answers in
full.

1. **Relays.** A setting with no default relay. Slice 1b is LAN-only;
   internet use and any relay choice wait for slice 4.
2. **Unattended access.** Out of scope. It changes the security model and
   needs its own ADR.
3. **Where the host UI lives.** A small standalone app first. A Settings row
   may follow
   [#367](https://github.com/tuna-os/tuna-desktop/issues/367).
4. **Helper on other desktops.** A test client only, until the host side
   works.
