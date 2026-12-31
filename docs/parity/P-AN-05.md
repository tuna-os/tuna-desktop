# P-AN-05

**Behavior:** Workspace switch slide, finger-following swipe, switcher popup fade and Activities dots

**Status:** pass (nested)

**Owner:** Reduced Motion crossfades key switches where GNOME 51 slides, deliberately, under the shared motion policy ([#523](https://github.com/tuna-os/tuna-desktop/issues/523)), owner: compositor; installed-image evidence ([#1072](https://github.com/tuna-os/tuna-desktop/issues/1072)) and physical touchpad/GPU hardware ([#1049](https://github.com/tuna-os/tuna-desktop/issues/1049)) remain missing, so the row is nested only

**Tests:**

- proof:G-WORKSPACE-SLIDE
- proof:G-WORKSPACE-SLIDE-GNOME51
- proof:G-SWIPE-GNOME51
- proof:G-SCROLL-SWIPE-SPRING
- proof:G-WS-POPUP-CLOCK
- proof:G-WS-POPUP-POLICY
- proof:G-WS-DOTS-CLOCK
- proof:G-WS-DOTS-POLICY
- proof:G-WS-DOTS-SWIPE
- proof:G-WS-DOTS-SWIPE-POLICY
- proof:D-WORKSPACE-SLIDE-MULTI
- proof:D-WORKSPACE-SLIDE-EVERY
- journey:J-WS-PREPEND
- journey:J-WS-PREPEND-FOCUS
- journey:J-WS-PREV
- cargo:move_focused_up_from_first_workspace_prepends_under_dynamic_workspaces
- cargo:move_focused_up_from_first_workspace_does_not_prepend_under_fixed_workspaces
- cargo:move_to_workspace_left_action_prepends_under_dynamic_workspaces
- cargo:move_to_workspace_left_action_does_not_prepend_under_fixed_workspaces
- runa:prepends_only_for_left_on_first_dynamic_workspace
- cargo:a_key_switch_slides_both_workspaces_for_250_ms
- cargo:a_reduced_motion_crossfade_draws_a_new_frame_every_refresh
- cargo:a_key_switch_matches_the_gnome_51_capture
- cargo:a_swipe_matches_the_gnome_51_capture
- cargo:each_output_slides_by_its_own_width_plus_spacing
- cargo:fade_placement_ignores_the_output_width
- cargo:output_of_follows_overlap_and_defaults_to_primary
- cargo:primary_only_leaves_secondary_unshifted_and_every_output_slides_each_by_its_own_width
- cargo:per_output_slide_clip_and_distances_follow_policy_and_view
- cargo:another_outputs_slide_leaves_this_outputs_decor_alone
- cargo:a_swipe_follows_the_fingers_then_finishes_on_its_velocity
- cargo:a_vertical_swipe_releases_on_the_switch_spring_with_finger_velocity
- cargo:a_vertical_swipe_release_crossfades_under_reduced_motion_and_horizontal_keeps_gnome
- cargo:a_second_press_retargets_from_the_drawn_offset
- cargo:the_begin_sample_counts_the_first_movement_towards_the_velocity
- cargo:a_swipe_cannot_drag_past_the_last_workspace
- cargo:swipe_bounds_follow_gnomes_get_bounds
- cargo:a_held_swipe_slides_under_every_motion_policy
- cargo:motion_off_switches_instantly_and_fade_crossfades_in_place
- cargo:swipe_phases_tell_the_dots_where_the_strip_is
- cargo:workspace_progress_follows_seat_touch_mode_and_is_bounded
- cargo:the_pill_fades_over_100_ms_ease_out_quad
- cargo:reduced_motion_keeps_the_fade_and_animations_off_snap_it
- cargo:the_slowdown_factor_stretches_the_fades_but_not_the_hold
- cargo:the_fade_out_starts_600_ms_after_the_last_display
- runa:workspace_keys_at_the_ends_stay_put_for_the_popup
- cargo:the_pill_moves_between_dots_over_250_ms
- cargo:a_second_switch_retargets_from_the_drawn_pill
- cargo:added_dots_scale_in_and_removed_dots_scale_out_over_500_ms
- cargo:the_slowdown_factor_stretches_the_dots
- cargo:without_motion_everything_lands_at_once
- cargo:held_fingers_move_the_pill_and_the_release_settles_on_its_time
- cargo:a_switch_arriving_before_the_release_is_retimed_by_it
- cargo:held_fingers_move_the_pill_under_every_policy_and_releases_snap_without_motion
- cargo:a_late_first_frame_samples_the_requested_fade_not_a_new_one
- proof:S-RUNA-MOTION

**Evidence:**

Keyboard switches slide for 250 ms with ease-out-cubic, rapid switches retarget without jumping, and swipes follow finger travel then settle using velocity (`crates/compositor/src/workspace_slide.rs`).
Swipes snap only to existing workspaces (GNOME's trailing empty one included; no phantom workspace past it), bounds follow `_getBounds` for a swipe caught mid-switch, velocity history starts with the begin sample (swipeTracker.js:509-565), and a held swipe slides under every motion policy (animations off only zero the release; animationUtils.js:23-33).
The popup (`ws_popup.rs`) and Activities dots (`ws_dots.rs`) run on the shell's proof clock: G-WS-POPUP-CLOCK samples the popup at 0/50/100 ms in, the 600 ms hold and 650/700 ms out, and a key on the first workspace redisplaying it opaque with a restarted hold (workspaceSwitcherPopup.js:93-121; windowManager.js:1869-1880);
G-WS-DOTS-CLOCK samples the dots' panel.js geometry at 0/125/250 ms each way;
G-WS-DOTS-SWIPE checks the dots follow a held swipe (compositor→shell `WorkspaceProgress`, workspaceAnimation.js:255-268) and settle on the strip's own release time and curve;
popup fades start at their request rather than the first GTK tick, with a delayed-first-frame unit regression for normal/slow/off and fade-out;
the policy gates cover Reduced Motion (popup fade kept, dots snap) and animations off.
On two vkms configfs connectors (drm-smoke, `scripts/tuna-drm-dual`), D-WORKSPACE-SLIDE-MULTI reads each CRTC's scanned-out framebuffer every 4 ms as the kernel's frame clock: with workspaces on the primary only, Super+Page_Down (pointer on the secondary) flips the primary through its slide while the secondary keeps its framebuffer (no repaint, nothing clipped onto it), the slide crosses the primary's width plus GNOME's 100 px spacing, the popup stays on the primary, and an animating client on the secondary keeps its flip rate while the primary slides.
With `workspaces-only-on-primary` false, each monitor slides its own windows by that monitor's width plus the 100 px spacing (`placement_on`) and clips them to that output's rectangle (`ScaledSurface::clipped` via `slide_output_rect` and `slide_clip`), matching GNOME 51 `workspaceAnimation.js:15,17-24,201-212,275-300,410-423` (at 51.0 GNOME multiplies `WORKSPACE_SPACING` by `scale_factor` at `:276` whereas Tuna keeps 100 logical px, and Tuna keeps swipe distance, `target_dx` and finger maths on the primary);
`workspace_slide.in_flight.per_output` reports each output's slide distance (0 for secondary outputs under primary-only), and D-WORKSPACE-SLIDE-EVERY flips both CRTCs through a key switch with a client on each, checks each output's reported distance and that the popup stays on the primary.
Shift+Super+Page_Up on the first workspace prepends a workspace under dynamic workspaces only, moves the window onto it and follows (windowManager.js:1824-1829 at 51.0; fixed workspaces keep the no-op; GNOME's once-per-popup guard is not mirrored).
The key switch's slide positions are paired with a gnome-shell 51.2 capture at 0/31/62/125/188/250 ms (`tests/gnome-reference/workspace-motion-reference.json`, recorded by `.github/workflows/gnome-motion-reference.yml`): progress within 0.001 and the drawn offset within 2 px in cargo, and G-WORKSPACE-SLIDE-GNOME51 steps the running session's frozen clock through 31/62/125/188 ms and the settled 250 ms; positions and timing only, neither pixels nor the popup's fade.
A slow sideways swipe and a sideways flick are paired with GNOME 51 too (the two horizontal cases of `tests/gnome-reference/swipe-motion-reference.json`, shared with P-IN-02): G-SWIPE-GNOME51 replays them through the nested session's gesture handler and `a_swipe_matches_the_gnome_51_capture` through the trackers, requiring the held positions within 0.001 of a workspace, the same release target and the release duration within 1 ms, and in cargo the strip's offset within 1 px; the input is synthetic events, not a physical touchpad, and pixels are not compared.
The release's part-way positions are checked in cargo against GNOME's measured key-switch curve applied to the captured release target and duration, within 0.005 of a workspace; GNOME's release itself was not sampled part way, and `tests/gnome-reference/workspace-swipe.js` can record that directly as optional confirmation.
In scroll mode `org.tuna.shell.strip workspace-switch-animation` defaults to niri's spring (stiffness 1000; `workspace_switch_defaults_to_niris_spring`), and `easing` gives GNOME's 250 ms slide. With it set to `spring` or `off`, a vertical workspace swipe's release runs on that animation from the fingers' velocity (Reduced Motion crossfading in place and slow-down scaling), while `easing` and sideways swipes keep GNOME's 100–400 ms release (`G-SCROLL-SWIPE-SPRING`, `a_vertical_swipe_releases_on_the_switch_spring_with_finger_velocity`, `a_vertical_swipe_release_crossfades_under_reduced_motion_and_horizontal_keeps_gnome`).
Stepped at 60 Hz, scroll mode's Reduced Motion crossfade keeps asking for frames and gives the incoming workspace a new opacity on every one until it ends, 15 frames in 250 ms (30 slowed down twice), the slide's rate over its own time (`a_reduced_motion_crossfade_draws_a_new_frame_every_refresh`; #3540). So the lower frame count the #3540 audit read in a nested session was not a missed frame request, as far as this code path shows; it says nothing of the rate hardware reaches.
In a headless Runa session: the Activities pill follows the fingers between workspaces and the dot in between swells (S-RUNA-MOTION, `runa/motion`).
