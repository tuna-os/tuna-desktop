# P-WM-27

**Behavior:** Tuna addition beyond GNOME 51: one hands-on Tuna Tour of the desktop, scroll mode and Mosaic, and tours of scroll mode and Mosaic alone, whose steps go on when the action is done. The whole tour offers each layout's part before it starts

**Status:** partial

**Owner:** The user takes the whole tour from the welcome dialog (P-PN-07) or the keyboard shortcuts overlay. The user takes a layout's tour from the offer made when they first turn that layout on, starts it from the Window Layout menu or the keyboard shortcuts overlay, or finds it by typing tour, scrolling, mosaic or tiling in the overview. It practises on two windows of its own on an empty workspace, or on the open windows when no workspace is empty.

**Tests:**

- proof:G-TUNA-TOUR
- runa:the_whole_tour_goes_through_every_part_and_back_to_the_layout
- runa:a_finished_tour_says_so_and_which_layout_is_on
- runa:only_the_last_part_of_the_whole_tour_completes_it
- runa:an_unfinished_tour_says_nothing_of_completing
- runa:the_last_step_leaves_a_card_that_says_so_until_done
- runa:the_last_step_goes_on_once_whichever_reports_it_first
- runa:the_whole_tour_offers_each_part_before_it_starts
- runa:a_part_can_be_skipped_and_the_whole_tour_ended
- runa:skipping_a_parts_offer_goes_on_to_the_next
- runa:a_parts_offer_says_which_it_is_and_skips_it_or_ends_the_tour
- runa:leaving_a_layout_midway_ends_the_whole_tour
- runa:the_whole_tour_keeps_its_practice_windows_between_layouts
- runa:the_whole_tour_started_over_a_layouts_closes_its_practice_windows
- runa:the_overview_and_app_grid_count_as_they_open
- runa:a_desktop_prompt_names_keys_and_a_pointers_way
- runa:only_the_overview_steps_point_at_the_workspace_pill
- runa:the_card_says_which_part_of_the_whole_tour_it_is_in
- runa:the_join_step_says_which_key_works_where
- runa:step_two_opens_a_window_when_there_is_no_other_to_focus
- runa:mosaics_practice_windows_are_too_large_to_fit_many
- proof:G-SCROLL-TOUR
- proof:G-SCROLL-TOUR-EVENTS
- proof:G-SCROLL-TOUR-OFFER
- proof:G-SCROLL-TOUR-POINTER
- proof:G-TOUR-SEARCH
- runa:the_search_finds_tours_by_their_words
- cargo:a_drag_or_resize_is_reported_once_when_it_ends
- proof:G-MOSAIC-TOUR
- proof:G-MOSAIC-TOUR-OFFER
- proof:G-MOSAIC-TOUR-END
- proof:G-MOSAIC-TOUR-POINTER
- cargo:mosaic_events_report_a_keyboard_swap_as_a_drop
- runa:a_mosaic_prompt_leaves_out_a_swap_chord_bound_elsewhere
- runa:finishing_a_tour_restores_the_layout_and_offers_nothing
- runa:finishing_a_tour_started_with_its_layout_on_stays_in_it
- runa:the_mosaic_swap_step_says_how_to_reach_a_tiled_window
- cargo:a_layout_read_is_stale_only_when_taken_before_the_write
- runa:turning_mosaic_on_offers_its_tour_once
- runa:both_answers_to_the_mosaic_offer_are_remembered
- runa:a_direct_switch_or_a_lock_closes_the_offer_unanswered
- runa:a_suppressed_mosaic_offer_is_kept_for_later
- proof:G-MOSAIC-TOUR-EVENTS
- runa:each_mosaic_step_advances_only_on_its_own_event
- runa:a_tour_takes_no_event_of_the_other_layout
- runa:skipping_the_mosaic_tour_restores_the_layout_and_offers_nothing
- runa:switching_layouts_or_locking_ends_the_mosaic_tour
- runa:the_other_tour_replaces_one_under_way_and_keeps_the_way_back
- runa:a_mosaic_prompt_names_keys_that_work_in_mosaic
- runa:only_a_whole_mosaic_event_is_taken_from_a_feature
- runa:turning_scrolling_on_offers_the_tour_once
- runa:searching_for_the_tour_finds_its_control
- runa:a_search_that_finds_only_the_tour_points_to_its_control
- runa:both_answers_to_the_offer_are_remembered
- runa:a_suppressed_offer_is_kept_for_later
- runa:only_a_user_session_without_the_welcome_dialog_may_offer
- runa:a_lock_or_leaving_scrolling_closes_the_offer_without_an_answer
- cargo:layout_events_report_opening_but_not_closing_a_window
- cargo:layout_events_report_focusing_and_moving_a_column
- cargo:layout_events_report_cycling_and_adjusting_a_width
- cargo:layout_events_report_cycling_back_after_an_edge_drag
- cargo:layout_events_report_shrinking_from_full_width_to_the_width_underneath
- cargo:layout_events_report_strip_protocol_actions
- cargo:layout_events_leave_out_the_width_a_window_rule_opens_with
- cargo:layout_events_leave_out_the_full_width_a_window_opens_with_in_a_column
- cargo:layout_events_leave_out_the_full_width_a_window_its_rule_unfloats_brings
- cargo:layout_events_report_a_width_set_before_the_window_chose_one
- cargo:layout_events_report_a_width_set_while_a_window_opens
- cargo:layout_events_leave_out_the_workspace_a_window_rule_opens_on
- cargo:layout_events_leave_out_the_workspace_a_late_app_id_opens_on
- cargo:a_restored_workspace_wins_over_open_on_workspace
- cargo:layout_events_report_a_resize_once_and_a_double_click_as_a_cycle
- cargo:layout_events_report_joining_and_leaving_a_column
- cargo:layout_events_report_a_dragged_window_once_it_is_dropped
- cargo:layout_events_report_the_user_sliding_the_view
- cargo:layout_events_report_switching_and_moving_between_workspaces
- cargo:layout_events_leave_out_workspaces_renumbered_by_compaction
- cargo:layout_events_name_the_window_moved_to_another_workspace
- cargo:layout_events_name_no_window_a_workspace_renumbers
- cargo:moved_windows_are_taken_once_with_their_event
- cargo:a_moved_window_round_trips_as_its_id_alone
- cargo:moving_a_practice_window_completes_the_move_step_in_either_order
- cargo:moving_the_users_window_does_not_complete_the_move_step
- cargo:layout_events_report_the_overview_and_leaving_scroll_mode
- cargo:layout_events_are_sent_once_in_order_to_a_shell_that_lists_them
- cargo:a_layout_event_is_one_byte_that_never_changes
- cargo:what_changes_behind_the_lock_is_not_reported
- runa:a_step_advances_only_on_its_own_event
- runa:a_prompt_leaves_out_a_chord_scroll_mode_takes
- runa:starting_the_tour_turns_scrolling_on_and_skip_restores_the_layout
- runa:leaving_scrolling_ends_the_tour_and_keeps_the_layout_chosen
- runa:a_wrong_event_leaves_the_guide_at_its_step
- runa:restarting_the_tour_goes_to_its_first_step_and_keeps_the_way_back
- runa:a_lock_ends_the_tour_and_none_starts_behind_it
- runa:the_tour_practises_on_an_empty_workspace_or_on_none
- runa:without_an_empty_workspace_the_tour_uses_the_open_windows
- runa:the_practice_windows_and_the_switch_advance_no_step
- runa:every_end_of_the_tour_closes_the_practice_windows_and_goes_back
- runa:a_lock_closes_the_practice_windows_and_goes_back_after_the_unlock
- runa:the_way_back_follows_the_users_windows
- runa:restarting_keeps_the_practice_windows_and_the_way_back
- runa:restarting_on_the_practice_workspace_stays_there
- runa:restarting_with_no_practice_window_left_sets_the_practice_up_again
- runa:a_new_window_from_a_practice_window_is_the_tours_to_open
- runa:taking_the_tour_without_an_offer_answers_it
- runa:a_refused_switch_leaves_the_tour_on_the_open_windows
- runa:leaving_scrolling_before_the_windows_are_up_ends_the_tour
- runa:only_a_whole_layout_event_is_taken_from_a_feature
- cargo:an_on_demand_layer_takes_the_keyboard_on_a_press_and_gives_it_back
- cargo:mosaic_events_report_opening_and_closing_a_window
- cargo:mosaic_events_report_a_window_that_does_not_fit_as_it_opens
- cargo:mosaic_events_report_a_window_that_grows_out_of_room
- cargo:mosaic_events_report_a_window_moved_to_a_workspace_of_its_own
- cargo:mosaic_events_report_a_drag_once_it_is_dropped
- cargo:mosaic_events_report_a_touch_drag_but_not_a_cancelled_one
- cargo:mosaic_events_leave_out_dialogs_minimizing_and_keyboard_moves
- cargo:mosaic_events_leave_out_a_click_that_jitters
- cargo:mosaic_events_leave_out_dragging_a_floated_window
- cargo:mosaic_events_report_a_window_that_leaves_a_covered_output_once
- cargo:mosaic_events_report_no_overflow_for_a_window_that_finds_room_elsewhere
- cargo:mosaic_events_report_a_window_on_all_workspaces_overflowing_once
- cargo:mosaic_events_report_leaving_mosaic_once_and_nothing_in_scroll_mode
- cargo:mosaic_events_report_no_opening_for_a_window_back_from_scroll_mode
- cargo:mosaic_events_leave_out_what_happens_while_locked
- cargo:a_mosaic_event_is_one_byte_that_never_changes
- cargo:a_window_that_is_still_opening_joins_later
- cargo:a_window_back_in_the_arrangement_did_not_open
- cargo:a_window_from_before_mosaic_did_not_open
- cargo:only_an_arranged_window_closing_counts
- cargo:a_layout_not_looked_at_is_not_told_twice_or_at_all
- cargo:a_window_a_drop_swaps_out_is_only_the_drop
- cargo:a_drop_is_told_when_the_grab_ends
- cargo:leaving_is_reported_once_and_never_from_behind_the_lock
- cargo:scroll_workspace_switch_returns_to_the_column_it_left
- proof:S-RUNA-TOURS
- proof:S-RUNA-SCROLLING

**Evidence:**

The Tuna Tour runs the desktop part (overview, app grid, notifications and calendar, Quick Settings), then offers Scrolling and Mosaic on the same card; each layout starts only when its offer is taken, and its practice windows wait while the next part is offered. The card says which part it is in, also on an offer, whose Skip This Part goes on to the next offer and End Tour ends the tour. The shell itself sees the desktop part's actions; a menu's step goes on once the menu closes.
G-TUNA-TOUR in the welcome slice of the gtk-shell lane starts it from the welcome dialog, takes the desktop part by keyboard, takes the offered Scrolling part, skips to the Mosaic offer, takes that part and ends it there.
`crates/compositor/src/layout_events.rs` compares the strip's layout between ticks and sends what the user did as the named feature `layout_event`, which names no window; for each window moved to another workspace it also sends `layout_window_moved` with its id.
Compositor tests with real Wayland clients prove it in the desktop-proofs lane.
`crates/compositor/src/mosaic_events.rs` does the same for Mosaic and sends `mosaic_event`: a window opened, closed, did not fit or was dropped after a drag, and Mosaic was left; G-MOSAIC-TOUR-EVENTS proves it. The Mosaic tour has five steps on the same card, practice windows and way back; the shell grabs Super+Return while it runs.
G-MOSAIC-TOUR in the gtk-shell lane starts it from the menu, takes its first step with Super+Return and leaves it with Skip.
Its drag step is done with a pointer or finger drag, or with a keyboard swap (Super+Ctrl+Shift+arrows), which is reported as a drop; the card names those chords, leaving out one the user bound to something else. The window that did not fit has the focus and no place to swap, so the card also names the chords that focus a tiled window, and the one back from the workspace `new-workspace` overflow takes the view to.
Finishing a tour's last step turns the layout from before the tour back on, also when the step's keys switch to another, so a tour taken with its layout already on, as from the offer card, ends in that layout; leaving the layout at an earlier step keeps the one chosen. At that last step the shell waits for the setting to change, not only for the compositor's report, and the compositor ignores only a read taken before its own write of the setting ran, so the restore cannot be lost under that write.
G-MOSAIC-TOUR-END starts the Mosaic tour from the shortcuts overlay and takes all 5 steps with default keys alone, checking at each that the card shows the step; after the last, the card and every practice window are gone, the layout is Windowed again and no user window has moved.
G-MOSAIC-TOUR-POINTER starts it from the Window Layout menu and takes all 5 steps with the pointer alone, sending no key: it opens apps from the overview's dash, closes a practice window with its title bar's button, drags a tiled window's title bar to another tile and chooses Windowed in Quick Settings; the end is checked as above.
The shell has the steps (`crates/shell-common/src/layout_tour.rs`) and shows them on a card (`crates/shell-gtk/src/layout_tour_window.rs`) that the Window Layout menu opens.
G-TOUR-SEARCH types `scrolling tour` in the overview, sees the Scrolling Tour result without the Mosaic one, presses Return and sees the tour's card with Scrolling on; Skip puts the layout back. The overview's search also finds the Mosaic and Desktop tours by tour, scrolling, mosaic, tiling, layout, paperwm, niri, help, tutorial and desktop.
G-SCROLL-TOUR-POINTER starts the Scrolling tour from the Window Layout menu and takes all 12 steps with the pointer alone, sending no key, then checks the end as above.
A view slid by holding a dragged title bar at the screen's edge is reported while it is held, since the drop can put the view back or move the column.
A held window leaves the strip, so the view slides only if the other columns overflow; two half-width columns do not, and the card therefore says to widen one window by its edge first, with another still showing (`strip_move_edge_scroll_needs_the_other_columns_to_overflow`).
Full width would not do, as it puts every other title bar off screen (`strip_full_width_column_leaves_no_other_window_on_screen`).
The row stays partial because its proofs run nested, not on the installed Marlin desktop.
The join step names each of its two keys with the side it works from. With fewer than two practice windows left open as step 2 begins, the tour opens another.
In Runa Tuna the practice windows opened for Mosaic are at least 480x360, so that a screen is soon full; `runa/tours` runs at 1536x960, checks that no more than eight are open when one does not fit, and closes both before the Scrolling tour's second step.
The Mosaic swap step names four arrow chords as one.
A workspace switched back to in scroll mode focuses the column it was left on, which step 10 relies on.
With practice windows listed, step 10 is done only when `layout_window_moved` names one of them; the shell infers no move from workspace numbers (#3924).
While it waits and a window of the user's is focused, or another workspace is active, the card asks them back to a practice window first; G-SCROLL-TOUR goes to the user's workspace at step 9 to see it (#3889).
G-SCROLL-TOUR in the gtk-shell lane starts it, finds its practice windows on another workspace, takes its first two steps (the first with Super+Return on a practice window), and leaves it with Skip and with Super+Shift+T, after which the practice windows are gone and the user's workspace and focus are back.
It then starts the tour from the shortcuts overlay by keyboard, sees the overlay close and the card and practice windows appear, and leaves with Skip.
Finally it starts the tour there again and takes all 12 steps with default keys alone, checking at each that the card shows the step; after the last, the card and every practice window are gone, also the one moved to another workspace, and no user window has moved.
Where scroll mode takes a GNOME chord for itself (Super+Shift+Page Up and Down move the whole workspace), the card names the next chord bound to the action.
The same card offers each layout's tour once, on the first switch to that layout; G-SCROLL-TOUR-OFFER turns Scrolling on, finds both buttons, sees the note follow the workspaces, presses Skip and sees no second offer.
G-MOSAIC-TOUR-OFFER does the same for Mosaic, without the workspace check. It then takes the tour from the card, with Mosaic already on, opens a window with Super+Return and sees Skip give the key back. Last, it starts the Mosaic tour from the shortcuts overlay by keyboard and leaves it with Skip.
The offer card does not take the keyboard as it appears, by decision, so that it never interrupts typing: the Window Layout menu and the shortcuts overlay are the keyboard routes to each tour, and no keyboard access to the offer's buttons is added.
In Runa, a tour's last step leaves a card that says the tour is complete and which layout is on, and that the previous one was restored when the tour had turned its layout on; *Done* closes it. `runa/tours` checks it after the whole tour's last step.
Runa Tuna has the same tours, offers and practice windows; `runa/tours` takes every step of the whole tour in a session, taking each offered layout before its steps, and `runa/scrolling` answers Scrolling's offer.
