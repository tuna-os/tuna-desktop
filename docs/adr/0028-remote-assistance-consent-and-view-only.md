# ADR 0028: Consent and view-only for remote assistance

- Status: Accepted. Delivery steps 1 to 3, 4a, 4b-i, 4b-ii, 5, 6a, 6b and 6c are built: the
  [host app](#as-built-step-5a) calls `Allow` on the person's press, and since
  [step 5b](#as-built-step-5b) the packages install it (shown in the app grid since step 6c). After `Allow`
  and the portal grant, the service sends the screen to the paired helper, view only. The
  helper's app, since [step 6c](#as-built-step-6c), shows them; the service itself still discards
  frames that nobody asked for. The acceptance is an agent's
  ruling on the maintainer's behalf on #1825, not an independent audit by a person. So is the
  [security review of step 3](#security-review-of-step-3). Step 2's path check does **not** see a
  helper that migrates its path ([Threats](#threats)): that limit is
  [accepted for step 4](#ruling-on-the-path-check-limit-for-step-4) too
- Date: 2026-12-25
- Owner: project
- Related: [#1825](https://github.com/tuna-os/tuna-desktop/issues/1825),
  [ADR 0022](0022-attended-remote-assistance.md),
  [ADR 0023](0023-remote-assistance-pairing-handshake.md),
  [design](../design/remote-assist.md), [capture security](../capture-security.md),
  [remote desktop](../remote-desktop.md)

This is slice 2 of the design. It decides how a paired helper gets to see the screen, and nothing
about control. LAN only, attended only and no relay stay as ADR 0022 and ADR 0023 decided them.
*(to verify)* marks what was not checked.

## What existed when this was decided

**Nothing survived a pairing.** The host sends message 6 and finishes the stream
([`host.rs`](../../crates/assisted/src/host.rs), `connection`, through `wire::finish`), returns only
a `Paired`, and `run_until` then closes the endpoint. The helper closes the connection (`run`) and
then its endpoint (`pair_until`) in [`helper.rs`](../../crates/assisted/src/helper.rs). `Paired`
holds one key, the peer's identity
([`pairing.rs`](../../crates/assist/src/pairing.rs)). The endpoint also allows one bidirectional
stream, no unidirectional stream and no datagrams
([`wire.rs`](../../crates/assisted/src/wire.rs), `builder`).

**Who is told.** [`service.rs`](../../crates/assisted/src/service.rs) records the helper's key and,
only if `ResolveKey` verifies it within 10 seconds, the Matrix ID (`verified_user`). Only the D-Bus
connection that started the invitation is told. There is no app.

## Decisions

### 1. The session keeps the authenticated connection

- A session is the pairing's own QUIC connection. There is no reconnect and no resume: a lost
  connection ends it, and a new one needs a new invitation and code. Reconnecting would need a
  second way to authenticate.
- It uses a new ALPN, `org.tunaos.assist.session/1`: the same handshake, after which neither side
  closes. Both sides keep the `Endpoint` and the `Connection` in one session object. The bidirectional
  stream is not finished after message 6 and carries control messages, framed and capped at 1 KiB as
  today. The helper's endpoint accepts one unidirectional stream, from the host, for frames. The
  host's accepts none.
- Control messages: host to helper `alive`, `viewing` and `ended`; helper to host `alive`,
  `keyframe` and `end`. There is no input, clipboard or file message. Any other message ends the
  session. So do more than 20 messages from the peer within one second.
- As built (step 1), each message is one byte in pairing's framing. A side that ends a session
  closes the connection with a code that says why, so no further message is needed for that. `end`
  and `ended` are sent only when a side chooses to stop, and are given 100 ms to arrive.
- Once claimed, the invitation is unannounced, as today, and the endpoint must refuse other
  connections.
- **It ends** when either side says so, on Stop, lock, a refused or closed portal session, a protocol
  error, a path off the local subnets, silence, or process or caller loss.
- **Silence.** iroh 1.7.0 sends a keep-alive every 5 s and gives up a path after 15 s
  (`HEARTBEAT_INTERVAL` and `PATH_MAX_IDLE_TIMEOUT` in its `socket.rs`), too slow for the
  two-second bound. From the start of the session, the prompts included, each side sends `alive`
  every 500 ms and ends the session after 1.5 s without one.
- **How long.** The host has 60 s to answer the prompts, and a session lasts at most 60 minutes.
  Both are Tuna's choices and easy to change. The invitation's 10 minutes still limits only the
  wait for a helper.

### 2. Two prompts: ours names the helper, the portal's grants the screen

The ScreenCast portal has no option for a reason or other dialog text
([interface](https://github.com/flatpak/xdg-desktop-portal/blob/main/data/org.freedesktop.portal.ScreenCast.xml)).
The GNOME dialog's heading names the requesting app by its app ID, or says "An app" without one
(`screencastwidget.c` in xdg-desktop-portal-gnome, `main` branch, not the pinned release). So it
cannot show the helper. Which app ID `tuna-assisted` gets as a systemd user service is *(to
verify)*: `G-ASSIST-CONSENT` starts it directly, not as a unit. The backend was then given an empty
app ID in each of the six cases
([what step 3 measured](#delivery-steps-one-pull-request-each)), which says nothing about the unit.

| | Our prompt, then the portal (chosen) | Change the portal backend |
|---|---|---|
| Work | One window in the host app | A fork or patch of xdg-desktop-portal-gnome, or our own ScreenCast backend and picker |
| Standard portal | Kept | Needs a private option that the frontend would have to pass through |
| Cost | Two clicks | A component of the trusted consent path to maintain ([capture security](../capture-security.md) admits the installed GNOME backend) |

- The host app asks first: "View only" or "Refuse". "View and control" is slice 3. It calls an
  `Allow` or `Refuse` method on `org.tunaos.Assist1`, accepted only from the connection that
  started the invitation.
- It shows the verified Matrix ID `@user:server`, in full, with a verified mark. "Verified" is
  what [`ResolveKey`](../../crates/identityd/src/service.rs) reports: the profile field and the
  cross-signing chain from our own verified identity. Without that it shows the whole identity key
  in hex, in groups of four, not shortened, and no mark. An unverified Matrix ID is not shown. The
  prompt waits for the lookup to finish.
- Only after Allow does `tuna-assisted` call the portal, as an ordinary client: `CreateSession`,
  `SelectSources` (one monitor, cursor embedded, `persist_mode` 0, no restore token), `Start`,
  `OpenPipeWireRemote`. Every session asks again.
- **There is no path to frames without the portal's grant.** `tuna-assisted` reads only the
  PipeWire remote the portal gave it. It is not admitted to the compositor's ScreenCast interface,
  and no executable is added to that admission. Our prompt grants nothing by itself. A native
  process of the same user can call `Allow`; it still meets the portal dialog (ADR 0010 limits).
- **View only is structural.** It is a ScreenCast session, never a RemoteDesktop one, and the
  protocol has no input message.

### 3. Media: our own frames from a portal stream, not tunnelled RDP

The design says a new media protocol needs its own decision. **This is that decision: (b)**, a
minimal frame stream over the paired connection. It replaces the design's Phase A.

| | (a) gnome-remote-desktop RDP, tunnelled | (b) Portal ScreenCast, encoded by `tuna-assisted` (chosen) |
|---|---|---|
| Portal grant | None: grd calls Mutter's interfaces directly ([remote desktop](../remote-desktop.md)), admitted by its executable, bus name and Desktop Sharing setting | Required |
| Published Marlin image | Does not ship grd | Ships `xdg-desktop-portal-gnome`, `gst-plugin-pipewire` and `gst-plugins-good` ([Containerfile](../../packaging/marlin/Containerfile)) |
| Credentials | grd's own. We would have to set them, hand them to the helper, and restore the person's | None beyond the pairing |
| Listening port | TCP 3389 by default, and the [schema](https://github.com/GNOME/gnome-remote-desktop/blob/main/src/org.gnome.desktop.remote-desktop.gschema.xml.in) has no bind address key, so it is reachable beside the tunnel *(to verify on a running grd)* | No new port |
| View only | grd's `view-only` setting, the person's own, while grd holds a grant that can inject input | No input path exists |
| Session scope | Turns on Desktop Sharing, which outlives a crash | Ends with the process |
| Helper | Needs an RDP client and a local proxy | A small decoder window |
| Cost to us | Little media code | An encoder, a framing, a viewer; no adaptive quality and no damage-based codec |

Rules for (b):

- The stream is VP8, the codec the screen recorder already uses
  ([`screencast.rs`](../../crates/shell-gtk/src/screencast.rs)): `pipewiresrc`, `videoconvert`,
  `vp8enc`, then an app sink. No new codec is written.
- On the wire: a four-byte length, then one encoded frame, at most 4 MiB. The viewer refuses a
  longer one, and frames over 7680×4320, before it allocates for them.
- A slow link drops raw frames before encoding. At most one encoded frame waits to be sent.
- Step 4a has no decoder, so it does not check the 7680×4320 limit. The step that adds the viewer's
  decoder (step 6b) must.
- Nothing is written to disk. The viewer offers no recording, but it cannot stop a helper from
  recording their own screen.
- **New dependencies**, to add in the step that uses them: the `gstreamer` and `gstreamer-app`
  Rust crates (none was in the workspace then), with GStreamer development headers to build. At run
  time, GStreamer with `videoconvert`, `vp8enc`, `vp8dec` and `pipewiresrc`. The packages that
  install `tuna-assisted` must require these; Arch then listed the two plugin packages as optional
  ([PKGBUILD](../../packaging/arch/PKGBUILD)). The Fedora, Debian and nixpkgs package names are
  *(to verify)*. An in-process pipeline is chosen over a `gst-launch` child so that no encoder can
  outlive the service.
- How `vp8enc` performs at desktop resolutions, live, is *(to verify)*. If it is not usable, VA-API
  or another codec is a change to this record.

### 4. Withdrawal within two seconds

On every ending, the host closes the portal session, stops the pipeline and resets the frame
stream, which discards unsent data. It does not drain.

| Event | What withdraws the stream |
|---|---|
| Lock | The compositor revokes the grant and removes the node ([capture security](../capture-security.md)). `tuna-assisted` sees the session `Closed` and ends. It also follows the lock state from the claim on ([below](#the-lock-state)), so a lock before the grant ends it too |
| Stop (orange "Stop Screen Sharing") | The same revocation; a ScreenCast portal grant is published to the indicator. Works even if `tuna-assisted` hangs |
| Disconnect, either side's choice | The `end` or `ended` message, or the connection closing |
| Silent network loss | The 1.5 s limit above |
| `tuna-assisted` dies on the host | It leaves the session bus, the frontend closes its portal session and the node goes, as the portal-security lane proves for a client that disconnects |
| Host app dies or leaves the bus | The service already ends an invitation with its caller; the same ends a session |
| Helper's viewer or service dies | The viewer leaving its bus closes the connection; a dead service falls to the 1.5 s limit |
| Portal backend or compositor lost | The existing revocation |

The indicator while the shell restarts is *(to verify)*. Frames already delivered stay in the
helper's memory; the viewer clears its picture when the session ends.

### The lock state

The lock is the compositor's. What this desktop publishes about it:

- **`org.gnome.ScreenSaver`** on the session bus (`GetActive`, `ActiveChanged`), served by the shell
  ([`screensaver.rs`](../../crates/shell-common/src/screensaver.rs)). This is what `tuna-assisted`
  reads. It turns active only once the lock screen is shown, after the curtain has landed, so it
  trails the compositor's lock. In that interval the compositor has already revoked every capture
  grant and admits no new one.
- **logind's `LockedHint`**, set by the compositor
  ([`logind_session.rs`](../../crates/compositor/src/logind_session.rs)) only in a hardware
  session. It is not used.

`tuna-assisted` asks for the screen only while `GetActive` answers and says false; the call does not
start a screen saver. Until `Allow`, a state that cannot be read (no screen saver yet, no answer,
or a restarted shell) does not end the session: it is tried again every 200 ms, so a lock is seen
once the screen saver is back. A screen saver that cannot be read ends the session when the screen
would be asked for (`no-lock-state`), and so does losing it after that.

### As built (step 3)

[`portal.rs`](../../crates/assisted/src/portal.rs). Each host session asks on a bus connection of
its own. Ending it closes the pending request and the portal session, then that connection: the
portal drops what a client that left the bus asked for, so a late reply cannot leave a grant. A
cancelled or failed request, the session's `Closed`, and the portal frontend leaving the bus end
the session (`portal`). `OpenPipeWireRemote` was added by step 4b-ii.

### As built (step 4a)

[`frames.rs`](../../crates/assisted/src/frames.rs): the frame stream alone, fed with bytes. At this step
the service sent no frame and no `viewing`; [step 4b-ii](#as-built-step-4b-ii) added both.

- A host's `Session` gives a `FrameSender`. Its source takes the one waiting place (`reserve`)
  before it encodes, and drops the raw frame when there is none. One more frame may be in the
  middle of being written.
- Every endpoint's QUIC send window is 64 KiB, so a slow link holds up the writer. The default
  would have buffered megabytes of frames. What this does to throughput on a real link is
  *(to verify)*.
- A receiver that stops reading holds up the host once its stream window is full. Frames up to
  that window have then left the host and wait at the helper.
- The helper's session allows the host's one unidirectional stream; no endpoint allows one before
  that, and the host never does. The helper holds at most one received frame that was not taken,
  and another being read. It gives out none after the session ends.
- No frame is written before the path check has passed once.
- On every ending the host's unsent frame data is discarded: it resets the stream before it says
  goodbye or closes the connection, and a dropped `Session` closes the connection at once.

### As built (step 4b-i)

[`encoder.rs`](../../crates/assisted/src/encoder.rs): the encoder alone, fed with a source the
caller gives. At this step nothing gave it one outside tests, which use test pictures: nothing
captured the screen, and the service sent no frame and no `viewing`.
[Step 4b-ii](#as-built-step-4b-ii) gives it the portal's stream.

- The pipeline is the source, `videoconvert`, `vp8enc` (`deadline` 1, no look-ahead, constant
  4 Mbit/s) and an app sink that feeds the `FrameSender`, in process. The bit rate and speed
  settings are first choices; how they do at desktop resolutions is still *(to verify)*.
- A probe before `videoconvert` takes the frame's place and drops the raw frame when there is
  none.
- An encoded frame over 4 MiB is not sent. A keyframe is asked for, and nothing is sent until one
  fits.
- A source over 7680×4320 is refused, also if it grows while running: none of its larger frames
  is encoded.
- The end of the session, of the source, a pipeline error, or dropping the encoder sets the
  pipeline to Null.
- A helper's `keyframe` message does not reach the encoder yet.

### As built (step 4b-ii)

- After `Start`, [`portal.rs`](../../crates/assisted/src/portal.rs) accepts exactly one stream,
  refuses one whose `source_type` is not a monitor, and calls `OpenPipeWireRemote`. Anything else
  ends the session (`portal`).
- The source is `pipewiresrc` with that descriptor and node. It is never left to connect to the
  default PipeWire daemon. The service owns the descriptor and closes it after the pipeline.
- [`service.rs`](../../crates/assisted/src/service.rs) sends `viewing` once the encoder has
  started. Frames go through the session's `FrameSender`, so none is written before the path check
  has passed.
- A missing element ends the session with `no-video`, a failed pipeline with `video`. A stream the
  portal takes away breaks the pipeline too, so the portal or the lock is given 500 ms to say why
  first.
- The helper's service takes the frames and discards them: there is no viewer (step 6).
- The packages require the PipeWire GStreamer plugin.
- The encoder drops a raw frame when the link is busy. If the screen then stays still, the helper
  keeps the older picture until it changes. Step 6 is to decide whether that needs a resend.
- A helper's `keyframe` message still does not reach the encoder.
- `G-ASSIST-VIEW` is the real-portal gate. It is skipped on pull requests. It ran and **failed** in
  [run 51936931350](https://github.com/tuna-os/tuna-desktop/actions/runs/51936931350) on commit
  `a69c700f3`: the screen was granted and the helper had a frame, but no picture that passed (the
  monitor's size, with the magenta window) came before the wait ended (#3394). The cause is not
  known. The gate now reports the frames and what was decoded of them, and keeps the last picture.
  [Run 51964054803](https://github.com/tuna-os/tuna-desktop/actions/runs/51964054803) then showed the
  cause: `viewing True`, 638 frames, the last 0.01 s old, the last picture 1280x800 with 18/1000
  magenta. The stream was fine. The stage script started `Portal Proof` and `Assist View`, both
  640x420, and the compositor cascades a second window 50 px down and right of the first, so
  `Portal Proof` covered all of `Assist View` but a strip (`picture-indicator.ppm` shows it). The
  stage script now starts `Assist View` alone, which fills about 260/1000 of the monitor against
  the 50/1000 the gate needs. `G-ASSIST-VIEW` then **passed**
  in [run 51982194428](https://github.com/tuna-os/tuna-desktop/actions/runs/51982194428) on `main`, commit `4ff5e4895`, which includes that one-window fix: the `package-proofs`
  step "Test packaged compositor with actual GNOME 51 portal consent" ran the `assist-consent`
  stage and succeeded (#3394).

## Threats

| Attacker | Guarantee | Not covered |
|---|---|---|
| Malicious helper holding the code | Sees nothing before both prompts; sends no input; can only ask for a keyframe, stay or leave | Recording what is shown; talking the person into it |
| Helper posing as someone else | Only a verified Matrix ID gets the mark | A person who accepts an unknown fingerprint; a look-alike Matrix ID |
| Helper flooding the host | Control messages capped at 1 KiB and rate limited, one helper per invitation | Ending the invitation or session (denial of help) |
| Malicious host | Only the chosen host, proved by the code; the viewer takes capped video and two messages, and runs nothing | A bug in the VP8 decoder; a misleading picture |
| LAN attacker without the code | As ADR 0023: QUIC is authenticated to both endpoint keys and encrypted | Blocking or delaying traffic; seeing that traffic flows |
| Off-subnet leak | The session ends if a path opened or selected has an address off the local subnets | A migrated path: see below |

**The connection now lives longer, and ADR 0023's ruling did not cover that.** NAT traversal cannot
be switched off, and replies to a routed or spoofed source address are not held to the subnet
([limits of step 3a](0023-remote-assistance-pairing-handshake.md#limits-of-step-3a)). That ruling
measured probes before the code is proved, at most 10 s. A paired peer can now name addresses, or
move its path, for the whole session (at most 60 minutes).

**What step 2's check does.** Each side gives its session the subnets its endpoint is bound on.
Nothing is written until the connection has a path and every open path's remote address is in one
of them; after that, any open path outside them, selected or not, ends the session (`off-subnet`).
It does not poll: `Connection::paths_stream` in iroh 1.7.0 wakes it when a path opens, closes or is
selected.

- **Delay.** The session closes when its task next runs after iroh records the change. This was not
  measured. iroh selects the path before that task runs, so what was already queued can leave on it
  first. In step 2 that is one-byte control messages and QUIC's own frames. How many datagrams that
  is, is *(to verify)*.
- **Not covered: connection migration, on the host.** iroh records a path's remote address when the
  path opens (`path_watcher.rs`). When a peer with the same path starts to send from another
  address, noq (`server_config.migration`, on by default; iroh 1.7.0's `ServerConfigBuilder` has no
  way to turn it off) moves the path without any iroh event, and `Connection::paths` keeps the old
  address. The test `a_migrated_path_is_not_seen_by_the_path_check` shows it over loopback: a
  forwarder moves the helper's datagrams to an address outside the host's subnet, the host goes on
  sending there, and neither side ends the session. A datagram with a source address is sent from
  that socket wherever it goes, so with a real off-subnet address the kernel would route it (from
  the source, not tested). The helper's side does not accept a server's migration after the
  handshake (`peer_may_migrate` in noq-proto 1.7.0; from the source, not tested).
- **So** a paired, hostile helper (or whoever can rewrite its datagrams on the way) can have the
  host send the session's traffic off the local network for as long as the session lasts, up to 60
  minutes, and this check will not notice. Since
  step 4b-ii that traffic includes the screen. A helper can also forward what it receives by any
  other means, which no check here can stop.
- **Also not covered:** replies to a datagram with a routed or spoofed source address, as in ADR
  0023; IPv6, which no test reaches; and probes of addresses on the local subnets.

**Ruling of the security review of step 2** (the automated review of pull request
[#3255](https://github.com/tuna-os/tuna-desktop/pull/3255), not an audit by a person): the gap is
**accepted for step 2 only**, because the traffic is `alive` messages and QUIC's own frames. It is
**not accepted for step 4**, where the traffic would be the screen: step 4 must close it or bring a
new decision. Closing it needs iroh to report a
migration or to let a server refuse it, or another way to hold the socket to the subnet; none was
established here.

### Ruling on the path check limit for step 4

This is the new decision that the ruling above asks for. It was made on 2026-12-26 by Claude, the
decider acting under the maintainer's delegation on #1825; it is not an independent audit by a
person. The limit is **accepted for step 4 (4a and 4b)**, for attended, view-only use paired on the
LAN, because:

- Frames travel only inside the QUIC connection authenticated to the paired helper's endpoint, so
  another address that gets the datagrams cannot read them.
- A paired hostile helper already receives the screen and can forward it by other means.
- Whoever can rewrite datagrams on the path can already copy or block them.

**What remains:** encrypted screen traffic can leave the local network without the check noticing,
for up to the session's lifetime. So "LAN only" is not a guarantee against a hostile paired peer,
and no user-facing text may claim it is. The acceptance does not cover internet pairing, relays,
unattended access or control (slice 3). The off-subnet check stays, and so does the test
`a_migrated_path_is_not_seen_by_the_path_check`.

## Delivery steps: one pull request each

| Step | Content | Tests | Gate and lane | Security review |
|---|---|---|---|---|
| 1 | A live session in `crates/assisted`: the new ALPN, both sides keep the connection, control messages, silence limit and lifetime. Not wired into the service | Over loopback: both sides stay connected after pairing; each end reason reaches the other side; silence ends it within two seconds; an unknown or over-long message ends it; a second helper is refused | `G-ASSIST-SESSION`, `desktop-proofs` | Yes |
| 2 (built) | `org.tunaos.Assist1` holds the session: `Allow`, `Refuse`, `End`, the answer timeout, and the path check. No capture | Private bus: only the owner may answer; caller loss and timeout end it. Network proof: a cut link ends both sides within two seconds, and a session sends nothing off the subnet | `G-ASSIST-SERVICE-SESSION` and `G-ASSIST-NET-SESSION`, `desktop-proofs` | Yes |
| 3 (built) | The portal ScreenCast request after `Allow`, and its teardown. The node is not read | Real portal: no portal call before `Allow`; Cancel gives no node; Stop, lock, caller loss and a killed service each remove the node within two seconds | `G-ASSIST-CONSENT`, `portal-security` | Yes |
| 4a (built) | The frame stream, fed with bytes. No capture, encoder or new dependency | Over loopback: a frame arrives intact; an over-long one ends the session; a stalled receiver does not grow the queue; no frame arrives after an ending; control messages still pass | `G-ASSIST-FRAMES`, `desktop-proofs` | Yes |
| 4b-i (built) | The encoder, sending to a test receiver; the package dependencies. No capture | Over loopback: a frame decodes to the test picture; a stalled receiver drops raw frames; no frame after the session ends; an oversize source is refused; the install checks | `G-ASSIST-ENCODE`, `desktop-proofs`; `G-ASSIST-INSTALL` | Yes |
| 4b-ii (built) | `OpenPipeWireRemote`, the portal node, the service sending frames and `viewing`; the `pipewiresrc` plugin requirement | No frame before the grant; a decoded frame of the screen arrives; no frame two seconds after each ending | `G-ASSIST-VIEW`, `portal-security` | Yes |
| 5a (built) | The host app: invite, the consent prompt with the name or fingerprint, end. Installed by nothing until 5b | State logic, a stand-in `org.tunaos.Assist1` on a private bus, widgets under X11 | `G-ASSIST-HOST-APP-LOGIC`, `desktop-proofs` | Yes, the prompt |
| 5b (built) | The app installed by the packages, with its `.desktop` file | Accessibility-driven journey with a verified and an unverified helper | `G-ASSIST-HOST-APP`, `gtk-shell` | Yes, the prompt |
| 6a (built) | `OpenFrames` on `org.tunaos.Assist1`: the helper's caller takes the received frames on a pipe. Nothing decodes them | Private bus: frames arrive intact from the first; only the browsing caller, once; a stalled reader delays no ending; every ending closes the pipe | `G-ASSIST-FRAMES-HANDOFF`, `desktop-proofs` | Yes |
| 6b (built) | A bounded VP8 decoder that enforces 7680×4320 and 4 MiB | Good frames decode; bad and over-size ones are refused | `G-ASSIST-DECODE`, `desktop-proofs` | Yes, the frame parser |
| 6c (built) | The helper's UI and viewer in `crates/assist-app`; removes `NoDisplay=true` from the app's desktop file | Journey to a decoded picture; the picture clears at the end | `G-ASSIST-VIEWER`, `gtk-shell` | Yes |

As built (step 2), both sides of the service pair on the session ALPN and keep the session.
At step 2
`Allow` only recorded the answer: it sent no `viewing`, as there were no frames. Since
[step 3](#as-built-step-3) it leads to the portal request, and since
[step 4b-ii](#as-built-step-4b-ii) the grant leads to `viewing` and frames. The 60 s run from
the claim; the Matrix ID lookup does not extend them, and `Allow` is refused until the pairing has
been reported. A session that ends first cuts that lookup short, and the pairing is reported with
no Matrix ID. The helper's session lives in its search, so `StopBrowsing` ends it too. The owning
caller is told how it ended by the `SessionEnded` signal
([`service.rs`](../../crates/assisted/src/service.rs) documents the interface). The network proof
cuts the helper's link: both built sides ended the session 1.50 s later in one local run.

**What step 3 measured.** The cargo tests use a private bus with stand-ins for the portal and the
screen saver: they show what is asked, with which options, and what is closed, not what the real
portal does. `G-ASSIST-CONSENT` ([proof](../../scripts/lib/tuna-assist-consent-proof.py)) runs the
packaged service against the installed GNOME portal and checks Cancel, Stop Screen Sharing, `End`,
caller loss, a killed service and a lock. Step 4b-ii changed this gate; what follows is of its
step 3 version. The changed gate has not passed: it failed in
[run 51936931350](https://github.com/tuna-os/tuna-desktop/actions/runs/51936931350).

It passed in [run 51874372973](https://github.com/tuna-os/tuna-desktop/actions/runs/51874372973),
dispatched on commit `1db611594`, with xdg-desktop-portal 1.22.2, xdg-desktop-portal-gnome 51.0,
PipeWire 1.6.12 and WirePlumber 0.5.19. No portal call was made and no node existed before `Allow`,
Cancel gave no node, and the PipeWire remote was never opened. The node was removed after:

| Ending | Node removed after |
|---|---|
| Stop Screen Sharing | 0.26 s |
| `End` | 0.02 s |
| Caller loss | 0.02 s |
| Killed service | 0.02 s |
| Lock | 0.09 s |

In the lock case the session ended with the reason `portal`, not `locked`. The backend was given an
empty app ID (`""`) in all six cases, so the dialog names no app. The app ID for the systemd unit is
still unverified, because the gate starts the service directly. It does not exercise `Refuse`, the
answer timeout or a lock before `Allow`; the cargo tests do. The proof lanes are skipped on pull
requests ([CI runners](../ci-runners.md)).

#### Security review of step 3

Reviewed on 2026-12-26 by Claude, as the decider acting under the maintainer's delegation; not an
independent audit by a person. Scope read: [`portal.rs`](../../crates/assisted/src/portal.rs), the
[`service.rs`](../../crates/assisted/src/service.rs) changes, and the workflow, container and
proof-script changes. There is no finding that needs a code change before merge. The step 2
path-migration limit is unchanged. It blocked step 4 until the
[later ruling](#ruling-on-the-path-check-limit-for-step-4). This review does not cover step 4.

#### Security review of step 4a

Reviewed on 2026-12-26 by Claude, as the decider acting under the maintainer's delegation; not an
independent audit by a person. Scope read: [`frames.rs`](../../crates/assisted/src/frames.rs), the
non-test changes to [`session.rs`](../../crates/assisted/src/session.rs), and
[`wire.rs`](../../crates/assisted/src/wire.rs). The length is checked before allocation, the queue
is bounded, the frame stream is reset on ending, and only a session's helper accepts a
unidirectional stream. No finding needs a code change. This review does not cover step 4b.

Steps 1 to 4b-i send no screen content; step 4b-ii does. Each step also adds its rows to
[P-EX-ASSIST](../parity/P-EX-ASSIST.md) and its assertions to `ci.yml`.

## As built (step 5a)

[`crates/assist-app`](../../crates/assist-app/src/lib.rs) is a GTK4/libadwaita window that talks
only to `org.tunaos.Assist1`, on one connection. It invites, shows the code and label with Cancel,
shows the prompt once `paired` is reported, and ends the session. `Allow` comes only from a press of
View only; Enter and the initial focus are on Refuse, Escape refuses, and closing the window calls
nothing. A verified Matrix ID with any character outside printable ASCII is not drawn, because it
could read as another ID: the prompt shows the key with no mark. No hyphen is inserted where the ID,
key or code wraps. If the app loses the session bus, it shows that the window no longer works and
offers no button. Signals name no invitation, so the client reads replies and signals in the order the bus
sent them and takes no signal while a `StartInvitation` reply is awaited. The host gets no signal
when the screen starts to be sent, so the session screen does not say that the helper is viewing.

`G-ASSIST-HOST-APP-LOGIC` runs its cargo tests against a stand-in service. It is not a journey
against the real service. Step 5b installs the app and adds `G-ASSIST-HOST-APP`.

#### Security review of the step 5a prompt

Reviewed on 2026-12-26 by Claude, as the decider acting under the maintainer's delegation, not an
independent audit by a person. Scope read: [`ui.rs`](../../crates/assist-app/src/ui.rs),
[`model.rs`](../../crates/assist-app/src/model.rs),
[`client.rs`](../../crates/assist-app/src/client.rs) and
[`main.rs`](../../crates/assist-app/src/main.rs). `Allow` comes only from a View only press, signals
are taken only from the service that answered the invitation, and the code is not logged. One
hardening item, the delay on View only, is added in step 5b. The review does not cover the step 5b
changes.

## As built (step 5b)

The Arch package, the Fedora RPM and the `.deb` install `/usr/bin/tuna-assist-app` and
`org.tunaos.AssistApp.desktop`. The desktop file had `NoDisplay=true`: there was no viewer yet, so
the app must not appear in the app grid. Step 6c removed that line and the requirement for it in
[`check-assist-install`](../../scripts/check-assist-install), which now fails on a desktop file that
hides the app.

The helper decides when the prompt appears, so View only is insensitive until one second after the
prompt is first drawn: a click aimed at what was on the screen before does not allow. Refuse stays
active and focused throughout.

`G-ASSIST-HOST-APP` ([proof](../../scripts/tuna-assist-host-app-proof), `gtk-shell`) starts the
built app on X11 and drives it through AT-SPI by its accessible names, with a verified and an
unverified helper. The service is a stand-in `org.tunaos.Assist1`, so the journey does not prove the
app against the real `tuna-assisted` (`G-ASSIST-APPS-JOINED` since runs it that way). `G-ASSIST-VIEW` passed in [run 51982194428](https://github.com/tuna-os/tuna-desktop/actions/runs/51982194428) on `main` (commit `4ff5e4895`), after its last failure, a window covering the picture, was fixed in the stage script (#3394).

## As built (step 6a)

Step 6 was too large for one change, so it is split into 6a (frame handoff), 6b (decoder) and 6c
(UI and viewer). Claude, the decider acting under the maintainer's delegation on #1825, ruled so;
it is not an independent audit by a person.

The helper's caller calls `OpenFrames` while it browses, before `Pair`, and gets the read end of a
pipe. The service writes each frame of the next session to it, as a four-byte big-endian length and
then the frame ([`service.rs`](../../crates/assisted/src/service.rs) documents the call). It queues
nothing beyond what `FrameReceiver` holds and the one frame being written. A stalled reader holds up
only the host's frames. Every ending closes the write end, so the last frame may be cut short and
the reader must treat that as the end. Without `OpenFrames`, or once the read end is closed, the
frames are discarded. The service writes none to disk and logs none. The frames are the peer's
bytes, not checked beyond their length: 6b's decoder must treat them as hostile.

`G-ASSIST-FRAMES-HANDOFF` tests this on a private bus with stand-ins. Step 6a needs a security
review before it merges.

## As built (step 6b)

[`decoder.rs`](../../crates/assist-app/src/decoder.rs) in the host app's crate takes the pipe of
[step 6a](#as-built-step-6a). Nothing calls it: the app does not call `OpenFrames` and shows no
picture until 6c.

- A thread reads one frame at a time. A length of zero or over 4 MiB is refused before anything is
  allocated. A pipe that ends, also inside a frame, is a normal end.
- The VP8 frame header (RFC 6386) is checked before `vp8dec` sees the frame. Every keyframe needs
  the start code and a size from 1×1 to 7680×4320; the first frame must be a keyframe.
- The first refusal, or the first frame `vp8dec` cannot decode, ends the decoder for good.
- At most one frame waits to be decoded, and until it is taken the reader is held up. At most one
  decoded picture waits, and a newer one replaces it. Pictures are RGBA, `width * 4` bytes a row.
- A read cannot be interrupted, so after a drop or a refusal the thread keeps the pipe until the
  read under way returns.

`G-ASSIST-DECODE` tests this with frames `vp8enc` makes of test pictures. The frame parser needs a
security review before it merges. On 2026-12-26 Claude reviewed that frame parser under the
maintainer's delegation, and found nothing that needed a code change.

## As built (step 6c)

The helper's side of [`crates/assist-app`](../../crates/assist-app). The Start and Over screens
have a "Help someone" button beside "Invite a helper"; the host flow, its widget names, the delay on
View only and the gates `G-ASSIST-HOST-APP` and `G-ASSIST-HOST-APP-LOGIC` are as before.

- One connection calls `StartBrowsing` (the service's owner is taken from its reply), `OpenFrames`
  and then `ListHosts`, and follows `HostsChanged`. The hosts are listed by label. A contested host
  has a warning. No host is chosen for the person, and Connect needs a chosen host and a code.
- The code is a `Zeroizing` string that no `Debug` output or log shows. `Pair` is called only after
  `OpenFrames`. `SessionEnded` with the side `helper` is watched before and after `Pair`: a session
  that ended before `Pair` returned is never shown.
- After `Pair` the host is shown as in step 5, and `Decoder::start` reads the pipe. Each picture is
  made into a `gdk::MemoryTexture` (`R8g8b8a8`) in a `gtk4::Picture` with `ContentFit::Contain`,
  and the main thread does not wait on the decoder. The picture's accessible description says
  whether there is one.
- End, Cancel, a refused frame, the end of the pipe and a lost service clear the picture, drop the
  decoder and say in plain words what happened. A search the app started is stopped with
  `StopBrowsing`.
- The desktop file no longer has `NoDisplay=true`.

`G-ASSIST-VIEWER-LOGIC` (`desktop-proofs`) tests the state logic, the client against a stand-in
service that sends `vp8enc` frames over a real pipe, and the widgets under X11. `G-ASSIST-VIEWER`
(`gtk-shell`) drives the built app through AT-SPI against such a stand-in: the contested warning, a
picture, and no picture after the session ends. Both use a stand-in service, so neither proves the
app against the real `tuna-assisted`; `G-ASSIST-APPS-JOINED` since does, from invitation to End.
The code that handles the pipe, the frames and the code of
the pairing needs a security review before it merges.

## Consequences

- We own a small media path: its limits, its quality and its decoder exposure.
- The helper needs our viewer. An RDP client will not work.
- Slice 3 adds input through a RemoteDesktop session and a second consent. Slice 4 must revisit
  the codec, the bitrate and the silence limit for internet links.
- gnome-remote-desktop and Settings' Desktop Sharing are not touched.
