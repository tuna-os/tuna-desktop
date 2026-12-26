# P-IN-03

**Behavior:** Compositor cursor themes, sizes, requested cursor shapes and locate-pointer

**Status:** pass (nested)

**Owner:** installed DRM and multi-output cursor pixels are unqualified (V-CURSOR reads compositor state, not pixels); the cursor plane, which keeps the pointer moving while the main loop stalls, is off by default and unproven on a physical device under memory pressure ([#1931](https://github.com/tuna-os/tuna-desktop/issues/1931)); GNOME 51 draws only scalable themes (an Xcursor-only theme falls back to the bundled Adwaita), while Tuna Desktop still draws Xcursor themes ([#342](https://github.com/tuna-os/tuna-desktop/issues/342))

**Tests:**

- cargo:hidden_request_does_not_outlive_pointer_focus
- cargo:a_hidden_cursor_request_is_honoured_while_the_client_has_focus
- cargo:a_hidden_cursor_does_not_outlive_leaving_and_reentering_the_window
- cargo:a_client_cursor_change_from_hidden_replaces_the_hidden_request
- cargo:a_hidden_cursor_is_restored_by_same_surface_motion_client_request
- cargo:a_hidden_cursor_is_restored_by_motion_with_cursor_shape
- cargo:a_video_subsurface_parent_restores_cursor_from_motion_enter
- proof:G-CURSOR-SIZE
- proof:G-CURSOR-SHAPE
- proof:G-CURSOR-FRAME
- proof:G-LOCATE-POINTER
- proof:G-CURSOR-SCALE
- proof:G-LOCATE-RIPPLE-PIXELS
- cargo:themes_resolve_through_their_inheritance_chain_then_default
- cargo:missing_themes_fall_back_to_default_then_the_builtin_arrow
- cargo:selected_legacy_theme_beats_bundled_svg_and_corrupt_files_fall_back
- cargo:cursors_load_at_the_ceiled_scale_and_draw_at_the_theme_size
- cargo:scalable_frames_preserve_nominal_geometry_hotspots_delays_and_argb
- cargo:shapes_map_to_theme_names_mutter_uses
- cargo:grabs_beat_client_shapes_and_no_focus_shows_the_default
- cargo:cursor_animation_obeys_each_delay_and_wraps_at_exact_boundaries
- cargo:a_lone_ctrl_tap_locates_the_pointer_only_when_enabled
- cargo:configured_locate_keys_and_invalid_names
- cargo:ripples_follow_gnome_timing
- cargo:cursor_settings_survive_the_positional_control_wire
- proof:S-CURSOR-GNOME51
- cargo:scalable_cursors_switch_to_gnome_librsvg_frames_when_they_arrive
- cargo:librsvg_helper_exchange_is_exact_and_bounded
- cargo:requests_are_exact_and_bounded
- cargo:frames_render_like_st_cursor_when_librsvg_is_installed
- proof:V-CURSOR
- proof:D-CURSOR-PLANE
- cargo:cursor_plane_is_off_unless_the_flag_is_exactly_one
- cargo:cursor_plane_takes_only_a_still_unscaled_theme_image_on_a_plain_output
- cargo:cursor_plane_image_is_padded_with_transparency_to_the_stride
- cargo:cursor_plane_moves_without_upload_and_only_on_a_new_position
- cargo:cursor_plane_hides_when_the_pointer_leaves_and_returns_without_upload
- cargo:cursor_plane_stays_until_the_composited_cursor_is_on_screen
- cargo:cursor_plane_goes_at_once_when_no_sprite_replaces_it
- cargo:cursor_plane_refusal_falls_back_to_the_composited_cursor_for_good
- cargo:cursor_plane_that_cannot_be_hidden_is_parked_and_never_doubles_the_sprite
- cargo:cursor_plane_that_can_be_neither_hidden_nor_parked_is_retried
- cargo:cursor_plane_another_vt_left_is_parked_when_it_cannot_be_hidden
- cargo:cursor_plane_survives_losing_the_device_to_another_vt
- cargo:cursor_plane_reset_hides_and_uploads_again
- cargo:cursor_plane_snapshot_reports_use_and_position_but_not_while_locked
- cargo:the_cursor_plane_gets_theme_images_and_knows_when_they_are_scaled
- cargo:the_cursor_plane_takes_the_sprite_out_of_the_frame_but_not_the_ripples
- proof:D-CURSOR-STALL
- proof:D-CURSOR-CONSTRAINED
- proof:D-CURSOR-SCALED
- proof:D-CURSOR-PLANE-LANES
- cargo:cursor_plane_is_placed_in_physical_pixels_at_every_output_scale
- cargo:cursor_plane_is_placed_anew_when_the_output_scale_changes
- cargo:cursor_plane_follows_the_input_thread_while_the_main_loop_does_nothing
- cargo:cursor_plane_is_not_pulled_back_by_a_main_loop_that_is_behind
- cargo:cursor_plane_clamps_queued_motion_at_an_edge_as_the_main_loop_does
- cargo:cursor_plane_is_the_main_loops_alone_while_the_pointer_is_constrained
- cargo:cursor_plane_waits_for_the_main_loop_at_an_absolute_motion
- cargo:cursor_plane_that_is_leaving_or_gone_is_never_moved_by_the_input_thread
- cargo:cursor_plane_move_the_input_thread_is_refused_falls_back_for_good
- cargo:cursor_plane_move_after_the_vt_is_lost_is_no_refusal
- cargo:cursor_plane_holds_at_the_edge_when_the_pointer_leaves_its_output
- cargo:input_thread_moves_the_cursor_plane_before_it_sends_the_motion
- proof:D-INPUT-THREAD
- cargo:input_thread_opens_and_closes_devices_through_the_main_loops_session
- cargo:input_thread_takes_a_dropped_open_reply_as_an_errno
- cargo:input_thread_closes_a_device_nobody_waits_for
- cargo:input_thread_that_fails_or_dies_at_startup_is_an_error
- cargo:input_thread_sends_one_dispatch_as_one_batch_in_order
- cargo:input_thread_batch_reaches_the_callback_in_one_main_loop_dispatch
- cargo:input_thread_runs_commands_in_order_and_drains_after_a_resume
- cargo:input_thread_ends_when_the_main_side_closes
- cargo:input_thread_readback_replaces_the_cache_and_drops_devices_that_left
- cargo:input_thread_that_ends_later_fails_the_main_loops_dispatch
- cargo:main_loop_stall_needs_a_named_file
- cargo:main_loop_stall_takes_a_decimal_millisecond_count
- cargo:main_loop_stall_is_clamped_to_five_seconds
- cargo:main_loop_stall_rejects_anything_else
- cargo:main_loop_stall_removes_the_request_before_it_counts
- cargo:main_loop_stall_never_starts_from_a_request_it_cannot_remove
- cargo:main_loop_stall_blocks_the_loop_that_registered_it
- cargo:input_record_relative_motion_reports_the_clamped_position_and_the_raw_delta
- cargo:input_record_wheel_is_value120_and_falls_back_to_the_scroll_value
- cargo:input_record_finger_scroll_stops_only_the_axis_that_reports_zero
- cargo:input_record_key_keeps_the_evdev_code_and_whole_milliseconds
- cargo:input_record_positions_and_switches_are_left_to_the_backend
- cargo:device_ids_are_stable_and_never_reused
- cargo:touch_contacts_use_their_device_ids_mapping_or_the_whole_desktop

**Evidence:**

The compositor draws its own cursor from GNOME's live `cursor-theme`/`cursor-size` (inherited Xcursor themes loaded at the ceiled output scale; scalable themes such as the bundled GNOME Shell 51 Adwaita rasterized as `st-cursor.c` does, with librsvg into a Cairo ARGB32 surface, in the isolated `tuna-wallpaper-svg --cursor` helper, drawing resvg's raster only until that arrives or when librsvg is missing, [#1523](https://github.com/tuna-os/tuna-desktop/issues/1523)), renders `wp_cursor_shape_v1` shapes and client cursor surfaces, and plays `locatePointer.js` ripples on a lone `locate-pointer-key` tap (`crates/compositor/src/cursor.rs`, `cursor_svg.rs`, [qualification](../testing/cursor-v1-integration.md));
in CI run 38878636595 the nested GTK proof checks actual 24/48 px legacy and SVG pixels and hotspots, the crosshair shape, missing-shape fallback, a 32 px client surface, animated frames and callback-only commits, and locate-pointer on/off through compositor state;
the same gates also passed on the installed .deb (tuna-deb-installed-proof, Ubuntu);
the nested proof also checks a 48 px legacy image and a 30 px SVG raster both drawn as 30 physical px at 125% (G-CURSOR-SCALE) and the ripples' drawn ring radius at 100% and 125% on the frozen clock (G-LOCATE-RIPPLE-PIXELS);
on the installed Marlin image (V-CURSOR, marlin-vm lifecycle) the HID tablet over a GTK entry draws its `text` shape and another client's `default`, `cursor-size` 48 redraws it live, and a lone QMP Ctrl tap ripples once at the pointer, all read from compositor state;
tuna-scale-proof's S-CURSOR-GNOME51 captures default, text, pointer, wait (first frame), the four resize shapes, crosshair and not-allowed over a solid window at 100% and 200% and matches GNOME 51's own sprites (tests/gnome-reference/cursor, from tests/gnome-reference/cursor.js in GNOME Shell 51.1) within 2 levels per channel (measured 0 at 100%, at most 1 at 200%), where the earlier resvg raster differed by up to 117 levels on 110-208 of 1024 pixels;
with `TUNA_HW_CURSOR=1` (off by default, [ADR 0015](../adr/0015-off-main-loop-hardware-cursor.md)) a still theme cursor on an upright SDR output whose image needs no resampling is shown on the KMS cursor plane (`crates/compositor/src/drm/cursor_plane.rs`), and D-CURSOR-PLANE reads the plane's framebuffer and position back from the vkms kernel state as an injected mouse moves it;
D-CURSOR-STALL holds the main loop for 3 s on vkms and requires the kernel's plane to follow injected motion by exactly the same pixels meanwhile, and the pointer and the plane to be at that position afterwards;
D-CURSOR-CONSTRAINED repeats that stall and motion where the input thread may not move the plane: under a client's pointer lock the kernel's plane stays at its exact position, without the lock the same motion moves it, and on the lock screen the plane has no framebuffer and gets none;
D-CURSOR-SCALED repeats the move and the stall at scale 2 and requires the kernel's plane to move by twice the injected logical motion;
D-CURSOR-PLANE-LANES repeats the two-output DRM proof and the Dash to Dock DRM proof with the flag, on vkms devices given cursor planes, requiring a plane in use over each of two outputs and no refused plane call, repeats the output hotplug storm with it, requiring a plane in use over each of three outputs after they are unplugged and replugged, and repeats drm-smoke's hot-corner and pointer-settings sessions, the idle wakeup budget and the scroll parity proof with it (no plane required in use there);
with the same flag libinput runs on a `tuna-input` thread (`crates/compositor/src/drm/input_thread.rs`), and D-INPUT-THREAD checks on vkms that a live mouse key, an unplug and a replug of an emulated mouse go through it; that thread also moves the plane (`crates/compositor/src/drm/cursor_thread.rs`)
