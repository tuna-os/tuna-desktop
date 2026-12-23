# ADR 0021: Switching what a running screencast shows needs its own consent

- Status: Declined for now (#2415); may be reopened by a maintainer. The
  ruling was made by hive-lite, the delegated decision agent, on the
  maintainer's behalf.
- Date: 2026-12-23
- Owner: project
- Related: [#2415](https://github.com/tuna-os/tuna-desktop/issues/2415),
  split from [#2031](https://github.com/tuna-os/tuna-desktop/issues/2031);
  [ADR 0011](0011-lock-auth-and-capture-grant-lifecycle.md) (capture grants),
  [ADR 0010](0010-same-uid-trusted-identity.md) (who is trusted),
  [capture security](../capture-security.md),
  [ahead of GNOME](../design/ahead-of-gnome.md), ledger row
  [P-SY-05](../parity/P-SY-05.md)

## Context

niri can change what a running screencast shows without restarting it, with
`set-dynamic-cast-window`, `set-dynamic-cast-monitor` and
`clear-dynamic-cast-target`. GNOME 51 has no equivalent. It is useful in a
call: share once, then move between windows without exposing a whole monitor
or opening the share dialog each time.

The problem is consent. In the portal dialog the user agrees to share a named
source. If that stream later shows something else, the application receives
content the user did not agree to share.

### Tuna Desktop today

- The compositor shows no picker. The installed GNOME portal backend does,
  and the compositor authenticates it (ADR 0011).
- A stream's source is fixed when it is created: `StreamSource` in
  `crates/compositor/src/mutter.rs`, then `CastTarget` in
  `crates/compositor/src/screencast.rs`. Nothing changes it later.
- A window stream ends with its window (`end_gone`), and every stream ends
  on lock (`Runtime::screencast_tick`, `crates/compositor/src/runtime.rs`).
- The panel's sharing button says only "Stop Screen Sharing"
  (`crates/shell-gtk/src/remote_access.rs`). The compositor already sends the
  shell each grant's targets (`RemoteAccessTarget`), but the button does not
  show them.

### niri

Read in v26.04
([`src/screencasting/mod.rs`](https://github.com/YaLTeR/niri/blob/v26.04/src/screencasting/mod.rs),
[`src/niri.rs`](https://github.com/YaLTeR/niri/blob/v26.04/src/niri.rs)):

- It adds a made-up window, "niri Dynamic Cast Target", to the list it gives
  the GNOME portal's picker. Only streams started from that entry can be
  switched. Neither the portal nor its dialog is changed.
- All dynamic streams share one target. A new one shows nothing until the
  next switch, and the stream itself starts only then.
- If the target window closes, the stream goes back to empty.
- The actions are also available over niri's IPC, so any program that can
  reach the socket can switch the target.

### The GNOME 51 picker

Read in xdg-desktop-portal-gnome 51.0
([`src/screencast.c`](https://gitlab.gnome.org/GNOME/xdg-desktop-portal-gnome/-/blob/51.0/src/screencast.c),
[`src/screencastwidget.c`](https://gitlab.gnome.org/GNOME/xdg-desktop-portal-gnome/-/blob/51.0/src/screencastwidget.c)):

- A window's row shows its icon and title only. There is no place for an
  explanation.
- A remembered share is restored without a dialog if a window has exactly the
  same app ID and a similar title. A made-up window with a fixed identity
  would therefore be granted again silently.

## Options

| | A. Decline | B. As in niri | C. Restricted | D. Any stream |
| --- | --- | --- | --- | --- |
| Which streams can switch | none | those started from the entry | those started from the entry, one session at a time | all |
| Consent covers the switch | not needed | yes, but it can be restored silently | yes, asked every time | **no** |
| Who can switch | nobody | keys and IPC | local user input only | keys |
| Targets | fixed | windows and monitors | windows; monitors need another ruling | both |
| Cost | none | medium | medium, plus the restrictions | medium |

**A** is GNOME's behaviour, adds no attack surface and blocks nothing in v1.

**D** is rejected in every case, even if the feature is reopened: it is
exactly the problem above.

## Decision

Choose **A**: decline for now. A running screencast keeps the source it was
granted for life. niri's `set-dynamic-cast-window`,
`set-dynamic-cast-monitor` and `clear-dynamic-cast-target` are not
implemented.

- **The consent would be too weak.** The only consent text available is one
  row title in a dialog this project does not own. It cannot explain that
  windows chosen later will be shown.
- **The mechanism is fragile.** Option C depends on how the GNOME portal
  backend lists and restores windows. That must be checked again for each
  backend version, especially how it restores a remembered share.
- **Nothing requires it.** GNOME 51 has no equivalent and v1 does not need
  it.
- **There are other ways.** Users can already stop and share again, share a
  whole monitor, or switch scenes in a program such as OBS.

The accepted cost: sharing a monitor, the easy alternative, exposes more than
switching between chosen windows would.

## Design considered (option C)

This section is **not approved work**. It records the restricted design that
was weighed, off by default behind a Tuna setting. Its rules are the minimum
requirements if the feature is reopened. If any of them cannot be met, the
feature stays declined; the rule is not relaxed.

### 1. Is there a separate choice in the share dialog?

Yes. While the setting is on, the compositor adds one entry to the picker's
window list, titled "Window You Choose Later".

- Only a stream recorded from that entry is dynamic. The property is set when
  the stream is created and never changes. Every other stream keeps its
  source for life.
- The entry is not a window. It appears only in the picker's list, not in the
  overview, the window switcher or the list of running applications.
- One dynamic session may exist at a time. While it does, the entry is
  removed and recording it is refused. One key press then never feeds two
  applications.
- Consent is not remembered. The entry gets a new random app ID after each
  use, so a restore token never matches it and the dialog opens again. The
  picker may still offer to remember the choice; for this entry that has no
  effect.
- A session linked to a RemoteDesktop grant cannot record the entry, because
  the remote side could then steer what it sees.
- The entry offers windows only. A monitor also shows notifications and every
  other window, which this title does not say. `set-dynamic-cast-monitor`
  would need a separate entry with its own ruling.

### 2. Who may switch?

Only the user, with local input. There are two actions: share the focused
window, and show nothing. Neither has a default key, because GNOME has none.

- The compositor handles both itself. There is no D-Bus method, shell-control
  message, extension call or agent tool for them, and the portal and the
  sharing application cannot ask for a switch.
- **The input's origin must be checked.** Keys from a RemoteDesktop grant
  reach the same `WindowManager::on_input` as physical ones
  (`Runtime::remote_input`) and carry no mark. The implementation must add
  one and refuse remote and input-method keys. Local devices and the shell's
  on-screen keyboard are accepted.
- A switch is refused while locked, while the setting is off, and while no
  shell is connected to show the indicator.
- The application is not told the new window's title or app ID. It sees only
  the pictures and their size.

### 3. How does the indicator name the target?

The panel's sharing button stays visible for the whole session, including
while nothing is shown, and names the current target in its label and its
accessible name:

- "Sharing: *window title*", or "Sharing: nothing" when empty;
- with other shares active as well, the button still stops all of them, and
  its tooltip lists each target.

Each switch also shows a short on-screen message with the same text, so an
accidental key press is noticed. Titles come from applications: they are
shown as plain text and shortened. The compositor publishes the new target
with the grant, so the text follows the stream and not the key press.

The button keeps its meaning: pressing it ends the share. The indicators of
ordinary shares do not change.

### 4. What happens on lock, revocation and close?

| Event | Result |
| --- | --- |
| Share starts | Nothing is shown. The user must switch once to share anything. |
| Target window closes | The stream goes back to nothing. It never moves to another window by itself, not even to the next focused one. |
| Target is minimized or on another workspace | As for an ordinary window share. |
| "Show nothing" | The stream stays open and empty. |
| Session locks | The session ends for good, as every share does today. Unlocking does not bring it back; sharing again needs the dialog. |
| Stop button, application closes, owner lost | Revoked for good, as in ADR 0011. The target is forgotten. |
| Setting turned off | The dynamic session ends. |
| Shell restarts | The stream follows today's rules and the new shell is sent its target. Switching waits for that shell. |

"Nothing" is a black frame that is actually sent. Only stopping new frames is
not enough, because the application would keep showing the last picture of the
old window. It must go out before any other frame, including after a paused
stream resumes.

Keeping the stream open when its target closes differs from an ordinary
window share, which ends. Here the consent was for windows chosen later, not
for that one window.

### 5. What happens to size and format?

- **Same stream.** The PipeWire node stays, so the application does not
  reconnect.
- **Size follows the target.** A switch offers the new window's size through
  `Cast::resize`, as a resized window does today. Until the application
  accepts it, the new window is drawn at the old size, cropped or padded.
- **An empty stream keeps its last size.** Clearing causes no negotiation.
  Before the first switch it is 1280x720. The stream starts at once, unlike
  niri's, so the application's request does not wait for a key press.
- **The format never changes.** Window streams are always SDR, and stay so
  whatever monitor the window is on.
- **Failure ends the share.** If the application refuses the new size, the
  stream fails and the session ends, as now. It never falls back to the
  previous target.
- The `size` the portal reported at the start is not updated. The portal
  already says it may differ from the stream's.

A fixed canvas with the window scaled into it was considered. It suits
applications that handle size changes badly, but it blurs text and wastes
bandwidth. Reconsider it if common applications fail in testing.

## Consequences

- Nothing changes in the code. There is no new setting, key binding, picker
  entry or indicator text, and a stream's source stays fixed when it is
  created.
- Users who move from niri lose these three actions and must use one of the
  other ways above.
- Some users will share a whole monitor instead, with its notifications and
  every other window on it.

Reopening the feature with option C would also bring these risks:

- PipeWire nodes are not protected from other unsandboxed programs of the
  same user (ADR 0011, L6). Such a program could follow the switches too.
- The user could still share the wrong window by pressing the key at the
  wrong time. Starting empty, the message and the named indicator reduce this
  risk; they do not remove it.
- Hiding windows from capture (#1725), if built, must also apply here: such a
  window would show as nothing.

## Reopening

A new maintainer ruling is needed before any code. Either of these is a
reason to ask for one:

- a portal picker that can state the dynamic choice clearly to the user; or
- a maintainer explicitly accepting the row title as enough consent.

The implementation would then be one feature behind the setting, with unit
tests and a proof in the `gtk-shell` lane. At least these must be proven with
the installed portal: an ordinary share cannot be switched; a remote key is
refused; a remembered share asks again; closing the target sends a black
frame; and lock ends the session.

## Evidence

This record is based on reading the code named above. Nothing was built or
run, and no application was tested with changing stream sizes.
