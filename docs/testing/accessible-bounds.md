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
(`.modal-dialog`) give the space to their children. GTK counts a CSS margin
inside a widget's size request, so a child that asks for a width has to add its
margins to it (`close_dialog.rs`).

`QS-BOUNDS` and `DIALOG-BOUNDS` (`crates/shell-gtk/src/a11y_text_tests.rs`)
hold the quick-settings buttons, and the dialogs' buttons, entries and check
buttons, to their drawn positions.

## Measured offsets

Shell surfaces, GTK 4.22.5, text scale 1. An offset is the reported position
minus the drawn one, in pixels (x, y). Widgets measured: buttons, entries,
switches, scales and check buttons that the surface showed under test.

| Surface | Containers (left, top inset) | Offset | Status |
|---|---|---|---|
| Quick settings | popover contents (19, 19) | (-19, -19) | Fixed |
| Date menu: message header | contents (7, 7), `.calendar-area` (4, 4), `.message` (7, 7), `.message-header` (6, 0) | (-24, -18) | Open |
| Date menu: list controls | contents, `.calendar-area`, `.message-list-controls` (12, 12) | (-23, -23) | Open |
| Date menu: calendar | contents, `.calendar-area`, `.calendar` (1, 1) | (-12, -12) | Open |
| Date menu: other | contents, `.calendar-area` | (-11, -11) | Open |
| Clipboard history: items | contents (7, 7), `.clipboard-content` (6, 6), `.clipboard-item` (6, 6) | (-19, -19) | Open |
| Clipboard history: other | contents, `.clipboard-content` | (-13, -13) | Open |
| End-session, uninstall, polkit, keyring, network, close, audio device, consent, display change, keyboard accessibility and welcome dialogs: buttons | `.modal-dialog` (24, 24), button box (0, 6) | (-24, -30) | Fixed |
| Run a Command, uninstall, polkit, keyring, network and audio device dialogs: content | `.modal-dialog` (24, 24), content box (0, 12) | (-24, -36) | Fixed |
| Mount password dialog | content box (0, 12) | (0, -12) | Fixed |
| Layout tour | `.layout-tour` (19, 19) | (-19, -19) | Open |
| Shortcuts overlay header | `.tuna-shortcuts-header` (18, 12) | (-18, -12) | Open |
| Shortcuts overlay modifiers | `.tuna-shortcuts-modifiers` (18, 0) | (-18, 0) | Open |

"Open" rows are not fixed yet; none is known to be impossible.

## Not measured yet

These have padding or a border around controls in their stylesheets:

- Shell: quick-settings toggle menus (`.qs-menu`, 13px, inside the fixed
  popover), tray, dwell, app and window menus, dock and dash, app grid and
  folder dialog, dock previews, window switcher, screenshot UI, IBus candidate
  popup and on-screen keyboard popovers.
- Lock screen (`window.tuna-lock`): power rows and the authentication menu
  popup.
- Login screen (`crates/greeter/src/style.css`): the bottom button group,
  panel, quick-settings and accessibility popovers, user list and end-session
  dialog.
