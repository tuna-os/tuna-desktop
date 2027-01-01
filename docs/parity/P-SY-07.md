# P-SY-07

**Behavior:** End session: Suspend, Restart…, Power Off…, Log Out with GNOME's 60 s confirmation dialog

**Status:** partial

**Owner:** On the installed image the unlocked suspend presses the shell's Suspend row and reaches real logind through the session manager (V-SUSPEND-MENU); the second suspend (V-SUSPEND) still calls logind, because the session is already locked and the lock screen has no power menu. The Log Out title and countdown follow the real AccountsService record there, including a real name changed while the dialog is open (V-END-SESSION-ACCOUNTS), another user's real logind session is listed by Restart… and followed through a live name and avatar change (V-END-SESSION-USERS), and a confirmed Restart or Power Off reaches real logind (V-RESTART, V-POWER-OFF). Recorded deviations, proven against stubs only: offline updates (gnome-software stub), because Marlin ships no gnome-software offline updates; the low-battery warning (UPower stub), which shows only when updates are to be installed and so cannot appear on Marlin either, a real battery belonging to #1049; and Boot Options (logind stub), as setting the real boot loader menu flag is left to the hardware checks in #1049. No physical hardware. What remains is owned by #1049. (#1049)

**Tests:**

- proof:G-POWER-MENU
- proof:G-INHIBIT-PORTAL
- proof:G-INHIBIT-PORTAL-HOLD
- proof:G-INHIBIT-PORTAL-DIALOG
- cargo:the_inhibit_portal_backend_starts_again_once_the_shells_screen_saver_is_up
- cargo:a_session_that_ends_before_the_screen_saver_leaves_the_backend_alone
- cargo:the_inhibitor_follows_the_flags_and_is_released_when_they_clear
- cargo:logout_and_suspend_map_to_gnome_sessions_weak_inhibitors
- cargo:a_refusal_holds_nothing_and_the_next_change_asks_again
- proof:G-POWER-DIALOG
- proof:G-POWER-OFF
- cargo:nested_sessions_only_offer_log_out
- proof:G-POWER-ESCAPE
- proof:G-SUSPEND-LOCK
- cargo:countdown_text_matches_gnome
- proof:V-SUSPEND
- proof:V-SUSPEND-MENU
- cargo:logind_calls_share_one_connection_until_it_closes
- proof:V-LOGOUT
- proof:V-RESTART-DIALOG
- proof:V-POWER-OFF-DIALOG
- proof:V-QUERY-END-SESSION
- proof:V-END-SESSION-ACCOUNTS
- proof:V-END-SESSION-USERS
- proof:V-RESTART
- proof:V-POWER-OFF
- proof:V-POWER-BUTTON
- cargo:end_session_dialog_types_and_signals_match_gnome_51
- cargo:end_of_session_routes_like_gnome_session_51
- cargo:end_session_errors_carry_gnome_session_names
- cargo:gsd_power_key_shutdown_opens_the_shells_dialog_and_follows_its_answer
- proof:G-END-SESSION-RESTART
- proof:G-END-SESSION-POWEROFF
- proof:G-END-SESSION-LOGOUT
- cargo:power_menu_requests_end_the_session_only_as_the_dialog_confirms
- cargo:menu_rows_ask_the_session_manager_like_system_actions
- cargo:countdown_steps_by_ten_until_the_last_ten_seconds_like_gnome
- proof:G-END-SESSION-USERS
- proof:G-END-SESSION-REALNAME
- proof:G-END-SESSION-ACCOUNT-LIVE
- proof:END-SESSION-USERS-PROMPT
- proof:G-END-SESSION-CLIENTS
- proof:G-END-SESSION-BATTERY
- proof:G-END-SESSION-BOOT-OPTIONS
- proof:G-END-SESSION-ASYNC
- cargo:other_sessions_are_filtered_and_titled_like_gnome_51
- cargo:log_out_names_the_user_by_real_name_like_gnome_51
- cargo:account_changes_are_followed_live_until_dropped
- cargo:quick_account_changes_end_at_the_newest_record
- cargo:low_battery_warning_follows_gnome_51
- cargo:offline_updates_shape_the_dialog_like_gnome_51
- cargo:boot_options_need_logind_yes_or_challenge
- cargo:clients_register_unregister_and_leave_with_their_bus_name
- cargo:registered_clients_are_asked_before_the_dialog_and_may_object
- cargo:gnome_session_ctl_initializes_and_only_a_confirmed_logout_stops_clients
- proof:V-RUNA-SUSPEND-MENU
- proof:V-RUNA-LOGOUT
- proof:V-RUNA-RESTART
- proof:V-RUNA-POWER-OFF
- proof:S-RUNA-LEAVING

**Evidence:**

quick-settings power menu (`crates/shell-gtk/src/power.rs`, with its rules in `end_session.rs`) that, as GNOME Shell 51's `systemActions.js`, asks `org.gnome.SessionManager` (the compositor's `crates/compositor/src/session_manager.rs`, or gnome-session where it runs) for `Suspend`, `Reboot`, `Shutdown` and `Logout(0)`;
the manager suspends through logind's `SuspendWithFlags(SD_LOGIND_SKIP_INHIBITORS)` and routes the rest as gnome-session 51 does (`disable-log-out` → `LockedDown`, `logout-prompt`, logout inhibitors, logout modes) into the shell's `org.gnome.SessionManager.EndSessionDialog` (Open types 0/1/2, `Close`, `Confirmed*`/`Canceled`/`Closed`): GNOME's 60 s countdown shown in its ten-second steps, the applications holding logout inhibitors listed under "Some applications are busy or have unsaved work" (services and non-logout inhibitors left out), Cancel and Escape;
for Restart and Power Off the other users' logind sessions under "Other users are logged in" (greeter, closing and this session left out, at most five, graphical ones by user name and console/remote ones by AccountsService real name, as GNOME 51 titles them);
Log Out's title and countdown name the user by AccountsService's real name (an empty `RealName` falls back to the user name, and without AccountsService the plain "Log Out" strings stay);
while a dialog is open the accounts it names are followed through AccountsService's `Changed`, so a new real name or avatar shows at once, and the other users are listed by user name without waiting for it;
with gnome-software's `org.gnome.Software.OfflineUpdates` reporting an update prepared or scheduled, Restart and Power Off offer "Install pending software updates" (checked unless the battery is low; confirming sets gnome-software's post-update action, a Power Off it accepts reboots to install, and unchecking cancels the update), a scheduled one turns a Restart into GNOME's type-3 "Restart & Install Updates", and UPower's DisplayDevice discharging below 30 % shows "Low battery power: please plug in before installing updates" while updates are to install, live as the battery changes;
where logind's `CanRebootToBootLoaderMenu` answers `yes`/`challenge`, holding Alt swaps Restart for "Boot Options", which sets `SetRebootToBootLoaderMenu(60 s)` before confirming the reboot.
The manager, never the shell, carries the confirmation out (logind `PowerOff(true)`/`Reboot(true)`, a shutdown the shell promoted to a reboot reboots, Log Out ends the compositor, the session leader, through its orderly shutdown as gnome-session's exit ends a GNOME session);
Shutdown/Reboot answer with the dialog's outcome, Logout once it opens, and a newer request supersedes an older one still waiting (private-bus tests).
The GTK proof drives the hardware menu against the compositor's manager and a logind stub on a private system bus that records the calling process: G-END-SESSION-RESTART/-POWEROFF/-LOGOUT see each row reach the manager (dbus-monitor), `Open(type, 0, 60, [inhibitor])`, the listed inhibiting app, the countdown stepping 60 → 50, Cancel leaving the session and logind untouched with the request failed as cancelled, Restart and Power Off reaching logind from the manager's process, and Log Out (last) ending the compositor gracefully;
with the stub's sessions, AccountsService and UPower and a gnome-software stub, G-END-SESSION-USERS, -REALNAME, -BATTERY and -BOOT-OPTIONS see the sessions section, the real name and its fallback, the update box, warning and Restart & Install Updates (hiding once charging, none without updates), and Alt's Boot Options reaching logind from the shell before the manager's Reboot;
with the dialog open, a new real name and avatar set in the AccountsService stub reach the session row and the Log Out title (G-END-SESSION-ACCOUNT-LIVE), and two registered clients are asked `QueryEndSession` before Restart…'s dialog, which lists only the one that objects (G-END-SESSION-CLIENTS);
Suspend reaches logind from the manager and locks on PrepareForSleep (G-SUSPEND-LOCK).
The nested preview offers Log Out only, through its own compositor's manager or, inside a host desktop, a local dialog that ends only this compositor.
Recorded against GNOME 51 in `docs/gnome-parity.md` (Log Out dialog 0.4% off);
on the Marlin image built in CI run 38878636595 (and the published image, nightly 38844351544) logind suspends to a real QEMU S3 state and resumes locked (V-SUSPEND), and Log Out returns to the display manager's greeter (V-LOGOUT; GDM in the current-build lanes since CI run 40977772289; the current-build lane logs out from the shell's power menu by physical keys: Log Out… reaches the compositor's manager as `Logout(0)`, its dialog opens counting down from 60 with Cancel focused, and the session ends only once the countdown confirms);
in the same lane Restart… and Power Off… from the menu open `Open(2, 0, 60, …)` and `Open(1, 0, 60, …)`, step to 50 with the VM, session and logind untouched, and Return on the focused Cancel fails the request as cancelled (V-RESTART-DIALOG, V-POWER-OFF-DIALOG).
There too, every client the session registered and a fixture client are asked `QueryEndSession` before Restart…'s dialog, whose `Open` is given the fixture's refusal as an inhibitor (V-QUERY-END-SESSION);
a `RealName` changed through the real AccountsService while Log Out… is open reaches its title and countdown (V-END-SESSION-ACCOUNTS);
Restart… lists a second account's real logind session, whose new name and avatar reach the open dialog (V-END-SESSION-USERS);
and, last on the boot, Restart… and Power Off… confirmed by physical keys reach real logind through the session manager, the guest coming back with a new boot ID to a painted greeter (V-RESTART) and then QEMU exiting by itself (V-POWER-OFF).
Registered clients (`RegisterClient`, `org.gnome.SessionManager.Client`/`ClientPrivate`) are sent `QueryEndSession(flags)` before the dialog as gnome-session 51 does;
one answering `EndSessionResponse(false, reason)` within one second is listed in the dialog as an inhibitor whose `GetClientId` names it, Cancel sends `CancelEndSession`, and a confirmed logout runs gnome-session 51's END_SESSION and EXIT phases before the compositor exits: `SessionOver`, `EndSession(flags)` (forceful after the dialog) and a wait of at most ten seconds for every client's `EndSessionResponse`, then `Stop`.
A power off or restart keeps the `QueryEndSession` round before the dialog and leaves the rest to logind: gnome-session runs the phases for them too but then quits whatever logind answers, while Tuna's manager is the compositor and stays up until logind takes the session down, so a refused or stubbed power off would leave a session whose clients had acted on `EndSession` (at-spi2-registryd quits on it) or `Stop` (at-spi-bus-launcher).
While a logout ends, `IsSessionRunning` is false and `RegisterClient` fails `NotInRunning`.
`Initialized` (gnome-session-ctl `--signal-init`) starts the session running with `SessionRunning`, once (private-bus tests; a forced logout asks nobody; recorded deviation: a silent client does not object to `QueryEndSession`, and nothing waits for `Initialized`).
Log Out ends the compositor instead of calling logind's `Session.Terminate`: Terminate also signalled GDM's session worker, whose switch back to the login VT logind's VT restore could cancel, leaving no greeter (published nightly runs 40883859027, 40940329310);
gsd-media-keys' power key under `power-button-action` interactive reaches the dialog in the Marlin VM (V-POWER-BUTTON);
apps' logout, user-switch and suspend inhibits through the Inhibit portal (xdg-desktop-portal-gtk, as on GNOME 51) reach the manager, are listed by the logout and power-off dialogs and hold gnome-session's weak logind inhibitor (`gsm_systemd_set_inhibitors`, `crates/compositor/src/session_system_inhibitor.rs`);
the session restarts xdg-desktop-portal-gtk once the shell owns org.gnome.ScreenSaver, since it picks the idle-only fallback when started before (#1532)
On the installed Marlin image: Suspend, Log Out, Restart and Power Off from Runa's power menu are carried out by the real logind, each question can be refused, and the login after either works (V-RUNA-SUSPEND-MENU, V-RUNA-LOGOUT, V-RUNA-RESTART, V-RUNA-POWER-OFF, `runa/vm/drive`).
In a headless Runa session: the question says who else is signed in and which updates will be installed, and Cancel closes it (S-RUNA-LEAVING, `runa/leaving`).
