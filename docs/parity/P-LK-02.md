# P-LK-02

**Behavior:** Authentication beyond one password: fingerprint, smartcard/PIN, multi-step and web login on the lock screen

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-ENTRY-DOTS-LOCK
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
- proof:G-LOCK-AUTH-SMARTCARD-HINT
- runa:the_hint_follows_touch_mode
- proof:G-LOCK-AUTH-CHOICE-LIST
- cargo:the_locks_channel_enables_custom_json_only_with_the_setting
- proof:G-LOCK-AUTH-WEB-LOGIN
- cargo:actual_gtk_web_login_dialog_fits_small_outputs
- cargo:a_web_login_unlocks_only_once_it_was_approved
- cargo:a_cancelled_expired_or_stale_web_login_stays_locked
- cargo:an_unavailable_web_login_leaves_the_password_alone
- cargo:an_abandoned_web_login_begins_again_after_gdms_reset
- cargo:web_login_needs_the_setting_and_gdm
- cargo:a_json_request_on_another_service_fails_its_conversation
- cargo:a_web_login_takes_only_done_for_its_own_offer_in_time
- cargo:web_login_shows_beside_the_pending_password_and_unlocks
- cargo:a_failed_web_login_stays_locked_says_so_and_starts_over
- cargo:an_unavailable_web_login_never_shows_nor_disturbs_the_password
- cargo:an_expired_offer_is_withdrawn_or_replaced_when_in_use
- cargo:web_login_is_found_beside_other_mechanisms
- cargo:requests_without_a_usable_web_login_offer_none
- cargo:a_web_login_with_an_unreadable_timeout_is_not_offered
- cargo:a_web_login_timeout_the_clock_cannot_hold_is_no_unlimited_offer
- cargo:web_logins_are_appended_round_trip_and_never_debug_their_texts
- cargo:web_logins_out_of_bounds_are_refused_on_decode
- cargo:web_login_requires_minor92
- proof:G-LOCK-AUTH-PASSKEY
- cargo:a_passkey_unlocks_only_with_the_right_pin
- cargo:a_cancelled_empty_stale_or_keyless_passkey_stays_locked
- cargo:a_passkey_and_a_web_login_share_one_request_and_one_answer
- cargo:a_passkey_takes_only_a_pin_for_its_own_offer
- cargo:passkey_requires_minor98_and_is_never_begun
- cargo:a_passkey_is_found_beside_web_login_and_never_debugs_its_challenge
- cargo:requests_without_a_usable_passkey_offer_none
- cargo:passkeys_are_appended_and_round_trip
- cargo:passkeys_out_of_bounds_are_refused_on_decode
- cargo:a_passkey_pin_and_the_typed_password_never_mix
- cargo:without_its_key_the_passkey_asks_for_it_and_back_starts_over
- cargo:a_passkey_warns_of_its_last_three_attempts
- cargo:a_failed_passkey_says_so_and_asks_again
- cargo:a_passkey_and_a_web_login_are_both_choices_until_one_is_answered
- cargo:actual_gtk_passkey_asks_for_the_key_the_pin_and_the_touch
- proof:G-LOCK-AUTH-SSSD-SMARTCARD
- cargo:an_sssd_smart_card_unlocks_only_with_the_right_pin
- cargo:a_cancelled_empty_stale_or_wrong_certificate_answer_stays_locked
- cargo:a_smart_card_shares_one_request_and_one_answer_with_the_others
- cargo:the_smart_card_setting_drops_only_the_smart_card
- cargo:an_answer_is_only_for_the_mechanism_and_certificate_it_names
- cargo:sssd_smartcard_requires_minor103_and_is_never_begun
- cargo:a_smart_card_is_found_beside_the_others_and_never_debugs_its_certificates
- cargo:the_smart_card_reply_names_its_certificate_and_a_keypad_only_when_it_has_one
- cargo:requests_without_a_usable_smart_card_offer_none
- cargo:sssd_smartcards_are_appended_round_trip_and_never_debug_their_texts
- cargo:sssd_smartcards_out_of_bounds_are_refused_on_decode
- cargo:a_smart_card_pin_and_the_typed_password_never_mix
- cargo:a_certificate_is_chosen_from_the_list_and_back_returns_to_it
- cargo:a_failed_smart_card_says_so_and_asks_again
- cargo:a_keypad_answers_once_and_does_not_loop
- cargo:a_keypad_certificate_of_several_is_answered_when_chosen
- cargo:a_card_change_restarts_only_the_chosen_sssd_smart_card
- cargo:an_offer_never_takes_the_prompt_from_gdms_smart_card
- cargo:a_smart_card_is_a_choice_until_one_mechanism_is_answered
- cargo:actual_gtk_sssd_smart_card_lists_its_certificates_and_asks_the_pin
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
- proof:V-LOCK-FPRINT
- proof:V-LOCK-SMARTCARD-UNCONFIGURED
- proof:V-LOCK-SMARTCARD-UNLOCK
- proof:V-MARLIN-SMARTCARD-IMAGE-PROBE
- proof:V-LOCK-KEYRING
- proof:V-LOCK-USER-SWITCH
- proof:V-LOCK-SECOND-USER
- proof:V-RUNA-LOCK-FPRINT
- proof:V-RUNA-LOCK-PASSKEY
- proof:V-RUNA-LOCK-USER-SWITCH
- proof:V-RUNA-LOCK-SMARTCARD-UNLOCK
- proof:S-RUNA-LOCK-OPTIONS

**Evidence:**

The lock screen runs GNOME 51's AuthPrompt flow (`crates/shell-gtk/src/lock.rs`, `crates/auth-prompt/src/lib.rs`) over shell protocol 0.44 against a GDM-UserVerifier-shaped compositor consumer (`crates/compositor/src/runtime/auth.rs`, [lock-conversations.md](../security/lock-conversations.md)): every PAM prompt of the `tuna-lock` stack is relayed one question at a time (password, then a code or PIN, with Info/Error messages shown and announced, Back from step 2 soft-resets), and fingerprint runs beside it as its own PAM service, `tuna-lock-fingerprint` (`share/pam.d/tuna-lock-fingerprint`: pam_fprintd plus login's account stack, as GDM runs `gdm-fingerprint`; 3 scans, GNOME's hint and messages, GDM's max-tries and expired-account messages).
When GDM started the session, both conversations (and the single-password `Unlock`) run in GDM's session worker instead, as GNOME Shell's unlock dialog runs them: `OpenReauthenticationChannel`, then the channel's `UserVerifier` on `gdm-password` and `gdm-fingerprint` (`crates/compositor/src/gdm_reauth.rs`, the GDM client shared with the greeter in `crates/gdm`), so the system's PAM policy applies to unlocking exactly as to logging in;
V-LOCK-FAILLOCK proves it on the installed image (pam_faillock deny=3: three wrong lock-screen passwords, then the right one stays locked and `faillock --user` lists three failures; `faillock --reset` restores it).
Without GDM the private helper runs the `tuna-lock` services unchanged.
The compositor enforces `org.gnome.login-screen enable-fingerprint-authentication` and admits three failed fingerprint conversations per lock (#1162 F5).
Nested-only and emulated (ADR 0008): controlled PAM modules (multi-prompt; pam_fprintd-like with an expirable account) in the actual runtime, and the GTK proof `scripts/tuna-lock-auth-proof` with pam_wrapper (pam_matrix + one-time code; a pam_fprintd stand-in) and a mock fprintd;
no reader hardware.
V-LOCK-FPRINT runs fingerprint unlock on the VM image built from source: GDM and its session worker, the `gdm-fingerprint` PAM stack of the GDM package installed in the VM and `pam_fprintd.so` (from the CI test layer's `fprintd` package) are real, and fprintd and the reader are emulated (ADR 0008);
in marlin-vm that GDM is the pinned native candidate (51.1.1), not the GDM the image shipped, and the evidence records the service file's owner and sha256;
a finger that does not match stays locked, one that matches unlocks without a password, an fprintd that vanishes mid-scan leaves the session locked in the same compositor and lock screen processes, where the password unlocks and the returned fprintd is verified against again (emulated: a vanished service, not a USB reader unplugged), and without enrolled prints nothing claims the reader and the password unlocks.
After as many fingers that do not match as the installed `pam_fprintd.so` `max-tries`, the reader is released and not claimed again in that lock, the session stays locked until the password, and the next lock takes a finger again (reader and fprintd emulated).
The published image's stack is not proven.
Still keeping this row partial:

- real sssd mechanisms;
- the published image.

The smart card is GNOME's selectable mechanism: Login Options on the lock screen offers it when `org.gnome.login-screen enable-smartcard-authentication` is on, and choosing it runs `tuna-lock-smartcard` (`share/pam.d/tuna-lock-smartcard`: pam_sss with require_cert_auth plus login's account stack), or GDM's `gdm-smartcard` in a session GDM started;
nothing typed for the password reaches the PIN question, pulling the card cancels its conversation, and an unavailable card goes back to the password.
Once the card is chosen the lock screen's clock says GNOME's "Insert smartcard" instead of its default hint, also after going back to the clock, until the next prompt begins with the password (emulated card, ADR 0008).
Its nested unlock proofs are emulated (ADR 0008): a pam_sss stand-in under pam_wrapper whose card is a file, and a gsd-smartcard mock;
no real sssd, card, reader or PIN pad, and not the installed stack, which V-LOCK-SMARTCARD-UNLOCK below runs with a real sssd and an emulated card.
On the VM image built from source, which carries tunaOS's `gdm-smartcard` service (`pam_sss.so` with `require_cert_auth`, tunaOS#6149), V-LOCK-SMARTCARD-UNCONFIGURED proves that with no sssd configured the lock fails closed (Smartcard chosen by keyboard runs in GDM's worker, asks only to insert a card and, answered, ends unavailable, the session stays locked and the password unlocks), with nothing emulated.
Whether a published `marlin:tuna` or `marlin:tuna-testing` digest carries tunaOS's smart-card login (the service, sssd, opensc, pcsclite, ccid, an enabled `pcscd.socket`) is read from the registry by `scripts/check-marlin-smartcard-image` (#3123), which prints each digest with PASS or FAIL and its reasons; the tags move, so run it again before pinning a digest. V-MARLIN-SMARTCARD-IMAGE-PROBE runs the same script on unpacked trees, not on a registry image. The first results are in [the dated record](../marlin/2026-12-28-smartcard-image-probe/README.md).
The `marlin-vm-smartcard` leg (`--profile smartcard-unlock`, `V-LOCK-SMARTCARD-UNLOCK`, `packaging/marlin/vm-lane/Containerfile.smartcard`, `scripts/lib/vm_lock_smartcard_unlock.py`) pins `ghcr.io/tuna-os/marlin@sha256:29a62068724c87d5c8bcbe54a3058d26a0b0c7dec5c6f020970ebbfda25b85fd`, replaces `tuna-desktop` alone with the build from `arch-artifacts/tuna-desktop-*.pkg.tar.zst` while keeping `/etc/pam.d/gdm-smartcard`, `sssd`, `opensc`, `pcsclite`, `ccid`, and `pcscd.socket` unmodified, configures real `sssd` (`pam_cert_auth = True`, `local_auth_policy = enable:smartcard`, and `[certmap/shadowutils/tuna-test]` with `matchrule = KRB5:&&<EKU>clientAuth<SUBJECT>^CN=tuna-test$` and `maprule = LDAPU1:({subject_dn_component.CN})`) with QEMU `usb-ccid` + `ccid-card-emulated` (NSS DB) on a UHCI controller of its own (on xHCI, run 52624494469, `pcscd` could not read the card), verifies wrong PIN keeps the session locked, and proves correct PIN unlocks through `gdm-smartcard` without the account password. The leg turns OpenSC's `enable_pinpad` off in the test guest: the emulated reader advertises a PIN pad it cannot run, and on run 52674836701 (commit 14f33e91f) sssd therefore asked no PIN and `C_Login` failed. With it off the gate passed on run 52698903219 (commit `81c8986cec084fbd60e458260f3830a046550bbb`, test image id `27eb042aff1b4a2095947ebf297191f4ae5ed0f126ce628b9b66c340c751a8b5`, on the pinned digest above), and again on runs 52705251498 (commit 9249b7202) and 52725983242 (commit bbb5c7c34, whose job failed on the unrelated V-SESSION-SLICE). V-LOCK-SMARTCARD-UNCONFIGURED stays as the separate fail-closed test.
The row stays `partial`: smart-card unlock with a physical card and reader, SSSD's switchable mechanisms with a real sssd, and an unqualified `marlin:tuna` stable tag are not yet proven.
V-LOCK-KEYRING runs the login keyring on the VM image built from source with the real GDM, `pam_gnome_keyring.so` and `gnome-keyring-daemon`, nothing emulated: GDM's password login leaves it unlocked, and once locked over D-Bus it stays locked with the session, a wrong lock-screen password opens neither, and the right one opens both without a prompt;
the gate is wired for the published image from the first release whose harness contains it; run 52008886257 passed it on the `marlin:tuna-testing` image (`tuna-desktop 1.0.0beta.4-1`, harness e6b86789e), but that run failed other strict gates, so the published image is not qualified;
V-LOCK-FPRINT also checks, with fprintd and the reader emulated, that around a fingerprint unlock the login keyring the password login unlocked stays unlocked in the same daemon, with no prompt, and that a login keyring locked before a fingerprint unlock stays locked in the same daemon after the session unlocks, with no prompt and no password, until a later password unlock reopens it;
the keyring after a smart-card, web login or passkey unlock is not proven.
V-LOCK-USER-SWITCH switches users on the VM image built from source, nothing emulated: Switch User… in the power menu locks the session behind GDM's login window, where the same user is verified over GDM's re-authentication channel; a wrong password leaves it locked and the right one returns to the same logind session and compositor process, unlocked, with no second session;
switching to a second user who logs in is V-LOCK-SECOND-USER's. V-LOCK-USER-SWITCH is also wired for a published image that ships the Tuna greeter; run 52008886257 passed it on the `marlin:tuna-testing` image (`tuna-desktop 1.0.0beta.4-1`, harness e6b86789e), but that run failed other strict gates, so the published image is not qualified.
V-LOCK-SECOND-USER, on the same source-built image and with nothing emulated, switches to a throwaway second account that logs in with its own password into its own logind session and compositor process while the first session stays locked; Switch User… from it locks it, its password is refused for the first user, and the first user's password returns to the same first logind session and compositor process, leaving the second session locked;
two accounts on one VM seat, so no more users, no second seat, no real hardware, and not the published image.
V-LOCK-SECOND-USER does not run on the published image.
In a session GDM started, a list a PAM module offers through GDM's ChoiceList extension (which certificate of a smart card) shows on the lock prompt in the entry's place and the chosen key goes back with `SelectChoice` before the PIN is asked (shell protocol 0.88);
proven emulated (ADR 0008) with the greeter proof's GDM mock and a card of two certificates, not with a real GDM, sssd or card, and the private helper has no such list.
In a session GDM started, with `org.gnome.login-screen enable-switchable-authentication` on, SSSD's web login (`eidp` on GDM's `gdm-switchable-auth`) runs beside the password (shell protocol 0.92): Login Options lists it once it is offered, its dialog shows the message, QR code, URL and code, and only GDM's completion after Done unlocks.
That is proven emulated (ADR 0008) with the same GDM mock, not with a real GDM, sssd or identity provider.
SSSD's passkey is offered by the same `gdm-switchable-auth` conversation (shell protocol 0.98): Login Options lists it beside the pending password; without the key the prompt shows SSSD's instruction to insert it, and Back returns to the password with a fresh request (no udev watch); with the key it asks the PIN, warns of the last three attempts, sends the PIN back once with SSSD's kerberos value and challenge echoed, shows the touch instruction, and only GDM's completion unlocks.
That is proven emulated (ADR 0008) with the same GDM mock and an emulated key, not with a real GDM, sssd or FIDO2 key.
SSSD's smart card is offered by the same conversation (shell protocol 0.103), while `org.gnome.login-screen enable-smartcard-authentication` is on: Login Options lists one Smartcard, SSSD's in place of `gdm-smartcard`, unless that one is in use; choosing it asks the only certificate's PIN, lists several under "Select Identity" or says "Insert Smartcard"; the PIN goes back once for the chosen certificate, a reader with its own keypad is answered empty at once and never again by itself, and only GDM's completion unlocks.
That is proven emulated (ADR 0008) with the same GDM mock and two emulated certificates (the keypad in unit tests alone), not with a real GDM, sssd, card, reader or keypad, nor on an installed image.
SSSD's password mechanism is not relayed on the lock screen, whose password runs on `gdm-password` ([#366](https://github.com/tuna-os/tuna-desktop/issues/366))
In `main` run [52870109357](https://github.com/tuna-os/tuna-desktop/actions/runs/52870109357) (commit `520128e59`), V-LOCK-FAILLOCK, V-LOCK-FPRINT, V-LOCK-SMARTCARD-UNCONFIGURED, V-LOCK-KEYRING, V-LOCK-USER-SWITCH and V-LOCK-SECOND-USER passed in `marlin-vm` and V-LOCK-SMARTCARD-UNLOCK in `marlin-vm-smartcard`, on the GTK shell, and V-RUNA-LOCK-FPRINT and V-RUNA-LOCK-USER-SWITCH passed in `marlin-vm-runa`.
V-RUNA-LOCK-SMARTCARD-UNLOCK passed in run [52892124078](https://github.com/tuna-os/tuna-desktop/actions/runs/52892124078) (commit `55009a31a`), whose `marlin-vm` job stopped at restoring the login keyring.
On the installed Marlin image: Runa unlocks by a finger through GDM and pam_fprintd, and Switch User returns to the same session (V-RUNA-LOCK-FPRINT, V-RUNA-LOCK-USER-SWITCH, `runa/vm/drive`).
The `marlin-vm-smartcard-runa` leg (`runa/vm/drive --smartcard`, `runa/vm/Containerfile.smartcard`) runs Runa, the package's own default shell, on the same smart-card fixture image with the same real `sssd` and emulated card: Smartcard is chosen in Login Options by name, a wrong PIN leaves the session locked and the right one unlocks it (V-RUNA-LOCK-SMARTCARD-UNLOCK, judged as V-LOCK-SMARTCARD-UNLOCK is, on Runa's `runa-tuna:` trace lines). The GTK leg stays for the fallback shell.
In a headless Runa session: the cases of `scripts/tuna-lock-auth-proof` for a second step, a fingerprint, a smart card, web login and a passkey pass against Runa (S-RUNA-LOCK-OPTIONS, `runa/lock-options`).
Tuna also offers a passkey added on this computer, which GNOME 51 does not have ([login-passkeys.md](../login-passkeys.md)); V-RUNA-LOCK-PASSKEY tries it with the real GDM and pam_u2f and an emulated key, not a real one.
