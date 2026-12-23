# P-IN-05

**Behavior:** Graphics tablets and GNOME Wacom settings (mapping, calibration, pressure, stylus and pad buttons)

**Status:** pass

**Owner:** Hardware-only, post-v1 ([#1262](https://github.com/tuna-os/tuna-desktop/issues/1262)): pad mode-switch groups and LEDs (uinput cannot create the LED sysfs entries), pressure range and eraser-button settings (libinput 1.26/1.29), dials (libinput 1.26), left-handed (the 22HD is not reversible) and real tablets. Cycling across several monitors needs no hardware: H-TABLET-CYCLE proves it on three vkms connectors

**Tests:**

- proof:D-TABLET
- proof:H-TABLET-CYCLE
- cargo:tablet_area_becomes_libinputs_calibration_matrix
- cargo:keep_aspect_uses_the_monitor_ratio_only_for_absolute_mapping
- cargo:automatic_external_tablets_span_the_desktop_and_a_set_output_picks_one
- cargo:display_tablets_find_their_screen_by_name_or_size
- cargo:edid_twins_are_told_apart_by_the_connector
- cargo:rotated_monitors_rotate_the_tablet
- cargo:monitors_cycle_through_the_span_unless_integrated
- cargo:pressure_curves_scale_pressure_as_mutter_does
- cargo:pressure_settings_are_validated_like_update_stylus_pressure
- cargo:settings_paths_follow_mutters_lookup
- cargo:pad_settings_paths_follow_mutter
- cargo:per_device_paths_read_gnome_defaults_then_follow_live_changes
- cargo:mismatched_schema_is_unavailable_and_keeps_the_defaults
- cargo:accelerators_parse_like_mutter
- cargo:keybindings_press_modifiers_first_and_release_them_last
- cargo:pad_buttons_and_labels_follow_mutter
- cargo:ring_and_strip_directions_follow_mutter
- cargo:edition_settings_paths_follow_start_action_edition
- cargo:edition_follows_up_on_the_next_direction
- cargo:diagram_reads_labels_from_the_layout_like_init_labels
- cargo:label_coords_follow_get_item_label_coords
- cargo:element_ids_follow_pad_diagram_names
- cargo:show_arguments_become_a_device_node_request
- cargo:denied_requests_answer_invalid_params
- cargo:tablet_osd_messages_decode_to_handled
- cargo:pad_osd_commands_carry_fresh_request_ids
- cargo:raw_tool_axes_take_the_pressure_curve_and_absent_axes_stay_absent
- cargo:absolute_tablet_positions_scale_to_the_truncated_stage
- cargo:relative_tablet_motion_accumulates_and_stays_on_the_monitors
- cargo:only_a_tablet_tool_that_moves_or_touches_changes_the_last_device
- cargo:drm::tablet::tests::a_pad_pairs_with_the_tablet_of_its_group_in_either_order
- cargo:drm::tablet::tests::tablet_settings_become_commands_only_when_they_change
- cargo:drm::tablet::tests::a_tool_takes_its_settings_as_it_comes_into_proximity
- cargo:drm::tablet::tests::switch_monitor_cycles_the_pen_over_the_connected_monitors_across_hotplug

**Evidence:**

Emulated (ADR 0008 item 5): `zwp_tablet_manager_v2` with tools and pads, libinput tablet routing, libwacom identification, Mutter 51's `org.gnome.desktop.peripherals.tablet`/`stylus` settings (mapping, output, area, keep-aspect, pressure curve, stylus and pad button actions, keybindings, switch-monitor) and gnome-shell's pad OSD (`org.gnome.Shell.Wacom.PadOsd`) pass D-TABLET on vkms with a uinput Wacom Cintiq 22HD and a GTK stylus client, including relative mapping, hotplug and the locked session.
On the three vkms connectors of `scripts/tuna-hotplug-stress`, an emulated external tablet (Wacom Intuos Pro M) cycles with `switch-monitor` through every output and the span of them all, before, during and after one of them is unplugged (H-TABLET-CYCLE).
Tablet, pad and tool settings reach libinput as owned commands, resolved on the main loop and carried out by the device table (`crates/compositor/src/drm/devices.rs`).
Owner decision 2026-11-20 ([#344](https://github.com/tuna-os/tuna-desktop/issues/344#issuecomment-7044258979)): passes for v1 on this emulated tablet input
