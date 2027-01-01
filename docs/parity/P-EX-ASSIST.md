# P-EX-ASSIST

**Behavior:** Attended remote help with a one-time invitation (Tuna addition beyond GNOME 51, which has Remote Desktop but no invitation): a short code lets one chosen helper, once, ask to help

**Status:** partial

**Owner:** Deliberate addition; GNOME 51 behavior is unchanged. Owner: services; tracked in [#1825](https://github.com/tuna-os/tuna-desktop/issues/1825)

**Tests:**

- proof:G-ASSIST-CLAIM
- proof:G-ASSIST-EXPIRY
- proof:G-ASSIST-GUESS-LIMIT
- proof:G-ASSIST-PAIR
- proof:G-ASSIST-TAMPER
- proof:G-ASSIST-CPACE
- proof:G-ASSIST-LAN-PAIR
- proof:G-ASSIST-LAN-WRONG-CODE
- proof:G-ASSIST-LAN-EARLY-DATA
- proof:G-ASSIST-LAN-LIMITS
- proof:G-ASSIST-LAN-KEYS
- proof:G-ASSIST-LAN-FILTER
- proof:G-ASSIST-LAN-ANNOUNCE
- proof:G-ASSIST-LAN-DISCOVERY
- proof:G-ASSIST-SESSION
- proof:G-ASSIST-FRAMES
- proof:G-ASSIST-FRAMES-HANDOFF
- proof:G-ASSIST-CONTROL-WIRE
- proof:G-ASSIST-CONTROL-SERVICE
- proof:G-ASSIST-CONTROL-CONSENT
- proof:G-ASSIST-CONTROL
- proof:G-ASSIST-CONTROL-HOST-APP
- proof:G-ASSIST-CONTROL-HELPER-INPUT
- proof:G-ASSIST-CONTROL-VIEWER-LOGIC
- proof:G-ASSIST-CONTROL-VIEWER
- proof:G-ASSIST-ENCODE
- proof:G-ASSIST-DECODE
- proof:G-ASSIST-SERVICE
- proof:G-ASSIST-SERVICE-HELPER
- proof:G-ASSIST-SERVICE-SESSION
- proof:G-ASSIST-HOST-APP-LOGIC
- proof:G-ASSIST-HOST-APP
- proof:G-ASSIST-VIEWER-LOGIC
- proof:G-ASSIST-VIEWER
- proof:G-ASSIST-CONSENT
- proof:G-ASSIST-VIEW
- proof:G-ASSIST-NET-PAIR
- proof:G-ASSIST-NET-SESSION
- proof:G-ASSIST-NET-WRONG-CODE
- proof:G-ASSIST-NET-NO-EGRESS
- proof:G-ASSIST-NET-RECORDS
- proof:G-ASSIST-NET-STOPPED
- proof:G-ASSIST-NET-QUERIES
- proof:G-ASSIST-NET-HOSTILE-HELPER
- proof:G-ASSIST-NET-HOSTILE-HOST
- proof:G-ASSIST-APPS-JOINED
- proof:G-ASSIST-INTERNET-TICKET
- proof:G-ASSIST-INTERNET-PATH
- proof:G-ASSIST-INTERNET-NAT
- cargo:a_pairing_and_session_run_through_the_relay_alone_after_a_wrong_code
- cargo:a_relay_certificate_from_an_untrusted_root_is_refused
- cargo:an_unset_relay_is_an_error_and_binds_nothing
- cargo:an_internet_endpoint_listens_on_the_default_route
- cargo:an_internet_pairing_logs_neither_the_token_nor_the_code
- cargo:an_internet_invitation_round_trips_as_one_pasteable_string
- cargo:a_malformed_internet_invitation_is_refused
- cargo:an_internet_invitation_with_an_invalid_key_is_refused
- cargo:the_code_is_not_in_invitation_debug_output_or_errors
- cargo:an_unset_relay_means_lan_only
- cargo:an_https_relay_is_taken_with_or_without_a_token
- cargo:every_other_relay_url_is_refused
- cargo:the_access_token_is_not_in_relay_debug_output_or_errors
- cargo:reading_a_relay_setting_logs_no_secret
- cargo:an_access_token_that_could_not_be_sent_is_refused
- proof:G-ASSIST-INSTALL
- proof:G-ASSIST-INSTALLED-SIGN
- proof:G-IDENTITY-ASSIST-SIGN
- proof:G-IDENTITY-ASSIST-REFUSED
- cargo:the_assist_signed_bytes_match_the_pairing_library
- cargo:a_pairing_signature_is_no_binding_or_operation_signature
- cargo:bad_pairing_fields_are_refused
- cargo:only_the_unwritable_executable_of_the_required_owner_is_admitted
- cargo:another_file_named_by_the_admitted_path_is_refused
- cargo:the_shipped_policy_is_the_root_owned_installed_assist_service
- cargo:no_pairing_is_signed_while_the_key_awaits_a_restore_or_cannot_be_read
- cargo:the_identity_service_signs_a_pairing_for_the_admitted_assist_service
- cargo:the_built_daemon_refuses_to_sign_a_pairing_for_another_executable
- cargo:no_pairing_is_signed_without_a_bound_identity
- cargo:a_hosts_frame_arrives_intact_beside_the_control_messages
- cargo:a_frame_over_the_limit_is_not_queued
- cargo:the_helper_receives_a_frame_of_the_limit_and_an_over_long_one_ends_it
- cargo:a_stalled_receiver_does_not_grow_the_queue
- cargo:a_link_that_stops_answering_holds_up_the_source_at_the_send_window
- cargo:no_ending_drains_the_frame_stream
- cargo:a_side_that_stops_resets_the_frame_stream_before_it_says_so
- cargo:no_frame_arrives_after_any_ending
- cargo:a_hosts_session_takes_no_frame_stream
- cargo:no_frame_stream_opens_before_the_path_check_has_passed
- cargo:a_frame_crosses_a_paired_session_intact
- cargo:an_encoded_frame_arrives_and_decodes_to_the_picture
- cargo:a_stalled_receiver_drops_raw_frames_and_the_stream_still_decodes
- cargo:a_frame_over_the_limit_is_not_sent_and_a_keyframe_follows
- cargo:every_session_ending_sets_the_pipeline_to_null_and_no_frame_follows
- cargo:stopping_or_dropping_the_encoder_sets_the_pipeline_to_null
- cargo:a_source_over_7680_by_4320_is_refused
- cargo:a_missing_element_or_a_failing_pipeline_is_an_error
- cargo:an_invitation_code_is_ten_crockford_characters_in_two_groups
- cargo:every_invitation_code_character_is_equally_likely
- cargo:two_invitation_codes_differ
- cargo:a_typed_invitation_code_is_normalised
- cargo:a_malformed_invitation_code_is_refused
- cargo:an_invitation_code_is_not_in_debug_output_or_errors
- cargo:an_invitation_identifier_is_random_and_not_the_code
- cargo:an_invitation_code_works_once_even_for_the_same_helper
- cargo:a_second_helper_key_cannot_take_over_an_invitation
- cargo:an_invitation_expires_exactly_at_its_lifetime
- cargo:a_claimed_invitation_outlives_the_wait_for_a_helper
- cargo:a_cancelled_invitation_is_over_before_and_after_a_claim
- cargo:cancelling_an_ended_invitation_keeps_the_reason
- cargo:the_fifth_failed_attempt_ends_an_invitation
- cargo:a_dropped_attempt_counts_as_a_failed_one
- cargo:a_reused_helper_nonce_is_refused_without_spending_an_attempt
- cargo:at_most_two_attempts_run_at_once
- cargo:five_spent_attempts_wait_for_the_pending_one
- cargo:an_attempt_of_another_invitation_is_refused
- cargo:a_host_cannot_claim_its_own_invitation
- cargo:an_invitation_never_prints_its_code
- cargo:a_pairing_gives_each_side_the_others_identity_key
- cargo:a_wrong_code_fails_at_key_confirmation_and_spends_an_attempt
- cargo:a_false_host_without_the_code_is_refused_by_the_helper
- cargo:a_reflected_share_is_refused_by_both_sides
- cargo:a_confirmation_tag_sent_back_to_its_sender_is_refused
- cargo:a_reflected_endpoint_key_is_refused_before_anything_is_spent
- cargo:a_reflected_identity_key_is_refused_by_both_sides
- cargo:different_endpoint_keys_on_the_two_sides_never_pair
- cargo:a_swapped_identity_key_is_refused_by_both_sides
- cargo:a_change_to_any_byte_of_any_message_is_refused
- cargo:a_changed_nonce_is_caught_by_key_confirmation
- cargo:an_invalid_or_identity_share_is_refused_and_spends_the_attempt
- cargo:a_replayed_message_is_refused
- cargo:a_reused_helper_nonce_is_refused_even_with_a_new_share
- cargo:each_run_of_an_invitation_has_its_own_session_identifier
- cargo:a_run_dropped_at_any_step_spends_its_attempt
- cargo:a_third_pairing_at_once_is_refused_without_spending_an_attempt
- cargo:the_last_pending_pairing_can_still_claim_after_five_attempts
- cargo:the_first_of_two_pairings_to_finish_claims_the_invitation
- cargo:an_invitation_that_ends_during_a_run_stops_it_at_every_step
- cargo:a_run_is_refused_ten_seconds_after_it_began_at_every_step
- cargo:a_weak_identity_key_is_refused_by_both_sides
- cargo:a_signature_that_is_not_our_own_is_never_sent
- cargo:a_run_cannot_go_on_with_another_invitation
- cargo:an_oversized_or_truncated_message_is_refused_at_every_step
- cargo:an_unknown_version_or_invitation_spends_no_attempt
- cargo:the_peer_gets_the_same_refusal_for_every_cause
- cargo:no_secret_is_in_debug_output_or_errors
- cargo:a_failed_random_source_is_an_error_and_never_a_weaker_one
- cargo:the_handshake_hash_and_confirmation_tags_match_fixed_values
- cargo:the_signed_bytes_match_fixed_values
- cargo:two_endpoints_pair_and_each_gets_the_others_identity_key
- cargo:a_wrong_code_does_not_pair_and_spends_an_attempt
- cargo:each_run_has_a_new_helper_endpoint_key_and_each_invitation_a_new_host_key
- cargo:message_one_sent_as_early_data_is_not_read
- cargo:an_oversized_message_is_refused_before_it_is_read
- cargo:connections_that_send_nothing_are_capped_and_time_out
- cargo:a_stalled_run_times_out
- cargo:the_third_concurrent_run_is_refused
- cargo:a_refused_connection_keeps_its_place_while_the_refusal_is_delivered
- cargo:a_helper_that_loses_gets_the_refusal
- cargo:relay_urls_and_addresses_outside_the_local_subnets_are_dropped
- cargo:an_empty_or_boundless_subnet_admits_nothing
- cargo:the_hosts_and_their_addresses_are_capped
- cargo:a_host_with_no_local_address_is_not_listed
- cargo:the_label_comes_from_the_invitation_and_the_endpoint_key
- cargo:one_identifier_with_two_endpoint_keys_is_warned_about_and_not_chosen
- cargo:a_full_list_still_warns_about_a_second_endpoint_key
- cargo:a_discovery_event_lists_updates_and_removes_a_host
- cargo:malformed_or_over_long_user_data_is_not_listed
- cargo:a_copied_identifier_stays_warned_about_while_a_copy_is_announced
- cargo:a_host_heard_beyond_the_cap_still_counts_and_moves_up
- cargo:the_invitation_identifier_is_announced_as_hex_and_read_strictly
- cargo:both_sides_use_our_service_name_and_only_the_host_advertises
- cargo:an_announcement_holds_the_identifier_and_addresses_and_ends_when_dropped
- cargo:announcing_stops_when_the_invitation_is_claimed
- cargo:announcing_stops_when_the_attempts_are_spent
- cargo:announcing_stops_when_the_invitation_expires
- cargo:a_cancelled_invitation_is_never_announced
- cargo:announcing_stops_when_the_host_is_dropped
- cargo:a_claimed_invitation_is_unannounced_before_a_stalled_loser_is_given_up
- cargo:announcing_stops_on_expiry_while_a_connection_lives_on
- cargo:a_helper_pairs_and_only_the_caller_is_told_who
- cargo:an_unverified_matrix_id_is_not_reported
- cargo:start_without_an_account_fails_and_announces_nothing
- cargo:start_without_a_local_address_fails_and_announces_nothing
- cargo:a_second_invitation_is_refused_while_one_waits
- cargo:another_connection_cannot_cancel_or_read_the_invitation
- cargo:a_caller_that_leaves_the_bus_ends_its_invitation
- cargo:the_service_stopping_ends_the_invitation
- cargo:a_signing_failure_claims_nothing
- cargo:a_helper_pairs_with_the_host_the_person_chose
- cargo:a_wrong_code_fails_after_exactly_one_run
- cargo:an_unknown_id_or_a_malformed_code_starts_no_run
- cargo:another_connection_cannot_browse_list_or_pair
- cargo:a_caller_that_leaves_the_bus_ends_browsing
- cargo:the_service_stopping_ends_browsing
- cargo:a_contested_host_is_reported_as_contested
- cargo:one_pairing_runs_at_a_time_and_stopping_ends_it
- cargo:browsing_without_an_account_or_a_local_network_is_refused
- cargo:only_connected_broadcast_interfaces_that_are_no_tunnel_are_listened_on
- cargo:only_local_network_addresses_are_listened_on
- cargo:a_caller_that_leaves_the_bus_ends_its_pairing
- cargo:the_service_stopping_ends_its_pairing
- cargo:stopping_while_the_host_signs_still_reports_the_pairing
- cargo:stopping_after_the_claim_still_reports_the_pairing
- cargo:the_service_stopping_waits_for_a_run_the_host_may_claim
- cargo:cancelling_refuses_a_helper_in_a_run
- cargo:a_caller_that_leaves_refuses_a_helper_in_a_run
- cargo:the_service_stopping_refuses_a_helper_in_a_run
- cargo:cancelling_after_a_claim_keeps_the_pairing
- cargo:a_helper_listens_on_every_subnet_it_shares_with_the_host_and_nowhere_else
- cargo:a_helper_pairs_when_one_of_two_shared_addresses_does_not_answer
- cargo:an_endpoint_on_subnets_listens_on_their_addresses_and_nowhere_else
- cargo:every_interface_gets_a_place_before_any_gets_a_second
- cargo:places_left_over_go_to_ipv4_first
- cargo:the_portal_is_not_asked_without_an_allow
- cargo:allow_asks_for_one_monitor_with_the_cursor_and_nothing_kept
- cargo:every_ending_closes_the_portal_session
- cargo:an_ending_while_a_call_is_pending_closes_it
- cargo:a_late_reply_leaves_no_grant
- cargo:a_cancelled_failed_or_closed_portal_ends_the_session
- cargo:a_lock_ends_the_session_before_and_after_the_grant
- cargo:an_unreadable_lock_state_gets_no_screen
- cargo:a_screen_saver_that_comes_back_is_watched_again
- cargo:a_screen_saver_that_appears_after_the_claim_is_watched
- cargo:a_lock_state_that_could_not_be_read_is_read_again
- cargo:a_bus_connection_that_failed_is_made_again
- cargo:no_viewing_and_no_frame_before_the_grant
- cargo:after_the_grant_the_granted_node_is_sent_to_the_helper
- cargo:a_bad_stream_list_or_remote_ends_the_session
- cargo:no_frame_follows_an_ending_and_the_remote_is_closed
- cargo:a_missing_source_or_a_failing_pipeline_ends_the_session_with_a_reason
- cargo:a_stream_the_portal_takes_away_ends_the_session_for_the_portals_reason
- cargo:a_helper_with_no_viewer_takes_every_frame
- cargo:the_source_reads_only_the_given_remote_and_node
- cargo:a_verified_helper_is_shown_by_matrix_id_and_another_by_the_whole_key
- cargo:a_matrix_id_that_could_read_as_another_is_shown_as_the_key_without_the_mark
- cargo:no_prompt_is_shown_before_paired_is_reported
- cargo:only_the_view_only_press_asks_for_allow
- cargo:refuse_and_cancel_ask_for_their_methods
- cargo:a_pairing_that_beat_cancel_is_refused_and_never_prompts
- cargo:a_late_reply_or_signal_brings_no_prompt_or_session_back
- cargo:each_failure_to_invite_is_said_in_plain_words
- cargo:an_invitation_that_ends_says_why
- cargo:every_session_end_reason_has_its_own_words
- cargo:a_failed_allow_ends_the_session_and_a_lost_service_is_said
- cargo:the_code_is_not_in_debug_output
- cargo:nothing_calls_allow_without_the_press
- cargo:refuse_and_cancel_call_their_methods
- cargo:an_earlier_invitations_signals_bring_nothing_back
- cargo:another_connections_signals_are_ignored
- cargo:an_error_name_and_a_service_that_leaves_are_said
- cargo:a_bus_that_goes_away_leaves_no_button_that_does_nothing
- cargo:window_widgets_on_a_real_display
- cargo:the_opened_pipe_gets_every_frame_intact_from_the_first
- cargo:only_the_browsing_caller_opens_the_frames_once_and_before_pairing
- cargo:a_stalled_frame_reader_delays_no_ending_by_the_helper
- cargo:a_stalled_frame_reader_delays_no_ending_by_the_host_or_the_search
- cargo:a_caller_that_leaves_or_the_service_stopping_closes_the_frames
- cargo:a_closed_frame_reader_leaves_the_frames_discarded
- cargo:good_frames_decode_to_the_picture_through_a_size_change
- cargo:the_largest_width_and_height_are_decoded
- cargo:a_length_of_zero_or_over_the_limit_is_refused_from_the_length_alone
- cargo:an_oversize_first_or_later_keyframe_is_refused
- cargo:a_keyframe_of_zero_width_or_height_is_refused
- cargo:a_truncated_header_or_garbage_is_refused
- cargo:an_interframe_first_is_refused
- cargo:a_pipeline_error_ends_the_decoder_for_good
- cargo:the_end_of_the_pipe_is_a_normal_end_also_inside_a_frame
- cargo:a_consumer_that_does_not_read_holds_one_picture_the_newest
- cargo:a_fast_sender_is_held_up_while_a_frame_is_being_decoded
- cargo:dropping_the_decoder_sets_the_pipeline_to_null
- cargo:a_frame_that_vp8dec_cannot_decode_ends_the_decoder
- cargo:remote_desktop_requires_reported_keyboard_and_pointer
- cargo:control_state_machines_enforce_valid_transitions
- cargo:only_the_session_owners_may_request_answer_and_stop_control
- cargo:no_remote_desktop_portal_call_before_allow_and_only_devices_asked
- cargo:control_request_before_viewing_is_refused_without_prompt_and_keeps_view
- cargo:answer_control_false_refuses_and_keeps_view
- cargo:control_answer_timeout_refuses_and_keeps_view
- cargo:control_cooldown_refuses_without_prompt_until_it_passes
- cargo:portal_refusal_on_control_sends_refused_and_keeps_view
- cargo:stop_control_and_portal_close_end_only_remote_desktop_and_keep_view
- cargo:control_overrun_ends_only_remote_desktop_and_keeps_view
- cargo:every_full_session_ending_closes_both_portal_sessions

**Evidence:**

The packages install `tuna-assisted` (ADR 0023 step 3c-ii), and the app, shown in the app grid (ADR 0028 steps 5b and 6c). `crates/assist` has the invitation (the code, its single use, expiry, cancelling, the limit on attempts, and the binding to one helper key) and the pairing handshake as a state machine over byte messages.
The handshake uses CPace over the code, key confirmation both ways and a signature by each identity key, so a claim needs a helper key that was proved. The CPace crates are unaudited and accepted for LAN use only.
`tuna-identityd` can sign one pairing transcript with the p2panda key (`SignAssistPairing`), only for the installed, root-owned `tuna-assisted` that owns `org.tunaos.Assist1`. `G-IDENTITY-ASSIST-SIGN` tests the accepted path with a policy that admits the test process.
`G-ASSIST-INSTALLED-SIGN` tests it with the shipped policy: the built `tuna-identityd` and `tuna-assisted`, installed root-owned with mode 0755 in `/usr/bin`, pair a host and a helper through `org.tunaos.Assist1`, each with its own session bus and Matrix account, and each gets the other's identity key and Matrix ID. A direct `SignAssistPairing` call from the test process is refused. Online Accounts, the Secret Service and the homeserver are stand-ins, and the test makes the cross-signing keys a Matrix client would. Both run on one machine in one network namespace, so this shows nothing about traffic between machines. It installs the built binaries, not a package (`G-ASSIST-INSTALL` covers the package), and starts them directly, not through D-Bus activation or the systemd units.
The Arch package, the Fedora RPM and the `.deb` install `/usr/bin/tuna-assisted` with a D-Bus activation file for `org.tunaos.Assist1` and a systemd user unit; nothing enables it, so it runs only when a client calls it. `G-ASSIST-INSTALL` checks a clean Ubuntu install of the `.deb`: owner and mode, both files, nothing enabling it, and activation on a private bus with no UDP socket open afterwards. `scripts/check-assist-install` runs in the Arch and Fedora package lanes too, which record no gate. The activation is by `dbus-daemon`, not through the systemd unit.
The `tuna-assisted` binary (step 3b-ii) serves both sides of `org.tunaos.Assist1`. The host starts, cancels and reports one invitation; the helper browses, lists the hosts and pairs with the one the person chose. Both use local-network addresses only. Its cargo tests use a private bus, a stand-in `org.tunaos.Identity1` and stand-ins for mDNS, so they show neither network behaviour nor a signature from the real daemon.
`crates/assisted` (ADR 0023 step 3a) runs the handshake between two iroh endpoints with direct addresses, no relay or port mapper, and filters announced addresses. Its cargo tests use loopback, so they do not prove what reaches a network or that no relay is contacted; iroh's own NAT traversal can probe addresses a peer gives it (see the network proof below).
It also has mDNS discovery (step 3b-i): a host can announce its waiting invitation, and a helper can list the announced hosts. CI runs these tests without multicast, with a stand-in for the mDNS crate and events made by the test.
`scripts/tuna-assist-net-proof` (step 3c-i) runs two built binaries, each in its own network namespace with a stand-in `org.tunaos.Identity1`, and captures the bridge between them: they find each other over real multicast and pair, and the capture holds no relay, unicast DNS or gateway traffic, only requirement 6's fields in the host's records, no record once the invitation stops waiting, and only queries from the helper. The pairing case covers one pairing on IPv4 with honest peers.
In the hostile cases a test-only peer offers canary addresses for NAT traversal before it proves the code. The built host and helper probe those on their local subnet and send nothing to those off it; controls without the subnet binding do probe off it ([what is measured](../adr/0023-remote-assistance-pairing-handshake.md#limits-of-step-3a)).
The proof does not cover IPv6, replies to a spoofed or routed source address, or a signature from the real daemon.
The host app with our consent prompt is built (`crates/assist-app`, ADR 0028 step 5a) and installed by the packages (step 5b), and since step 6c it is shown in the app grid and has the helper's viewer. `G-ASSIST-HOST-APP-LOGIC` tests its state logic, its calls against a stand-in `org.tunaos.Assist1` on a private bus (no `Allow` without the press; Refuse, End and Cancel), and on X11 that Enter and the initial focus are on Refuse, Escape refuses and closing the window presses nothing. A Matrix ID that is not all printable ASCII is shown as the key with no mark, no hyphen is inserted where the ID, key or code wraps, and a lost bus leaves no Invite button. View only is insensitive until a second after the prompt is drawn. `G-ASSIST-HOST-APP` drives the built app through AT-SPI with a verified and an unverified helper: the Matrix ID and mark or the whole key without one, no `Allow` before View only, then Refuse, or View only and End. Both gates use a stand-in service, so neither proves the app against the real `tuna-assisted`; `G-ASSIST-APPS-JOINED` does that for the view-only path (below).
The helper's side (step 6c) is "Help someone": the hosts are listed with none chosen and a warning on a contested one, `Pair` is called with the host and code the person chose, and the decoded pictures are drawn in a `gtk4::Picture`. `G-ASSIST-VIEWER-LOGIC` runs the cargo tests `model::tests::the_helper_opens_the_pipe_before_listing_and_never_picks_a_host`, `hosts_changed_updates_the_list_and_a_pair_uses_the_chosen_host_and_code`, `a_pairing_gives_the_host_and_its_pipe_once_and_a_failed_one_keeps_both`, `a_session_that_ended_before_pair_returned_is_never_viewed`, `the_reason_of_a_session_that_ended_after_its_pipe_is_said`, `an_early_end_of_a_lost_search_does_not_end_the_next_one` and the other helper model tests; the bus tests `the_pipes_frames_are_decoded_shown_and_cleared_when_the_session_is_ended`, `a_session_that_ended_before_pair_returned_is_never_shown`, `a_session_that_ends_in_the_service_clears_the_picture` and `a_frame_that_is_refused_clears_the_picture_and_says_so`; and the window test `window_widgets_on_a_real_display`, which runs the host, helper-choice and picture scenarios in one test on one thread. `G-ASSIST-VIEWER` drives the built app through AT-SPI against a stand-in that sends `vp8enc` frames over `OpenFrames`: the contested warning, a picture, and no picture once the session ends. Neither gate runs the real service. Step 6c needs a security review before it merges. A client that calls `Allow` does bring up the portal's consent dialog, and after Share there is a live screen cast grant and the shell shows "Stop Screen Sharing". The screen is then sent to the paired helper. Consent stays with the portal.
Decisions and rules: [ADR 0022](../adr/0022-attended-remote-assistance.md) and [ADR 0023](../adr/0023-remote-assistance-pairing-handshake.md). Later slices: [design](../design/remote-assist.md#delivery-slices). Consent and view-only: [ADR 0028](../adr/0028-remote-assistance-consent-and-view-only.md), accepted by an agent's ruling on the maintainer's behalf, not an independent audit by a person. Only its steps 1 to 3, 4a, 4b-i, 4b-ii, 5, 6a, 6b and 6c are built. Control is accepted in [ADR 0030](../adr/0030-remote-assistance-control.md) by an agent's ruling on the maintainer's behalf, not an independent audit; its steps 1 (`G-ASSIST-CONTROL-WIRE`), 2a (`G-ASSIST-CONTROL-SERVICE`), 2b (`G-ASSIST-CONTROL-CONSENT`, passed) and 3 (`G-ASSIST-CONTROL`, passed in the `package-proofs` consent step of [run 52817352257](https://github.com/tuna-os/tuna-desktop/actions/runs/52817352257); the job and run failed elsewhere) are built, as are steps 4a (`G-ASSIST-CONTROL-HOST-APP`), 4b-i (`G-ASSIST-CONTROL-HELPER-INPUT`) and 4b-ii (`G-ASSIST-CONTROL-VIEWER`).
The session channel (`G-ASSIST-SESSION`) is a library in `crates/assisted`: after pairing on its own ALPN, both sides keep the connection. `G-ASSIST-SESSION` covers its control messages, with no capture and no frame. Its tests use loopback. One of them shows that the path check does not see a path that migrates off the local subnets.
The control and input messages of ADR 0030 step 1 are a library in `crates/assisted` (`G-ASSIST-CONTROL-WIRE`), over loopback, with a sink that stands for the compositor: control-request and control-stop in their places, an input stream accepted only after a grant, the key and button table with no power or media keys, 200 messages a second, 64 held keys, the end of control after a 2 second overrun with the view kept, and a release on every ending.
`org.tunaos.Assist1` wires the control consent and unlinked RemoteDesktop portal session in `crates/assisted` (`G-ASSIST-CONTROL-SERVICE`), tested on a private bus with a stand-in portal and loopback: caller ownership for `RequestControl`, `AnswerControl`, and `StopControl`; `ControlChanged` sent only to the owning caller; no RemoteDesktop portal call before `AnswerControl(true)` and only `CreateSession`, `SelectDevices` (`types: 3`, `persist_mode: 0`), and `Start` on a separate bus connection (no `SelectSources`, clipboard or `Notify*`; `ConnectToEIS` since step 3); refusals before `viewing`, on `AnswerControl(false)`, on the 60 s answer timeout, within the 10 s post-answer cooldown, and on portal refusal with the ScreenCast view kept; `StopControl`, helper `control-stop`, `ControlOverrun`, and RemoteDesktop `Session.Closed` closing only the RemoteDesktop session and keeping ScreenCast intact; and full session endings closing both portal sessions.
The host app has the control UI (step 4a, `G-ASSIST-CONTROL-HOST-APP`): a second prompt only when the helper asks, "Refuse" and "Allow control" with the first prompt's click protection, the line "The helper can control this computer" and "Stop control", which keeps the view. Its journey uses a stand-in service and sends no input; cargo tests cover the state, the private-bus calls and the X11 widgets. See [ADR 0030](../adr/0030-remote-assistance-control.md#as-built-step-4a).

The service takes the helper's input from its app (step 4b-i, `G-ASSIST-CONTROL-HELPER-INPUT`): `OpenInput` gives the owner of the pairing the write end of a pipe, once for each grant, and every ending of control closes it. It is tested on a private bus with two services over loopback and a stand-in EIS server on the host. See [ADR 0030](../adr/0030-remote-assistance-control.md#as-built-step-4b-i).
The helper's app has the control UI and the viewer's input (step 4b-ii): "Request control" once a picture is shown, then pointer, scroll and keys over the picture to `OpenInput`'s pipe, Escape held for one second to leave it, and "Stop control", which keeps the view. `G-ASSIST-CONTROL-VIEWER-LOGIC` covers the state, the encoding, the private-bus calls and the X11 widgets; `G-ASSIST-CONTROL-VIEWER` drives the built app with XTEST input and decodes it from the pipe. Both use a stand-in service: control has not been tested with the apps against the real `tuna-assisted`. The host's keyboard layout interprets the key codes, and shortcuts that the helper's own desktop grabs are not sent. See [ADR 0030](../adr/0030-remote-assistance-control.md#as-built-step-4b-ii).
`G-ASSIST-CONTROL-CONSENT` (step 2b) runs that control consent with the packaged service, the installed GNOME portal and the compositor: no RemoteDesktop call or grant before `AnswerControl(true)`; a RemoteDesktop grant beside the ScreenCast one after the dialog is accepted; a cancelled dialog and `StopControl` from either side keeping the view; and Stop Screen Sharing, `End`, caller loss, a killed service and a lock each removing both within two seconds. It sends no input. It passed in [run 52674836701](https://github.com/tuna-os/tuna-desktop/actions/runs/52674836701) on commit `14f33e91fa` ([ADR 0030](../adr/0030-remote-assistance-control.md#as-built-step-2b)).
After `Start` the service calls `ConnectToEIS` and sends the helper's admitted input to the compositor, with the pointer kept on the shared monitor's EIS region ([step 3](../adr/0030-remote-assistance-control.md#as-built-step-3)). Its cargo tests use a stand-in portal, layout and EIS server. `G-ASSIST-CONTROL` checks it with the packaged service, the installed portal and the compositor: nothing reaches a GTK window while the helper only views; after the grant a click, a key and a pointer move do; and a held key is released at every ending. It has one monitor, and passed in CI in the `package-proofs` consent step of [run 52817352257](https://github.com/tuna-os/tuna-desktop/actions/runs/52817352257) on commit `262788d1b6`; the job and run failed elsewhere.
The service holds that session (ADR 0028 step 2). The host's caller may `Allow` (which leads to the portal request below), `Refuse` or `End`; with no answer 60 s after the claim it ends; the helper's caller may `End` it or stop its search. `G-ASSIST-SERVICE-SESSION` tests who may do so and every ending on a private bus with stand-ins, and that the service gives its sessions the shipped limits and the subnets they are bound on. `G-ASSIST-NET-SESSION` holds a session between two built binaries, cuts a link, and checks the capture: it tries no path migration, and covers IPv4 only. After `Allow`, the service asks the ScreenCast portal for one monitor and withdraws the request and the grant on every ending, a lock included (step 3). `G-ASSIST-CONSENT` tests this with the packaged service and the installed GNOME portal: no portal call before `Allow`, no node after Cancel, and the node gone within two seconds of Stop Screen Sharing, `End`, caller loss, a killed service and a lock. Its step 3 version passed in [run 51874372973](https://github.com/tuna-os/tuna-desktop/actions/runs/51874372973) on commit `1db611594`; step 4b-ii changed the gate, and the changed gate has not passed (below). In that run the node was removed 0.26 s after Stop Screen Sharing, 0.02 s after `End`, caller loss and a killed service, and 0.09 s after a lock, where the session ended with the reason `portal`. The backend was given an empty app ID in all six cases. The app ID for the systemd unit is still unverified, because the gate starts the service directly, not through its unit. The gate does not exercise `Refuse`, the answer timeout or a lock before `Allow`, which only cargo tests with stand-ins cover.
The session can carry frames from host to helper (ADR 0028 step 4a, `G-ASSIST-FRAMES`), as a library fed with bytes over loopback. The path check's blindness to a migrated path is [accepted for step 4](../adr/0028-remote-assistance-consent-and-view-only.md#ruling-on-the-path-check-limit-for-step-4), so "LAN only" is no guarantee against a hostile paired peer.
The crate can encode a video source to VP8 and feed those frames (step 4b-i, `G-ASSIST-ENCODE`), tested with test pictures over loopback and decoded with `vp8dec`. The packages require GStreamer with `videoconvert`, `vp8enc`, `vp8dec` and `pipewiresrc`.
After the grant, the service opens the portal's PipeWire remote, encodes the one monitor's node and sends it to the paired helper, whose service discards the frames unless its caller asked for them (step 4b-ii); the helper's app asks for them and shows them (step 6c, below). Its cargo tests use a stand-in portal and a test picture. `G-ASSIST-VIEW` checks it against the installed portal; it is skipped on pull requests. It ran and failed in [run 51936931350](https://github.com/tuna-os/tuna-desktop/actions/runs/51936931350) on commit `a69c700f3`: the screen was granted and the helper had a frame, but no picture that passed came before the wait ended (#3394). The gate then reported the frames and what was decoded of them, and kept the last picture. [Run 51964054803](https://github.com/tuna-os/tuna-desktop/actions/runs/51964054803) showed `viewing True`, 638 frames, and a 1280x800 picture with 18/1000 magenta: the stage script's second test window, `Portal Proof`, cascaded over `Assist View`. The script now starts only `Assist View` (about 260/1000 of the monitor, against the 50/1000 required), and `scripts/lib/tuna-assist-consent-proof-tests.py` checks that it starts one window. `G-ASSIST-VIEW` then passed in [run 51982194428](https://github.com/tuna-os/tuna-desktop/actions/runs/51982194428) on `main` (commit `4ff5e4895`, after the fix): the `package-proofs` step "Test packaged compositor with actual GNOME 51 portal consent" ran the `assist-consent` stage and succeeded (#3394).
The helper's caller can take the received frames on a pipe (`OpenFrames`, step 6a, `G-ASSIST-FRAMES-HANDOFF`), tested on a private bus with bytes over loopback. The app has a bounded VP8 decoder for them (step 6b, `G-ASSIST-DECODE`), tested with frames `vp8enc` makes of test pictures; the viewer of step 6c calls it and draws the pictures.
`G-ASSIST-APPS-JOINED` ([`scripts/tuna-assist-apps-proof`](../../scripts/tuna-assist-apps-proof), delivery step 1 of [ADR 0037](../adr/0037-remote-assistance-internet-use.md), LAN path only) runs the built `tuna-assist-app`, as host and as helper, against two built `tuna-assisted`, each side in its own network namespace with its own bus, with no stand-in `org.tunaos.Assist1`. The helper finds the host and pairs with the code from the host's window, the host's prompt shows the helper's identity key, View only asks the portal for the screen, and the helper's app shows a decoded picture of the source's size. It then covers control: Request control asks no RemoteDesktop portal before the host presses Allow control, XTEST input (xdotool) over the helper's picture, a click and a key, reaches a stand-in EIS server, and Stop control, from the helper in one session and from the host in a second, closes the RemoteDesktop session, keeps the view and lets no later input through. End from the host and, in the second session, from the helper reaches the other app and closes the portal session. The identity service (which verifies no Matrix ID), the ScreenCast and RemoteDesktop portals, the screen saver, the monitor layout and the EIS server ([`assist-apps-proof-eis`](../../crates/assisted/examples/assist-apps-proof-eis.rs), the one of the service's tests) are stand-ins, so no input reaches a compositor, and the screen is a test picture on a private PipeWire daemon. The picture's content is not compared, and WirePlumber links the one video source even for a wrong node id, so which node the service reads is not checked. Both sides run on one machine, over IPv4.
`G-ASSIST-INTERNET-TICKET` runs the [internet invitation and relay tests](../../crates/assisted/tests/internet.rs) (delivery step 2 of [ADR 0037](../adr/0037-remote-assistance-internet-use.md)): the invitation text, and a relay setting that is unset by default and takes only `https`. It is library code that opens no connection. Its questions 1 to 3 were accepted for this step by an agent's ruling, not an independent audit; questions 4 to 7 are not decided.
`G-ASSIST-INTERNET-PATH` runs the tests of [`internet_path`](../../crates/assisted/src/internet_path.rs) (step 3a of [ADR 0037](../adr/0037-remote-assistance-internet-use.md#step-3a-what-is-built)): the internet endpoint and its path rule, and the existing pairing and session through a relay of the test's own on loopback. The module is compiled only for tests. Step 3's security review is [an agent's, not an independent audit](../adr/0037-remote-assistance-internet-use.md#security-review-of-step-3); it found that a session's debug output held the relay access token, which is fixed and tested here.
`G-ASSIST-INTERNET-NAT` ([`scripts/tuna-assist-internet-nat-proof`](../../scripts/tuna-assist-internet-nat-proof), step 3b) runs that code as a host and a helper behind two NATs in network namespaces, with a relay of the test's own: a relay-only path with a wrong code refused first, and a direct path, each with a capture ([what it shows](../adr/0037-remote-assistance-internet-use.md#step-3b-the-two-nat-proof)). It has not yet run in CI (`desktop-proofs` is skipped on pull requests). Step 3c adds to the same gate a hostile helper and a hostile host, which offer canary addresses before the code is proved, and a relay-only and a direct session with 150 ms of round trip added ([measurements](../adr/0037-remote-assistance-internet-use.md#step-3c-the-measurements)): the host sent 19 and the helper 22 datagrams of 35 bytes to each canary, off the subnet as well as on it, more than on the LAN; the sessions outlasted the 1.5 s silence limit, and 4 Mbit/s of synthetic video arrived at about 3.4 Mbit/s under the 64 KiB send window. CI checks that the canaries are probed and frames arrive, and judges the counts against ADR 0023's bounds (10 for a host, 18 for a helper; `judge_probe_counts`, unit-tested in `scripts/tests/test_assist_net_capture.py`): iroh misses them, so the gate fails only above the measured 19 and 22, and the ADR names the iroh change that would meet them. It does not check the rates. The test host also refuses new connections after 16 that never sent message 1, and the internet endpoint accepts 8 offered addresses, not 32 (`G-ASSIST-INTERNET-PATH`). A known-vulnerability check (`cargo audit` and OSV) found none for the iroh, mDNS and CPace crates; it is an agent's, not an audit by a person. Internet use is not built, and ADR 0037 questions 4 to 7 are not decided.
This is partial: the control steps have not yet run in CI (`desktop-proofs` is skipped on pull requests), control with the apps does not reach a compositor, and internet use and later slices are not built.
