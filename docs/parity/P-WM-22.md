# P-WM-22

**Behavior:** Niri scroll-mode interactive move: the insert hint shows where the window would drop, and a touchscreen Mod+drag scrolls the view or moves the window

**Status:** pass (nested)

**Owner:** niri's `color` and `gradient` options are not exposed; niri's longer start distance and rubber band are not followed.

**Tests:**

- proof:G-SCROLL-INSERT-HINT
- cargo:strip_insert_hint_covers_niris_areas
- cargo:strip_insert_hint_can_be_turned_off_during_a_move
- proof:G-SCROLL-MOVE-LIFT
- cargo:strip_move_leaves_layout_and_the_strip_closes_up
- cargo:strip_move_leaves_layout_without_moving_the_held_family
- cargo:strip_move_leaves_layout_only_after_the_threshold
- cargo:strip_move_leaves_layout_and_drops_where_the_hint_showed
- cargo:strip_move_leaves_layout_and_returns_to_its_place
- cargo:strip_move_leaves_layout_and_escape_restores_it
- cargo:strip_move_leaves_layout_to_the_rest_of_its_column
- cargo:strip_move_leaves_layout_and_the_edge_scroll_stops_at_its_end
- cargo:strip_move_leaves_layout_consistent_when_the_window_closes
- cargo:strip_move_leaves_layout_only_when_set_before_the_move
- cargo:strip_move_leaves_layout_at_once_under_a_finger
- proof:G-SCROLL-TOUCH-VIEW
- cargo:strip_touch_mod_drag_sideways_scrolls_the_view
- cargo:strip_touch_mod_drag_vertical_first_moves_the_window
- cargo:strip_touch_mod_drag_under_the_threshold_only_focuses
- cargo:strip_touch_mod_drag_ends_cleanly_when_interrupted
- proof:G-SCROLL-TOUCH-FLOAT
- cargo:strip_touch_move_second_finger_floats_a_column
- cargo:strip_touch_move_second_finger_tiles_a_floating_window
- cargo:strip_touch_move_second_finger_twice_returns_to_the_strip
- cargo:strip_touch_move_second_finger_then_cancel_or_escape_restores
- cargo:strip_touch_move_second_finger_reaches_no_client
- cargo:strip_touch_move_second_finger_is_inert_without_a_strip_move

**Evidence:**

A window dragged along the strip shows niri 26.04's 300px insert hint (`insert_hint_area`) where it would drop: across the gap a new column would take, or at the boundary between two windows of a column;
`org.tuna.shell.strip insert-hint` turns it off live.
By default (`org.tuna.shell.strip move-leaves-layout`) the window leaves the strip once dragged 8px: the other columns close up, the drop goes by the closed-up columns, and Escape restores the layout and the view. With the setting off, the window keeps its slot until the drop.
A finger on a tiled window with the window-action modifier held scrolls the view 1:1 when it goes sideways first, and otherwise moves the window (`strip_touch_motion`, `crates/compositor/src/windows.rs`).
During a touch move, begun by Mod+drag or by the client's header bar, a second finger's tap switches the drop between the strip and the floating layer (`toggle_move_target`); no client hears that finger.
