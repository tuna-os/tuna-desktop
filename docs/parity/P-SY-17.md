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
Not yet: a proof that the lock screen unlocks within a deadline under induced memory and CPU pressure
