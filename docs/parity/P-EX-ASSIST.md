# P-EX-ASSIST

**Behavior:** Attended remote help with a one-time invitation (Tuna addition beyond GNOME 51, which has Remote Desktop but no invitation): a short code lets one chosen helper, once, ask to help

**Status:** partial

**Owner:** Deliberate addition; GNOME 51 behavior is unchanged. Owner: services; tracked in [#1825](https://github.com/tuna-os/tuna-desktop/issues/1825)

**Tests:**

- proof:G-ASSIST-CLAIM
- proof:G-ASSIST-EXPIRY
- proof:G-ASSIST-GUESS-LIMIT
- cargo:an_invitation_code_is_ten_crockford_characters_in_two_groups
- cargo:every_invitation_code_character_is_equally_likely
- cargo:two_invitation_codes_differ
- cargo:a_typed_invitation_code_is_normalised
- cargo:a_malformed_invitation_code_is_refused
- cargo:an_invitation_code_is_not_in_debug_output_or_errors
- cargo:an_invitation_code_works_once_even_for_the_same_helper
- cargo:a_second_helper_key_cannot_take_over_an_invitation
- cargo:an_invitation_expires_exactly_at_its_lifetime
- cargo:a_claimed_invitation_outlives_the_wait_for_a_helper
- cargo:a_cancelled_invitation_is_over_before_and_after_a_claim
- cargo:cancelling_an_ended_invitation_keeps_the_reason
- cargo:the_fifth_wrong_code_ends_an_invitation
- cargo:a_host_cannot_claim_its_own_invitation
- cargo:an_invitation_never_prints_its_code

**Evidence:**

Only the invitation library exists (`crates/assist`): the code, its single use, expiry, cancelling, the limit on wrong codes, and the binding to one helper key.
Nothing is user-visible, networked or installed: there is no transport, service, app, consent dialog or screen sharing yet.
The library believes the helper key it is given; authenticating it is left to the networked slice, and consent stays with the portal.
Decisions and rules: [ADR 0022](../adr/0022-attended-remote-assistance.md). Later slices: [design](../design/remote-assist.md#delivery-slices).
