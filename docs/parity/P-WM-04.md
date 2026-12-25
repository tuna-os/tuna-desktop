# P-WM-04

**Behavior:** Interactive drag-to-move and resize with pointer

**Status:** pass (nested)

**Owner:** —

**Tests:**

- cargo:tile_preview_eases_from_the_window_in_200_ms
- cargo:header_drag_moves_the_window
- cargo:bottom_right_resize_grows_and_configures
- cargo:super_drag_moves_without_a_client_request
- cargo:dragging_to_an_edge_shows_gnomes_tile_preview
- proof:G-APP-DRAG
- proof:G-TILE-PREVIEW
- proof:V-WINDOW-MOVE-RESIZE
- proof:G-RESIZE-BORDER
- cargo:the_invisible_border_is_part_of_the_surface_outside_the_window
- cargo:a_drag_from_the_border_resizes_the_window
- cargo:shadow_outside_the_input_region_falls_through
- cargo:a_higher_window_wins_with_its_rectangle_or_its_border

**Evidence:**

header drag, edge resize, Super+drag, top-edge maximize, side-edge half tiling on drop, and GNOME's tile preview over the snap area while dragging (`windows.rs`, `runtime.rs`);
parity frame 17-tile-preview is 0.5% off GNOME;
a window takes the pointer inside its rectangle and where its surface's input region reaches past it, so client-decorated windows resize from the invisible border;
shadow outside the input region falls through (#1079).
The invisible-border path is proven nested only (G-RESIZE-BORDER) and by cargo tests;
no paired GNOME frame covers it yet;
on the installed Marlin image V-WINDOW-MOVE-RESIZE does a header drag, invisible-border resizes, Super+drag and an edge tile preview and drop with the QMP tablet (`scripts/lib/vm_shell_gates.py`)
