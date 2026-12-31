# P-AN-01

**Behavior:** Motion preferences: animations off is instant, reduced motion keeps fades only, slow-down factor scales durations

**Status:** pass (nested)

**Owner:** GNOME 51 captures of the shell families and physical GPU/DRM hardware remain missing, so the row is nested only (tracked in [#497](https://github.com/tuna-os/tuna-desktop/issues/497), [#499](https://github.com/tuna-os/tuna-desktop/issues/499), [#500](https://github.com/tuna-os/tuna-desktop/issues/500) and [P-AN-09](P-AN-09.md)'s unmeasured scope for the shell families, and [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049) for physical hardware); the Reduced Motion workspace-switch difference is not a missing capture but a deliberate deviation recorded in P-AN-05

**Tests:**

- proof:G-ANIMATIONS-OFF
- proof:G-INTROSPECT-MOTION
- proof:G-ANIMATION-CLOCK
- proof:G-TRANSIENT-OFF
- proof:MP-INSTANT
- proof:MP-SLOWDOWN
- proof:V-MOTION-POLICY
- cargo:transient::tests::the_motion_policy_gates_fades_and_motion
- cargo:transient::tests::reduced_motion_keeps_only_the_fade
- proof:S-RUNA-MOTION

**Evidence:**

A shared full / fade-only / off policy with the slow-down factor drives shell and compositor animations, shell transients included (G-TRANSIENT-OFF), and a deterministic animation clock samples them at fixed delays (#523).
`scripts/tuna-gnome-reference --motion` (`tests/gnome-reference/motion.js`) now captures GNOME 51 itself at the same fixed delays by pausing every transition GNOME's windowManager.js eases and seeking it (Clutter `advance` + `new-frame`), so window families compare frame for frame (MP-*, `tests/gnome-reference/motion-reference.json`, gnome-shell/mutter 51.1, image 5f127cfe31a6);
reduced-motion and animations-off window families match.
GNOME inhibits animations without hardware rendering (main.js `_shouldEnableAnimations`);
the capture forces them as gnome-shell-test-tool does.
A session at `GNOME_SHELL_SLOWDOWN_FACTOR=2` shows the same GNOME values at twice every captured delay in all window families (MP-SLOWDOWN);
that expectation applies GNOME's `adjustAnimationTime` to the normal-speed capture, not a capture of a slowed GNOME session.
V-MOTION-POLICY (marlin-vm lifecycle) checks on the installed Marlin image that full, reduced and off apply live to a GTK window's minimize, read from compositor state, not pixels: full fades and moves it for the scaled duration, reduced fades it in place and restores it at once, off draws no frame, and full then animates again.
This row covers the motion policy itself (off is instant, reduced keeps fades, slow-down scales durations, changes apply live), paired with GNOME 51 for the window families ([#493](https://github.com/tuna-os/tuna-desktop/issues/493), epic [#492](https://github.com/tuna-os/tuna-desktop/issues/492))
In a headless Runa session: at eight times the usual duration the date menu and the overview come and go with no picture in between while animations are off, and the date menu moves again once they are on (S-RUNA-MOTION, `runa/motion`). Reduced motion is not tried there.
