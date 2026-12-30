# P-SY-17

**Behavior:** The session stays responsive under memory and CPU pressure: GNOME Shell runs in the user manager's `session.slice` (`org.gnome.Shell@wayland.service`), which uresourced protects for the active user and systemd-oomd kills from last, and each app it launches runs in its own `app-gnome-<id>-<pid>.scope`

**Status:** partial

**Owner:** Deviation: the compositor runs as a transient scope, not a `Type=notify` service unit started by a session target; the slice's protection comes from the image (uresourced)

**Tests:**

- cargo:a_display_manager_login_runs_in_logind_session_scope
- cargo:the_compositor_scope_sits_in_the_user_managers_session_slice
- cargo:the_scope_is_asked_for_with_its_pid_slice_and_oomd_preference
- cargo:only_tuna_session_slice_zero_keeps_loginds_scope
- cargo:the_leader_reports_how_the_compositor_ended
- cargo:app_scopes_are_named_as_gnome_shell_names_them
- cargo:only_a_shell_in_session_slice_moves_its_launches
- cargo:the_app_scope_holds_the_pid_in_app_slice
- cargo:a_gio_launch_reports_its_pid_in_platform_data
- proof:V-SESSION-SLICE

**Evidence:**

On himachal (2026-12-15) two cargo builds filled RAM and swap;
uresourced protected `user@1000.service` and its `session.slice`, but Tuna's compositor and shell ran in GDM's logind `session-2.scope`, unprotected, and the lock screen could not be unlocked.
`tuna-session` now stays in logind's scope as the leader, as gnome-session does, and runs the compositor in `tuna-session-<ID>-<PID>.scope` in `session.slice` (`ManagedOOMPreference=avoid`);
the shell moves each launch into an app scope ([session-operations.md](../session-operations.md#resource-protection)).
The marlin-vm lifecycle leg checks the layout after the GDM login (V-SESSION-SLICE).
`unlock_under_pressure` in [runa/vm/drive](../../runa/vm/drive) fills the memory and most of the swap of an installed system, keeps every processor busy, and unlocks Runa three times, each in at most 20 s of waiting; it does so with the session unprotected (the VM image runs no uresourced) and with the protection of Ohio's image.
Not yet: a session that always unlocks in time. Unprotected, 9 of 9 unlocks took 3 to 9 s, against about 2.5 s without pressure (runs 52682682380, 52687614156 and 52710710670).
Protected, 6 of 9 at the same load took 4 to 20 s and 3 failed (runs 52682682380 and 52692804281; none in the last run): once GDM took over 5 s to open the conversation, the compositor refused it, and the typed password was lost with it;
once GDM's worker had not answered the right password after 50 s, and it was reported as wrong; once the password question did not appear in 20 s, cause unknown.
PR #3856 lets the lock screen wait for a slow GDM; with it 65 of 71 protected unlocks at that load were in time (runs 52753453781 and 52762850677).
Two of the other six took 21 s, and in two the kernel held Runa for 7 s and for over 20 s because no memory was free (`throttle_direct_reclaim`), which the lock screen can't avoid.
GDM and its PAM worker run outside `session.slice`; protecting `gdm.service` too made no difference (15 of 16 with it and without).
Limiting the apps did not prove better than leaving them alone (runs 52772080836 and 52789751408, protected, with #3856): without a limit 30 of 30 unlocks were in time;
`MemoryHigh` on `app.slice` at 90 % was never reached and 12 of 14 were in time; at 80 % 15 of 16 were; an earlier start of the kernel's reclaim (`vm.watermark_scale_factor=200`) had 4 of 7, and 6 of 6 together with the 80 %.
