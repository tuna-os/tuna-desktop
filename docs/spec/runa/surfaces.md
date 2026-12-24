# Runa Tuna: surfaces

"Done" was tried in a session, and is in the [pixel comparison](parity.md) except for the
on-screen display. "Missing" is against `tuna-shell-gtk`.

| Surface | Done | Missing |
|---|---|---|
| Top bar | Activities with workspace dots, clock in GNOME's formats, input source with its menu, system button | An IBus engine's own settings in the input source menu, tray, extensions, privacy and battery indicators, fading over maximised windows |
| Quick settings | Sound with its outputs, microphone, brightness, networks, Bluetooth, power mode, Dark Style, Night Light, Do Not Disturb, Caffeine, screenshot, Tuna Settings, lock, power menu | Mobile networks, privacy switches, printers, window layouts, the sound when the volume changes; brightness of one screen only |
| Calendar | Month, change month, notifications with actions, Clear, Add World Clocks | Events, world clocks, weather, media controls, first day of the week from the locale |
| Banners | Text, icon, actions, close; critical ones stay | Stacks per app, images, markup, replies |
| Search | Installed apps, ranked as the GTK shell does | Search providers, calculator, settings, windows |
| Dash | Pinned and running apps, running dots, Show Apps | Menus, dragging, tooltips, the dock |
| App grid | All other apps by name | Pages, folders, dragging, menus |
| Window previews | Icon, title, close button | Keyboard navigation, fading in |
| Alt+Tab | Windows with icon and title | Previews, several windows of an app as one |
| Workspace popup, on-screen display | Both | Per-monitor display |
| Window menu | All of its rows | |
| Dialogs | Log out, restart and power off, Run a Command, a window that doesn't answer, keep display changes | Tab completion in Run a Command; only the newest window that doesn't answer |
| Shortcuts | GNOME's for windows, workspaces, volume, brightness and screenshots | Those of other programs |
| Screenshots | The whole screen, by key or button | Choosing a part, recording |
| Input source switcher | Super+Space and Shift+Super+Space, with each source's short name | |
| Input methods | IBus engines as sources, candidates with paging, at the text cursor | Engine settings |
| On-screen keyboard | GNOME's layouts, shift and its lock, more characters, emoji, input sources, the edge swipe | On the lock screen, the arrow of its popups, word suggestions |
| Shortcuts overlay | | Everything |
| Lock screen | Clock, password, messages, one per monitor | [Security review](lock-screen.md), power menu, login options, notifications |
| Passwords and permission | polkit, networks, keyrings, location, shortcuts | [Security review](prompts.md), the user's picture |

While IBus runs, characters that the current layout has no key for (accented letters under a key,
emoji) don't arrive from the on-screen keyboard of either shell: IBus hands them back to the
compositor, which can only press keys. They do arrive with `TUNA_IBUS=0`.

The bar, menus and dialogs follow when a monitor is unplugged. Banners, menus, dialogs, the
on-screen display and the lock screen move as GNOME's do when they come; menus go without.

Also missing across all surfaces: blur, high contrast and large text, translations, and the
`org.gnome.Shell` D-Bus service (which programs use to show the on-screen display and to reserve
shortcuts).

## Rules for new surfaces

1. A pure view in `panel.rs`, `overview.rs`, `popups.rs` or a file of its own; its look goes into
   `adw::shell`.
2. A headless test in `tests.rs` that clicks it and checks the `Cmd`s.
3. A row in `runa/parity.tsv` for a state both shells can be put in.
4. A role and an accessible name for every control. `scripts/tuna-agent snapshot` shows them.
