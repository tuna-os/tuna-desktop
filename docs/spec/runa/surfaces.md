# Runa Tuna: surfaces

"Done" was tried in a session, and is in the [pixel comparison](parity.md) except for the
on-screen display. "Missing" is against `tuna-shell-gtk`.

| Surface | Done | Missing |
|---|---|---|
| Top bar | Activities with workspace dots, clock in GNOME's formats, system button | Input source, tray, extensions, privacy and battery indicators, fading over maximised windows |
| Quick settings | Dark Style, Night Light, Do Not Disturb | Sound, brightness, Wi-Fi, Bluetooth, power mode, Caffeine, screenshot, settings, power menu |
| Calendar | Month, change month, notifications with actions, Clear, Add World Clocks | Events, world clocks, weather, media controls, first day of the week from the locale |
| Banners | Text, icon, actions, close; critical ones stay | Stacks per app, images, markup, replies |
| Search | Installed apps, ranked as the GTK shell does | Search providers, calculator, settings, windows |
| Dash | Pinned and running apps, running dots, Show Apps | Menus, dragging, tooltips, the dock |
| App grid | All other apps by name | Pages, folders, dragging, menus |
| Window previews | Icon, title, close button | Keyboard navigation, fading in |
| Alt+Tab | Windows with icon and title | Previews, several windows of an app as one |
| Workspace popup, on-screen display | Both | Per-monitor display |
| Dialogs, consent, screenshots, window menu, on-screen keyboard, input methods, shortcuts overlay, display settings | | Everything |
| Lock screen, polkit, keyring | | Everything, on purpose: [lock-screen.md](lock-screen.md) |

Also missing across all surfaces: animations, blur, more than one monitor, high contrast and large
text, translations, and the `org.gnome.Shell` D-Bus service (which programs use to show the
on-screen display and to reserve shortcuts).

## Rules for new surfaces

1. A pure view in `panel.rs`, `overview.rs`, `popups.rs` or a file of its own; its look goes into
   `adw::shell`.
2. A headless test in `tests.rs` that clicks it and checks the `Cmd`s.
3. A row in `runa/parity.tsv` for a state both shells can be put in.
4. A role and an accessible name for every control. `scripts/tuna-agent snapshot` shows them.
