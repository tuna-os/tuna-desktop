# P-SY-01

**Behavior:** Session starts from the display manager (GDM login on the installed image)

**Status:** pass

**Owner:** VM only (virtio-gpu). Physical-hardware login moves to [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049); the display-manager path is re-scoped to the Tuna greeter on GDM's daemon ([#1164](https://github.com/tuna-os/tuna-desktop/issues/1164))

**Tests:**

- proof:D-OUTPUT
- proof:D-IDLE
- proof:D-IDLE-WAKEUPS
- proof:D-SMALL-DAMAGE
- proof:D-FRAMES
- cargo:recycled_buffer_repaints_damage_from_intervening_frames
- cargo:timing_only_frame_and_removed_elements_keep_correct_damage
- cargo:global_drawing_pass_order_and_opacity_changes_reset_buffer_history
- proof:D-SHELL
- proof:D-SCANOUT-MAPPED
- cargo:only_software_gl_keeps_scanout_buffers_mapped
- proof:V-DRM
- proof:V-SHELL
- proof:V-PANEL
- cargo:pam_unlock_accepts_the_right_password_and_nothing_else
- proof:D-ENDURANCE
- proof:D-NOPANIC
- proof:V-DISPLAY-MANAGER
- proof:V-GREETER-LIST
- proof:V-GDM-FALLBACK
- proof:V-GDM-LOGIN
- proof:V-NOPANIC
- proof:V-LIFECYCLE-OWNER
- proof:V-VT
- proof:V-VT-KEYS
- cargo:ctrl_alt_function_key_switches_and_swallows_its_release
- cargo:a_pause_drops_the_modifiers_released_on_the_other_vt
- cargo:repeated_round_trips_never_latch_the_chord
- proof:V-SUSPEND
- proof:V-SUSPEND-GPU-PM
- proof:V-SUSPEND-GPU-UPLOAD
- proof:V-SLEEP-CLIENT-REPAINT
- proof:V-SHELL-FAIL-CLOSED
- proof:V-LOGOUT
- proof:V-LIFECYCLE
- cargo:client_listener::tests::sessions_take_the_first_free_wayland_n
- cargo:client_listener::tests::a_held_lock_is_taken_and_a_lower_free_name_is_not
- cargo:client_listener::tests::a_crashed_sessions_stale_lock_and_socket_are_reused
- cargo:compositors_without_socket_take_wayland_0_then_wayland_1
- proof:V-WAYLAND-0
- proof:V-RUNA-LOGIN
- proof:V-RUNA-LOGOUT
- proof:S-RUNA-FALLBACK

**Evidence:**

DRM/KMS on vkms in CI (`scripts/tuna-drm-smoke`), with retained idle before/after frame-counter snapshots (at most one new submission in three seconds), bounded initial submissions over the longer idle window, an idle wakeup budget for the session with the GTK shell (after a 90 s settle, `tuna-compositor` and `tuna-shell-gtk`, every thread, each under 1 wakeup/s over 60 s; D-IDLE-WAKEUPS, `scripts/tuna-idle-wakeups-proof`, #1542), a window damaging 16x16 px ten times a second that costs at most one new submission per commit and, by the `TUNA_REDRAW_STATS` lines, makes no other surface commit, with its CPU time per frame kept and not budgeted (D-SMALL-DAMAGE), 240 real changing-client presentations at both default and 200% scale carrying ordered vsync/hardware-completion feedback, and a 16-second endurance run without a panic;
on software GL (llvmpipe, as on vkms) the scanout buffers stay mapped between frames so Mesa's kms_swrast does not map and fault them in again every frame (D-SCANOUT-MAPPED, #503);
the `marlin-vm` lifecycle leg builds the Marlin image from source, gives it tunaOS's tuna-flavor GDM login path (greeter theme overlay, `FallbackSession=tuna`, every other session hidden; `packaging/marlin/vm-lane/tunaos/`), installs it with bootc and boots it five times in QEMU/KVM, where the lane types the fixture password into stock GDM's user list and GDM starts the Tuna Desktop DRM/KMS session as a non-root `gdm-password` logind session with the GTK shell and black panel (V-GREETER-LIST, V-GDM-FALLBACK, V-GDM-LOGIN on all five boots of CI run 40977772289, PR #858; `scripts/tuna-vm-lane`, `docs/vm-lifecycle.md`);
in that run the session also survives a VT switch, real S3 suspend/resume and a supervised shell replacement, and the product's Log Out returns to the GDM greeter;
Ctrl+Alt+F<n> by keyboard switches away through the compositor's own binding and back from the other VT three times, with the logind session inactive away and active back, no modifier left armed, the same processes and a client that repaints (V-VT-KEYS, #1417), and works on the lock screen, which stays locked (V-VT-KEYS-LOCKED);
the published-image nightly runs the same GDM login code against `marlin:tuna` (`docs/marlin-tuna-nightly.md`) and passed with tuna-desktop 1.0.0beta.1-1 after tunaOS#4055 (runs 40967204592 on marlin@sha256:6b9b3413, 40977772364 on marlin@sha256:ae6363c1);
its sixth pristine boot now runs a bounded 3000 s soak with the native frame workload and publishes a memory and frame-pacing report (nightly-only V-SOAK, `docs/soak.md`; run 41080213387 on marlin@sha256:ae6363c1: 51 samples, session PSS 548.6 MiB after warmup and 549.4 MiB at the end, fds and processes flat, 224951 frames at a 13.33 ms p99 interval), which is not the 24-hour soak (#203).
Owner decision 2026-11-20 ([#584](https://github.com/tuna-os/tuna-desktop/issues/584#issuecomment-7044259982)): this installed-image GDM login (V-GDM-LOGIN on `marlin-vm` and the published-image nightly) is the v1 evidence;
v1 does not need a physical-hardware login;
as GNOME's, the login session listens on `wayland-0` (the first free `wayland-N`, as Mutter's `wl_display_add_socket_auto` picks it), so libwayland clients with no `WAYLAND_DISPLAY` reach it, and its shell is handed `WAYLAND_DISPLAY=wayland-0` (V-WAYLAND-0 on the source-built `marlin-vm` lane);
before this the socket was `tuna-nested-<pid>` and projectbluefin/testsuite waiting on `/run/user/<uid>/wayland-0` failed (tuna-os/ohio run 49822005881)
On the installed Marlin image: GDM starts Runa, the default shell, in the package's own session, and does so again after a log out (V-RUNA-LOGIN, V-RUNA-LOGOUT, `runa/vm/drive`).
In a headless Runa session: `tuna-session` starts Runa by default, and the GTK shell where there is no Vulkan driver (S-RUNA-FALLBACK, `runa/fallback`).
