# P-DS-05

**Behavior:** Super+P and XF86Display open the switch-monitor popup (Mirror, Join Displays, External Only, Built-in Only); the choice applies mutter's layout as a temporary display configuration

**Status:** partial

**Owner:** Mirror leads with the primary monitor rather than mutter's reversed order (not visible); owner: compositor.

**Tests:**

- proof:V-SWITCH-MONITOR
- proof:D-ROTATE-MONITOR
- cargo:switch_monitor_layouts_follow_mutter
- cargo:switch_monitor_needs_two_monitors_a_panel_and_a_common_mode
- cargo:switch_monitor_scales_follow_the_preferred_modes
- cargo:switch_monitor_choices_rearrange_two_outputs_and_carry_their_windows
- cargo:hub_carries_the_switch_monitor_state_and_choices
- cargo:monitor_switch_follows_the_0_75_clipboard_and_roundtrips
- cargo:the_popup_offers_gnomes_choices
- cargo:the_choice_after_the_one_in_effect_starts_selected
- cargo:rotate_builtin_cycles_transforms_and_keeps_adjacent_monitors_contiguous
- cargo:hub_carries_rotate_monitor_and_gates_lock_and_minor
- cargo:rotate_monitor_follows_set_activities_bounds_and_roundtrips

**Evidence:**

Implemented in #1195 following gnome-shell 51 `js/ui/switchMonitor.js:10-91`, `windowManager.js:743-745,1724-1725` and mutter 51 `meta-monitor-config-manager.c` `create_for_switch_config`, `meta-monitor-manager.c` `switch_config`.
Layouts are a compositor gate (`display_config::switch_config`, each verified by `ApplyMonitorsConfig`'s checks);
the two-output test applies each choice to a laptop and a projector and checks the outputs and windows like the hotplug tests;
wire 0.77 `SwitchMonitor` and `MonitorSwitch`.
The nested session has one output, so it cannot switch;
V-SWITCH-MONITOR drives the popup in the Marlin VM's two-head app-integration boot: with a virtio-gpu second head hotplugged, real QEMU Super+P opens it, P until Mirror and releasing Super mirrors both heads at their largest common mode, then Super+P joins them side by side, each read back from `GetCurrentState` with no confirmation asked.
Not run on real DRM or vkms outputs;
External Only and Built-in Only need a built-in panel, which the VM lacks.
`rotate-monitor` (`XF86RotateWindows`, #1536) is implemented via wire 0.79 `RotateMonitor` and `display_config::rotate_builtin_config`, cycling the lit built-in panel through transforms 0→1→2→3→0 as a temporary configuration (D-ROTATE-MONITOR on vkms, even while `orientation-lock` is on).
