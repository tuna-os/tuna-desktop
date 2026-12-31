# P-WM-17

**Behavior:** Niri scroll mode keeps a separate view position for each workspace and stacks workspaces vertically

**Status:** partial

**Owner:** the strip clipping gaps of #3389 are closed.

**Tests:**

- cargo:scroll_view_offset_is_restored_per_workspace
- cargo:each_workspace_strip_keeps_its_own_drawn_view
- cargo:strip_columns_keep_one_owner_and_follow_the_primary
- cargo:strip_sticky_column_stays_put_while_another_strip_shows_and_scrolls
- proof:G-SCROLL-WORKSPACE-VIEW
- proof:G-SCROLL-VERTICAL-SLIDE
- proof:G-SCROLL-SWIPE
- proof:G-SCROLL-SWIPE-FINGERS
- cargo:strip_is_laid_out_on_a_primary_away_from_the_origin
- cargo:strip_edge_preview_is_at_the_edges_of_a_primary_away_from_the_origin
- cargo:overview_miniatures_of_a_strip_away_from_the_origin_stay_in_their_cards
- cargo:strip_fullscreen_column_follows_the_primary
- proof:H-SCROLL-ORIGIN
- cargo:strip_columns_stay_off_the_neighbouring_output
- proof:H-SCROLL-CLIP
- cargo:a_closing_strip_windows_ghost_stays_off_the_neighbouring_output
- cargo:a_strip_size_change_snapshot_is_cut_to_the_strips_output
- cargo:an_x11_strip_windows_menu_stays_off_the_neighbouring_output
- cargo:an_x11_strip_windows_drag_icon_notification_and_tooltip_are_not_clipped
- cargo:an_x11_menu_owned_only_by_process_is_not_clipped_to_a_strip
- cargo:a_grabbed_menu_gets_a_press_on_its_cut_off_part_as_one_outside
- cargo:a_drag_released_on_a_menus_cut_off_part_does_not_release_inside_it
- cargo:a_press_on_an_x11_window_under_a_menus_cut_off_part_does_not_reach_the_menu
- cargo:a_touch_on_an_x11_window_under_a_menus_cut_off_part_does_not_reach_the_menu
- cargo:a_pen_on_an_x11_window_under_a_menus_cut_off_part_does_not_reach_the_menu
- cargo:a_wheel_turn_after_a_menu_opens_under_a_still_pointer_does_not_reach_it
- cargo:a_menu_closing_under_a_still_pointer_gives_x11_the_real_position_again
- cargo:a_button_held_while_a_menu_opens_under_it_is_not_released_inside_it
- cargo:a_finger_held_while_a_menu_opens_under_it_is_not_released_inside_it
- cargo:a_pen_held_still_while_a_menu_opens_under_it_does_not_tip_inside_it
- cargo:a_pen_held_still_while_a_menu_opens_with_x11_windows_everywhere_does_not_tip_into_x11
- cargo:a_pen_tip_at_a_new_position_without_motion_is_told_to_xwayland_there
- cargo:a_pen_held_still_while_a_menu_opens_over_a_window_tips_into_the_menu
- cargo:a_press_on_a_menus_cut_off_part_reaches_no_window_under_a_fullscreen_owner
- cargo:a_press_on_a_menus_cut_off_part_reaches_no_window_with_x11_windows_everywhere
- cargo:a_press_on_a_menus_cut_off_part_reaches_no_window_under_a_fullscreen_owner_on_a_shorter_output
- cargo:a_press_on_a_menus_cut_off_part_reaches_no_window_with_x11_windows_on_outputs_of_unequal_height
- cargo:each_output_keeps_its_own_strip_and_offset
- cargo:a_secondary_strip_is_on_every_workspace_by_default
- cargo:layout_events_see_secondary_columns_by_default
- cargo:default_setting_strips_survive_primary_setting_and_output_changes
- cargo:unplugging_the_primary_keeps_its_columns_on_their_workspaces
- cargo:a_window_of_a_secondary_column_goes_to_no_other_workspace
- proof:H-SCROLL-OUTPUTS
- cargo:strips_survive_unplug_replug_primary_and_scale_changes
- cargo:strip_drag_rehomes_a_displaced_column_only_when_its_place_changes
- cargo:a_floating_window_dragged_into_the_strip_is_rehomed
- cargo:a_window_opening_in_a_displaced_column_takes_its_home
- cargo:a_column_entering_scroll_mode_takes_its_first_windows_home
- cargo:a_column_leaving_scroll_mode_is_on_one_output
- cargo:a_column_left_by_its_first_window_stays_on_its_output
- cargo:a_column_leaving_scroll_mode_keeps_its_disconnected_home
- cargo:dialogs_leave_scroll_mode_with_their_parents_column
- cargo:a_floating_windows_dialog_leaves_scroll_mode_with_its_home
- cargo:a_dialog_opened_in_scroll_mode_leaves_it_on_its_parents_output
- cargo:a_column_resized_onto_another_output_takes_it_as_home
- cargo:a_dialog_losing_its_parent_becomes_a_column_of_its_home
- cargo:a_kept_strip_view_is_dropped_with_the_last_home_on_its_output
- cargo:a_kept_strip_offset_is_clamped_to_the_new_extent
- cargo:an_old_primary_returning_as_a_secondary_keeps_its_view
- cargo:strips_come_back_whatever_order_three_outputs_go_and_return_in
- proof:H-SCROLL-REPLUG
- cargo:strip_input_and_new_windows_follow_the_focused_output
- cargo:keys_on_an_empty_output_leave_the_other_strip_alone
- cargo:a_swipe_during_a_strip_navigation_moves_the_strip_under_the_pointer
- cargo:a_finger_swipe_moves_the_strip_under_the_finger_not_the_pointer
- cargo:closing_the_overview_keeps_the_focused_output
- cargo:a_press_on_another_output_keeps_the_focus_mark_on_the_focused_window
- cargo:a_press_on_another_output_keeps_the_focused_floating_window_on_top
- cargo:keys_on_the_focused_output_pass_over_minimized_windows
- cargo:a_workspace_switch_in_the_overview_moves_the_focused_output
- cargo:closing_the_focused_window_in_the_overview_moves_the_focused_output
- cargo:a_press_on_a_straddling_window_keeps_its_keys
- cargo:a_press_on_a_popup_across_the_edge_keeps_its_windows_keys
- cargo:hovering_back_over_the_focused_window_brings_the_focused_output_back
- cargo:a_window_sent_to_its_named_workspace_keeps_the_focused_output
- cargo:a_launcher_hands_focus_back_without_moving_the_focused_output
- proof:H-SCROLL-FOCUSED-OUTPUT
- cargo:a_strip_window_dropped_on_another_output_joins_its_strip
- cargo:a_strip_window_dropped_on_another_output_floats_there
- cargo:a_strip_move_over_another_output_scrolls_that_strip_at_its_edges
- proof:H-SCROLL-DRAG
- cargo:a_toplevel_dragged_strip_window_drops_into_another_outputs_strip
- cargo:a_cancelled_toplevel_drag_over_another_output_puts_the_window_back
- cargo:a_toplevel_drag_over_another_output_scrolls_that_strip_at_its_edges
- proof:H-SCROLL-TOPLEVEL-DRAG
- cargo:column_moves_to_the_neighbouring_monitor_whole
- proof:H-SCROLL-MOVE-MONITOR
- cargo:super_shift_arrows_focus_a_monitor_only_on_an_axis_with_one
- proof:H-SCROLL-FOCUS-MONITOR
- cargo:strip_edge_preview_shows_on_a_secondary_outputs_strip
- proof:H-SCROLL-EDGE-SECONDARY
- cargo:strip_popups_are_constrained_to_the_strips_output
- cargo:strip_submenus_are_constrained_to_the_strips_output
- cargo:strip_tab_indicators_stay_off_the_neighbouring_output
- cargo:strip_columns_do_not_reach_the_neighbouring_outputs_consumers
- cargo:a_column_past_the_strips_output_prefers_it
- cargo:strip_columns_do_not_cover_windows_on_the_neighbouring_output
- cargo:a_column_past_the_primary_stays_in_the_primarys_selector
- cargo:strip_column_edges_do_not_catch_windows_on_the_neighbouring_output
- cargo:strip_columns_take_no_placement_room_on_the_neighbouring_output
- cargo:strip_columns_do_not_reach_the_neighbouring_outputs_panel_or_cover_it
- cargo:strip_columns_are_paced_by_the_strips_output
- cargo:strip_column_dialogs_maximize_on_the_strips_output
- cargo:strip_column_bell_flashes_stay_off_the_neighbouring_output
- cargo:strip_columns_obscure_only_what_they_show_on
- cargo:strip_edge_preview_shows_a_column_clipped_at_a_neighbouring_output
- cargo:strip_close_dialogs_belong_to_the_strips_output
- cargo:a_vertical_swipe_takes_niris_300_units_and_a_sideways_one_gnomes_400
- cargo:a_swipes_release_uses_the_distance_of_its_axis
- cargo:a_vertical_switch_stacks_the_next_workspace_below
- cargo:right_to_left_mirrors_a_horizontal_switch_without_a_vertical_offset
- cargo:a_press_during_a_sideways_swipe_or_its_release_finishes_sideways
- cargo:a_vertical_swipe_during_a_sideways_release_settles_it_and_starts_vertical
- cargo:a_vertical_slide_stacks_the_wallpapers_with_a_band_between
- cargo:scroll_mode_switches_slide_windows_vertically_and_other_layouts_sideways
- cargo:a_lone_column_on_the_last_occupied_workspace_does_not_move_down
- cargo:a_column_beside_another_moves_down_from_the_last_occupied_workspace
- cargo:a_lone_column_above_the_last_occupied_workspace_moves_down
- cargo:a_sticky_window_does_not_let_a_lone_column_move_down
- cargo:a_lone_column_leaves_a_kept_workspace
- cargo:a_lone_column_leaves_a_leased_workspace
- cargo:a_strip_columns_popups_draw_above_the_neighbouring_columns
- proof:G-SCROLL-POPUP-ABOVE

**Evidence:**

Scroll mode stores strip offsets per workspace, restores them when switching back, and keeps each offset with its workspace when insertion shifts indices.
The desktop proof runs the workspace-view regression.
Each strip also has its own drawn position and animation, so a switch does not slide one workspace's view in from another's, and a strip left mid-animation settles (part of `docs/adr/0019-scroll-mode-output-model.md` slice 3).
Key, wheel and vertical-swipe switches slide vertically by the output's height plus a tenth; a sideways workspace swipe keeps GNOME's sideways slide (`docs/adr/0016-scroll-mode-vertical-workspaces.md`).
A vertical desktop swipe takes niri's 300 touchpad units per workspace, a sideways one GNOME's 400.
A strip is laid out where its output is, the primary's wherever the primary is, with its edge preview (`docs/adr/0019-scroll-mode-output-model.md` slice 1). H-SCROLL-ORIGIN shows it on three vkms connectors with B primary to the right of A. A strip column and its dialogs are drawn and take input only on their owner's output, and do not count as windows of the output their rectangle reaches (slice 2); H-SCROLL-CLIP shows that a click there does not focus them. So are a closing window's ghost, the size-change snapshot and an X11 window's override-redirect menus (by type, and transient for the window); drag icons, notifications, tooltips and menus tied to a window only by its process are not. On a menu's cut-off part Xwayland is told a point outside every X11 window, so a press there closes a menu that holds the pointer grab, as any click outside it does; with no such point left, it reaches no X11 window. Each column stores the output that owns it, one for all its members and their dialogs, and it is laid out, clipped and hit-tested from that output. Every output has a strip and view of its own, the focused output's being the active one: that of the window last focused, or the one last pressed on, where new windows open (slice 5; H-SCROLL-FOCUSED-OUTPUT). With `workspaces-only-on-primary` on, the default, a secondary output's strip is shown on every workspace; with it off, each workspace has its own. An unplugged output's columns are appended to the primary's, each on its workspace for a disconnected primary. A change of primary moves no column between outputs; only the views are keyed anew. A window of a secondary strip shown on every workspace cannot be moved to another one (part of slice 3; H-SCROLL-OUTPUTS). A client drag scrolls the strip of the output the pointer is on. Edge previews show at the left and right edges of every output, for the strip visible there, and a click or dwell focuses that column and its output (H-SCROLL-EDGE-SECONDARY). A replugged output takes back the columns whose home it is, in their current order, and its kept views, clamped to their strips; its views are kept by name while a window has its home there (slice 4; H-SCROLL-REPLUG). A window moved by pointer or finger shows the insert hint of the strip under it, scrolls that strip at its edges and drops into it, which makes that output its home; Escape or an output change puts it back (slice 6; H-SCROLL-DRAG). Super+Shift+Ctrl+arrows move the focused column whole to the neighbouring output, which becomes its home, and focus follows (slice 7; H-SCROLL-MOVE-MONITOR). Super+Shift+arrows focus the neighbouring output on an axis that has one, and move as before on an axis without (slice 8; H-SCROLL-FOCUS-MONITOR). A client's toplevel drag of a strip window shows the insert hint, scrolls at the edges and drops on another output the same way, and a cancelled one puts the window back (H-SCROLL-TOPLEVEL-DRAG).
An application window's menus and submenus are drawn above every strip column, as input picks them first, and stay clipped to the strip's output (G-SCROLL-POPUP-ABOVE, on a real renderer's element order, not drawn pixels).
