# P-AN-02

**Behavior:** Window open and close animations (150 ms map/destroy, 100 ms attached dialogs)

**Status:** partial

**Owner:** —

**Tests:**

- proof:MP-OPEN-CLOSE
- proof:MP-DIALOG-DIM
- proof:WL-NORMAL-MAP
- proof:WL-DIALOG
- proof:WL-DESTROY
- proof:WL-CAPTURE-GONE
- proof:WL-REDUCED
- proof:WL-OFF
- proof:WL-INTERRUPTED
- proof:WL-X11-MAP
- proof:WL-X11-DIALOG
- proof:WL-X11-DESTROY
- proof:WL-X11-REDUCED
- proof:WL-X11-OFF
- cargo:gnome51_normal_map_pivot_and_exponential_curve
- cargo:map_pivot_is_the_buffer_bottom_like_gnome
- cargo:destroy_and_attached_dialog_follow_quad
- cargo:reduced_motion_and_slowdown
- cargo:animations_off_land_without_scale_or_fade
- cargo:keyboard_workspace_slide_suppresses_lifecycle_and_resume_does_not_replay_map
- cargo:interrupted_map_and_size_change_close_skip_raw_snapshot
- cargo:expired_ghosts_release_budget_before_new_close
- cargo:destroy_effects_are_admitted_up_to_32_and_refused_past_it
- cargo:destroy_effects_are_admitted_up_to_64_mib_and_refused_past_it
- cargo:admission_resumes_once_expired_ghosts_are_released

**Evidence:**

Native map/destroy rendering with bounded retained textures;
slides and interrupted map/resize close suppress effects.
Paired with GNOME 51 at 0/10/25/50/75/150 ms (map), 0/25/50/75/150 ms (destroy) and the attached-dialog delays, full and reduced motion, on drawn geometry, Clutter byte opacity and pixel-measured body opacity (MP-OPEN-CLOSE, MP-DIALOG-DIM);
the map pivots on, and the close retains, the whole buffer rect, shadows included, as GNOME's actor does (windowManager.js:1514, `meta_window_get_buffer_rect`).
`scripts/tuna-window-lifecycle-proof` runs in CI with a CSD GTK client and checks the retained close frame pixel-for-pixel up to its right and bottom edges after the client exits (WL-*).
A screenshot or the screenshot UI's frozen screen taken during a close effect leaves the closed window out (`Ghosts::Omitted`; WL-CAPTURE-GONE calls Screenshot from inside the installed portal backend while the retained frame is on screen), while screen casts keep showing it.
The same script then runs a second compositor with XWayland on and an undecorated GTK3 X11 window with a modal transient dialog: map and close at start, half-way and settled on the frozen clock, the retained frame on screen and then gone, under full and Reduced Motion and with animations off (WL-X11-*; not paired with a GNOME capture).
Unit tests hold the admission rule at its limits: the 32nd effect and the last byte of 64 MiB are admitted, one past either is refused, and releasing expired effects admits again.
Native GPU and popup geometry remain unqualified ([#494](https://github.com/tuna-os/tuna-desktop/issues/494));
see [implementation scope](../window-lifecycle.md).
