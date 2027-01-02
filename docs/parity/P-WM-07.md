# P-WM-07

**Behavior:** Scrollable tiling (niri mode, Super+Shift+T): a strip of columns holding one or more windows, Super+R widths, Super+arrows along the strip and inside a column, Super+Shift+[ / Super+Shift+] / Super+I / Super+O consume and expel, pointer move and resize of columns and window heights

**Status:** pass (nested)

**Owner:** paired niri 26.04 frames and measured differences are in `docs/niri-parity.md` (the paired frames cover single-window columns only); plain wheel and touchpad scrolling reach the client and only Super+wheel acts on the strip, as niri's default binds (#1652); fullscreen requests and Super+Shift+F cover the output, hide the panel and restore the column width; maximize makes a full-width column and edge tiling keeps strip membership; measured post-animation transient timing differences remain explicit; the dragged window keeps its slot until the drop instead of leaving the layout; windows with a parent float centered over it, above the strip, as in niri, but cannot be moved or resized by pointer there, and fixed-size windows without a parent still take a column (niri floats them); in-column moves use Super+Shift+Up/Down rather than niri's Mod+Ctrl; no `default-column-display` or `tab-indicator` options (Super+W tabs and their clickable indicator are asserted above), user floating (#1668), layout options (#1671); the strip swipe stops at the strip's ends instead of overscrolling; owner #582

**Tests:**

- proof:G-SCROLL
- proof:G-SCROLL-COLUMNS
- proof:G-SCROLL-WHEEL
- proof:G-SCROLL-OVERVIEW
- cargo:scroll_mode_stacks_workspaces_in_gnomes_order
- cargo:column_drops_hit_thumbnails_cards_and_the_gaps_between
- cargo:a_columns_placeholder_pushes_later_thumbnails_down
- proof:G-SCROLL-WORKSPACES
- proof:G-SCROLL-SWITCHER
- proof:G-SCROLL-LAYOUTS
- proof:G-SCROLL-X11
- proof:G-SCROLL-SELECTION
- proof:G-SCROLL-ROUNDED
- proof:G-SCROLL-SETTING
- proof:G-SCROLL-POSITION
- cargo:strip_view_position_follows_the_focused_column_and_the_view
- cargo:strip_view_spans_the_visible_part_of_an_overflowing_strip
- cargo:strip_view_is_sent_on_change_and_to_newcomers_from_minor_94
- runa:strip_position_bar_draws_the_part_in_view
- runa:strip_position_bar_names_the_column_and_the_range
- proof:G-SCROLL-PANEL-WHEEL
- proof:G-SCROLL-STRIP-SCROLLBAR
- cargo:the_position_indicator_scrolls_the_strip_like_a_scrollbar
- runa:rows_shrink_to_fit_the_bar
- runa:pressing_the_thumb_drags_it_one_to_one
- runa:dragging_the_thumb_scrolls_the_strip_and_letting_go_settles_it
- cargo:panel_wheel_steps_focus_the_neighbouring_column
- runa:panel_wheel_steps_along_a_strip_of_several_columns
- cargo:hub_adds_up_strip_column_steps_and_gates_zero_lock_and_minor
- cargo:focus_strip_column_follows_set_input_source_and_round_trips
- cargo:strip_column_steps_are_not_sent_to_a_compositor_without_them
- cargo:strip_column_step_is_dropped_when_it_finds_the_compositor_gone
- proof:G-SCROLL-MINIMAP
- cargo:strip_minimap_shows_only_during_a_strip_navigation
- cargo:strip_minimap_lists_a_shared_columns_windows_from_two_columns_on
- cargo:strip_minimap_columns_keep_their_widths_and_gaps
- cargo:strip_minimap_keeps_a_sliver_of_a_column_apart_from_its_neighbours
- cargo:strip_minimap_is_none_over_its_bounds
- cargo:strip_minimap_is_sent_on_change_and_to_newcomers_from_minor_106
- cargo:strip_minimap_follows_background_menu_and_round_trips
- cargo:malformed_strip_minimaps_are_rejected
- runa:strip_minimap_draws_columns_and_the_view_in_proportion
- runa:strip_minimap_scales_a_long_strip_to_the_monitor
- runa:strip_minimap_fits_every_icon_of_a_stacked_column
- runa:strip_minimap_name_differs_from_the_position_bars
- proof:G-SCROLL-WS-NAME
- runa:workspace_name_shows_in_scroll_mode_only
- runa:workspace_name_follows_the_names_the_layout_and_the_switch
- proof:G-SCROLL-WS-COLOR
- runa:workspace_color_is_exactly_rrggbb
- runa:workspace_color_goes_by_trimmed_case_sensitive_name
- runa:workspace_color_follows_its_key_the_names_the_layout_and_the_switch
- runa:workspace_name_shows_without_a_color_key_in_the_schema
- cargo:placement_does_not_count_the_workspace_swatch_as_an_item
- proof:G-SCROLL-WS-BACKGROUND
- runa:workspace_background_goes_by_trimmed_name_and_takes_local_files_only
- runa:workspace_background_follows_its_key_the_names_the_layout_and_the_switch
- runa:workspace_color_shows_without_a_background_key_in_the_schema
- cargo:a_workspace_picture_replaces_the_desktop_line_only
- cargo:a_workspace_picture_never_reaches_the_lock_screen
- cargo:picture_options_none_ignores_the_workspace_picture
- proof:G-SCROLL-WS-DIRECTORY
- runa:workspace_directory_goes_by_trimmed_name_and_takes_absolute_paths_only
- runa:workspace_directory_follows_its_key_the_names_the_layout_and_the_switch
- runa:workspace_color_and_background_show_without_a_directory_key_in_the_schema
- cargo:a_launch_directory_sets_the_working_directory_and_pwd
- cargo:a_missing_launch_directory_leaves_the_command_alone
- cargo:an_app_starts_in_the_launch_directory
- cargo:a_command_line_starts_in_the_launch_directory
- proof:G-SCROLL-WS-TOP-BAR
- cargo:a_listed_workspace_has_no_top_bar_and_no_window_moves
- cargo:super_ctrl_b_on_a_listed_workspace_changes_that_name_only
- cargo:a_name_that_leaves_the_list_forgets_the_top_bar_chord
- cargo:a_schema_without_workspaces_without_top_bar_keeps_the_strip_keys
- proof:G-SCROLL-WS-KEEP
- proof:G-SCROLL-WS-VERTICAL
- proof:G-SCROLL-OVERVIEW-ORDER
- cargo:scroll_mode_previews_keep_the_strips_horizontal_order
- cargo:a_vertical_scroll_steps_the_column_one_workspace_at_a_time
- cargo:a_vertical_scroll_steps_the_open_overviews_column_one_workspace_at_a_time
- cargo:a_row_wider_than_its_card_pans_and_is_clamped_at_both_ends
- cargo:a_pan_step_moves_the_selection_and_keeps_it_on_the_card
- cargo:a_preview_cut_off_by_its_clip_is_not_published_to_the_shell
- cargo:the_preview_a_pan_selects_is_the_hovered_one
- cargo:a_sideways_lift_clears_the_partial_pan
- cargo:a_vertical_lift_clears_the_partial_step_the_overview_did_not_get
- cargo:a_sideways_lift_clears_the_partial_pan_the_overview_did_not_get
- cargo:a_lift_on_the_other_axis_leaves_the_partial_pan_alone
- cargo:a_scroll_outside_the_scroll_mode_overview_is_left_alone
- cargo:a_scroll_over_a_layer_surface_is_the_surfaces_own
- cargo:a_scroll_over_a_popup_is_the_popups_own
- proof:G-SCROLL-OVERVIEW-SWIPE
- cargo:touchpad_swipe::tests::scroll_mode_has_no_sideways_workspace_swipe
- cargo:a_vertical_overview_swipe_takes_300_units_a_workspace
- runa:up_and_down_workspace_keys_act_in_scroll_mode_only
- runa:up_and_down_workspace_keys_use_the_users_accelerators
- runa:up_and_down_workspace_keys_are_listed_for_scroll_mode_only
- cargo:the_pill_grows_32px_and_12px_a_workspace_along_its_axis
- cargo:dots_run_along_the_pill_first_workspace_first
- cargo:the_popup_is_a_column_in_scroll_mode_only
- cargo:switching_the_layout_rearranges_an_open_overview_at_once
- cargo:workspace_names_changed_alone_are_read_live
- cargo:kept_workspaces_stay_while_empty_with_one_empty_tail
- cargo:windows_past_the_kept_workspaces_still_compact
- cargo:workspaces_are_kept_in_scroll_mode_with_dynamic_workspaces_only
- proof:G-SCROLL-WS-OPEN
- cargo:open_on_workspace_opens_on_the_named_workspace_without_focus
- cargo:open_on_workspace_ignores_the_launch_activation
- cargo:open_on_workspace_follows_a_later_activation
- cargo:open_on_workspace_activates_a_window_on_screen
- cargo:open_on_workspace_places_x11_windows_by_class
- cargo:open_on_workspace_needs_scroll_mode_and_an_existing_named_workspace
- cargo:open_on_workspace_leaves_a_dialog_with_its_parent
- cargo:open_on_workspace_places_a_late_app_id_once
- cargo:open_on_workspace_makes_a_late_window_the_last_column
- cargo:a_restored_workspace_wins_over_open_on_workspace
- proof:G-SCROLL-DIALOG
- proof:G-SCROLL-FLOAT
- cargo:scroll_float_chord_moves_a_window_out_of_the_strip_and_back
- cargo:scroll_floating_layer_stays_above_and_takes_focus_by_chord
- cargo:scroll_floating_window_keeps_gnomes_layouts_and_a_mode_round_trip
- cargo:scroll_floating_window_carries_its_dialog
- cargo:strip_move_right_click_drops_a_column_in_the_floating_layer
- cargo:strip_move_right_click_drops_a_floating_window_at_the_hint
- cargo:strip_move_two_right_clicks_keep_the_original_drop
- cargo:strip_move_escape_after_right_clicks_restores_everything
- cargo:strip_move_right_click_leaves_client_buttons_balanced
- cargo:strip_move_right_click_keeps_edge_tiling
- cargo:strip_move_right_click_drops_a_window_without_a_floating_size_in_place
- cargo:gnome_move_right_click_reaches_the_client_and_ends_the_move
- cargo:scroll_floating_window_is_in_the_overview_and_the_window_list
- cargo:scroll_mode_windows_offer_float_or_tile
- proof:G-SCROLL-SWIPE
- proof:G-SCROLL-SWIPE-SPRING
- cargo:a_vertical_swipe_releases_on_the_switch_spring_with_finger_velocity
- cargo:a_vertical_swipe_release_crossfades_under_reduced_motion_and_horizontal_keeps_gnome
- cargo:both_workspaces_keep_their_focus_mark_during_a_swipe
- cargo:both_workspaces_keep_their_focus_mark_during_a_key_switch
- cargo:an_empty_incoming_workspace_has_no_focus_mark
- proof:G-SCROLL-SWIPE-FINGERS
- proof:G-SCROLL-SWIPE-TUNING
- proof:G-SCROLL-WORKSPACE-SWIPE-FINGERS
- proof:G-SCROLL-FULL-CENTER
- proof:G-SCROLL-KEYBINDINGS
- cargo:strip_chords_rebind_and_clear
- cargo:strip_chords_follow_the_letter_shown_on_dvorak
- cargo:strip_chords_work_on_a_layout_without_latin_letters
- cargo:a_strip_chord_without_super_focuses_at_once
- cargo:strip_chords_follow_a_keymap_that_swaps_alt_and_super
- cargo:strip_keybindings_ship_the_built_in_defaults_and_are_read_live
- cargo:further_strip_actions_have_no_chord_by_default
- cargo:strip_column_loops_wrap_at_both_ends
- cargo:strip_window_loops_wrap_inside_the_column
- cargo:strip_nth_column_focuses_that_column_and_ignores_a_missing_one
- cargo:strip_focus_window_or_workspace_leaves_the_column_at_its_end
- cargo:strip_swap_window_trades_places_with_the_neighbouring_column
- cargo:strip_swap_window_trades_slots_with_a_shared_column
- proof:G-SCROLL-SIZES
- proof:G-SCROLL-INSERT-HINT
- proof:G-SCROLL-NAVIGATE
- proof:G-SCROLL-STRIP-PROTOCOL
- cargo:strip_protocol_actions_focus_move_and_resize_columns
- cargo:strip_protocol_actions_commit_a_navigation_and_carry_shared_columns
- cargo:hub_carries_strip_actions_and_layout_and_gates_lock_and_minor
- proof:G-SCROLL-STRIP-DBUS
- proof:G-SCROLL-SCRIPTING
- proof:G-SCROLL-SCRIPTING-LOCKED
- proof:G-SCROLL-STRIP-RUN-ACTION
- proof:G-SCROLL-MOSAIC-LAYOUT-ACTIONS
- proof:G-SCROLL-SHELL-KEY-ACTIONS
- cargo:windows::strip_keys::tests::every_shipped_key_names_an_action
- cargo:a_strip_binding_runs_by_its_key_name
- cargo:mosaic_and_layout_actions_run_by_their_names
- cargo:strip_dbus::tests::a_named_action_reaches_the_event_loop_and_its_refusals_reach_the_caller
- cargo:strip_dbus::tests::a_native_caller_runs_every_method_on_a_private_bus
- cargo:strip_dbus::tests::disabled_and_locked_refuse_every_method_but_not_version
- cargo:strip_dbus::tests::sandboxed_foreign_and_unidentified_callers_are_not_allowed
- cargo:strip_dbus::tests::only_native_processes_of_the_user_are_allowed
- cargo:strip_dbus::tests::calls_need_the_switch_on_and_an_unlocked_session
- cargo:strip_dbus::tests::layout_json_has_ids_and_widths_only
- cargo:strip_dbus::tests::calls_over_the_rate_limit_are_too_busy
- cargo:strip_scripting_is_off_by_default_and_followed_live
- cargo:confinement_tells_sandboxes_from_native_app_scopes
- cargo:strip_actions_and_layout_are_appended_and_round_trip
- cargo:strip_layouts_out_of_bounds_are_refused_on_decode
- cargo:strip_navigation_commits_on_super_release_and_escape_cancels
- cargo:strip_navigation_previews_tabs_and_columns_remember_the_selection
- cargo:strip_navigation_commits_before_other_chords_and_survives_a_close
- cargo:strip_navigation_commit_keeps_the_previewed_view
- cargo:strip_navigation_leaves_super_release_and_escape_to_an_open_switcher
- cargo:strip_navigation_drops_a_selected_window_that_goes_away
- cargo:strip_navigation_focuses_the_selection_when_the_starting_window_goes_away
- cargo:strip_navigation_commits_on_a_stylus_or_pad_press
- cargo:strip_navigation_ends_when_the_starting_window_is_chosen_again
- cargo:strip_swipe_fingers_choose_which_swipe_scrolls_the_strip
- cargo:touchpad_swipe::tests::strip_swipe_fingers_pick_the_sideways_swipe_that_scrolls_the_strip
- cargo:touchpad_swipe::tests::workspace_swipe_fingers_pick_the_vertical_swipe_that_switches_workspaces
- cargo:three_finger_strip_swipe_follows_snaps_and_focuses_like_niri
- cargo:strip_swipe_friction_decides_where_a_flick_lands
- cargo:strip_swipe::tests::sensitivity_scales_held_travel_and_the_release
- cargo:strip_swipe::tests::friction_shortens_only_the_coast
- cargo:strip_swipe_clamps_at_the_ends_without_storing_overscroll
- cargo:strip_swipe_needs_scroll_mode_and_a_column
- cargo:strip_swipe::tests::a_swipe_focuses_the_furthest_whole_column_toward_it
- cargo:strip_swipe::tests::velocity_reads_the_last_150ms_and_projects_niris_deceleration
- cargo:scroll_dialog_floats_over_its_parent_and_takes_no_column
- cargo:scroll_column_keys_start_from_the_dialogs_parent
- cargo:scroll_toggle_keeps_a_dialog_floating_and_restores_its_place
- cargo:scroll_dialog_follows_parent_changes_after_mapping
- cargo:scroll_fullscreen_covers_output_and_restores_column
- cargo:scroll_client_maximize_keeps_column_and_fullscreen_restores_it
- cargo:scroll_super_shift_f_toggles_fullscreen_and_restores_column
- cargo:super_f_toggles_full_width_and_super_c_centers_like_niri
- cargo:gnome_mode_forwards_super_f_and_super_c
- cargo:super_ctrl_r_resets_and_super_ctrl_shift_r_cycles_window_height
- cargo:scroll_mode_forwards_unbound_super_ctrl_alt_r
- cargo:super_ctrl_f_expands_and_keeps_its_whole_neighbour_in_view
- cargo:super_ctrl_f_leaves_a_cut_off_or_full_width_column_alone
- cargo:super_ctrl_f_alone_in_view_or_always_centered_is_full_width
- cargo:super_ctrl_c_centers_the_whole_columns_as_a_group
- cargo:super_ctrl_c_leaves_a_cut_off_or_always_centered_column_alone
- cargo:super_ctrl_arrows_move_the_focused_column
- cargo:gnome_mode_forwards_super_ctrl_height_and_width_chords
- cargo:paperwm_selection_springs_to_the_focused_column_and_follows_it
- cargo:paperwm_selection_slides_with_its_workspace
- cargo:super_shift_t_asks_for_the_mode_to_be_saved
- cargo:focus_selection::tests::pieces_tile_the_rounded_rectangle_without_overlap
- cargo:x11_edge_constraints_are_gtks_bits_for_each_layout
- cargo:strip_columns_resize_on_primary_output_failover_without_losing_focus
- cargo:new_columns_open_right_of_focus_and_the_view_follows_like_niri
- cargo:open_window_position_places_new_column
- cargo:super_shift_w_cycles_open_window_position
- cargo:super_shift_w_asks_for_the_position_to_be_saved
- cargo:runtime::open_position_follow_tests::a_changed_key_sets_the_position
- cargo:runtime::open_position_follow_tests::a_stale_key_does_not_undo_a_cycle
- runa:shared::strip_position::tests::indicator_reads_both_keys
- runa:shared::strip_position::tests::indicator_shows_only_in_scroll_mode
- proof:G-STRIP-INDICATORS
- runa:shared::strip_choices::tests::choosing_writes_the_key_and_refuses_unknown_values
- runa:shared::strip_choices::tests::every_option_is_a_value_of_its_key
- runa:strip_menu::tests::a_row_sets_its_value_of_the_key
- runa:strip_menu::tests::the_focus_mode_menu_offers_its_own_values
- runa:the_map_fades_as_the_motion_policy_has_it
- runa:the_map_has_nothing_in_it_until_it_is_shown
- runa:the_workspace_popup_is_upright
- runa:the_upright_popup_is_at_the_side_of_the_monitor
- runa:the_workspace_popups_surface_grows_with_the_text
- runa:shared::strip_position::tests::every_position_has_its_own_icon_and_tooltip
- cargo:take_mode_drops_taken_windows_as_columns
- cargo:take_mode_drops_in_place_and_clears_on_mode_change
- cargo:strip_geometry_gaps_overflow_and_advertise
- cargo:scroll_preset_shrink_reclamps_offset
- cargo:scroll_mode_scrolling_reaches_the_client_and_leaves_the_strip
- cargo:super_wheel_focuses_columns_like_niri
- cargo:super_wheel_switches_workspaces_with_niris_cooldown
- cargo:super_ctrl_home_and_end_move_the_column_to_the_ends
- cargo:super_ctrl_wheel_moves_the_column_like_niri
- cargo:super_ctrl_page_keys_move_the_whole_column_between_workspaces
- cargo:super_shift_page_keys_reorder_workspaces_in_scroll_mode
- cargo:reordering_stops_at_the_ends_of_dynamic_workspaces
- cargo:a_workspace_swaps_with_an_empty_kept_one
- cargo:reordering_swaps_empty_workspaces_of_a_fixed_count
- cargo:super_shift_page_down_moves_one_window_outside_scroll_mode
- cargo:previous_workspace_toggles_between_two_workspaces
- cargo:previous_workspace_follows_a_shell_switch
- cargo:previous_workspace_survives_renumbering
- cargo:previous_workspace_is_forgotten_with_its_workspace
- cargo:strip_column_moves_whole_to_the_previous_and_a_numbered_workspace
- cargo:strip_column_moves_whole_to_a_new_workspace_below_and_above
- cargo:the_view_slides_to_a_new_workspace_below_and_above
- cargo:a_new_workspace_for_a_column_shifts_the_later_ones
- cargo:a_new_workspace_for_a_column_keeps_the_other_views
- cargo:a_new_workspace_needs_a_column_with_company_and_a_dynamic_count
- cargo:scroll_mode_leaves_alt_arrows_to_the_shell_and_keeps_shift_page_keys
- cargo:super_ctrl_wheel_moves_the_column_between_workspaces
- cargo:super_ctrl_wheel_moves_a_column_to_its_dialogs_workspace
- cargo:super_ctrl_wheel_moves_a_dialogs_column_to_its_parents_workspace
- cargo:super_ctrl_wheel_lands_right_of_the_column_whose_dialog_had_focus
- cargo:strip_columns_move_while_a_launcher_is_open
- cargo:gnome_mode_forwards_super_ctrl_home_end_and_wheel
- cargo:strip_view_springs_to_target_while_geometry_jumps
- cargo:settles_in_niri_time
- cargo:strip_pointer_move_presents_actor_keeps_slots_and_commits_only_own_button
- cargo:strip_pointer_move_escape_restores_order_view_and_floating_restore
- cargo:strip_super_drag_second_button_preserves_initiator_and_balanced_client_events
- cargo:strip_resize_configures_continuous_width_neighbors_and_preserves_floating_stash
- cargo:strip_resize_cancel_restores_width_neighbors_view_and_ignores_unmapped_actor
- cargo:strip_pointer_resize_clamps_width_and_escape_restores_preset
- cargo:strip_pointer_width_and_order_survive_layout_round_trip
- cargo:strip_consume_and_expel_follow_niri_columns_and_keep_widths
- cargo:gnome_mode_forwards_column_chords_untouched
- cargo:strip_columns_honour_client_min_and_max_sizes
- cargo:strip_window_height_resize_inside_column_commits_and_cancels
- cargo:strip_lone_window_height_resizes_from_the_bottom_edge
- cargo:strip_lone_window_height_follows_the_height_chords
- cargo:strip_lone_window_height_survives_moves_until_the_column_is_shared
- cargo:strip_window_left_alone_by_a_new_dialog_is_full_height
- cargo:strip_window_left_alone_with_its_dialog_is_full_height
- cargo:strip_window_joining_a_shortened_one_shares_evenly
- cargo:strip_heights_across_a_mode_round_trip
- cargo:strip_tabbed_column_is_full_height_unless_its_window_is_alone
- cargo:strip_modifier_resize_button_resizes_from_window_thirds
- cargo:strip_double_click_on_a_side_edge_toggles_full_width
- cargo:full_width_strip_column_is_resized_by_the_gap_beside_it
- cargo:the_gap_beside_a_full_width_tabbed_column_leaves_the_shown_tab
- cargo:a_full_width_column_has_no_border_on_the_neighbouring_output
- cargo:a_full_width_column_on_an_output_without_focus_is_resized_by_the_gap
- cargo:a_blocked_parent_is_not_resized_by_the_gap_beside_it
- cargo:a_press_in_the_gap_beside_a_full_width_column_pings_its_client
- cargo:a_fixed_size_full_width_column_has_no_border_in_the_gap
- cargo:the_gap_cursor_shows_only_what_a_drag_would_move
- cargo:strip_double_click_on_a_horizontal_edge_or_corner_resets_the_height
- cargo:strip_presses_that_are_no_double_click_resize_normally
- cargo:strip_modifier_double_click_acts_on_the_pressed_edge
- cargo:strip_counts_as_moving_until_a_stepped_height_is_drawn
- cargo:gnome_mode_double_click_on_a_resize_edge_is_two_resizes
- cargo:strip_drop_joins_a_column_near_a_window_edge_and_a_gap_near_a_column_edge
- cargo:strip_columns_and_heights_survive_mode_round_trip_close_and_workspace_move
- cargo:super_w_tabs_a_column_showing_one_window_at_a_time
- cargo:tabbed_column_draws_only_its_active_tab_during_a_workspace_slide
- cargo:tab_indicator_has_one_segment_per_member_beside_the_column
- cargo:tab_indicator_shows_only_for_shared_tabbed_columns_in_scroll_mode
- cargo:tab_indicator_moves_with_the_strip_spring
- cargo:clicking_a_tab_segment_shows_that_tab_and_reaches_no_client
- cargo:focusing_a_dialog_shows_its_parents_tab
- cargo:invisible_border::a_tab_segment_wins_over_the_resize_border_around_it
- cargo:runtime::tab_indicator_tests::switching_tabs_recolors_and_damages_both_segments
- proof:G-SCROLL-TABS
- proof:G-SCROLL-NEW-WINDOW
- runa:super_return_opens_a_new_window_in_scroll_mode_only
- runa:scroll_mode_takes_super_return_from_other_bindings
- runa:a_new_window_needs_a_focused_app_that_can_open_one
- proof:G-SCROLL-TOP-BAR
- cargo:super_ctrl_b_toggles_the_top_bar_and_moves_nothing
- cargo:gnome_mode_shows_the_top_bar_and_forwards_super_ctrl_b
- cargo:a_hidden_top_bar_leaves_the_layout_until_shown_or_in_use
- cargo:a_menu_of_a_hidden_top_bar_fits_the_output_and_shows_the_bar
- proof:D-TOUCH-STRIP
- cargo:a_sideways_touch_drag_from_the_top_bar_claims_the_strip
- cargo:taps_and_vertical_touch_drags_on_the_top_bar_stay_the_shells
- cargo:top_bar_touch_drags_need_the_bar_and_the_scroll_mode_desktop
- cargo:the_strip_stays_under_a_touch_from_the_top_bar
- cargo:a_top_bar_touch_drag_cancels_the_bar_and_scrolls_the_strip
- proof:V-STRIP-INSTALLED
- proof:V-STRIP-EDGE-STATIONARY
- proof:V-STRIP-COLUMN-CHORDS
- proof:G-SCROLL-FLOAT-HIDE
- proof:G-SCROLL-FLOAT-SWITCHER
- cargo:floating_windows_reports_the_floating_layer_and_its_dialogs
- cargo:floating_windows_round_trip_and_their_count_is_bounded
- cargo:floating_windows_stay_in_recency_order_with_the_setting_off
- cargo:a_focused_strip_window_lists_the_strip_first
- cargo:a_focused_floating_window_lists_the_floating_layer_first
- cargo:apps_are_grouped_after_the_layers_are_listed
- cargo:leaving_scroll_mode_restores_the_recency_order
- cargo:the_order_holds_while_the_switcher_is_open
- cargo:floating_layer_hides_and_shows_without_moving_or_restacking
- cargo:floating_layer_with_an_empty_strip_focuses_nothing_and_comes_back
- cargo:recent_floating_window_is_hidden_and_recalled
- cargo:activating_a_hidden_floating_window_reveals_it_alone
- cargo:leaving_scroll_mode_reveals_the_floating_layer
- cargo:floating_layer_does_nothing_without_floating_windows
- cargo:a_hidden_floating_window_tiled_and_floated_again_is_shown
- cargo:a_hidden_floating_windows_dialog_is_hidden_with_it
- cargo:recent_floating_window_is_recalled_when_its_dialog_was_focused_last
- cargo:floating_layer_leaves_scratch_overlay_windows_in_sight
- cargo:a_hidden_floating_window_that_becomes_a_scratch_overlay_is_shown
- runa:the_floating_layer_keys_are_unbound_by_default_and_follow_a_rebinding
- proof:S-RUNA-SCROLLING

**Evidence:**

a Tuna Desktop extra with niri 26.04 as its reference (`docs/niri-parity.md`): 16px gaps on every side, columns tiled on every edge (no CSD shadow; X11 columns through `_GTK_EDGE_CONSTRAINTS`, so a frames-client frame drops its shadow too), new columns right of the focused one by default (Super+Shift+W cycles PaperWM's open-window-position right, left, start, end, below, above, the last two joining the focused column; asserted by scripts/tuna-scroll-proof; Super+T takes the focused window, Super+Ctrl+T adds another and Super+T drops them as columns right of the focused one, asserted by scripts/tuna-scroll-proof; the cycle is written to `org.tuna.shell.strip open-window-position`, which the compositor follows live and the top panel's indicator in `crates/shell-common/src/strip_position.rs` shows, with a per-position icon and tooltip, only in scroll mode and with `show-bar-indicators` on (off by default, as niri has no such indicator); the indicator is its own top-bar button whose menu sets the key; asserted by scripts/tuna-scroll-proof's `open-window-position written left`), the view scrolling the least that shows the focused column whole (niri's default), niri's 4px focus ring, in GNOME's accent colour rather than niri's #7fc8ff;
the view glides to its target on niri's default view-movement spring (critically damped, stiffness 800, epsilon 0.0001; `crates/compositor/src/spring.rs`), settling in about 0.4 s, while clients are configured once at the target and only drawn positions animate, windows moving and changing height inside a column on the same spring;
columns hold several windows: Super+Shift+[ / Super+Shift+] consume a lone window into the bottom of the neighboring column or expel a shared one into a new column on that side keeping the column's width, Super+I / Super+O take the next column's top window and send the bottom one out (niri's actions; niri binds them to Mod+[ / Mod+] / Mod+, / Mod+., which PaperWM's keys took in #1989; GNOME 51 binds none of these chords), Super+Up/Down move focus inside a shared column and Shift moves the window;
the shell control protocol focuses, moves and resizes the focused column and reports the columns (`StripAction`, `StripLayout`; #2014);
with `org.tuna.shell.strip scripting` on (off by default), the user's own scripts do the same over the session bus through `org.tuna.Shell.Strip`, refused while locked and to Flatpak and Snap apps, each action answering whether it changed anything, and `RunAction` running any of the 86 strip bindings, Mosaic's eight chords, the layout switch (`set-layout-*`, `toggle-scrolling`) and the 13 keys of `org.tuna.shell.keybindings` and `toggle-clipboard-history` of `org.tuna.shell.clipboard` by name (the window, layer and monitor keys in the compositor, the rest sent to the shell as the `shell_action` feature; G-SCROLL-STRIP-RUN-ACTION, G-SCROLL-MOSAIC-LAYOUT-ACTIONS, G-SCROLL-SHELL-KEY-ACTIONS, and `runa/scrolling` for Runa's half; #4137) (`crates/compositor/src/strip_dbus.rs`; G-SCROLL-STRIP-DBUS proves the interface and its refusals on a private bus, G-SCROLL-SCRIPTING the calls in a live session and G-SCROLL-SCRIPTING-LOCKED the lock, which no cited run has passed yet; #2014);
while Super is held these focus keys only select (PaperWM's navigation): Super's release focuses the selected window and Escape goes back to the first;
meanwhile a minimap under the top bar shows the strip's columns with their app icons, the selected column highlighted and the part in view framed (#2010; G-SCROLL-MINIMAP, which no cited run has passed yet);
windows share the column height by weight, minimums are met and one resized window keeps a fixed height (niri `update_tile_sizes`), and column widths clamp to the clients' min/max sizes, re-sizing when a client changes them;
pointer move (Super+drag, or a client title drag through xdg move) carries the window as a drawn actor and drops it at the boundary nearest the pointer (niri `insert_position`): a column edge makes a new column, a window's top or bottom edge inside the column under the pointer joins that column, shown by niri's 300px insert hint (`insert_hint_area`; P-WM-22);
Escape, a VT switch, a shortcut-inhibitor lock and output, workspace or mode changes cancel back to the exact order and view;
an xdg resize or the GNOME modifier resize on the pointer's outer third of a window (niri `resize_edges_under`; P-WM-09's mouse-button-modifier and resize-with-right-button choose the modifier and button, not niri's fixed Mod+RMB) changes the column width from one side, clamped to 120 px through 4× the work-area width, and a window's height from its top or bottom (not the topmost top edge), with Escape restoring every height;
a window alone in its column shortens the same way from its bottom edge, up to the full column height, keeps that height while its column moves, gives a window that joins it an even share, and is full height again when left alone, also by a window that becomes its dialog;
a double click on a resize edge (two presses within 400 ms) toggles the column's full width from a side and resets the window's height from its top or bottom, as in niri (G-SCROLL-SIZES, which waits for `strip_animating` to be false before it clicks, passed in CI run 51277291603, gtk-shell-shard (3) and journey-shard (3), at `797d671d0`; #2307);
a full-width column's windows are told they are maximized and a maximized GTK window ignores its own edges, so the compositor takes the drag and double click itself from the first 10 px of the gap around it (never more than the gap), as a window's own border: the resize cursor shows on the edges a drag there would move, a drag may land on the width the column had before it went full, and a press checks that the client is alive; a parent blocked by its modal dialog, and the fixed dimension of a fixed-size window, have no such border; a column running off its output has none on the next one, and a tabbed column's is the shown tab's (`strip_gap_beside_a_full_width_column_drags_and_double_clicks`, `strip_gap_below_a_tile_of_a_full_width_column_drags_its_height`, `full_width_strip_column_is_resized_by_the_gap_beside_it`, `the_gap_beside_a_full_width_tabbed_column_leaves_the_shown_tab`, `a_full_width_column_has_no_border_on_the_neighbouring_output`, `a_full_width_column_on_an_output_without_focus_is_resized_by_the_gap`, `a_blocked_parent_is_not_resized_by_the_gap_beside_it`, `a_press_in_the_gap_beside_a_full_width_column_pings_its_client`, `a_fixed_size_full_width_column_has_no_border_in_the_gap`, `the_gap_cursor_shows_only_what_a_drag_would_move`; #2015, #3242);
Super+R then steps to the next larger preset;
Super+F gives the focused column the full work-area width and back (niri `maximize-column`) and Super+C centers it within the strip's ends (niri `center-column`);
these chords are the defaults of `org.tuna.shell.strip.keybindings`, one live accelerator list per action matched by keysym, so a letter follows the active layout (#2002, G-SCROLL-KEYBINDINGS);
Super+Shift+Page_Down/Up swaps the active workspace with its neighbour (niri `move-workspace-down/up`, #2003), workspace names staying with their position, while Super+Shift+Alt+Left/Right still moves one window as in GNOME;
niri's `focus-window-or-workspace-*`, `swap-window-*` and looping focus actions and PaperWM's `switch-second` to `switch-eleventh` are keys there too, unbound by default (#2002);
so are `focus-workspace-previous`, `move-column-to-workspace-previous` and `move-column-to-workspace-1` to `-9`, a number past the end meaning the last workspace, while Super+digit and Super+Above_Tab stay GNOME's (#2003; G-SCROLL-WORKSPACES binds the first and a numbered one, which no cited run has passed yet);
`move-column-to-new-workspace-below` and `-above`, unbound too, take the whole focused column to a workspace inserted next to the active one, and do nothing for a column alone on its workspace or with a fixed workspace count (#2003; G-SCROLL-WORKSPACES binds the first, which no cited run has passed yet);
Super+Ctrl+V, or Float and Tile in the window menu, moves the focused window between the strip and a floating layer above it, where GNOME's move, resize, maximize and edge tiling apply, Super+Ctrl+Shift+V moves focus between the two, and a right click while a window is dragged with the left button switches which of them it drops in (niri `toggle-window-floating`, `switch-focus-between-floating-and-tiling`; #1668, G-SCROLL-FLOAT);
with `org.tuna.shell.strip switcher-floating-separately` on (off by default), Runa's switchers list the focused window's layer first, floating or strip (PaperWM; #2012; G-SCROLL-FLOAT-SWITCHER, in `runa/switcher-layers`);
Super+Ctrl+B hides the top bar and shows it again without moving the strip (PaperWM; #2030);
Super+Return opens one more window of the focused app (PaperWM `new-window`; `crates/shell-common/src/keybindings.rs`), is grabbed only in scroll mode, and does nothing for an app with a single main window or no desktop file (#2019; G-SCROLL-NEW-WINDOW passed in the app-menu proof of CI run 51247709041, gtk-shell shard 2, at `6e5f0517c`);
Super+Ctrl+F expands it to the width the other whole columns leave, keeping them whole (`expand-column-to-available-width`), Super+Ctrl+C centers the whole columns in view as a group (`center-visible-columns`), Super+Ctrl+Shift+R steps the focused window, alone in its column or not, through the height presets and Super+Ctrl+R gives it its automatic height back, all consumed only in scroll mode;
in scroll mode a three-finger sideways swipe moves the view with the fingers and on release projects their momentum, snaps to a column edge and focuses the furthest whole column (niri `view_offset_gesture_end`), a vertical one switches workspaces (releasing on the `workspace-switch-animation` spring or `off` from the fingers' velocity, while `easing` keeps GNOME's release; `G-SCROLL-SWIPE-SPRING`), while a workspace slide runs every workspace in view shows its focus mark, as niri does, on the window that arriving there focuses, `paperwm` only if that is a column (`G-SCROLL-SWIPE`; #3540), and four fingers keep GNOME's overview swipe (`org.tuna.shell.strip touchpad-swipe`, #1648), and `strip-swipe-fingers` gives the strip four-finger sideways swipes instead, or none (#2028), `workspace-swipe-fingers` does the same for the up and down swipes that switch workspaces, leaving the others to the overview (#2028), while `strip-swipe-sensitivity` multiplies how far a swipe moves the strip and `strip-swipe-friction` divides how far it coasts after the fingers lift, both 1.0 (niri's behaviour) by default (#2028);
on a touchscreen one finger dragged sideways from the top bar scrolls the view 1:1 and settles on a column the same way, while a tap or a vertical drag stays with the bar (PaperWM, #2013; D-TOUCH-STRIP);
the panel shows the active workspace's GNOME `workspace-names` entry after Activities, in scroll mode only, with a mark before it in the colour `org.tuna.shell.strip workspace-colors` (empty by default) gives that name, and `org.tuna.shell.strip keep-named-workspaces` (off by default) keeps every workspace up to the last name, plus an empty one, there, and `open-on-workspace` (empty by default) opens an app on its named workspace without focus, and `workspace-backgrounds` (empty by default) shows a named workspace's own desktop picture instead of GNOME's while it is active, with the lock screen unchanged, and `workspace-directories` (empty by default) starts programs from the overview, the dash, app menus and the Run dialog in the active named workspace's directory, and `workspaces-without-top-bar` (empty by default) hides the top bar on the workspaces it names, where Super+Ctrl+B brings it back for that name only (#2006; G-SCROLL-WS-BACKGROUND, G-SCROLL-WS-DIRECTORY and G-SCROLL-WS-TOP-BAR, which no cited run has passed yet);
GNOME's up and down workspace keys (Ctrl+Alt+Up/Down, with Shift to move the window) go to the previous and next workspace in scroll mode only, the switcher popup stands in a column there, and a layout switch re-arranges an open overview (#2004; G-SCROLL-WS-VERTICAL, which no cited run has passed yet);
the overview's workspace cards and thumbnails stack in a column in scroll mode, and in its window picker a vertical swipe with `workspace-swipe-fingers` fingers moves that column, 300 units a workspace, while other vertical swipes keep GNOME's overview gesture (#2004; G-SCROLL-OVERVIEW-SWIPE, which no cited run has passed yet);
in that window picker the previews stand in one row in the strip's left-to-right order (#4159; a row wider than the card is clipped to it and pans with a sideways wheel or two-finger scroll, which selects the preview that comes to the middle and shows it as the hovered one, and lifting the fingers drops what a short scroll gathered, though a sideways touchpad swipe and the keyboard's arrow keys do not pan it yet) and a vertical wheel or two-finger scroll steps the column one workspace without moving a window (#3513; G-SCROLL-OVERVIEW-ORDER passed in CI run 52656103431, gtk-shell shard 3, at `97606713e`; the shard failed at a later, separate gate);
columns, widths and heights survive a Super+Shift+T round trip while floating rectangles restore exactly, and a window changing workspace leaves its column;
the Marlin image built from source in CI run 38878636595 drives the strip with real QMP input across 10 installed frames, including a grip resize, a title-drag reorder and a VT cancel, and a stationary edge (V-STRIP-INSTALLED, V-STRIP-EDGE-STATIONARY; `scripts/lib/vm_strip_acceptance.py`), and #812's exact-head run 40811403179 passed 11 frames with a compositor-owned Super+drag;
main marlin-vm run 43698158084 (`30e46799e`, package `1.0.0beta.3-1`) passed V-STRIP-INSTALLED's 14 installed frames, adding a real Super+] consume, a GTK grip height resize inside the shared column and a Super+] expel, and V-STRIP-EDGE-STATIONARY;
V-STRIP-COLUMN-CHORDS, inside the same installed strip run, walks focus with Super+Up/Down in the shared column and drives Super+Shift+[ expel, Super+I take, Super+O send and Super+Shift+] consume, each endpoint three stable compositor snapshots, which no cited run has passed yet, so the installed proof does not yet cover Super+Up/Down inside a column or Super+[ / Super+, / Super+., and the row stays nested;
Runa Tuna shows the minimap, the name, its mark, the picture and the position bar by the same rules, checked in a session by `runa/scrolling`; Runa's minimap also fades in and out over 150 ms (`strip::MAP_FADE`), kept under Reduced Motion, instant with animations off and scaled by the slow-down factor, which the GTK shell's does not (#3540; `the_map_fades_as_the_motion_policy_has_it` and `the_map_has_nothing_in_it_until_it_is_shown` in `runa/src/strip.rs`; in a session, `runa/motion`'s `map` part requires pictures of the map part of the way, coming and going)
Runa's workspace popup, a column in scroll mode, stands in the middle of the monitor's right edge (left in a right-to-left locale), and at the bottom centre in the other layouts (#3992; `the_upright_popup_is_at_the_side_of_the_monitor` in `runa/src/strip.rs`; `runa/scrolling` checks where the popup is in a session, windowed and scrolling).
