# P-LK-01

**Behavior:** Idle blanks then locks; password unlocks; nothing leaks while locked

**Status:** pass

**Owner:** 24-hour/hardware idle and suspend coverage remains in the release matrix (#583, #1049) The pointer shows on the lock screen once a lock surface is up: the arrow until it is on the lock surface, then only the lock client's cursor, never a pre-lock window's, grab or busy cursor; locked input reaches a lock surface at its own output's origin (G-LOCK-POINTER, #1879). Open, not accepted: in P-NT-03's paired GNOME 51 capture (run 52440637685, states 27, 27b and 27c) Tuna's clock, date and "Click or press a key" still sit 10 px lower, and its blurred wallpaper still shows the hexagon shapes more distinctly.

**Tests:**

- cargo:lock_command_engages_and_unlock_restores
- proof:G-LOCK-POINTER
- cargo:the_lock_screen_draws_the_pointer_once_it_is_up
- cargo:the_lock_screen_shows_the_arrow_or_the_lock_client_s_cursor
- cargo:actual_main_runtime_pam_conversation_relay
- cargo:actual_runtime_epoch_invalidation_and_public_sync_unlock
- cargo:pam_unlock_accepts_the_right_password_and_nothing_else
- cargo:modifier_releases_during_lock_do_not_turn_unlocked_clicks_into_moves
- cargo:swallowed_accelerator_release_clears_physical_pressed_state
- cargo:same_focused_window_click_restores_keyboard_after_lock_ownership
- proof:G-SUSPEND-LOCK
- proof:G-IDLE-FADE
- proof:G-LOCK-BACKGROUND
- proof:G-UNLOCK
- proof:G-LOCK-FOCUS
- cargo:consumed_release_is_absent_from_the_next_keyboard_enter
- cargo:consumed_modifier_release_updates_the_next_forwarded_key_without_focus_change
- cargo:idle_fade_then_activity_cancels_without_unlocking_a_lock
- runa:idle_lock_follows_gnome_keys
- proof:G-LOCK-KEY
- proof:G-LOCK-KEY-SHELL-BUSY
- proof:G-LOCK-KEY-SETTING
- cargo:a_key_that_locks_asks_once_and_is_reported_to_nobody
- cargo:a_lock_key_nobody_grabbed_locks_all_the_same
- proof:G-LOCK-FIRST-PRINTABLE
- proof:G-LOCK-WITH-MENU-OPEN
- cargo:locking_dismisses_the_grab_and_unlock_never_returns_to_the_menu
- cargo:an_app_popup_grab_outlives_the_lock_and_gets_the_keyboard_back
- proof:G-SCREENSAVER
- proof:G-DBUS-LOCK
- proof:G-MEDIA-LOCK
- proof:G-POINTER-TRACE-PRIVATE
- proof:G-IME-TRACE-PRIVATE
- proof:V-LOCK
- proof:V-AUTH-FAIL-CLOSED
- proof:V-SLEEP-DELAY-INHIBITOR
- proof:V-SUSPEND-UNLOCKED
- proof:V-SUSPEND-LOCKED-FRAME
- proof:V-SLEEP-AUTH-FAIL-CLOSED
- proof:V-SLEEP-FRESH-AUTH
- proof:V-SUSPEND
- proof:V-NORMAL-INPUT-FAIL-CLOSED
- proof:V-CAPTURE-INPUT-FAIL-CLOSED
- proof:V-VT-FAIL-CLOSED
- proof:V-VT-KEYS-LOCKED
- proof:V-SHELL-FAIL-CLOSED
- cargo:stationary_pointer_press_enters_the_lock_surface_before_delivery
- cargo:lock_pointer_enter_never_steals_a_held_grab
- cargo:logind_lock_and_unlock_reach_the_compositor_and_the_hint_follows_the_lock
- cargo:logind_unlock_ends_the_lock_and_strands_the_attempt_in_flight
- cargo:actual_runtime_grants_only_the_shell_lock_and_input_reaches_only_its_curtain
- cargo:lock_takes_the_keyboard_at_once_and_unlock_hands_it_back
- cargo:destroying_a_granted_lock_without_unlock_is_an_error_and_never_unlocks
- cargo:a_finished_lock_does_not_reserve_its_output_for_the_next_lock
- proof:V-LOCKED-HINT
- proof:V-GSD-POWER-IDLE
- proof:V-UNLOCK-WAKE
- proof:V-RUNA-LOCK
- proof:V-RUNA-LOCK-CRASH
- proof:V-RUNA-SUSPEND-MENU
- proof:V-RUNA-SUSPEND-LID
- proof:V-RUNA-LOCK-MONITORS
- proof:V-RUNA-NO-SECRETS
- proof:S-RUNA-LOCKS
- proof:S-RUNA-POLICY

**Evidence:**

`crates/compositor/tests/lock.rs`;
unlock through PAM (`tuna-lock` service);
the actual nested runtime unlocks only through `Runtime::apply_verified_unlock`: a wrong PIN, a cancel and a stale lock epoch stay locked, and fresh correct answers hand the shell its session back intact (`crates/compositor/tests/auth_owner_runtime.rs`, gtk-shell job step "Prove password origin and epoch ownership in the actual nested runtime");
locks before sleep;
the idle fade and lock follow GNOME's screenShield.js (`crates/compositor/src/lock.rs`, G-IDLE-FADE);
the lock curtain, unlock prompt and blurred background are recorded against GNOME 51 in `docs/gnome-parity.md`.
A lock surface mapped under a pointer that had not moved since used to get no pointer focus, so the first click, drag or scroll on the lock screen was lost (or, with focus left on a window, sent behind the lock);
the pointer now enters the lock surface before a press or scroll unless a held button keeps its grab (`windows.rs` `lock_input`, #502).
Keyboard focus leaves the application as the session locks (the lock surface, or nobody without one), not at the first key, and returns to the focused window on unlock (#729).
The compositor follows the user's `screensaver` keys itself and locks on them, without waiting for the shell (`crates/compositor/src/lock_shortcut.rs`; `scripts/tuna-prompt-entries-proof`).
Locking with a shell menu open (the date menu, quick settings) once left the menu's popover grab alive behind the lock, and GTK sent every key and click of the lock screen to the hidden menu until Escape closed it (beta.3 qualification);
as GNOME's lock closes its own menus, the lock now sends `popup_done` to every grabbed popup of the supervised shell, and the shell's lock windows sit in their own GTK window group, so no other window's grab can hold their input (`State::dismiss_shell_popup_grab_for_lock`, `lock.rs`, G-LOCK-WITH-MENU-OPEN).
An application's popup grab outlives the lock, as GNOME's modal stage grab revokes it without dismissing it: the lock holds the keyboard meanwhile and the popup has it again after unlock (S-LOCK-GRAB).
The actual nested runtime refuses a non-shell client's ext-session-lock and engages the shell's, and real host input under Xvfb reaches only the lock surface, or nothing when the lock client lost it (`crates/compositor/tests/session_lock_runtime.rs`, check job).
On the Marlin image (marlin-vm, CI run 38878636595, and the published image, nightly 38844351544), Super+L locks and PAM unlocks (V-LOCK);
real pam_deny, a stale pre-sleep PAM result, VT switching and a killed lock UI all stay locked, and ordinary keys, capture and virtual-keyboard clients are refused while locked (`scripts/tuna-vm-lane`, `docs/vm-lifecycle.md`).
As GNOME 51's screenShield.js does, logind's `LockedHint` is yes while locked and no after unlock, and the session's logind `Lock`/`Unlock` signals (`loginctl lock-session`/`unlock-session`) lock and unlock, unless the lockdown disables locking (`crates/compositor/src/logind_session.rs`, V-LOCKED-HINT, #846).
Every unlock emits `WakeUpScreen` before `ActiveChanged(false)` (`_continueDeactivate`, #1194), so on the Marlin image an unlock with no input, `loginctl unlock-session` after gsd-power blanked a Super+L lock, brings PowerSaveMode back to 0 and frames advance (V-UNLOCK-WAKE, `scripts/lib/vm_unlock_wake.py`).
Idle on the installed image (V-GSD-POWER-IDLE; main marlin-vm run 43698158084 at `30e46799e` and the published-flavor nightly 43636982023, which also pass every V-* gate cited here): with idle-delay 20 s and no input, gsd-power's own SetDimming(true) dims, the session locks and gsd-power's PowerSaveMode=3 blanks the output (both seen in the compositor snapshot 27 s into the idle stretch), a key wakes it to 0 and undims, and the password unlocks.
The Corral `daily-driver` journey run 2 on beta.3 (`ghcr.io/tuna-os/marlin@sha256:f7859108…`, 2026-11-14, PR #1144) passed steps `lock` (Super+L: ScreenSaver active, LockedHint yes, and the lock withdraws a granted ScreenCast portal stream), `unlock-refused` (a wrong password stays locked) and `unlock`;
the beta.2 → beta.3 upgrade proof run 1 (`tuna-corral-journey --upgrade-to`, 2026-11-14T20:50Z, runner sha256 `55d1bd05…`) passed `target-shell-crash-locked` (a SIGKILLed shell while locked leaves LockedHint yes, the restarted shell reads the lock and the password unlocks with the apps still connected).
Locking an unlocked desktop on PrepareForSleep is proven on the Marlin image too: the VM lane's first real suspend starts from the unlocked desktop and must wake already locked, with a locked frame scanned out before logind's sleep delay inhibitor is released (V-SLEEP-DELAY-INHIBITOR, V-SUSPEND-UNLOCKED, V-SUSPEND-LOCKED-FRAME in `docs/vm-lifecycle.md`, #1170)
On the installed Marlin image: Runa's lock screen refuses a wrong password, stays locked when Runa is killed, shows nothing of the app behind it after either suspend or on a monitor that is plugged in, and leaves no password in the journal (V-RUNA-LOCK, V-RUNA-LOCK-CRASH, V-RUNA-SUSPEND-MENU, V-RUNA-SUSPEND-LID, V-RUNA-LOCK-MONITORS, V-RUNA-NO-SECRETS, `runa/vm/drive`).
In a headless Runa session: a wrong password, no password, shortcuts, and a shell that is stopped or killed leave the session locked and the app covered (S-RUNA-LOCKS, `runa/locks`).
In a headless Runa session: the session locks by itself and at another program's request, and no program can unlock it (S-RUNA-POLICY, `runa/policy`).
