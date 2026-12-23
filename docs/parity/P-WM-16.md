# P-WM-16

**Behavior:** niri scroll-mode client drag-and-drop: edge-scroll the strip and activate a hovered window

**Status:** pass (nested)

**Owner:** —

**Tests:**

- proof:G-SCROLL-DND-EDGE
- proof:G-SCROLL-DND-HOVER
- cargo:client_dnd_edge_scrolls_the_strip_after_the_edge_dwell
- cargo:a_client_drag_hovering_a_scroll_window_activates_it

**Evidence:**

The Wayland drag-and-drop fixture checks the 100 ms edge dwell and view scroll, plus window activation on hover (`crates/compositor/tests/data_device.rs`, `crates/compositor/src/dnd_overview.rs`);
niri `dnd-edge-view-scroll` behavior is covered in the desktop-proofs lane.
