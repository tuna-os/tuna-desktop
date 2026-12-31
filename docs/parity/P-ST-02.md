# P-ST-02

**Behavior:** Wellbeing: screen-time history and limits, grayscale and break reminders

**Status:** partial

**Owner:** movement breaks are covered by service-level cargo tests only, no GTK-shell gate; paired GNOME 51 captures and an installed Marlin/DRM gate are missing ([#354](https://github.com/tuna-os/tuna-desktop/issues/354))

**Tests:**

- proof:G-WELLBEING-HISTORY
- proof:G-WELLBEING-LIMIT
- proof:G-WELLBEING-BEDTIME
- proof:G-WELLBEING-BREAK
- proof:G-WELLBEING-PIXEL-GRAY
- proof:G-WELLBEING-PIXEL-FADE
- proof:G-WELLBEING-PIXEL-BOTH
- proof:G-WELLBEING-PIXEL-RESET
- proof:G-WELLBEING-ACTION-TAKE-LOCK
- proof:G-WELLBEING-ACTION-TAKE-FADE
- proof:G-WELLBEING-ACTION-DELAY
- proof:G-WELLBEING-ACTION-SKIP
- proof:G-WELLBEING-NEGATIVE
- runa:history_round_trip_matches_gnome_field_names
- runa:disabling_history_deletes_the_file_and_stops_recording
- runa:limit_warns_at_exactly_ten_minutes_then_reaches_then_clears_next_day
- runa:limit_at_or_under_ten_minutes_gets_no_warning
- runa:turning_the_limit_off_removes_the_notice
- runa:dispatch_posts_limit_notices_with_gnome_strings_and_tracks_grayscale
- runa:bedtime_warns_reaches_and_lifts_across_day_boundary
- runa:bedtime_and_daily_limit_use_earliest_deadline
- runa:bedtime_after_midnight_belongs_to_current_wellbeing_day
- runa:bedtime_toggle_and_time_change_lift_reached_state
- cargo:bedtime_missing_keys_fall_back_to_defaults
- runa:break_notices_update_the_resident_in_place
- cargo:scripted_day_warns_reaches_and_resets
- runa:break_upcoming_countdown_and_take_cycle
- runa:break_flows_from_due_through_overdue
- runa:delay_and_skip_push_the_due_time
- runa:idle_break_fades_completes_and_sounds
- cargo:break_service_public_flow
- runa:movement_break_upcoming_then_due_with_gnome_strings
- runa:movement_break_completes_after_five_minutes_idle
- runa:movement_break_cut_short_does_not_count_as_taken
- cargo:entry_exit_and_motion_policy_match_effects
- cargo:wellbeing_effects_are_atomic_bounded_and_strictly_decoded
- proof:S-RUNA-WELLBEING

**Evidence:**

GTK main runs the wellbeing consumers (`crates/shell-common/src/wellbeing.rs`): the GNOME-format `$XDG_DATA_HOME/gnome-shell/session-active-history.json`, the daily-limit warning/reached as one resident `Urgency.HIGH` notification updated in place (GNOME's `TimeLimitsNotificationSource`), the warning posted only at exactly 600 s left (so a limit of 10 min or less gets none) and the notification removed when the limit is turned off, history is disabled or over 10 min remain again (day rollover);
bedtime limits (GNOME 52 candidate `gnome-shell !4140`, `org.gnome.desktop.bedtime` in `tests/settings/gnome52-bedtime.gschema.xml`, guarded by `has_key` so older images keep defaults) combine with the daily limit by taking the earliest deadline, post `Bedtime in 10 Minutes` and `Time for bed` with grayscale and lift at the 03:00 rollover or when disabled (unit-tested plus controlled-clock nested gate `G-WELLBEING-BEDTIME`, #1640);
eyesight and movement scheduling with a countdown OSD, upcoming/due/overdue/in-progress notices as one resident notification updated in place with Take/Delay/Skip (GNOME's `BreakNotificationSource`), `Urgency.HIGH` with the break type's notify toggle on and `LOW` (list only, no banner) with it off, removed when the break completes or reminders are disabled;
lock-screen and completion sound;
grayscale and fade reach the compositor's `wellbeing_effects` through protocol 0.35 (3 s ease-out-quad entry, immediate exit, per GNOME 51 timeLimitsManager.js/breakManager.js; [effects](../testing/wellbeing-effects.md));
in CI run 38878636595 the nested GTK proof passed the history, limit, break, gray/fade/combined/reset pixel, Take/Delay/Skip action and negative gates, and the native-wellbeing-proof and real-GTK countdown OSD steps were green ([key dispositions](../settings-desktop-inventory.md));
Runa Tuna runs the same file, checked in a session by `runa/wellbeing`, and by `runa/parent` for the limits a parent sets
