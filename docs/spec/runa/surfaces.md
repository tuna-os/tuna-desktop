# Runa Tuna: surfaces

"Done" was tried in a session, and is in the [pixel comparison](parity.md) except for the
on-screen display. "Missing" is against `tuna-shell-gtk`.

| Surface | Done | Missing |
|---|---|---|
| Top bar | Activities with workspace dots, clock in GNOME's formats, accessibility and system buttons | Input source, tray, extensions, privacy and battery indicators, fading over maximised windows |
| Quick settings | Sound with its outputs, microphone, brightness, networks, Bluetooth, power mode, Dark Style, Night Light, Do Not Disturb, Caffeine, screenshot, Tuna Settings, lock, power menu | Mobile networks, privacy switches, printers, window layouts, the sound when the volume changes; brightness of one screen only |
| Calendar | Month, change month, pick a day, notifications with actions, Clear, Add World Clocks | Events, world clocks, weather, media controls, first day of the week from the locale |
| Banners | Text, icon, actions, close; critical ones stay | Stacks per app, images, markup, replies |
| Search | Installed apps, ranked as the GTK shell does | Search providers, calculator, settings, windows |
| Dash | Pinned and running apps, running dots, Show Apps | Menus, dragging, tooltips, the dock |
| App grid | All other apps by name | Pages, folders, dragging, menus |
| Window previews | Icon, title, close button | Keyboard navigation, fading in |
| Alt+Tab | Windows with icon and title | Previews, several windows of an app as one |
| Workspace popup, on-screen display | Both | Per-monitor display |
| Window menu | All of its rows | |
| Dialogs | Log out, restart and power off, Run a Command, a window that doesn't answer, keep display changes | Tab completion in Run a Command; only the newest window that doesn't answer |
| Shortcuts | GNOME's for windows, workspaces, volume, brightness and screenshots | Those of other programs; Ctrl+Alt+Tab goes to the top bar without a choice of other parts |
| Screenshots | The whole screen, by key or button | Choosing a part, recording |
| On-screen keyboard, input methods, shortcuts overlay | | Everything |
| Lock screen | Clock, password, messages, one per monitor | [Security review](lock-screen.md), power menu, login options, notifications |
| Passwords and permission | polkit, networks, keyrings, location, shortcuts | [Security review](prompts.md), the user's picture |

The bar, menus and dialogs follow when a monitor is unplugged. Banners, menus, dialogs, the
on-screen display and the lock screen move as GNOME's do when they come; menus go without.

## Accessibility

- Every surface is a window with a name on the accessibility bus, and the one that has the keyboard
  is the active one. `runa/accessible` works them by role and name, and `runa/speech` checks what Orca
  says of them, with the words `scripts/tuna-orca-speech-proof` expects of the GTK shell.
- Super+Alt+S asks the compositor for Orca. A banner, the window chosen with Alt+Tab and the
  search result chosen with Tab are said without taking the keyboard; Super+N goes to the banner, Escape leaves it.
- Arrow keys walk the top bar, quick settings and the days of the calendar. A menu opened with a key
  gives the keyboard to its first control.
- High contrast has the colours of GNOME Shell's own high contrast style, which the GTK shell
  doesn't have. The compositor still draws the overview's background in the usual colour.
- Text follows `text-scaling-factor`, and what holds it grows. Without `enable-animations` nothing
  moves. All of it is `adw::shell::Look`, and follows the settings at once.

Also missing across all surfaces: blur, translations, and the
`org.gnome.Shell` D-Bus service (which programs use to show the on-screen display and to reserve
shortcuts).

## Rules for new surfaces

1. A pure view in `panel.rs`, `overview.rs`, `popups.rs` or a file of its own; its look goes into
   `adw::shell`.
2. A headless test in `tests.rs` that clicks it and checks the `Cmd`s.
3. A row in `runa/parity.tsv` for a state both shells can be put in.
4. A role and an accessible name for every control. `scripts/tuna-agent snapshot` shows them.
