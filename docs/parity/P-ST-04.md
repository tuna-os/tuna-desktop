# P-ST-04

**Behavior:** Privacy device controls: camera, microphone and sound-output disable, privacy screen and USB protection

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-PRIVACY-PORTAL
- proof:V-USB-PROTECTION
- proof:V-RETENTION
- proof:V-PRIVACY-PERSIST
- cargo:privacy::tests::live_pw::live_native_executor_mutes_restores_and_refuses_wrong_identity
- cargo:lockdown::tests::live_bus::real_portal_denies_camera_while_disabled_and_readmits_on_restore
- cargo:lockdown::tests::poll_syncs_all_three_switches_and_keeps_absent
- cargo:privacy::tests::live_pw::live_enforcer_mutes_bypass_and_restores_devices
- cargo:privacy::tests::live_pw::live_enforcer_cuts_apps_off_the_camera_and_keeps_it
- runa:portal_lockdown::tests::the_switches_are_read_before_the_name_is_taken_set_and_followed
- runa:portal_lockdown::tests::a_set_that_the_settings_refuse_is_an_error_and_changes_nothing
- runa:portal_lockdown::tests::only_the_portal_frontend_may_set_a_switch
- runa:portal_lockdown::tests::a_name_that_is_anothers_is_taken_once_it_is_free
- runa:shared::audio_state::tests::privacy_scan_cuts_off_what_a_camera_feeds_but_not_screen_shares
- runa:shared::audio_state::tests::privacy_scan_requires_mute_on_every_unmuted_device
- runa:shared::privacy::tests::plan_restore_unmutes_only_tracked_nodes
- runa:shared::privacy::tests::restore_cycle::disable_beyond_per_tick_cap_restores_every_node
- cargo:privacy_screen::tests::the_setting_switches_unlocked_screens_without_writing_itself_back
- cargo:privacy_screen::tests::the_hotkey_writes_the_setting_back
- cargo:privacy_screen::tests::locked_and_absent_screens_are_never_written
- cargo:mutter::tests::current_state_reports_privacy_screens_as_mutter_does
- cargo:session_manager::tests::session_is_locked_follows_loginds_locked_hint
- cargo:session_manager::tests::a_lock_from_before_the_follower_counts_even_when_active_is_unreadable
- proof:S-RUNA-WELLBEING

**Evidence:**

The GTK shell publishes `disable-camera`, `disable-microphone` and `disable-sound-output` as the standard Lockdown portal backend (`crates/shell-host/src/lockdown.rs`, started by `crates/shell-gtk/src/privacy_portal.rs`), and the shipped `packaging/marlin/tuna-portals.conf` routes Lockdown to it, so xdg-desktop-portal denies new camera requests as GNOME 51 does;
G-PRIVACY-PORTAL verifies this against the real portal in the nested proof and against the installed .deb (tuna-deb-installed-proof, CI run 38878636595).
On the PipeWire graph the shell also mutes every source or sink while microphone or sound output is disabled, re-mutes bypasses and restores only what it muted, and cuts off what a v4l2/libcamera camera feeds while leaving the camera and screen shares alone (`crates/shell-common/src/privacy.rs`, `privacy_enforcer.rs`, `services.rs`, [privacy-enforcement.md](../privacy-enforcement.md));
these are deliberate extensions where GNOME has no enforcer, and the CI-required native-executor proof covers source mute/restore, apps on a camera and wrong-identity refusal.
Runa Tuna runs the same enforcement files, but serves the Lockdown backend itself (`runa/src/portal_lockdown.rs`, on the connection that the compositor names as the shell's), where only the portal frontend may set a switch (`runa/wellbeing`).
`usb-protection` and `usb-protection-level` are read by gnome-settings-daemon's usb-protection plugin, which the installed session now starts (V-GSD-PLUGINS);
it acts only through a running USBGuard daemon.
**Disposition (owner decision on #356, 2026-12-02):** USBGuard is deliberately not shipped by default in v1: the Marlin GNOME baseline image does not ship it, GNOME Settings hides the row when USBGuard is absent, and a default-on USB policy daemon would be new security behaviour on every variant, so shipped behaviour matches the baseline.
For users who install it, V-USB-PROTECTION runs usbguard sideloaded in the marlin-vm lane: a USB disk hotplugged on the locked session stays unauthorized in the kernel at level `lockscreen`, with admitted controls (setting off while locked; plugged in again after the unlock).
Tuna's session manager serves `SessionIsLocked` from logind's `LockedHint` as gnome-session 51 does (`crates/compositor/src/session_manager.rs`), which the plugin needs to admit a keyboard, mouse or hub plugged in while locked;
V-USB-PROTECTION requires a hotplugged USB keyboard to be admitted on the locked session while a disk stays refused.
That gate stays on the source-built image only, because the published image deliberately does not ship USBGuard.
Retention is gnome-settings-daemon's housekeeping plugin, in the same lane: V-RETENTION shows trash older than `old-files-age` purged only while `remove-old-trash-files` is on (the plugin's hourly purge timer shortened to 4 s by a test-layer preload) and its `EmptyTrash` D-Bus call, the one behind Settings' button, emptying the trash;
V-PRIVACY-PERSIST shows the camera, microphone and trash keys, and the Lockdown backend's answers, kept over a real restart.
Both gates passed on the source-built image in the marlin-vm leg of [ci.yml run 51377597370](https://github.com/tuna-os/tuna-desktop/actions/runs/51377597370) at `ecc26ec44`.
`remove-old-temp-files` deletes nothing under systemd, by gsd's own design.
Both gates also run on the published image, starting with the first release that contains that harness change: the nightly uses the shipped release's harness, and beta.4's has neither gate.
No published-image run of them has happened yet.
`privacy-screen` is consumed by the compositor's DRM backend as mutter 51 does: KMS `privacy-screen sw-state` is switched on unlocked connectors, hw-state changes (the hotkey) write the setting back, and `GetCurrentState` reports `privacy-screen-state` `(bb)` (`crates/compositor/src/privacy_screen.rs`);
unit-tested against a fake connector, hardware privacy screens unmeasured.
Corral on the published image `marlin@sha256:ae6363c1…` (2026-10-30, [evidence](../marlin/2026-10-30-privacy-devices/README.md)): it ships `tuna-desktop 1.0.0beta.1`, which predates this enforcement;
Settings' camera switch (real clicks) denies and readmits a real portal client through xdg-desktop-portal-gnome's Lockdown, microphone/sound output are unenforced, no gsd plugin runs (Settings' Empty Trash does nothing), and USBGuard is not installed.
With main `a3308583` sideloaded, Tuna's Lockdown backend serves the portal and the shell mutes/unmutes on the keys;
the camera destroy path, camera hardware and unclassified virtual camera providers remain open ([#356](https://github.com/tuna-os/tuna-desktop/issues/356))
