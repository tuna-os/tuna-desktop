The separate stock-custom-shortcuts session adds, edits, replaces and removes
custom shortcuts in the window of actual GNOME 51 Settings (Keyboard, View and
Customize Shortcuts, Custom Shortcuts), against the packaged compositor and GTK
shell, as an ordinary user with a private **dconf** backend.
`custom-shortcuts-run.sh` starts the nested compositor and Fedora 45's own
gsd-media-keys 51, and `scripts/lib/tuna-stock-custom-shortcuts-proof.py` drives
Settings. Each command under test is a small script that appends its name to
`ran.txt`.

Every change is a real key event: Tab and the arrows reach the control found by
its accessible name and role, Return activates it, and Settings captures the
chord itself. The proof never writes `custom-keybindings`; a separate
`gsettings get` only reads it. A bus monitor tells when gsd-media-keys holds a
chord, so that each check needs a single press. V-STOCK-CUSTOM-SHORTCUTS checks,
in order:

- **Before Add:** no custom shortcut exists and the chord runs nothing.
- **Add:** a name, a command and a captured chord. With Settings closed, the
  chord runs the command exactly once.
- **Edit:** another chord. The old one runs nothing, the new one runs the
  command once, while Settings still has the focus.
- **Conflict:** a second shortcut captures the chord that the first one holds.
  Nothing runs meanwhile and the shell asks nothing: like GNOME Shell it lets
  Settings inhibit its shortcuts. Settings names the first shortcut as the
  holder; after Add only the second command runs and the first row shows
  Disabled.
- **Restart:** Settings, gsd-media-keys, the compositor and the shell stop and
  start again on the same configuration directory. The saved shortcut runs with
  nobody touching the setting, and the reopened page lists both.
- **Remove:** the chord runs nothing and the path leaves `custom-keybindings`,
  then the same for the last one.

Settings 51.0 differs from older descriptions of it in two ways. It has no
button named Replace: Add (or Done, when editing) replaces after the conflict
text. It has no Reset for a custom shortcut either: `cc_keyboard_item_is_value_default`
always holds for one, so its row never reveals the Reset Shortcut button. The
proof checks that Tab does not reach one there.

Accessibility trees, compositor states, screenshots, `bus.jsonl` and logs stay in
the `stock-custom-shortcuts` artifact subdirectory, including on failure.

This is a nested packaged session with Fedora 45's Settings and gsd-media-keys,
not the shipped image, and no login happens: Add, a press across a reboot and
login, and Remove on the installed image are V-CUSTOM-SHORTCUTS
([vm-lifecycle.md](../../docs/vm-lifecycle.md)). The lock screen and an absent
gsd-media-keys are covered by G-GSD-CUSTOM-LOCK and G-GSD-CUSTOM-RESTART.

Primary control references:
https://github.com/GNOME/gnome-control-center/blob/51.0/panels/keyboard/cc-keyboard-shortcut-editor.c
https://github.com/GNOME/gnome-control-center/blob/51.0/panels/keyboard/cc-keyboard-shortcut-page.blp
https://github.com/GNOME/gnome-shell/blob/51.0/js/ui/inhibitShortcutsDialog.js
