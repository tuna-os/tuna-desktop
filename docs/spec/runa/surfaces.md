# Runa Tuna: surfaces

"Done" was tried in a session, and is in the [pixel comparison](parity.md) except for the list of
shortcuts. "Missing" is against `tuna-shell-gtk`.

| Surface | Done | Missing |
|---|---|---|
| Top bar | Activities with workspace dots, clock in GNOME's formats, input source with its menu, accessibility and system buttons, other programs' [tray icons](#tray-icons) with their menus, what uses the microphone, the camera, the screen or the location, Stop Screen Sharing, the battery with its percentage or as a [gauge](#battery-gauge), the kinds of hover click, and the smaller indicators | Extensions, the Thunderbolt indicator, a submenu of the tray with the Right and Left keys |
| Quick settings | Sound with its inputs and outputs and the sound when the volume changes, microphone, brightness with Automatic Screen Brightness, keyboard backlight, networks, mobile networks, Bluetooth, airplane mode, Auto Rotate, power mode, printers, window layouts, updates, Dark Style, Night Light, Do Not Disturb, Caffeine, screenshot, Tuna Settings, lock, power menu | The user's own order of the tiles |
| Calendar | Month in the user's language and week order, pick a day, its events, world clocks, weather; notifications grouped per app, with pictures, markup and links, Clear; media players with cover art | Week numbers |
| Banners | Text with markup and links, picture, actions, inline reply, expand, close, sound, per-app settings; critical ones stay, and one waits for a user who is away; Super+N opens it and goes to it | |
| Search | Installed apps, ranked as the GTK shell does; search providers in GNOME's order and with its settings, which include the calculator and Settings | Results of extensions |
| Dash | Pinned and running apps, running dots, Show Apps, menus, names, dragging to pin, move and unpin | The dock; Uninstall and store pages in menus |
| App grid | Pages by wheel, keys, arrows and dots; folders; menus; dragging to move, to make and fill folders, and to the dash | Items moving aside during a drag (a line shows the place), pages following fingers, dropping on another monitor |
| Window previews | Icon, title, close button, keyboard navigation | Fading in |
| Alt+Tab | Windows with icon and title | Previews, several windows of an app as one |
| Workspace popup, on-screen display | Both; levels over 100 %, labels; numbers on the monitors for Settings | The display on one given monitor |
| Window menu | All of its rows | |
| Dialogs | Log out, restart and power off, Run a Command with Tab completion, where `r` or `restart` starts the shell again, each window that doesn't answer, keep display changes, which audio device was plugged in, an aid of the keyboard that a key turned on or off | |
| Shortcuts | GNOME's for windows, workspaces, the overview, volume, brightness (of all monitors or the one with the pointer), switching monitors (Super+P) and screenshots; the magnifier and its zoom; those of other programs; the list of all of them (Super+?) | A choice of parts with Ctrl+Alt+Tab, the coding agent |
| Screenshots | An area, a monitor or a window, with GNOME's keys; the whole screen or the focused window at once; only to the clipboard where saving is forbidden | [Recording](#screenshots), Open in Gradia; the pointer in a picture, as in the GTK shell |
| Input source switcher | Super+Space and Shift+Super+Space, with each source's short name | |
| Input methods | IBus engines as sources, candidates with paging, at the text cursor, what the engine offers in the input source menu and its mode in the top bar | |
| On-screen keyboard | GNOME's layouts, shift and its lock, more characters, emoji, input sources, the edge swipe | On the lock screen; word suggestions, which the GTK shell doesn't have either |
| Lock screen | Clock, password, messages, one per monitor | [Security review](lock-screen.md), power menu, login options, notifications |
| Passwords and permission | polkit, networks, keyrings, location, shortcuts | [Security review](prompts.md), the user's picture |

While IBus runs, characters that the current layout has no key for (accented letters under a key,
emoji) don't arrive from the on-screen keyboard of either shell: IBus hands them back to the
compositor, which can only press keys. They do arrive with `TUNA_IBUS=0`.

The bar, menus and dialogs follow when a monitor is unplugged. Banners, menus, dialogs, the
on-screen display and the lock screen move as GNOME's do when they come; menus go without.

The bar doesn't change over a maximised window: neither GNOME 51's nor the GTK shell's does.

## Tray icons

`org.tuna.shell.tray enabled` turns the tray on. Only then, and once it can draw, does Runa own
`org.kde.StatusNotifierWatcher`, as apps hide in a tray that says it is there. What is in it comes
from other programs: `runa/src/tray.rs` asks them on a thread of its own, with a time limit, so one
that hangs delays nothing but itself, and limits the number of icons and rows, the length of texts
and the size of pictures, which it decodes there too.

## Screenshots

The compositor takes all pictures. The tool uses its `ScreenshotOutputs` and `ScreenshotWindows`,
which answer the supervised shell only and not while the screen is locked; Runa takes their files
away as it reads them. `disable-save-to-disk` is read for each picture.

Recording is left out: the tool shows it as unavailable. It needs, all at once, the GTK shell's
`screencast.rs` without GTK, its gate on `disable-save-to-disk`, the red indicator with the time
that stops it, for recordings of other programs through `org.gnome.Shell.Screencast` too, and the
end of a recording when the screen locks.

The microphone and camera switches of Settings are not Runa's yet either: the GTK shell enforces
them through PipeWire (`privacy.rs`).

## Accessibility

- Every surface is a window with a name on the accessibility bus, and the one that has the keyboard
  is the active one. `runa/accessible` works them by role and name, and `runa/speech` checks what Orca
  says of them, with the words `scripts/tuna-orca-speech-proof` expects of the GTK shell.
- Super+Alt+S asks the compositor for Orca. A banner, the window chosen with Alt+Tab and the
  search result chosen with Tab are said without taking the keyboard; Super+N goes to the banner,
  Escape leaves it.
- Arrow keys walk the top bar, quick settings and the days of the calendar. A menu opened with a key
  gives the keyboard to its first control.
- High contrast has the colours of GNOME Shell's own high contrast style, which the GTK shell
  doesn't have. The compositor still draws the overview's background in the usual colour.
- Text follows `text-scaling-factor`, and what holds it grows. Without `enable-animations` nothing
  moves. With `reduced-motion` things that come and go only fade, in the time GNOME's take. All of
  it is `adw::shell::Look`, and follows the settings at once.
- The keyboard's focus is marked for as long as it is there, as GNOME Shell's: neither follows
  `keyboard-focus-visible-timeout`, which the GTK shell does.
- Hover click has GNOME's menu of clicks in the top bar (`runa/src/click_type.rs`) and shows its
  progress at the pointer (`pie.rs`). The compositor waits and clicks.
- Shift five times, or held for eight seconds, turns Sticky or Slow Keys on or off where the user
  lets keys do that. Runa writes it to the settings and asks whether to keep it
  (`keyboard_aids.rs`).

`runa/aids` checks these in a session, with automatic brightness, the battery's gauge and an engine
of IBus's own daemon.

Also missing across all surfaces: blur, and translations but for what follows.

Runa takes the language, first weekday and date formats of the user's locale (`runa/src/dates.rs`),
and its words from GNOME Shell's translations, as the GTK shell does: a text goes through `tr`, `ntr`
or `ptr` of `runa/src/words.rs`. The clock, calendar, notifications and banners do. The other
surfaces are still in English.

## Settings the compositor carries out

Runa only passes these on, and `runa/effects` checks in a session that they arrive:

| Setting | How |
|---|---|
| The screen magnifier, with scrolling to zoom | The GTK shell's `magnifier_sync.rs`, through a file in `$XDG_RUNTIME_DIR` |
| `org.tuna.shell.color-filter`, `org.tuna.shell.pointer shake-to-find`, `org.gnome.mutter overlay-key` and `auto-maximize` | With the keyboard's and pointers' settings (`runa/src/input_settings.rs`) |

The pointer is busy from when the dash, the app grid or search starts an app until its window is
there. An app that a key or a notification calls gets an activation token, with which it may come to
the front. Runa asks for it over a Wayland connection of its own (`runa/src/tokens.rs`).

## Sensors

Auto Rotate is there while the compositor would turn the screen: with an accelerometer, a screen of
its own and no keyboard in use. `org.tuna.shell.quick-settings auto-brightness` adds a menu to the
brightness slider, with GNOME's switch for the light sensor, while there is one. Both only write the
settings that the compositor and GNOME's settings daemon follow (`runa/src/sensors.rs`). The lock
screen doesn't have the hint of touch mode.

## Battery gauge

`org.tuna.shell.panel battery-gauge` draws the battery as a gauge in the top bar and quick settings,
in the GTK shell's colours and for the same levels (`battery_gauge_rules.rs`).

## Input methods

What an engine offers is only taken from the `ibus-daemon` of the `PATH`, only for the text field in
use, and never while the screen is locked (`runa/src/ibus_properties.rs`). The GTK shell has a button
of its own for it; Runa puts it in the input source menu, as GNOME does. A menu in a submenu is a
part of the submenu.

## Right to left

The user's locale says the direction, as in GTK (`runa/src/direction.rs`), and the compositor hears
of it for the hot corner and workspaces. The top bar, its menus, banners, the on-screen display, the
window menu, dialogs and the list of shortcuts are mirrored, with the icons that point somewhere. A
surface asks for it with `direction::read`. Not mirrored yet: the app grid, whose pages and drags
count from the left, the dash, search, the window switcher, and what asks for passwords.

## Services for other programs

Who may call `org.gnome.Shell` is the GTK shell's own list, in the same file
(`crates/shell-gtk/src/shell_callers.rs`), and so is the service (`shell_dbus.rs`).

| Service | Runa |
|---|---|
| `org.gnome.Shell`: on-screen display, search, app grid, monitor labels, reserved keys, version | As the GTK shell |
| `org.gnome.Shell.Introspect` | As the GTK shell: passed on to the compositor, which decides who may ask |
| `org.freedesktop.Notifications`, `org.gtk.Notifications` | The same code as the GTK shell |
| End-session dialog, keyring prompter, polkit, network and location agents | See [prompts](prompts.md) |
| Screenshots, idle time, displays, keyboard monitoring | The compositor's, with either shell |
| `org.gnome.Shell.AudioDeviceSelection` | The same code as the GTK shell, under a dialog of Runa's |
| `org.gnome.Shell.Brightness` (dimming when idle) | The same code as the GTK shell |
| `org.gnome.Shell.Wacom.PadOsd` | Missing |
| `org.kde.StatusNotifierWatcher` | The same code as the GTK shell, while the tray is on |
| `com.canonical.Unity.LauncherEntry`, extensions, Compass's windows | Missing |
| `org.gtk.MountOperationHandler` | Missing. It asks for passwords |
| `org.gnome.ScreenSaver` | Missing. It locks the session |
| `org.gnome.Shell.Screencast`, the portal for the camera and microphone switches | Missing. They are about consent to capture |

## Rules for new surfaces

1. A pure view in `panel.rs`, `overview.rs`, `popups.rs` or a file of its own; its look goes into
   `adw::shell`.
2. A headless test in `tests.rs` that clicks it and checks the `Cmd`s.
3. A row in `runa/parity.tsv` for a state both shells can be put in.
4. A role and an accessible name for every control. `scripts/tuna-agent snapshot` shows them.
