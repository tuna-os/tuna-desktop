# P-SY-12

**Behavior:** Switch User from the system menu

**Status:** partial

**Owner:** —

**Tests:**

- runa:switch_user_needs_multiple_users_and_multi_session
- runa:lockdown_hides_switch_user
- runa:an_existing_greeter_session_is_activated_before_creating_one
- runa:the_unlock_dialog_offers_another_user_when_the_seat_can_switch
- runa:the_login_screen_waits_for_the_lock_and_comes_once
- runa:a_refused_or_late_lock_does_not_switch
- proof:G-LOCK-OTHER-USER
- proof:G-SWITCH-USER-LOCK
- proof:S-RUNA-LEAVING

**Evidence:**

Implemented in #1055 (`crates/shell-common/src/user_switch.rs`) following systemActions.js and libgdm.
Hardware sessions only;
never exercised against a real GDM with two accounts.
The unlock dialog's "Log in as another user" button follows unlockDialog.js `_otherUserButton` (`crates/shell-gtk/src/lock.rs`): shown beside the prompt while the seat can switch, AccountsService has several users (`HasMultipleUsers`), `org.gnome.desktop.screensaver user-switch-enabled` is on and `disable-user-switching` allows it, bottom right as UnlockDialogLayout places it, scaled and faded with the prompt;
it calls the same libgdm `goto_login_session` path and cancels the prompt.
G-LOCK-OTHER-USER clicks it in the nested session against a mocked logind and AccountsService: the button is absent for a single user and on the clock and appears live with the second user, the click calls `ActivateSessionOnSeat` for GDM's login session, and the session stays locked.
The menu row goes to the login screen once the compositor reports the session locked, and gives up after five seconds without that.
G-SWITCH-USER-LOCK presses it in the same nested session: it locks and activates GDM's login session once; with the compositor stopped it gives up and switches nothing, nor does the lock that comes late; with `disable-lock-screen` set it switches without locking, as GNOME does.
Neither has a two-account GDM journey in the nested proof.
([#1039](https://github.com/tuna-os/tuna-desktop/issues/1039))
In a headless Runa session: Switch User shows with a second user, locks before the login screen comes, and gives up without a lock (S-RUNA-LEAVING, `runa/leaving`).
