# P-EX-BROKER

**Behavior:** Tuna extension broker (addition beyond GNOME 51): keep extension processes alive across shell reconnects, restore contributions, route presses and menu choices, deliver notifications and notification actions, withhold capabilities the user revoked, follow extensions being enabled, disabled or updated at run time, restart extensions that fail to say Hello, restart one extension when the user asks, restart a running extension when its executable is replaced, report an extension whose restart budget is spent as failed with its reason and post one "was turned off" notice for it, show the sandbox status of each extension, carry overview searches and their answers behind the same prefix and grant checks, leave extensions under development (`tuna-extensions dev`) to the shell, ask for a resource-limited scope around each extension, and restart a crashed broker from a finite budget

**Status:** partial

**Owner:** An opt-in prototype (`TUNA_EXTENSION_BROKER=1`), off by default; the shell itself runs development extensions, which end with it; owner: project ([ADR 0014](../adr/0014-extension-broker-process.md))

**Tests:**

- proof:G-EXTENSION-BROKER
- proof:G-EXTENSION-BROKER-SHELL
- cargo:extension_broker_is_off_without_the_switch_and_for_the_greeter
- cargo:extension_broker_gets_a_private_directory_named_after_the_display
- cargo:extension_broker_refuses_a_directory_that_is_not_private
- cargo:extension_broker_resolves_beside_the_compositor_then_on_path
- cargo:a_broker_does_not_outlive_a_killed_owner
- cargo:a_broker_whose_owner_is_already_gone_exits
- cargo:a_crashed_extension_broker_says_when_it_restarts
- cargo:shell_never_inherits_an_outer_extension_broker_socket
- cargo:remote_draws_only_what_changed
- cargo:remote_grace_makes_contributions_insensitive_until_the_snapshot
- cargo:remote_draws_nothing_once_the_budget_is_spent
- cargo:remote_leaves_out_quarantined_extensions
- cargo:remote_never_draws_a_quarantined_extensions_last_data
- cargo:remote_sends_revocations_before_extensions_on_each_connection
- cargo:follow_broker_takes_states_from_the_link
- cargo:a_development_extension_is_not_the_brokers
- cargo:remote_starts_are_counted_with_the_shells_own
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
- cargo:a_manual_restart_replaces_only_that_extension
- cargo:a_manual_restart_waits_for_the_revocations
- cargo:a_replaced_executable_relaunches_only_its_extension
- cargo:a_replaced_executable_leaves_the_restart_budget_as_it_is
- cargo:only_an_executable_file_is_an_image_and_a_new_file_is_a_new_one
- cargo:check_executable_round_trips_and_is_not_routed
- cargo:remote_checks_only_brokered_executables_and_only_on_connecting
- cargo:a_spent_budget_is_reported_with_its_reason_until_a_manual_restart
- cargo:a_failed_extension_keeps_its_reason_until_it_starts_again
- cargo:a_failure_is_announced_until_a_frame_about_it_is_queued
- cargo:a_dropped_failure_is_announced_by_the_next_snapshot
- cargo:remote_posts_one_notice_for_each_announced_failure
- cargo:remote_posts_a_snapshots_notice_once_it_is_complete
- cargo:remote_posts_no_notice_for_a_quarantined_or_disabled_extension
- cargo:remote_posts_no_notice_when_the_broker_is_unavailable
- cargo:the_sandbox_status_is_reported_at_launch_and_after_a_reconnect
- cargo:the_sandbox_status_lasts_as_long_as_the_process
- cargo:frames_without_the_sandbox_or_announce_fields_still_parse
- cargo:a_search_crosses_the_link_and_its_row_reports_back
- cargo:a_search_answer_carries_the_shells_serial
- cargo:a_search_ends_with_its_text_its_session_and_its_shell
- cargo:search_messages_round_trip
- cargo:a_shell_that_is_behind_goes_without_search_answers
- cargo:remote_sends_a_search_only_to_the_extensions_it_addresses
- cargo:remote_drops_a_search_with_its_extension_or_its_link
- cargo:remote_asks_no_disabled_revoked_or_quarantined_extension
- cargo:headless_host_renders_updates_and_stays_bounded_under_a_hostile_sequence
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
Restart in the Extensions window or a notice reaches the broker, which replaces that one process with a fresh restart budget, and an extension held back after a shell crash is listed again so that it starts;
the shell watches the executables of the extensions it lists and asks the broker about one that changed, and about all of them on each connection; the broker restarts a running extension whose file is not the one it launched, without charging or resetting its restart budget, and leaves it running while the file is missing or not executable;
an extension whose budget is spent is reported as failed with its reason, in later snapshots too, until it is restarted;
the shell posts the "was turned off" notice once for each such failure, also for one that happened while no shell was connected, but not for an extension it holds back or when the broker itself is unavailable;
the broker reports the sandbox status each extension was launched with, and the Extensions window shows it;
the shell sends a search only to the extensions it addresses, the broker's session checks the prefix and the grant again, and an answer or a chosen row counts only for the newest search; search rows go at once with the extension or the link, and are not kept through the grace period;
an extension under development is run by the shell and never listed to the broker: presses, searches, Restart and rebuilds stay in the shell, a lost broker leaves it running, and its process, items and executable watch go when the command ends;
the socket must be in a real 0700 directory owned by the user or the broker exits;
`BrokerProcess` restarts a crashed broker three times in 4 minutes, then leaves it off, and the shell's view of the link then shows the extensions unavailable;
with `TUNA_EXTENSION_BROKER=1` the compositor runs the broker beside the shell, and G-EXTENSION-BROKER-SHELL kills the real shell: the broker and extension PIDs stay, the restarted shell draws the contribution as it was, lists the same sandbox status and a press reaches the same process, then Restart and a replaced executable each replace only the extension process, and a search extension is sent nothing without its prefix, lists its row with it and hears the row chosen, and `tuna-extensions dev` runs its extension as the shell's child, streams its stderr, runs a rebuild and removes it on exit while the broker PID stays;
the GTK shell lane proves reconnect stability, extension-set changes, manual restarts, replaced executables, failure reports and their announcements, the sandbox status, searches, the private socket directory, revoked capabilities, Hello-timeout containment, notification/action routing, broker crash supervision and the resource-scope request on every launch (the request only: `drm-smoke` proves the enforced memory limit, D-EXTENSION-MEMORY in P-EX-13)
