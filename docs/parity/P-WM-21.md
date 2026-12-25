# P-WM-21

**Behavior:** Tuna addition beyond GNOME 51: windowed fullscreen for a scroll-mode column (niri `toggle-windowed-fullscreen`)

**Status:** pass (nested)

**Owner:** Intentional Tuna feature, only in scroll mode; owner #582.

**Tests:**

- proof:G-SCROLL-WINDOWED-FULLSCREEN
- proof:G-SCROLL-X11
- cargo:scroll_windowed_fullscreen_tells_the_client_and_keeps_the_column
- cargo:scroll_windowed_fullscreen_ends_when_the_column_becomes_a_dialog
- cargo:scroll_windowed_fullscreen_ends_when_the_column_is_maximized_or_tiled
- cargo:scroll_windowed_fullscreen_squares_the_blur_behind_the_column

**Evidence:**

Super+Ctrl+Shift+F tells the focused column's client it is fullscreen, on Wayland and X11 alike, while it stays that column at the same size (#2029).
A second press, the client's own unfullscreen request, real fullscreen, maximizing or tiling the column, the window becoming a dialog, leaving scroll mode or closing the window ends it.
