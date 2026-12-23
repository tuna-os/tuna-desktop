# P-WM-24

**Behavior:** PaperWM's edge previews in scroll mode: the pointer at a screen edge shows a small preview of the fully off-screen column there, and a click focuses it

**Status:** partial

**Owner:** Activation by dwelling at the edge and settings to turn the previews off or scale them are not implemented (#2011).

**Tests:**

- proof:G-SCROLL-EDGE-PREVIEW
- cargo:strip_edge_preview_shows_the_off_screen_column_at_the_edge
- cargo:strip_edge_preview_is_only_for_fully_off_screen_columns_in_the_strip
- cargo:strip_edge_preview_click_focuses_and_scrolls_to_its_column

**Evidence:**

With the next or previous column fully off screen, the pointer at that edge brings up its window at PaperWM's default 0.15 scale, level with the pointer and inside the work area;
a click focuses the column and scrolls it into view (`crates/compositor/src/windows/edge_preview.rs`).
