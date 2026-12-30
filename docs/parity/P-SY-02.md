# P-SY-02

**Behavior:** Multi-monitor and hotplug: the top bar on the primary output (as GNOME 51), windows follow outputs across hotplug

**Status:** pass (nested)

**Owner:** real panels/EDIDs untested; area casts staying anchored to their stage region across hotplug (meta-stream-source-area.c) are proven by `monitor_casts_stop_when_their_monitor_is_unplugged` only, with no real-DRM gate; the lid comes from libinput where Mutter reads UPower's LidIsClosed, so a session starting with the lid closed lights the panel until libinput's initial switch state arrives, and a real laptop lid is untested

**Tests:**

- cargo:hotplug_remove_and_readd_returns_windows_to_their_output
- cargo:moved_output_carries_its_windows
- cargo:rearranged_and_scaled_outputs_carry_their_windows_past_the_next_tick
- cargo:unplug_racing_a_wl_output_bind_keeps_the_client
- cargo:hotplug_prefers_stored_then_complete_existing_then_linear
- cargo:all_outputs_unplugged_then_replugged_restores_every_window
- cargo:outputs_returning_rearranged_after_a_full_unplug_take_their_windows_home
- cargo:maximizing_without_outputs_waits_for_an_output
- cargo:output_plugged_while_locked_shows_only_its_own_lock_surface
- runa:lock_screens_follow_monitors_changed
- cargo:update_devices_keeps_adds_and_removes_by_mutters_monitor_id
- cargo:colord_devices_follow_hotplug_and_a_replug_keeps_the_device_id
- cargo:monitor_casts_stop_when_their_monitor_is_unplugged
- proof:H-OUTPUTS
- proof:H-REHOME
- proof:H-ALL-UNPLUGGED
- proof:H-LOCK-HOTPLUG
- proof:H-COLORD
- proof:H-CAST-REMOVED
- proof:V-INTROSPECT-SCREEN
- proof:V-MULTI-OUTPUT
- cargo:closed_lid_switches_the_panel_off_only_beside_another_monitor
- cargo:closed_lid_layouts_configure_the_external_monitors_alone
- proof:D-LID-DOCKED
- proof:S-RUNA-MONITORS
- proof:S-RUNA-DOCKS

**Evidence:**

`crates/compositor/tests/outputs.rs`, `crates/compositor/tests/migration.rs`, `crates/compositor/tests/session_lock_protocol.rs`;
real DRM connector hotplug (vkms configfs, `scripts/tuna-hotplug-stress`, `docs/testing.md`) runs in ci.yml's `hotplug` lane, which `scripts/ci-select-lanes` selects for the hotplug harness and the DRM, window, lock, colord, ScreenCast and DisplayConfig code, and nightly at 30 rounds in the `nested stress` workflow: windows keep their geometry and output with every connector unplugged and return home on replug (H-ALL-UNPLUGGED, Mutter's `meta_window_update_for_monitors_changed`), an output plugged in while locked gets the shell's own lock surface and shows no session content (H-LOCK-HOTPLUG, unlockDialog.js `_updateBackgrounds`), colord keeps one display device per connected output and a replug its device id (H-COLORD, `meta_color_manager_monitors_changed`), and a portal monitor cast ends with Session.Closed when its monitor is unplugged (H-CAST-REMOVED, meta-stream-monitor.c);
virtio-gpu hotplug, rotation and unplug in the Marlin VM (V-INTROSPECT-SCREEN);
GNOME 51 draws its panel on the primary monitor only, as Tuna Desktop does (V-MULTI-OUTPUT checks one top bar on the primary output and none on the added one, and a GTK window fullscreened on the added output fills it and survives its unplug on the remaining output).
Mutter's `lid-is-closed` (#1363): with another monitor connected, closing a laptop lid (libinput's lid switch) switches the built-in panel off and configures the rest as a hotplug does, keyed without the panel (`meta_create_monitors_config_key_for_current_state`, `meta_monitors_config_new`), and opening it brings back the layout from before;
the panel alone stays lit (D-LID-DOCKED on two vkms connectors, A marked built-in, a uinput lid switch, kernel readback)
In a headless Runa session: the bar and the on-screen display move when their monitor is unplugged and go back with it (S-RUNA-MONITORS, `runa/monitors`).
In a headless Runa session: the docks and the space they reserve follow two monitors that are unplugged in turn (S-RUNA-DOCKS, `runa/docks`).
