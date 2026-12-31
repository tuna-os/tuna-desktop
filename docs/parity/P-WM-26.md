# P-WM-26

**Behavior:** GNOME 51 has no Mosaic layout to animate. Tuna experiment beyond GNOME 51 (P-WM-14): Mosaic layout changes move and resize windows on scroll mode's springs, and snap under Reduced Motion or with `enable-animations` off (#2035)

**Status:** deviation

**Owner:** Deliberate addition, off by default with Mosaic itself. Owner: compositor; tracked in #1685

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-MOSAIC-ANIMATE
- proof:G-MOSAIC-MOTION-OFF
- cargo:mosaic_state_reports_the_springs
- cargo:mosaic_springs_windows_to_their_new_places
- cargo:mosaic_springs_on_open_overflow_and_close
- cargo:mosaic_springs_windows_swapped_from_the_keyboard
- cargo:mosaic_springs_a_stashed_window_forward_from_its_miniature
- cargo:mosaic_springs_on_while_the_target_changes_every_frame
- cargo:mosaic_springs_a_dialog_along_with_its_window
- cargo:mosaic_snaps_without_motion
- cargo:mosaic_lands_a_window_that_is_hidden
- cargo:mosaic_lands_a_springing_window_when_grabbed
- cargo:mosaic_size_changes_start_where_a_springing_window_is_drawn
- cargo:mosaic_input_reaches_a_springing_window_where_it_is_drawn
- cargo:mosaic_surface_points_of_a_springing_window_undo_its_input
- cargo:mosaic_springs_past_a_resting_pointer_move_no_focus
- cargo:mosaic_keeps_popups_at_their_anchor_while_a_window_springs
- cargo:mosaic_held_button_follows_the_surface_it_was_pressed_on
- cargo:mosaic_held_button_follows_a_subsurface
- cargo:a_touch_on_a_springing_mosaic_window_lands_where_it_is_drawn
- cargo:a_pen_held_on_a_springing_mosaic_window_follows_its_surface
- cargo:a_lock_holds_on_a_springing_mosaic_window_where_it_is_drawn

**Evidence:**

`crates/compositor/src/windows/mosaic.rs` reuses `crate::animation::ColumnSpring`: geometry and configures are at the target at once, and only the drawn place trails behind, with the input and popups that go with it.
`scripts/tuna-mosaic-proof` closes a window with animation time frozen, then does the same under Reduced Motion and with `enable-animations` off ([experimental-modes.md](../experimental-modes.md))
