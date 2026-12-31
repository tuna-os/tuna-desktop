# P-ST-05

**Behavior:** Administrative lockdown (`org.gnome.desktop.lockdown`): disable command line, log out, user switching, lock screen and others

**Status:** pass

**Owner:** `org.gnome.ScreenSaver.Lock` under `disable-lock-screen` fails at once with an administrator-policy error, where gnome-shell 51.0's `LockAsync` never replies (it waits for a lock that `lock()` refuses), so callers do not hang to their D-Bus timeout; an unauthenticated `org.gnome.Shell.Screenshot` caller gets AccessDenied before the lockdown check, where GNOME checks lockdown first. Decision (#1209): both stay. The immediate `Lock` error is what gsd-power 51.1's synchronous `lock_screensaver` and other callers can act on, where GNOME's non-reply is a stall; `the_login_screen_takes_the_name_and_answers_inactive_without_a_lock` pins it. Authentication runs first because `refuse_without_disk` takes an already-authenticated `CaptureCaller`, so a caller that is neither the shell nor the portal learns only AccessDenied and nothing about `disable-save-to-disk`; `save_to_disk_lockdown_refuses_only_the_portal` pins the portal answer. GNOME Shell's developer run commands (`lg`, `rt`, `debugexit`, `check_cloexec_fds`) drive Looking Glass and the St theme of GNOME Shell's own GJS/St process, which Tuna Desktop does not embed, so `crates/shell-gtk/src/run_dialog.rs` deliberately runs those words as ordinary command lines (still gated by `disable-command-line`). Owner #1209

**Tests:**

- cargo:each_key_denies_exactly_its_action
- cargo:policy_unlock_restores_allowed_actions
- cargo:absent_keys_keep_current_values_never_reset
- cargo:command_booleans_parse_and_hung_backend_times_out
- cargo:inherited_writer_cannot_hold_the_post_exit_read_past_the_deadline
- cargo:lock_command_denied_under_lockdown_policy
- cargo:lockdown_policy_lift_restores_lock
- cargo:hub_lockdown_policy_reaches_sessions_and_restores
- cargo:live_lock_screen_key_reaches_sessions_and_keeps_the_other_keys
- cargo:a_change_of_the_key_arrives_as_an_event_and_an_unchanged_key_costs_no_wake
- cargo:of_several_changes_between_two_ticks_the_newest_wins
- cargo:without_settings_nothing_is_published
- cargo:a_stalled_settings_backend_never_delays_the_caller
- cargo:each_shell_key_hides_exactly_its_entry_point
- cargo:full_lockdown_hides_every_shell_entry_point
- cargo:keys_without_a_gnome_shell_consumer_touch_no_shell_widget
- cargo:policy_round_trips_through_memory_backend
- cargo:widgets_apply_entry_visibility
- cargo:disable_log_out_denies_every_session_ending_action_but_suspend
- cargo:can_shutdown_answers_like_gnome_session_51
- cargo:lockdown_hides_nested_menu_but_keeps_hardware_menu
- cargo:save_to_disk_lockdown_refuses_only_the_portal
- cargo:password_peek_follows_disable_show_password_live
- cargo:history_walks_and_keeps_the_typed_line_like_gnome
- runa:completion_takes_the_last_word_and_the_common_prefix
- cargo:failed_lines_fall_back_to_files_like_gnome
- cargo:spawn_errors_read_as_gnome_shows_them
- runa:gnome_51_defaults_without_the_schema
- proof:G-LOCKDOWN-LOG-OUT
- proof:G-LOCKDOWN-LOCK
- proof:G-LOCKDOWN-COMMAND-LINE
- proof:G-LOCKDOWN-SAVE-TO-DISK
- proof:G-LOCKDOWN-SHOW-PASSWORD
- proof:V-LOCKDOWN-SHOW-PASSWORD
- proof:V-LOCKDOWN-USER-SWITCH
- proof:V-LOCKDOWN
- proof:S-RUNA-POLICY

**Evidence:**

Each key's consumer follows gnome-shell 51.0, gnome-session 51.0 and gnome-settings-daemon 51.0 (`crates/shell-gtk/src/lockdown.rs`, `crates/compositor/src/lockdown.rs`).
`disable-lock-screen`: the shell hides Lock and refuses its button, Super+L, ScreenSaver.Lock, sleep and idle locks (screenShield.js `lock()`), and the compositor backstop refuses the `Lock` command, idle lock and the shell's session-lock request from its own live watch of the key (`crates/compositor/src/lockdown_settings.rs`);
a locked session never unlocks from policy (G-LOCKDOWN-LOCK, V-LOCKDOWN).
`disable-log-out`: Log Out…, Restart… and Power Off… leave the menu and are refused at open and fire, as gnome-session answers CanShutdown/CanReboot unavailable and refuses Logout;
Suspend stays (G-LOCKDOWN-LOG-OUT, V-LOCKDOWN).
`disable-command-line`: Alt+F2 opens GNOME's Run a Command dialog (`crates/shell-gtk/src/run_dialog.rs`: shell parsing on PATH, Ctrl+Return in the configured terminal, file fallback, Tab completion, `command-history`), refused per open while set (G-LOCKDOWN-COMMAND-LINE, V-LOCKDOWN).
`disable-show-password`: unlock prompt, polkit and network secret entries lose the peek icon and GTK's Show Text live and re-hide revealed text (`StPasswordEntry`, verified on Xvfb, nested G-LOCKDOWN-SHOW-PASSWORD, and installed V-LOCKDOWN-SHOW-PASSWORD).
`disable-save-to-disk`: shell screenshots stay on the clipboard, screencasts refuse to start (`Screencast Failed to Start` / `AccessDenied`), and the installed portal's `org.gnome.Shell.Screenshot` calls are refused (`AccessDenied: Saving to disk is disabled`) (G-LOCKDOWN-SAVE-TO-DISK, V-LOCKDOWN).
`disable-user-switching`: hides the power menu's `Switch User…` row and the lock screen's `Log in as another user` button live (`crates/shell-common/src/user_switch.rs`, `crates/shell-gtk/src/lock.rs`, V-LOCKDOWN-USER-SWITCH, V-LOCKDOWN).
`disable-application-handlers` has no GNOME 51 desktop consumer, so the shell no longer gates Settings/calendar launches on it.
V-LOCKDOWN boots a fresh GDM session on the installed Marlin image under an administrator-locked dconf system database locking all six keys and proves `gsettings writable` is false, user writes are refused, and every refusal holds ([#1209](https://github.com/tuna-os/tuna-desktop/issues/1209))
In a headless Runa session: the buttons to lock and to log out go and come back with the administrator's keys, and the shortcuts and other programs are refused too (S-RUNA-POLICY, `runa/policy`).
