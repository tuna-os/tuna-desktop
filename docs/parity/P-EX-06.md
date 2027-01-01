# P-EX-06

**Behavior:** Shake to find the pointer (Tuna extension beyond GNOME 51, opt-in; GNOME 51 has none, gnome-shell#4027 is a request only): a quick back-and-forth shake briefly enlarges the cursor; off reproduces GNOME 51

**Status:** partial

**Owner:** Not yet: a nested locked/confined-pointer gate and an installed DRM gate ([#1647](https://github.com/tuna-os/tuna-desktop/issues/1647))

**Tests:**

- proof:G-SHAKE-OFF
- proof:G-SHAKE-GROW
- proof:G-SHAKE-DRAG
- proof:G-SHAKE-REDUCED
- cargo:a_quick_back_and_forth_shake_triggers
- cargo:fast_straight_moves_and_slow_or_small_wiggles_do_not
- cargo:same_direction_motion_merges_into_one_stroke
- cargo:grows_holds_and_shrinks_like_kwin
- cargo:shaking_again_grows_further_up_to_the_cap
- cargo:drags_captures_and_reduced_motion
- cargo:shake_to_find_defaults_off_and_round_trips
- proof:S-RUNA-EFFECTS

**Evidence:**

`org.tuna.shell.pointer shake-to-find` reaches the compositor in `InputSettings.shake_to_find` (control 0.74);
KWin shakecursor's detector and defaults (1000 ms window, sensitivity 4, 100 px minimum diagonal, 3x then +1 per shake, 200 ms in-out cubic, 2 s hold) in `crates/compositor/src/shake.rs`, applied to the compositor-drawn cursor (`cursor.rs`);
suppressed while dragging, grabbed, locked/confined or captured, and on lock;
jumps under reduced motion ([shake-to-find.md](../shake-to-find.md))
In a headless Runa session: a shaken pointer grows, until the setting is off (S-RUNA-EFFECTS, `runa/effects`).
