# P-LK-02

**Behavior:** Authentication beyond one password: fingerprint, smartcard/PIN, multi-step and web login on the lock screen

**Status:** partial

**Owner:** —

**Tests:**

- cargo:actual_main_runtime_pam_conversation_relay
- cargo:actual_main_runtime_fingerprint_through_pam
- cargo:actual_main_runtime_fingerprint_setting_enforced
- cargo:actual_main_runtime_smartcard_through_pam
- cargo:actual_main_runtime_smartcard_setting_enforced
- cargo:a_smart_card_verifies_on_gdms_smartcard_service
- cargo:choosing_the_smart_card_restarts_with_it_and_carries_no_typed_password
- cargo:a_card_change_restarts_only_a_chosen_smart_card
- cargo:an_unavailable_smart_card_goes_back_to_the_password_and_does_not_loop
- cargo:a_fingerprint_result_never_takes_the_unavailable_cards_fallback
- cargo:private_pam_helper_actual_binary_conversation_and_retirement
- cargo:capability_reports_enrollment_and_scan_type
- cargo:auth_conversation_is_appended_and_round_trips
- cargo:answer_frames_match_the_generic_encoding_and_never_debug_the_answer
- proof:G-LOCK-AUTH-MULTISTEP
- proof:G-LOCK-AUTH-WRONG-CODE
- proof:G-LOCK-AUTH-CANCEL
- proof:G-LOCK-AUTH-FPRINT
- proof:G-LOCK-AUTH-FPRINT-EXPIRED
- proof:G-LOCK-AUTH-FPRINT-MAXTRIES
- proof:G-LOCK-AUTH-NO-PRINTS
- proof:G-LOCK-AUTH-SMARTCARD
- proof:G-LOCK-AUTH-SMARTCARD-REMOVED
- proof:G-LOCK-AUTH-CHOICE-LIST
- cargo:the_locks_channel_enables_only_the_choice_list
- cargo:a_certificate_is_chosen_from_gdms_list_before_the_pin
- cargo:an_open_choice_list_stays_locked_without_an_offered_key
- cargo:an_empty_choice_list_fails_the_conversation
- cargo:a_gdm_without_extensions_still_verifies
- cargo:a_choice_list_takes_only_an_offered_key_for_its_own_question
- cargo:a_certificate_choice_never_answers_the_pin_nor_typed_text_the_list
- cargo:typed_text_stays_for_a_first_question_and_goes_for_a_first_list
- cargo:choice_queries_are_appended_keep_their_order_and_round_trip
- cargo:choice_queries_out_of_bounds_are_refused_on_decode
- cargo:gdm_reauthentication_relays_the_conversation_and_unlocks_only_on_completion
- cargo:without_gdm_the_private_helper_runs_and_a_gdm_session_never_does
- cargo:dismissing_the_lock_dialog_cancels_gdm_verification
- cargo:password_and_fingerprint_share_one_reauthentication_channel
- cargo:gdm_reauthentication_applies_pam_faillock
- cargo:consecutive_wrong_passwords_are_each_refused_as_their_own
- cargo:gdm_signals_map_onto_relay_messages_for_their_own_service
- cargo:gdm_is_used_when_reachable_and_required_when_it_started_the_session
- proof:V-LOCK-FAILLOCK

**Evidence:**

The lock screen runs GNOME 51's AuthPrompt flow (`crates/shell-gtk/src/lock.rs`, `crates/auth-prompt/src/lib.rs`) over shell protocol 0.44 against a GDM-UserVerifier-shaped compositor consumer (`crates/compositor/src/runtime/auth.rs`, [lock-conversations.md](../security/lock-conversations.md)): every PAM prompt of the `tuna-lock` stack is relayed one question at a time (password, then a code or PIN, with Info/Error messages shown and announced, Back from step 2 soft-resets), and fingerprint runs beside it as its own PAM service, `tuna-lock-fingerprint` (`share/pam.d/tuna-lock-fingerprint`: pam_fprintd plus login's account stack, as GDM runs `gdm-fingerprint`; 3 scans, GNOME's hint and messages, GDM's max-tries and expired-account messages).
When GDM started the session, both conversations (and the single-password `Unlock`) run in GDM's session worker instead, as GNOME Shell's unlock dialog runs them: `OpenReauthenticationChannel`, then the channel's `UserVerifier` on `gdm-password` and `gdm-fingerprint` (`crates/compositor/src/gdm_reauth.rs`, the GDM client shared with the greeter in `crates/gdm`), so the system's PAM policy applies to unlocking exactly as to logging in;
V-LOCK-FAILLOCK proves it on the installed image (pam_faillock deny=3: three wrong lock-screen passwords, then the right one stays locked and `faillock --user` lists three failures; `faillock --reset` restores it).
Without GDM the private helper runs the `tuna-lock` services unchanged.
The compositor enforces `org.gnome.login-screen enable-fingerprint-authentication` and admits three failed fingerprint conversations per lock (#1162 F5).
Nested-only and emulated (ADR 0008): controlled PAM modules (multi-prompt; pam_fprintd-like with an expirable account) in the actual runtime, and the GTK proof `scripts/tuna-lock-auth-proof` with pam_wrapper (pam_matrix + one-time code; a pam_fprintd stand-in) and a mock fprintd;
no reader hardware, no installed pam_fprintd or published-image stack.
The smart card is GNOME's selectable mechanism: Login Options on the lock screen offers it when `org.gnome.login-screen enable-smartcard-authentication` is on, and choosing it runs `tuna-lock-smartcard` (`share/pam.d/tuna-lock-smartcard`: pam_sss with require_cert_auth plus login's account stack), or GDM's `gdm-smartcard` in a session GDM started;
nothing typed for the password reaches the PIN question, pulling the card cancels its conversation, and an unavailable card goes back to the password.
Its proofs are emulated (ADR 0008): a pam_sss stand-in under pam_wrapper whose card is a file, and a gsd-smartcard mock;
no real sssd, card, reader or PIN pad, and not the installed stack.
In a session GDM started, a list a PAM module offers through GDM's ChoiceList extension (which certificate of a smart card) shows on the lock prompt in the entry's place and the chosen key goes back with `SelectChoice` before the PIN is asked (shell protocol 0.88);
proven emulated (ADR 0008) with the greeter proof's GDM mock and a card of two certificates, not with a real GDM, sssd or card, and the private helper has no such list.
Web login (GDM `eidp`) and GNOME's "Insert smartcard" clock hint have no code on the lock screen ([#366](https://github.com/tuna-os/tuna-desktop/issues/366))
