# P-WM-18

**Behavior:** Tuna addition beyond GNOME 51: optional quarter tiling by dragging a window to a work-area corner, or by optional shortcuts

**Status:** deviation

**Owner:** Intentional Tuna feature, off and unbound by default to reproduce GNOME 51.

**Approved:** James, 2026-12-31

**Tests:**

- cargo:corner_tiling_previews_and_configures_each_quarter
- cargo:corner_tiling_off_keeps_gnomes_top_edge_maximize
- cargo:corner_tiling_shortcuts_toggle_each_quarter
- cargo:corner_tiling_is_read_from_org_tuna_shell_wm
- cargo:a_restarted_compositor_puts_each_quarter_back
- runa:quarter_tiling_keys_are_unbound_by_default
- runa:bound_quarter_tiling_keys_tile_that_quarter
- proof:G-CORNER-TILING

**Evidence:**

`org.tuna.shell.wm corner-tiling` defaults off;
when enabled, all four corner zones show quarter previews and configure the corresponding geometry and `xdg_toplevel` tiled/constrained edges.
Session restore preserves each quarter layout.
`org.tuna.shell.keybindings toggle-tiled-top-left`, `-top-right`, `-bottom-left` and `-bottom-right` tile the focused window to that quarter, or restore it;
they are unbound by default and, once bound, work whether or not `corner-tiling` is on.
