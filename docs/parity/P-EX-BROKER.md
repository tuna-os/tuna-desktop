# P-EX-BROKER

**Behavior:** Tuna extension broker (addition beyond GNOME 51): keep extension processes alive across shell reconnects, restore contributions, route presses and menu choices, deliver notifications and notification actions, withhold capabilities the user revoked, follow extensions being enabled, disabled or updated at run time, restart extensions that fail to say Hello, ask for a resource-limited scope around each extension, and restart a crashed broker from a finite budget

**Status:** partial

**Owner:** The binary is a prototype and is not wired into `tuna-shell-gtk` or session supervision yet; owner: project ([ADR 0014](../adr/0014-extension-broker-process.md))

**Tests:**

- proof:G-EXTENSION-BROKER
- cargo:broker_keeps_extension_pid_across_shell_reconnect
- cargo:broker_restarts_an_extension_that_never_sends_hello
- cargo:broker_delivers_notifications_and_routes_their_actions
- cargo:an_idle_broker_sleeps_with_and_without_a_shell
- cargo:broker_notices_an_exit_that_leaves_the_socket_open
- cargo:a_burst_from_one_extension_keeps_the_shell_link_open
- cargo:full_extensions_leave_room_for_the_others
- cargo:a_disabled_extension_leaves_nothing_in_the_snapshot
- cargo:a_bad_manifest_does_not_stop_the_other_extensions
- cargo:broker_launches_nothing_until_told_what_is_revoked
- cargo:broker_withholds_revoked_capabilities_across_reconnects
- cargo:a_changed_revocation_relaunches_without_spending_the_restart_budget
- cargo:the_extension_set_changes_without_touching_the_others
- cargo:set_extensions_launches_nothing_before_the_revocations
- cargo:a_changed_manifest_relaunches_only_that_extension
- cargo:an_unreadable_manifest_leaves_its_extension_running
- cargo:the_reconnect_socket_needs_a_private_directory
- cargo:broker_scope_names_escape_the_extension_id
- cargo:only_a_broker_in_session_slice_places_extensions
- cargo:broker_scope_request_carries_the_pid_slice_and_limits
- cargo:broker_asks_for_a_scope_on_every_launch
- cargo:a_missing_scope_helper_leaves_the_extension_running
- cargo:a_broker_that_cannot_start_spends_the_budget
- cargo:a_crashing_broker_is_restarted_a_finite_number_of_times
- cargo:the_broker_and_shell_give_extensions_the_same_scope

**Evidence:**

The standalone `tuna-extension-broker` owns extension sessions.
Its first shell link is the socket inherited on stdin;
after a shell restart it accepts a new connection on the `TUNA_EXTENSION_BROKER_SOCKET` path and sends a full snapshot there first;
it launches nothing until the shell has sent the revoked capabilities;
the shell then sends the whole set of enabled extensions, and changes to it leave unchanged extensions running, as does a listed manifest that cannot be read, and a connected shell is told to drop an extension left out;
the socket must be in a real 0700 directory owned by the user or the broker exits;
`BrokerProcess` restarts a crashed broker three times in 60 s, then leaves it off, and the shell's view of the link then shows the extensions unavailable; no session starts it yet;
the GTK shell lane proves reconnect stability, extension-set changes, the private socket directory, revoked capabilities, Hello-timeout containment, notification/action routing, broker crash supervision and the resource-scope request on every launch (the request only: `drm-smoke` proves the enforced memory limit, D-EXTENSION-MEMORY in P-EX-13)
