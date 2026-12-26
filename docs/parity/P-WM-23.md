# P-WM-23

**Behavior:** GNOME 51 has no Mosaic layout. Tuna experiment beyond GNOME 51 (P-WM-14): the window menu or a key floats a window above the tiling and tiles it again (#2038)

**Status:** pass (nested)

**Owner:** Deliberate addition, off by default with Mosaic itself. Owner: compositor; tracked in #1685

**Tests:**

- proof:G-MOSAIC-FLOAT
- cargo:mosaic_float_toggle_takes_a_window_out_of_the_tiling_and_back
- cargo:mosaic_float_is_offered_only_where_the_toggle_works
- cargo:mosaic_float_restores_a_shrunk_windows_own_size
- cargo:mosaic_float_carries_the_dialogs_of_a_window_moved_inside
- cargo:mosaic_float_keeps_a_grown_window_on_its_output
- cargo:mosaic_floated_window_is_never_a_miniature
- cargo:mosaic_float_toggle_repicks_the_window_under_a_resting_pointer
- cargo:mosaic_window_covers_the_floated_ones_while_its_dialog_is_focused
- cargo:mosaic_new_workspace_policy_leaves_floated_windows_alone
- cargo:mosaic_windows_offer_float_above_mosaic
- cargo:window_menu_ends_with_the_mosaic_capture_and_strip_fields_and_round_trips
- cargo:toggle_mosaic_float_follows_the_0_87_quarter_tiling_actions

**Evidence:**

`toggle_mosaic_float` in `crates/compositor/src/windows/mosaic.rs` ([experimental-modes.md](../experimental-modes.md#floating-a-window))
