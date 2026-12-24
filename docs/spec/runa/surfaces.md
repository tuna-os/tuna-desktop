# Runa Tuna: surfaces

"Done" was tried in a session, and is in the [pixel comparison](parity.md) except for the list of
shortcuts. "Missing" is against `tuna-shell-gtk`.

| Surface | Done | Missing |
|---|---|---|
| Top bar | Activities with workspace dots, clock in GNOME's formats, input source with its menu, accessibility and system buttons, other programs' [tray icons](#tray-icons) with their menus, what uses the microphone, the camera, the screen or the location, Stop Screen Sharing, the recording that goes on, a Thunderbolt device that is looked at, the battery with its percentage, and the smaller indicators | An IBus engine's own settings in the input source menu, extensions |
| Quick settings | Sound with its inputs and outputs and the sound when the volume changes, microphone, brightness, keyboard backlight, networks, mobile networks, Bluetooth, airplane mode, power mode, printers, window layouts, updates, Dark Style, Night Light, Do Not Disturb, Caffeine, screenshot, Tuna Settings, lock, power menu | The user's own order of the tiles |
| Calendar | Month in the user's language and week order, pick a day, its events, world clocks, weather; notifications grouped per app, with pictures, markup and links, Clear; media players with cover art | Week numbers |
| Banners | Text with markup and links, picture, actions, inline reply, expand, close, sound, per-app settings; critical ones stay, and one waits for a user who is away; Super+N opens it and goes to it | |
| Search | Installed apps, ranked as the GTK shell does; search providers in GNOME's order and with its settings, which include the calculator and Settings | Results of extensions |
| Dash | Pinned and running apps, running dots, Show Apps, menus, names, dragging to pin, move and unpin, [counts and progress](#counts-on-icons) of apps | The dock; Uninstall and store pages in menus |
| App grid | Pages by wheel, keys, arrows and dots; folders; menus; dragging to move, to make and fill folders, and to the dash | Items moving aside during a drag (a line shows the place), pages following fingers, dropping on another monitor |
| Window previews | Icon, title, close button, keyboard navigation | Fading in |
| Alt+Tab | Windows with icon and title | Previews, several windows of an app as one |
| Workspace popup, on-screen display | Both; levels over 100 %, labels; numbers on the monitors for Settings | The display on one given monitor |
| Window menu | All of its rows | |
| Dialogs | Log out, restart and power off, Run a Command with Tab completion, each window that doesn't answer, keep display changes, which audio device was plugged in | |
| Shortcuts | GNOME's for windows, workspaces, the overview, volume, brightness (of all monitors or the one with the pointer), switching monitors (Super+P) and screenshots; those of other programs; the list of all of them (Super+?) | A choice of parts with Ctrl+Alt+Tab, magnifier zoom, the coding agent |
| Screenshots | An area, a monitor or a window, with GNOME's keys; the whole screen or the focused window at once; only to the clipboard where saving is forbidden; [recording](#recording) an area or a monitor | Open in Gradia; the pointer in a picture, as in the GTK shell |
| Buttons of a tablet | The picture of its pad with what each button does, and choosing that, from Settings and from the pad (`runa/src/pad_osd.rs`) | Not tried with a tablet |
| Input source switcher | Super+Space and Shift+Super+Space, with each source's short name | |
| Input methods | IBus engines as sources, candidates with paging, at the text cursor | Engine settings |
| On-screen keyboard | GNOME's layouts, shift and its lock, more characters, emoji, input sources, the edge swipe | On the lock screen, the arrow of its popups, word suggestions |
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

## Recording

The GTK shell's recorder (`crates/shell-gtk/src/screencast_recorder.rs`), so the same files, gate on
`disable-save-to-disk` and refusals. `runa/recording` checks what follows in a session.

- The red button with the time comes first: `runa/src/recording.rs` starts the recorder when the
  compositor says that the bar has shown it, and not at all when that takes over two seconds. So
  under a full-screen window, which covers the bar, nothing is recorded.
- The button, the shortcut that opens the tool for a recording, and the lock end it, each with a
  whole file. The compositor cuts every recording off at the lock by itself as well.
- `org.gnome.Shell.Screencast` refuses everybody, as in the GTK shell. Programs record through the
  desktop portal, which asks the user. The bar shows those with its orange icon, or with Stop Screen
  Sharing, and not with the red button.

It needs `gst-launch-1.0` with PipeWire's and VP8's plugins; without, the tool can't be put to
recording.

## Counts on icons

`com.canonical.Unity.LauncherEntry` of the apps on the session bus, read as the GTK shell's dock does
(`crates/shell-gtk/src/launcher_entries.rs`): a count, a progress and whether it is urgent, until
the app leaves the bus.

## Microphone and camera switches

Those of Settings aren't enforced by Runa yet. The GTK shell does it through PipeWire (`privacy.rs`,
which has no GTK in it) and tells the camera portal (`privacy_portal.rs`). Runa needs the `pipewire`
crate, the calls into the first that the GTK shell makes in `services.rs`, and the second without
GTK.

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
  moves. All of it is `adw::shell::Look`, and follows the settings at once.

Also missing across all surfaces: blur, and translations but for what follows.

Runa takes the language, first weekday and date formats of the user's locale (`runa/src/dates.rs`),
and its words from GNOME Shell's translations, as the GTK shell does: a text goes through `tr`, `ntr`
or `ptr` of `runa/src/words.rs`. The clock, calendar, notifications and banners do. The other
surfaces are still in English.

## Services for other programs

Who may call `org.gnome.Shell` is the GTK shell's own list, in the same file
(`crates/shell-gtk/src/shell_callers.rs`), and so is the service (`shell_dbus.rs`).

| Service | Runa |
|---|---|
| `org.gnome.Shell`: on-screen display, search, app grid, monitor labels, reserved keys, version | As the GTK shell, without a token to raise a window with `AcceleratorActivated` |
| `org.gnome.Shell.Introspect` | As the GTK shell: passed on to the compositor, which decides who may ask |
| `org.freedesktop.Notifications`, `org.gtk.Notifications` | The same code as the GTK shell |
| End-session dialog, keyring prompter, polkit, network and location agents | See [prompts](prompts.md) |
| Screenshots, idle time, displays, keyboard monitoring | The compositor's, with either shell |
| `org.gnome.Shell.AudioDeviceSelection` | The same code as the GTK shell, under a dialog of Runa's |
| `org.gnome.Shell.Brightness` (dimming when idle) | The same code as the GTK shell |
| `org.gnome.Shell.Wacom.PadOsd` | The same code as the GTK shell |
| `org.kde.StatusNotifierWatcher` | The same code as the GTK shell, while the tray is on |
| `com.canonical.Unity.LauncherEntry` | The same code as the GTK shell |
| `org.gnome.Shell.Screencast` | The same code as the GTK shell: [every caller is refused](#recording) |
| IBus panel, extensions, Compass's windows | Missing |
| `org.gtk.MountOperationHandler` | Missing. It asks for passwords |
| `org.gnome.ScreenSaver` | Missing. It locks the session |
| The portal for the camera and microphone switches | Missing. It is about consent to capture |

## Rules for new surfaces

1. A pure view in `panel.rs`, `overview.rs`, `popups.rs` or a file of its own; its look goes into
   `adw::shell`.
2. A headless test in `tests.rs` that clicks it and checks the `Cmd`s.
3. A row in `runa/parity.tsv` for a state both shells can be put in.
4. A role and an accessible name for every control. `scripts/tuna-agent snapshot` shows them.
