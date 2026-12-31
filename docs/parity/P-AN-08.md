# P-AN-08

**Behavior:** App grid animations: folder zoom, launch zoom, page switch curve, swipe settle, page dots and page arrows (GNOME 51 defines AppIcon.scaleIn() but never calls it, so new icons do not scale in)

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-GRID-PAGE-ANIM
- proof:G-GRID-PAGE-REDUCED
- proof:G-FOLDER-ZOOM
- proof:G-LAUNCH-ZOOM
- proof:G-GRID-ACTIVATE-RUNNING
- proof:G-GRID-FADE
- proof:G-GRID-PAGE-PEEK
- cargo:grid_animation::tests::curves_match_clutter_easing_modes
- cargo:grid_animation::tests::gnome_51_durations
- cargo:grid_animation::tests::reduced_motion_keeps_fades_and_off_keeps_nothing
- cargo:grid_animation::tests::slow_down_factor_stretches_durations_and_delays
- cargo:grid_animation::tests::folder_dialog_zooms_from_its_icon
- cargo:grid_animation::tests::launch_zoom_triples_and_stays_on_the_monitor
- cargo:grid_animation::tests::page_switch_eases_out_cubic_over_300_ms
- cargo:grid_animation::tests::page_dots_follow_the_drawn_position
- cargo:grid_animation::tests::swipe_history_keeps_150_ms_of_moves
- cargo:grid_animation::tests::a_swipe_goes_at_most_a_page_past_where_it_began
- cargo:grid_animation::tests::released_swipes_settle_as_gnome_swipe_tracker
- cargo:the_plan_follows_app_icon_activate
- cargo:a_stopped_app_launches_with_the_zoom_even_with_ctrl
- cargo:exact_running_app_activates_before_close_without_spawning_or_zooming
- cargo:ctrl_or_middle_on_a_running_app_opens_a_new_window_with_the_zoom
- cargo:ctrl_on_a_running_single_main_window_app_raises_it
- cargo:failed_spawn_keeps_overview_open_without_the_zoom
- cargo:can_open_new_window_reads_the_desktop_file_like_shell_app
- cargo:the_new_window_action_is_parsed_like_exec
- cargo:open_new_window_runs_the_action_else_launches_again
- cargo:grid_animation::gtk_zoom_tests::actual_gtk_zoom_applies_all_properties_including_terminal_frame
- cargo:overview::gtk_page_dot_tests::actual_gtk_page_dot_samples_observe_stored_look
- cargo:grid_animation::gtk_zoom_tests::actual_gtk_page_tick_trace_records_real_clock_and_thread_scheduler
- cargo:grid_animation::tests::scheduler_samples_require_all_fields_and_never_invent_zero
- cargo:runtime::rendered_event_tests::frame_done_reaches_the_client_without_another_dispatch
- proof:S-RUNA-MOTION

**Evidence:**

Matched to gnome-shell 51.0 appDisplay.js, iconGrid.js, pageIndicators.js and swipeTracker.js (`crates/shell-gtk/src/grid_animation.rs`, `grid_pager.rs`, `folder_dialog.rs`, `overview.rs`).
The folder dialog zooms 200 ms ease-out-expo out of its icon and back with the shade and icon fades (G-FOLDER-ZOOM, incl. animations-off and Reduced Motion).
Grid, folder, dash and search result tiles share GNOME's `AppIcon.activate` (appDisplay.js:3053-3071; primary and middle button, :1854): a stopped app launches and its tile's last drawn icon (and label, in the grid) grows 3× while fading over 250 ms ease-out-quad, kept on the monitor (G-LAUNCH-ZOOM, from a folder);
a running app's window is raised with no launch and no zoom (G-GRID-ACTIVATE-RUNNING clicks a running app's grid tile: its window takes focus, no new window, no relaunch, no zoom surface);
Ctrl+click or a middle click on a running app opens a new window with the zoom when `shell_app_can_open_new_window` (src/shell-app.c:631-700) allows it from the desktop file (`SingleMainWindow`, then `X-GNOME-SingleWindow`, then a `new-window` desktop action, else yes), through the `new-window` desktop action or a relaunch (`shell_app_open_new_window`, :574-623; G-GRID-ACTIVATE-RUNNING Ctrl+clicks for the relaunch and its zoom).
The dash zoom has no CI gate because the proof's dash favorites are fixed at shell start.
goToPage eases 300 ms out-cubic from wherever the pages are drawn;
G-GRID-PAGE-ANIM checks every animated frame's GDK frame-clock sample against GNOME's curve and every page-dot update against pageIndicators.js, and that animations off jump.
Zoom applies translation, scale and opacity together, and page-dot samples read the stored Zoom look (real-GTK tests in the gtk-shell job);
the compositor sends frame callbacks with each render's flush and publishes its state file off the render thread, so page-switch frames are not held behind a filesystem rename.
Arrows fade 200 ms;
swipes settle on SwipeTracker's projected page and duration (unit-tested only, no CI swipe gate).
Not frozen-clock: GTK shell animations run on the GDK frame clock, not `TUNA_ANIMATION_CLOCK`.
Reduced Motion keeps only fades per Tuna's shared motion policy (GNOME 51's appDisplay.js does not consult reduced-motion).
G-GRID-PAGE-REDUCED turns the page both ways under Reduced Motion: the pages and dots jump, the 200 ms arrow fades finish and the right arrows show.
Not matched in activation, for want of what ShellApp tracks: a running app's exported `app.new-window` D-Bus action and the unique-GtkApplication test are not asked (such apps count as able to open a window), and bus activation of `app.new-window` and of DBusActivatable apps is not used (Tuna runs the `Exec` lines);
`shell_app_activate_window` raises the app's most recently used window (and its other windows on that workspace) where Tuna raises its lowest-id window;
GNOME's STARTING state (a click on a launched app with no window yet does nothing) is not tracked, so it launches again;
a failed launch keeps the overview open where GNOME hides it and notifies.
Paired GNOME 51 clips are missing ([#500](https://github.com/tuna-os/tuna-desktop/issues/500))
In a headless Runa session: the app grid and a folder that open and close, and a launched app's icon, are seen part of the way, eight times slower (S-RUNA-MOTION, `runa/motion`).
