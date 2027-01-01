# P-EX-08

**Behavior:** Zoom the screen magnifier by scrolling (Tuna addition beyond GNOME 51, opt-in; gnome-shell!4353 is unmerged): with the magnifier on, Super+Shift+scroll changes the zoom factor (x1.125 per wheel detent, x1.025 per touchpad unit, never below 1) and never reaches the application; the factor is stored in `mag-factor`; off reproduces GNOME 51, where the scroll reaches the application

**Status:** deviation

**Owner:** Deliberate addition, off by default so GNOME 51's scrolling is unchanged. The wheel eases over 100 ms (the magnifier's `setMagFactor`) rather than !4353's 200 ms. Not yet: a real touchpad. Owner: compositor and shell; tracked in [#1727](https://github.com/tuna-os/tuna-desktop/issues/1727)

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-MAGSCROLL-OFF
- proof:G-MAGSCROLL-ZOOM
- proof:G-MAGSCROLL-WRITEBACK
- proof:G-MAGSCROLL-SETTINGS
- cargo:scroll_zoom_steps_follow_gnome_shell_4353
- cargo:scroll_zoom_defaults_off_and_reads_from_json
- cargo:scroll_zoom_needs_the_magnifier_and_the_key
- cargo:scroll_zoom_applies_at_once_and_holds_over_a_stale_snapshot
- cargo:a_shell_that_never_answers_does_not_pin_the_zoom
- runa:requests_are_rounded_clamped_and_not_repeated

**Evidence:**

`org.tuna.shell.magnifier scroll-zoom` (default false) rides in the shell's magnifier snapshot (`tuna-magnifier`'s `scroll_zoom`).
The compositor (`runtime.rs` `magnifier_scroll_zoom`, `magnifier.rs` `scroll_zoom`) consumes vertical scrolls with Super and Shift held, applies the factor at once (eased as `setMagFactor`) and writes `$XDG_RUNTIME_DIR/tuna-magnifier-zoom.json`;
the shell (`magnifier_sync.rs` `start_zoom_requests`) stores it in `org.gnome.desktop.a11y.magnifier mag-factor`, so Settings follows;
until the snapshot agrees (at most 2 s) the compositor keeps its own factor.
No shell-control change.
Nested proof `scripts/tuna-magnifier-scroll-proof`
