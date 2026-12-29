# P-NT-03

**Behavior:** Per-app notification preferences and lock-screen notification privacy

**Status:** partial

**Owner:** On the installed image lock-screen privacy and wake on arrival (V-NOTIFY-LOCK) and unlocked per-app banners, disabling and `force-expanded` (V-NOTIFY-APP) are gated, as is restart persistence of the per-app `enable`, `show-banners` and `force-expanded` keys (V-NOTIFY-PERSIST; its restart persistence also covers the per-app `show-in-lock-screen`, `details-in-lock-screen` and `enable-sound-alerts` keys, with the locked session's accessible tree checked after the reboot), in marlin-vm's emulated GPU, and notification sounds by `enable-sound-alerts`, `event-sounds` and `enable` on its emulated HDA sink (V-NOTIFY-SOUND). GNOME Settings' own per-app Notifications, Sound, Show Banners, Show Content, lock-screen Show Banners and lock-screen Show Content switches and its Do Not Disturb and global Lock Screen Notifications switches are gated there too (V-NOTIFY-SETTINGS). A paired GNOME 51 capture on a CI runner (2026-12-28, below; not a VM) confirms the lock-screen box width and placement, critical fill, banner header (the app name and "Just now" on one baseline), banner actions and "Reply" fill, and still shows differences, none of them accepted (the card's shadow and the collapsed body's cut-off point are fixed in source and await the next capture): the clock and wallpaper differences and a prompt missing from one lock-screen frame belong to P-LK-01. Unmeasured: audible hardware output. The lock screen shows bodies as plain text, a `body-markup` body without its tags ([limits](../notifications.md)). Date-menu cards of the shell's own notices draw no action buttons, since those actions end with the banner, and cards draw no typed-reply button; a card's expand button takes keyboard focus, which GNOME's does not. A hovered banner gives the keyboard back when the pointer leaves it, where GNOME's critical banner keeps it until focus moves; owner #348

**Tests:**

- cargo:notification_policy::tests::app_policy_combines_global_and_app_gates
- cargo:notification_policy::tests::disabled_apps_drop_even_critical_notifications
- cargo:notification_policy::tests::sound_and_expansion_are_per_app
- cargo:notification_policy::tests::lock_screen_counts_unseen_notifications_per_source_without_details
- cargo:notification_policy::tests::lock_screen_details_are_per_app
- cargo:notification_policy::tests::lock_screen_hides_sources_the_policy_keeps_off_it
- cargo:notification_policy::tests::critical_notifications_get_no_lock_screen_exception
- cargo:notification_policy::tests::lock_sources_stack_newest_started_first
- cargo:notifications::tests::only_a_senders_marked_up_body_is_read_as_markup
- cargo:notification_policy::tests::system_scoped_sources_show_details_without_the_app_key
- cargo:notifications::tests::disabled_apps_are_hidden_and_every_app_registers
- cargo:notifications::tests::disabling_an_app_hides_what_it_filed_and_enabling_restores_it
- cargo:notifications::tests::an_update_from_an_enabled_app_brings_its_hidden_notification_back
- cargo:notifications::tests::hidden_notifications_survive_a_restart_hidden
- cargo:notifications::tests::per_app_banners_and_sounds_follow_settings_and_dnd
- cargo:notifications::tests::lock_screen_follows_live_policy_and_acknowledgement
- cargo:notifications::tests::app_identity_and_acknowledgement_survive_a_restart
- cargo:intake::tests::hints_read_through_the_dbus_variant_layer
- cargo:intake::tests::live_bus::notify_files_on_the_delivery_context_thread
- cargo:sound_feedback::tests::notification_sounds_prefer_the_theme_name_like_gnome
- cargo:lock_notifications::tests::detail_lines_escape_and_flatten_like_gnome
- cargo:lock_notifications::tests::a_redacted_box_keeps_the_fill_it_was_built_with_like_gnome
- proof:G-NOTIFY-POLICY
- proof:G-NOTIFY-LOCK
- proof:G-NOTIFY-LOCK-PIXELS
- proof:G-NOTIFY-LOCK-LIVE
- proof:G-NOTIFY-SOUND
- proof:G-NOTIFY-RESTORE
- cargo:logic::tests::lock_notifications_push_the_clock_up_like_unlock_dialog_layout
- proof:G-NOTIFY-LOCK-PUSH
- cargo:mpris::tests::metadata_is_validated_like_mpris_js
- proof:G-NOTIFY-LOCK-MEDIA
- cargo:notifications::tests::force_expanded_is_read_as_the_banner_shows
- cargo:notify::timer_tests::a_banner_the_pointer_left_goes_at_once
- proof:G-NOTIFY-EXPANDED
- cargo:notify::group_tests::a_banners_expand_button_shows_only_under_the_pointer
- cargo:notify::gtk_action_lifecycle_tests::actual_gtk_cards_expand_and_collapse_with_motion
- cargo:notify::group_tests::a_banners_time_is_pushed_down_to_the_app_names_baseline
- cargo:notify::group_tests::a_banners_content_matches_gnomes_481_px_width
- cargo:notify::group_tests::a_banners_shadow_falls_off_like_gnomes
- proof:CARD-EXPAND
- cargo:notify::group_tests::list_cards_offer_the_actions_still_to_be_used
- cargo:notify::gtk_action_lifecycle_tests::actual_gtk_captured_actions_obey_resident_lifecycle
- cargo:notifications::tests::a_restart_remembers_which_notices_are_the_shells
- cargo:a_focused_banner_keeps_normal_accelerators
- cargo:a_hovered_banner_leaves_the_keyboard_to_an_open_menu
- cargo:a_menu_opened_over_a_hovered_banner_keeps_the_keyboard_from_the_panel
- cargo:notifications::tests::a_resident_notifications_actions_are_not_spent
- proof:G-NOTIFY-HOVER-FOCUS
- proof:G-NOTIFY-LIST-EXPANDED
- cargo:notifications::tests::actions_replay_guard_like_tokens
- cargo:notifications::tests::sender_pid_is_runtime_only_and_preserved_on_replace
- cargo:intake::tests::live_bus::notify_records_dbus_sender_unix_process_id
- proof:G-NOTIFY-LIST-ACTIVATE
- cargo:lock_notifications::tests::a_new_or_recounted_source_wakes_the_screen_like_gnome
- cargo:wake_up_screen_applies_only_while_locked_and_never_unlocks
- cargo:wake_up_screen_follows_the_0_54_stop_remote_access
- cargo:lock::tests::wake_up_screen_suppresses_blanking_only_while_locked_until_input_or_unlock
- cargo:lock::tests::inhibitor_activity_clears_wake_suppression_only_when_idle_resets
- proof:G-NOTIFY-WAKE
- proof:V-NOTIFY-LOCK
- proof:V-NOTIFY-APP
- proof:V-NOTIFY-PERSIST
- proof:V-NOTIFY-SOUND
- proof:V-NOTIFY-SETTINGS

**Evidence:**

Per-app enable, banners, sound and lock-screen keys plus `application-children` registration follow GNOME 51's `NotificationApplicationPolicy` (`crates/shell-host/src/notification_policy.rs`), read on the shell's GLib main loop and watched live: an app switched off hides what it filed at once and, switched back on, gets it all back in the date menu's list, seen or unseen as it was and with no banner (messageTray.js `_onSourceEnableChanged`; G-NOTIFY-RESTORE), and the lock screen re-reads its keys while locked.
While locked no banner shows (`sessionMode.hasNotifications`);
the lock screen draws GNOME's `NotificationsBox` inside the session-lock surface (`crates/shell-gtk/src/lock_notifications.rs`): per source with unseen notifications its name, icon and count, titles and bodies only with `details-in-lock-screen` or an all-`x-gnome-privacy-scope=system` source;
critical ones get the critical style and nothing more.
As UnlockDialogLayout places it, a list taller than the room under the clock raises the clock and prompt, at most to a tenth of the height from the top, and only the rest scrolls (G-NOTIFY-LOCK-PUSH).
A redacted entry never carries a title or body, so neither reaches pixels or the accessible tree (G-NOTIFY-LOCK, G-NOTIFY-LOCK-PIXELS).
Above the sources, newest first, each MPRIS player on the session bus that can play shows as GNOME's `MediaMessage` (`crates/shell-gtk/src/mpris.rs`, mpris.js): its app's name and icon (else its `Identity`), cover or `audio-x-generic-symbolic`, track title and artists validated as `_updateState` does, and previous/play-pause/next controls that drive it while locked, sensitive by `CanGoPrevious`/`CanGoNext`;
it shows by its app's `enable` and combined `show-in-lock-screen`, live, and registers the app in `application-children` (`policy.store()`; G-NOTIFY-LOCK-MEDIA);
its rows update in place, so a pressed control keeps its focus, and zoom in and out over `MESSAGE_MS` as the calendar's do, the box staying until the last departing row has gone (LOCK-MEDIA-MOTION, inside G-NOTIFY-LOCAL-LIFECYCLE).
A source box that newly shows on the lock screen, or whose count changes, wakes the blanked screen unless `show-banners` is off (unlockDialog.js `_wakeUpScreenForSource`): the shell sends the compositor `WakeUpScreen` (wire 0.55), which lifts the idle fade without faking user input or unlocking and keeps the lightbox off past `idle-delay` until the next user activity and idle cycle, as screenShield.js `_wakeUpScreen` turns its lightbox off, and emits `org.gnome.ScreenSaver.WakeUpScreen` for gnome-settings-daemon's power plugin (G-NOTIFY-WAKE).
On the installed Marlin image V-NOTIFY-LOCK (`scripts/lib/vm_notify_lock.py`) checks both in the GDM/DRM session: with the locked output blanked by gsd-power, an arrival with no input has to power it on again while the session stays locked; the redacted app may show only its name and count, its text and the hidden and disabled apps must be nowhere in the shell's accessible tree, showing or not, and a redacted text change must leave the source list's framebuffer pixels identical, with `details-in-lock-screen` turned on and off again as the control.
V-NOTIFY-APP (`scripts/lib/vm_notify_app.py`) checks the unlocked policy on the same image through real `Notify` calls and GSettings writes: beside a default app's collapsed banner, `force-expanded` opens expanded, `show-banners=false` shows no banner but is listed, `enable=false` shows neither even when critical and leaves nothing in the accessible tree, and switching `enable=false` takes a listed notification away.
V-NOTIFY-PERSIST (`scripts/lib/vm_notify_persist.py`) stores `enable=false`, `show-banners=false` and `force-expanded=true` for three apps before V-RESTART's reboot and, rewriting no key, checks the stored values and the same banners, date menu and tree in the next login's session.
It also stores `details-in-lock-screen=true`, `enable-sound-alerts=false` and `show-in-lock-screen=false` there, then, after the reboot, closes the listed notifications, locks and files new ones: the default app may show only its name and count, the details app its title and body, and the `show-in-lock-screen=false` app's name and text must be nowhere in the shell's accessible tree, showing or not, with an unread or partly read tree failing; `enable-sound-alerts` is checked only as a stored value after the reboot.
These lock-screen and sound key checks passed on the installed image in the marlin-vm job of scheduled ci run 51942162437 ([run](https://github.com/tuna-os/tuna-desktop/actions/runs/51942162437), job 160600532455) at source commit b17569672; there `enable-sound-alerts` is only read back, not heard.
Each banner plays its `sound-name` (else `sound-file`) through the shell's libcanberra event-sound player as it shows, by the live `enable-sound-alerts` and `event-sounds` (messageTray.js `playSound`; G-NOTIFY-SOUND);
the bus advertises `sound`.
V-NOTIFY-SOUND (`scripts/lib/vm_notify_sound.py`) checks this on the installed Marlin image by the monitor of the lane's HDA sink: a default app's banner is heard; with `enable-sound-alerts` or `event-sounds` off its banner is silent; an `enable=false` app is silent with no banner, also when critical; and restored, the default app is heard again.
V-NOTIFY-SETTINGS (`scripts/lib/vm_notify_settings.py`) passed on the installed Marlin image in the `marlin-vm` job (160261310517) of `ci` push run 51834495380 on main (source `6ae674f3f`); other jobs of that run failed. That run clicked the switches of GNOME Settings' own page for an installed app (gnome-control-center 51.0 `cc-app-notifications-page.blp`) and of its Notifications panel, read back each stored key, and saw that "Show in notifications list" off takes its listed card away and drops its normal and critical notifications, on again it banners, "Sound" off stores `enable-sound-alerts=false` for that app alone, which still banners; "Show Content" on stores `force-expanded`, so its banner opens expanded beside a default app's collapsed one; the panel's "Do Not Disturb" on stores the global `show-banners=false`, so neither app banners and the date menu lists both, and off a banner shows again; "Show notifications above apps" off lists without a banner, and "Show notifications on lock screen" off keeps it out of the locked shell's accessible tree while a second app's source shows.
It also turned on the lock screen's "Show Content" (`details-in-lock-screen`), expecting the app's title and body, and not the second app's, in the locked tree, and turned the panel's "Lock Screen Notifications" off (the global `show-in-lock-screen=false`), expecting neither app's name or text there, then on again, expecting the second app's source.
Banners are GNOME's collapsible `Message`: one title line and one body line with no action buttons until expanded (the body up to six lines, the actions below) by the header's expand button (drawn on a banner only while the pointer is on it), the pointer coming onto the shown banner (which then holds it until the pointer leaves) or Super+N;
critical banners and an app's `force-expanded`, read as each banner shows, open expanded (messageTray.js `_updateShowingNotification`; G-NOTIFY-EXPANDED).
The pointer on a shown banner also gives it the keyboard (`_ensureBannerFocused`) without a modal grab, so the session's shortcuts still work (G-NOTIFY-HOVER-FOCUS); an open menu keeps the keyboard until it closes.
Date-menu cards are the same collapsible `Message`: one body line until the header's expand button shows up to six and the actions; in a collapsed group it expands the group and that card, and collapsing the group collapses its cards; a pressed action reaches the sender and takes the card away, unless the sender set the `resident` hint, which keeps the notification and its actions (messageList.js; G-NOTIFY-LIST-EXPANDED).
A click on a banner or a card, or Enter or Space with the keyboard focus on it, activates the notification: its default action runs, or without one the installed app its policy resolved opens (never for the shell's own notices), and it leaves the banner and the date menu unless it is resident, as after an action button (messageTray.js `activate`, `addAction`; G-NOTIFY-LIST-ACTIVATE).
Opening the app this way also takes away the other notifications it sent with `Notify`, except resident ones (notificationDaemon.js `source.open()`), and a notification used in the date menu never shows its waiting banner as the menu closes.
For a `Notify` notification without an installed app, `crates/shell-host/src/intake.rs` queries `org.freedesktop.DBus` `GetConnectionUnixProcessID` (kept runtime-only, preserved across `replaces_id` updates unless still `None`, and never persisted across restarts), so activating it without a default action also clears the other non-resident `Notify` notifications from the same sending process and app name (G-NOTIFY-LOCAL-LIFECYCLE).
Every notification listed in the open date menu is marked seen and dropped from the waiting banner queue, as messageTray.js drops acknowledged ones, so it never shows a banner as the menu closes, whether it was queued before the menu opened or arrived under it; a banner already on screen when the menu opens is kept and returns when it closes (NOTIFY-LIST-SEEN, inside G-NOTIFY-LOCAL-LIFECYCLE).
A click on a body link opens only the link, a collapsed group's click expands it, and nothing activates while locked.
Global show-banners and Do Not Disturb stay live (P-NT-02) ([#348](https://github.com/tuna-os/tuna-desktop/issues/348))

**Paired GNOME 51 capture, 2026-12-28:** `gnome-reference-capture.yml` run [52353143441](https://github.com/tuna-os/tuna-desktop/actions/runs/52353143441), mode `notifications`, artifact `gnome51-notifications`, taken on main after 18de5895a (#3492, the banner time's baseline) and after #3441 (lock-screen box placement and the banner action fill). It replaces run 52010980870, whose other measurements it repeats.
Both sides ran on one CI runner at 1280x800, neither in a VM of its own: GNOME Shell headless in a podman container (`scripts/tuna-gnome-reference --notifications`), local image ID `c78b72379700d9dbc6bda877eee190a16350a5e6b6f2fa0ae36edc2e41d8ee31` (`image.txt`: gnome-shell 51.2-1.fc45, mutter 51.2-1.fc45, gtk4 4.24.2-2.fc45, mesa-dri-drivers 26.3.3-1.fc45, the same packages as run 52010980870);
Tuna Desktop's debug build, its compositor nested in a private Xvfb, drawing with llvmpipe and cairo (`scripts/tuna-parity-capture --notifications-only`).
Two apps, Mail and Chat, sent the notifications, in six states: collapsed (26), `force-expanded` (26b) and critical (26c) banners, and the lock screen with details off (27), on (27b) and with Chat excluded (27c).

Matches: every banner card's rectangle, including the expanded height of 160 px; which banners are expanded; which of the two app names, summaries, bodies, unseen count and "Reply" show in every state; Chat's absence in 27c; the banner card fill; the banner header's "Just now" (in 26, 26b and 26c its frame pixels are identical on both sides: below); no expand button on any banner, with no pointer on it; "Reply" spanning the card (drawn from x 394 to 885, 31 px high, on both sides); "Reply" filled the same (RGB 109,109,115 on both sides at x=500, y=170, in 26b and 26c); lock-screen source boxes 433 px wide, at the same top edges and heights and now at the same x (423–855, the first and last filled columns are 423 and 855 on both sides, in 27, 27b and 27c); each detail line cut off at the same place ("… body: a lon…"); and, in 27, the Mail box, which holds the critical notification, filled as faintly as the Chat box, with Mail's lighter in 27b on both sides.

Every `DIFFERS` line of `comparison.txt`, as `x,y,w,h`, GNOME → Tuna (the same rectangles as in run 52010980870):

| State | Item: GNOME → Tuna |
| --- | --- |
| 26 | app name `418,50,132,19` → `418,43,132,34`; summary `396,83,481,19` → `390,77,487,19`; body `396,106,481,19` → `390,100,487,19` |
| 26b, 26c | app name `418,50,w,19` → `418,43,w,34` (w 134 Chat, 132 Mail); summary `396,83,481,19` → `390,77,487,19`; body `396,106,481,38` → `390,100,487,38` ("Reply" no longer differs: `394,154,491,31` on both sides) |
| 27 | list `471,688,143,81` → `455,676,369,81`; Chat name `471,688,143,19` → `455,676,369,19`; Mail name `471,750,139,19` → `455,738,336,19`; "2" `807,750,33,19` → `791,738,33,19` |
| 27b | list `471,651,369,125` → `455,639,369,125`; Chat name `471,651,369,19` → `455,639,369,19`; Chat summary and body `471,670,369,19` → `455,658,369,19`; Mail name `471,719,369,19` → `455,707,369,19`; Mail normal summary and body `471,738,369,19` → `455,726,369,19`; Mail critical summary and body `471,757,369,19` → `455,745,369,19` |
| 27c | list `471,719,369,57` → `455,707,369,57`; Mail name `471,719,369,19` → `455,707,369,19`; Mail normal summary and body `471,738,369,19` → `455,726,369,19`; Mail critical summary and body `471,757,369,19` → `455,745,369,19` |

These rectangles come from each side's actor or accessible tree, not from pixels. In the frames the banner app name, summary, body and "Reply" are drawn at the same place despite the offsets, and the lock-screen rows are drawn at the same place despite the 12 px in `y` and 16 px in `x` of their rectangles.

Image comparison (mean channel difference, percentage of pixels off by more than 24 levels), whole frame and then cropped to GNOME's and Tuna's rectangle:

| State | Whole | GNOME crop | Tuna crop |
| --- | --- | --- | --- |
| 26 | 2.33, 0.0 | 0.16, 0.0 | same rectangle |
| 26b | 2.28, 0.0 | 0.13, 0.0 | same rectangle |
| 26c | 2.28, 0.0 | 0.13, 0.0 | same rectangle |
| 27 | 4.27, 1.4 | 1.06, 0.0 | 1.88, 0.0 |
| 27b | 4.26, 1.4 | 1.70, 0.0 | 1.59, 0.0 |
| 27c | 4.27, 1.4 | 1.60, 0.0 | 1.59, 0.0 |

The banner crops fell from 0.31, 0.3 (26) and 0.23, 0.2 (26b, 26c) in run 52010980870, and the lock-screen rows barely moved (27's whole frame 4.18, 1.3 before).

Measured ink rows of the banner header in the frames (a pixel counts when its channels sum more than 120 away from the card fill at x=500, y=45, and `Tuna` is the app name's first word, whose capitals end on the baseline), GNOME → Tuna:

| State | `Tuna` (x 418–449) | "Just now" |
| --- | --- | --- |
| 26 | rows 54–64 → 54–64 | rows 56–64, x 557–605 → rows 56–64, x 557–605 |
| 26b | rows 54–64 → 54–64 | rows 56–64, x 559–607 → rows 56–64, x 559–607 |
| 26c | rows 54–64 → 54–64 | rows 56–64, x 557–605 → rows 56–64, x 557–605 |

Both labels end on row 64, so one baseline at y=65 on both sides, 29 px under the card's top; in run 52010980870 Tuna's time ended on row 63. Cropped to x 550–750, y 45–75 the time's pixels are identical on both sides in all three states (zero pixels more than 2% apart). The header's only differing pixels are in rows 36–49, the card's top edge and corners.

Deviations seen in the frames, open and none accepted:

- 26: the collapsed body was cut off at a slightly different point ("line ..." against "line..."; fixed in source, pending the next paired capture: below).
- All banners: the card's shadow differed (fixed in source, pending the next paired capture: below).
- 27, 27b, 27c: Tuna's clock and date (and, in 27b and 27c, "Click or press a key") sit 10 px lower, and its blurred wallpaper shows the hexagon shapes more distinctly.
- 27: Tuna's frame has no "Click or press a key" line, which GNOME's has, although Tuna's accessible tree lists it as showing.

Run 52353143441 shows a third deviation of run 52010980870 gone, "Just now" 1 px higher (rows 55–63 against 56–64): Tuna's banner time now takes `margin-top: 2px` (`crates/shell-gtk/src/style.css`), which puts its baseline on the app name's as GNOME's `MessageHeader` bottom-aligns both labels (messageList.js, `_message-list.scss` `.message-header-content`, gnome-shell 51.0), and its frames match in 26, 26b and 26c as measured above. `notify::group_tests::a_banners_time_is_pushed_down_to_the_app_names_baseline` pins the rule and the actual-GTK `CARD-EXPAND` proof measures it on every banner it draws. Earlier runs fixed two more: Tuna's "Reply" fill is RGB 109,109,115 at x=500, y=170 in 26b and 26c, as GNOME's is (it was 101,101,106), and Tuna's lock-screen source boxes span x 423–855 in 27, 27b and 27c, as GNOME's do (they were 424–856), both by #3441. The collapsed body's cut-off ("line ..." against "line...") and the card's shadow (below the card at x=640, y=138–160, e.g. RGB 0,59,204 against 0,63,205 at y=138 in 26) remained in this run; both are fixed in source below. Date-menu cards and the lock screen are not changed by the time's fix.

The collapsed body's cut-off is also fixed in source and not yet re-captured. In run 52010980870, state 26 draws the body text identically from x=397 through the end of `"line"` at x=859 on both sides, then GNOME draws `"line..."` (ellipsis dots at x=862–872) while Tuna draws `"line ..."` (a 4 px space and dots at x=866–876). GNOME's `.message-content` sits 6 px inside the left edge of `.message-box` and 12 px inside its right edge (`396,83,481` inside `390,77,499`), leaving 481 px for the text (`x=396–877`), where `"line ..."` does not fit so Pango drops the trailing space; Tuna's `.message-content` had `padding: 6px` on both sides (`499 - 12 = 487` px, `x=396–883`), which let the space fit before the ellipsis. `.message.banner .message-content` now takes `padding-right: 12px` in `crates/shell-gtk/src/style.css`, giving banner text GNOME's 481 px width while leaving date-menu cards and the lock screen unchanged. The actual-GTK `CARD-EXPAND` proof asserts `481` px width on the collapsed banner body (`notify::gtk_action_lifecycle_tests::actual_gtk_cards_expand_and_collapse_with_motion`), and `notify::group_tests::a_banners_content_matches_gnomes_481_px_width` pins the CSS rule; both failed before the change (`487` px against `481` px) and pass after. The authoritative check is the next paired capture, which should show `"line..."` ending at x=872; until then the row stays open.

The card's shadow is also fixed in source and not yet re-captured. In run 52353143441, measured as the blue channel's drop below bare wallpaper (255) averaged along each edge (rows below the card: x 423–856; columns beside it: the card's middle rows), the same in 26, 26b and 26c, GNOME falls off over 8 px at the sides (47, 42, 36, 27, 18, 10, 5, 2 at 1–8 px out; 0 from 9), 10 px below (50, 49, 47, 42, 35, 26, 17, 10, 5, 2 at 0–9 rows below the card; 0 from 10; the 26b and 26c cards end at y=196, 26's at y=138) and 4 px above (34, 26, 17, 10 at y=35–32). Tuna's falls off over 4 px at the sides (43, 32, 19, 8; 0 from 5), 4 px below the collapsed card (51, 49, 43, 32; 0 from 4, y=138–141) and 7 below the expanded one (51, 49, 43, 32, 19, 8, 2; 0 from 7), and 3 px above (19, 8, 2; 0 at y=32). That is the profile of the same `0 2px 4px 2px` GNOME sets (`.notification-banner`, `_notifications.scss`, with `$shadow_color` rgba(0,0,0,.2) and `$base_margin` 4px, gnome-shell 51.0) as GTK's cairo renderer draws it, which falls off faster than St's blur; and the banner's own 4px margin is the surface's edge, which clips the collapsed card's shadow at 4 px below and at the sides where GNOME's reaches 10 and 8 (26b's surface is 23 px taller than its card, so only its sides are clipped). The CSS values already equal GNOME's, so the numbers alone could not close the gap: `.message.banner` now takes `box-shadow: 0 2px 6px 4px rgba(0, 0, 0, 0.2)` and `margin: 4px 10px 12px` (`crates/shell-gtk/src/style.css`). Under GTK's cairo renderer, as the capture's nested session used, a card on a 0,78,255 wallpaper then drops the blue channel by 47, 43, 37, 29, 22, 14, 8, 4, 2 at 1–9 px to the sides, 51, 49, 47, 43, 37, 29, 22, 14, 8, 4, 2 at 0–10 rows below and 37, 29, 22, 14 above, against GNOME's 47, 42, 36, 27, 18, 10, 5, 2, 0 / 50, 49, 47, 42, 35, 26, 17, 10, 5, 2, 0 / 34, 26, 17, 10 (the best of a grid of offsets, blurs and spreads, 187 summed squares against 3,000 for the old shadow); GTK's GL renderers blur the same rule wider than its cairo renderer does, so on a GPU the match is to be measured, not assumed. The margin leaves room for it: 10 px at the sides and 12 below, with the top 4 px under the bar and the card still at x=383 (the surface stays centred) and y=36. `notify::group_tests::a_banners_shadow_falls_off_like_gnomes` pins both rules and failed on the old ones; the actual-GTK `CARD-EXPAND` proof asserts the margins around the laid-out collapsed banner (20 px of width and 16 of height outside the card). The authoritative check is the next paired capture, which should show the profiles above; until then the row stays open.

The clock, date, prompt and wallpaper belong to the lock screen itself, so P-LK-01 records them.

The clock times differ only because the sides ran minutes apart, and the pointer parked in the bottom right corner of Tuna's frames is from the capture script.

Runa Tuna's lock screen has boxes of the same width and fills them by the same rule (`lock_notices::tests::a_card_with_a_number_keeps_the_fill_it_was_built_with`), and leaves out the sources that are hidden. Its banners have GNOME 51's full-width buttons and show the expand button only under the pointer (`tests::messages::a_banners_actions_share_its_width`, `tests::messages::the_button_that_opens_a_banner_shows_only_under_the_pointer`).
