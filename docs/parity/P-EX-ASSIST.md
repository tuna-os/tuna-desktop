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

**Evidence:**

Only a library exists (`crates/assist`): the invitation (the code, its single use, expiry, cancelling, the limit on attempts, and the binding to one helper key) and the pairing handshake as a state machine over byte messages.
The handshake uses CPace over the code, key confirmation both ways and a signature by each identity key, so a claim needs a helper key that was proved. The CPace crates are unaudited and accepted for LAN use only.
`tuna-identityd` can sign one pairing transcript with the p2panda key (`SignAssistPairing`), only for the installed, root-owned `tuna-assisted` that owns `org.tunaos.Assist1`. Nothing installs that binary, so the shipped daemon refuses every caller; the accepted path is tested with a policy that admits the test process.
Nothing is user-visible or networked: there is no transport, assist service, app, consent dialog or screen sharing yet. Consent stays with the portal.
Decisions and rules: [ADR 0022](../adr/0022-attended-remote-assistance.md) and [ADR 0023](../adr/0023-remote-assistance-pairing-handshake.md). Later slices: [design](../design/remote-assist.md#delivery-slices).
