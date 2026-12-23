# P-SY-12

**Behavior:** Switch User from the system menu

**Status:** partial

**Owner:** —

**Tests:**

- cargo:switch_user_needs_multiple_users_and_multi_session
- cargo:lockdown_hides_switch_user
- cargo:an_existing_greeter_session_is_activated_before_creating_one
- cargo:the_unlock_dialog_offers_another_user_when_the_seat_can_switch
- proof:G-LOCK-OTHER-USER

**Evidence:**

Implemented in #1055 (`crates/shell-gtk/src/user_switch.rs`) following systemActions.js and libgdm.
Hardware sessions only;
never exercised against a real GDM with two accounts.
The unlock dialog's "Log in as another user" button follows unlockDialog.js `_otherUserButton` (`crates/shell-gtk/src/lock.rs`): shown beside the prompt while the seat can switch, AccountsService has several users (`HasMultipleUsers`), `org.gnome.desktop.screensaver user-switch-enabled` is on and `disable-user-switching` allows it, bottom right as UnlockDialogLayout places it, scaled and faded with the prompt;
it calls the same libgdm `goto_login_session` path and cancels the prompt.
G-LOCK-OTHER-USER clicks it in the nested session against a mocked logind and AccountsService: the button is absent for a single user and on the clock and appears live with the second user, the click calls `ActivateSessionOnSeat` for GDM's login session, and the session stays locked.
The menu row is unit-tested only, and neither has a two-account GDM journey.
([#1039](https://github.com/tuna-os/tuna-desktop/issues/1039))
