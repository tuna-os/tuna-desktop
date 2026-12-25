# P-WM-27

**Behavior:** Tuna addition beyond GNOME 51: a hands-on tour of scroll mode, whose steps go on when the compositor reports the action done

**Status:** partial

**Owner:** The user takes the tour from the offer made when they first turn Scrolling on, or starts it from the Window Layout menu or the keyboard shortcuts overlay. It practises on two windows of its own on an empty workspace, or on the open windows when no workspace is empty. Mosaic's steps and offer, and a proof that completes the tour with a pointer alone, are tracked in #2015.

**Tests:**

- proof:G-SCROLL-TOUR
- proof:G-SCROLL-TOUR-EVENTS
- proof:G-SCROLL-TOUR-OFFER
- cargo:turning_scrolling_on_offers_the_tour_once
- cargo:searching_for_the_tour_finds_its_control
- cargo:a_search_that_finds_only_the_tour_points_to_its_control
- cargo:both_answers_to_the_offer_are_remembered
- cargo:a_suppressed_offer_is_kept_for_later
- cargo:only_a_user_session_without_the_welcome_dialog_may_offer
- cargo:a_lock_or_leaving_scrolling_closes_the_offer_without_an_answer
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
- cargo:layout_events_report_the_overview_and_leaving_scroll_mode
- cargo:layout_events_are_sent_once_in_order_to_a_shell_that_lists_them
- cargo:a_layout_event_is_one_byte_that_never_changes
- cargo:what_changes_behind_the_lock_is_not_reported
- cargo:a_step_advances_only_on_its_own_event
- cargo:a_prompt_leaves_out_a_chord_scroll_mode_takes
- cargo:starting_the_tour_turns_scrolling_on_and_skip_restores_the_layout
- cargo:leaving_scrolling_ends_the_tour_and_keeps_the_layout_chosen
- cargo:a_wrong_event_leaves_the_guide_at_its_step
- cargo:restarting_the_tour_goes_to_its_first_step_and_keeps_the_way_back
- cargo:a_lock_ends_the_tour_and_none_starts_behind_it
- cargo:the_tour_practises_on_an_empty_workspace_or_on_none
- cargo:without_an_empty_workspace_the_tour_uses_the_open_windows
- cargo:the_practice_windows_and_the_switch_advance_no_step
- cargo:every_end_of_the_tour_closes_the_practice_windows_and_goes_back
- cargo:a_lock_closes_the_practice_windows_and_goes_back_after_the_unlock
- cargo:the_way_back_follows_the_users_windows
- cargo:restarting_keeps_the_practice_windows_and_the_way_back
- cargo:restarting_on_the_practice_workspace_stays_there
- cargo:restarting_with_no_practice_window_left_sets_the_practice_up_again
- cargo:a_new_window_from_a_practice_window_is_the_tours_to_open
- cargo:taking_the_tour_without_an_offer_answers_it
- cargo:a_refused_switch_leaves_the_tour_on_the_open_windows
- cargo:leaving_scrolling_before_the_windows_are_up_ends_the_tour
- cargo:only_a_whole_layout_event_is_taken_from_a_feature
- cargo:an_on_demand_layer_takes_the_keyboard_on_a_press_and_gives_it_back
- cargo:scroll_workspace_switch_returns_to_the_column_it_left

**Evidence:**

`crates/compositor/src/layout_events.rs` compares the strip's layout between ticks and sends what the user did as the named feature `layout_event`, never which window it was.
Compositor tests with real Wayland clients prove it in the desktop-proofs lane.
The shell has the steps (`crates/shell-gtk/src/layout_tour.rs`) and shows them on a card (`crates/shell-gtk/src/layout_tour_window.rs`) that the Window Layout menu opens.
A workspace switched back to in scroll mode focuses the column it was left on, which step 10 relies on.
G-SCROLL-TOUR in the gtk-shell lane starts it, finds its practice windows on another workspace, takes its first two steps (the first with Super+Return on a practice window), and leaves it with Skip and with Super+Shift+T, after which the practice windows are gone and the user's workspace and focus are back.
It then starts the tour from the shortcuts overlay by keyboard, sees the overlay close and the card and practice windows appear, and leaves with Skip.
Finally it starts the tour there again and takes all 12 steps with default keys alone, checking at each that the card shows the step; after the last, the card and every practice window are gone, also the one moved to another workspace, and no user window has moved.
Where scroll mode takes a GNOME chord for itself (Super+Shift+Page Up and Down move the whole workspace), the card names the next chord bound to the action.
The same card offers the tour once, on the first switch to Scrolling; G-SCROLL-TOUR-OFFER turns Scrolling on, finds both buttons, sees the note follow the workspaces, presses Skip and sees no second offer.
The offer's buttons cannot be reached by keyboard alone, since the card takes the keyboard only when pressed; the menu item and the shortcuts overlay are the keyboard routes to the tour.
