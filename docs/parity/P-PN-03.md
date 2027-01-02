# P-PN-03

**Behavior:** Quick settings grid: Wi-Fi, Bluetooth, power mode, night light, dark style, volume, brightness

**Status:** pass (nested)

**Owner:** —

**Tests:**

- proof:G-QS-OPEN
- proof:A11Y-QS
- proof:G-QS-DIM-OPAQUE
- proof:G-QS-DIM-ALL
- proof:QS-DIM
- proof:QS-BOUNDS
- proof:G-QS-EXTERNAL-SYNC
- proof:G-QS-SERVICES
- proof:G-QS-WIFI-MENU
- proof:G-NM-AGENT
- proof:G-NM-ENTERPRISE
- proof:G-NM-VPN
- proof:G-NM-WIRED
- proof:G-QS-WIFI
- proof:G-NET-OFFLINE
- cargo:the_panel_shows_offline_without_a_primary_connection
- cargo:network_prompt_holds_the_keyboard_over_the_startup_overview
- cargo:a_disconnected_network_manager_shows_offline
- proof:G-QS-BT-MENU
- proof:G-QS-BLUETOOTH
- proof:G-QS-POWER
- proof:G-QS-DARK
- proof:G-QS-BRIGHTNESS
- proof:G-QS-SOUND-MENU
- proof:G-QS-SOUND-HIDE-RENAME
- proof:G-QS-INPUT-MENU
- runa:inputs_list_available_routes_and_fall_back_to_the_bare_node
- runa:excluded_outputs_drop_out_but_the_one_in_use_stays
- runa:renamed_outputs_show_their_custom_name_and_blank_is_ignored
- runa:migration_imports_choices_and_skips_bad_unset_and_kept_keys
- proof:G-QS-VOLUME
- proof:G-QS-ABSENT
- runa:power_mode_follows_gnome_51
- runa:networks_group_and_sort_like_gnome
- runa:security_follows_nm_flags
- runa:signal_icons_follow_gnome
- runa:at_most_eight_networks_show
- cargo:networks_dedupe_by_ssid_keeping_the_strongest_access_point
- cargo:non_utf8_ssids_are_shown_and_grouped_by_their_bytes
- cargo:signal_icons_switch_at_gnomes_thresholds
- cargo:picking_a_network_activates_saved_creates_new_or_opens_settings
- cargo:nm_device_states_decide_visibility_like_gnome
- cargo:several_adapters_are_told_apart_and_the_toggle_acts_on_all
- cargo:profile_selection_prefers_the_most_recent_then_the_first_by_name
- runa:devices_filter_and_sort_like_gnome
- runa:subtitle_and_icon_follow_gnome
- cargo:secrets_follow_key_management_like_gnome
- cargo:validators_follow_gnome
- runa:ports_share_a_sink_but_switch_distinct_routes_and_metadata_is_incremental
- proof:G-QS-WIRED
- runa:wired_toggle_and_menu_follow_gnome
- proof:G-QS-MIC
- proof:G-QS-MIC-EVENT
- proof:G-QS-SOUND-PORT
- runa:split_events_remove_capture_and_ignore_monitor_streams
- proof:G-QS-NIGHT
- proof:G-BATTERY
- runa:icons_follow_gnome_51_power_toggle
- runa:the_title_is_the_percentage_as_intl_formats_it
- runa:times_are_counted_in_words_like_gnome_settings
- runa:details_follow_each_upower_state
- cargo:without_a_system_bus_the_brightness_row_shows_only_with_a_backlight
- proof:V-RUNA-MENUS
- proof:S-RUNA-CONTROLS

**Evidence:**

GTK shell grid drives NetworkManager, BlueZ, power-profiles-daemon, logind brightness, PipeWire volume, and the GSettings tiles;
each tile hides without its daemon (`crates/shell-gtk/src/services.rs`);
proven against stub daemons;
GNOME's Wi-Fi menu lists, sorts and activates NetworkManager's networks, scanning while open (`crates/shell-gtk/src/wifi.rs`);
GNOME's Bluetooth menu lists paired devices and connects them (`crates/shell-gtk/src/bt_menu.rs`);
the shell is NetworkManager's secret agent, asking for Wi-Fi, 802.1X and external-UI VPN secrets, storing agent-owned user secrets through libsecret, and presenting each wired adapter in its own submenu (`docs/network-agent.md`);
the volume slider's sound output menu (`services.rs`) enumerates PipeWire device routes and follows `pw-dump --monitor` recording/volume events before the next frame (stubbed route and event gates);
as the Audio Devices Hider and Renamer extensions do, it leaves out the outputs `org.tuna.shell.audio-devices` hides (never the one in use) and shows renamed ones under their custom names (`crates/shell-common/src/audio_devices.rs`, G-QS-SOUND-HIDE-RENAME);
the microphone slider has the same kind of menu, offered with more than one input, whose pick sets the default source (`services.rs`, `audio_state.rs`, G-QS-INPUT-MENU: fixture-backed, two microphones, one input hides the arrow, an unplugged microphone is never written).
Still open on #1733: the stock Settings mixer (profiles, per-app volume, balance/fade/subwoofer, which is GNOME Settings driving pipewire-pulse, not re-implemented in the shell), alert selection, drag-end and hardware-key feedback sounds, the `input-feedback-sounds` consumer and the XWayland bell;
GTK 4.22's accessible bounds of the popover's buttons and toggle menu items match where they are drawn (QS-BOUNDS, `docs/testing/accessible-bounds.md`);
the Night Light tile toggles `night-light-enabled` (G-QS-NIGHT; the tint itself is P-DS-01) and the UPower battery indicator follows hotplug, charge state and the percentage setting, and quick settings lead with GNOME 51's battery pill (`PowerToggle`: icon and `Intl` percentage; the state and time left, in GNOME Settings' battery-row words, are the panel battery's tooltip and accessible name; a charge threshold reads "Not charging") (`crates/shell-common/src/battery.rs`, G-BATTERY)
On the installed Marlin image: Runa's quick settings open by a click and by Super+S (V-RUNA-MENUS, `runa/vm/drive`).
In a headless Runa session: Wi-Fi, the wired network, Bluetooth, the power mode and the brightness change in stand-ins for their services, and each button goes with its service (S-RUNA-CONTROLS, `runa/controls`).
