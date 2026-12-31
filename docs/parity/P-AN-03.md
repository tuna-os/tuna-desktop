# P-AN-03

**Behavior:** Minimize and unminimize toward the dash icon (400 ms)

**Status:** pass (nested)

**Owner:** native GPU/DRM, multiple outputs and fractional scale, an X11 pairing against GNOME's own capture, and installed-image pixels (V-MINIMIZE-ANIMATION reads compositor state) remain missing, so the row is nested only (tracked in [#1072](https://github.com/tuna-os/tuna-desktop/issues/1072) for installed-image evidence and [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049) for physical hardware)

**Tests:**

- proof:MP-MINIMIZE
- proof:MP-INSTANT
- proof:X11-ICONIC
- proof:X11-ICON-COUNT
- proof:X11-MINIMIZE-FRAME
- proof:X11-RESTORE
- proof:X11-ICON-REMOVED
- cargo:minimize_400ms_expo_moves_scales_and_fades
- cargo:unminimize_motion_stays_opaque_and_restores_geometry
- cargo:icon_target_geometry_and_rtl_fallback_use_global_logical_monitor_bounds
- cargo:hidden_dash_icons_fall_back_to_the_gnome_leading_corner
- cargo:x11_icon_geometry_wins_like_mutter_get_icon_geometry
- cargo:off_is_immediate_and_slowdown_scales_duration
- cargo:reduced_and_monitor_sized_minimize_fades_and_restore_shows_at_once
- cargo:clutter_guint_opacity_truncates_quarter_expo_samples
- cargo:live_minimize_frame_uses_latest_buffer_geometry_and_owns_no_snapshot
- cargo:dash_icon_targets_ignore_unknown_windows_and_retire_destroyed_window_targets
- cargo:dash_icon_targets_roundtrip_and_reject_oversize_invalid_bounds
- cargo:minimized_parent_hides_transients_and_child_activation_restores_ancestors
- cargo:restoring_parent_preserves_independent_child_minimize
- proof:V-MINIMIZE-ANIMATION
- proof:S-RUNA-MOTION

**Evidence:**

Minimize and restore use GNOME Shell 51's 400 ms ease-out-expo;
restore stays opaque, Off is instant and the slow-down factor scales the duration (`crates/compositor/src/minimize.rs`, `window_lifecycle.rs`).
GNOME 51 minimizes toward `meta_window_get_icon_geometry` or the monitor's leading corner at scale 0 (windowManager.js:1183-1201, restore 1253-1270).
Mutter fills icon geometry only from X11 `_NET_WM_ICON_GEOMETRY` (src/x11/window-props.c:295 `reload_icon_geometry`);
Tuna reads it the same way (the vendored Smithay's `X11Surface::icon_geometry`: four CARDINALs set it, another count keeps the previous value, deletion unsets it) and an X11 window minimizes and restores toward it, and ICCCM `WM_CHANGE_STATE` IconicState minimizes as in Mutter (`scripts/tuna-x11-icon-geometry-proof`, XWayland GTK3 client, X11-*).
Wayland windows go to the corner, as GNOME Shell never sets icon geometry there;
the GTK dash's published icon bounds count only while the dash is on screen.
Reduced-motion and monitor-sized restores show at once: GNOME eases their fade on a still-hidden actor (windowManager.js:1243-1251), which Clutter skips.
Paired with GNOME 51 at 0/25/50/100/200/400 ms (MP-MINIMIZE, MP-INSTANT);
attached dialogs hide and restore with their parent while keeping their own minimize flag (`transient_family.rs`);
the native pixel proof (`scripts/tuna-minimize-ci-proof`, LTR and RTL) runs in CI ([qualification](../window-minimize-qualification.md));
on the installed Marlin image (V-MINIMIZE-ANIMATION, marlin-vm lifecycle) a GTK window's Super+H with the dash hidden runs the minimize over observed frames with a partial fade to the leading corner, not the dash icon published earlier, and its own minimize request with the overview open (its dash on screen) minimizes it at once with no frame drawn, as GNOME 51 animates nothing while the overview is open (windowManager.js 51.1 `_shouldAnimate()`);
Alt+Tab and its overview preview restore it over observed frames to its rectangle, read from compositor state
In a headless Runa session: a minimized window is seen on its way, and goes to the corner of the screen as in GNOME, not to its own icon (S-RUNA-MOTION, `runa/motion`).
