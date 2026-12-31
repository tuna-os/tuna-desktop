# P-IN-07

**Behavior:** Busy (wait) cursor while an app launch's startup sequence is pending (#1193)

**Status:** partial

**Owner:** Deviation: shell launches carry no token to the app, so they complete by app id/WM class (mutter's `find_startup_sequence_by_wmclass` path) instead of by startup id; `StartupWMClass` is not parsed yet (owner: compositor)

**Tests:**

- proof:G-BUSY-CURSOR
- cargo:a_pending_launch_shows_the_wait_cursor_over_theme_cursors
- cargo:activation_tokens_are_startup_sequences_until_used
- cargo:app_launch_startup_sequences_reach_the_hub_outcome
- cargo:a_launch_is_pending_until_its_window_maps
- cargo:startup_wm_class_and_x11_names_complete_a_launch
- cargo:sequences_time_out_after_fifteen_seconds
- cargo:launches_and_new_windows_begin_a_startup_sequence_raises_do_not
- cargo:a_launch_begins_its_startup_sequence_under_the_bare_desktop_id
- proof:S-RUNA-EFFECTS

**Evidence:**

mutter 51 `compositor.c:1132-1146` (`CLUTTER_CURSOR_WAIT` while `meta_startup_notification_has_pending_sequences`), `meta-backend.c:2164-2177`, `startup-notification.c:39` (`STARTUP_TIMEOUT_MS` 15000), `meta-wayland-activation.c:154-196,328-375`, `meta-launch-context.c:129-189`.
Sequences: every minted xdg-activation token (completed on activation) and the shell's overview/dash/search launches (`BeginStartupSequence`, protocol 0.53, completed when a window of the app id or X11 class maps);
`crates/compositor/src/startup.rs`;
state file `startup`.
Nested proof G-BUSY-CURSOR: an overview search launch shows `wait` (cursor source `busy`) while the app holds its window back and clears when that window maps, well inside the 15 s timeout
In a headless Runa session: the pointer is busy while an app starts (S-RUNA-EFFECTS, `runa/effects`).
