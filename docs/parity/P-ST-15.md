# P-ST-15

**Behavior:** Parental-controls session limits (malcontent-timerd): warning, lock at the limit, refused unlock and parent extension

**Status:** pass (nested)

**Owner:** Deliberate: GNOME reports a period of use when it ends; Tuna also reports the open one every 5 min, so a crash or a killed shell loses at most that much. The run dialog's internal commands follow session limits only, not GNOME's app filter too: Tuna has none ([P-OV-05](P-OV-05.md)); owner: shell.

**Tests:**

- proof:G-WELLBEING-PARENTAL
- proof:G-POLKIT-LOCKED
- proof:LOCK-POLKIT
- cargo:polkit_lock_screen_shows_only_the_extend_action
- cargo:polkit_deferred_requests_are_shown_oldest_first_after_the_unlock
- cargo:polkit_cancelling_a_deferred_cookie_drops_only_that_request
- cargo:polkit_deferred_request_does_not_block_extend
- cargo:polkit_open_dialog_waits_first_in_line_when_the_session_locks
- cargo:polkit_extend_dialog_follows_the_lock_and_ends_with_it
- cargo:parental_limit_warns_at_exactly_sixty_seconds
- cargo:parental_limit_warns_when_poll_crosses_sixty_second_threshold
- cargo:parental_limit_reaches_deadline_and_refuses_unlock
- cargo:parental_limit_extension_clears_hard_lock
- cargo:parental_limit_falls_back_when_timerd_is_absent_or_disabled
- cargo:parental_limit_disabling_limits_releases_hard_lock
- cargo:parental_limit_removed_estimate_releases_hard_lock
- cargo:parental_limit_stays_locked_when_timerd_disappears
- cargo:parental_limit_release_removes_reached_notice
- cargo:parental_limit_warns_again_when_limits_or_timerd_return
- cargo:parental_limit_estimate_changes_inside_the_window_do_not_warn_again
- cargo:parental_limit_locks_when_timerd_disappears_after_an_unpolled_deadline
- cargo:parental_limit_short_extension_warns_and_can_lock_again
- cargo:parental_limit_logs_each_loss_of_timerd_once
- cargo:parental_limit_locks_the_screen_once_at_the_limit_not_at_the_warning
- cargo:parental_limit_release_does_not_lock_and_the_extended_deadline_locks_again
- cargo:parental_limit_already_passed_at_session_start_locks_on_the_first_poll
- cargo:parental_limit_losing_timerd_after_the_limit_does_not_lock_again
- cargo:parental_limit_verdict_is_unknown_until_the_feed_answers
- cargo:parental_limit_verdict_holds_from_the_limit_until_its_release
- cargo:parental_limit_reaches_the_compositor_before_the_lock
- cargo:parental_limit_unconfirmed_verdict_is_retried_soon
- cargo:parental_limit_shield_follows_the_verdict_even_if_it_cannot_be_sent
- cargo:parental_lock_has_one_correlated_request_and_retries_a_lost_reply
- cargo:parental_lock_is_sent_again_after_a_reconnect
- cargo:parental_lock_is_not_sent_to_a_compositor_without_it
- cargo:set_parental_lock_is_applied_and_handed_over_once
- cargo:parental_lock_reaches_the_poll_outcome_once_and_a_disconnect_sends_nothing
- cargo:parental_limit_refuses_verified_and_logind_unlocks_until_cleared
- cargo:actual_main_runtime_pam_conversation_relay
- cargo:a_nested_session_follows_logind_only_for_a_proof_with_its_own_bus
- cargo:malcontent_limit_type_enables_session_limits
- cargo:malcontent_limit_type_of_another_type_is_unreadable
- cargo:malcontent_estimate_is_the_login_sessions_end
- cargo:malcontent_estimate_without_a_login_session_entry_has_no_limit
- cargo:malcontent_estimate_zero_end_is_passed_only_when_reached
- cargo:malcontent_estimate_of_another_type_is_unreadable
- cargo:malcontent_estimate_out_of_range_times_saturate
- cargo:malcontent_feed_drops_stale_replies
- cargo:malcontent_feed_asks_timerd_only_while_limits_are_enabled
- cargo:malcontent_feed_keeps_the_policy_when_a_later_read_fails
- cargo:malcontent_session_limits_stay_on_until_a_read_finds_them_off
- cargo:parental_session_limits_disable_the_internal_commands
- cargo:malcontent_feed_refetches_when_the_policy_changes_with_limits_on
- cargo:malcontent_feed_retries_a_policy_read_that_may_succeed_later
- cargo:malcontent_errors_tell_a_missing_service_from_a_failed_call
- cargo:malcontent_feed_reports_an_absent_timerd_and_asks_again
- cargo:malcontent_feed_keeps_the_estimate_when_a_read_before_the_deadline_fails
- cargo:malcontent_feed_retries_a_failed_read_at_the_next_session_start
- cargo:malcontent_feed_retry_delays_grow_to_a_bound
- cargo:malcontent_feed_refetches_once_at_each_next_session_start
- cargo:malcontent_extension_is_requested_for_the_login_session
- cargo:malcontent_extension_response_carries_the_answer_and_the_cookie
- cargo:malcontent_extension_has_one_request_under_way
- cargo:malcontent_extension_can_be_asked_for_again_after_a_failure
- cargo:malcontent_usage_spans_follow_the_active_edges
- cargo:malcontent_usage_ends_at_the_last_poll_before_a_suspend
- cargo:malcontent_usage_clock_step_shifts_unsent_spans
- cargo:malcontent_usage_never_ends_after_the_current_sample
- cargo:malcontent_usage_clock_switch_starts_a_new_span
- cargo:malcontent_usage_sends_nothing_while_limits_are_off
- cargo:malcontent_usage_enabling_limits_reports_the_open_span_only
- cargo:malcontent_usage_does_not_resend_accepted_time
- cargo:malcontent_usage_checkpoints_every_five_minutes
- cargo:malcontent_usage_failure_keeps_spans_and_success_clears_them
- cargo:malcontent_usage_has_one_call_in_flight
- cargo:malcontent_usage_invalid_record_drops_the_batch
- cargo:malcontent_usage_continues_with_history_disabled
- cargo:malcontent_usage_announced_estimates_do_not_record
- cargo:malcontent_usage_shutdown_sends_what_is_left
- cargo:malcontent_usage_argument_is_an_array_of_login_session_records
- proof:V-RUNA-SCREEN-TIME

**Evidence:**

`crates/shell-gtk/src/wellbeing.rs` models `GetEstimatedTimes("login-session")` and `EstimatedTimesChanged` as a pure state machine;
the GTK wellbeing runtime consumes its events, posting a 60 s warning and a reached notice separate from the wellbeing ones (P-ST-02).
Reaching the limit also locks the screen once, through the compositor's `Lock` command. `disable-lock-screen` denies that command, but is the user's own key to set, so the compositor also locks by itself when it hears that the limit is reached (`G-WELLBEING-PARENTAL`, `runa/parent`).
While the limit is reached the compositor refuses to unlock, both after a successful authentication and on logind's `Unlock` (`unlock_decision` in `crates/compositor/src/lock.rs`):
the shell sends its verdict as `SetParentalLock` (control protocol 0.95) before the `Lock`, and only an explicit release clears it, so a shell that crashes or restarts does not.
A restarted shell sends nothing until AccountsService or timerd has answered.
From the same verdict the lock screen shows GNOME's shield (`crates/shell-gtk/src/lock_shield.rs`) on every monitor in place of the password entry, also while the compositor has not been told yet.
The shield takes no text and no Return, and Login Options is hidden, while the power menu and the switch-user button stay usable by keyboard; a verification already under way goes on underneath, for the compositor to refuse.
Its Ignore, which is never focused automatically, asks timerd for an extension of the parent's choosing (`RequestExtension`), one request at a time;
a refusal, a failed call, timerd leaving or the release makes it work again, and a grant releases nothing by itself: only the new estimate does.
Nothing unlocks it automatically: after an extension the session stays locked until the user authenticates.
`unlock_allowed()` stays false until timerd reports an extended deadline, no limit, or limits disabled;
losing timerd keeps the limit, also when the deadline passed before the loss was noticed.
`crates/shell-gtk/src/malcontent.rs` feeds it asynchronously from the system bus: `LimitType` of `com.endlessm.ParentalControls.SessionLimits` on the user's AccountsService object, and malcontent-timerd's estimate, which is requested only while limits are enabled, and again after every policy change, since a timerd that has exited idle announces none.
A call timerd fails to answer keeps the last estimate;
failed calls are retried after 5 s, doubling up to 5 min.
While limits are on, `crates/shell-gtk/src/malcontent_usage.rs` reports active time with `RecordUsage` when a period ends, before each estimate read that timerd did not announce, every 5 min of continuous use and at shutdown;
it does not depend on `history-enabled`.
`G-WELLBEING-PARENTAL` drives that path with AccountsService and timerd stubs and asserts that timerd is neither asked nor sent usage while limits are off, that usage is recorded once they are on, also with the history off, without a feedback loop or a refused record, the warning, the reached state, the screen lock it causes and the shield there with its Ignore and without a password entry, that typing the right password into it neither unlocks nor asks for more time, that Ignore sends one request until the parent answers, that a refusal keeps the limit and the shield, that a granted extension gives the password entry back, that losing timerd or a failed call keeps the limit, its release by an extension, a policy edit with limits still on and the retry after a failed call, and that the session stays locked after each release until the password is typed.
Its timerd stub asks polkit nothing: the approval dialog itself is proven by `G-POLKIT-LOCKED`, and over the shield by `LOCK-POLKIT`.
`crates/compositor/tests/auth_owner_runtime.rs` has the actual runtime refuse, at the limit, both a conversation PAM accepted and logind's `Unlock`, and unlock after the release;
without the limit the same `Lock` and `Unlock` signals lock and unlock it.
That logind is a stub on a private bus, which a nested compositor follows only when a proof asks for it (`TUNA_PROOF_LOGIND_SESSION`), not a real one.
The polkit agent (`crates/shell-agents/src/polkit.rs`, its dialog in `crates/shell-gtk/src/polkit.rs`) follows the lock: while the session is locked, only `org.freedesktop.Malcontent.SessionLimits.Extend`, the parent's approval, is asked for, in a modal dialog inside the lock window, and only once the limit is reached: before that the lock screen has a password entry, whose keys the dialog would take;
answering it unlocks nothing, and every other request waits unanswered for the unlock.
`G-POLKIT-LOCKED` drives the waiting in the nested session with a stand-in helper.
The on-screen keyboard still types only into the unlock prompt, so that dialog needs a hardware keyboard.
While session limits are on, reached or not, the run dialog (`crates/shell-gtk/src/run_dialog.rs`) runs its internal commands `r` and `restart` as ordinary command lines, as GNOME does under parental controls;
it goes by the last policy read, so losing timerd or AccountsService does not bring them back.
`G-WELLBEING-PARENTAL` types `r` there with limits on: the dialog says "Command not found" and the shell keeps running.
Runa Tuna runs the same files for the limits and for which polkit requests wait, with a shield of its own; `runa/parent` checks them in a session with the same stand-ins.
On the installed Marlin image: The real malcontent locks Runa's session at the limit, and a parent gives more time through the real polkit (V-RUNA-SCREEN-TIME, `runa/vm/drive`).
