# P-OV-03

**Behavior:** Overview shows the dash with favorites and running apps; apps pin by dragging, reorder, unpin on Show Apps, and `favorite-apps` is followed live; an icon's menu pins and unpins

**Status:** pass

**Owner:** The notification list keeps the pin notice (GNOME's is transient); the dash is reachable by keyboard from the grid (Down past the last row), not yet from the window picker (P-A11Y-02)

**Tests:**

- proof:G-OV-SHELL-UI
- proof:G-DASH-FAVORITES-RUNNING
- proof:G-DASH-FAVORITES-RUNNING-FRACTIONAL
- proof:G-DASH-FAVORITES-RUNNING-RTL
- proof:G-DASH-PIN-DND
- proof:G-FAVORITES-LIVE
- proof:G-APP-MENU
- proof:G-FAVORITES-IMPORT
- runa:shared::app_favorites::tests::the_slot_follows_the_pointer_and_stops_after_the_favorites
- runa:shared::app_favorites::tests::a_drop_pins_after_the_favorites_before_it
- runa:shared::app_favorites::tests::no_slot_beside_the_dragged_favorite
- runa:shared::app_favorites::tests::insertion_clamps_like_splice
- runa:shared::app_favorites::tests::only_installed_apps_stay_and_once
- runa:shared::app_favorites::tests::legacy_pins_become_desktop_ids_once_each_unless_the_key_is_set
- runa:shared::app_favorites::tests::legacy_pins_are_imported_into_an_unset_key_only_once
- runa:shared::app_favorites::tests::a_key_the_user_set_keeps_its_value_over_legacy_pins
- runa:shared::app_favorites::tests::without_a_legacy_file_nothing_is_written
- runa:shared::app_favorites::tests::an_invalid_legacy_file_leaves_the_key_unset
- cargo:the_dash_is_as_wide_as_its_tiles_up_to_the_monitor
- cargo:icons_of_a_content_wide_dash_sit_in_the_centered_surface
- runa:show_apps_icon_is_nine_dots_at_dock_sizes
- runa:dash::tests::the_built_in_dash_shrinks_to_fit_its_monitor
- runa:dash::tests::the_built_in_dash_has_smaller_icons_on_monitors_up_to_1366_wide
- runa:drag::tests::room_for_a_dragged_app_does_not_shrink_the_dash_from_under_it
- proof:S-RUNA-DOCKS

**Evidence:**

GTK shell dash with favorites and GNOME's running dots (`crates/shell-gtk/src/overview.rs`);
recorded against GNOME 51 in `docs/gnome-parity.md`: overview dash 0.0% off;
in the nested session with `favorite-apps` set (a missing app between two favourites), one favourite and one other app running, the dash's accessible tree lists the favourites in schema order, a separator, the running app, then Show Apps, along the reading direction, with the running dot in the tree and drawn under exactly the running apps, at 100%, 125% and right to left (G-DASH-FAVORITES-RUNNING, #1198);
not yet run on the installed Marlin image;
the dash surface is as wide as its tiles up to the monitor's width and centered on it, and the icon bounds it publishes for minimize targets are offset into that centered surface (`dash_fit_width`, `dash_icon_origin`).
The dash's favorites are `org.gnome.shell favorite-apps` (`app_favorites.rs`, GNOME's `AppFavorites`): read at start and followed live whoever writes it (G-FAVORITES-LIVE), written with only the installed apps on each change, with GNOME's "Pinned to Dash" / "Unpinned From Dash" notification and Undo.
dash.js drag and drop: an app dragged from the grid or the dash shows the placeholder at the pointer's slot (`handleDragOver`) and a drop pins or moves it there (`acceptDrop`);
a drop on Show Apps, which reads "Unpin", unpins;
a drop anywhere else changes nothing, as in GNOME 51 (G-DASH-PIN-DND).
The old `tuna-shell/favorites.json` pins are imported once into `favorite-apps` when the shell starts with the key unset, and left in place for the legacy shell (G-FAVORITES-IMPORT).
The dash icon's menu is the app menu of P-OV-05 (G-APP-MENU);
Unlike GNOME, Runa's built-in dash starts at 32 px icons on a monitor up to 1366 wide, and at 64 px above that; a dock keeps the size its settings ask for (`the_built_in_dash_has_smaller_icons_on_monitors_up_to_1366_wide`; 1280x800 and 1600x900 under headless sway, S-RUNA-DOCKS);
dash.js `_adjustIconSize`: Runa's dash steps its icons down through 64, 48, 32, 24, 22 and 16 px until it fits the monitor's width with room for a dragged app, which is kept free also while nothing is dragged so that a drag does not change the size (`room_for_a_dragged_app_does_not_shrink_the_dash_from_under_it`), and scrolls when even 16 px icons don't fit (`the_built_in_dash_shrinks_to_fit_its_monitor`; 26 pinned apps on 1280x800 under headless sway, S-RUNA-DOCKS);
Runa's Show Apps picture is nine separate dots covering under a quarter of its box, at 16, 48 and 64 px as Rune covers it (`show_apps_icon_is_nine_dots_at_dock_sizes`, `runa/src/tests/show_apps.rs`) and at 48 px and 1x as drawn in the default auto-hiding dock under headless sway, at rest, hovered and checked (`runa/docks`); both run in `runa-gpu.yml`, outside the ledger's test list (#3727)
