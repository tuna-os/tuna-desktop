# P-WM-14

**Behavior:** GNOME 51 has no Mosaic layout: windows always float (GNOME Design's Mosaic is mockups and the MosaicWM extension only). Tuna experiment beyond GNOME 51: `org.tuna.shell.wm layout-mode` = `mosaic` (default `windowed`) arranges the active workspace's floating windows on each output without overlap, shrinking them toward their minimum, least recently used first, before overflowing windows become scaled transients stashed along the bottom edge; `overflow` = `new-workspace` instead moves it, or a maximized or fullscreen window, alone to a new workspace until it is restored or fits again

**Status:** deviation

**Owner:** Deliberate addition, off by default so GNOME 51's floating default is unchanged; leaving scroll mode returns to it when it was the layout before. G-MOSAIC-STASH and G-MOSAIC-FREEZE run in the gtk-shell lane. Owner: compositor; tracked in #1685

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-MOSAIC-SETTING
- proof:G-QS-WINDOW-LAYOUT
- runa:window_layouts_map_to_the_layout_mode_values
- runa:window_layout_press_goes_back_to_the_last_other_layout
- cargo:window_layout_settings_open_their_extensions_page
- cargo:actual_gtk_rows_write_the_keys_the_shell_watches
- proof:G-MOSAIC-MIGRATE
- proof:G-MOSAIC-ARRANGE
- proof:G-MOSAIC-EDGE-TILE
- cargo:mosaic_lays_out_beside_an_edge_tiled_window
- cargo:mosaic_uses_the_whole_work_area_when_both_halves_are_tiled
- cargo:mosaic_keeps_the_overflow_beside_an_edge_tiled_window
- cargo:mosaic_edge_tile_leaves_other_outputs_their_work_area
- cargo:mosaic_float_places_a_window_beside_an_edge_tiled_one
- cargo:mosaic_new_workspace_policy_fits_beside_an_edge_tiled_window
- cargo:mosaic_keeps_a_transient_wider_than_the_free_half_on_screen
- cargo:mosaic_drag_preview_beside_an_edge_tiled_window
- cargo:mosaic_drag_preview_of_a_wide_transient_beside_an_edge_tiled_window
- cargo:mosaic_keeps_a_wide_dialog_on_screen_beside_an_edge_tiled_window
- cargo:mosaic_leaves_a_managed_dialog_in_place_when_its_parent_moves
- cargo:mosaic_leaves_the_dialog_of_a_tiled_dialog_in_place
- cargo:mosaic_carries_the_dialog_under_a_tiled_dialogs_restore_rectangle
- cargo:mosaic_float_keeps_a_carried_wide_dialog_on_screen
- cargo:mosaic_gives_back_the_half_of_a_tiled_dialog_hidden_with_its_parent
- proof:G-MOSAIC-OVERFLOW
- proof:G-MOSAIC-DRAG
- proof:G-MOSAIC-RELAYOUT
- proof:G-MOSAIC-REORDER
- proof:G-MOSAIC-DROP-PREVIEW
- proof:G-MOSAIC-FREE-SPACE
- proof:G-MOSAIC-SWAP
- proof:G-MOSAIC-SHRINK
- proof:G-MOSAIC-GROW
- proof:G-MOSAIC-ORDER
- proof:G-MOSAIC-NEW-WORKSPACE
- proof:G-MOSAIC-COVER-WORKSPACE
- proof:G-MOSAIC-OUTPUTS
- proof:G-MOSAIC-HOTPLUG
- proof:G-MOSAIC-LRU
- cargo:shrinking_tiles_windows_that_would_overflow
- cargo:closing_windows_lets_the_rest_grow_back
- cargo:the_least_recently_used_window_shrinks_first
- cargo:a_more_recent_window_shrinks_only_after_the_less_recent_are_at_their_minimum
- cargo:equal_ranks_shrink_together_and_deterministically
- cargo:random_recency_ranks_always_validate
- cargo:mosaic_shrinks_the_least_recently_used_window_first
- cargo:a_window_overflows_only_when_minimum_sizes_do_not_fit
- cargo:random_shrinkable_inputs_always_validate
- cargo:mosaic_arranges_floating_windows_without_overlap
- cargo:mosaic_stashes_overflowing_windows_and_focus_brings_one_forward
- cargo:mosaic_holds_layout_while_a_window_covers_the_work_area
- cargo:mosaic_carries_dialogs_and_arranges_a_window_moved_to_another_output
- cargo:mosaic_lays_out_each_output_separately
- cargo:mosaic_new_workspace_policy_applies_per_output
- cargo:mosaic_output_layouts_survive_hotplug
- cargo:mosaic_overflow_survives_hotplug
- cargo:mosaic_drop_on_a_slot_reorders_and_persists_across_relaunch
- cargo:mosaic_drop_in_free_space_takes_the_nearest_place_and_persists
- cargo:mosaic_nudge_into_free_space_keeps_the_order
- cargo:mosaic_floated_window_dropped_in_free_space_stays_floating
- cargo:mosaic_transient_dropped_in_free_space_stays_there
- cargo:mosaic_drag_previews_where_the_window_lands
- cargo:mosaic_drag_previews_the_size_a_shrunk_window_lands_at
- cargo:mosaic_drag_preview_leaves_out_a_window_minimized_meanwhile
- cargo:mosaic_drag_preview_makes_room_for_a_window_that_joins_meanwhile
- cargo:mosaic_drag_preview_follows_a_window_resized_meanwhile
- cargo:mosaic_drag_to_a_screen_edge_previews_the_snap
- cargo:mosaic_reopened_window_takes_the_place_left_among_its_apps_windows
- cargo:mosaic_reopened_window_takes_its_place_with_its_app_on_another_workspace
- cargo:mosaic_relaunched_window_takes_its_place_with_its_app_on_another_workspace
- cargo:mosaic_reopened_window_leaves_minimized_and_newer_windows_their_places
- cargo:mosaic_window_moved_to_another_output_joins_as_the_newest
- cargo:mosaic_drop_of_the_transient_on_a_slot_swaps_and_persists_across_relaunch
- cargo:mosaic_swapped_out_window_is_the_transient_in_front
- cargo:mosaic_drop_on_a_miniature_swaps_with_it
- cargo:mosaic_refused_swap_keeps_the_order_and_shows_no_preview
- cargo:mosaic_nudge_of_the_transient_over_a_slot_does_not_swap
- cargo:mosaic_new_workspace_policy_does_not_swap
- cargo:mosaic_snapping_move_over_a_slot_keeps_the_order
- cargo:mosaic_drop_on_a_slot_reorders_without_edge_tiling
- cargo:mosaic_click_ending_a_keyboard_move_keeps_the_order
- cargo:mosaic_touch_drop_reorders_and_a_cancelled_one_does_not
- cargo:mosaic_drop_on_a_slot_not_shown_keeps_the_order
- cargo:verified_launcher_dropped_on_a_mosaic_slot_keeps_the_order
- cargo:mosaic_order_ranks_each_window_of_an_app
- cargo:mosaic_order_remembers_one_entry_per_window
- cargo:mosaic_order_store_survives_reload_and_rejects_bad_files
- cargo:a_drop_takes_the_targets_slot
- cargo:a_drop_never_makes_a_tiled_window_overflow
- cargo:a_drop_that_would_push_a_tiled_window_out_is_refused
- cargo:a_free_space_drop_takes_the_nearest_place_on_the_shelf
- cargo:a_free_space_drop_picks_the_nearest_shelf
- cargo:a_free_space_drop_follows_columns
- cargo:a_free_space_drop_never_changes_which_windows_overflow
- cargo:a_swap_puts_the_transient_in_the_tiled_windows_place
- cargo:a_swap_that_would_push_another_tiled_window_out_is_refused
- cargo:a_swap_with_a_transient_that_does_not_fit_is_refused
- cargo:a_swap_needs_a_transient_and_a_tiled_window
- cargo:mosaic_transient_policy_keeps_overflow_on_its_workspace
- cargo:mosaic_new_workspace_policy_moves_overflow_and_returns_it_when_it_fits
- cargo:mosaic_new_workspace_policy_moves_maximized_and_fullscreen_windows
- cargo:mosaic_new_workspace_policy_follows_renumbering_and_keeps_focus
- cargo:mosaic_new_workspace_policy_yields_to_fixed_workspaces_and_the_user
- cargo:mosaic_ignores_the_maximized_buffer_of_a_restored_window
- cargo:mosaic_overflow_defaults_to_transient_and_updates_live
- cargo:layout_mode_migrates_the_two_enabled_keys
- cargo:super_shift_t_returns_to_the_previous_layout
- cargo:wm_preferences::tests::deprecated_enabled_keys_migrate_once_to_layout_mode
- cargo:wm_preferences::tests::migration_never_overrides_a_chosen_layout_mode
- cargo:wm_preferences::tests::layout_mode_writes_are_read_back_live
- cargo:wm_preferences::tests::ship_schema_has_one_layout_mode_instead_of_two_enabled_keys
- cargo:a_window_that_does_not_fit_leaves_room_for_later_ones
- cargo:random_inputs_always_validate
- cargo:the_newest_window_overflows_and_the_rest_do_not_move
- cargo:layouts_are_deterministic
- cargo:relayout_after_close_and_resize_stays_valid
- cargo:the_same_windows_tile_in_any_open_order
- cargo:six_windows_try_the_area_and_height_orders
- proof:G-MOSAIC-STASH
- proof:G-MOSAIC-FREEZE
- cargo:mosaic_keeps_the_stash_below_a_covering_window
- cargo:mosaic_stashed_window_focused_while_covered_is_on_screen
- cargo:mosaic_stashed_window_is_on_screen_once_mosaic_stops
- cargo:mosaic_stash_survives_an_output_below_the_primary
- cargo:mosaic_stashed_window_takes_no_input_outside_its_slot
- cargo:mosaic_stashed_window_does_not_uncover_a_fullscreen_output
- cargo:popups_draw_above_mosaic_miniatures
- cargo:mosaic_stash_input_maps_to_the_full_size_surface
- cargo:a_touch_on_a_mosaic_miniature_lands_at_the_matching_client_point
- cargo:mosaic_dialog_waits_with_its_stashed_parent_and_brings_it_forward
- cargo:mosaic_click_on_a_miniature_with_a_modal_dialog_brings_it_forward
- cargo:mosaic_miniature_is_not_moved_or_resized_by_a_modifier_drag
- cargo:mosaic_miniature_overlaps_the_dock_where_it_is_drawn
- cargo:mosaic_stash_slides_with_its_workspace
- cargo:mosaic_stash_follows_its_renumbered_workspace
- cargo:mosaic_miniatures_hold_no_pointer_constraint
- cargo:mosaic_pointer_warp_lands_on_the_miniature
- cargo:a_miniature_buffer_puts_the_window_geometry_in_the_slot
- cargo:per_output_slide_clip_and_distances_follow_policy_and_view
- cargo:mosaic_ignores_a_late_maximized_buffer_after_a_restore
- cargo:mosaic_ignores_a_late_tiled_buffer_after_a_restore
- cargo:mosaic_miniature_is_not_focused_by_the_pointer_resting_on_it
- cargo:mosaic_miniature_keeps_its_slot_while_a_window_is_dragged_off_maximize
- cargo:mosaic_stashed_window_dragged_off_maximize_is_no_miniature
- cargo:mosaic_only_focus_lifts_a_miniature_over_a_covering_window
- cargo:mosaic_overview_glides_miniatures_between_their_slot_and_preview
- cargo:a_mosaic_miniature_minimizes_from_its_slot_and_returns_to_it
- cargo:a_covered_mosaic_miniature_minimizes_from_its_slot
- cargo:a_mosaic_miniature_closed_while_minimizing_goes_on_from_its_slot
- cargo:a_window_opening_into_the_mosaic_stash_grows_in_its_slot
- cargo:a_mosaic_miniature_maximizes_from_its_slot
- cargo:a_mosaic_miniature_is_drawn_below_a_covering_window

**Evidence:**

centred-shelf layout as a pure, deterministic function (`crates/compositor/src/mosaic_layout.rs`), applied by `crates/compositor/src/windows/mosaic.rs`;
overflow follows the 2026-12-03 transient-windows mockup by default, including scaled bottom-edge stash slots and one foreground transient, the 2023 new-workspace rule by choice;
maximized and fullscreen windows hold the arrangement until restored;
beside a window tiled to one side the others are laid out in the other half;
a tiled window dropped with the pointer on another's slot takes that slot, an order kept by app id across relaunches;
dropped in free space it takes the place in the order nearest the pointer;
the transient in front dropped on a tiled window's slot, or a tiled window dropped on a miniature, swaps the two, the tiled one becoming the transient in front (not under `new-workspace`);
the tile preview shows where the dropped window will land;
each output has its own work area, order and overflow, kept across hotplug ([experimental-modes.md](../experimental-modes.md))
