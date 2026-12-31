# P-EX-LAUNCHER

**Behavior:** Launcher placement rule (Compass slice T1, opt-in via `org.tuna.shell.launcher app-ids`, default `[]`): a window whose verified `wp_security_context_v1` `app_id` is listed floats centred on the pointer's output above normal windows (below shell popups and the lock screen), stays out of the strip, Mosaic, Alt+Tab, overview, dock, `ext-foreign-toplevel-list` and attention, refuses tiling/maximize/fullscreen, takes focus on `present` with the GlobalShortcuts activation token, and returns focus to the previous window on close or unfocus without entering focus history

**Status:** deviation

**Owner:** Deliberate opt-in addition for Compass (default `[]` leaves GNOME 51 behaviour unchanged). Slices T2 (`org.tunaos.compass.Shell.Windows`) and T3 (clipboard paste) stay separate. Owner: compositor and shell; tracked in [#1686](https://github.com/tuna-os/tuna-desktop/issues/1686)

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-LAUNCHER-OFF
- proof:G-LAUNCHER-FLOAT
- proof:G-LAUNCHER-EXCLUSION
- proof:G-LAUNCHER-HOST-REFUSED
- proof:G-LAUNCHER-FOCUS-RETURN
- cargo:verified_launcher_floats_centred_on_pointer_output_and_never_tiles
- cargo:verified_launcher_excluded_from_strip_alt_tab_overview_dock_and_foreign_list
- cargo:verified_launcher_stacks_above_normal_and_always_on_top_windows
- cargo:verified_launcher_takes_focus_with_token_and_returns_focus_on_close_or_unfocus
- cargo:host_client_and_mismatched_sandbox_claiming_launcher_id_are_refused
- cargo:launcher_app_ids_defaults_empty_and_updates_live
- cargo:ship_schema_includes_launcher_app_ids_empty_by_default
- cargo:skip_taskbar_marks_removed_and_focus_changes_and_skips_reissue

**Evidence:**

`org.tuna.shell.launcher app-ids` (default `[]`; read live in `wm_preferences.rs`);
`windows.rs` matches strictly against `wp_security_context_v1` `app_id` (never `xdg_toplevel.set_app_id` or X11), centres floating on pointer output, stacks above Always on Top and below shell layers/popups, and excludes from strip/Mosaic/overview/dock/focus history;
`control.rs` and `protocols.rs` filter `skip_taskbar` from shell lists and `ext-foreign-toplevel-list`;
`shell_dbus.rs` includes `"activation-token"` on GlobalShortcuts `Activated` and `protocols.rs` mints tokens for the supervised shell without an input serial (`zwlr_layer_shell_v1` stays refused #1048).
Nested proof against a real `wp_security_context_v1` listener (`scripts/tuna-launcher-proof`, [compass-integration](../design/compass-integration.md))
