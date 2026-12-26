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
  ([`session.rs`](../../crates/assisted/src/session.rs)). Its control messages are `alive`,
  `viewing` and `ended` from the host, and `alive`, `keyframe` and `end` from the helper. There is
  no input message, and any other message ends the session, as does a flood of more than 20 a second.
- After `Allow`, the service asks the ScreenCast portal for one monitor as an ordinary client
  ([`portal.rs`](../../crates/assisted/src/portal.rs)) and withdraws it on every ending, a lock
  included. It asks the RemoteDesktop portal for nothing.
- The helper's app shows the frames and sends nothing back but the commands of the session
  ([`crates/assist-app`](../../crates/assist-app)).
- The compositor serves mutter's `org.gnome.Mutter.RemoteDesktop`. It binds key and pointer input
  to the caller that made the grant, ends every grant on lock, publishes each started grant to the
  shell, and shows the orange "Stop Screen Sharing" button
  ([remote desktop](../remote-desktop.md), [capture security](../capture-security.md)). Whether the
  GNOME portal's `org.freedesktop.portal.RemoteDesktop` works against it, with a started session
  that links a ScreenCast stream and `ConnectToEIS`, is *(to verify)*.

## Decisions

### 1. Input goes through the RemoteDesktop portal, in one session with the screen

- The host's service asks the portal's RemoteDesktop for one session with the keyboard and the
  pointer device types, and links the ScreenCast stream of ADR 0028 to it, instead of asking the
  ScreenCast portal on its own. The portal's own prompt then names both. It does not ask for the
  clipboard, and the service never calls `SelectionRead` or `SetSelection`.
- Input reaches the compositor through the portal's `ConnectToEIS`, which hands the service a libei
  sender. The service does not use `Notify*` calls and opens no other input path. No uinput device
  and no new compositor interface are added.
- The grant is the compositor's own grant: the shell's Stop Screen Sharing button, a lock, a closed
  portal session and the loss of the service each revoke it within the bounds that
  [capture security](../capture-security.md) already proves. The slice adds no way around them.
- View-only is the default and stays so until the second consent. A session that has no control
  grant must not open the RemoteDesktop session at all, so that the compositor's indicator and the
  prompt cannot suggest control that is not there.

### 2. A second consent, for control, on the host

- Viewing and control are two consents. `Allow` as ADR 0028 defined it grants viewing only. The
  host's app shows a second prompt, **only when the helper asks for control**, that names the helper
  the same way as the first (the Matrix ID if `ResolveKey` verified it, else the fingerprint) and
  says that the helper will be able to type and click as the person.
- Control is not requested at pairing. The helper asks over the session with a new control message
  `control-request`; the host answers `control-granted` or `control-refused`. The answer is the
  person's press, as for `Allow`: a caller check, and no answer after 60 seconds is a refusal. A
  refusal leaves the view running.
- Control is per session and never remembered. A new session starts view-only.
- The person can take control back at once and keep the view: a **Stop control** button in the
  host's app, and the same by the `StopControl` method of `org.tunaos.Assist1`. It closes the
  RemoteDesktop session, which ends the input, and sends `control-ended`. Ending the session ends
  both.
- The host's app shows a persistent line, "The helper can control this computer", while control is
  on. The desktop's own indicator (decision 1) shows it too. An app that is closed or hidden does
  not end control, but ending the service's caller does, as it does for the view.

### 3. What the helper may send, and the bounds

- New messages, helper to host: `control-request`, `key`, `button`, `motion`, `scroll`. New messages,
  host to helper: `control-granted`, `control-refused`, `control-ended`. They are framed and capped
  as today. A message of the new kinds before `control-granted`, or after `control-ended`, ends the
  session. So does any other kind, as ADR 0028 decided for unknown ones.
- `key` carries a Linux evdev key code and press or release; `button` a pointer button code and
  press or release; `motion` an absolute position as two 16-bit fractions of the one shared monitor,
  so the helper never sees or needs the host's pixel size; `scroll` two small signed steps. Codes are
  checked against a short table of keys and buttons. A code outside it is dropped, and counted.
- Rate: at most 200 input messages a second, in a window of one second, and at most 64 keys held
  down at once. Above the rate, the excess is dropped and the helper is not told. A sustained
  overrun for 2 seconds ends the control, not the view. Held keys and buttons are released when
  control ends, in any way, before the RemoteDesktop session closes, so that nothing is left held.
  This is the same "empty held seat" that [capture security](../capture-security.md) already
  requires of the libei client.
- The input goes only to the monitor that was shared. There is no window, no other output and no
  text message. Text is sent as keys.
- There is no clipboard, drag-and-drop or file path. The helper cannot read what the host types or
  has copied. Whether a keymap other than the host's is needed so that a helper's layout produces
  the characters it expects is *(to verify)*; the first version sends evdev codes that the host's
  layout interprets, and says so.
- A session that has control and no `alive` for the silence limit of ADR 0028 ends as before.

### 4. What the helper's app does

- It has a **Request control** button, available when the view is up. It stays pressed as "Waiting
  for the person" until the answer. It never retries by itself.
- While control is on, the viewer sends the events of its picture, and only those: pointer
  motion, buttons and scroll over the picture, and keys while the picture has the focus. It leaves
  the focus with Escape held for one second, which the helper's own window handles, and sends no
  key for it. The helper can stop control with its own button.
- The viewer's accessible description says whether control is on, and the line of the host's
  app has its own accessible name.

### 5. Threats this adds

| Threat | Answer |
|---|---|
| A helper takes control that the person did not allow | Control needs `control-granted`, which needs the person's press at the caller check of `Allow`. The service opens the RemoteDesktop session after it and not before. |
| A helper's input is replayed or injected from the LAN | It travels on the authenticated session, which ADR 0023 binds to both keys. A path that migrates off the subnets ends the session, as ADR 0028 accepted. |
| Input flood, stuck keys | The rate, the held-key cap and the release on every ending of decision 3. |
| A key or button that is dangerous in itself (Ctrl+Alt+Delete, a system shortcut, power) | The first version passes every key but the power keys and the media keys the table leaves out. Shortcuts of the compositor still work: the person who allowed control sees what happens. *(to verify)* that mutter's remote input does not trigger the compositor's session shortcuts differently from physical input. |
| The helper types a password or confirms a polkit prompt | Out of scope for this slice and not prevented by it. The prompts of the shell are secure and refuse remote input *(to verify)*. The host's person watches, as attended help is defined. |
| The person cannot tell that control is on | The persistent line, the desktop's orange indicator, and **Stop control**. |
| A same-user process on the host asks for input | Not new. The service opens its RemoteDesktop session as an ordinary portal client with its own bus connection, as in ADR 0028 for the screen. |

## Delivery steps: one pull request each

| Step | Content | Tests | Gate and lane | Security review |
|---|---|---|---|---|
| 1 | The control messages in `crates/assisted`: the kinds, the table, the bounds, `control-request` and its answers. Not wired into the service | Over loopback: a message before `control-granted` ends the session; the rate and held-key bounds; every ending releases what is held; a refusal and a timeout leave the view | `G-ASSIST-CONTROL-WIRE`, `desktop-proofs` | Yes |
| 2 | `org.tunaos.Assist1`: `RequestControl`, `AnswerControl`, `StopControl`, and the signals. The RemoteDesktop portal session with the linked screen, after the second consent. No input yet | Private bus: only the owner may answer; no RemoteDesktop call before the answer; Stop, lock, caller loss and a killed service remove the grant within two seconds | `G-ASSIST-CONTROL-CONSENT`, `portal-security` | Yes |
| 3 | The input path: the host's service passes the helper's messages to libei. The packages' dependencies | Real portal and compositor: a key and a pointer move reach a GTK test window; view-only delivers none; held keys are released at every ending | `G-ASSIST-CONTROL`, `portal-security` | Yes |
| 4 | The apps: the second prompt, the persistent line and **Stop control** in the host's app; **Request control** and the input of the viewer in the helper's | State logic, and journeys driven through AT-SPI against a stand-in service for the prompt and the line, and against the real service for the effect | `G-ASSIST-CONTROL-HOST-APP`, `G-ASSIST-CONTROL-VIEWER`, `gtk-shell` | Yes, the prompt |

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
2. May the first version pass every key but the power keys, or should it block compositor and
   system shortcuts too?
3. Does a security review by an agent, as for ADR 0028, suffice for the four steps?
