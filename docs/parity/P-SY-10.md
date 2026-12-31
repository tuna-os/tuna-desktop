# P-SY-10

**Behavior:** Screenshot UI keyboard selection: arrows resize, Alt moves, Shift/Ctrl coarse and fine steps, R resets; in Screen mode one selector per monitor, the arrows move between monitors and Capture takes the selected one

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-SCREENSHOT-KEYS
- runa:resize_selects_an_edge_on_axis_change_and_preserves_orientation
- runa:movement_and_coarse_resize_stay_inside_the_output
- runa:odd_output_reset_matches_gnome_integer_endpoint_geometry
- runa:crossing_edges_and_reset_keep_selection_nonempty_and_bounded
- proof:G-SCREENSHOT-KEYS-SCREEN
- runa:cursor_follows_selected_endpoint_across_edges_and_centres_moves
- proof:G-SCREENSHOT-KEYS-BINDINGS
- cargo:keys_match_gnome_bindings_exactly
- cargo:arrows_take_gnomes_modifier_combinations_only
- proof:D-SCREENSHOT-KEYS-MULTI
- runa:arrows_move_to_the_nearest_monitor_that_way_without_wrapping
- runa:the_nearest_midpoint_wins_and_ties_go_to_the_later_monitor
- runa:the_primary_starts_checked_and_the_check_survives_until_monitors_change
- runa:the_compositors_outputs_parse_with_scale_and_primary
- runa:recordings_take_the_checked_monitor_or_the_area_in_global_pixels
- proof:S-RUNA-SCREENSHOT-WINDOWS

**Evidence:**

The actual exclusive-keyboard screenshot overlay handles arrows, Alt movement, Shift full-output increments, Ctrl one-pixel increments and R reset (`crates/shell-gtk/src/screenshot_ui.rs`, `screenshot_selection.rs`).
Keys match gnome-shell 51.0's `ScreenshotUI` binding pool exactly (keyval plus held Shift/Ctrl/Alt/Super/Hyper, locks ignored, as Clutter's `clutter_binding_pool_activate`): Ctrl+C captures like Return and Space while C alone picks Screen;
Shift+letters, Ctrl+S, KP_Enter and Ctrl+Shift or Super arrows have no binding.
G-SCREENSHOT-KEYS checks the accessible rectangle and saved PNG dimensions for resize/move/edge/reset, while ensuring keys do not switch workspaces;
G-SCREENSHOT-KEYS-SCREEN checks that modified Screen navigation leaves the pointer and workspace unchanged;
G-SCREENSHOT-KEYS-BINDINGS saves a real Ctrl+C capture after unbound chords left the mode and area alone.
Screen mode follows screenshot.js `_rebuildMonitorBins` and `_moveFocus` (`screenshot_screens.rs`): every output is frozen in its own pixels (`org.tuna.Screenshot.ScreenshotOutputs`) under its own overlay, the unselected ones dimmed and the selected one framed;
the primary starts selected and the selection holds across openings until the monitors change;
plain arrows move it as `st_widget_navigate_focus` does, without wrap-around;
Capture saves the selected output alone at its scale;
Escape cancels.
D-SCREENSHOT-KEYS-MULTI drives this on a two-connector vkms device with A at scale 1 and B at scale 2 and checks each saved PNG's size and a marker client's pixels;
its unit tests reject the old single-overlay behaviour.
Unit tests cover oriented endpoint crossings, modifier precedence, exact binding matches, odd output sizes, reset and monitor navigation;
paired GNOME 51 interactive capture, the area selection across monitors, and hardware qualification remain missing ([#363](https://github.com/tuna-os/tuna-desktop/issues/363))
In a headless Runa session: Window mode offers every open window, in the windowed and the scrolling layout (S-RUNA-SCREENSHOT-WINDOWS, `runa/screenshot-windows`).
