# P-SY-18

**Behavior:** A DRM compositor recovers from a GPU reset without ending the session, preserving lock privacy and rebuilding its renderer

**Status:** partial

**Owner:** A `wl_shm` buffer already released to its client has no other copy, so recovery reads it again and asks the client to draw: until its next commit such a surface can show a frame the client was still drawing, or stay blank if the client has destroyed the buffer. X11 windows, cursors, drag icons and non-reactive popups cannot be asked and wait for their next change. The proof injects a status on a healthy context, so no GL call fails in it. Only real hardware reset injection (including amdgpu debugfs) remains unproven; the attended amdgpu run is tracked by #2295, with its [runbook](../hardware-qualification.md#gpu-reset-recovery-amdgpu).

**Tests:**

- proof:D-GPU-RESET
- proof:D-GPU-RESET-LOCK
- cargo:gpu_reset::tests::robust_reset_triggers_exactly_one_recovery
- cargo:gpu_reset::tests::non_robust_context_never_probes
- cargo:gpu_reset::tests::recovery_first_frame_stays_lock_only
- cargo:gpu_reset::tests::a_generic_render_error_with_a_reset_status_recovers
- cargo:a_kms_reset_retires_the_flips_submitted_before_it
- cargo:no_ghost_or_cached_element_survives_a_renderer_replacement
- cargo:a_released_buffer_is_read_again_after_a_reset_and_its_client_asked_to_draw
- cargo:a_released_and_destroyed_buffer_is_not_read_after_a_reset
- cargo:a_torn_read_after_a_reset_lasts_until_the_next_commit

**Evidence:**

The vkms/llvmpipe proof injects one reset status, checks the recovery log, compositor liveness and post-recovery client presentations.
D-GPU-RESET-LOCK repeats the reset in a locked session over a fullscreen window of a known colour: the session stays locked, scanout frames sampled with kmsgrab after the recovery never have that colour at the centre (it is seen there before the lock), and the lock screen is drawn again.
It samples frames, so the first frame being lock-only rests on the unit test.
Recovery preserves the lock state and invalidates renderer-owned surface textures and offscreen caches.
Any failed render or buffer swap asks a robust context for its reset status.
With recovery merged and no reset injected, the [paired GNOME 51 performance run on main](https://github.com/tuna-os/tuna-desktop/actions/runs/51415481472) of 2026-12-23 completed its budget check successfully.
That run compares Tuna with GNOME 51 against the budgets in `docs/perf/budgets.json`; it is not a before/after measurement of the reset-status query alone.
