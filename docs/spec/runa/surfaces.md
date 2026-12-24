# Runa Tuna: surfaces

"Done" was tried in a session, and is in the [pixel comparison](parity.md) except for the list of
shortcuts. "Missing" is against `tuna-shell-gtk`.

| Surface | Done | Missing |
|---|---|---|
| Top bar | Activities with workspace dots, clock in GNOME's formats, system button | Input source, tray, extensions, privacy and battery indicators, fading over maximised windows |
| Quick settings | Sound with its outputs, microphone, brightness, networks, Bluetooth, power mode, Dark Style, Night Light, Do Not Disturb, Caffeine, screenshot, Tuna Settings, lock, power menu | Mobile networks, privacy switches, printers, window layouts, the sound when the volume changes; brightness of one screen only |
| Calendar | Month in the user's language and week order, pick a day, its events, world clocks, weather; notifications grouped per app, with pictures, markup and links, Clear; media players with cover art | Week numbers |
| Banners | Text with markup and links, picture, actions, inline reply, expand, close, sound, per-app settings; critical ones stay, and one waits for a user who is away | Focusing the banner with a shortcut |
| Search | Installed apps, ranked as the GTK shell does | Search providers, calculator, settings, windows |
| Dash | Pinned and running apps, running dots, Show Apps | Menus, dragging, tooltips, the dock |
| App grid | All other apps by name | Pages, folders, dragging, menus |
| Window previews | Icon, title, close button | Keyboard navigation, fading in |
| Alt+Tab | Windows with icon and title | Previews, several windows of an app as one |
| Workspace popup, on-screen display | Both; levels over 100 %, labels; numbers on the monitors for Settings | The display on one given monitor |
| Window menu | All of its rows | |
| Dialogs | Log out, restart and power off, Run a Command, a window that doesn't answer, keep display changes | Tab completion in Run a Command; only the newest window that doesn't answer |
| Shortcuts | GNOME's for windows, workspaces, the overview, volume, brightness and screenshots; those of other programs; the list of all of them (Super+?) | Switching monitors (Super+P), Ctrl+Alt+Tab, magnifier zoom, going to a notification, input sources, the coding agent |
| Screenshots | The whole screen, by key or button | Choosing a part, recording |
| On-screen keyboard, input methods | | Everything |
| Lock screen | Clock, password, messages, one per monitor | [Security review](lock-screen.md), power menu, login options, notifications |
| Passwords and permission | polkit, networks, keyrings, location, shortcuts | [Security review](prompts.md), the user's picture |

The bar, menus and dialogs follow when a monitor is unplugged. Banners, menus, dialogs, the
on-screen display and the lock screen move as GNOME's do when they come; menus go without.

Also missing across all surfaces: blur, high contrast and large text.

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
| `org.gnome.Shell.AudioDeviceSelection` | Missing |
| `org.gnome.Shell.Brightness` (dimming when idle) | Missing |
| `org.gnome.Shell.Wacom.PadOsd` | Missing |
| `org.kde.StatusNotifierWatcher` | Missing until there is a tray: apps hide in one that says it is there |
| `com.canonical.Unity.LauncherEntry`, IBus panel, extensions, Compass's windows | Missing |
| `org.gtk.MountOperationHandler` | Missing. It asks for passwords |
| `org.gnome.ScreenSaver` | Missing. It locks the session |
| `org.gnome.Shell.Screencast`, the portal for the camera and microphone switches | Missing. They are about consent to capture |

## Rules for new surfaces

1. A pure view in `panel.rs`, `overview.rs`, `popups.rs` or a file of its own; its look goes into
   `adw::shell`.
2. A headless test in `tests.rs` that clicks it and checks the `Cmd`s.
3. A row in `runa/parity.tsv` for a state both shells can be put in.
4. A role and an accessible name for every control. `scripts/tuna-agent snapshot` shows them.
