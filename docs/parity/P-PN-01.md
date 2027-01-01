# P-PN-01

**Behavior:** Top panel: Activities, centered clock, system menu right

**Status:** pass

**Owner:** — The bar hides on an output whose topmost window is fullscreen (or a dialog over one), as GNOME Shell tracks Mutter's `in-fullscreen` (layout.js `trackFullscreen`), shows over that window's overview and returns on unfullscreen (G-PANEL-FULLSCREEN, #1894).

**Tests:**

- proof:G-PANEL
- proof:A11Y-PANEL
- proof:G-PANEL-FOCUS
- proof:G-PANEL-FULLSCREEN
- cargo:top_bar_leaves_the_layout_on_a_fullscreen_output
- cargo:fullscreen_outputs_follow_the_topmost_window_on_each_output
- cargo:escape_unwinds_menus_then_releases
- cargo:arrows_walk_only_a_menu_free_bar
- proof:G-PANEL-LAYOUT
- proof:G-PANEL-LAYOUT-FRACTIONAL
- proof:G-PANEL-LAYOUT-RTL
- proof:G-PANEL-EXT-PLACEMENT
- cargo:placement_inserts_at_the_position_like_add_to_status_area
- cargo:activities_bounds_move_the_strip_past_a_menu_ahead_of_it
- proof:V-PANEL-LAYOUT
- proof:V-PANEL-STATUS-CLICK
- proof:V-RUNA-PANEL
- proof:V-RUNA-PANEL-FULLSCREEN
- proof:S-RUNA-MIRRORED

**Evidence:**

Ohio ships Custom Command Menu (tuna-os/ohio `extensions/`) and runs its unit tests; the proofs here run it at a pinned commit.
GTK shell panel, the default shell (ADR 0006, `SHELL_BINARIES` in `crates/compositor/src/runtime.rs`);
the bar has GNOME's left, center and right boxes, and extension panel menus go in at `addToStatusArea`'s box and position (a menu ahead of Activities keeps its presses: `SetActivitiesBounds`, control 0.78);
recorded against GNOME 51 in `docs/gnome-parity.md`: top bar 0.7% off (the clock's minutes);
Ctrl+Alt+Tab walks the bar, Enter opens its menus and Escape unwinds (G-PANEL-FOCUS);
in the nested session the bar's accessible tree reads Activities, the clock, the system menu in the reading direction, and each control's hover pill puts Activities and the system menu within GNOME's 3px panel-button border of the output's edges and the clock's centre within a physical pixel of the output's, at 100%, 125% and mirrored right to left (G-PANEL-LAYOUT, #1199);
on the installed Marlin image V-PANEL-LAYOUT runs the same accessible-tree and QMP hover-pill layout checks at 100% and 125% fractional scale in the `marlin-vm` C.UTF-8 LTR session and restores 100% (`scripts/lib/vm_shell_gates.py`, `scripts/lib/tuna-panel-dash-check.py`);
there V-PANEL-STATUS-CLICK clicks across the system menu with the tablet and requires every click to open Quick Settings (#1994);
RTL remains nested-only (G-PANEL-LAYOUT-RTL)
On the installed Marlin image: Runa's bar is black over the desktop with its three parts, and opens no menu under a full-screen app (V-RUNA-PANEL, V-RUNA-PANEL-FULLSCREEN, `runa/vm/drive`).
In a headless Runa session: the bar and its menus are mirrored for a right-to-left language and are pressed where they are drawn (S-RUNA-MIRRORED, `runa/mirrored`).
