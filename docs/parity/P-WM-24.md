# P-WM-24

**Behavior:** PaperWM's edge previews in scroll mode: the pointer at a screen edge shows a small preview of the fully off-screen column there, and a click, or optionally waiting at the edge, focuses it; settings turn them off and scale them

**Status:** pass (nested)

**Owner:** Deliberate omission: PaperWM's `edge-preview-timeout-continual`, which goes on activating the next column while the pointer stays at the edge. One dwell activates one column.

**Tests:**

- proof:G-SCROLL-EDGE-PREVIEW
- proof:G-SCROLL-EDGE-DWELL
- cargo:strip_edge_preview_shows_the_off_screen_column_at_the_edge
- cargo:strip_edge_preview_is_only_for_fully_off_screen_columns_in_the_strip
- cargo:strip_edge_preview_click_focuses_and_scrolls_to_its_column
- cargo:strip_edge_preview_scale_changes_its_size_live
- cargo:strip_edge_preview_off_shows_and_activates_nothing
- cargo:strip_edge_preview_click_off_leaves_the_click_to_the_window_beneath
- cargo:strip_edge_preview_dwell_is_off_by_default
- cargo:strip_edge_preview_dwell_activates_at_its_deadline
- cargo:strip_edge_preview_dwell_is_cancelled
- cargo:strip_edge_preview_dwell_activates_once_per_visit
- cargo:each_strip_key_changed_alone_is_read_live
- cargo:a_schema_without_edge_preview_keys_keeps_the_other_strip_keys

**Evidence:**

With the next or previous column fully off screen, the pointer at that edge brings up its window at PaperWM's default 0.15 scale, level with the pointer and inside the work area;
a click focuses the column and scrolls it into view (`crates/compositor/src/windows/edge_preview.rs`).
With `edge-preview-timeout-enable` on (off by default, as in PaperWM), keeping the pointer at the edge for `edge-preview-timeout` does the same, once until the pointer leaves the edge.
`edge-preview-enable`, `edge-preview-scale` and `edge-preview-click-enable` in `org.tuna.shell.strip` turn the previews off, size them and turn their click off, live
