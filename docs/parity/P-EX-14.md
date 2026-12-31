# P-EX-14

**Behavior:** Bump at the first and last workspace (Tuna addition beyond GNOME 51, opt-in; gnome-shell!2537 and !2539 are unmerged): a Super+Page_Up/Down step with nowhere to go moves the workspace view a short way past the edge and springs it back, and a touchpad swipe past an edge stretches with resistance and springs back on release; off, or with animations off or Reduced Motion, reproduces GNOME 51

**Status:** deviation

**Owner:** Remains: a dynamic workspace's trailing empty slot still creates the next one on a key, as before. Owner: shell; tracked in [#1726](https://github.com/tuna-os/tuna-desktop/issues/1726)

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-WS-EDGE-OFF
- proof:G-WS-EDGE-BUMP
- proof:G-WS-EDGE-MOTION
- proof:G-WS-EDGE-STRETCH
- cargo:the_bump_curve_returns_exactly_to_zero_and_stays_bounded
- cargo:the_stretch_resists_and_never_passes_its_limit
- cargo:a_bump_at_an_edge_springs_back_to_the_workspace
- cargo:the_first_workspace_bumps_the_other_way
- cargo:nothing_bumps_with_the_key_off_or_without_motion
- cargo:a_swipe_stretches_past_the_edge_and_springs_back
- cargo:a_swipe_in_the_middle_still_stops_at_its_bounds_with_the_key_on
- cargo:a_swipe_does_not_stretch_with_the_key_off_or_reduced_motion
- cargo:a_workspace_key_with_nowhere_to_go_notes_the_edge
- runa:a_workspace_key_at_an_edge_reports_it
- cargo:a_shell_reported_edge_is_the_next_bump
- cargo:workspace_edge_sets_the_edge_by_sign_and_denies_zero
- cargo:workspace_edge_follows_set_blur_effects
- cargo:edge_feedback_defaults_off_and_updates_live
- cargo:ship_schema_has_edge_feedback_off_by_default

**Evidence:**

`org.tuna.shell.workspaces edge-feedback` (default false) is read live by the compositor (`wm_preferences.rs`).
A key or wheel step that cannot leave the first or last workspace is noted by `windows.rs` (`switch_relative_key`) and `runtime.rs` (`step_workspace_slide`) starts `WorkspaceSlide::bump`: a 300 ms half-sine of at most 0.04 workspace (`edge_bump`) on the `workspace_slide` offset that returns exactly to 0.
A swipe at the strip's ends draws the fingers' overshoot through `edge_stretch` (at most 0.12 workspace) and the release eases back.
The GTK shell owns Super+Page_Up/Down and Ctrl+Alt+arrows: when it resolves a Left or Right step to the active workspace it sends `WorkspaceEdge` (control 0.84) and the compositor sets the same bump (`WindowManager::set_edge_bump`).
Nested proofs record `TUNA_COMPOSITOR_STATE` offsets for the keyboard bump under the frozen animation clock and the resisted swipe offset in `workspace-edge-stretch.json`;
`G-WS-EDGE-STRETCH` separately asserts the swipe's return after release, plus no stretch with the key off
