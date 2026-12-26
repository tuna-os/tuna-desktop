# Accessible bounds inside padded containers

GTK 4.22 builds a widget's window-relative accessible bounds by adding up its
position inside each parent. That position is measured from the parent's
content box, so every ancestor's CSS padding and border is left out, and
assistive technology is told the widget is up and left of where it is drawn
([#3312](https://github.com/tuna-os/tuna-desktop/issues/3312)). Margins are
counted.

To fix a container without moving anything, give it `padding: 0` and put the
space on its children as margins. Draw a border as an `outline` with
`outline-offset: -1px`, which takes no room. `popover.tuna-qs` in
`crates/shell-gtk/src/style.css` does both. The modal dialog cards
(`.modal-dialog`) give the space to their children. Where children can be
hidden, so that `:first-child` would miss the first one shown, one inner box
takes the margin instead (`.unlock-power-list`,
`.login-dialog-auth-menu-list`). GTK counts a CSS margin
inside a widget's size request, so a child that asks for a width has to add its
margins to it (`close_dialog.rs`).

`QS-BOUNDS`, `DIALOG-BOUNDS` and `MENU-BOUNDS`
(`crates/shell-gtk/src/a11y_text_tests.rs`) hold the quick-settings buttons
and toggle menu items, the dialogs' buttons, entries and check buttons, and
the buttons, entries, search entries, list rows and message cards of the date
menu, clipboard history, layout tour, shortcuts overlay, notification banner,
tray, dwell, app and window menus, lock screen, parental controls shield,
screenshot UI and dock previews to their drawn positions, with the
switchers' items, the dash, app grid, folder dialog, input method candidates
and the on-screen keyboard's keys and popups. `GREETER-BOUNDS`
(`crates/greeter/src/bounds_tests.rs`) does the same for the login screen's
buttons, entries, check buttons and user rows, the entry's text, the peek
icon, the choice list, web login, the timed-out conflict notice and the
on-screen keyboard.

## Measured offsets

Shell surfaces, GTK 4.22.5, text scale 1. An offset is the reported position
minus the drawn one, in pixels (x, y). Widgets measured: buttons, entries,
switches, scales and check buttons that the surface showed under test, and
the switchers' items and candidate rows.

| Surface | Containers (left, top inset) | Offset | Status |
|---|---|---|---|
| Quick settings | popover contents (19, 19) | (-19, -19) | Fixed |
| Quick settings toggle menus: items shown under test | `.qs-menu` (13, 13) | (-13, -13) | Fixed |
| Notification banner: expand and close | `.message.banner` (7, 7), `.message-header` (6, 0) | (-13, -7) | Fixed |
| Notification banner: action button | `.message.banner` (7, 7) | (-7, -7) | Fixed |
| Tray menu (items and a submenu), dwell chooser and app menu | popover contents (7, 7) | (-7, -7) | Fixed |
| Window menu | `.popup-menu-content` (7, 7) | (-7, -7) | Fixed |
| Lock screen: power rows | `.unlock-power-rows` (6, 6) | (-6, -6) | Fixed |
| Lock screen: Login Options menu | `.login-dialog-auth-menu-button-popup` (18, 18) | (-18, -18) | Fixed |
| Lock screen: media controls | `.message.media-message` (17, 13) | (-17, -13) | Fixed |
| Lock screen: choice list rows and web login buttons | none | (0, 0) | Already correct |
| Date menu: message header | contents (7, 7), `.calendar-area` (4, 4), `.message` (7, 7), `.message-header` (6, 0) | (-24, -18) | Fixed |
| Date menu: media controls | contents, `.calendar-area`, `.message` (7, 7), `.message-box` (6, 6) | (-24, -24) | Fixed |
| Date menu: group header | contents, `.calendar-area`, `.message-group-header` (6, 6) | (-17, -17) | Fixed |
| Date menu: list controls | contents, `.calendar-area`, `.message-list-controls` (12, 12) | (-23, -23) | Fixed |
| Date menu: calendar | contents, `.calendar-area`, `.calendar` (1, 1) | (-12, -12) | Fixed |
| Date menu: other | contents, `.calendar-area` | (-11, -11) | Fixed |
| Clipboard history: items | contents (7, 7), `.clipboard-content` (6, 6), `.clipboard-item` (6, 6) | (-19, -19) | Fixed |
| Clipboard history: other | contents, `.clipboard-content` | (-13, -13) | Fixed |
| End-session, uninstall, polkit, keyring, network, close, audio device, consent, display change, keyboard accessibility and welcome dialogs: buttons | `.modal-dialog` (24, 24), button box (0, 6) | (-24, -30) | Fixed |
| Run a Command, uninstall, polkit, keyring, network and audio device dialogs: content | `.modal-dialog` (24, 24), content box (0, 12) | (-24, -36) | Fixed |
| Mount password dialog | content box (0, 12) | (0, -12) | Fixed |
| Layout tour | `.layout-tour` (19, 19) | (-19, -19) | Fixed |
| Shortcuts overlay header | `.tuna-shortcuts-header` (18, 12) | (-18, -12) | Fixed |
| Shortcuts overlay modifiers | `.tuna-shortcuts-modifiers` (18, 0) | (-18, 0) | Fixed |
| Shortcuts overlay categories | `.tuna-shortcuts-sidebar` (6, 6) | (-6, -6) | Fixed |
| Shortcuts overlay results | `.tuna-shortcuts-results` (18, 12) | (-18, -12) | Fixed |
| Screenshot UI: mode, capture and pointer buttons | `.screenshot-ui-panel` (19, 19) | (-19, -19) | Fixed |
| Screenshot UI: photo and video switch | `.screenshot-ui-panel` (19, 19), `.screenshot-ui-shot-cast-container` (3, 3) | (-22, -22) | Fixed |
| Screenshot UI: close button | none | (0, 0) | Already correct |
| Dock previews: windows and close buttons | popover contents (7, 7) | (-7, -7) | Fixed |
| Lock screen: parental controls shield | none | (0, 0) | Already correct |
| App, window and thumbnail switchers: items | `.switcher-list` (13, 13) | (-13, -13) | Fixed |
| Ctrl+Alt+Tab, monitor and input source switchers: items | `.switcher-list` (13, 13) | (-13, -13) | Fixed |
| App grid: tiles and page controls | none | (0, 0) | Already correct |
| Folder dialog: name entry and rename button | `.app-folder-dialog` (1, 0), `.folder-name-container` (36, 24) | (-37, -24) | Fixed |
| Folder dialog: app tiles | `.app-folder-dialog` (1, 0) | (-1, 0) | Fixed |
| Dash | `.overview-dash` (10, 12) | (-10, -12) | Fixed |
| Dock on a side edge | `.overview-dash` (12, 10) | (-12, -10) | Fixed |
| IBus candidates: rows | `.candidate-popup-content` (7, 7) | (-7, -7) | Fixed |
| IBus candidates: page buttons, vertical | `.candidate-popup-content` (7, 7), `.candidate-page-button-box` (0, 12) | (-7, -19) | Fixed |
| IBus candidates: page buttons, horizontal | `.candidate-popup-content` (7, 7), `.candidate-page-button-box` (12, 12) | (-19, -19) | Fixed |
| On-screen keyboard (lock screen's widget, shared with the session): keys | `.key-container` (4, 4) | (-4, -4) | Fixed |
| Keyboard popup: extended keys | popover contents (9, 9), `.key-container` (4, 4) | (-13, -13) | Fixed |
| Keyboard popup: language menu | popover contents (9, 9) | (-9, -9) | Fixed |
| Keyboard emoji panel: keys | `.key-container` (4, 4) | (-4, -4) | Fixed |

Login screen surfaces, GTK 4.22.5, text scale 1. The greeter's High Contrast
style gives the same offsets.

| Surface | Containers (left, top inset) | Offset | Status |
|---|---|---|---|
| Panel: keyboard indicator and quick settings buttons | `.login-screen-panel` (8, 0) | (-8, 0) | Fixed |
| User list: user rows and "Not listed?" | `.login-dialog-user-selection-box` (0, 4em) | (0, -59) | Fixed |
| Quick settings popover: power button and Power Off menu items | popover contents (19, 19) | (-19, -19) | Fixed |
| Accessibility popover: toggles | popover contents (19, 19) | (-19, -19) | Fixed |
| Login Options popover: mechanism and session buttons | popover contents (9, 9) | (-9, -9) | Fixed |
| Keyboard popover: input sources | popover contents (9, 9) | (-9, -9) | Fixed |
| End-session dialog: buttons | `.modal-dialog-button-box` (24, 0) | (-24, 0) | Fixed |
| Prompt: entry text and password peek icon | entry (12, 0) | (-12, 0) | Fixed |
| Prompt: Back, the entry and the next button | none | (0, 0) | Already correct |
| Bottom button group: Login Options and accessibility buttons | none (spaced by margin, #3241) | (0, 0) | Already correct |
| Conflicting-session dialog: buttons | none | (0, 0) | Already correct |
| Prompt: choice list rows and web login buttons | none | (0, 0) | Already correct |
| Timed-out conflict notice: close button, left to right (right to left) | `toast` (12, 6) ((6, 6)) | (-12, -6) ((-6, -6)) | Fixed |
| On-screen keyboard: keys | `.key-container` (4, 4) | (-4, -4) | Fixed |
| On-screen keyboard: extended keys popup | popover contents (9, 9), `.key-container` (4, 4) | (-13, -13) | Fixed |

The avatar, name and timed-login bar inside a user row still sit under the
row's 9px padding; they are not controls and are not measured.

The shortcuts overlay's footer (the tour buttons, hidden under test) uses the
same margins but is not measured.

The screenshot UI's window selector is recorded, not measured: its buttons are
built only from pictures of windows, which a live compositor captures.

The keyboard popups keep GTK's arrow. Their border is now an outline, which
goes around the box only, so the arrow is expected to lose its 1px edge; this
was not checked by eye.

## Recorded, not measured

- Screenshot UI's window selector: see above.
- Docks on further monitors: they are built only for a second `GdkMonitor`,
  which the test's X server does not have. They share the dash's box and
  style rules (`dash_background` in `overview.rs`).
