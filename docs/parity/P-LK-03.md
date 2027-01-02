# P-LK-03

**Behavior:** The login screen is Tuna Desktop's own greeter on GDM's daemon, matching GDM 51's login screen: user list, password, fingerprint, smartcard and multi-step auth, accessibility and input sources before login, user switching and GDM policy keys

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-GREETER-ENTRY-DOTS
- proof:G-GREETER-READY
- proof:G-GREETER-USER-LIST
- proof:G-GREETER-USER-SESSION
- proof:V-RUNA-LOGIN-PASSKEY
- proof:V-RUNA-LOGIN-ORCA
- cargo:a_first_connect_denied_by_gdm_gives_up_but_a_reconnect_retries
- cargo:the_greeter_unit_runs_only_in_gdms_greeter_session
- proof:G-GREETER-NO-SHELL
- proof:G-GREETER-NOT-LISTED
- proof:G-GREETER-PASSWORD
- proof:G-GREETER-WRONG-PASSWORD
- proof:G-GREETER-GIVE-UP
- proof:G-GREETER-SESSION
- proof:G-GREETER-FALLBACK-SESSION
- proof:G-GREETER-START
- proof:G-GREETER-SUPERVISION
- proof:G-GREETER-HYGIENE
- proof:G-GREETER-POLICY
- proof:G-GREETER-CAPS-LOCK
- proof:G-GREETER-LIVE-USERS
- proof:G-GREETER-RECONNECT
- proof:G-GREETER-ACCESS-DENIED
- proof:G-GREETER-SERVICES
- proof:G-GREETER-IDLE-SHIELD
- proof:G-GREETER-LOGO
- proof:G-GREETER-INPUT-SOURCE
- proof:G-GREETER-A11Y-MENU
- proof:G-GREETER-MENU-MOTION
- proof:G-GREETER-MENU-CLOSE
- proof:G-GREETER-LARGE-TEXT
- proof:G-GREETER-ORCA
- proof:G-GREETER-OSK
- proof:G-GREETER-POWER
- proof:G-GREETER-I18N
- cargo:peer_signals_without_a_sender_reach_the_handler
- cargo:login_screen_keys_make_the_policy
- cargo:failures_allow_one_try_and_mistyped_keys_read_as_zero
- cargo:the_caps_lock_warning_belongs_to_secret_questions
- cargo:a_typed_username_is_trimmed_and_matched_to_the_list
- cargo:only_session_opened_starts_a_session_after_verification
- cargo:version_is_asked_anywhere_and_normalized
- cargo:a_readable_avatar_file_is_the_users_image
- cargo:only_added_and_deleted_users_change_the_list
- cargo:the_login_screen_never_locks_and_has_no_overview
- cargo:ready_is_sent_once_when_the_greeter_first_maps
- cargo:greeter_flag_makes_a_login_screen_session
- cargo:help_documents_greeter_mode
- cargo:a_spent_greeter_budget_fails_the_unit
- cargo:the_greeter_publishes_only_its_display
- cargo:the_login_screen_runs_what_gnomes_gdm_mode_has
- cargo:presence_idle_fades_to_black_then_activates
- cargo:presence_idle_and_set_active_drive_the_bus
- cargo:set_active_false_wakes_and_deactivates
- cargo:the_screen_reader_toggle_starts_and_stops_the_compositors_orca
- cargo:commands_reach_the_socket_as_the_schemas_frames_after_hello
- cargo:a_socket_that_cannot_be_dialled_leaves_the_greeter_without_control
- cargo:write_frame_waits_out_a_full_socket_buffer
- cargo:the_keyboard_follows_the_prompts_focus_whatever_the_entry_order
- cargo:the_keyboard_follows_the_current_input_source
- cargo:the_banner_shows_gnomes_text_or_file
- cargo:the_logo_shows_only_when_named
- cargo:disable_restart_buttons_hides_every_action_and_the_button
- cargo:only_a_hardware_session_offers_power_actions
- cargo:catalogs_come_from_the_first_data_dir_that_has_them
- proof:G-GREETER-MULTISTEP
- proof:G-GREETER-SWITCH-RETURN
- proof:G-GREETER-CONFLICT
- proof:G-GREETER-CONFLICT-TIMEOUT
- proof:G-GREETER-SMARTCARD
- proof:G-GREETER-CHOICE-LIST
- proof:G-GREETER-WEB-LOGIN
- proof:G-GREETER-PASSKEY
- proof:G-GREETER-SSSD-SMARTCARD
- proof:G-GREETER-PASSWORD-EXPIRED
- proof:G-GREETER-POLICY-AUTH
- proof:G-GREETER-TIMED-LOGIN
- proof:G-GREETER-TIMED-LOGIN-PROMPT
- cargo:access_denied_is_gdms_refusal_only
- cargo:unoffered_default_session_falls_back_to_tuna
- cargo:reauthentication_channels_are_opened_for_running_sessions_only
- cargo:calls_go_out_one_at_a_time_in_order
- cargo:begins_for_a_user_ask_for_the_users_channel_and_the_rest_follow
- cargo:access_denied_verifies_on_the_greeters_channel
- cargo:a_replaced_reauthentication_channel_is_closed_but_never_the_greeters
- cargo:a_closed_channel_is_the_greeters_or_a_users
- cargo:an_unanswered_dialog_times_out_after_a_minute
- cargo:a_closed_dialogs_timer_does_nothing
- cargo:the_conflicting_sessions_end_starts_the_login_and_stops_the_timer
- cargo:the_banner_names_who_and_where
- cargo:sssd_passkey_without_the_key_asks_for_it
- cargo:sssd_passkey_pin_then_touch_replies_json
- cargo:sssd_passkey_warns_only_of_its_last_three_attempts
- cargo:sssd_smartcard_lists_certificates_then_asks_the_pin
- cargo:sssd_web_login_follows_priority_and_replies_json
- cargo:golden_passwords_are_asked_and_answered
- cargo:golden_smartcards_ask_the_pin_and_name_the_certificate
- cargo:golden_passkeys_ask_the_pin_then_the_touch_and_echo_the_challenge
- cargo:golden_web_logins_show_the_dialog_and_done_replies
- cargo:an_expired_golden_web_login_is_requested_again
- cargo:a_denied_switchable_answer_begins_the_service_again
- cargo:a_keypad_readers_pin_is_left_to_the_reader
- cargo:a_keypad_certificate_among_several_is_chosen_first
- cargo:an_expired_sssd_password_is_changed_through_pam_queries
- cargo:only_the_password_mechanism_takes_the_expiry_notice
- cargo:a_second_query_after_the_password_is_the_next_step
- cargo:smartcard_changes_restart_only_the_smartcard_mechanism
- cargo:tokens_report_insertions_like_smartcard_manager
- cargo:legacy_choice_lists_answer_with_select_choice
- cargo:password_policy_leaves_smartcard_without_a_username
- cargo:missing_switchable_service_cascades_to_password
- cargo:the_schemas_defaults_are_the_default_policy
- cargo:allowed_failures_leaves_at_least_one_try
- cargo:failures_allow_one_try_and_mistyped_keys_read_as_zero
- cargo:a_reset_lands_on_the_list_the_question_or_no_user
- cargo:login_options_select_the_first_mechanism_and_start_it
- cargo:no_mechanism_is_chosen_while_an_answer_is_checked
- cargo:users_with_a_session_are_ringed
- cargo:only_a_return_to_an_active_login_screen_starts_over
- cargo:long_delays_wait_for_five_idle_seconds
- proof:G-INITIAL-SETUP
- proof:G-INITIAL-SETUP-LOGIN
- proof:G-INITIAL-SETUP-PANEL
- proof:G-INITIAL-SETUP-A11Y
- proof:G-INITIAL-SETUP-NO-LAUNCH
- proof:G-INITIAL-SETUP-OSK
- proof:G-INITIAL-SETUP-ORCA
- cargo:the_on_screen_keyboard_hears_the_compositor_and_types_through_it
- cargo:effects_become_compositor_input_like_keyboard_controller
- cargo:the_setting_or_touch_mode_enables_the_keyboard
- cargo:initial_setup_flag_restricts_like_the_login_screen_with_only_a_panel
- cargo:initial_setup_supervises_the_greeter_as_a_panel_it_can_lose
- cargo:a_session_without_an_overview_refuses_to_open_one
- cargo:only_the_compositors_initial_setup_value_selects_the_panel
- cargo:the_panel_is_gnome_initial_setups
- cargo:nothing_in_the_greeter_starts_a_program
- cargo:the_indicator_shows_when_always_shown_or_while_a_toggle_is_on
- cargo:the_screen_reader_key_grabs_super_alt_s_in_every_mode
- cargo:frames_are_whole_messages_however_they_arrive
- cargo:a_grabbed_accelerator_reaches_its_handler

**Evidence:**

Added to v1 by the owner on 2026-11-16 ([ADR 0008](../adr/0008-v1-beta-track-and-release-scope.md) item 6, epic [#1164](https://github.com/tuna-os/tuna-desktop/issues/1164)).
GNOME 51: gdm's greeter is `gnome-shell --mode=gdm` (`js/gdm/loginDialog.js`, `authPrompt.js`, `util.js` over libgdm's `GdmClient`/`UserVerifier`/`Greeter`), started as `org.gnome.Shell@gdm.service` in `gnome-session@gnome-login.target`.
Published images log in through that GNOME Shell greeter (V-GREETER-LIST, V-GDM-LOGIN) unless they ship the Tuna one, as the 2026-12-25 `marlin:tuna-testing` image (`sha256:e6547100…`) does on GDM 49 or newer from tuna-os/tunaos#6203; run 52008886257 (digest `sha256:e6547100…`, package `tuna-desktop 1.0.0beta.4-1`, harness e6b86789e) measured `V-GREETER-TUNA`, `V-GREETER-LIST`, `V-GDM-FALLBACK` and `V-GDM-LOGIN` passing on 5/5 boots, but the run failed on other strict gates and `V-LOGOUT` was never reached, so the published image is not qualified. The bare `marlin:tuna` tag keeps GNOME Shell's greeter until stable promotion. `marlin-tuna-nightly` qualifies an image with its release tag's harness or the `published-harness` pin. e6b86789e predates the AdwSwitchRow fix (4746e32a2) for `V-NOTIFY-SETTINGS`, and main's harness asserts features the 1.0.0beta.4 image lacks (Alt+F2 `r`, `V-A11Y-RESTART`), so the pin must not move to e6b86789e or later for it; full qualification and the return to the Tuna greeter after logout wait for a new release tag, a rebuilt `marlin:tuna-testing` image and fixes for any remaining gate failures; see [marlin-tuna-nightly.md](../marlin-tuna-nightly.md).
`tuna-compositor --greeter` with `tuna-greeter` ([greeter.md](../greeter.md)) shares the lock screen's AuthPrompt flow (P-LK-02) and passes `scripts/tuna-greeter-proof` nested only, from the source build (gtk-shell job) and from the installed `.deb`'s own `/usr/bin` binaries (journey job; both runs' gates must pass), against a GDM 51 and AccountsService mock on a private system bus: user list with AccountsService avatars and live add/remove, Not listed?, `gdm-password` with GDM's failure text and `allowed-failures`, the caps-lock warning, session type with GDM's default (Tuna), `StartSessionWhenReady` after `SessionOpened`, reconnecting when GDM closes the channel, greeter supervision and `READY=1`;
multi-step auth (Back at step 2 resets softly);
user switching (the logged-in ring, `OpenReauthenticationChannel` and GDM's switch, `AccessDenied` falling back to the greeter's channel);
the conflicting-session dialog with its 60 s timeout;
smartcard (`gdm-smartcard`, gsd-smartcard insertion, ChoiceList certificates, the PIN);
SSSD's switchable auth (web login, passkey insert/PIN/touch, smartcard certificates, an expired password's change);
timed login on the row and, under `disable-user-list`, on the prompt;
and the login screen's chrome on GDM 51.1.1's own `org.gnome.login-screen` schema: `enable-password-/smartcard-/switchable-authentication` and `allowed-failures` followed live, `disable-user-list` read at start, banner (text or file), logo and `disable-restart-buttons` read at start and followed live, only the gdm mode's services and its idle shield (presence-idle fade, `ActiveChanged`, wake on input with `SetActive(false)` deactivation), input sources (localed's, or the greeter user's), the accessibility menu's ten toggles and their effects, quick settings with logind's power actions on hardware only and the end-session dialog, and gnome-shell's translations in the system locale (a German login screen from a msgfmt-compiled catalog).
G-GREETER-ORCA runs in the orca-speech job (`--orca-only`), which has Orca 50.
Fingerprint follows GDM 51: re-authentication only, never on the login dialog (not offered, as GNOME).
Both packages ship `tuna-greeter` beside the compositor with `tuna-greeter.service` and the gnome-login drop-in inactive (`scripts/check-deb-clean-install` with `scripts/lib/deb-clean-install-tests.py`, arch-package's installed smoke).
Not yet: a real GDM login, and a FIDO2 token's insertion restarting the passkey prompt (GNOME's udev `hidraw` watch);
the chrome's deviations from GDM 51 are in [greeter.md](../greeter.md) GNOME Initial Setup without GNOME Shell (#1430, #1442): `tuna-compositor --initial-setup` hosts gnome-initial-setup's gnome-session session with the login screen's restrictions, as GNOME Shell's `initial-setup` mode gives the account-creating `gnome-initial-setup` user no overview, launcher or lock;
`tuna-initial-setup.service` and the inactive `gnome-initial-setup.conf` drop-in mirror the greeter's seam.
The panel registers that session and display with GDM, so GDM does not start a login screen over the new user's session after gnome-initial-setup logs them in (#3586, G-INITIAL-SETUP-LOGIN against the GDM mock).
Its only supervised client is `tuna-greeter` in initial-setup mode, which draws the panel of gnome-initial-setup 51.1's `data/initial-setup.json` (no Activities or clock; the accessibility indicator, the keyboard indicator and quick settings, over gnome-shell 51.1's `restrictive` mode): the login screen's ten accessibility toggles and their effects, Super+Alt+S (also at the login screen), and nothing that starts a program;
GNOME Shell's session on-screen keyboard, which Screen Keyboard enables and which types into gnome-initial-setup's fields, password fields included, through the compositor (#1503) (G-INITIAL-SETUP, -LOGIN, -PANEL, -A11Y, -NO-LAUNCH, -OSK nested in gtk-shell; G-INITIAL-SETUP-ORCA on orca-speech's Orca 50).
Not yet: real gnome-initial-setup under GDM.
Orca's speech at the login screen on the installed image is read by V-RUNA-LOGIN-ORCA: the password prompt and its refusal are spoken and the typed password is not.
A passkey added on this computer logs in through the service `gdm-passkey`, which GNOME 51 does not have ([login-passkeys.md](../login-passkeys.md)); V-RUNA-LOGIN-PASSKEY tries it with the real GDM and pam_u2f and an emulated key.
