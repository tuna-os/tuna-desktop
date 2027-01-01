# P-AN-10

**Behavior:** Lock curtain slide, wallpaper crossfade, screenshot flash, hot-corner ripples, startup and monitor-change transitions

**Status:** partial

**Owner:** —

**Tests:**

- cargo:screenshot_flash::tests::white_then_quarter_opacity_at_half_time_and_absent_at_end
- cargo:screenshot_flash::tests::concurrent_feedback_is_bounded_and_lock_clear_is_immediate
- cargo:screenshot_flash::tests::disabled_motion_and_invalid_areas_create_no_feedback
- cargo:screenshot_flash::tests::flashes_match_the_gnome_51_capture
- cargo:the_crossfade_matches_the_gnome_51_capture
- cargo:ripples_match_the_gnome_51_capture
- cargo:a_wallpaper_swap_matches_the_gnome_51_capture
- cargo:the_curtain_lowers_as_in_the_gnome_51_capture
- cargo:the_curtain_lifts_as_in_the_gnome_51_capture
- cargo:a_monitor_change_fades_as_in_the_gnome_51_capture
- cargo:hot_corner_ripples_match_the_gnome_51_capture
- proof:G-SCREENSHOT-FLASH-CLOCK
- proof:G-SCREENSHOT-FLASH-AREA
- proof:G-SCREENSHOT-FLASH-POLICY
- proof:G-SCREENSHOT-FLASH-DENIED
- cargo:screenshot_request::tests::a_direct_screenshot_asks_for_no_flash
- runa:shared::screenshot_request::tests::a_direct_screenshot_asks_for_no_flash
- proof:G-RUNA-SCREENSHOT-COPY
- proof:G-LOCK-SLIDE
- proof:G-STARTUP-REVEAL
- proof:G-WALLPAPER-CROSSFADE
- proof:G-HOT-CORNER-RIPPLES
- proof:G-MONITOR-TRANSITION
- cargo:startup_and_monitor_change_fade_on_gnome_timing
- cargo:startup_holds_until_the_shell_is_ready_or_the_cap
- proof:G-LOCK-CURTAIN-CLOCK
- proof:G-LOCK-CURTAIN-POLICY
- proof:G-LOCK-CURTAIN-DRAG
- proof:G-LOCK-CURTAIN-HINT
- proof:G-LOCK-CURTAIN-TOUCHPAD
- proof:G-LOCK-SWIPE-SECURITY
- cargo:lock_curtain::tests::pages_trade_places_like_unlock_dialog_51
- cargo:lock_curtain::tests::reduced_motion_keeps_only_the_fade
- cargo:lock_curtain::tests::crossfade_is_300_ms_ease_out_quad_from_the_current_value
- runa:shared::lock_curtain_rules::tests::a_drag_moves_nothing_until_16_px_then_follows_each_event
- runa:shared::lock_curtain_rules::tests::pan_velocity_is_clutters_last_150_ms
- runa:shared::lock_curtain_rules::tests::slow_releases_settle_on_the_nearer_page
- runa:shared::lock_curtain_rules::tests::a_flick_reaches_the_other_page_from_a_short_drag
- runa:shared::lock_curtain_rules::tests::a_cancelled_swipe_returns_to_where_it_began
- runa:shared::lock_curtain_rules::tests::touchpad_releases_use_the_touchpad_thresholds
- runa:shared::lock_curtain_rules::tests::touchpad_history_is_gnomes_event_history
- cargo:lock_curtain::tests::touchpad_swipe_follows_gnomes_three_finger_gesture
- cargo:lock_curtain::tests::touchpad_scroll_follows_and_the_stop_ends_it
- runa:shared::lock_curtain_rules::tests::the_hint_follows_touch_mode
- cargo:lock_curtain::tests::the_hint_fades_in_on_clutters_default_ease_and_hides_at_once
- cargo:lock_curtain::gtk_curtain_tests::actual_gtk_curtain_pages_follow_progress_and_policy
- cargo:anim_clock::tests::a_file_freezes_steps_and_releases_the_clock
- cargo:a_finished_finger_scroll_sends_axis_stop
- cargo:lock_surface_alone_hears_touchpad_swipes_and_the_scroll_stop
- cargo:hub_broadcasts_seat_touch_mode_changes_and_hands_newcomers_the_value
- cargo:transitions::tests::the_lock_screen_is_shown_only_once_the_curtain_lands
- cargo:hub_broadcasts_lock_screen_shown_and_hands_newcomers_the_value
- cargo:control::tests::lock_screen_shown_needs_the_lock_and_its_own_landing
- runa:shared::screensaver::tests::active_follows_the_shown_lock_screen
- runa:shared::screensaver::tests::every_confirmed_unlock_wakes_the_screen_first
- cargo:transitions::tests::a_manual_lock_beats_then_fades_to_black_before_going_active
- cargo:transitions::tests::input_during_the_beat_is_ignored_and_during_the_fade_cancels_active
- cargo:transitions::tests::the_beat_is_never_adjusted_and_the_fade_follows_the_motion_policy
- proof:G-LOCK-MANUAL-FADE
- proof:G-STARTUP-ANIM-CLOCK
- proof:G-STARTUP-ANIM-ONESHOT
- proof:G-STARTUP-ANIM-POLICY
- cargo:startup_animation::tests::controls_fade_and_search_falls_over_500_ms_ease_out_quad
- cargo:startup_animation::tests::the_dash_rises_in_the_second_half_second
- cargo:startup_animation::tests::reduced_motion_keeps_only_the_fade
- cargo:startup_animation::tests::animations_off_land_at_once
- cargo:startup_animation::tests::slow_down_stretches_duration_and_delay
- cargo:startup_animation::tests::start_offsets_follow_gnome
- cargo:startup_animation::tests::only_a_login_startup_overview_plays_the_animation
- cargo:the_search_columns_minimum_height_is_its_natural_height
- proof:G-NOTIFY-LOCK
- proof:G-NOTIFY-LOCK-PUSH
- proof:G-NOTIFY-LOCK-MEDIA
- proof:G-LOCK-AUTH-METHOD
- proof:G-LOCK-OTHER-USER
- cargo:background_fingerprint_shows_while_the_reader_is_ready
- cargo:a_fingerprint_that_ends_before_it_is_ready_never_shows

**Evidence:**

Idle shield fade and unlock crossfade animate (`crates/compositor/src/lock.rs`);
the compositor's curtain lowers on lock and lifts after PAM (`crates/compositor/src/transitions.rs`, G-LOCK-SLIDE).
As in screenShield.js `_lockScreenShown`, `org.gnome.ScreenSaver` goes active (GetActive, `ActiveChanged(true)`, `Lock` returning) only once the curtain has landed (new wire `LockScreenShown`), because gnome-settings-daemon blanks the screen on `ActiveChanged(true)`: blanking mid-slide froze the curtain's first frame (clock off screen) on guppy;
G-LOCK-SLIDE checks GetActive is false half way down.
gnome-settings-daemon unblanks only on input or `WakeUpScreen`, so, as `_continueDeactivate` does, every confirmed unlock emits `WakeUpScreen` before `ActiveChanged(false)`: without it `loginctl unlock-session` after a Super+L blank left the unlocked session dark until the next input (marlin-vm V-ORCA-ACTIVATION froze);
G-LOCK-KEY checks the order.
A manual lock (the shell's Lock command: Super+L, the menu's Lock, `org.gnome.ScreenSaver.Lock`, the lock before sleep; screenShield.js `lock(true)`) then takes GNOME's `MANUAL_FADE_TIME` steps (`transitions.rs` `ManualFade`): a 300 ms beat after the curtain lands (a GLib timeout, never adjusted), then the short lightbox eases to black over 300 ms ease-out quad (adjusted: instant with animations off, kept under Reduced Motion), and only then does the screen saver go active (`_onShortLightbox`);
input once the fade has begun lights it off at once, and an interrupted fade never goes active, as in GNOME;
`_wakeUpScreen` (resume, a lock-screen notification) lights off an active one.
Idle, logind and protocol locks go active as the curtain lands, as before.
G-LOCK-MANUAL-FADE samples the frozen clock and the lock screen's pixels (`scripts/lib/lock-fade-proof.py`) at 0/150/300 ms of the fade.
The unlock dialog moves between its clock curtain and prompt on unlockDialog.js 51's single progress (`crates/shell-gtk/src/lock_curtain.rs`): the clock fades, rises 200 px and shrinks toward 30% while the prompt fades in from 200 px below;
a key (a printable one becoming the first password character), click, wheel step or Escape eases it over 300 ms ease-out quad, and a vertical pointer drag (touch arrives as the primary button) follows past Clutter's 16 px and settles on swipeTracker.js's velocity projection in 100-400 ms ease-out cubic;
Reduced Motion keeps the fade only, animations off switch at once, and the leaving prompt drops focus and is cleared once the clock is back.
Touchpad: while locked the compositor hands the lock surface (and nothing else) touchpad swipes as pointer gestures, and every finger scroll's end as `wl_pointer.axis_stop` (mutter meta-seat-impl.c:2254-2277, meta-wayland-pointer.c:927-967; unlocked clients get the stop too);
a three-finger swipe under way at lock ends cancelled, so no gesture opens the overview or switches workspace while locked (G-LOCK-SWIPE-SECURITY asserts it from the state document).
The dialog follows swipeTracker.js's `TouchpadSwipeGesture` (3+ fingers, 16 px orientation lock, natural-scroll) and `ScrollGesture` (ended by the stop) over `TOUCHPAD_BASE_HEIGHT` with `EventHistory` velocity and the touchpad thresholds;
G-LOCK-CURTAIN-TOUCHPAD injects both through the nested swipe-input file and checks each release against GNOME's formulas.
The hint is hidden until the IdleMonitor's 4 s `HINT_TIMEOUT` watch fires, then fades in over 300 ms on Clutter's default ease-out cubic;
a `PowerSaveMode` change hides it at once;
its text follows the seat's touch-mode ("Swipe up" / "Click or press a key", new wire `SeatTouchMode`);
G-LOCK-CURTAIN-HINT samples 0/150/300 ms on the frozen clock under full motion and Reduced Motion and checks animations off.
The shell samples the compositor's proof clock, so G-LOCK-CURTAIN-CLOCK/-POLICY check frames at exact delays and G-LOCK-CURTAIN-DRAG drives real xdotool drags, a flick and a PAM unlock.
Screenshot methods pass their flash request to an output-only white fade (`crates/compositor/src/screenshot_flash.rs`);
G-SCREENSHOT-FLASH-CLOCK compares its output pixels at 0/125/250/375/500 ms on the frozen clock with the opacities GNOME 51 drew and checks that the saved PNG has no flash in it, G-SCREENSHOT-FLASH-AREA that `FlashArea` stays in its rectangle, G-SCREENSHOT-FLASH-POLICY Reduced Motion (fade kept), animations off and slow-down factor 2 applied live, and G-SCREENSHOT-FLASH-DENIED that an unrelated caller or a failed capture draws none ([proof](../testing/screenshot-flash-proof.md)).
The shells' direct screenshot keys (whole screen and focused window) ask for no flash (#3964), so no white covers the screen: both shells build the call with `direct_call` (`crates/shell-common/src/screenshot_request.rs`), whose unit test `a_direct_screenshot_asks_for_no_flash` checks the arguments, and G-RUNA-SCREENSHOT-COPY takes both with animation time frozen, where an asked-for flash would stay on screen, and compares screen pixels inside the window and on the desktop.
Wallpaper replacement crossfades over 1000 ms ease-out quad (background.js:119,897-900; `crates/compositor/src/wallpaper.rs`), the hot corner draws ripples.js's three rings, and the startup cover and monitor-change transition (layout.js:21-28 timings, `ScreenTransition`) run in `transitions.rs`;
their gates pass on main CI.
The unlock dialog's three other parts ([#1454](https://github.com/tuna-os/tuna-desktop/issues/1454)): the notifications box lists unseen notifications and media players (P-NT-03, P-NT-04; G-NOTIFY-LOCK, G-NOTIFY-LOCK-PUSH, G-NOTIFY-LOCK-MEDIA);
the auth-method indicator (`_authIndicatorButton`, bottom left) names fingerprint while its reader waits beside the prompt and goes with the clock, max tries or missing prints (G-LOCK-AUTH-METHOD);
the other-user button (bottom right, "Switch User…") shows beside the prompt only while the seat can switch and the machine has several users (`can_switch()` and `has_multiple_users`, lines 1058 and 1059 of [gnome-shell 51.0's unlockDialog.js](https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/51.0/js/ui/unlockDialog.js#L1057-1063); the gate also checks one user on a seat that can switch), and a click activates GDM's login session with this one still locked (P-SY-12; G-LOCK-OTHER-USER, against a mocked logind and AccountsService);
both corners scale from 30% and fade with the prompt, as `_setTransitionProgress` does.
GNOME's "Login Options" button beside it shows while `enable-smartcard-authentication` makes the smart card selectable next to the password (P-LK-02, #366; G-LOCK-AUTH-SMARTCARD).
Not matched: the indicator's 500 ms wait starts at the first scan, not as the conversation starts, and it is a labelled group, not GNOME's button (which opens no menu for one method);
under Reduced Motion the indicator only fades, as everything else in the dialog does, where GNOME still scales it;
touchpad gestures are proven with nested synthetic input only, never a hardware touchpad;
the swipe reaches the lock surface with accelerated deltas (GNOME reads unaccelerated ones);
the touch-mode text is unit-tested only (nested sessions have no touchscreen);
GNOME's `lock(false)` paths (logind's `Lock`, switch user) show the lock screen without a curtain and black it at once, while here logind and protocol locks lower the curtain and draw no lightbox, and switch-user's lock fades like a manual one;
pointer and touch input lights the manual lightbox off and still reaches the lock screen (GNOME's lightbox takes it);
`org.gnome.ScreenSaver.Lock` returns once the fade ends, not as the curtain lands, and after 5 s if input stopped the fade;
Tuna starts in the overview like GNOME (snapped open when `--startup-overview` starts the session), and only a session started that way (`tuna-session`'s `--startup-overview`) plays overviewControls.js:798-860 `runStartupAnimation` (controls fade in over 500 ms, search falls, dash rises after 500 ms, ease-out-quad; timeline in `crates/shell-gtk/src/startup_animation.rs`, played by `crates/shell-gtk/src/overview.rs` on the search and dash layer surfaces' margins and content opacity; a Dash to Dock dock only fades) on top of the compositor's black cover fade;
`scripts/tuna-startup-animation-proof` (`scripts/lib/startup_anim_proof.py`) proves it nested on the frozen clock with layer geometry and `scrot` pixels at 0/250/500/750/1000 ms (`G-STARTUP-ANIM-CLOCK`), checks that closing/reopening and desktop-first sessions never play it (`G-STARTUP-ANIM-ONESHOT`), and checks Reduced Motion, animations off, slow-down factor 2 and Dash to Dock (`G-STARTUP-ANIM-POLICY`, [#1452](https://github.com/tuna-os/tuna-desktop/issues/1452));
layout.js's uiGroup zoom from 0.75 isn't missing here: `_prepareStartupAnimation` sets it only for a session mode without an overview (gnome-shell 51.0, layout.js:764-773), and a user's session has one;
whether GNOME zooms where Dash to Dock's `disable-overview-on-startup` starts on the desktop is not checked, and Tuna only fades there;
the screenshot flash, wallpaper crossfade and hot-corner ripples are paired with GNOME Shell 51.2 (`tests/gnome-reference/desktop-motion-reference.json`, recorded by `.github/workflows/gnome-motion-reference.yml` in run 51550053887):
the cargo tests `*_the_gnome_51_capture` compare duration, delay and easing mode, the flash's area and opacity, the outgoing wallpaper's opacity and each ring's scale and opacity at every sampled time (opacity within GNOME's 8-bit step, scale within 0.001), and G-SCREENSHOT-FLASH-CLOCK compares output pixels, for the flash only;
the capture showed the second and third rings up to 1.6/255 more opaque here than in GNOME, which truncates their starting opacity to 8 bits before easing, so `ripple_ring` now does too;
the lock curtain and the screen transition (monitor change) are paired with GNOME Shell 51.2 too (`tests/gnome-reference/shield-motion-reference.json`, distilled from `scripts/tuna-gnome-reference --shield-motion` in run 51594609699):
`cargo:the_curtain_lowers_as_in_the_gnome_51_capture`, `cargo:the_curtain_lifts_as_in_the_gnome_51_capture` and `cargo:a_monitor_change_fades_as_in_the_gnome_51_capture` compare duration, delay and easing mode, the curtain's translation and opacity and the old screen's opacity at every sampled time (full motion only; computed values, not output pixels);
the capture showed GNOME lifting the curtain in 250 ms ease-out quad (`_continueDeactivate` replaces the 300 ms `CURTAIN_SLIDE_TIME` slide), so Tuna now does too, and by GNOME's source also from part way down, which the capture did not sample;
the startup capture is still not scripted ([#1455](https://github.com/tuna-os/tuna-desktop/issues/1455))
