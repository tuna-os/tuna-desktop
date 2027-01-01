# P-WM-20

**Behavior:** GNOME 51 has no Mosaic layout and binds none of these chords. Tuna experiment beyond GNOME 51: with `org.tuna.shell.wm layout-mode` = `mosaic`, Super+Ctrl+arrows focus the neighbouring window, and with Shift they swap the focused window with it, an order kept by app id across relaunches (#2298)

**Status:** deviation

**Owner:** Deliberate addition, active only in Mosaic, which is off by default. Owner: compositor; tracked in #2034

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-MOSAIC-KEYS
- proof:G-MOSAIC-KEYS-SAVED
- cargo:mosaic_keyboard_swap_persists_across_relaunch
- cargo:mosaic_arrow_chords_focus_and_swap_neighbours
- cargo:mosaic_arrow_chords_swap_shrunk_windows_at_their_sizes
- cargo:mosaic_arrow_chords_leave_an_overflowing_window
- cargo:mosaic_arrow_chords_swap_keeps_the_focus_under_a_resting_pointer
- cargo:mosaic_arrow_chords_focus_survives_the_restack_under_a_resting_pointer
- cargo:mosaic_arrow_chords_work_on_a_secondary_output
- cargo:neighbours_follow_the_shelves
- cargo:swapping_exchanges_neighbours_only
- cargo:swaps_move_the_window_its_way_and_keep_every_tile
- runa:mosaic_chords_are_free_in_gnome_51

**Evidence:**

neighbours and swaps are computed on the layout (`crates/compositor/src/mosaic_layout.rs`) and applied by `crates/compositor/src/windows/mosaic.rs` ([experimental-modes.md](../experimental-modes.md))
