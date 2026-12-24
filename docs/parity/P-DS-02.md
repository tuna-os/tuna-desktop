# P-DS-02

**Behavior:** Display modes, refresh rate, rotation, mirroring and output disabling from GNOME Settings

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-DISPLAY-SETTINGS
- proof:D-MODES
- proof:D-MIRROR-DISABLE
- proof:D-LAYOUT-KEEP
- proof:D-VRR
- cargo:vrr_is_off_unless_the_flag_is_exactly_one
- cargo:vrr_wants_one_window_opaque_over_the_whole_output
- cargo:vrr_names_what_rules_it_out
- cargo:vrr_follows_the_fullscreen_window
- cargo:vrr_leaves_a_connector_without_support_alone
- cargo:vrr_asks_a_refusing_kernel_again_only_for_a_new_scene
- cargo:vrr_goes_off_when_the_first_commit_with_it_fails
- cargo:vrr_refused_off_stays_reported_on_until_the_kernel_takes_it
- cargo:vrr_goes_off_with_the_vt_the_mode_and_the_output
- cargo:vrr_stays_off_from_a_vt_switch_request_until_the_session_is_back
- cargo:vrr_returns_when_no_pause_follows_a_vt_switch_request
- cargo:vrr_is_reported_off_when_the_device_is_lost_before_the_reset
- cargo:vrr_off_refused_at_the_vt_switch_request_is_retried
- cargo:vrr_keeps_an_output_that_is_off_reported_so_across_a_vt_switch
- cargo:variable_refresh_reports_no_fixed_interval
- cargo:a_timed_update_waits_for_its_deadline_while_the_refresh_varies
- cargo:a_varying_refresh_elsewhere_leaves_the_primary_pacing_alone
- cargo:a_commit_timer_wakes_the_loop_at_its_deadline
- cargo:display_settings_requests_are_checked
- cargo:display_settings_apply_requested_modes_and_disabled_outputs
- cargo:display_rotation_validates_mutter_transforms
- cargo:display_config_signatures_match_mutter_xml
- cargo:current_state_lists_every_mode_like_mutter
- cargo:display_config_applies_and_announces_over_a_private_bus
- cargo:verify_rejects_what_mutter_rejects
- cargo:verify_accepts_modes_mirroring_and_disabling
- cargo:persistent_changes_await_confirmation_then_save_or_revert
- cargo:a_newer_apply_supersedes_the_pending_confirmation
- cargo:connector_modes_sort_and_deduplicate_like_mutter
- cargo:supported_scales_match_mutter_fractions
- cargo:sessions_start_with_the_stored_modes_mirrors_and_disabled_monitors
- cargo:modes_mirrors_and_disabled_monitors_round_trip_in_mutter_format
- cargo:saving_replaces_only_the_same_monitor_set
- cargo:rotation_round_trips_in_gnome_format
- cargo:rotation_change_repaints_and_resets_damage
- cargo:monitor_labels_unpack_settings_numbers_and_strings
- cargo:monitor_labels_are_per_caller_and_leave_with_them

**Evidence:**

`org.gnome.Mutter.DisplayConfig` follows Mutter 51 (`crates/compositor/src/display_config.rs`, `mutter.rs`): GetCurrentState lists every connector mode deduplicated and sorted as `meta_monitor_normal_generate_modes`, with Mutter's mode ids, `is-current`/`is-preferred`/`is-interlaced`, supported scales (`meta_monitor_calculate_supported_scales`) and DPI preferred scale;
ApplyMonitorsConfig checks the serial (stale = AccessDenied) and runs Mutter's verification;
verify/temporary/persistent behave as Mutter, a persistent change awaits GNOME Shell's "Keep these display settings?"
dialog (shell protocol 0.41) and reverts after 20 s or on Revert Settings, Keep Changes saves Mutter-format monitors.xml (modes, mirrors, `<disabled>`) to `~/.config/tuna/monitors.xml`.
On DRM, mode/refresh changes are atomic-tested before commit (all-or-nothing, failed commits roll back), outputs switch off and mirror;
D-MODES switches the vkms CRTC and observes the timeout revert.
On two vkms configfs connectors (`scripts/tuna-drm-dual`, kernel state read with KMS GET ioctls by `scripts/lib/drm_kms_readback.py`), D-MIRROR-DISABLE mirrors them (both CRTCs lit in one mode), disables one (connected, on no enabled CRTC, the other scanning out) and extends again, and D-LAYOUT-KEEP keeps a persistent mirror and then a persistent disable with Enter on the shell's dialog and starts the next session mirrored, then with the output off.
P-DS-03 adds capability-gated SDR/BT.2100 colour modes and commit-aware persistence;
its separate colour runtime qualification is recorded there.
`org.gnome.Shell` `ShowMonitorLabels`/`HideMonitorLabels` (allowlisted callers only) put a large label in the top-left corner of each named monitor, per caller as `osdMonitorLabeler.js` and dropped when the caller leaves the bus (`crates/shell-gtk/src/monitor_labels.rs`, `shell_dbus.rs`);
the call parsing and per-caller merge are unit-tested, the layer-surface drawing has no nested or VM gate yet ([#1187](https://github.com/tuna-os/tuna-desktop/issues/1187)).
Variable refresh rate is opt-in (`TUNA_VRR=1`, `crates/compositor/src/drm/vrr.rs`, [#2659](https://github.com/tuna-os/tuna-desktop/issues/2659)): on only while one opaque fullscreen window is all a capable output shows, with presentation feedback reporting a variable refresh and commit timers released at their own deadline, without repeated frames;
the decision, its transitions and a refused property change are unit-tested, while D-VRR (drm-smoke) shows only that the flag is harmless on vkms, which has no VRR, so VRR itself is unproven without a physical monitor;
Unproven/different: Mutter advertises a wl_output per mirrored monitor where Tuna advertises the leader only;
Mutter's synthesized fallback modes for `scaling mode` connectors, VRR modes, physical layout mode, underscanning and native-SDR colour mode 2 are not offered;
the nested output exposes only its window-size mode and cannot rotate, and rotation has no DRM runtime gate ([#340](https://github.com/tuna-os/tuna-desktop/issues/340), rotation from [#345](https://github.com/tuna-os/tuna-desktop/issues/345))
