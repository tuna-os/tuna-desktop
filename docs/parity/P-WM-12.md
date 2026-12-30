# P-WM-12

**Behavior:** Window placement: auto-maximize of windows covering over 80% of the work area (#1190) and edge resistance / Shift-Ctrl snapping during pointer and keyboard moves (#1192)

**Status:** partial

**Owner:** Deviation: keyboard resize and tiled-window resize snapping are not ported (owner: compositor)

**Tests:**

- proof:G-AUTO-MAXIMIZE
- proof:G-EDGE-RESISTANCE
- cargo:large_first_maps_open_maximized_under_auto_maximize
- cargo:auto_maximize_uses_the_work_area_of_the_output_a_window_is_placed_on
- cargo:x11_windows_open_on_the_second_output_under_the_pointer
- cargo:auto_maximize_and_overlay_key_are_read_from_org_gnome_mutter
- cargo:moves_resist_screen_edges_and_shift_snaps
- cargo:keyboard_moves_step_and_stop_at_edges
- cargo:screen_edge_holds_a_pointer_move_for_32px_towards_it_only
- cargo:monitor_edges_resist_32px_between_side_by_side_outputs
- cargo:window_edges_resist_16px_only_with_the_windows_flag
- cargo:snapping_jumps_to_the_nearest_edge_but_ignores_small_moves
- cargo:keyboard_moves_stop_at_the_first_crossed_edge
- cargo:edges_covered_by_a_window_above_are_removed
- cargo:the_top_resists_at_the_struts_bottom_not_the_screen_top
- proof:S-RUNA-EFFECTS

**Evidence:**

mutter 51 `place.c:1088-1100` + `window-private.h:212`;
`edge-resistance.c` (thresholds 32 px screen/monitor, 16 px windows), `meta-window-drag.c:618-751,1813-1825,1909-1922`: Shift snaps (and suppresses the tile preview and release tiling), Ctrl adds other windows' edges, keyboard moves (Alt+F7 / window-menu Move) step 10 px (1 px with Ctrl), stop at the first crossed edge and Escape restores.
Tile-preview snap zones unchanged.
`crates/compositor/src/edge_resistance.rs`, `windows.rs`.
Nested proofs: G-AUTO-MAXIMIZE (a 1200x720 GTK window opens maximized in the 1280x768 work area, floats at its size with `auto-maximize false`), G-EDGE-RESISTANCE (a real header drag holds on the left screen edge 20 and 31 px past and goes through at 40, Alt+F7 Left steps stop on the edge, a Shift drag snaps flush)
In a headless Runa session: a window that nearly fills the screen opens maximized, unless the setting is off (S-RUNA-EFFECTS, `runa/effects`).
