# P-WM-15

**Behavior:** Niri scroll-layout preferences: focused-column centering, gaps, preset column widths, default column width, struts, the focus ring's width, colours and gradients, the border's width, colours and gradients, the PaperWM selection's size and corner radius, the focus-follows-mouse scroll limit and animations

**Status:** partial

**Owner:** niri's negative struts are not accepted.

**Tests:**

- proof:G-SCROLL-SELECTION-STYLE
- cargo:selection_size_changes_the_drawn_extents
- cargo:selection_radius_shapes_the_drawn_corner
- cargo:a_new_selection_style_damages_the_drawn_selection
- cargo:selection_keys_clamp_to_their_ranges
- proof:G-SCROLL-FOCUS-RING
- cargo:focus_ring_width_changes_the_drawn_ring
- cargo:focus_ring_colors_change_and_damage_the_drawn_ring
- cargo:focus_ring_follows_the_accent_unless_overridden
- cargo:focus_ring_radius_shapes_the_drawn_corner
- cargo:focus_ring_rounds_with_the_window_corners
- proof:G-SCROLL-FOCUS-RING-GRADIENT
- cargo:focus_ring_gradient_keys_parse_strictly
- cargo:focus_ring_gradient_runs_along_its_angle
- cargo:focus_ring_gradient_segments_cover_each_side_exactly
- cargo:focus_ring_gradient_damages_only_what_changes
- cargo:focus_ring_gradient_follows_the_ring_state
- cargo:a_schema_without_ring_gradients_keeps_the_ring_keys
- cargo:focus_ring_color_follows_the_settings_and_the_keyboard
- cargo:focus_ring_is_urgent_while_the_focused_window_asks_for_attention
- proof:G-SCROLL-BORDER
- cargo:strip_border_makes_room_around_every_column_live
- cargo:strip_border_makes_room_between_stacked_windows
- cargo:strip_border_leaves_fixed_and_minimum_sizes_to_the_window
- cargo:strip_border_leaves_the_hover_scroll_limit_alone
- cargo:strip_border_leaves_the_swipe_speed_and_touch_units_alone
- cargo:strip_border_leaves_the_drift_height_and_width_limits_alone
- cargo:strip_border_bounds_the_window_heights
- cargo:strip_border_bounds_the_column_widths
- cargo:strip_border_bounds_the_width_a_window_chooses
- cargo:strip_border_keeps_columns_centered_in_the_view
- cargo:strip_border_is_whole_on_a_workspace_not_visited_yet
- cargo:strip_border_is_whole_where_a_swipe_settles
- cargo:strip_border_bounds_the_insert_hint_and_the_edge_scroll
- cargo:strip_border_fits_between_struts_too_large_for_the_output
- cargo:strip_border_is_drawn_inside_the_focus_indicator
- cargo:strip_border_colors_follow_the_focus_and_the_keyboard
- cargo:strip_border_is_urgent_on_any_window_that_asks_for_attention
- cargo:strip_border_keys_fall_back_to_niris_defaults
- cargo:strip_borders_have_their_own_ids_and_stay_quiet_at_rest
- cargo:tab_indicator_stays_outside_the_strip_border
- cargo:a_schema_without_the_border_keys_keeps_the_strip_settings
- cargo:actual_gio_watch_delivers_live_strip_layout_setting_changes_on_owned_context
- cargo:each_strip_key_changed_alone_is_read_live
- cargo:strip_layout_settings_apply_live_to_gap_presets_and_centering
- cargo:strip_default_width_fraction_applies_to_columns_opened_afterwards
- cargo:strip_default_width_zero_lets_the_window_choose
- cargo:centering_modes_choose_their_niri_snap_points
- cargo:centered_snap_keeps_its_column_when_multiple_columns_fit
- proof:G-SCROLL-LAYOUT-SETTINGS
- cargo:strip_remembers_the_last_column_width_per_app
- cargo:strip_remembers_a_preset_width_cycled_with_super_r
- cargo:strip_full_width_never_replaces_the_remembered_width
- cargo:strip_floated_or_left_behind_windows_keep_the_remembered_width
- cargo:strip_window_rule_of_zero_wins_over_the_remembered_width
- cargo:a_restored_column_keeps_its_width_over_the_one_remembered_for_its_app
- proof:G-SCROLL-COLUMN-WIDTH-MEMORY
- proof:G-SCROLL-FOCUS-MODE
- cargo:super_shift_c_cycles_the_focus_mode_and_asks_for_it_to_be_saved
- cargo:super_shift_c_centers_the_focused_column_at_once
- cargo:centering_nicks_round_trip
- proof:G-SCROLL-LONE-CENTER
- cargo:strip_lone_column_opens_centered_and_returns_to_center
- cargo:strip_lone_column_stays_centered_through_scrolls_and_swipes
- cargo:strip_lone_centered_column_resizes_under_the_pointer_from_either_edge
- cargo:strip_lone_column_resized_past_the_view_keeps_the_edge_under_the_pointer
- cargo:strip_lone_column_wider_than_the_view_shrinks_under_the_pointer
- proof:G-SCROLL-FOCUS-EDGE
- cargo:edge_focus_mode_aligns_the_focused_column_to_the_nearer_edge
- cargo:edge_snap_focuses_the_column_it_aligned
- cargo:a_stale_read_does_not_undo_a_focus_mode_cycle
- cargo:focus_mode_writes_are_read_back_live
- runa:shared::strip_focus_mode::tests::every_focus_mode_has_its_own_icon_and_tooltip
- runa:shared::strip_focus_mode::tests::focus_mode_indicator_shows_only_in_scroll_mode
- runa:shared::strip_focus_mode::tests::focus_mode_indicator_reads_both_keys
- cargo:strip_hover_never_focuses_in_click_mode
- cargo:strip_hover_at_zero_focuses_only_whole_columns
- cargo:strip_hover_limit_applies_live_on_the_next_entry
- cargo:strip_hover_limit_compares_the_scroll_with_the_work_area_width
- cargo:strip_hover_limit_measures_the_centering_modes_target
- cargo:strip_view_scrolling_under_a_still_pointer_never_focuses
- cargo:strip_pointer_rest_respects_the_scroll_limit
- cargo:strip_sticky_focus_release_respects_the_scroll_limit_and_the_pointer
- cargo:strip_mouse_mode_keeps_focus_over_gaps_and_swipes_hold_hover_focus
- cargo:strip_hover_on_a_modal_parent_is_limited_like_its_dialog
- proof:G-SCROLL-FOCUS-LIMIT
- cargo:strip_struts_shrink_and_offset_the_usable_area
- cargo:strip_struts_inset_the_strip_and_its_scroll_range_live
- cargo:strip_struts_leave_maximized_windows_the_whole_work_area
- cargo:strip_struts_bound_the_insert_hint_and_the_edge_scroll
- proof:G-SCROLL-STRUTS
- cargo:strip_animation_settings_time_workspace_switches_in_scroll_mode_only
- cargo:strip_animation_settings_drive_view_and_window_motion
- cargo:strip_animation_settings_ease_the_focus_mark_onto_a_moving_column
- cargo:strip_animation_settings_keep_time_while_the_view_scrolls_by_part_pixels
- cargo:a_new_size_or_position_does_not_restart_the_other_axes
- cargo:animation_settings_override_each_action_and_the_shared_time
- proof:G-SCROLL-ANIMATIONS
- cargo:strip_animation_settings_drift_tap_moves_one_eighth
- cargo:strip_animation_settings_drift_hold_slides_at_the_set_speed_until_release
- cargo:strip_animation_settings_drift_stops_at_the_strips_ends
- cargo:strip_animation_settings_drift_is_one_step_at_speed_zero_or_without_motion
- cargo:strip_animation_settings_drift_speed_applies_live
- cargo:strip_animation_settings_drift_ends_with_whatever_takes_over
- cargo:a_schema_without_drift_speed_keeps_the_strip_keys
- proof:G-SCROLL-DRIFT
- cargo:strip_window_animation_keys_default_to_gnomes_effect_and_parse_like_the_others
- cargo:strip_window_animation_settings_drive_open_and_close_in_scroll_mode_only
- cargo:strip_window_animation_default_is_gnomes_effect
- cargo:strip_window_animation_easing_replaces_only_the_timing
- cargo:strip_window_animation_spring_ends_when_it_settles
- cargo:strip_window_animation_overshoot_keeps_opacity_and_scale_in_range
- cargo:strip_window_animation_cubic_bezier_follows_css
- cargo:strip_window_animation_cubic_bezier_ends_are_exact
- cargo:strip_window_animation_cubic_bezier_keeps_opacity_and_scale_in_range
- cargo:strip_window_animation_cubic_bezier_rejects_malformed_values
- cargo:strip_window_animation_off_is_instant
- cargo:strip_window_animation_reduced_motion_only_fades
- cargo:strip_window_animation_slowdown_stretches_easings_and_springs
- cargo:strip_window_animation_running_effects_keep_their_own_timing
- proof:G-SCROLL-WINDOW-ANIMATIONS

**Evidence:**

The `org.tuna.shell.strip` centering mode, gap, struts, preset widths and default width are read live;
the struts (0 by default) inset the area the strip is laid out and scrolled in;
layout and gesture snap points follow centering mode, and the default width (or, at 0, the window's own) applies to columns opened afterwards.
With sloppy or mouse focus, hovering focuses a window only if showing its column scrolls the view by at most the live `focus-follows-mouse-max-scroll` (0 by default).
`edge` (PaperWM's edge focus mode) keeps the focused column at the nearer edge of the work area, also after a swipe.
Super+Shift+C cycles the centering mode, applies it at once and writes it back, and a top-panel icon shows it in scroll mode (also asserted by scripts/tuna-scroll-proof).
The focus ring's corners follow the window's clip radius (`round-all-corners`, #4157), with no setting; strip borders stay square.
The focus ring's active colour follows GNOME's accent, live, unless `focus-ring-active-color` or `focus-ring-active-gradient` overrides it.
`selection-border-radius` stays one setting for the selection's four corners, where PaperWM sets the top and bottom apart:
a decision, not an open gap ([ruling on #2027](https://github.com/tuna-os/tuna-desktop/issues/2027#issuecomment-7979102149)).
The nested proof verifies a live layout change;
the struts and the scroll limit are proven by compositor tests.
`animation-time` and an off, easing or spring setting each for workspace switches, view movement, window movement, window resize, window open and window close are read live and proven by compositor tests;
an easing takes niri's named curves or `cubic-bezier(x1,y1,x2,y2)`;
open and close keep GNOME's effects by default, and Reduced Motion wins over them all.
Super+[ and Super+] slide the view by an eighth of the work area, and held they keep sliding it at the live `drift-speed` (PaperWM's, 2 px/ms by default) until released or at the strip's end;
`drift-speed` 0 and Reduced Motion leave the single step.
