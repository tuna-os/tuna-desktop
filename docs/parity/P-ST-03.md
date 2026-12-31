# P-ST-03

**Behavior:** Power panel: GNOME 51 brightness interface, power saving, idle dim/blank and power policies

**Status:** partial

**Owner:** Recorded deviations (maintainer decision on #355): the brightness adapter follows `idle-brightness` live where GNOME 51 reads the key once, and fails positive operations without an associated backlight where GNOME accepts them, so a changed setting or a missing panel is never reported as a successful brightness change; the unlock hint does not hide on power-save changes (owner: shell)

**Tests:**

- proof:G-QS-BRIGHTNESS
- proof:G-KEY-BRIGHTNESS
- proof:G-MONITOR-BRIGHTNESS-KEYS
- proof:G-BRIGHTNESS-CONTRACT
- proof:V-BRIGHTNESS-CONTRACT
- proof:G-POWER-SAVE-MODE
- proof:D-POWER-SAVE
- proof:LOCK-IDLE-FRAMES
- proof:G-QS-POWER
- proof:G-SETTINGS-IDLE
- proof:G-IDLE-FADE
- proof:V-GSD-PLUGINS
- proof:V-GSD-POWER-IDLE
- proof:V-POWER-BUTTON
- cargo:power_save_mode_round_trips_over_a_private_bus
- cargo:gsd_blank_and_unblank_turn_outputs_off_and_on
- cargo:standby_and_suspend_disable_outputs_like_off
- cargo:unknown_is_never_entered_or_left
- cargo:values_outside_mutters_switch_stop_scanout_without_disabling
- cargo:locked_hidden_and_tabbed_frame_callbacks_obey_visibility
- cargo:lock::auth_transport_ui_tests::actual_gtk_settled_lock_screen_requests_no_frames
- cargo:the_session_target_starts_gnome_51s_plugins_except_those_tuna_owns
- cargo:the_leader_fifo_hangs_up_for_the_monitor_when_the_session_ends
- cargo:bus_callers_inhibit_and_their_departure_releases_the_idle_lock
- cargo:inhibit_validates_like_gnome_session_and_unions_flags
- cargo:gsd_power_key_shutdown_opens_the_shells_dialog_and_follows_its_answer
- proof:S-RUNA-CONTROLS
- proof:S-RUNA-POLICY

**Evidence:**

Shell backlight control through logind works from the slider and keys (G-QS-BRIGHTNESS, G-KEY-BRIGHTNESS, G-MONITOR-BRIGHTNESS-KEYS);
the shell exports `org.gnome.Shell.Brightness` with GNOME 51's surface and dim/auto arithmetic against a controlled sysfs/logind fixture (G-BRIGHTNESS-CONTRACT, `docs/brightness-contract.md`), and in the Marlin VM the installed shell serves the same interface against the VM's real empty backlight inventory with a false capability and harmless policy resets (V-BRIGHTNESS-CONTRACT; no physical control);
DisplayConfig `PowerSaveMode` is read-write with Mutter 51 semantics (`crates/compositor/src/power_save.rs`): 3/2/1 stop scanout and turn every CRTC off on hardware, 0 repaints and modesets back, -1 is ignored, frames complete on Mutter's 100 ms dummy flip and orientation tracking is inhibited;
G-POWER-SAVE-MODE drives gsd 51's dim → blank → unblank → undim sequence nested (scanout stops, repaint and exact backlight baseline return);
D-POWER-SAVE blanks a locked session on vkms (the connector goes off and the compositor main loop all but sleeps; 0 relights it with a full repaint of the still lock screen, #1122): the dummy flip owes the hidden windows of a locked session no frame (`locked_hidden_and_tabbed_frame_callbacks_obey_visibility`) and a settled GTK lock screen runs no frame clock (LOCK-IDLE-FRAMES, gtk-shell job).
The Power Mode tile switches profiles (G-QS-POWER) and `idle-delay` fades and blanks before locking (G-SETTINGS-IDLE, G-IDLE-FADE).
The installed session starts gnome-settings-daemon 51's power plugin with GNOME's own units (`share/systemd/user/tuna-session.target`, plugin table in [settings-map.md](../settings-map.md#gnome-settings-daemon-plugins), V-GSD-PLUGINS);
it reads the compositor's IdleMonitor, the `InhibitedActions` and `SessionIsActive` of the compositor's `org.gnome.SessionManager` (`crates/compositor/src/session_manager.rs`) and the shell's ScreenSaver.
V-GSD-POWER-IDLE observes, in the Marlin VM, gsd-power's own `SetDimming(true)`, the idle lock, `PowerSaveMode=3` in the compositor snapshot, and the wake to 0 with undimming.
The session also starts gsd 51's media-keys plugin, which holds logind's power, suspend and hibernate key inhibitor and applies `power-button-action`: `interactive` opens the shell's end-session dialog through the compositor's `org.gnome.SessionManager.Shutdown`, `suspend`/`hibernate` go through logind, `nothing` does nothing, so logind's HandlePowerKey never powers the machine off;
V-POWER-BUTTON checks the inhibitor and drives the ACPI power button from QMP in the Marlin VM with the hostnamed chassis set to a desktop for the fixture (gsd 51 powers off a `vm` chassis for every value but `nothing`).
Open (hardware, tracked elsewhere): the installed-image gates for automatic suspend after `sleep-inactive-*-timeout` (gsd-power never suspends a VM), battery/AC, lid and ambient-sensor policies ([#1072](https://github.com/tuna-os/tuna-desktop/issues/1072));
physical panel dimming, the CRTC disable, physical power, suspend and hibernate keys and those policies on real hardware ([#1049](https://github.com/tuna-os/tuna-desktop/issues/1049))
In a headless Runa session: the brightness slider and the power mode change in stand-ins for their services (S-RUNA-CONTROLS, `runa/controls`), and the session locks by itself after `idle-delay` (S-RUNA-POLICY, `runa/policy`).
