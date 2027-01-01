# P-EX-SHORTCUTS

**Behavior:** Tuna extra (no GNOME 51 equivalent): a desktop-wide keyboard shortcuts overlay on Super+? (`org.tuna.shell.keybindings show-keyboard-shortcuts`, default `['<Super>question']`), like an app's Ctrl+? window

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-SHORTCUTS-OVERLAY
- proof:SHORTCUTS-LAYOUT
- cargo:a_rows_keys_wrap_only_when_they_do_not_fit
- cargo:a_rows_title_is_not_squeezed_by_its_keys
- runa:chords_become_key_caps_modifiers_first
- runa:the_overlay_key_defaults_to_super_question_and_follows_the_schema
- runa:super_question_is_free_in_gnome_51_and_dakota
- runa:rows_merge_per_action_and_follow_rebinding
- runa:scroll_mode_rows_follow_the_strip_keybindings
- runa:scroll_mode_rows_say_what_the_compositor_does
- runa:in_scroll_mode_a_chord_the_strip_takes_is_not_gnomes
- runa:in_scroll_mode_the_swipes_follow_the_strip_settings
- runa:in_scroll_mode_the_list_reads_and_watches_the_swipe_settings
- runa:in_scroll_mode_a_lone_windows_arrows_stay_gnomes
- runa:in_scroll_mode_the_compositor_keeps_super_up_and_down
- runa:in_scroll_mode_the_switcher_and_the_toggle_keep_their_chords
- runa:in_scroll_mode_the_shells_own_rows_lose_a_chord_the_strip_takes
- cargo:every_wheel_step_with_super_is_bound_once
- runa:search_matches_descriptions_keys_and_gestures_across_categories
- runa:a_held_modifier_lights_the_shortcuts_that_use_it
- runa:gsd_keys_fold_their_static_twin_and_skip_what_tuna_lists
- runa:every_action_and_category_has_words
- cargo:shifted_keysyms_grab_with_shift_held_like_mutter
- cargo:only_the_shortcuts_overlay_follows_the_current_monitor
- proof:S-RUNA-PROGRAMS

**Evidence:**

`crates/shell-common/src/shortcuts_overlay.rs`: a libadwaita card modelled on ChromeOS's shortcut viewer (category sidebar: Popular, Windows, Workspaces, Overview & Apps, Tiling & Scroll Mode, System, Media & Hardware Keys, Custom Shortcuts; search over descriptions, keys and gestures; chords as key caps; holding or selecting Super/Ctrl/Alt/Shift lights the shortcuts using it).
Rows come from the bindings the shell grabs, read live from `org.gnome.shell.keybindings`, `org.gnome.desktop.wm.keybindings`, `org.gnome.mutter.keybindings`, gsd's media keys and custom shortcuts, so Dakota's/Bluefin's dconf defaults and user rebinds show as set, and an open overlay follows a rebind;
scroll mode's shortcuts, read live from `org.tuna.shell.strip.keybindings`, and its wheel binds, from the table the compositor dispatches from (`crates/shell-control-schema/src/scroll_chords.rs`), are marked and the three-finger and edge gestures listed.
In Scrolling the list describes that layout (#3893): a chord a strip key takes is not listed on a GNOME, Super+Return or custom row, and one the switcher or Super+Shift+T takes first is not listed on the strip's row (a row with no chord or gesture left is dropped), except that a column of one window leaves Up to Maximize and Down to Restore; the compositor keeps those arrows with Super (not with Ctrl and no Alt), so no other grab or custom row lists them; Focus the column on the left/right is Popular; and the swipes and their finger counts are the ones the compositor takes under the `org.tuna.shell.strip` swipe settings ([touchpad swipes](../niri-parity.md#touchpad-swipes)), with no sideways workspace swipe unless `touchpad-swipe` is `gnome`;
`runa/scrolling` (runa-gpu.yml) opens Super+? there and checks those rows.
Each row is a labelled accessible row whose description speaks its chords.
Escape or its own key closes it;
the compositor opens the `tuna-shortcuts` layer on the pointer's (else focused window's) monitor.
The compositor now matches a Shift-level keysym grab (`<Super>question`) with Shift held, as Mutter resolves it.
The card asks for 860×580 or what unwrapped chords need, shrinks to a smaller output or with Large Text, and wraps a row's chords before they squeeze its label (#2245).
G-SHORTCUTS-OVERLAY drives real X11 keys in the nested session and checks the card's bounds against the 1280×800 output at text scale 1.5;
SHORTCUTS-LAYOUT lays the card out at 1024×768 too.
`share/gnome-control-center/keybindings/50-tuna-shell.xml` lists the key in Settings > Keyboard (System);
the Ohio image must install it.
Not proven: the multi-monitor placement (unit-tested only), Orca speech of the rows, and an installed image
In a headless Runa session: Super+? opens and closes the list, and a shortcut can be searched for (S-RUNA-PROGRAMS, `runa/programs`).
