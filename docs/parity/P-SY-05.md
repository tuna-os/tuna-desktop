# P-SY-05

**Behavior:** Screen capture and sharing through portals with consent

**Status:** partial

**Owner:** [Qualified packaged evidence](../capture-evidence.json) records all sixteen current-head gates and genuine GNOME 51 Screenshot Deny/Allow/locked completion, ScreenCast consent/frame/Close/disconnect/lock and independent libei Remote keyboard/pointer delivery; #61 acceptance is complete; a live EIS keyboard reports modifier, lock and layout-group state, proven by unit tests and, for Caps Lock, in the remote-security lane's container (R-EIS-MODIFIERS), not on a booted Marlin image or with gnome-remote-desktop; the mutter 51.0 RemoteDesktop session members `SetKeymap`, `SetKeymapLayoutIndex`, `KeymapCapabilities` and `CurrentKeymap` (XKB text format version 1 only) are proven by unit tests on a private bus and against seat state and, for the refusal of a foreign caller of `SetKeymap` and `CurrentKeymap` only, in the remote-security lane's container (R-REMOTE-KEYMAP), not with a session owner calling them there, on a booted Marlin image or with gnome-remote-desktop; the restore on session end and lock is unit tested in the window manager, not through a running compositor (#590); the deprecated `CapsLockState` and `NumLockState` properties are proven by unit tests on a private bus and, for the refusal of a foreign caller only, in the remote-security lane's container (R-REMOTE-LOCKSTATE), not with a session owner reading them there, on a booted Marlin image or with gnome-remote-desktop; a live EIS connection gets a new device when outputs or the keymap change, proven only by unit tests and, for the keymap, in the remote-security lane's container (R-EIS-REFRESH), not on a booted Marlin image or with gnome-remote-desktop; the legacy Remote keysym, clipboard and NotifyTouch calls are implemented (the keysym gate, V-REMOTE-KEYSYM, passed all three cases on the booted source-built Marlin image in [CI run 53101726241](https://github.com/tuna-os/tuna-desktop/actions/runs/53101726241) (commit `1c7cc6554`), a run that failed as a whole on other jobs; source-built image only, US layout, without gnome-remote-desktop, not the published image; the NotifyTouch gate, V-REMOTE-TOUCH, has not yet passed on a VM); EIS touch is implemented and proven only in the remote-security lane's container (R-EIS-TOUCH), not on a booted Marlin image or with gnome-remote-desktop ([remote-desktop.md](../remote-desktop.md)); interactive portal screenshots are proven with a dragged area only in the portal-security lane's container (V-PORTAL-INTERACTIVE); on the booted source-built Marlin image all six V-CAPTURE-SCREENSHOT cases (Escape, Screen, area, window, lock closing the UI and a locked request) passed in [CI run 51756905775](https://github.com/tuna-os/tuna-desktop/actions/runs/51756905775) (commit `53ba036dd`), a run that failed as a whole on other gates; nothing covers the published image or hardware; portal color picking (V-PORTAL-PICK-COLOR) runs in the portal-security lane's container; on the booted source-built Marlin image V-CAPTURE-PICK-COLOR passed in [CI run 51920681093](https://github.com/tuna-os/tuna-desktop/actions/runs/51920681093) (commit `e5d08ba8f`), a run that failed as a whole on other gates; a window cast's frame pixels have a gate there (V-CAPTURE-CAST-PIXELS); on the source-built Marlin image V-CAPTURE-LOCK, V-CAPTURE-CAST-PIXELS, V-CAPTURE-SCREENSHOT, V-CAPTURE-SCREENSHOT-MULTI, V-CAPTURE-SCREENSHOT-POINTER, V-CAPTURE-SCREENCAST, V-CAPTURE-PICK-COLOR and V-REMOTE-LOCK all passed in [CI run 52892124078](https://github.com/tuna-os/tuna-desktop/actions/runs/52892124078) (a `workflow_dispatch` on main at commit `55009a31a`, job `marlin-vm-integration` 163770641321, App-integration boot), a run that failed as a whole on other jobs; this proves the source-built image only, not the published image or hardware, the matched Marlin GNOME baseline comparison is still open, and it adds no booted-image proof for the remote-desktop items noted here as lacking one; a picked color comes from the screen as it was frozen when the picker opened, where GNOME samples it live; the installed GNOME backend native-display bootstrap and its retained pre-picker failure are documented in [portal-service-channel.md](../portal-service-channel.md); [Screenshot consent and locked completion](../portal-screenshot-consent.md) use GNOME capture with GTK Access UI; admission now requires the supervised shell or root-owned installed GNOME portal executable plus its unique bus identity, sessions belong to their creator, and disconnect/lock revoke streaming; the Background portal's `org.gnome.Shell` path is covered on a private bus with the real relay and service, while its installed-portal VM qualification (Background.GetAppState) is pending (#410); dmabuf zero-copy is missing; `cursor-mode` metadata (2) sends `SPA_META_Cursor` on monitor, area and window casts as mutter 51.0's `meta-stream-source.c` does (G-SCREENCAST-CURSOR-METADATA, G-SCREENCAST-CURSOR-WINDOW, nested on Xvfb only; unproven with xdg-desktop-portal-gnome, gnome-remote-desktop or a booted Marlin image); a window cast has the pointer only while the compositor's hit test lands on that window, as mutter 51.0's `meta_window_has_pointer` asks, so it is id 0 and undrawn outside the window geometry, under another window or shell surface, in the overview and while the window is minimized, on another workspace or left out of captures; unlike mutter, whose window stream has no popups, Tuna's window frames include them and the pointer over one is in the stream; a pointer a client hid is id 1 with a transparent one-pixel bitmap, as in mutter, and one that is outside the source, blanked, held by InputCapture, replaced by a tablet tool's cursor or left out by the magnifier is id 0; unlike mutter, a pointer just outside the source is id 0 even while its image overlaps it, and no cursor-only buffers are sent because every frame is a full one at 30 per second; `cursor-mode` embedded (1) draws the pointer into monitor, area and window cast frames (not the magnifier's frames; while the magnifier is on a window cast has no pointer); recordings follow the UI's Show Pointer, off at first as in GNOME 51 (G-SCREENCAST-POINTER), and so do still screenshots in Selection and Screen mode, with the pointer as it was when the UI opened (G-SCREENSHOT-POINTER; Selection Show Pointer has a booted-image gate, V-CAPTURE-SCREENSHOT-POINTER, which passed in [CI run 52892124078](https://github.com/tuna-os/tuna-desktop/actions/runs/52892124078)); Window mode pictures never have the pointer, and nothing captured while the magnifier is on does; recordings run GStreamer through gst-launch-1.0 rather than in-process, without GNOME's hardware-encoder pipelines; the window selector's arrows never stop on the panel's buttons, which mutter's `navigate_focus` walk can reach from another monitor (unconfirmed on a running GNOME 51), and with no window in the selector focused none starts checked, as in GNOME 51, Capture then saving nothing and closing and an arrow checking the first (unit tests cover the rules in both shells; G-SCREENSHOT-UI-WINDOW checks it in the GTK shell by hiding the focused window from screen sharing); Runa Tuna's Window mode lists every open window in the scrolling and the windowed layout, on a second workspace and with columns scrolled out of view, checked in a session by `runa/screenshot-windows`, and its recording mode matches the GTK shell's Show Webcam (`B`) bubble (`tuna-webcam`), sources card (`org.tuna.shell.screenshot` `webcam-device` and `microphone-device`), and clipboard copy (`text/uri-list` and `x-special/gnome-copied-files`), checked in unit tests and, with a fake camera whose bubble stays black, in `runa/recording`; the per-monitor window selectors are proven by unit tests and, on two vkms connectors, D-SCREENSHOT-WINDOWS-MULTI, and have a booted-image gate (V-CAPTURE-SCREENSHOT-MULTI) that passed in [CI run 52892124078](https://github.com/tuna-os/tuna-desktop/actions/runs/52892124078), leaving the published image and hardware unproven (#590)

**Tests:**

- proof:G-SCREENSHOT-DENY
- proof:G-SCREENCAST-CURSOR-METADATA
- proof:G-SCREENCAST-CURSOR-WINDOW
- proof:G-SCREENSHOT-DIRECT-COPY
- cargo:a_saved_picture_is_offered_byte_for_byte_and_stays
- cargo:window_cursor_position_skips_the_shadow_and_follows_the_scale
- cargo:window_cursor_position_stays_inside_a_resized_stream
- cargo:window_cursor_position_undoes_a_miniature
- cargo:the_pointer_is_in_a_window_stream_only_on_that_window
- cargo:cursor_mode_has_mutters_three_values
- cargo:cursor_position_follows_output_scale_and_area_offset
- cargo:cursor_outside_the_recorded_source_has_no_position
- cargo:an_invisible_cursor_is_reported_with_id_zero
- cargo:cursor_bitmap_is_sent_only_when_it_changes
- cargo:an_empty_cursor_image_is_an_invisible_bitmap
- cargo:a_hidden_cursor_is_a_valid_one_with_a_transparent_bitmap
- cargo:a_buffer_without_its_frame_does_not_count_as_sending_the_image
- cargo:cursor_bitmap_never_leaves_the_negotiated_meta
- proof:R-EIS-TOUCH
- proof:R-EIS-REFRESH
- proof:R-EIS-MODIFIERS
- proof:R-REMOTE-LOCKSTATE
- proof:R-REMOTE-KEYMAP
- cargo:keymap_members_are_served_to_the_session_owner_alone
- cargo:keymap_requests_are_validated_before_they_reach_the_loop
- cargo:a_remote_keymap_is_set_indexed_and_reset
- cargo:releasing_a_remote_keymap_restores_the_users
- cargo:a_locked_remote_keymap_outlasts_local_changes_until_released
- cargo:local_changes_replace_an_unlocked_remote_keymap
- cargo:lock_key_state_is_readable_and_announced_to_the_session_owner_alone
- cargo:a_new_eis_keyboard_reports_the_locks_already_on
- cargo:eis_modifiers_are_sent_in_the_wire_order
- cargo:eis_lock_and_layout_changes_are_reported_on_the_live_keyboard
- cargo:unchanged_eis_modifiers_send_nothing
- cargo:eis_modifier_changes_do_not_use_up_the_clients_rebinds
- cargo:a_replaced_eis_keyboard_is_told_the_modifiers_again
- cargo:an_eis_client_without_a_keyboard_is_told_no_modifiers
- cargo:an_output_change_replaces_the_eis_device_and_releases_what_it_held
- cargo:a_rotated_output_has_a_rotated_eis_region
- cargo:a_keymap_change_replaces_the_eis_keyboard_with_the_new_keymap
- cargo:an_unchanged_eis_snapshot_adds_no_device
- cargo:an_empty_or_invalid_snapshot_leaves_no_eis_regions_until_a_valid_one
- cargo:compositor_refreshes_do_not_use_up_the_clients_rebinds
- proof:G-SCREENSHOT-WINDOWS-DENY
- cargo:screenshot_ui_pictures_are_the_shells_alone_and_honour_save_to_disk_lockdown
- cargo:screenshot_ui_pictures_go_only_to_their_private_runtime_directories
- proof:G-CAPTURE-DENY
- proof:G-CAPTURE-LOCKED
- proof:G-CAPTURE-REVOKE
- proof:G-CAPTURE-LOCK-REVOKE
- proof:G-PORTAL-CONSENT
- proof:G-REMOTE-ACCESS-INDICATOR
- proof:G-PORTAL-LOCKED
- proof:G-SCREENSHOT-BUTTON
- proof:G-SCREENSHOT-UI
- proof:G-SCREENSHOT-KEYS
- proof:G-RUNA-SCREENSHOT-COPY
- runa:a_saved_screenshot_is_also_for_the_clipboard_and_stays
- cargo:exclusive_overlay_receives_navigation_and_retains_popup_system_accelerators
- cargo:exclusive_overview_keeps_overview_accelerators
- proof:G-SCREENSHOT-UI-WINDOW
- proof:D-SCREENSHOT-WINDOWS-MULTI
- cargo:each_monitor_spreads_its_own_windows_in_its_own_pixels
- cargo:a_window_over_two_monitors_is_in_one_selector_only
- cargo:a_monitor_without_windows_has_an_empty_selector
- runa:arrows_move_between_windows_across_monitors
- proof:G-SCREENSHOT-POINTER
- cargo:the_pointer_is_on_the_one_output_that_contains_it
- cargo:show_pointer_picks_the_picture_with_the_pointer_where_there_is_one
- cargo:frozen_pictures_are_read_once_and_never_left_behind
- runa:the_compositors_outputs_parse_with_scale_and_primary
- proof:G-SCREENCAST-UI
- proof:G-SCREENCAST-POINTER
- runa:show_pointer_decides_the_recordings_cursor_mode
- proof:G-SCREENCAST-DBUS
- cargo:lock_admission_fails_closed_and_updates
- cargo:sessions_are_owned_by_the_unique_creator_and_revoke_permanently
- cargo:remote_access_lists_started_grants_and_stop_revokes_them_for_good
- cargo:a_capturing_session_is_a_remote_access_grant_the_user_can_stop
- cargo:hub_publishes_remote_access_grants_and_hands_newcomers_the_list
- cargo:remote_access_stops_reach_the_hub_outcome_for_published_grants
- cargo:actual_gtk_indicator_shows_stops_and_hides
- cargo:arbitrary_process_cannot_be_the_installed_portal
- cargo:paths_follow_gnome
- cargo:window_properties_follow_gnome_shell
- cargo:the_window_selector_leaves_room_for_the_panel
- runa:the_window_selector_reads_the_compositors_answer
- cargo:record_areas_land_on_their_monitor
- cargo:areas_crop_out_of_frames
- runa:the_pipeline_is_gnomes_software_vp8
- runa:output_monitors_are_not_microphones
- runa:plugged_in_cameras_come_first_once_each
- runa:a_drag_moves_from_where_it_began_and_stays_on_the_monitor
- runa:the_bubble_sits_in_the_recorded_areas_corner
- runa:sysfs_cameras_read_index_zero_nodes
- runa:a_test_session_can_name_another_camera_directory
- cargo:an_admitted_caller_reads_sandboxed_apps_and_windows_through_org_gnome_shell
- cargo:an_unadmitted_caller_is_denied_through_org_gnome_shell
- cargo:a_locked_session_denies_the_list_through_org_gnome_shell
- cargo:compositor_change_signals_reach_subscribers_on_org_gnome_shell
- proof:V-PORTAL
- proof:V-PORTAL-GNOME
- proof:V-PORTAL-SCREENSHOT
- proof:V-PORTAL-SCREENCAST
- proof:V-PORTAL52-SCREENCAST
- proof:V-PORTAL-INTERACTIVE
- proof:V-PORTAL-PICK-COLOR
- proof:V-PORTAL-WINDOW-CAST
- cargo:a_window_cast_stops_when_its_window_closes
- cargo:pick_color_opens_only_the_supervised_shells_picker_for_admitted_callers
- runa:a_click_finds_the_pictures_own_pixel_at_any_scale
- runa:the_color_is_the_pictures_untouched_pixel
- cargo:a_freeze_leaves_no_file_behind
- cargo:a_pick_runs_alone_and_every_request_is_answered_once
- cargo:a_pick_cancelled_while_freezing_shows_nothing_and_keeps_its_files_to_itself
- proof:G-SCREENSHOT-INTERACTIVE-OFF
- proof:SCREENSHOT-REQUEST
- cargo:interactive_screenshot_opens_only_the_supervised_shells_ui_for_admitted_callers
- runa:only_the_compositor_opens_the_ui
- runa:every_waiting_request_gets_the_picture_once
- cargo:an_apps_request_never_offers_recording
- cargo:an_apps_request_makes_an_opening_screenshot_only_for_good
- runa:a_dropped_capture_answers_without_a_picture
- runa:the_shipped_switch_is_on_until_switched_off
- proof:V-SERVICE-BOUNDARY
- proof:V-CAPTURE-LOCK
- proof:V-CAPTURE-SCREENSHOT
- proof:V-CAPTURE-SCREENSHOT-MULTI
- proof:V-CAPTURE-SCREENSHOT-POINTER
- proof:V-CAPTURE-SCREENCAST
- proof:V-CAPTURE-PICK-COLOR
- proof:V-CAPTURE-CAST-PIXELS
- proof:V-CAPTURE-CAST-MONITOR
- proof:V-REMOTE-LOCK
- proof:V-REMOTE-KEYSYM
- proof:V-REMOTE-TOUCH
- proof:V-REMOTE-CLIPBOARD
- cargo:a_stream_announces_its_node_serial_then_the_deprecated_node_id
- proof:G-INTROSPECT-SIZE
- proof:G-INTROSPECT-TYPES
- cargo:a_wedged_bus_never_blocks_the_emitting_thread
- cargo:emissions_arrive_in_submission_order
- cargo:owner_checks_are_bounded_and_fail_closed_on_a_wedged_bus
- cargo:publishing_never_waits_on_a_wedged_bus
- cargo:queued_publication_arrives_in_order
- cargo:transient_only_apps_are_not_running_but_their_dialogs_stay_selectable_through_org_gnome_shell
- proof:S-RUNA-REQUESTS
- proof:S-RUNA-RECORDING
- proof:S-RUNA-SCREENSHOT-REQUEST

**Evidence:**

screenshots of the screen or the focused window (org.gnome.Shell.Screenshot), monitor, area and window screen casts (org.gnome.Mutter.ScreenCast with RecordArea and DisplayConfig, PipeWire), and the portal's window list (org.gnome.Shell.Introspect, portal callers only) — what xdg-desktop-portal-gnome calls, niri's shape;
as in GNOME 51 the Introspect object also answers under `org.gnome.Shell`, where the portal's Background implementation reads running apps and `sandboxed-app-id` (the GTK shell relays it; the compositor admits the original caller with the same rule, #410);
the screenshot UI's window selector (the active workspace's windows spread as in the overview, the chosen one ringed in the accent color, saved alone at full size), one selector per monitor as in GNOME 51's `_rebuildMonitorBins`: each holds the windows that overlap its monitor most, laid out in that monitor's pixels with a 100px margin (200px below on the primary), one window checked across all of them, the arrows moving between monitors (D-SCREENSHOT-WINDOWS-MULTI), whose window pictures (`org.tuna.Screenshot.ScreenshotWindows`) only the supervised shell may take: a plain caller and code inside the genuine portal backend owning its name are refused (G-SCREENSHOT-DENY, G-SCREENSHOT-WINDOWS-DENY; ADR 0011 L8, #1169);
the UI's Show Pointer, which decides whether the frozen screen and the Selection or Screen screenshot taken from it have the pointer (the compositor pictures the output under the pointer both ways when the UI opens);
screen recording from the UI's video switch through org.gnome.Shell.Screencast (GNOME's software VP8/WebM pipeline into Videos/Screencasts) with the red panel indicator that stops it, the pointer in it only with Show Pointer on (GNOME's `draw-cursor`);
every active ScreenCast, RemoteDesktop and capturing InputCapture grant shows GNOME 51's remote access indicators (`status/remoteAccess.js`: the orange "Stop Screen Sharing" panel button, kept five seconds, and the record privacy icon for recordings other than the shell's own), and Stop revokes the grant permanently (#1162 F2, [capture-security.md](../capture-security.md));
on the Marlin image built in CI run 38878636595 (and the published image, nightly 38844351544) the portal frontend, the GNOME backend and the Screenshot/ScreenCast interfaces routed by `tuna-portals.conf` answer on the user bus on 5/5 boots (V-PORTAL*; availability only, not a consent flow), and that run's portal-security and remote-security jobs repeat the genuine GNOME 51 Screenshot/ScreenCast/RemoteDesktop consent, lock and revoke flows;
an app's interactive Screenshot request opens the shell's screenshot UI through `InteractiveScreenshot`, as in GNOME 51: the user's Capture returns that file, closing the UI or a lock returns nothing, and only the authenticated portal or shell may ask, unless `interactive-portal` is off (V-PORTAL-INTERACTIVE, G-SCREENSHOT-INTERACTIVE-OFF, SCREENSHOT-REQUEST, [portal-screenshot-consent.md](../portal-screenshot-consent.md#interactive-requests));
an app's PickColor request opens the shell's color picker through `org.gnome.Shell.Screenshot.PickColor`, as in GNOME 51: a click returns that pixel's color, Escape or a lock cancels, and only the authenticated portal or shell may ask (V-PORTAL-PICK-COLOR, [portal-screenshot-consent.md](../portal-screenshot-consent.md#color-picking));
ScreenCast is API version 5 (GNOME 52, mutter !5467): a stream announces its node with `PipeWireStreamAddedV2` (`node-id` and the never-reused `node-serial`), which is all xdg-desktop-portal-gnome 52 listens to, then with the deprecated `PipeWireStreamAdded` for 51 (V-PORTAL52-SCREENCAST runs that backend from its pinned main commit, #1636);
ScreenCast stream/close signals and Introspect change signals leave the event loop through an ordered queue, as GDBus emission does, so a bus that stops reading cannot stall frames or input, and a bus that stops answering revokes capture owners within 5 s (fail closed) instead of stalling the revocation scan (#657);
on the source-built Marlin image only, V-SERVICE-BOUNDARY checks that an untrusted app is refused capture, remote input and typed portal bootstrap, unlocked, locked and while holding any forged provider name it acquired (#776);
on the source-built Marlin image only, V-CAPTURE-SCREENSHOT checks an ordinary app's interactive Screenshot request through the installed portal with real keys: Escape returns nothing, Screen mode and Return return a PNG of the output's size, a dragged area returns the screen's pixels there and Window mode returns a clicked unfocused window at its own size, a lock closes the open UI and a locked session shows none;
on the source-built Marlin image only, V-CAPTURE-SCREENSHOT-MULTI checks Window mode's per-monitor selectors across a 100% primary and a hotplugged 125% second output with real Right/Left arrows and Return capturing the second output's window at its 125%-scaled pixel size, which passed in CI run 52892124078 (commit `55009a31a`; the run failed as a whole on other jobs);
on the source-built Marlin image only, V-CAPTURE-CAST-MONITOR checks that a monitor shared through the installed GNOME portal gives a frame of the output's mode size showing a window in place, and that a lock ends it for good, which passed in CI run 52969015499 (commit `a08eccdf3`; the run failed as a whole on other jobs);
on the source-built Marlin image only, V-CAPTURE-SCREENSHOT-POINTER checks Selection mode's Show Pointer toggle (`P` on then back off) over a two-colour window with the pointer in its left half before the UI opens, which passed in CI run 52892124078 (commit `55009a31a`; the run failed as a whole on other jobs);
on the source-built Marlin image only, V-CAPTURE-SCREENCAST checks the Record Screen UI's `V` toggle and a real dragged Selection recording through org.gnome.Shell.Screencast into VP8/WebM, stopped by the red panel indicator, whose decoded frame count, scaled area size and two window halves must be right, which passed in CI run 52892124078 (commit `55009a31a`; the run failed as a whole on other jobs);
the source-built Marlin image lane also has V-CAPTURE-PICK-COLOR for an ordinary app's PickColor request (a real click returns the screen's color there, Escape and a lock return none, a locked session shows no picker, no picture is left behind), which passed in CI run 51920681093 (commit `e5d08ba8f`; the run failed as a whole on other gates);
a window cast ends when its window closes, as in Mutter: the portal closes the caller's session and the PipeWire node goes (V-PORTAL-WINDOW-CAST, in the portal-security lane's container);
on the source-built Marlin image only, V-CAPTURE-CAST-PIXELS checks that a granted window cast's decoded PipeWire frame has the window's size and colour, which passed in CI run 52892124078 (commit `55009a31a`; the run failed as a whole on other jobs);
on the source-built Marlin image only, V-CAPTURE-LOCK checks that locking the session ends a window screen cast that was already granted, and that it stays ended after unlocking (#776);
on the source-built Marlin image only, V-REMOTE-LOCK checks that locking the session ends a granted RemoteDesktop session's keyboard and pointer (two sessions, since the portal refuses `Notify*` on a session that uses EIS: the portal refuses the first one's `Notify*`, and the second one's EIS connection is disconnected and hung up), and that they stay ended after unlocking (#776);
on the source-built Marlin image only, V-REMOTE-KEYSYM checks that a keyboard granted by the installed portal types a lowercase letter and a Shifted keysym by `NotifyKeyboardKeysym` into a GTK 4 window with no modifier left held, and that nothing is accepted or delivered after the session closes (it passed all three cases on the booted source-built Marlin image in [CI run 53101726241](https://github.com/tuna-os/tuna-desktop/actions/runs/53101726241) (commit `1c7cc6554`), a run that failed as a whole on other jobs; US layout, without gnome-remote-desktop, not the published image); on the same image only, V-REMOTE-TOUCH checks that a touchscreen and monitor granted by the installed portal put one contact down, move it and lift it by `NotifyTouch*` on a GTK 4 window at the asked positions, and touch nothing after the session closes (it passed all three cases on the booted source-built Marlin image in [CI run 53145796725](https://github.com/tuna-os/tuna-desktop/actions/runs/53145796725) (commit `cc13494901`, job `marlin-vm-integration` 164591193857, App-integration boot), a run that failed as a whole on other jobs; one monitor at scale 1, without gnome-remote-desktop, not the published image); on the same image only, V-REMOTE-CLIPBOARD checks that a RemoteDesktop session that asked for the clipboard before `Start` and was granted it offers text by `SetSelection` that a real key pastes in a GTK 4 Wayland window through `SelectionTransfer`, `SelectionWrite` and `SelectionWriteDone`, that text the window copies reaches the session as `SelectionOwnerChanged` (another owner) and is returned exactly by `SelectionRead`, and that after the session closes the portal refuses every clipboard call and the window still pastes its own text; it has not yet passed on a VM

Runa Tuna answers the portal's interactive screenshots and `PickColor` with the same service (`crates/shell-common/src/screenshot_request.rs`), checked in a session with the installed portal by `runa/requests`. The tool has no video switch while an app waits, also when it was already open or opening for a recording (unit tests `an_apps_request_*`); `runa/screenshot-request` checks in a session that a caller other than the compositor is refused.
Runa Tuna's direct screenshot keys save the PNG and offer the same bytes as `image/png` on the clipboard, as GNOME 51's `_storeScreenshot` does (G-RUNA-SCREENSHOT-COPY); the GTK fallback's direct keys do the same, in the nested session (G-SCREENSHOT-DIRECT-COPY). Neither shell's direct keys ask for a flash (unit test `screenshot_request::tests::a_direct_screenshot_asks_for_no_flash`; on screen, for Runa only, G-RUNA-SCREENSHOT-COPY).
In a headless Runa session: a recording has the red button in its first and last picture, and the button, the shortcut and the lock each end it with a whole file (S-RUNA-RECORDING, `runa/recording`).
In a headless Runa session: a caller that is not the compositor is refused (S-RUNA-SCREENSHOT-REQUEST, `runa/screenshot-request`).
