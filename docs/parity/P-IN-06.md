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
- proof:G-INPUT-SOURCE-IBUS
- proof:G-INPUT-SOURCE-IBUS-PASSWORD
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
- cargo:input_source_changes_reach_only_minor96_ahead_of_later_results
- cargo:an_input_source_change_counts_only_with_no_command_outstanding
- cargo:usable_sources_are_the_keymaps_xkb_layouts
- cargo:engine_descriptions_decode_in_libibus_field_order
- cargo:malformed_engine_descriptions_are_left_out
- cargo:engine_names_and_layouts_follow_keyboard_js
- cargo:source_positions_map_to_xkb_layouts_and_back
- cargo:an_ibus_source_joins_switching_and_sets_the_engine
- cargo:an_engine_without_a_layout_shows_the_layout_it_types_with
- cargo:a_saved_ibus_entry_survives_until_ibus_answers
- cargo:an_engine_ibus_does_not_know_is_left_out
- cargo:xkb_only_sources_leave_the_ibus_engine_alone
- cargo:per_window_restores_an_ibus_source
- cargo:a_password_field_drops_the_ibus_sources_and_restores_their_order
- cargo:a_source_picked_in_a_password_field_stays_the_most_recent
- cargo:a_password_field_changes_nothing_without_both_kinds_of_source
- cargo:a_repeated_content_type_does_nothing
- cargo:ibus_going_away_ends_the_password_state
- cargo:a_sources_change_in_a_password_field_applies_on_restore
- cargo:a_password_field_leaves_each_windows_source_alone
- cargo:a_content_type_from_an_untrusted_sender_is_refused
- cargo:a_left_fields_context_ends_its_content_type_before_the_focus
- cargo:an_ibus_source_shows_its_engines_names
- cargo:a_newer_engine_supersedes_an_older_reply_and_failure_falls_back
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
- proof:V-STOCK-CUSTOM-SHORTCUTS
- cargo:settings_alone_inhibits_without_a_prompt
- proof:V-CUSTOM-SHORTCUTS
- proof:V-NUMLOCK-PERSIST

**Evidence:**

Input sources, XKB options and repeat settings are live (G-SETTINGS-INPUT, G-A11Y-KEYMAP).
The GTK shell runs gnome-shell 51.0's InputSourceManager (`crates/shell-gtk/src/input_sources.rs`): sources are kept most recent first, seeded from and saved to `mru-sources`;
Super+Space opens GNOME's switcher popup (a quick tap flips to the second most recent source, held presses step, releasing the modifier picks — also when it is released before the popup holds the keyboard, which the popup checks each time it takes the keyboard; another shell popup or the lock screen steps by position);
with `per-window` each window and the overview restore their own source and new windows start on the first (G-INPUT-SOURCE-MRU, G-INPUT-PER-WINDOW).
The shell sets the compositor's layout by index (`SetInputSource`, wire 0.96) on every activation, so a restarted shell puts it on the source it shows;
a layout an XKB group toggle such as `grp:caps_toggle` locks is reported back (`InputSourceChanged`) and becomes the shell's current source, in the MRU order, the window's memory and the panel (G-INPUT-SOURCE-SYNC).
The compositor keeps Num Lock, Caps Lock and the active layout across keymap reloads as mutter does (additive Smithay patch), restores `numlock-state` at startup while `remember-numlock-state` is set and saves every change (`crates/compositor/src/numlock.rs`; G-NUMLOCK covers saving and reloads, startup restore is unit-tested).
Settings' custom shortcuts (`org.gnome.settings-daemon.plugins.media-keys custom-keybindings`) are run by gnome-settings-daemon 51's media-keys plugin, which the installed session starts and which grabs them through the shell's `org.gnome.Shell` `GrabAccelerators` as in GNOME;
the GTK proof's G-GSD-LAUNCHER covers a gsd launcher key and G-GSD-CUSTOM presses Bluefin's Ctrl+Alt+T through gsd's grab.
With real keys against the real gsd-media-keys, the GTK proof also makes GNOME Settings 51.0's own writes for Add, Edit, Reset and Remove Custom Shortcut (G-GSD-CUSTOM-SETTINGS), two shortcuts or a shell keybinding on one chord and Settings' Replace (G-GSD-CUSTOM-CONFLICT), the lock screen (G-GSD-CUSTOM-LOCK), and an absent then restarted gsd-media-keys reading the saved shortcuts (G-GSD-CUSTOM-RESTART).
`xkb-model` reaches the compositor's keymap through `InputSettings.xkb_model` (wire 0.65; a refused model falls back to the default).
The panel's keyboard indicator follows GNOME's `InputSourceIndicator` (`crates/shell-gtk/src/input_sources.rs`): the current source's short name in a panel button between accessibility and the system menu, hidden with fewer than two sources;
its menu lists the sources by xkeyboard-config name (GNOME's subscripted short names when two share one), with Show Keyboard Layout and Keyboard Settings (G-INPUT-PANEL).
IBus sources take part in all of this once IBus describes their engines (`GetEnginesByNames`, then `ActiveEngines` for engines a running program registered); unknown engines, and all of them while IBus is away, are left out, and `mru-sources` is not saved until IBus has answered.
Choosing one makes it IBus's global engine and uses the XKB source with the engine's layout, else the first; choosing an XKB source sets `xkb:us::eng`; the lock screen's position switch skips IBus sources, and an XKB-only session leaves IBus's engine alone (G-INPUT-SOURCE-IBUS).
The G-GSD-CUSTOM gates make GNOME Settings' writes; V-STOCK-CUSTOM-SHORTCUTS drives the window of the unmodified GNOME 51 Settings with real keys, in a nested packaged session with Fedora 45's gsd-media-keys: Add, Edit, a conflict that takes the chord from its holder, a restart of the whole desktop, and Remove.
As in GNOME Shell, Settings inhibits the shell's shortcuts without a prompt while it reads a chord (`crates/shell-gtk/src/shortcut_consent.rs`).
As GNOME does (keyboard.js `_ibusSetContentType`), the shell drops the IBus sources while a password field has the focus: the most recent XKB source is current, IBus's engine is `xkb:us::eng`, the panel and the switcher list the XKB sources only and `mru-sources` is not saved;
the next field, or none, brings the sources, their order and the window's own source back, and with IBus sources only nothing changes (G-INPUT-SOURCE-IBUS-PASSWORD).
Two installed-image gates exist for what is left (`scripts/lib/vm_custom_shortcuts.py`).
V-CUSTOM-SHORTCUTS is written to add a shortcut in the image's GNOME Settings with real keys, press it before and after a real reboot and login with the image's gsd-media-keys, and remove it in Settings; Edit, conflicts, the lock screen and an absent gsd-media-keys are proven in the nested sessions above, not on the installed image.
V-NUMLOCK-PERSIST is written to turn a remembered Num Lock on with a real key before the same reboot and to read it on in the next session's compositor.
Open: V-CUSTOM-SHORTCUTS and V-NUMLOCK-PERSIST have not yet run on the installed image (proof lanes run on main), and the row moves to `pass` once a main `marlin-vm` run records both as pass ([#346](https://github.com/tuna-os/tuna-desktop/issues/346))
