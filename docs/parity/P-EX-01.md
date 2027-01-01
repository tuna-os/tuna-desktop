# P-EX-01

**Behavior:** Dash to Dock (the most installed GNOME Shell extension, opt-in; GNOME 51 itself shows the dash only in the overview): the dash as a dock outside the overview, intellihide and autohide, bottom/left/right/top and panel mode, icon size and scaling, a strut while fixed, read from the extension's own keys at its dconf path

**Status:** partial

**Owner:** Remaining Dash to Dock keys owned by the dock follow-up pull requests

**Tests:**

- proof:G-DOCK-OFF
- proof:G-DOCK-VISIBLE
- proof:G-DOCK-INTELLIHIDE
- proof:G-DOCK-STRUT
- proof:G-DOCK-POSITION
- proof:G-DOCK-ICON-SIZE
- proof:G-DOCK-CLICK
- proof:G-DOCK-PREVIEWS
- proof:G-RUNA-DOCK-PREVIEWS
- proof:G-DOCK-SCROLL
- proof:G-DOCK-INDICATOR
- proof:G-DOCK-GROUP
- proof:G-DOCK-BADGE
- proof:G-DOCK-PLACES
- proof:G-DOCK-ANIMATION
- proof:D-DOCK-PRIMARY
- proof:D-DOCK-PREFERRED
- proof:D-DOCK-MULTI
- proof:D-DOCK-PRESSURE
- cargo:the_fade_eases_out_quad
- cargo:docks_go_on_every_output_or_the_preferred_one
- cargo:the_barrier_takes_the_threshold_only_while_pressure_is_asked
- cargo:pushing_past_the_edge_reveals_at_the_threshold_once
- cargo:pressure_older_than_a_second_lapses
- cargo:absolute_motion_reveals_on_arrival
- cargo:dock_pressure_follows_dock_overlap_and_set_dock_pressure_set_blur_style
- cargo:clicks_follow_dash_to_docks_actions
- cargo:preview_actions_show_the_menu_by_dash_to_docks_rules
- cargo:a_shell_menu_keeps_the_keyboard_as_windows_come_and_go_under_it
- cargo:scrolling_cycles_windows_or_switches_workspace
- cargo:indicators_mark_each_window_up_to_four
- cargo:intellihide_dodges_the_windows_its_mode_names
- cargo:hovering_or_a_menu_keeps_a_dodging_dock_and_the_overview_always_shows_it
- cargo:autohide_alone_hides_until_revealed_and_neither_keeps_it_shown
- cargo:a_fixed_dock_always_shows_except_over_fullscreen
- cargo:icons_shrink_to_dash_to_docks_sizes_unless_fixed
- cargo:shared_keys_keep_dash_to_docks_types_and_defaults
- cargo:only_a_dock_that_is_on_skips_the_startup_overview
- cargo:enabling_the_extension_in_gnome_shell_turns_the_dock_on
- cargo:a_fixed_dock_shrinks_the_work_area_like_a_strut
- cargo:reserved_sums_each_edges_zones_and_margins
- cargo:a_maximized_or_fullscreen_window_reaches_the_dock_until_minimized
- cargo:dock_overlap_follows_the_osk_auto_shift_and_round_trips
- runa:updates_merge_and_take_lenient_types
- runa:the_last_sender_shows_and_a_leaving_sender_takes_its_entry
- runa:a_query_reply_fills_only_what_updates_have_not_set
- runa:counts_read_as_dash_to_dock_writes_them
- runa:a_live_app_updates_queries_and_leaves
- cargo:a_window_belongs_to_the_app_its_id_or_startup_class_names
- cargo:a_sandboxed_window_belongs_only_to_its_sandboxs_apps
- cargo:a_window_is_its_entrys_app_else_its_sandboxs_else_its_own
- cargo:windows_without_an_app_share_an_item_by_app_id
- cargo:window_sandboxes_are_sent_on_change_and_to_newcomers_from_minor_102
- proof:S-RUNA-DOCKS
- proof:S-RUNA-DEFAULTS

**Evidence:**

Built in (`crates/shell-gtk/src/dock.rs`, `docs/dock-and-blur.md`): `org.tuna.shell.dock` at `/org/gnome/shell/extensions/dash-to-dock/` with Dash to Dock's key names, types and defaults, off by default (`enabled`, or the extension's UUID in `org.gnome.shell enabled-extensions`);
the compositor reports which windows overlap the dock (`DockOverlap`, control 0.70) and subtracts a fixed dock's exclusive zone from the work area.
Nested proof frames `gtk-shell-artifacts/dock/dock-*.png`.
Click, shift and middle-click actions, scroll actions, running-indicator styles, Show Apps at top, the trash and mounts follow Dash to Dock's keys (the app spread is the overview); the previews actions open a window-preview menu (`crates/shell-gtk/src/dock_previews.rs`; in Runa `runa/src/dock_previews.rs`, G-RUNA-DOCK-PREVIEWS in `runa/previews`).
Unity LauncherEntry count badges, progress bars and urgent marks on the dock's and the dash's app icons (`crates/shell-gtk/src/launcher_entry.rs`, Dash to Dock's `launcherAPI.js`; no quicklists).
An app's windows share one icon: they are matched to its desktop file by name, `StartupWMClass` or the Flatpak or Snap they come from (`AppProvider::window_app`, `WindowSandboxes`, control 0.102), and windows no desktop file claims share one by app id, where GNOME gives each its own.
Multi-monitor and preferred-monitor docks and the pressure barrier are proven on vkms (`scripts/tuna-dock-monitors-proof`);
`scripts/tuna-dock-hardware-check` repeats them on a laptop with an external monitor.
`disable-overview-on-startup` starts the session on the desktop while the dock is on (`crates/compositor/src/dock_startup.rs`).
Runa also shows volumes that are not mounted, with `show-mounts-only-mounted` off: a click mounts one, asks for its passphrase where it has one, and opens it (`runa/notices`, with a stand-in for the volume monitor; run by `runa-gpu.yml`, so not cited above). The GTK shell does not.
In Runa Ctrl+Alt+Tab goes to the dock too, outside the overview: a hidden one comes, Tab and the arrows walk it, and Escape or a click on a window gives the keyboard back (`runa/accessible`, run by `runa-gpu.yml`). The GTK shell's list has no dock.
The Extensions app (`tuna-extensions`, #1573) turns the dock on and edits its main keys under Built-in Features, writing the same keys (`crates/extensions-app/src/extension_settings.rs`, gtk-shell step "Prove the Extensions window's settings rows write their keys").
In a headless Runa session: each of two monitors has a dock that hides from its own windows and comes back at a push, also after a monitor is unplugged (S-RUNA-DOCKS, `runa/docks`).
In a headless Runa session: the dock hides from a window and a click goes through an app's windows (S-RUNA-DEFAULTS, `runa/defaults`).
