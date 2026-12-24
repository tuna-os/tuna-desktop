# P-WM-27

**Behavior:** Tuna addition beyond GNOME 51: a hands-on tour of scroll mode, whose steps go on when the compositor reports the action done

**Status:** partial

**Owner:** The tour's window and its offer, the practice windows, the menu and shortcuts overlay entries, and Mosaic's steps are tracked in #2015.

**Tests:**

- proof:G-SCROLL-TOUR-EVENTS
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

**Evidence:**

`crates/compositor/src/layout_events.rs` compares the strip's layout between ticks and sends what the user did as the named feature `layout_event`, never which window it was.
Compositor tests with real Wayland clients prove it in the desktop-proofs lane.
The shell has the steps (`crates/shell-gtk/src/layout_tour.rs`) but shows no tour yet.
