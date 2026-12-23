# P-IN-06

**Behavior:** Keyboard input-source policy (per-window sources, MRU), remembered Num Lock and custom shortcuts

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-SETTINGS-INPUT
- proof:G-A11Y-KEYMAP
- cargo:input_sources_become_one_keymap
- proof:G-INPUT-SOURCE-MRU
- proof:G-INPUT-PER-WINDOW
- proof:G-INPUT-SOURCE-SYNC
- proof:G-INPUT-PANEL
- proof:G-NUMLOCK
- cargo:mru_seeds_from_settings_then_follows_activations_like_gnome
- cargo:the_panel_lists_sources_and_hides_with_only_one
- cargo:the_panel_widget_follows_the_sources
- cargo:the_switcher_selects_the_second_most_recent_and_wraps
- cargo:the_release_check_picks_once_the_bindings_modifier_is_up
- cargo:per_window_restores_each_windows_source_and_starts_new_ones_first
- cargo:a_group_toggle_is_adopted_like_a_pick
- cargo:a_fresh_record_activates_its_own_source_by_index
- cargo:the_shell_sets_the_input_source_from_any_layout
- cargo:a_group_toggle_reports_the_input_source_once
- cargo:input_source_changes_reach_only_minor94_ahead_of_later_results
- cargo:an_input_source_change_counts_only_with_no_command_outstanding
- cargo:usable_sources_are_the_keymaps_xkb_layouts
- cargo:names_come_from_xkeyboard_config_rules
- cargo:keymap_reload_keeps_num_lock_and_the_active_layout
- cargo:restore_and_save_follow_mutter
- cargo:remembered_on_restores_then_changes_are_saved
- cargo:nothing_remembered_restores_nothing_and_writes_nothing
- cargo:a_toggle_before_the_restore_lands_wins
- cargo:semantic_map_changes_reset_but_repeat_and_aids_preferences_do_not
- proof:G-GSD-CUSTOM
- proof:G-GSD-CUSTOM-SETTINGS
- proof:G-GSD-CUSTOM-CONFLICT
- proof:G-GSD-CUSTOM-LOCK
- proof:G-GSD-CUSTOM-RESTART

**Evidence:**

Input sources, XKB options and repeat settings are live (G-SETTINGS-INPUT, G-A11Y-KEYMAP).
The GTK shell runs gnome-shell 51.0's InputSourceManager (`crates/shell-gtk/src/input_sources.rs`): sources are kept most recent first, seeded from and saved to `mru-sources`;
Super+Space opens GNOME's switcher popup (a quick tap flips to the second most recent source, held presses step, releasing the modifier picks — also when it is released before the popup holds the keyboard, which the popup checks each time it takes the keyboard; another shell popup or the lock screen steps by position);
with `per-window` each window and the overview restore their own source and new windows start on the first (G-INPUT-SOURCE-MRU, G-INPUT-PER-WINDOW).
The shell sets the compositor's layout by index (`SetInputSource`, wire 0.94) on every activation, so a restarted shell puts it on the source it shows;
a layout an XKB group toggle such as `grp:caps_toggle` locks is reported back (`InputSourceChanged`) and becomes the shell's current source, in the MRU order, the window's memory and the panel (G-INPUT-SOURCE-SYNC).
The compositor keeps Num Lock, Caps Lock and the active layout across keymap reloads as mutter does (additive Smithay patch), restores `numlock-state` at startup while `remember-numlock-state` is set and saves every change (`crates/compositor/src/numlock.rs`; G-NUMLOCK covers saving and reloads, startup restore is unit-tested).
Settings' custom shortcuts (`org.gnome.settings-daemon.plugins.media-keys custom-keybindings`) are run by gnome-settings-daemon 51's media-keys plugin, which the installed session starts and which grabs them through the shell's `org.gnome.Shell` `GrabAccelerators` as in GNOME;
the GTK proof's G-GSD-LAUNCHER covers a gsd launcher key and G-GSD-CUSTOM presses Bluefin's Ctrl+Alt+T through gsd's grab.
With real keys against the real gsd-media-keys, the GTK proof also makes GNOME Settings 51.0's own writes for Add, Edit, Reset and Remove Custom Shortcut (G-GSD-CUSTOM-SETTINGS), two shortcuts or a shell keybinding on one chord and Settings' Replace (G-GSD-CUSTOM-CONFLICT), the lock screen (G-GSD-CUSTOM-LOCK), and an absent then restarted gsd-media-keys reading the saved shortcuts (G-GSD-CUSTOM-RESTART).
`xkb-model` reaches the compositor's keymap through `InputSettings.xkb_model` (wire 0.65; a refused model falls back to the default).
The panel's keyboard indicator follows GNOME's `InputSourceIndicator` (`crates/shell-gtk/src/input_sources.rs`): the current source's short name in a panel button between accessibility and the system menu, hidden with fewer than two sources;
its menu lists the sources by xkeyboard-config name (GNOME's subscripted short names when two share one), with Show Keyboard Layout and Keyboard Settings (G-INPUT-PANEL).
Open: IBus sources take no part in switching (the keymap holds XKB sources and the shell drives no IBus engine).
The custom-shortcut gates make GNOME Settings' writes, not clicks in its window, and run nested with the host distribution's gsd-media-keys: the journey through the Settings window on the shipped session, across a login, is not yet exercised ([#346](https://github.com/tuna-os/tuna-desktop/issues/346))
