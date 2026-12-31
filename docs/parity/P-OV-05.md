# P-OV-05

**Behavior:** App grid with pages and folders; an app icon's context menu (right click, long press, Shift+F10 or Menu)

**Status:** pass (nested)

**Owner:** The GTK shell has no parental-controls app filter; Runa hides blocked apps from the grid, search and dash, and their Pin to Dash (`runa/parent`); a window-backed app has no App Details; the compositor now leaves Escape to an open popup grab instead of closing the overview

**Tests:**

- proof:G-OV-APPGRID
- proof:G-APP-FOLDERS
- runa:folders_take_apps_by_id_and_category_minus_exclusions
- proof:G-APP-GRID-PAGES
- runa:grid_modes_follow_the_area_like_gnome
- cargo:app_grid_strip_stays_above_the_shells_icon_grid
- cargo:the_app_grid_starts_below_the_workspace_strip
- cargo:app_grid::tests::the_grid_starts_below_the_strip_at_every_height
- proof:G-FOLDER-DND
- runa:folder_lists_change_like_gnome
- proof:G-GRID-REORDER
- runa:grid_reorders_and_saves_like_gnome
- proof:G-GRID-DRAG-PAGE
- proof:G-GRID-HOVER
- proof:G-GRID-PAGE-PEEK
- proof:G-GRID-SHORT-PAGES
- proof:G-GRID-FOLDER-WIDTH
- runa:moving_between_pages_preserves_the_short_source_page_on_rebuild
- runa:page_moves_spill_only_into_following_pages_and_deduplicate_saved_ids
- proof:G-FOLDER-ZOOM
- proof:G-GRID-PAGE-ANIM
- proof:G-LAUNCH-ZOOM
- proof:G-GRID-FADE
- cargo:grid_animation::tests::curves_match_clutter_easing_modes
- cargo:grid_animation::tests::gnome_51_durations
- cargo:grid_animation::tests::reduced_motion_keeps_fades_and_off_keeps_nothing
- proof:V-APP-GRID
- proof:G-APP-MENU
- proof:G-DASH-PIN-DND
- cargo:app_menu::tests::a_stopped_app_offers_new_window_pin_and_details
- cargo:app_menu::tests::a_running_app_lists_its_windows_even_one_and_can_quit
- cargo:app_menu::tests::a_new_window_action_replaces_the_new_window_row
- cargo:app_menu::tests::a_single_window_app_has_no_new_window
- cargo:app_menu::tests::the_other_gpu_is_for_a_stopped_app_with_two_gpus
- cargo:app_menu::tests::pinning_needs_a_desktop_file_and_a_writable_key
- cargo:app_menu::tests::a_window_backed_app_has_its_windows_and_quit_only
- cargo:app_menu::tests::separators_never_lead_trail_or_double
- runa:shared::switcheroo::tests::the_discrete_card_that_is_not_the_default_wins
- runa:shared::switcheroo::tests::a_default_discrete_card_beats_a_non_default_integrated_one
- proof:V-RUNA-APP-GRID
- proof:S-RUNA-TOUCH
- proof:S-RUNA-PARENT

**Evidence:**

Show Apps opens the grid;
folders come from GNOME's org.gnome.desktop.app-folders (ids, categories, exclusions, translated names);
GNOME's pages (grid mode by shape, 8x3 on a wide screen), folder labels ellipsize within the tile instead of widening homogeneous cells beyond the viewport, page indicators and side arrows, wheel, swipe and PageUp/PageDown (`overview.rs`);
GNOME's drag edits: an app dropped on another makes a folder named from their shared category, one dropped on a folder joins it, one dragged out of the folder dialog leaves it (the emptied folder is deleted) (`folders.rs`), with the client's drag icon drawn at the pointer;
GNOME's order from `app-picker-layout` (saved items by page and position, the rest by name), a 200ms hover within 20px of a tile's side reflows live, drop saves and cancellation restores the layout;
saved per-page boundaries preserve short pages across catalog rebuilds;
while dragging, adjacent page icons slide into the 10% hints over 150ms and hints replace the arrows, an edge bump turns the page at once and a hovered hint after a second, repeating each second;
GNOME 51's grid animations (`grid_animation.rs`, `grid_pager.rs`): the folder dialog zooms out of its icon and back over 200 ms as the icon fades (Escape closes it and the overview stays, G-FOLDER-ZOOM), pages switch over 300 ms ease-out-cubic with the page dots following, swipes settle as GNOME's SwipeTracker, the arrows fade over 200 ms, launches zoom the icon and label to 3x over 250 ms, dragged icons scale and fade, new icons appear in place (GNOME 51 never calls AppIcon.scaleIn()), reflowed icons slide staggered 10 ms, and Show Apps slides the grid up from below the monitor and back over 250 ms ease-out-sine;
all instant with animations off, fades only under Reduced Motion (where the grid fades in over 400 ms after 100 ms and out over 400 ms).
The app-icon menu (appMenu.js, opened as appDisplay.js `AppIcon.popupMenu` does, on grid, dash and search-result icons: `app_menu.rs`) lists in GNOME's order and under GNOME's conditions the app's open windows under "Open Windows", New Window (unless its desktop file has a `new-window` action), the desktop actions, the launch on the discrete (or integrated) GPU for a stopped app only while switcheroo-control reports two (`switcheroo.rs`), Pin to Dash / Unpin, App Details (only with GNOME Software installed) and Quit for a running app;
every row works (G-APP-MENU) and Escape closes the menu alone;
on the installed Marlin image V-APP-GRID opens the grid from Show Apps, pages thirty fixture apps, turns a page and launches an app from its tile (`scripts/lib/vm_shell_gates.py`)
On the installed Marlin image: Super+A opens Runa's app grid with the installed apps (V-RUNA-APP-GRID, `runa/vm/drive`).
In a headless Runa session: a finger turns the pages of the grid and of a folder, moves an app and opens its menu (S-RUNA-TOUCH, `runa/touch`).
In a headless Runa session: a blocked app is in neither the grid, the search nor the dash (S-RUNA-PARENT, `runa/parent`).
