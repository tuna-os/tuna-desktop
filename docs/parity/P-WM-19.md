# P-WM-19

**Behavior:** GNOME 51 has no Mosaic layout. Tuna experiment beyond GNOME 51 (P-WM-14): turned off, Mosaic gives the windows it shrank their own sizes back, each moved only as far as needed to lie inside its output's work area (#2246)

**Status:** pass (nested)

**Owner:** Deliberate addition, off by default with Mosaic itself. Owner: compositor; tracked in #1685

**Tests:**

- proof:G-MOSAIC-OFF
- cargo:mosaic_off_moves_restored_windows_back_into_the_work_area
- cargo:mosaic_off_keeps_windows_where_the_user_moved_them

**Evidence:**

`mosaic_restore_sizes` in `crates/compositor/src/windows/mosaic.rs`;
a window larger than the work area goes to its top left corner, and one the user moved is not sent back to an older position ([experimental-modes.md](../experimental-modes.md))
