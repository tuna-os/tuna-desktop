# P-DS-04

**Behavior:** Touchscreens, touch output mapping and sensor-driven orientation with orientation lock

**Status:** partial

**Owner:** —

**Tests:**

- proof:D-TOUCH
- proof:D-ORIENT
- proof:G-AUTOROTATE
- proof:G-QS-AUTOROTATE-HIDDEN
- cargo:touchscreens_fall_back_to_the_builtin_panel
- cargo:touch_on_a_rotated_panel_lands_where_mutter_puts_it
- cargo:mutters_device_matrix_agrees_with_the_rendered_frame
- cargo:edid_twins_are_told_apart_by_the_connector
- cargo:display_tablets_find_their_screen_by_name_or_size
- cargo:touchscreen_settings_paths_follow_mutter
- cargo:per_device_paths_read_gnome_defaults_then_follow_live_changes
- cargo:orientation_lock_reads_the_settings_daemon_key
- cargo:sensor_strings_follow_mutter_51
- cargo:panel_orientation_is_managed_in_touch_mode_and_survives_the_lock
- cargo:orientation_changes_rotate_only_a_managed_builtin_panel
- cargo:sensor_poll_never_panics_without_a_bus
- cargo:the_sensor_client_reads_on_signals_and_flag_changes_only
- cargo:share_changes_wake_the_scan_once_per_change
- cargo:render_transforms_follow_smithay_damage_tracker
- cargo:rotated_scanout_damage_maps_into_buffer_pixels
- cargo:display_rotation_validates_mutter_transforms
- proof:D-TOUCH-EVENTS
- proof:D-TOUCH-MULTI
- proof:D-TOUCH-CANCEL
- proof:G-TOUCH-SHELL
- cargo:three_fingers_claim_after_sixteen_pixels_on_the_latest_finger
- cargo:vertical_pans_drive_the_overview_and_respect_action_modes
- cargo:two_or_four_fingers_never_pan
- cargo:touch_pans_move_gnomes_trackers_with_the_fingers
- cargo:bottom_edge_drag_claims_on_leaving_the_zone_and_completes_at_eighty_pixels
- cargo:edge_drag_cancels_like_shell_edge_drag_gesture
- cargo:edges_belong_to_the_touched_monitor
- cargo:device_cancel_ends_recognized_gestures
- cargo:each_sequence_stays_on_the_surface_it_began_on_and_is_framed
- cargo:a_compositor_claim_cancels_and_silences_the_fingers
- cargo:touch_while_locked_reaches_only_the_lock_surface
- cargo:any_fingers_serial_starts_a_drag_like_mutter
- cargo:a_stale_touch_serial_starts_no_drag
- proof:D-TOUCH-STRIP
- cargo:a_sideways_touch_drag_from_the_top_bar_claims_the_strip
- cargo:taps_and_vertical_touch_drags_on_the_top_bar_stay_the_shells
- cargo:top_bar_touch_drags_need_the_bar_and_the_scroll_mode_desktop
- cargo:the_strip_stays_under_a_touch_from_the_top_bar
- cargo:a_top_bar_touch_drag_cancels_the_bar_and_scrolls_the_strip
- cargo:four_fingers_pan_where_scroll_mode_tells_them_apart
- cargo:a_drag_down_from_the_top_edge_ends_fullscreen
- cargo:a_finger_on_the_overview_drags_at_once_or_scrolls_in_scroll_mode
- cargo:a_touch_hides_the_pointer_until_a_mouse_or_touchpad_moves
- proof:S-RUNA-TOUCH

**Evidence:**

Emulated per ADR 0008 (uinput touchscreen and tablet-mode switch on vkms, a mock iio-sensor-proxy on a private system bus; `scripts/tuna-drm-smoke`, CI lane drm-smoke, which edits to its touch fixtures select).
Touchscreens map to a monitor with Mutter 51's input mapper, shared with tablets (`crates/compositor/src/input_mapper.rs`, `drm/touch.rs`; `meta-input-mapper.c`): the per-device `org.gnome.desktop.peripherals.touchscreen output` (EDID triple, connector for twins), automatic EDID-name and size matching, and the built-in-panel fallback;
contacts go through the monitor's device matrix, so rotation follows the panel (`meta_monitor_manager_get_monitor_matrix`, `translate_coordinates_in_impl`);
absolute pointers span the unrotated desktop as in Mutter.
Orientation follows `meta-monitor-manager.c` and `meta-orientation-manager.c`: `PanelOrientationManaged` = touch mode, accelerometer and built-in panel (with PropertiesChanged, emitted as soon as either flag changes);
`orientation-lock` (`org.gnome.settings-daemon.peripherals.touchscreen`, produced by the GTK shell as `InputSettings.orientation_lock`) and an unmanaged panel inhibit tracking and release the claim, keeping the current rotation;
the signal-driven iio-sensor-proxy client reads the orientation only while it holds the claim;
changes apply as a temporary monitors configuration, never monitors.xml;
the initial portrait-panel case is handled.
The GTK shell's Auto Rotate quick toggle follows `autoRotate.js`/`systemActions.js`.
Built-in detection for vkms uses the proof-only `TUNA_PROOF_BUILTIN_CONNECTOR`.
Unproven: real touchscreens and accelerometers, multi-monitor touch mapping (vkms has one output), panel-orientation quirks (`meta_monitor_crtc_to_logical_transform`), and real-hardware touch qualification ([#345](https://github.com/tuna-os/tuna-desktop/issues/345)).
Touch reaches clients as `wl_touch` like `meta-wayland-touch.c`: the seat advertises touch only while a touchscreen is present;
each seat slot is its own sequence focused on the popup, layer surface or window under its begin (an implicit grab per sequence, `touch_grab.rs`), with frames per libinput frame, the lock surface taking touch while locked, no pointer emulation for Wayland clients, touch begin focusing and raising as a primary press, header-bar drags begun by touch moving windows;
GNOME Shell 51's three-finger pans (overview, workspaces; driving the same swipe trackers as the touchpad, with `TouchSwipeGesture`'s sign and screen-sized distance) and the keyboard's bottom-edge drag (`ShellEdgeDragGesture`, shell-control `OskGesture`, provisionally protocol 0.61) are recognized in the compositor (`touch_gesture.rs`) and send `wl_touch.cancel` when they claim the fingers.
In scroll mode the same recognizer takes PaperWM's one-finger sideways drag from the top bar and scrolls the strip (#2013, D-TOUCH-STRIP; P-WM-07).
Any live finger's down serial starts a drag-and-drop, as `meta_wayland_seat_get_grab_info` looks through every sequence, and the drag target follows that finger (vendored Smithay `TOUCH-SEQUENCE-API-PATCH.diff`, which also stops Smithay dropping a `wl_touch.cancel` that follows a frame);
`crates/compositor/tests/touch_events.rs` proves delivery, framing, cancel, lock routing and the later-finger drag with a real `wl_touch` client.
In a headless Runa session: a finger turns the pages of the app grid, carries an app, opens menus and types on the on-screen keyboard (S-RUNA-TOUCH, `runa/touch`).
There too, one finger from the top edge ends fullscreen (`windowManager.js`'s `EdgeDragGesture`), three sideways switch the overview's workspaces (`workspacesView.js`), one that rests on a preview leaves its close button up (`windowPreview.js`'s `LongPressGesture`), and touch hides the pointer (`meta-backend.c`).
In scroll mode three and four fingers have the touchpad's swipes, and one finger scrolls the overview or, after resting, carries a window (niri's `touch_overview_grab.rs`).
What GNOME, niri and Tuna each do with fingers is in `docs/touch.md`.
