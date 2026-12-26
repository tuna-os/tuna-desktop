# ADR 0030: Control for remote assistance

- Status: Proposed. Nothing in it is built. It needs the maintainer's acceptance, and each delivery
  step that handles input needs a security review of its code before it merges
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
  *(to verify that the GNOME backend sends them for this compositor)*, and sends an absolute
  position only inside the EIS pointer region with that position and size. The compositor creates
  each region with a `mapping-id` of `tuna-monitor-<connector>` for every output, linked or not
  (`replace_device` in [`remote_eis.rs`](../../crates/compositor/src/mutter/remote_eis.rs), see
  [remote desktop](../remote-desktop.md)), but it places the regions relative to the layout's
  origin, so the service converts the stream's layout position to that origin before it compares
  *(to verify)*. A session without a linked stream does not give the compositor a stream to map
  to, so the compositor does not enforce the confinement. Whether the absolute pointer device
  of such a session carries these regions is *(to verify)*; if it does not, step 2 stops and this
  decision needs another look.
- **Grants and revocation.** The compositor then publishes two started grants, and the shell's Stop
  Screen Sharing button revokes both. A lock ends both. Each is bounded as
  [capture security](../capture-security.md) already proves for a linked session. That the same
  holds for a RemoteDesktop session without a stream is *(to verify)* and is what step 2's real
  gate measures.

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
  the host accepts none. It raises that limit by one at each grant *(to verify that quinn takes a
  raised limit after the connection is up, and that a stream opened without it is refused)*, and
  stops reading and resets the stream at `control-ended`. A stream opened while control is off
  ends the session. Input still in flight after `control-ended` is discarded and is not an error.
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
| The helper types a password or confirms a polkit prompt | Remote input reaches unlocked shell prompts, polkit and consent windows included, just as physical input does. Nothing in `runtime.rs`, `polkit.rs` or `consent_window.rs` refuses it. This slice does not change that, and the person who allowed control is there to watch, as attended help is defined. Open question 2 asks whether to change it. |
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
  in a second consent, on its own, and why every step has a security review that is not an agent
  ruling alone, if the maintainer asks for one.
- The RemoteDesktop portal and libei are new dependencies of the service. The input path is only
  as good as the compositor's: a gap there is a gap here.
- Helpers on other desktops can view but not yet control: the control messages are ours.
- Slice 4 must repeat the threat table for the internet, where the path is not the LAN.
- gnome-remote-desktop and Settings' Desktop Sharing are not touched.

## Open questions for the maintainer

1. Is the second consent, which defaults to view-only, enough, or should control also need the
   person to be present at an unlocked screen *(it already ends on lock)*?
2. Remote input reaches unlocked shell prompts (polkit, consent windows) as physical input does.
   Is that acceptable for attended help, or should a later step make those prompts refuse remote
   input, which needs a change in the compositor and the shell and a gate of its own?
3. May the first version pass every key but the power keys, or should it block compositor and
   system shortcuts too?
4. Does a security review by an agent, as for ADR 0028, suffice for the steps?
