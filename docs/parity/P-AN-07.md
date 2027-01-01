# P-AN-07

**Behavior:** Overview transitions: open/close easing, gesture momentum, picker and app grid, hover, thumbnails, drag, search, dash and panel

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-OVERVIEW-EASING
- proof:G-PANEL-TRANSITION
- proof:G-OV-APPGRID
- proof:G-SEARCH-FADE
- proof:G-GRID-SLIDE
- proof:G-DASH-MOTION
- proof:G-DASH-PIN-DND
- proof:G-DASH-DRAG-FADE
- proof:G-OV-DRAG-REVERT-HOVER
- proof:G-OVERVIEW-HOVER-FADE
- proof:G-SWIPE-PROGRESS
- proof:G-SWIPE-GNOME51
- cargo:a_new_preview_scales_in_as_in_the_gnome_51_capture
- cargo:opening_and_closing_match_the_gnome_51_capture
- cargo:overview::tests::card_shadows_do_not_scale_with_the_card
- cargo:overview::tests::app_grid_cards_are_square_over_the_gnome_51_shadow
- cargo:overview::tests::the_shadow_fills_the_picker_cards_rounded_corners_as_gnome_51
- cargo:overview::tests::the_app_grid_card_radius_matches_the_gnome_51_capture
- cargo:overview::tests::a_held_swipe_draws_the_card_as_the_gnome_51_capture
- cargo:overview::tests::an_app_grid_swipe_draws_the_card_and_releases_as_the_gnome_51_capture
- cargo:overview_card::tests::shadow_geometry_does_not_change_with_the_cards_size
- cargo:the_app_grid_swap_matches_the_gnome_51_capture
- cargo:the_app_grid_swap_previews_match_the_gnome_51_capture
- cargo:a_drag_during_the_app_grid_swap_leaves_the_other_previews_alone
- cargo:a_drag_starting_during_the_app_grid_swap_picks_the_preview_up_where_it_is
- cargo:a_hovered_preview_keeps_its_growth_through_the_app_grid_swap
- cargo:the_app_grid_swap_starts_from_an_unfinished_morph
- cargo:a_window_still_scaling_in_keeps_a_real_size_through_the_app_grid_swap
- cargo:a_window_closing_on_the_way_to_the_grid_does_not_move_the_others
- cargo:a_window_off_the_screen_is_cut_by_the_workspace_box_through_the_app_grid_swap
- cargo:an_interrupted_app_grid_swap_keeps_what_it_cut_hidden_at_first
- cargo:closing_during_the_app_grid_swap_returns_whole_windows_to_the_desktop
- cargo:a_dragged_preview_is_not_clipped_during_the_app_grid_swap
- cargo:app_grid_swap_carries_clipped_windows_with_their_cards
- cargo:search_fades_match_the_gnome_51_capture
- cargo:the_snap_back_icon_opacity_matches_the_gnome_51_capture
- cargo:the_snap_back_icon_opacity_is_cleared
- cargo:the_snap_back_icon_stays_faded_over_the_workspace_strip
- cargo:a_drop_onto_nothing_publishes_the_preview_opacity_through_the_snap_back
- cargo:a_snap_back_starts_where_it_was_dropped_all_over_the_strip
- cargo:a_preview_gliding_over_the_strip_is_not_a_miniature
- cargo:the_snap_back_glide_matches_the_gnome_51_capture
- cargo:a_snap_back_glide_ends_whole_under_the_pointer
- cargo:a_preview_glide_round_trips_and_its_geometry_is_bounded
- cargo:overview_preview_glide_holds_the_latest_payload_and_is_dropped_on_reconnect
- cargo:preview_chrome::tests::a_gliding_previews_icon_sits_on_it_at_its_scale
- cargo:preview_chrome::tests::only_a_preview_off_the_list_is_held
- cargo:a_held_previews_icon_follows_it_and_is_cleared
- cargo:preview_chrome::tests::the_surface_drawn_at_the_drop_holds_the_whole_glide
- cargo:neighbouring_cards_carry_their_windows_through_the_transition
- cargo:a_neighbouring_cards_window_is_spread_in_a_picker_slot
- cargo:same_centred_windows_keep_their_order_when_their_workspace_becomes_active
- cargo:a_swipe_does_not_cut_a_slot_reaching_into_the_margin
- cargo:the_app_grid_morph_does_not_cut_a_slot_reaching_into_the_margin
- cargo:a_neighbouring_cards_previews_move_when_a_window_there_comes_or_goes
- cargo:a_swipe_matches_the_gnome_51_capture
- cargo:swipe_release_projects_velocity_like_gnome
- cargo:the_app_grid_swap_morphs_out_sine_over_250_ms
- cargo:hover_grows_over_200_ms_out_quad
- cargo:thumbnail_add_and_collapse_match_the_gnome_51_capture
- cargo:the_thumbnail_strip_appears_and_goes_as_in_the_gnome_51_capture
- cargo:the_thumbnail_strip_turns_back_from_where_it_is
- cargo:a_reversed_thumbnail_add_starts_from_the_drawn_strip
- cargo:thumbnail_changes_keep_rtl_columns_and_the_motion_policy
- cargo:each_thumbnail_is_painted_at_its_own_opacity
- cargo:a_faded_out_thumbnail_takes_no_drop
- cargo:another_morph_leaves_the_thumbnail_change_running
- cargo:only_a_strip_that_stays_gets_the_thumbnail_change
- cargo:a_second_strip_change_keeps_the_leaving_windows_opacity
- cargo:leaving_and_faded_thumbnails_are_no_targets
- cargo:an_arriving_trailing_thumbnail_keeps_the_end_drop_at_its_number
- cargo:a_drag_spreads_thumbnails_that_are_changing
- cargo:an_invisible_active_thumbnail_has_no_ring_and_the_placeholder_stays
- cargo:hover_matches_the_gnome_51_capture
- cargo:hover_grows_the_longer_side_by_five_pixels
- cargo:hovered_preview_grows_its_longer_side_five_pixels
- cargo:tests::hover_growth_is_recovered_from_the_grown_size
- cargo:leaving_a_preview_keeps_it_hovered_for_750_ms
- cargo:entering_another_preview_ends_the_hover_leave_delay_at_once
- cargo:returning_to_a_preview_cancels_the_hover_leave_delay
- cargo:a_drag_closing_or_a_lost_window_cancels_the_hover_leave_delay
- cargo:the_hover_leave_delay_ignores_the_motion_policy
- cargo:preview_chrome::tests::the_hover_overlay_matches_the_gnome_51_capture
- cargo:preview_chrome::tests::a_reversed_hover_overlay_fade_starts_from_the_drawn_opacity
- cargo:preview_chrome::tests::the_hover_overlay_fade_keeps_reduced_motion_off_and_slow_down
- cargo:preview_chrome::tests::the_hover_chrome_travels_with_the_window_as_gnome_51
- cargo:preview_chrome::tests::the_hover_chrome_travel_matches_the_rectangles_gnome_51_drew
- cargo:hover_travel_settles_as_gnome_51_measured
- cargo:preview_chrome::tests::a_reversed_hover_travel_continues_from_the_drawn_place
- cargo:preview_chrome::tests::the_hover_travel_keeps_reduced_motion_off_and_slow_down
- cargo:preview_chrome::tests::the_published_close_button_is_where_it_settles
- cargo:drags_shrink_then_snap_back_or_revert_like_gnome
- cargo:search_fades_the_workspaces_over_250_ms
- cargo:grid_slide::tests::the_app_grid_slide_matches_the_gnome_51_capture
- cargo:grid_slide::tests::a_reversed_app_grid_slide_starts_from_the_drawn_offset
- cargo:grid_slide::tests::reduced_motion_and_off_do_not_slide_the_app_grid_and_slow_down_scales
- cargo:grid_slide::tests::show_apps_slides_at_full_opacity_and_only_fades_without_motion
- cargo:grid_slide::tests::a_reversal_carries_the_drawn_offset_and_opacity_into_the_slide
- cargo:grid_slide::tests::the_app_grid_takes_no_input_over_the_dash
- cargo:layer::tests::the_top_bar_and_its_menus_stack_above_the_overview
- cargo:grid_slide::tests::a_hide_never_raises_the_opacity
- cargo:grid_slide::tests::a_held_app_grid_swipe_and_release_match_the_gnome_51_capture
- cargo:grid_slide::tests::a_held_app_grid_swipe_and_release_slide_under_every_motion_policy
- cargo:layer::tests::a_surface_with_an_open_menu_stacks_above_the_dash
- cargo:search_fade::tests::the_search_fades_match_the_gnome_51_capture
- cargo:search_fade::tests::the_search_fades_over_show_apps_match_the_gnome_51_capture
- cargo:search_fade::tests::a_reversed_search_fade_starts_from_the_drawn_opacity
- cargo:search_fade::tests::reduced_motion_keeps_the_search_fade_off_is_instant_and_slow_down_scales
- cargo:overview::grid_search_tests::clearing_mid_fade_brings_the_still_visible_grid_back
- cargo:dash_motion::tests::gnome_51_dash_durations
- cargo:dash_motion::tests::items_zoom_and_fade_in_and_out_over_200_ms_ease_out_quad
- cargo:dash_motion::tests::an_item_removed_while_zooming_in_shrinks_back_from_where_it_stands
- cargo:dash_motion::tests::reduced_motion_keeps_the_fade_at_full_size_and_off_lands_at_once
- cargo:dash_motion::tests::labels_fade_in_over_150_ms_and_out_over_100_ms_from_where_they_stand
- cargo:dash_motion::tests::the_slow_down_factor_stretches_dash_motion
- cargo:dash_motion::tests::a_window_drag_dims_the_dash_to_128_over_125_ms_and_restores_it
- cargo:the_window_drag_dash_fade_matches_the_gnome_51_capture
- cargo:dash_motion::tests::items_match_the_gnome_51_capture
- cargo:dash_motion::tests::the_placeholder_matches_the_gnome_51_capture
- cargo:dash_motion::tests::icons_match_the_gnome_51_frames
- cargo:dash_motion::tests::an_icon_box_ends_at_nothing_and_at_rest_is_whole
- cargo:dash_motion::tests::labels_match_the_gnome_51_capture
- cargo:a_new_preview_scales_in_beside_a_changing_strip
- cargo:a_new_preview_scales_in_as_the_strip_first_appears
- cargo:the_window_drag_matches_the_gnome_51_capture
- cargo:the_window_drag_revert_matches_the_gnome_51_capture
- cargo:the_window_drag_revert_hover_matches_the_gnome_51_capture
- cargo:runtime::overview_revert_publish_tests::republish_after_overview_revert_into_updates_control_hub_and_requests_state_publish
- cargo:the_window_drag_lasts_through_a_revert_and_every_other_drop_ends_it
- cargo:a_drag_revert_publishes_the_preview_opacity_gnome_51_drew
- cargo:a_reverting_previews_icon_takes_its_opacity_and_every_other_is_opaque
- cargo:preview_opacities_round_trip_and_their_count_is_bounded
- cargo:overview_preview_opacities_hold_the_latest_payload
- cargo:overview_preview_opacities_are_dropped_on_reconnect
- cargo:overview_window_drag_follows_window_attention_and_round_trips
- cargo:overview_window_drag_reaches_the_shell_without_moving_the_revision
- cargo:panel_fade::tests::panel_fades_between_black_and_transparent_over_250_ms_in_out_quad
- cargo:panel_fade::tests::mid_fade_reversal_starts_from_drawn_color
- cargo:panel_fade::tests::shaded_overview_fades_premultiplied
- cargo:panel_fade::tests::reduced_motion_keeps_the_fade_off_lands_at_once_and_slowdown_scales
- runa:the_app_grid_slides_as_in_the_gnome_51_capture
- runa:the_panel_black_fades_as_gnome_51s_source_says
- runa:the_panel_black_fades_as_in_the_gnome_51_capture
- runa:the_panel_buttons_pill_fades_as_gnome_51s_source_says
- runa:a_held_app_grid_swipe_and_release_draw_as_in_the_gnome_51_capture
- runa:the_entry_and_dash_stay_put_through_an_app_grid_swipe_as_in_the_gnome_51_capture
- runa:search_results_fade_as_in_the_gnome_51_capture
- runa:the_app_grid_makes_way_for_a_search_as_in_the_gnome_51_capture
- runa:the_app_grid_comes_back_from_a_search_as_in_the_gnome_51_capture
- runa:the_icon_goes_with_a_preview_that_is_off_its_slot
- runa:a_held_preview_keeps_the_surface_over_the_previews
- proof:S-RUNA-MOTION
- runa:the_dash_opens_and_closes_a_dragged_apps_room_as_in_the_gnome_51_capture
- runa:a_dragged_apps_room_moves_at_once_and_grows_again_from_where_it_is
- runa:all_of_show_apps_unpins_while_the_dash_has_room_open
- runa:a_dragged_apps_room_keeps_what_it_draws_to_itself

**Evidence:**

Overview opening uses out-sine and closing out-quad;
swipe release carries momentum;
picker/app-grid morph, workspace scroll, thumbnail growth, hover, drag and search transitions are implemented (`crates/compositor/src/overview.rs`).
Nested proof samples open/close easing and Show Apps;
unit tests cover the remaining curves.
The top panel (`crates/shell-gtk/src/panel_fade.rs`, `_panel.scss:11-18`) fades between `#000000`, `transparent` in the overview and `#070708` under a folder shade over 250 ms ease-in-out-quad (an St CSS transition: gnome-shell 51.0 `src/st/st-theme-node-transition.c` sets `CLUTTER_EASE_IN_OUT_QUAD`) on `crate::anim_clock`, reversing smoothly mid-flight, keeping the fade under Reduced Motion, snapping when animations are off and scaling with the slow-down factor;
G-PANEL-TRANSITION checks 0/125/250 ms pixels, and traces (with one at 62 ms of opening), on the frozen proof clock (open, close, reversal, Reduced Motion and animations off).
The dash follows gnome-shell 51 dash.js (`crates/shell-gtk/src/dash_motion.rs`, `overview.rs`): items persist across redisplays;
an app joining zooms and fades in and one leaving zooms and fades out over `DASH_ANIMATION_TIME` 200 ms ease-out-quad with its size following its scale (`DashItemContainer.show`/`animateOutAndDestroy`, :154-185, :82-98), not on the overview's initial fill (:784-798);
the hovered item's label (GNOME's `dash-label` pill, 8 px above it) fades in over 150 ms after `DASH_ITEM_HOVER_TIMEOUT` 300 ms (at once while labels are showing) and out over 100 ms, hidden on click and when the overview hides (:100-141, :483-571);
like GNOME's chrome St.Label it is a plain label to assistive technology while the item's button keeps the accessible name;
the separator shows only between favorites and other apps (`nFavorites > 0`, :809-835).
G-DASH-MOTION samples item add/remove, a removal mid-add, the label fade in and out, Reduced Motion and animations off on the frozen proof clock.
Deviations under the shared motion policy and interruption rule: Reduced Motion keeps items at full size while they fade (GNOME 51's dash.js does not consult reduced-motion);
a label shown again while fading out fades in from its drawn opacity where `showLabel` restarts from 0;
an app re-added while animating out zooms back in where GNOME's `_redisplay` lets it finish leaving;
a redisplay during the overview's own open/close animation still animates (GNOME checks `animationInProgress`).
Not implemented: `_adjustIconSize` (the overview dash does not adapt its default 64 px icons to available space; Dash to Dock can choose a size, but changes are not animated).
Dash drag-and-drop placeholders are implemented in `overview.rs`: the row inserts one at the computed slot, animates it in and out with `DashItem`, and removes it when the drag leaves or ends. G-DASH-PIN-DND exercises real app pinning, favorite reordering, and unpinning and checks the placeholder slot. Its transitions are compared with GNOME 51 (below).
The window-drag dash fade follows `dash.js` `_onWindowDragBegin`/`_onWindowDragEnd`: wire 0.67 `OverviewWindowDrag` (the compositor's press-past-threshold drag state) dims the dash to opacity 128 and back over 125 ms, dimming ease-out-quad (a fade, so Reduced Motion keeps it; animations off lands at once), the restore ease-in-quad as GNOME's, verified by G-DASH-DRAG-FADE on the frozen proof clock with pixel and trace checks across full motion, Reduced Motion and animations off.
The open and close of the overview are measured on GNOME 51.2 at fixed delays: transition durations and easing, and the workspace card's rectangle, corner clip radius and `box-shadow` (`tests/gnome-reference/overview-motion-reference.json`, taken with `scripts/tuna-gnome-reference --overview-motion`, [#1748](https://github.com/tuna-os/tuna-desktop/issues/1748));
`opening_and_closing_match_the_gnome_51_capture` holds Tuna to that capture at every sampled delay, both ways: duration, easing and the measured card, which is the neighbouring workspace's: within 0.5 px at every sample, on x, y, width and height (the worst is 0.49 px, whole-pixel rounding).
The row's pitch is GNOME's: the work area's aspect of the card plus its 12 px margins, floored to whole pixels, plus 24 px (985 px at 1280x800, 912 px under the thumbnails strip; it was 1 px wider).
Part way, the window picker's row at rest on a workspace is derived as GNOME derives it, not blended between the two rests:
the workspace box is interpolated at a whole pixel height, its width is the work area's aspect of that rounded up, the row is placed with the unrounded width and floored, and the card sits inside 12 px x progress margins (`CardRow`).
A workspace scroll held part way and the scroll-mode column still blend the two rests.
The morph to the app grid derives its cards from GNOME's boxes (below).
A neighbouring card starts one workspace pitch from the active one at 0.94 of the whole work area and shrinks with it, opaque (workspacesView.js `_updateWorkspacesState`, `vfunc_allocate`); G-SWIPE-PROGRESS checks the card at a held half swipe.
In the window picker's row its windows are spread into picker slots on it, as the active workspace's are, and then scaled by 0.94 with it;
each glides from its desktop place to its slot as the overview opens and closes, and gets no title, close button, hover growth or drag (a click on the card switches workspace, as before).
A held or released workspace swipe carries it between its two slots.
`a_neighbouring_cards_window_is_spread_in_a_picker_slot` checks the slot, the glide half way and the swipe.
Windows with one centre take their slots in creation order, as on the active card (`same_centred_windows_keep_their_order_when_their_workspace_becomes_active`).
A slot may reach into the card's picker margin and is not cut there, during a swipe or the morph to the app grid, where the margin shrinks away with the morph (`a_swipe_does_not_cut_a_slot_reaching_into_the_margin`, `the_app_grid_morph_does_not_cut_a_slot_reaching_into_the_margin`).
When a window there comes or goes, the rest glide to their new slots over 250 ms and a new one scales in (`a_neighbouring_cards_previews_move_when_a_window_there_comes_or_goes`).
These four have no GNOME capture behind them.
The app grid and the scroll-mode column leave a neighbouring card's windows in place on it;
the morph between the picker and the grid blends them in a straight line, not along GNOME's boxes as the active card's.
The card's corner clip radius and `box-shadow` follow the same capture ([#1111](https://github.com/tuna-os/tuna-desktop/issues/1111)): GNOME's `rounded_clip_radius` is 30 px x overview progress, and the shadow (`0 4px 16px 4px`, alpha 0.2) scales with the output, never with the card.
Its shape's corners are square although the node's `border-radius` is 30 px (below).
`opening_and_closing_match_the_gnome_51_capture` compares that radius property and the shadow parameters at every sample, both ways (radius within 0.05 px).
The radius is applied to the background before it is scaled into the card (mutter 51.0 `meta-background-content.c`), so the drawn radius is that property x card width / work area width x output scale: 21.6 px, not 30, in the window picker on 1280x800.
Toward the app grid the background's state is `(1 - p)^2` (gnome-shell 51.0 `workspacesView.js` `_updateWorkspacesState`, `workspace.js` `_updateBorderRadius`), so GNOME's grid cards are square.
`the_app_grid_card_radius_matches_the_gnome_51_capture` holds Tuna's drawn radius at every sampled time, both ways, within 0.75 px of the radius measured from the pixels of run 51590356307's frames (circles fitted to the card's top corners; the frames are not committed).
A held swipe uses the same function, and GNOME 51.2's frames of one are measured too (`swipe-overview-return-held-0.png` and `-1.png`, `swipe-motion.js` run 51628801683 of `gnome-motion-reference`, image `526d2a699eb5498dd165a1b6d662ac103d9b1f2fb1beeb250fa2903febbdc053`, gnome-shell 51.2-1.fc45, mutter 51.2-1.fc45; the frames are not committed):
a three-finger swipe up from the desktop held at state 0.2 (card 43,56 1194x716) and 0.4 (card 86,80 1108x664), over the fixture's two workspaces and a trailing empty one, on a background of 38 in the blue channel.
Circles fitted to the top corners give 5.7 px at 0.2 and 10.7 px at 0.4 (the area they cut off the corner pixels, 5.66 and 10.67; row by row, 5.8 and 10.8; the two corners agree within 0.01 px), where Tuna draws 5.60 and 10.39 (`clip_radius` x card width / work area width), 0.1 and 0.3 px under.
Tuna's card rectangle is GNOME's to the pixel.
The shadow's levels outward from the edges and past the corners are the settled picker's within one level (below 31, 31, 32, 34, 35, 36, 37 at 0, 4, 8, 12, 16, 20 and 24 px; left 32, 32, 34, 35, 36, 37, 38), unchanged between the two states and along each edge, and the pixels the corner curve leaves are the shadow's own (35 above, 33 below).
`a_held_swipe_draws_the_card_as_the_gnome_51_capture` holds Tuna's rectangle, drawn radius and computed shadow to those values within the tolerances of the tests above (0.75 px, two levels); production code is unchanged, no difference was found.
Neither compares pixels.
G-OVERVIEW-EASING checks the radius the compositor reports at rest and at a held half swipe, and G-OV-APPGRID that it is 0 in the grid.
No pixels of Tuna's are compared with GNOME's.
The app grid keeps that shadow at its full size under its square cards.
Run 51590356307's frames were sampled outward from the card's edges, and in a 5 x 5 grid (0 to 12 px) past all four corners of the settled picker and grid cards and of `overview-app-grid-show-0000`, `-0050`, `-0100`, `hide-0200` and `hide-settled`: the picker card (922 px wide), the grid card (192 px) and the frames between them have the same profile within one or two levels, reaching about 25 px, where a card-scaled shadow would be gone within 4 px.
The neighbouring card's bottom edge matches too, so it is drawn the same.
At the corners, a shadow shape with square corners fits within one 8-bit level everywhere sampled, where 30 px corners were up to three levels light below the card (radii of 0, 8, 15, 22 and 30 px before the 4 px spread were fitted; Tuna draws 0 with the spread's 4 px corners, which fits alike), so Tuna draws the shape square, reaching under the picker card's curve.
gnome-shell 51.0 St explains it: a silhouette with 30 px corners is blurred with 16 px of padding (`_st_create_shadow_pipeline`) and nine-sliced as if the padding were 24 px (`st_theme_node_paint_sliced_shadow`), which stretches it by about 1.13 past the CSS shape.
Modelling that stretch outside Tuna fits the same frames about as well as the square shape; Tuna keeps the CSS y offset, blur, spread and alpha and does not reproduce the stretch.
`app_grid_cards_are_square_over_the_gnome_51_shadow` holds Tuna's computed shadow (not its rendered pixels) to the settled picker and grid profiles within two 8-bit levels at every sampled edge and corner, and `the_shadow_fills_the_picker_cards_rounded_corners_as_gnome_51` to the pixels inside the picker card's rounded corners.
`search_fades_match_the_gnome_51_capture` also holds the card's corner radius during the search fade: the frames fit 21.75 px at both top corners wherever the card stands at least 27 levels off the background (search show to 100 ms, search clear from 50 ms); the fainter frames do not tell.
If the clip shader does not compile, the card is drawn as before, corner and shadow (square corners too) baked into one scaled picture.
The gesture release is paired with GNOME 51's own swipe trackers (`tests/gnome-reference/swipe-motion-reference.json`): G-SWIPE-GNOME51 and `a_swipe_matches_the_gnome_51_capture` compare held progress, release target and duration on synthetic events, not pixels or a physical touchpad.
GNOME 51's picker/app-grid swap and search fade are captured (`scripts/tuna-gnome-reference --overview-transitions`; `.github/workflows/gnome-reference-capture.yml`, mode `overview-transitions`) in `tests/gnome-reference/overview-transitions-reference.json` (run 51590356307, GNOME 51.2), and the compositor's share is compared with it at every sampled time, both ways:
`the_app_grid_swap_matches_the_gnome_51_capture` holds duration, delay, easing, controls state and the active workspace card, on x, y, width and height within 0.9 px at every sample both ways (the worst measured is 0.86 px, on y; x, width and height stay under 0.5 px).
Between the picker and the grid GNOME's card is up to 6 px taller and 10 px wider than a straight blend of its rests, because GNOME blends the workspace boxes while the card's 12 px margin shrinks as `(1 - p)^2` (`shell-workspace-background.c`, workspacesView.js).
Tuna derives the card the same way, for the morph and for a held swipe (`shape_app_grid`): the blended box at whole pixels (origin floored, size rounded up, as Clutter's `allocate_align_fill`), the margin inside it, one rounding at the end, and windows on the card carried with it.
The top is rounded down: GNOME floors a box that is at rest in its parent, and float noise puts it on either of two pixels from frame to frame.
Cards that are not in both rests, a morph reversed part way and the scroll-mode column keep the straight blend with the margin added about its center.
`search_fades_match_the_gnome_51_capture` holds duration, delay, easing, the card's rectangle and its paint opacity (within one byte level): GNOME paints the workspaces with the search fade twice over, and Tuna now does too, while the thumbnails strip fades once.
Neither test compares pixels.
The GTK shell's share of the search fade (`crates/shell-gtk/src/search_fade.rs`, `overviewControls.js` `_onSearchChanged`) fades the search results in as a search starts and out as it is cleared, and the app grid under it the other way, over 250 ms ease-out-quad on `crate::anim_clock`;
Show Apps itself slides the grid (below).
They are fades, so Reduced Motion keeps them, animations off lands at once and the slow-down factor scales them; a reversal starts from the drawn opacity.
What fades out takes no pointer input, keyboard selection or Enter, the old result tiles stay until the fade ends and are then dropped, and closing the overview mid-fade restores both.
`the_search_fades_match_the_gnome_51_capture` holds the results' opacity, both ways, and the app display's fade-out to the capture within one byte level;
G-SEARCH-FADE traces both fades and their settle on the frozen proof clock, with Reduced Motion and animations off.
The committed capture clears its search on the window picker, where the app display is not visible. Run 52004968303 (GNOME 51.2, image `9cf717a8bf1677ed151419bebb4cd140a3f07fe4489902b3951557b558d3e685`, artifact `gnome51-overview-transitions`, not committed) also searched from Show Apps. In `search-show-app-grid` the results go 0 to 255 and the app display 255 to 0 at 0, 91, 163, 214, 244, 255 and 255, 163, 91, 40, 10, 0 over 250 ms ease-out-quad with no delay; in `search-clear-app-grid` the results go 255 to 0 and the app display 0 to 255 on the same series reversed. The app display stays visible at y=232 (441 px tall) throughout. `the_search_fades_over_show_apps_match_the_gnome_51_capture` writes those series into the test and holds `search_tween` to them within one byte level, both ways; `suspend_grid_for_search` and `restore_grid_after_search` fade the grid in place and keep it visible until it is gone, as GNOME does. No discrepancy was found.
GNOME 51 shows a session's first search without a fade (its search controller starts opaque); Tuna fades every search in.

On Show Apps and back the GTK shell slides the app grid as GNOME slides its app display (`crates/shell-gtk/src/grid_slide.rs`, `overviewControls.js` `_getAppDisplayBoxForState`): at full opacity from the monitor's bottom edge to its rest (y=800 to y=232 on 1280x800, 568 px) and back over 250 ms ease-out-sine on `crate::anim_clock`, scaled by the slow-down factor, a reversal continuing from the drawn offset and opacity (a part-faded grid comes back to full on the way in and fades out on the way out).
Reduced Motion does not slide and keeps the 400 ms fade (100 ms late in); animations off is instant.
The grid's surface reaches the monitor's bottom so the slide is not clipped, and takes input only above the dash.
The compositor stacks the dash above it, so the grid slides behind the dash; while a surface (the grid, or the search results) has a menu open it goes above the dash, as the menu draws with it.
`the_app_grid_slide_matches_the_gnome_51_capture` holds the offset to the capture at every sampled time, both ways, within 2 px; it does not compare pixels.
G-OV-APPGRID and G-GRID-SLIDE trace the slide on the frozen proof clock, with Reduced Motion and animations off.
A swipe holds the grid on the same travel.

The window previews inside the card during the picker/app-grid swap are captured on GNOME 51.2 with a 640x360 and a 360x560 window (directions `app-grid-show-windows` and `app-grid-hide-windows`, `gnome-reference-capture.yml` run 51927462332).
`the_app_grid_swap_previews_match_the_gnome_51_capture` holds each preview's rectangle and opacity (255 throughout) at every sampled time, both ways; its values are written into the test.
Tuna now derives the active card's previews as gnome-shell 51.0 does, instead of blending them straight between the rests (up to 85 px off): every frame the windows are spread anew in the workspace box (`workspace.js` `_getWindowSlots`), and each preview lies `(1 - q)^2` of the way from its window's place on the workspace to its slot, `q` being the way to the grid (`workspacesView.js` `_updateWorkspacesState`).
It is clipped to that box, with the 24.2 px GNOME leaves below it for the icon shrinking to none, so a window hanging off the screen is cut where its path leaves the box.
The box is widened only for what a hovered or still-moving end frame carries a preview further past it than the path, and that room fades out with the difference; a dragged preview is not clipped.
Turned back or replaced part way toward the picker, the clip opens out to the screen instead of dropping in one frame, and so it does when the overview closes mid-swap.
Before, a preview going to the grid was clipped to the grid's small card from the first frame.
x and y are within 1.01 px and width and height within 1 px of GNOME's (the worst measured: x 0.002 px; y 1.0017 px, as GNOME floors the box a pixel apart between frames; width 0.45 px; height 0.49 px).
The settled picker rests match too: 32 px between previews (6 px CSS spacing and `_adjustSpacingAndPadding`'s largest overhang, half a 42 px close button and 5 px of hover growth, workspace.js and windowPreview.js, gnome-shell 51.0), with the two windows at 163,213 608x342 and 807,141 313.0x486.9 against GNOME's 163,213 608x342 and 807,141 313x487.
The room below the box for the app icon stays 24.2 px.
A morph reversed part way and the scroll-mode column still blend previews straight between the two scenes.
A hovered or dragged preview, and a swap that begins during another motion, start and end on the drawn previews: how either end frame is off GNOME's path (its center's offset, and its size as a ratio of the path's) is blended across it, so a preview still scaling in never gets a negative size.
The other previews are spread as if a dragged window were still in place.
These interruptions are held by unit tests, not captured on GNOME.
Neighbouring cards keep their windows in place on them, and pixels are not compared.

Window preview hover is captured on GNOME 51.2 (`scripts/tuna-gnome-reference --overview-hover-panel`, run 51723243515, image `877c4c7aea615b0beadfcf0c0e106c26ef240f555bc0555f2c46b4772fd67b4b`):
the window scales from 1 to 1.0164 (5 px a side on a 608x456 preview) and back, and the title and close button fade in and out, all 200 ms ease-out-quad with no delay.
A portrait preview (342x532, `hover-enter-portrait` and `hover-leave-portrait`, `input` pointer) was captured in run 51956783548 (`gnome-reference-capture` on main, image `1f1ce12b9341c5d2c6ca80f3be5cdcdba4311885f75c58144352275109176c16`, gnome-shell 51.2-1.fc45): the window scales from 1 to 1.0188 (10 px on the 532 px side, so 3.21 px a side across and 5 px a side up) with the same 200 ms ease-out-quad, and the title and close button fade through the same bytes as the landscape's.
A square preview (456x456, `hover-enter-square` and `hover-leave-square`, `input` pointer) was captured in run 51979835509 (`gnome-reference-capture` on main, image `277c3fc17fec0dbdd0f1b362983652e61c00c44ee30c4e17c589c0393c9ab572`, gnome-shell 51.2-1.fc45): the window scales from 1 to 1.0219 (10 px on each side of 456 px, so 5 px a side both ways) with the same 200 ms ease-out-quad, and the title and close button fade through the same bytes again (0, 111, 191, 239, 255 in, 255, 143, 63, 15, 0 out).
`hover_matches_the_gnome_51_capture` holds the compositor's growth, from GNOME's resting rectangle, to the captured window rectangle and scale at every sampled time, both ways, for all three previews;
`the_hover_overlay_matches_the_gnome_51_capture` holds the GTK shell's overlay opacity (`crates/shell-gtk/src/preview_chrome.rs`) within one byte level, for all three previews.
`the_hover_chrome_travel_matches_the_rectangles_gnome_51_drew` holds `HoverTravel::offsets` to the offsets measured from the captured title and close button rectangles, all three previews, both ways (settled, the portrait's close button is 3 px out and 5 px up and its title 5 px down, against 5 px, 3 px and 3 px for the landscape; the square's are 4 px, 4 px and 4 px).
The capture's values are written into those tests; no reference file is committed.
Tuna matches the portrait window to 0.0034 px at most and its scale to 3e-5, but not to the 1e-3 px the landscape test holds: every captured portrait rectangle lies on a 1/256 px grid (the landscape's fall on whole 1/128ths by chance), which is where the up-to-0.0034 px difference comes from (width 348.0268 against GNOME's 348.0234 at 150 ms), and Tuna draws unsnapped.
The portrait case's rectangle tolerance is therefore one grid step (1/256 px plus the 1e-4 rounding of the samples), set per case in the test; the landscape's is unchanged, and so is the scale's 1e-4 for all three.
Every captured square rectangle falls on whole 1/128ths like the landscape's, so the square case holds the same 1e-3 px and Tuna's drawn rectangles match them to that, with the scale within 1e-4.
The square capture found one real difference: GNOME's chrome travel is `floor(side * (scale - 1) / 2)` in doubles, and for a 456 px side that comes to 4.99999999999999, so the settled title and close button move 4 px, not 5 (the 608 and 532 px sides come to 5.000000000000007 and settle at 5).
Tuna floored the exact 5, so it was one pixel out on a square preview; `preview_hover_travel` (`crates/shell-control-schema/src/lib.rs`) now does GNOME's arithmetic, and the close button's published hold region (`PreviewInfo::close_button`) follows.
`hover_travel_settles_as_gnome_51_measured` holds the three settled pairs.
Beyond that and the grid, no difference was found.
Neither compares pixels.
The fades keep under Reduced Motion, land at once with animations off, scale with the slow-down factor and reverse from the drawn opacity;
G-OVERVIEW-HOVER-FADE traces both, and where the close button's travel ends, on real time with a real pointer.
A preview the pointer left stays hovered for GNOME's 750 ms overlay idle timeout (`WINDOW_OVERLAY_IDLE_HIDE_TIMEOUT`, not sampled by the capture) before it shrinks and its overlay fades;
entering another preview, a drag or closing the overview ends the wait, and no motion policy or slow-down factor changes it.
The app icon, title and close button move with the growing window over the same 200 ms ease-out-quad (windowPreview.js `_adjustOverlayOffsets`, gnome-shell 51.0): the window scales so its longer side gains 5 px a side, the icon and title go down, and the close button out and up, by the whole pixels of each side's growth (3 px and 5 px in the capture).
`the_hover_chrome_travels_with_the_window_as_gnome_51` holds those offsets, from that formula, at the capture's sample times both ways, and the test above holds them to the captured rectangles.
A reversal continues from the drawn place, and the slow-down factor stretches the travel; animations off lands at once.
Under Reduced Motion nothing travels: the title and close button fade at their hovered places (a preview shown only for keyboard focus does not grow, so they stay at rest), and the icon steps between its two places with the hover.
The close button's input region and the compositor's hold region (`PreviewInfo::close_button`) are at its settled place.
The compositor grows the window as GNOME does, so that its longer side gains 5 px a side (windowPreview.js `showOverlay`, `WINDOW_ACTIVE_SIZE_INC`); the published rectangle grows each side by its share, rounded to whole pixels (`preview_hover_growth`, which the shell inverts to find the resting preview), and the close button's hold region follows.
The captures sampled a 608x456, a 342x532 and a 456x456 preview, so the three shapes the formula meets rest on measured frames.

The thumbnails strip's add and collapse are captured on GNOME 51.2 (`scripts/tuna-gnome-reference --overview-thumbnails`, run 51787792910, image `068dd500ee1916fe27b7d8b64952049b40e9c00cf03773176c8f6a15bb6e15e8`):
two chained 200 ms ease-out-quad steps.
An added thumbnail first takes its room (`collapse-fraction` 1 to 0), then slides in (`slide-position` 1 to 0: opacity 0 to 1, size three quarters to whole);
a removed one slides out, then gives its room up.
`thumbnail_add_and_collapse_match_the_gnome_51_capture` holds each thumbnail's rectangle (within 1 px, whole-pixel rounding) and opacity (within one byte level) to the capture at every sampled time, 0 to 450 ms, both ways;
the capture's values are written into that test and no reference file is committed.
That includes where GNOME's row jumps 8 px as the thumbnail is inserted and 10 px as it is dropped.
A thumbnail is followed across dynamic-workspace renumbering by the windows on it, so the one that fades is the emptied one.
A change under way continues from the drawn state, animations off lands at once, the slow-down factor stretches it and Reduced Motion snaps it, as before;
another animation started meanwhile (a window, a workspace switch) runs beside it;
a leaving or faded-out thumbnail takes no click, drop or drag hover, and a window dragged over a changing strip still spreads it.
Right-to-left mirrors the row;
a column (scroll mode, which GNOME does not have) uses the same two steps and stays centered.
Not compared: pixels, the strip's own rectangle (the compositor draws no strip), the miniature windows, the workspace cards and existing window previews during an add or collapse (which keep their 200 ms ease), a change that also switches the active workspace (the strip keeps its two steps, the rest takes 250 ms) and adding and removing at once.
A window that arrives in the open overview while the strip changes scales in as GNOME does, 250 ms ease-out-cubic (`a_new_preview_scales_in_beside_a_changing_strip`, slow-down included);
one that arrives on the active workspace as the strip first appears does too, in its slot in the card as that frame has it (`a_new_preview_scales_in_as_the_strip_first_appears`, slow-down included).
These curves rest on the `dash-add` capture (run 51888072513) and GNOME's source (`workspace.js` `_doAddWindow`): no capture sampled a thumbnail change or the strip appearing together with an arrival, and pixels are not compared.

The strip appearing and going is captured on GNOME 51.2 (`--overview-thumbnails`, run 53140392834, image `bca46e960046d393f05563d02b2cdebff066f3fb44572d5a4e8bc5ea8bb2e8eb`), and each part has its own timing:

- the strip eases 250 ms ease-out-quad (`expand-fraction`): the thumbnails keep their width and opacity and change height only, and the workspace card makes room by `min(floor(e * (38.4 + 12)), 38.4) + 6e` px on 1280x800;
- each window preview eases 200 ms ease-out-quad, relative to its workspace, toward its slot in the card as that frame has it;
- a window arriving on the active workspace scales in over 250 ms ease-out-cubic, and one leaving it is gone at once.

`the_thumbnail_strip_appears_and_goes_as_in_the_gnome_51_capture` holds, every 50 ms from 0 to 600 ms both ways, the active card, each window preview on it and, while GNOME's strip is visible, each thumbnail's rectangle and opacity to the capture, within 1.5 px (the compositor draws cards and thumbnails at whole pixels).
The values are written into the test and no reference file is committed.
`the_thumbnail_strip_turns_back_from_where_it_is` covers a reversal, the slow-down factor, Reduced Motion and animations off.
Not compared: pixels, the strip's own rectangle, the miniature windows in the thumbnails (squashed with them here), the panel's workspace dot and the neighbouring cards' own rectangles.
The moved window, which GNOME draws off screen on the other workspace (x 1328 and beyond, 446x313 once settled), is held to the capture in the same way at every sample as the strip appears: it scales in over 250 ms ease-out-cubic in its slot on that card.
As the strip goes it is the arriving window on the active card.
A column (scroll mode) uses the same timing.

The window drag and its dash fade are captured on GNOME 51.2 (`scripts/tuna-gnome-reference --overview-drag`, run 51813661867, image `0027cb1d8eafe6f93e72f28034f61eec7a627641ba7a89c31f34cb485ae9a3b8`), at 0 to 300 ms as a preview starts to be dragged and as it is dropped on nothing.
`the_window_drag_matches_the_gnome_51_capture` holds the compositor's shrink and snap-back (250 ms ease-out-quad, no delay), from GNOME's resting rectangle and pointer, to the captured rectangle within 0.15 px and the opacity within one byte level.
The compositor now fits and grabs the dragged preview from its unrounded rectangle, not the whole-pixel one, which was up to 0.4 px off.
As a drag begins GNOME places the preview from its scale's `new-frame` handler, so in the capture its position trails its size by one sample; Tuna places both together, and the test holds each GNOME position to where Tuna drew the sample before.
`the_window_drag_dash_fade_matches_the_gnome_51_capture` holds the GTK shell's dash opacity to the capture within one byte level, both ways; the restore was ease-out-quad and is now ease-in-quad, as GNOME's.
The capture's values are written into those two tests; no reference file is committed.
Neither test compares pixels.
The 750 ms revert of an accepted drop that changes nothing is captured too (`drag-revert`, run 52192615687, GNOME 51.2, image `b8a58560a79d4fb8e372dd266feadbc5f7ff2dd28de963822e983b36487c5f4e`, artifact `gnome51-overview-drag`, not committed): the preview is dragged again and released over another preview of its workspace, which accepts the drop untouched, and sampled at 0, 125, 250, 375, 500, 625, 750, 813, 875, 900 and 950 ms.
GNOME sets the actor back in its slot at once (`[195, 256.3984, 428.5, 299.9492]`, 299.9531 high from 750 ms) and eases its opacity 750 ms `EASE_OUT_QUAD` (0, 77, 141, 191, 226, 247, then 255 from 750 ms). The dash stays at 128 until then and fades back 125 ms `EASE_IN_QUAD` (160 at 813 ms, 255 at 875 ms).
`the_window_drag_revert_matches_the_gnome_51_capture` holds the compositor's revert to the captured rectangle within 0.15 px and the opacity within one byte level at every sample, and that the revert lasts 750 ms (`OverviewMotion::reverting`).
The compositor used to end the window drag when the button was released, so after a revert the dash faded back at once, 750 ms before GNOME's. `OverviewMotion::window_drag` now keeps it on while a preview is held or a revert runs, and `runtime.rs` publishes that to the shell. `the_window_drag_lasts_through_a_revert_and_every_other_drop_ends_it` pins it: on to 750 ms and no longer; a new drag, a drop onto nothing, a drop that moves the window, animations off and closing the overview all end it at once, with no stale revert left from an earlier drop.
G-DASH-DRAG-FADE drives the real path: it drags Zeta's preview onto its own workspace's thumbnail (a drop that changes nothing) on the frozen proof clock, asserts the dash is still dimmed at 749 ms with the revert running, that its 125 ms ease-in-quad restore starts at 750 ms (opacity 0.6245 at 62 ms, 1.0000 at 125 ms), and that the compositor's revert state has ended.
The capture's values are written into the compositor tests; no reference file is committed. No test compares pixels.
In the same capture, the drop-target preview under the pointer stays unhovered while the 750 ms revert runs and starts four 200 ms `EASE_OUT_QUAD` transitions at `since_ms: 750` (when `window-drag-end` fires, finishing at 950 ms): `StLabel` (`opacity`), `StButton` (`opacity`), and `ClutterActor` (`scale-x`, `scale-y`).
`OverviewMotion::step_scene` and `OverviewMotion::grow_published` (`crates/compositor/src/overview.rs`) now suppress hover while `self.reverting()` is true, and `crates/compositor/src/runtime.rs` calls `republish_after_overview_revert_into` from `Runtime::tick` (checking `revert_just_ended`, computing `overview_preview_base_ready`, calling `publish_overview_previews_into`, and requesting `publish_state` when `self.reverting()` ends); once `hovered` enables at 750 ms, `crates/shell-gtk/src/preview_chrome.rs` (`OverlayFades`, `HoverTravel`) fades the caption (`StLabel`) and close button (`StButton`) in and travels the chrome over 200 ms `EASE_OUT_QUAD` (`the_hover_overlay_matches_the_gnome_51_capture`, `the_hover_chrome_travel_matches_the_rectangles_gnome_51_drew`).
`the_window_drag_revert_hover_matches_the_gnome_51_capture` verifies that hover and `grow_published` stay off at 0, 125, 250, 375, 500, 625 and 749 ms, enable at 750 ms, and ease the preview's scale over 200 ms `EASE_OUT_QUAD` at 750, 813, 875, 900 and 950 ms (including frame overshoot past 750 ms, pointer-away cancellation, Reduced Motion at 749 and 750 ms, and animations off).
`runtime::overview_revert_publish_tests::republish_after_overview_revert_into_updates_control_hub_and_requests_state_publish` (`crates/compositor/src/runtime.rs`) exercises that shared `republish_after_overview_revert_into` helper and `ControlHub::flush` across 749 ms, 750 ms, and settled ticks under Full and Reduced Motion (without constructing a live `Runtime`, which requires a DRM/Winit backend), verifying that the 749 ms frame republishes the opacity (254) without requesting `publish_state`, and that the 750 ms transition clears it, updates `ControlHub` (`hovered: Some(2)` and `OverviewWindowDrag(false)`) and returns `true` to request `publish_state`; `G-OV-DRAG-REVERT-HOVER` drives the live compositor and GTK shell via `cstate` polling on the frozen proof clock (dropping Zeta onto its own workspace thumbnail and moving the pointer onto Eta during the revert), asserting `preview_hovered` and overlays stay off through 749 ms and return after the 750 ms revert completes with the 200 ms overlay fade and chrome travel under Full and Reduced Motion (without isolating the single 750 ms tick).
The reverting preview's app icon fades with it: GNOME's icon is a child of the preview, so it takes the same 0 to 255 over the 750 ms.
The compositor publishes the reverting preview's opacity (`OverviewMotion::revert_opacity`) as the named feature `overview_preview_opacities` on each revert frame and clears it when the revert ends, and `PreviewChrome` sets it on that preview's icon; a shell or compositor without the feature draws the icon opaque.
`runtime::overview_revert_publish_tests::a_drag_revert_publishes_the_preview_opacity_gnome_51_drew` holds the published values to the capture (0, 77, 141, 191, 226, 247, 254 at 749 ms, none from 750 ms), and G-OV-DRAG-REVERT-HOVER reads the GTK icon's opacity at the start, at 749 ms and after 750 ms (the `preview-icon` trace).
A drop onto nothing fades the icon the same way: it takes its preview's opacity through the 250 ms `EASE_OUT_QUAD` snap-back, GNOME's 100, 155, 199, 216, 230, 248, 255 of 255 in the `overview-drag` capture, published through the same feature (`OverviewMotion::snap_back_opacity`).
`the_snap_back_icon_opacity_matches_the_gnome_51_capture` holds the published opacity to those values within one byte level and to what the scene draws, `the_snap_back_icon_opacity_is_cleared` covers a new drag, another drop, a revert, a closing overview, Reduced Motion and animations off (neither of which glides the preview, so neither fades the icon), `the_snap_back_icon_stays_faded_over_the_workspace_strip` holds it to the drawn preview while the glide crosses the workspace strip, `runtime::overview_revert_publish_tests::a_drop_onto_nothing_publishes_the_preview_opacity_through_the_snap_back` covers the published values and preview list, and G-DASH-DRAG-FADE reads the GTK icon's opacity at the drop, 125 ms in and after the glide (the `preview-icon` trace).
`a_snap_back_starts_where_it_was_dropped_all_over_the_strip` holds the glide's first frame to the held preview's rectangle wherever it is let go around the strip, and `a_preview_gliding_over_the_strip_is_not_a_miniature` keeps a morph, the search fade and a client drag's hover from taking it for a thumbnail's window there.
The icon also travels with that preview: GNOME's is a child of the drag actor (gnome-shell 51.0 `windowPreview.js`: centred on the window, 70% of its 64 px above the bottom edge), and `dnd.js` `_cancelDrag` eases the actor's position and scale home, so the icon takes both.
The compositor publishes where the gliding preview is drawn and its size over its slot's (`OverviewMotion::snap_back_glide`) as the named feature `overview_preview_glide` on each frame of the snap-back, and clears it with the icon's opacity; `PreviewChrome` places and scales that preview's icon from it and puts it back in its resting place, whole, when it is cleared. The title and close button do not travel, and a shell or compositor without the feature draws the icon in the slot; Runa reads the same two features.
`the_snap_back_glide_matches_the_gnome_51_capture` holds the published place to the captured `drag-cancel` rectangles within 0.15 px and the scale within 0.001 at every sample, `a_snap_back_glide_ends_whole_under_the_pointer` covers a drop with the pointer on the slot, `the_snap_back_icon_opacity_is_cleared` checks the place comes and goes with the opacity (Reduced Motion and animations off have neither), `preview_chrome::tests::a_gliding_previews_icon_sits_on_it_at_its_scale` holds the icon's place and size on each captured rectangle, and G-DASH-DRAG-FADE reads where and how large GTK draws the icon at the drop, 125 ms in and after the glide (the `preview-icon-place` trace).
The icon's expected place and size are derived from the captured preview rectangles and GNOME's source; the capture did not record the icon itself.
While a preview is held the icon stays on it, as GNOME's does: `_onDragBegin` calls `hideOverlay(false)`, which hides only the title and close button (gnome-shell 51.0 `windowPreview.js`), and the icon stays a child of the drag actor, so it takes the actor's position, scale and 100/255 opacity (`dnd.js` `startDrag`).
The compositor publishes the held preview's drawn place, size and opacity through `overview_preview_glide` and `overview_preview_opacities` on each frame that changes them, under every motion policy, and leaves it out of the preview list, so it gets no title, close button or hold region (`OverviewMotion::preview_glide`); the snap-back glide starts from those values.
Runa (the default shell) and the GTK fallback both draw the icon from them, and the GTK shell's preview surface covers the output while a preview is held.
`the_window_drag_matches_the_gnome_51_capture` holds the published values to the held preview at each captured sample of the drag, `a_held_previews_icon_follows_it_and_is_cleared` covers pointer motion, the hand-over to the snap-back, every way a drag ends and every motion policy, `runtime::overview_revert_publish_tests::a_drop_onto_nothing_publishes_the_preview_opacity_through_the_snap_back` covers what reaches the control hub, `the_icon_goes_with_a_preview_that_is_off_its_slot` and `a_held_preview_keeps_the_surface_over_the_previews` cover Runa (run by `runa-gpu.yml`; the ledger check lists only the root workspace's tests, so they are not cited above), `preview_chrome::tests::only_a_preview_off_the_list_is_held` covers GTK, and G-DASH-DRAG-FADE reads GTK's drawn icon while the preview is held and checks its pixels against the bare preview on both sides of it, over a plain window and background (`HeldIconPixels` in `scripts/tests/test_proof_shard_helpers.py` holds that check to failing on a bare or uneven preview, and the gate to that plain window and background).
The capture did not record the icon, so its place and size come from the captured preview and GNOME's source; Runa's drawn icon is not checked in a running session.
The icon is drawn on the shell's layer surface, over the preview; where it crosses another layer surface, such as the dash, their stacking order decides which is on top.
Not compared: pixels.
The dash's item and label transitions are compared too (below), and so is the panel's background fade ([#499](https://github.com/tuna-os/tuna-desktop/issues/499)).
The panel cannot be sampled this way: GNOME fades its background with a CSS transition whose timeline a script cannot reach to pause or seek.
The same capture mode therefore samples it in real time, slowed down (`tests/gnome-reference/overview-hover-panel.js`, after the hover directions): gnome-shell 51.0's `st_theme_node_get_transition_duration` (`src/st/st-theme-node.c`) multiplies the duration by `St.Settings`' `slow_down_factor`, set to 20.
With a flat `rgb(204, 204, 204)` behind the panel in the overview, one pixel of the panel's background is picked repeatedly while the overview opens (`panel-overview-show`) and closes (`panel-overview-hide`), and recorded with its monotonic time and the settled values at both ends.
`scripts/tuna-overview-hover-panel-reference` validates the series and publishes it as `panel`.
It ran on GNOME 51.2 (run 53078860577, image `d7418b26db7970548966de75a533b15bfbb3d3e7084636b57e34ac6173ca156e`, artifact `gnome51-overview-hover-panel`, not committed; 1280x800): 60 samples each way, about 100 ms apart, from black to the backdrop's 204 and back.
`runa:the_panel_black_fades_as_in_the_gnome_51_capture` holds copies of those samples, the settled ends, the backdrop and the slow-down factor, and holds Runa to them (below).

A held three-finger swipe from the window picker toward the app grid (`app_grid_swipe`, `app-grid-swipe-return`) is captured on GNOME 51.2 (run 52026252748, image `f34243522b1fdaea21486b02973f59154b2493f9ccdbe05f5d3064220e82ba74`, artifact `gnome51-overview-transitions`, not committed; 1280x800, scale 1): synthetic `TOUCHPAD_SWIPE` events from the settled window picker held at state 1.2 (`t=400`, `overview-app-grid-swipe-held-0.png`, card `[226.793, 104.8789, 782.4141, 469.6406]`) and 1.4 (`t=600`, `overview-app-grid-swipe-held-1.png`, card `[277.1875, 101.7188, 639.625, 384.3594]`) and released at `t=616` back to state 1 over 400 ms.
`an_app_grid_swipe_draws_the_card_and_releases_as_the_gnome_51_capture` replays those events through `TouchpadSwipe` and `OverviewMotion`: `tracker_progress` (1.2 and 1.4), active card rectangle (within 0.9 px), corner radius (`scene.card_style(card, 1.0).radius` within 0.75 px of the top corners fitted to `overview-app-grid-swipe-held-{0,1}.png`: 10.94/11.89 px at 1.2 and 5.17/4.24 px at 1.4), shadow profile and inside-corner levels (within two 8-bit levels over the background of 38), release (`end_progress` 1, `duration_ms` 400) and settled card (`[179, 108, 922, 553]`) all match with no compositor code change.
The compositor's release is compared frame by frame with the capture from run 53102721115 (above), at 0 to 400 ms every 50 ms: state (within 0.001), active card rectangle (within 0.9 px) and corner radius (within 0.75 px of the mean of the two top corners fitted to `overview-app-grid-swipe-release-*.png`: 5.05, 8.8, 13.5, 16.75, 18.75, 20.1, 20.85, 21.65 and 21.6 px). State and radius matched as they were. One rectangle did not: at 350 ms the card's top was drawn at 107 where GNOME has 107.98, 0.98 px, because the compositor took it down to the whole pixel. A top within 0.05 px of the next whole pixel now takes that one (`TOP_SNAP`), and all nine frames match. The card's shadow matches in all nine too, within two 8-bit levels over the background of 38 (no compositor change): the profile outward from the bottom, left and top edges, past all four corners, and on the diagonals inside the rounded corners (1 px at 0 ms above and below, up to 6 px from 300 ms), measured from the same screenshots. No sample is covered by another card, the dash, the search entry or an app icon. The right edge is not in the assertion; it reads within one level of the left. The values are in the test (`RELEASED_APP_GRID_SWIPE_SHADOWS`). It is Tuna's computed shadow that is compared, not its rendered pixels.
In the GTK shell (`crates/shell-gtk/src/grid_slide.rs`, `overview.rs`), GNOME's `app_display` is visible (`true`), slides up from below the monitor (`y = 686.3984` at 1.2 and `572.8008` at 1.4, matching `232 + swipe_slide(shown, 568)` = `686.4` and `572.8`) at full opacity (`255` at both holds and on release back to `y = 800`), while `search_results` stays hidden (`visible: false`, `opacity: 0`).
Tuna's `hold_grid` and `settle_grid` previously faded opacity with `shown` (`0.2` and `0.4`) and to `0` on return; under full motion `swipe_hold` and `swipe_settle` now keep full opacity (`1.0`) while sliding, pinned by `grid_slide::tests::a_held_app_grid_swipe_and_release_match_the_gnome_51_capture`.
The grid slides with the fingers and on release under every motion policy, as before, because following the fingers is not an animation (P-IN-02); only the opacity depends on the policy. Reduced Motion and animations off keep the earlier fade with `shown` and to `0` on return, as the capture was taken at default motion and does not speak to them (`grid_slide::tests::a_held_app_grid_swipe_and_release_slide_under_every_motion_policy`).
`G-SWIPE-APPGRID` expects `opacity >= 0.99` mid-swipe and reads the release trace (`grid-swipe-release`): the swipe comes back up to state 1.4 and is let go with no velocity, so the grid leaves a full-opacity hold part way down (`0 < from_dy < height`) at full opacity and ends `height` px down on the window picker (`to_dy == height`).
Neither test compares rendered Tuna pixels against GNOME's frames.

The dash's item add and remove and its hover label are captured on GNOME 51.2 (`scripts/tuna-gnome-reference --overview-dash`, run 51888072513, image `1cdd3aa1ee0a95dd2dbc72058a9634104af4dcf9d238092d137ce7b7f2405988`), at 64 px icons:

- item add: scale-x, scale-y and opacity, 200 ms ease-out-quad, delay 0;
- item remove: the same three, 200 ms ease-out-quad, delay 0;
- label show: opacity, 150 ms ease-out-quad, delay 0, `input: pointer`;
- label hide: opacity, 100 ms ease-out-quad, delay 0, `input: pointer`.

These durations are the ones `dash_motion::tests::gnome_51_dash_durations` and the text above claim.
The capture does not record the 300 ms hover timeout.
While the item is added, the started app's window preview also scales over 250 ms ease-out-cubic; it is not part of the dash. Tuna drew that arriving preview ease-out-quad and now draws it ease-out-cubic (the other previews, cards and thumbnails keep their curves), which `a_new_preview_scales_in_as_in_the_gnome_51_capture` holds. The capture recorded the transition's mode and duration, not the preview's rectangles, and pixels are not compared.
`items_match_the_gnome_51_capture` holds Tuna's item tweens to the capture's duration, delay and mode, and at every sampled time, 0 to 200 ms both ways, to its scale (the capture's four decimals) and opacity (within one byte level).
It also holds the width an item asks for to GNOME's within 1 px (whole-pixel rounding): to the item's own (its captured rectangle's width over its scale), and to how much the row grew from its first item to its last.
`labels_match_the_gnome_51_capture` does the same for the label's opacity, 0 to 150 ms in and 0 to 100 ms out.
These show no difference.
The capture's frames showed one more: GNOME lays the item's button out in the scaled width and then scales it again, so the icon shrinks faster than the item.
The started app's glyph (60/64 of the icon box) is 7, 30, 43 and 52 px wide at 50, 100, 125 and 150 ms and 60 px at rest.
Tuna's dash icon is now drawn in a `(80 * scale - 16) * scale` box for 64 px icons, by a transform (`dash_motion::IconScale`) that leaves the item's and row's widths as they were.
`icons_match_the_gnome_51_frames` holds that box times 60/64 to those widths within 1 px, `an_icon_box_ends_at_nothing_and_at_rest_is_whole` covers scale 0, scale 1 and a removal, and G-DASH-MOTION reads the size GTK draws the image at on the frozen clock, 100 ms into an add and a removal and once settled.
The run's file is `tests/gnome-reference/overview-dash-reference.json`; those two tests hold copies of its values and do not read it.
Not compared: Tuna's pixels (no pixel comparison of Tuna with GNOME), the neighbours' own positions (they depend on where each shell lays out its dash, and GNOME's inner neighbours round by up to 1 px more), the label's rectangle and the hover timeout.
The dash's drag placeholder is captured as it is shown and hidden (the same capture mode, run 51915584814, image `8bcb8cb669a7283fab1fc92795bd4db1a99b9ec52e6f93e6fe744700056dd273`, GNOME 51.2, 64 px icons):

- shown and hidden: scale-x, scale-y and opacity, 200 ms ease-out-quad, delay 0;
- scale at 0, 50, 100, 125, 150 and 200 ms: 0, 0.4375, 0.75, 0.8594, 0.9375, 1 shown, and 1 less those hidden;
- opacity, of 255: 0, 111, 191, 219, 239, 255 shown, and 255, 143, 63, 35, 15, 0 hidden;
- the placeholder's rectangle: 64 px wide at rest (its drawn width is 64 x scale x scale), and the gap between its neighbours 64 x scale.

`the_placeholder_matches_the_gnome_51_capture` holds Tuna's tweens to that duration, delay, mode, scale (four decimals) and opacity (within one byte level) both ways, and the width it asks for to GNOME's within 1 px.
It also holds a moved placeholder to appearing at once, as dash.js `handleDragOver` does (`show(false)`); the capture does not sample a move.
One difference was found and fixed: the capture's frames show nothing in the slot, and `.placeholder` in gnome-shell 51.0's `_dash.scss` has `background-image: none`, while Tuna drew a rounded 12% white box there.
The base style no longer paints it; the Blur my Shell overview component styles (`blur.rs`), which follow that extension and were not captured, still tint it.
Not compared: Tuna's pixels, the neighbours' own positions, the placeholder's height (nothing is drawn in it), and a dock down a side, which GNOME's dash does not have.
Runa Tuna's app grid slide and search fades are compared with GNOME 51.2's capture (`tests/gnome-reference/overview-transitions-reference.json`) by `runa/src/tests/transitions.rs`, on what the headless runtime draws at each captured time:

- `the_app_grid_slides_as_in_the_gnome_51_capture`: `app-grid-show` and `app-grid-hide`, the grid's place within 2 px and 0.004 of the travel, opacity 255. One difference was found and fixed: the pinned `rune-adwaita` bezier for ease-out-sine drew the grid up to 4 px behind (y 469.3 for GNOME's 466.1 at 100 ms), so `runa/src/grid.rs` gives the slide its own;
- `search_results_fade_as_in_the_gnome_51_capture`: `search-show` and `search-clear`, the results' opacity within one byte level;
- `the_app_grid_makes_way_for_a_search_as_in_the_gnome_51_capture`: `search-show`'s `app_display` opacity within one byte level. GNOME's was taken from the window picker, where its grid is below the screen; Runa's is faded from the app grid.
- `the_app_grid_comes_back_from_a_search_as_in_the_gnome_51_capture`: `search-show-app-grid` and `search-clear-app-grid` (run 52004968303, values written into the test), the app grid fading out for a search and back in as it is cleared, opacity within one byte level and place within 2 px of y 232 at 0 to 250 ms. The results' two series over Show Apps are not repeated: Runa's search surface draws them the same as over the window picker, where `search_results_fade_as_in_the_gnome_51_capture` holds them. No difference was found.

The same file also compares, on what the headless runtime draws:

- `the_dash_dims_under_a_dragged_window_as_in_the_gnome_51_capture`: the overview dash's opacity at 0 to 300 ms, dimming and restoring, within one byte level (GNOME 51.2, run 51813661867);
- `a_hovered_previews_title_and_close_button_move_as_in_the_gnome_51_capture`: the title's and close button's opacity within one byte level and travel from rest within 1 px at 0 to 250 ms, both ways, for the landscape, portrait and square previews. The rectangles are from runs 51723243515, 51956783548 and 51979835509; the opacity, sampled on the landscape preview, is held for all three.

Also in Runa, `a_held_app_grid_swipe_and_release_draw_as_in_the_gnome_51_capture` holds the app grid under a held swipe and its release to GNOME 51.2's capture (run 52026252748): the grid's place within 2 px and 0.004 of the travel at states 1.2 (y 686.3984) and 1.4 (y 572.8008), opacity 255, and back below the screen 400 ms after the release, still at opacity 255. A later capture from main sampled the release every 50 ms (run 53102721115, GNOME 51.2, image `71201c39af68fb8658efe5d9ed0f2105fe280a529285ade7b156c49a06d1b546`, artifact `gnome51-overview-transitions`, not committed), and the test holds the grid's place at each of those nine times within the same tolerances, at opacity 255. No difference was found.
The search entry and dash during the held swipe are compared with GNOME's capture of them (run 52968978065, gnome-shell 51.2-1.fc45, mutter 51.2-1.fc45, image `b257748b7c0dc6269c33ab2d287d6c606dd2e22e92c6478c0ea25ec60c83eff3`, 1280x800; its artifact is not committed). At states 1.2 and 1.4 and at the settle, the entry is `[455, 44, 370, 37]` and the dash `[0, 688, 1280, 112]`, both visible at opacity 255, as gnome-shell 51.0's `vfunc_allocate` (`overviewControls.js`) places them in every state.
`runa:the_entry_and_dash_stay_put_through_an_app_grid_swipe_as_in_the_gnome_51_capture` holds Runa to that on what the headless runtime draws: the entry's x, y and width and the dash's top within 1 px at rest, opacity 255, and nothing on either surface moving or fading at the two holds or at any of the release's sampled times. The release capture above holds the entry at [455, 44, 370, 37] and the dash at [0, 688, 1280, 112], both at opacity 255, in all nine frames, and the test checks Runa at those times. The same test holds the entry's height to GNOME's 37 px within 1 px, and `runa:the_search_entry_is_as_high_as_gnome_s_typed_and_grows_with_the_text` holds it there once text is typed, with the app results no higher than before, and taller under large text. Runa's dash surface is only as wide as its items, so its width is not compared. No difference was found in how either behaves during the swipe.
The GTK shell's `follow_swipe` leaves the entry and dash of an open overview alone, but a test of that needs a display, so no GTK comparison is claimed.
`runa/motion` also checks both part of the way in a slowed-down session. Runa's pixels are not compared, nor are frames the capture did not sample.
Runa's panel background is compared with that capture: `the_panel_black_fades_as_in_the_gnome_51_capture` composites the opacity of the black the headless runtime draws over the captured backdrop, at each sample's time divided by 20, both ways.
One start offset is fitted to each direction (bounded to 0 to 50 ms of capture time, 2.5 ms of the fade; 35 ms opening and 19 ms closing), so the delay before the fade starts is not compared.
Every sample is then within 2 levels (the worst is 1.3: the pick's rounding and a pick landing part of a frame early or late), and the settled ends within 0.5.
No difference was found.
Runa's panel is also held to GNOME's source curve: `the_panel_black_fades_as_gnome_51s_source_says` checks the black's opacity at 0 to 250 ms, both ways, against 250 ms of ease-in-out-quad (`_panel.scss`, `st-theme-node-transition.c`) within two byte levels, and `rune-adwaita`'s panel fades have that curve (its bezier is within 0.9 byte levels).
The panel button's open pill takes the same curve over 150 ms, the `transition-duration` of GNOME's `panel_button` mixin (`_drawing.scss`, gnome-shell 51.0), while the black, glass and folder shade keep 250 ms: `runa:the_panel_buttons_pill_fades_as_gnome_51s_source_says` checks the Activities pill's opacity at 0, 50, 75, 100 and 150 ms, as it opens and closes, within two byte levels. These values come from GNOME's source, not from a capture. The pill under the pointer still lights up with `rune-adwaita`'s spring.
In Runa's dash the icon also grows and shrinks as in GNOME's frames, to a point and a frame, and a dragged app's room isn't painted (`an_icon_in_the_dash_grows_later_than_its_item_and_shrinks_sooner` in rune-adwaita).

Runa's dash motions are compared with GNOME 51.2's capture of them (`tests/gnome-reference/overview-dash-reference.json`, run 51888072513) by the same file, on what the headless runtime draws at each captured time:

- `an_item_comes_into_the_dash_and_leaves_it_as_in_the_gnome_51_capture`: `dash-add` and `dash-remove`, opacity within one byte level, and the item's room (80 px times GNOME's scale) and drawn width (its 76 px times that scale) within 1 px. No difference was found. GNOME's captured rectangle is narrower than the drawn item, as GNOME lays the item out in the scaled room and then scales it; only the icon shows that, as above.
- `a_name_fades_in_and_out_as_in_the_gnome_51_capture`: `label-show` and `label-hide`, the name's opacity within one byte level. No difference was found. The label's surface is not placed by this test.
- `the_dash_opens_and_closes_a_dragged_apps_room_as_in_the_gnome_51_capture`: the drag placeholder's room, as the gap growth between its neighbours, within 1 px of 64 px times the scales of run 51915584814 at 50, 100, 125, 150 and 200 ms, opening and closing, and at rest. Runa gives the room its own 200 ms ease-out-quad width, as wide as an icon (64 px for 64 px icons), keeps it in the dash until it has shrunk, and moves its neighbours with no layout motion of their own. `a_dragged_apps_room_moves_at_once_and_grows_again_from_where_it_is` holds that a room moved to another slot is there at once, as in GNOME, and that a drag back to the same slot while it closes grows it from the width it has; that last case was not captured. The dash counts the room as wide as it is drawn, so drop targets match it (`all_of_show_apps_unpins_while_the_dash_has_room_open`). By default nothing is painted in the room. With a Blur my Shell dash style it holds a tinted mark, which is clipped to the room (`a_dragged_apps_room_keeps_what_it_draws_to_itself`): it is revealed and hidden along the dash only, while GNOME scales its placeholder both ways and fades it. That difference remains, and the mark was not compared with a capture.

Runa's pixels are not in this capture; its panel is compared with another (above).

## What remains

Needs a new GNOME 51 capture:

- the panel under a folder shade, its buttons' 150 ms pill and a fade reversed part way (held to the source only);
- a thumbnail change together with an arrival, with a switch of the active workspace, or adding and removing at once;
- the other interruptions held by unit tests only, among them a drag back to a dash slot whose room is closing;
- the dash's 300 ms hover timeout and the preview overlay's 750 ms idle timeout;
- the icon of a dragged preview;
- the picker/app-grid morph of a neighbouring card's windows: the capture mode `overview-transitions` now samples it (`app-grid-show-neighbour`, `app-grid-hide-neighbour`), but it has not been run or compared.

Recorded deviations (described above):

- `_adjustIconSize` is not implemented;
- Reduced Motion keeps dash items at full size while they fade;
- a dash label shown again while fading out, an app re-added while leaving and a redisplay during the overview's own animation follow the shared interruption rule;
- the Blur my Shell dash styles tint the drag placeholder, and Runa reveals that mark along the dash only.

Deliberately not compared:

- Tuna's and Runa's pixels against GNOME's frames;
- the rectangles and positions named above as not compared (the dash's neighbours and label, the placeholder's height, Runa's dash width, the thumbnail strip's own rectangle, an arriving preview beside a thumbnail change);
- the delay before the panel's fade starts;
- a dock down a side, which GNOME's dash does not have;
- the deprecated GTK shell's search entry and dash during a swipe, with no known difference, and its panel against the capture (it is held to the same source curve).

Not checked in a running session: Runa's drawn icon over a dragged preview.
