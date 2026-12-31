# ADR 0030: Control for remote assistance

- Status: Accepted (delivery steps 1 to 3, 4a, 4b-i and 4b-ii built), for LAN-only, attended use. The
  acceptance is an agent's ruling on the maintainer's behalf on #1825, not an independent audit by a
  person. So are the [security review of step 1](#security-review-of-step-1) and the
  [security review of step 2a](#security-review-of-step-2a) and the
  [security review of step 2b](#security-review-of-step-2b) and the
  [security review of step 3](#security-review-of-step-3) and the
  [security review of step 4a](#security-review-of-step-4a) and the
  [security review of step 4b-i](#security-review-of-step-4b-i) and the
  [security review of step 4b-ii](#security-review-of-step-4b-ii). Step 3's gate has passed in CI
  ([as built](#as-built-step-3)), and each step that handles input needs a security review of its code before it merges
- Date: 2026-12-26
- Owner: project
- Related: [#1825](https://github.com/tuna-os/tuna-desktop/issues/1825),
  [ADR 0022](0022-attended-remote-assistance.md),
  [ADR 0023](0023-remote-assistance-pairing-handshake.md),
  [ADR 0028](0028-remote-assistance-consent-and-view-only.md),
  [design](../design/remote-assist.md#delivery-slices), [capture security](../capture-security.md),
  [remote desktop](../remote-desktop.md)

This is slice 3 of the design: a paired helper that already sees the screen (ADR 0028) can also
press keys and move the pointer, after a second consent. LAN only, attended only and no relay stay
as ADR 0022, 0023 and 0028 decided them. Internet use (slice 4) needs a separate owner decision and
is not part of this. Clipboard, file transfer and unattended access are not part of this either.
*(to verify)* marks what was not checked.

## What exists

This is the state when the ADR was written. The [as built](#as-built-step-1) sections say what has
changed since.

- The session is one authenticated QUIC connection on the ALPN `org.tunaos.assist.session/1`
  ([`session.rs`](../../crates/assisted/src/session.rs)). Its control messages, on one bidirectional
  stream, are `alive`, `viewing` and `ended` from the host, and `alive`, `keyframe` and `end` from
  the helper. Frames go on one unidirectional stream from the host to the helper. The host's
  endpoint accepts no unidirectional stream. There is no input message. Any other message ends the
  session, as does a flood of more than 20 control messages a second (`MAX_PER_SECOND`).
- After `Allow`, the service asks the ScreenCast portal for one monitor as an ordinary client
  ([`portal.rs`](../../crates/assisted/src/portal.rs)), in a standalone ScreenCast session, and
  withdraws it on every ending, a lock included. It asks the RemoteDesktop portal for nothing. It
  reads only the stream's node and `source_type` from the portal's reply.
- The helper's app shows the frames and sends nothing back but the commands of the session
  ([`crates/assist-app`](../../crates/assist-app)).
- The compositor serves mutter's `org.gnome.Mutter.RemoteDesktop`
  ([remote desktop](../remote-desktop.md), [capture security](../capture-security.md)). It binds key
  and pointer input to the caller that made the grant, ends every grant on lock, publishes each
  started grant to the shell, and shows the orange "Stop Screen Sharing" button. A ScreenCast session
  can be linked to a RemoteDesktop session only before `RemoteDesktop.Start`, and then shares its
  revocation flag: closing the RemoteDesktop session stops the linked stream too.
- That the GNOME 51 portal's `org.freedesktop.portal.RemoteDesktop` works against this compositor
  **with a linked ScreenCast stream** is proven: `R-REMOTE-PORTAL`
  (`tests/remote-desktop-reference/run.sh`, driven by `scripts/lib/tuna-portal-remote-client.py`)
  covers `CreateSession`, `SelectDevices`, `SelectSources`, `Start`, `OpenPipeWireRemote` and
  `ConnectToEIS`, with libei delivery to a GTK client, and revocation on Close, disconnect and lock.
  That proof does not use a RemoteDesktop session without a linked stream (decision 1).
- Input reaches the compositor's seat the same way whoever sent it. `RemoteInput` becomes a
  `ManagerInput` in [`runtime.rs`](../../crates/compositor/src/runtime.rs) and takes the path of
  physical input whenever the session is unlocked. The shell's prompts do not refuse it.

## Decisions

### 1. Input goes through a RemoteDesktop portal session of its own, beside the view

- The view stays as ADR 0028 built it: a standalone ScreenCast session, opened at `Allow`. This ADR
  does not change it. View-only stays structural: until the second consent the service has no
  RemoteDesktop session, no libei sender and nothing that could carry input.
- After the second consent (decision 2) the service asks the portal's RemoteDesktop for a second
  session, on its own bus connection: `CreateSession`, `SelectDevices` for the keyboard and the
  pointer (`persist_mode` 0, no restore token), `Start`, `ConnectToEIS`. It does **not** call the
  ScreenCast portal's `SelectSources` on it, so it is not linked to the view. The portal's own
  dialog then asks the person once more, for input. It does not ask for the clipboard, and the
  service never calls `SelectionRead` or `SetSelection`. The service does not use `Notify*` calls
  and opens no other input path. No uinput device and no new compositor interface are added.
- Why not one linked session. A started standalone ScreenCast session cannot be linked afterwards,
  because linking needs `SelectSources` on the RemoteDesktop session before its `Start`. A linked
  stream ends with its RemoteDesktop session. So a linked design either opens RemoteDesktop at
  `Allow`, which breaks view-only, or replaces the view at each change.

  | | Separate session (chosen) | Linked, opened at `Allow` | Linked, replaced at each change |
  |---|---|---|---|
  | View-only is structural | Yes | No | Yes |
  | **Stop control** keeps the view | Yes | No: the stream ends with the session | No: a new view session and a new monitor picker |
  | Prompts to grant control | One for input | None at the time | A monitor picker again, plus input |
  | Cost | Two compositor grants. The service, not the compositor, keeps the pointer on the shared monitor | Control is on from the start | The picture drops at each change |

- **The shared monitor.** The pointer is confined by the service. A session without a linked stream
  has no `mapping-id` on its stream: the compositor sets it only for a linked one
  (`mapping_id` in [`mutter.rs`](../../crates/compositor/src/mutter.rs)), so the service cannot match
  the monitor by it. It reads the stream's `position` and `size` from the ScreenCast `Start` reply
  ([step 2b](#as-built-step-2b)'s gate measured them), and sends an absolute
  position only inside the EIS pointer region with that position and size. The compositor creates
  each region with a `mapping-id` of `tuna-monitor-<connector>` for every output, linked or not
  (`replace_device` in [`remote_eis.rs`](../../crates/compositor/src/mutter/remote_eis.rs), see
  [remote desktop](../remote-desktop.md)), but it places the regions relative to the layout's
  origin, so the service converts the stream's layout position to that origin before it compares
  ([step 3](#as-built-step-3) reads the origin from `org.gnome.Mutter.DisplayConfig`). A session
  without a linked stream does not give the compositor a stream to map to, so the compositor does
  not enforce the confinement. From the compositor's source, the absolute pointer device of such a
  session carries the regions of every output; `G-ASSIST-CONTROL` checks it.
- **Grants and revocation.** The compositor then publishes two started grants, and the shell's Stop
  Screen Sharing button revokes both. A lock ends both. Each is bounded as
  [capture security](../capture-security.md) already proves for a linked session. That the same
  holds for a RemoteDesktop session without a stream is *(to verify)* and is what
  [step 2b](#as-built-step-2b)'s real gate measures.

### 2. A second consent, for control, on the host

- Viewing and control are two consents. `Allow` as ADR 0028 defined it grants viewing only. The
  host's app shows a second prompt, **only when the helper asks for control**, that names the helper
  the same way as the first (the Matrix ID if `ResolveKey` verified it, else the whole fingerprint)
  and says that the helper will be able to type and click as the person. Its buttons are "Refuse"
  and "Allow control".
- The prompt keeps the click protection of ADR 0028's prompt: Enter and the first focus are on
  Refuse, Escape refuses, closing the window presses nothing, and "Allow control" is insensitive
  until a second after the prompt is drawn. Only a press of "Allow control" reaches the service.
- Control is not requested at pairing. The helper asks over the session with `control-request`, once
  the view is up. The host answers `control-granted` or `control-refused`. "Allow control" is a call
  to `AnswerControl`, accepted only from the connection that started the invitation, like `Allow`.
  No answer after 60 seconds, a refusal by the portal's dialog, or a request before `viewing` is a
  refusal. A refusal leaves the view running. A request within 10 seconds of the previous answer is
  refused without a prompt.
- The service sends `control-granted` only after the RemoteDesktop session is started and
  `ConnectToEIS` has given it the sender (step 3), not on the press alone.
- Control is per session and never remembered. A new session starts view-only.
- **Back to view-only, without a new pairing and without ending the view.** Any of these closes
  the RemoteDesktop portal session and nothing else, and sends `control-ended`: the
  **Stop control** button of the host's app, `StopControl` on `org.tunaos.Assist1`, `control-stop`
  from the helper, a sustained input overrun (decision 3), and the portal closing that session by
  itself. The ScreenCast session is untouched. The helper may then ask again.
- Ending the session ends both, as every ending of ADR 0028 does (Stop Screen Sharing, lock,
  `End`, silence, a path off the subnets, process or caller loss), because the loss of the view's
  grant already ends the session.
- The host's app shows a persistent line, "The helper can control this computer", while control is
  on. The desktop's orange "Stop Screen Sharing" button is already shown for the view and does not
  change when control starts (`remote_access.rs` in `crates/shell-gtk`), so it does not tell the
  two apart. Changing the shell is not part of this ADR. The app has one window and exits when it
  is closed. Its bus connection then drops, which ends the service's caller and with it control and
  the view, as ADR 0028 decided for the view.

### 3. The protocol, the input messages and the bounds

**Control stream.** It keeps the 20 messages a second cap, which ends the session. These messages
are added, one byte each, as the existing ones are:

| Direction | Messages |
|---|---|
| Helper to host | `control-request`, `control-stop` |
| Host to helper | `control-granted`, `control-refused`, `control-ended` |

- `control-request` while one is waiting or control is on ends the session as a protocol error.
  The helper's app never sends it. After `control-refused` or `control-ended` it is allowed again.
- `control-stop` while control is off is ignored: it can cross `control-ended`.
- A host-only message from the helper, a helper-only message from the host, or any other kind ends
  the session, as ADR 0028 decided for unknown ones.

**Input stream.** Input does not use the control stream, so that its rate does not meet the 20 a
second cap.

- After `control-granted` the helper opens one unidirectional stream to the host, for input. Today
  the host accepts none. It raises that limit by one at each grant, and stops reading and resets
  the stream at `control-ended`. A stream opened while control is off ends the session. Input still
  in flight after `control-ended` is discarded and is not an error.
- The messages are `key`, `button`, `motion` and `scroll`, length-prefixed as the others, at most
  16 bytes. `key` carries a Linux evdev key code and press or release; `button` a pointer button
  code and press or release; `motion` an absolute position as two 16-bit fractions of the one
  shared monitor, so the helper never needs the host's pixel size; `scroll` two small signed steps.
  Codes are checked against a short table of keys and buttons. A code outside it is dropped and
  counted. A message of another kind, or one that is over long or malformed, ends the session.
- Rate, on this stream only: at most 200 messages in a window of one second, and at most 64 keys
  held down at once. The excess is dropped and the helper is not told. An overrun that lasts 2
  seconds ends the control, not the view. The 20 a second cap does not apply to this stream.
- Held keys and buttons are released by the service when control ends in any way, before it closes
  the RemoteDesktop session. The compositor already empties the held seat on revocation
  ([capture security](../capture-security.md)); this is a second layer.
- The input goes only to the shared monitor (decision 1). There is no window, no other output and no
  text message. Text is sent as keys. There is no clipboard, drag-and-drop or file path. The helper
  cannot read what the host types or has copied.
- Whether a keymap other than the host's is needed so that a helper's layout produces the characters
  it expects is *(to verify)*. The first version sends evdev codes that the host's layout
  interprets, and says so.
- **View-only enforces itself.** Without `control-granted` there is no input stream accepted, no
  RemoteDesktop session and no libei sender: a helper that sends input anyway reaches nothing, and
  the stream ends the session.
- A session that has control and no `alive` for the silence limit of ADR 0028 ends as before.

### 4. What the helper's app does

- It has a **Request control** button, available when the view is up. It stays pressed as "Waiting
  for the person" until the answer. It never retries by itself.
- While control is on, the viewer sends the events of its picture, and only those: pointer motion,
  buttons and scroll over the picture, and keys while the picture has the focus. It leaves the focus
  with Escape held for one second, which the helper's own window handles, and sends no key for it.
  The helper can stop control with its own button, which sends `control-stop`.
- The viewer's accessible description says whether control is on, and the line of the host's app has
  its own accessible name.

### 5. Threats this adds

| Threat | Answer |
|---|---|
| A helper takes control that the person did not allow | Control needs `control-granted`, which needs the person's press, a caller check as for `Allow`, and then the portal's own dialog. The service opens the RemoteDesktop session after the press and not before. |
| A helper's input is replayed or injected from the LAN | It travels on the authenticated session, which ADR 0023 binds to both keys. A path that migrates off the subnets ends the session, as ADR 0028 accepted. |
| Input flood, stuck keys | The rate and held-key bounds, the release on every ending, and the compositor's empty held seat. |
| The pointer leaves the shared monitor | The service confines it. The compositor does not, for a session without a linked stream. Step 3's tests cover the clamp. |
| A key or button that is dangerous in itself (Ctrl+Alt+Delete, a system shortcut, power) | The first version passes every key but the power keys and the media keys the table leaves out. Shortcuts of the compositor still work: the person who allowed control sees what happens. *(to verify)* that remote input does not trigger the compositor's session shortcuts differently from physical input. |
| The helper types a password or confirms a polkit prompt | Remote input reaches unlocked shell prompts, polkit and consent windows included, just as physical input does. Nothing in `runtime.rs`, `polkit.rs` or `consent_window.rs` refuses it. This slice does not change that, and the person who allowed control is there to watch, as attended help is defined. [Answer 2](#answers) records it as an accepted limit. |
| The person cannot tell that control is on | The persistent line in the host's app, and **Stop control**. The desktop's Stop Screen Sharing button is already shown for the view, so it does not tell control apart. |
| A same-user process on the host asks for input | Not new. The service opens its RemoteDesktop session as an ordinary portal client with its own bus connection, as in ADR 0028 for the screen, and meets the portal's dialog. |

## Delivery steps: one pull request each

Each gate sits in the lane that can run it. Cargo tests that use loopback or a private bus with
stand-ins run in `desktop-proofs`, as for ADR 0028. Anything that needs the real portal and
compositor runs in `portal-security`, as `G-ASSIST-CONSENT` does. `gtk-shell` builds
`tuna-assist-app` only, and drives it on Xvfb against a stand-in `org.tunaos.Assist1`.

| Step | Content | Tests | Gate and lane | Security review |
|---|---|---|---|---|
| 1 | The messages of decision 3 in `crates/assisted`: the control stream's additions, the input stream, the table, the bounds. Not wired into the service | Over loopback: `control-request` and `control-stop` are accepted in their places and a duplicate, a wrong-direction message and an input stream without a grant end the session; the 20 a second cap still ends it; 200 a second is delivered and the excess dropped, and a 2 second overrun ends control and not the view; the held-key cap; every ending releases what is held; a refusal and a timeout leave the view | `G-ASSIST-CONTROL-WIRE`, `desktop-proofs` | Yes |
| 2a | `org.tunaos.Assist1`: `RequestControl`, `AnswerControl`, `StopControl` and the signals. The RemoteDesktop portal session without a linked stream, after the answer. No input yet | On a private bus with a stand-in portal: only the owner answers; no RemoteDesktop call before the answer; `StopControl` and a portal `Closed` close that session and not the ScreenCast one; a portal refusal gives `control-refused` | `G-ASSIST-CONTROL-SERVICE`, `desktop-proofs` | Yes |
| 2b | The same, against the real thing | With the packaged service, the installed GNOME portal and the compositor: a real RemoteDesktop grant exists only after the answer, with a ScreenCast grant beside it; `StopControl` removes only the first; Stop Screen Sharing, lock, `End`, caller loss and a killed service remove both within two seconds. It also settles the *(to verify)* items of decision 1 | `G-ASSIST-CONTROL-CONSENT`, `portal-security` | Yes |
| 3 | The input path: the service passes the helper's messages to libei, and confines the pointer. The packages' dependencies | Cargo tests for the mapping of the fractions to the region, the clamp and the table. Real portal and compositor: a key and a pointer move reach a GTK test window; view-only delivers none; held keys are released at every ending | `G-ASSIST-CONTROL`, `portal-security` | Yes |
| 4 | The apps: the second prompt, the persistent line and **Stop control** in the host's app; **Request control** and the input of the viewer in the helper's | State logic as cargo tests (`desktop-proofs`). Journeys driven through AT-SPI against a stand-in service: the prompt and its click protection, the line, the button, and the events the viewer sends | `G-ASSIST-CONTROL-HOST-APP`, `G-ASSIST-CONTROL-VIEWER`, `gtk-shell` | Yes, the prompt |

No lane today runs the apps against the real service, so the effect of a click in the app is proved
in two halves: step 4 shows what the app sends and step 3 shows what the service does with it. A
lane that joins them needs a `ci.yml` change that a person makes, and is not in these steps.

Each step adds its own gate to the lane named, routed by `scripts/ci-select-lanes`, and cites it in
the [ledger row](../parity/P-EX-ASSIST.md), as [CONTRIBUTING.md](../../CONTRIBUTING.md) requires.
The gate names are proposals. The `ci.yml` change of each step is the one that a person must make
when an agent cannot (#1825).

## Consequences

- The host's service gains the authority to type and click as the person. That is why the grant is
  in a second consent, on its own, and why every step has a security review. It is an agent's, not an
  independent audit, unless the maintainer asks for one.
- The RemoteDesktop portal and libei are new dependencies of the service. The input path is only
  as good as the compositor's: a gap there is a gap here.
- Helpers on other desktops can view but not yet control: the control messages are ours.
- Slice 4 must repeat the threat table for the internet, where the path is not the LAN.
- gnome-remote-desktop and Settings' Desktop Sharing are not touched.

## Answers

An agent acting on the maintainer's behalf on #1825 answered the four questions the proposal left.
This is not an independent audit by a person.

1. The second consent is enough, because control already ends on lock.
2. For attended help, remote input may reach unlocked shell prompts (polkit and consent windows) in
   this slice. This is a recorded, accepted limit. Making those prompts refuse remote input is a
   possible later step with its own gate, and is not part of slices 3 or 4.
3. The first version passes every key except the power keys and the media keys that the table leaves
   out.
4. An agent security review, recorded in this ADR as for ADR 0028, is enough for each step. It is not
   an independent audit.

## As built: step 1

The wire half of decision 3 is in [`input.rs`](../../crates/assisted/src/input.rs) and
[`session.rs`](../../crates/assisted/src/session.rs), gate `G-ASSIST-CONTROL-WIRE`. It is not wired
into the service and reaches no portal, libei or compositor: a host's input goes to an `InputSink`
that the caller sets, and a helper opens its stream with `Session::open_input`.

- **Control messages.** `control-request` and `control-stop` from the helper, `control-granted`,
  `control-refused` and `control-ended` from the host. The state (off, waiting, on) is in the
  session, so a duplicate request, an answer to nothing, or a message in the wrong direction ends it
  as a protocol error. `Session::send` refuses what the state does not allow. A `control-stop` while
  control is not on is ignored, which includes one while a request waits: the helper's `send` does
  not offer it then.
- **The input stream.** Each message is a two-byte length of at most 16, then a tag and fields:
  `key` and `button` (evdev code, press or release), `motion` (two 16-bit fractions), `scroll` (two
  signed steps, none beyond 16). The key table is the keyboard's keys (evdev 1 to 83, 86 to 88, 96 to
  100, 102 to 111, 119, 125 to 127 and 183 to 194): no power, sleep, wake or suspend key, and no
  media key. The buttons are 0x110 to 0x114. A code outside the table, a release of nothing held, a
  press over 64 held keys and a scroll step over 16 are dropped and counted (`input_dropped`). An
  over-long, unknown or malformed message ends the session.
- **Bounds.** At most 200 messages in a window of one second are passed and the excess is dropped,
  without telling the helper. A window that stays full for 2 seconds ends control, not the view:
  `control-ended` is sent and the service is told (`ControlOverrun`). The 20 a second cap of the
  control stream is unchanged.
- **Release.** Every ending of control, and of the session whatever its cause, releases the held
  buttons and keys to the sink, before the connection is closed. So does an input stream that
  finishes or breaks while control is on.

### Finding: quinn takes a raised stream limit after the connection is up (resolved)

The host's endpoint allows no unidirectional stream. At each `control-granted` the session raises the
limit by one with `Connection::set_max_concurrent_uni_streams`, as the helper's session already does
for frames. `no_input_stream_opens_without_a_grant_and_one_opened_after_the_end_ends_it` shows that a
peer's `open_uni` waits while there is no grant, and completes after one. The limit cannot be lowered,
so the credit of an ended grant stays. The host therefore also checks what it accepts: a stream
accepted while control is off, a second one for the same grant, or a stream beside the one being read
ends the session. One consequence is accepted: a helper that opens its stream at the same instant as
the host's `control-ended` may be refused as a protocol error, so the helper's app (step 4) opens the
stream only after `control-granted`, and not again after `control-ended`.

## Security review of step 1

The review of this step is an agent's, as for ADR 0028, and not an independent audit. It must check:

- Nothing in `crates/assisted` opens a RemoteDesktop portal session, libei or any other input path:
  the only consumer of a message is the `InputSink` a caller sets.
- No input stream is accepted without a grant: the limit is raised only in `Control::grant`, once per
  grant, and the host accepts one stream per grant, only while control is on.
- `control-granted` cannot be sent unless a request waits, and a request cannot be made while one
  waits or control is on, from either side.
- A message is refused from its length when it is over 16 bytes, before anything is allocated for it,
  and a malformed one ends the session.
- The key and button tables hold no power, sleep, wake, suspend or media key, and a code outside them
  never reaches the sink.
- The bounds hold under a flood: 200 messages a second, 64 held keys, and the end of control after 2
  seconds with the view kept.
- Every ending of control and of the session, and the replacing of the sink, releases what is held, with no input applied after it,
  input in flight included. The sink is called with a lock held, so it must not block.
- The 20 a second cap of the control stream and the existing messages are unchanged.

Findings of the review so far, from mutation checks: removing the release in `Control::set_sink`
failed the sink-replacement test; removing the `stream_taken` refusal and the second-stream branch in
`read` together failed the second-stream test. Both tests were added after the first review found
them uncovered. No red run was made before the first code, so a second pass did one for each check.
It disabled each check of the control state, the stream gating, the length and table validation, the
rate, held-key and overrun bounds, and every release (50 changes, one at a time) and ran the gate
tests. Every change but two failed at least one test, after the tests for 9 changes that first passed were
tightened (a grant or refusal with no request, a second stream or grant, a release of a code not held,
the host's own reset code, and a host's answers in the wrong place). The two that did not were
reachable, which a review of the first pass called unreachable by mistake. After a grant, an end and a
grant the host's limit is 2, because it is only raised, so a helper can open two streams and the
second reaches the refusal in `input::read`; `a_second_input_stream_beside_the_first_ends_the_session`
covers it, and replacing that arm with `pending()` fails it and no other. A message read as control
ends can reach `Control::apply` with control off, so `control_ending_resets_the_input_stream_and_discards_what_is_in_flight`
calls `apply` then and checks that nothing is passed or counted; without the discard it fails. That
second pass left `Limiter::admit`'s one-second window pruning and overrun reset untested across a
1-second boundary (every loopback rate test sent a single burst). Adding
`input::tests::rate_limiter_prunes_the_one_second_window_and_resets_overrun` with synthetic
`Instant`s closes both: disabling either the `recent` pruning loop or the `overrun` reset in
`Limiter::admit` fails that test. So every check disabled in this method, one at a time, now fails
at least one of the 21 gate tests.

A third pass, on the review of the first two, mutated `key_allowed` and `button_allowed` one range edge at a time
(`183..=194` to `183..=200`, `86..=88` to `85..=88`, `0x110..=0x114` to `0x110..=0x113`): all passed, because
the tests checked sample codes. `the_input_bounds_and_tables_are_the_adrs` now compares both tables with the ADR's
ranges for every code of `u16`, and the input-passing test pins the scroll limit at 16 and 17 on both axes and in
both directions. The same pass re-ran the 60 or so changes (one at a time, in `input.rs` and the dispatch of
`session.rs`) against the gate tests and found two that still passed: the host stopping the input stream with its
own code after an overrun, and a host's `control-request` being refused. A check was added for each, in
`a_two_second_overrun_ends_control_and_not_the_view` and `the_helper_follows_the_hosts_answers_in_the_same_order`.
One change still passes and is equivalent: the helper's `control_input` taking `input::host`, because its
frame reader takes the one stream its limit allows first. The test binary's handshake and every wait are bounded
(`WAIT`, 10 s), and the 21 gate tests run in under 5 s.

## As built: step 2a

`org.tunaos.Assist1` in [`service.rs`](../../crates/assisted/src/service.rs) and
[`portal.rs`](../../crates/assisted/src/portal.rs) implements the service-side control state and
the separate, unlinked `RemoteDesktop` portal session (gate `G-ASSIST-CONTROL-SERVICE`), without
`ConnectToEIS`, `InputSink`, `reis`, or app UI (steps 2b to 4):

- **Methods and signal.** `RequestControl()`, `AnswerControl(allow: bool)`, and `StopControl()`
  enforce caller ownership (`AccessDenied` for non-owners or wrong side, `Failed` with no live
  session or invalid state). `ControlChanged(side, state)` is emitted only to the owning caller via
  `to(connection, owner)`.
- **Helper side.** `RequestControl()` sends `Notice::ControlRequest` when control is off (failing if
  a request is already pending or control is on); `StopControl()` sends `Notice::ControlStop` when
  control is on. `ControlChanged("helper", ...)` is emitted for `ControlGranted` (`granted`),
  `ControlRefused` (`refused`), and `ControlEnded` (`ended`).
- **Host side.** `ControlRequested` is refused immediately with `Notice::ControlRefused` (no
  `ControlChanged`, no portal call) before `Notice::Viewing` is sent or within the 10-second
  post-answer cooldown (`control_cooldown`, parameterized on `Lan`). Otherwise `ControlChanged("host",
  "requested")` is emitted with a 60-second answer timeout (`control_answer`, parameterized on `Lan`).
  `AnswerControl(false)` or timeout sends `Notice::ControlRefused`, notifies the host caller, and
  keeps ScreenCast running. `AnswerControl(true)` starts `portal::remote_desktop` and sends
  `Notice::ControlGranted` and `ControlChanged("host", "granted")` only after `Start` succeeds;
  refusal, failure, or cancellation sends `Notice::ControlRefused` and keeps ScreenCast running.
- **Separate RemoteDesktop portal session.** `portal::remote_desktop` runs on its own bus
  connection (`CreateSession`, `SelectDevices` with `types: 3u32`, `persist_mode: 0u32`, no
  `restore_token`, and `Start` with empty parent window). It never calls `ScreenCast.SelectSources`,
  `SelectionRead`/`SetSelection`, `Notify*`, or `ConnectToEIS`. It watches `Session.Closed` and
  `org.freedesktop.portal.Desktop` name-owner changes on that connection, and calls `Close` on any
  pending `Request` and `Session` before closing the connection.
- **Control-only vs. full session end.** `StopControl()`, `ControlStopped`, `ControlOverrun`, and
  `RemoteDesktop` `Session.Closed` / portal owner loss close only the `RemoteDesktop` session
  (sending `Notice::ControlEnded` when ending from the host/portal side, emitting `ControlChanged`,
  and leaving ScreenCast intact so re-request is allowed after cooldown). Any full session end
  (`End`, lock, ScreenCast `Closed`, caller disconnect, silence, lifetime, off-subnet, or service
  shutdown) closes both the `RemoteDesktop` and `ScreenCast` portal sessions.

## Security review of step 2a

As for step 1, this review is an agent's check of the step 2a implementation, not an independent
audit by a person:

- **No input delivery path yet.** `portal::remote_desktop` never calls `ConnectToEIS`, `Notify*`,
  `SelectionRead`/`SetSelection`, or `ScreenCast.SelectSources`, and `service.rs` does not call
  `Session::set_input_sink` or `Session::open_input`.
- **Two-consent enforcement and caller isolation.** `RemoteDesktop` is never called before
  `AnswerControl(true)` from the owning host caller (verified on a private bus; non-owners and the
  helper get `AccessDenied`). Requests before `Notice::Viewing` or within the 10-second post-answer
  cooldown are refused immediately without prompting or calling the portal.
- **Separate connection and withdrawal.** `portal::remote_desktop` opens its own `zbus::Connection`
  and never shares the `ScreenCast` session's connection; both `Close` on any pending `Request` and
  `Session` and dropping the connection complete before `StopControl` or `End` returns and on every
  full session ending (including caller disconnect and `Authorizing` cancellation).
- **Remaining limits.** Private-bus tests use a stand-in portal and require `dbus-daemon` (run in
  CI's `desktop-proofs` job as `G-ASSIST-CONTROL-SERVICE`). Real GNOME portal and compositor
  behaviour, the teardown of a non-linked `RemoteDesktop` grant and its revocation on lock
  included, is what step 2b's gate (`G-ASSIST-CONTROL-CONSENT`) checks, and it has passed.

## As built: step 2b

`G-ASSIST-CONTROL-CONSENT` ([proof](../../scripts/lib/tuna-assist-consent-proof.py), lane
`portal-security`) extends `G-ASSIST-CONSENT` with control. It runs the packaged `tuna-assisted`, the
installed GNOME 51 portal and the compositor, and answers the portal's RemoteDesktop dialog. The
helper is the proof's driver on the library, which in this gate asks for and stops control and sends
no input. Step 2b did not change the service. **It passed** in
[run 52674836701](https://github.com/tuna-os/tuna-desktop/actions/runs/52674836701) on commit
`14f33e91fa`, in the `package-proofs` step "Test packaged compositor with actual GNOME 51 portal
consent" (the job as a whole failed elsewhere).

A grant is read as a session object of the compositor's `org.gnome.Mutter.ScreenCast` and
`org.gnome.Mutter.RemoteDesktop`. The gate asserts:

- No RemoteDesktop portal call and no compositor RemoteDesktop session before `AnswerControl(true)`.
- After the dialog is accepted, one RemoteDesktop session beside the ScreenCast one, and the helper
  is told control is granted. A cancelled dialog refuses control and keeps the view.
- `StopControl` from the host, and from the helper, removes only the RemoteDesktop session, and
  frames keep arriving.
- Stop Screen Sharing, `End`, caller loss, a killed service and a lock each remove both sessions and
  the PipeWire node within two seconds.

For decision 1's *(to verify)* items that need no `ConnectToEIS`:

- **Position and size.** The gate requires every ScreenCast `Start` reply to carry the stream's
  `position` (0, 0) and `size` (1280x800), which the passing run did, and keeps them in
  `stream-geometry.json`. From the
  source of `xdg-desktop-portal-gnome` 51, the backend adds both when the compositor's stream has
  them.
- **Revocation bounds.** The endings above are timed with a RemoteDesktop session that has no stream.

The EIS pointer region's origin and whether the absolute pointer of a session without a stream has
the regions belong to [step 3](#as-built-step-3).

## Security review of step 2b

An agent's review, not an independent audit by a person:

- **No new authority.** The change is to the proof, its test driver, lane routing and documents. No
  installed code changes, and nothing calls `ConnectToEIS`, `Notify*` or the clipboard, or opens an
  input stream.
- **The driver is a test fixture.** `assist-net-proof-side` is not installed or shipped. Its new
  commands call methods that the service already restricts to the session's caller.
- **What the gate does not cover.** Input delivery, the pointer region, the answer timeout, the
  cooldown, portal restart and non-owner callers (the last four have `G-ASSIST-CONTROL-SERVICE`
  tests with stand-ins). The gate reads grants from the compositor, not from the shell's indicator
  except for the Stop Screen Sharing case.

## As built: step 3

[`eis.rs`](../../crates/assisted/src/eis.rs) is the input path. After the portal's `Start`,
[`portal.rs`](../../crates/assisted/src/portal.rs) calls `ConnectToEIS` on the same session and
speaks EIS on that socket as a sender, with the workspace's `reis`. `control-granted` is sent only
once a device to type and click on has resumed; a `ConnectToEIS` that fails, or no device within 5
seconds, refuses control and keeps the view. The device is the session's `InputSink`, so the
messages pass the table and bounds of step 1 first. Scroll steps are sent as discrete steps of 120.

- **The pointer.** An absolute position goes only into the region that has exactly the position and
  size of the ScreenCast stream. The compositor counts regions from the layout's origin (the smallest
  logical monitor position), which the service reads from
  `org.gnome.Mutter.DisplayConfig.GetCurrentState` each time a device resumes. The origin is not
  always zero: removing an output does not move the others, so comparing the stream's position with
  the regions directly could choose a neighbouring monitor. With no stream geometry, no readable
  layout or no matching region, no motion is sent; keys, buttons and scroll still are. The fractions
  are clamped to the region's last pixel. No relative motion is sent.
- **A stale position.** The compositor ends a monitor's stream when that monitor's logical rectangle
  changes (`monitor_after_change` in [`mutter.rs`](../../crates/compositor/src/mutter.rs)), which ends
  the view and so the session. The position read at `Allow` therefore holds while control can.
- **Release.** Held keys and buttons are released before the service closes the portal session. The
  sender also releases what it pressed when it is dropped, which covers the portal closing the
  session by itself. Where the socket is already revoked, as on a lock or Stop Screen Sharing, the
  compositor's empty held seat is what releases them.
- **Limits.** The compositor's stream size is the mode divided by the scale, without the transform,
  so on a rotated monitor no region matches and the pointer does not move *(from the source, not
  tried)*. The helper's keys are evdev codes that the host's layout interprets.

`G-ASSIST-CONTROL` (lane `portal-security`, stage
[`assist-control`](../../tests/portal-reference/assist-control-run.sh), proof
[`tuna-assist-consent-proof.py`](../../scripts/lib/tuna-assist-consent-proof.py)) runs the packaged
service, the installed GNOME portal and the compositor, with the proof's driver as the helper and a
GTK window that records what it receives. It asserts that a helper that only views has no input
stream and nothing reaches the window; that after the grant a click, a key and a pointer move reach
it, the move by as many pixels as were sent; and that a held Left Shift leaves the compositor's seat
within two seconds of `StopControl` from either side, Stop Screen Sharing, `End`, caller loss, a
killed service and a lock. It has one monitor, so the choice between regions and a non-zero origin
are covered by cargo tests with a stand-in EIS server only. **It passed** in [run 52817352257](https://github.com/tuna-os/tuna-desktop/actions/runs/52817352257),
a `workflow_dispatch` on `main` at commit `262788d1b6`, in the `package-proofs` step
"Test packaged compositor with actual GNOME 51 portal consent". That step stops at the first failing stage and runs
`assist-control` among them. The job and the run failed for other reasons.

## Security review of step 3

An agent's review, not an independent audit by a person:

- **Where input can come from.** The only writer to the EIS socket is the session's `InputSink`, set
  in `on_granted` after `AnswerControl(true)`, the portal's dialog and `ConnectToEIS`. Every message
  has passed `Control::apply`: control on, the key and button tables, the held limit and the rate.
- **No other authority.** No `Notify*`, `SelectionRead`/`SetSelection`, ScreenCast `SelectSources`,
  uinput or clipboard. The one new read is `DisplayConfig.GetCurrentState`, on the control session's
  own bus connection.
- **Confinement is the service's.** The compositor does not enforce it for this session. A wrong or
  stale layout gives no motion or, at worst, motion in the region that has the stream's exact size at
  the converted position. A layout that changes between a device and the read of its origin is not
  excluded; it would need another monitor to change while the shared one keeps its rectangle.
  Buttons, keys and scroll are not confined to a monitor: they go where the host's pointer and focus
  are, the person's own pointer included.
- **A hostile EIS server or portal** is the desktop's own and is trusted. `reis` runs on a thread of
  its own, which ends when the socket is shut.
- **Release.** Tested against the stand-in for `StopControl`, the portal's `Closed`, `End`, and by
  the gate for every ending on the real compositor, where it has passed
  ([as built](#as-built-step-3)).
- **Accepted limits carried over:** remote input reaches unlocked shell prompts ([answer 2](#answers)).

## As built: step 4a

The host's side of the app ([`tuna-assist-app`](../../crates/assist-app/src/model.rs)) has the second
prompt, the line and **Stop control**. The service, the library and the wire did not change.

- **The prompt** appears on `ControlChanged("host", "requested")`, only while the person is on the
  screen that says they allowed viewing. It names the helper as the first prompt did, says they will
  be able to type and click as the person, and has "Refuse" and "Allow control" with the click
  protection of decision 2. Only a press of "Allow control" calls `AnswerControl(true)`. "Refuse" and
  Escape call `AnswerControl(false)` and return to the view.
- **After the press** the app waits for `granted`, which it takes only after that press. It shows no
  line until then, and offers "End".
- **While control is on** the line "The helper can control this computer" (accessible name "Control
  status") is shown with "Stop control" and "End". "Stop control" calls `StopControl`; the line stays
  until the call returns or `ended` arrives, and the view goes on.
- **Clearing.** `refused` and `ended` clear the prompt and the line, and so does the end of the
  session. A signal from another connection, or one that the screen does not wait for, changes
  nothing.
- **Failed calls.** `…Error.Failed` from `AnswerControl(true)` or `StopControl` means the service did
  nothing, and the app returns to the view. Any other error leaves it unknown whether the helper has
  control, so the app ends the session.

Tests: model, private-bus and X11 widget tests in `crates/assist-app` (`desktop-proofs`), and the
AT-SPI journey [`tuna-assist-host-app-proof`](../../scripts/tuna-assist-host-app-proof), gate
`G-ASSIST-CONTROL-HOST-APP` (`gtk-shell`). The journey uses a stand-in service, so it does not show
the app against the real `tuna-assisted`, and no input is sent. **Step 4b** (the helper's **Request
control** and the viewer's input, `G-ASSIST-CONTROL-VIEWER`) was not built at this step, so a helper
could not ask for control then; [it is built now](#as-built-step-4b-ii).

## Security review of step 4a

An agent's review of the prompt, not an independent audit by a person:

- **What grants control.** `Call::AnswerControl(true)` is made in one place, for a press of "Allow
  control" on the prompt. A signal or a reply cannot make it.
- **Click protection.** Initial focus and Enter are on "Refuse", Escape refuses, closing the window
  presses nothing, and "Allow control" is insensitive until a second after the prompt is drawn. A
  repeated `requested` does not redraw the prompt.
- **What the helper controls.** The helper decides when the prompt appears, within the service's 10
  second cooldown. The name on it is the one the person allowed to view; the signal carries none.
- **The line.** It is drawn from the state the service reports. It is inside the app's one window,
  which the person, or the helper once granted, can cover or minimise. The desktop's "Stop Screen
  Sharing" button stays, and does not tell control from viewing (decision 2). A helper with control
  can also press the app's own buttons.
- **Failure.** Losing the service or the bus clears the line with the rest of the session's screen,
  and closing the app ends the session.
- **Not covered.** The app against the real service and portal, and what a screen reader announces
  when the prompt appears.

## As built: step 4b-i

Step 4b is split. This first half is the service handoff for the helper's input, a method the
delivery table did not list: `org.tunaos.Assist1` had `RequestControl` and `ControlChanged` for the
helper, and no way for its app to reach the input stream. **Step 4b-ii** (the helper's **Request
control** button and the viewer's input, `G-ASSIST-CONTROL-VIEWER`) was not built at this step, so
no app sent input then; [it is now](#as-built-step-4b-ii). This step did not change the wire, the
host's checks, the portal calls or either app.

- **`OpenInput() -> h`** gives the write end of a new pipe. Only the connection that owns the live
  pairing may call it, only while control is on, and once in each grant.
- **The bytes** are the input stream's own: a two-byte big-endian length of at most 16, then the
  message. The service decodes each one and passes it on through one input sender for the grant.
- **The stream** is opened for the first message, not by `OpenInput`. A stream that is opened and
  never used would reach the host when it is closed, perhaps after control, which ends the session.
- **Every ending of control** (`StopControl`, the host's `control-ended`, the session's end, the
  caller leaving, the service stopping) closes the pipe and drops the sender. What was not yet read
  is discarded. A new grant needs a new `OpenInput`.
- **A malformed, unknown or over-long message** closes the pipe, forwards nothing after it and
  stops control as `StopControl` does. The view goes on. A message cut short by the app closing
  its end is not forwarded and stops nothing.
- **Backpressure.** A task of its own reads one message at a time. A stalled stream holds up the
  app's writes, not the session task or the frames.

Tests: private-bus and loopback tests with two services and a stand-in EIS server on the host
([`service/tests/input.rs`](../../crates/assisted/src/service/tests/input.rs)), gate
`G-ASSIST-CONTROL-HELPER-INPUT` (`desktop-proofs`). They use no real portal or compositor.

## Security review of step 4b-i

An agent's review of the handoff, not an independent audit by a person:

- **Who can write input.** The fd goes only to the unique bus name that owns the pairing, and only
  while control is on. The host side, another connection, a call before the grant and a second call
  are refused. Whoever that process passes the fd to can write to it, as for any fd.
- **What it can write.** Only the four input messages. The length is checked before it is read, and
  nothing is allocated from it. The host still applies its tables, rate and held-key limits; the
  service adds none of its own.
- **Buffering.** The service holds one message. Beyond it, the kernel's pipe and QUIC's flow control
  bound what waits.
- **After an ending.** The pipe is closed before the caller is told. Messages already handed to
  QUIC may still arrive, and the host discards them once control is off.
- **Known limit.** The input stream and the control stream are independent. If the first message of
  a grant and the end of control cross, the host may take the stream only after control is off and
  end the session as a protocol error. Step 1 [accepted this](#finding-quinn-takes-a-raised-stream-limit-after-the-connection-is-up-resolved)
  for the host's `control-ended`; it also applies to the helper's own `StopControl` sent at once
  after the first message.
- **Not covered.** The real portal and compositor, and an app that writes to the pipe.

## As built: step 4b-ii

The helper's **Request control** button and the viewer's input, gate `G-ASSIST-CONTROL-VIEWER`
(`gtk-shell`). Only `crates/assist-app` changed: not the service, the wire, the portal calls or the
host's side of the app.

- **The button** is offered once a picture has been shown, since the host refuses a request made
  before its view is up. Only the press calls `RequestControl`, and the app never retries. While it
  waits the button is insensitive and says "Waiting for the person". `granted` calls `OpenInput`,
  and control is shown as on when the pipe arrives. If that fails, the app calls `StopControl`.
- **Stop control** closes the pipe at once and waits for `ended`. A `StopControl` that fails with
  `…Error.Failed` had nothing to stop. Any other failure ends the session.
- **What is shown.** While control is on, the line "You are controlling the other computer", how to
  leave the picture, and **Stop control**. The description of "Remote screen" says whether control
  is on.
- **No button under Enter.** Once control has been on, no redraw of that session, or of the screen
  that ends it, gives a button the focus or makes one the default; a picture that had the focus
  keeps it while it is shown.
- **What is sent** ([`input.rs`](../../crates/assist-app/src/input.rs)): the pointer's position as
  fractions of the drawn picture, not the bars beside it, at most about 60 times a second; the left,
  middle, right, back and forward buttons; whole scroll steps; and, while the picture has the focus,
  one press and one release of each key. Tab, Enter and Escape then act on nothing in the app.
  Losing the focus, an inactive window and the end of control release what is held.
- **Escape** is held back. Released within a second, it is sent. Held for a second with nothing
  else sent, it is not; what is held is released and the focus moves to **Stop control**. If a new
  key, the release of a held key, a button or a scroll comes while it is down, its press is sent
  first, so the order is kept, and that press of Escape no longer leaves the picture. Key repeats
  and pointer motion do not do this.
- **Order.** Motion and scroll not yet written go before a key or a button.
- **Place.** The host's person has the same pointer and can move it at any time. So the position is
  written before every button press, button release and scroll, also when it has not changed and
  when the app itself releases a button. With scroll, that is at most about 120 messages a second.
- **Never waiting.** The pipe is non-blocking. Motion that does not fit is replaced by a later one
  or tried again, and no scroll is written before it. Scroll that does not fit is dropped. A key or
  button that does not fit, a button whose position does not, or a broken pipe, closes it and stops
  control.

Tests: state, encoding, private-bus and X11 widget tests (`G-ASSIST-CONTROL-VIEWER-LOGIC`,
`desktop-proofs`), and the built app driven with XTEST input, decoded from the pipe.

Limits:

- Every test of this step uses a stand-in service. Control has not been tested with the app against
  the real `tuna-assisted`; `G-ASSIST-APPS-JOINED` runs only viewing that way.
- The codes are those of the helper's keys, which the host's keyboard layout interprets.
- Shortcuts that the helper's own desktop grabs never reach the app, so they are not sent.

## Security review of step 4b-ii

An agent's review of the app's side, not an independent audit by a person:

- **When anything is sent.** Only with the pipe of a grant, which the app asks for only after its own
  press and a `granted` signal from the service's connection. View only has no pipe.
- **What is sent.** Events of the picture and keys while it has the focus. Nothing typed elsewhere in
  the window, no clipboard and no text. The code of a pairing is never among them.
- **Stuck keys.** Every way out releases what is held or closes the pipe, and the host releases on
  every ending of control too.
- **Leaving.** A helper who cannot use the pointer can still leave the picture with a held Escape. The
  host's person keeps **Stop control** and **End** whatever the helper's app does.
- **Flood.** Motion and scroll are coalesced. Keys and buttons are not limited by the app; the host's
  limit of decision 3 applies.
- **Order and place.** Events reach the host in the order they happened, so a shortcut or a typed
  character is not moved across Escape, and a button press, a button release or a scroll is never
  sent without the helper's position before it. The host's person can still move the pointer between
  the two messages.
- **Not covered.** The real service, portal and compositor, and input methods that compose text.

