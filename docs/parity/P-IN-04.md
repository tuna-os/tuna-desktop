# P-IN-04

**Behavior:** Mouse, touchpad, pointing-stick and trackball settings from GNOME Settings

**Status:** partial

**Owner:** —

**Tests:**

- proof:V-MOUSE-HANDEDNESS
- proof:V-POINTER-LIVE
- proof:V-POINTER-HOTPLUG
- proof:G-SETTINGS-POINTER
- proof:D-INPUT-AT-STARTUP
- cargo:drm::input_drain::tests::queued_events_arrive_on_the_first_dispatch_without_readiness
- cargo:drm::input_drain::tests::a_ping_drains_what_a_resume_queued_and_readiness_still_works
- proof:D-POINTER-SETTINGS
- cargo:drm::libinput::tests::pointer_policy_carries_the_mouse_keys
- cargo:drm::libinput::tests::touchpad_policy_carries_the_touchpad_keys
- cargo:drm::libinput::tests::trackball_policy_takes_mouse_motion_and_trackball_buttons
- cargo:drm::libinput::tests::pointing_stick_policy_takes_its_own_speed_profile_and_scroll_method
- cargo:drm::libinput::tests::later_mutter_classes_win_on_combined_capabilities
- cargo:drm::libinput::tests::touchpad_scrolling_replays_mutters_two_finger_then_edge_sequence
- cargo:drm::libinput::tests::scroll_buttons_map_like_meta_clutter_button_to_evdev
- cargo:drm::libinput::tests::touchpad_enums_map_to_libinput_values
- cargo:drm::libinput::tests::supported_profiles_and_unsupported_fallback_use_device_default
- cargo:drm::libinput::tests::snapshot_names_every_profile_libinput_reports
- cargo:drm::devices::tests::a_two_finger_touchpad_counts_for_its_own_settings
- cargo:drm::devices::tests::the_last_two_finger_touchpad_leaving_reconfigures_the_rest
- cargo:touchpad_handedness_overrides_or_tracks_mouse_changes
- cargo:input_handedness_survives_the_positional_control_wire
- cargo:pointer_acceleration_nicks_and_wire_roundtrip
- cargo:device_setting_nicks_follow_gsettings_desktop_schemas_51
- cargo:device_settings_default_to_gnome_51_and_survive_the_positional_wire
- cargo:custom_accel_curves_and_dwt_timeout_survive_positional_control_wire
- cargo:custom_accel_falls_back_like_mutter_51
- cargo:custom_accel_config_reads_like_mutter_51

**Evidence:**

Every GNOME 51 touchpad, mouse, trackball and pointing-stick key Mutter 51 applies reaches libinput live and on hotplug, with Mutter's per-class rules and apply order (`crates/compositor/src/drm/libinput.rs`, `docs/settings-desktop-inventory.md`): handedness, natural scroll, speed (pointing sticks their own), per-class acceleration profile with its own `custom-accel-config` curve (Mutter's `d`/`ad` reading and fallback curve; a curve libinput rejects keeps the device default), touchpad tap-to-click, tap button map, tap-and-drag and its sticky lock, disable-while-typing and its timeout, send-events (libinput itself suspends a `disabled-on-external-mouse` touchpad while a mouse is plugged), click method and two-finger/edge scrolling (edge yields while any touchpad scrolls with two fingers; settings reapply when the last one leaves), middle-click emulation for mice, touchpads and trackballs, mouse/trackball scroll-wheel emulation and the pointing-stick scroll method.
libinput calls newer than the pinned bindings are resolved from the running libinput (custom curves 1.23, sticky drag lock 1.27, typing timeout 1.31);
where it lacks one the device keeps its default and reports the option unavailable.
Settings reach each device as an owned command, resolved on the main loop and carried out by the device table (`crates/compositor/src/drm/devices.rs`).
Each device reports its applied libinput state with per-option availability in `input_devices`.
Devices present at login are added, with these settings, as soon as the session starts or resumes: the compositor drains libinput's startup and resume queues on the next loop dispatch, as Mutter's seat does after assigning it (`crates/compositor/src/drm/input_drain.rs`), where it used to add them only at the first input or hotplug;
D-INPUT-AT-STARTUP (drm-smoke) requires a uinput mouse created before the compositor among `input_devices` within 10 s with no input event.
On the Marlin image built in CI run 38878636595 a live GNOME primary-button flip swaps left/right for a GTK client, mouse speed and natural scroll reach the libinput device and restore, and a hotplugged USB mouse arrives with the current settings (V-MOUSE-HANDEDNESS, V-POINTER-LIVE, V-POINTER-HOTPLUG; the published-image nightly 38844351544 runs V-MOUSE-HANDEDNESS only);
V-POINTER-LIVE also checks the mouse acceleration profile (flat then adaptive), mouse middle-click emulation and scroll-wheel emulation (button 2 with lock, then off) and, on current builds, a custom curve applied, a libinput-rejected curve keeping the device default and Mutter's fallback curve, availability-gated (CI evidence for the custom curves follows this change);
G-SETTINGS-POINTER proves the nested GSettings-to-compositor path for every key.
D-POINTER-SETTINGS (drm-smoke, vkms) reads libinput's own configuration back from emulated uinput devices (ADR 0008): a mouse, a trackball (ID_INPUT_TRACKBALL), a pointing stick (INPUT_PROP_POINTING_STICK) and an RMI4 clickpad arrive with GNOME 51's defaults, take every live key with Mutter's class rules (custom curves on the trackball and touchpad; sticky drag lock falls back to the timeout lock on libinput 1.25), follow hotplug and reset (CI evidence follows this change).
Gaps: on libinput older than 1.27/1.31 sticky drag lock and the typing timeout are unavailable and reported so;
settings re-applied across a native compositor restart are unproven;
no physical touchpad, trackball or pointing stick is qualified ([#343](https://github.com/tuna-os/tuna-desktop/issues/343))
