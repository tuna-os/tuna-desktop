# P-WM-01

**Behavior:** Alt-Tab switcher with app icons and window previews

**Status:** partial

**Owner:** Gap: no paired GNOME 51 intermediate frames of the thumbnail and popup fades (the 0.5% figure is the settled switcher only), and no installed-image switcher gate (G-SWITCHER, G-SWITCHER-GROUP, G-SWITCHER-FADE and G-WINDOW-SWITCHER run on the CI compositor build, not the installed Marlin image); owner: window management, tracked on #579

**Tests:**

- cargo:alt_tab_steps_commits_and_cancels_without_leaking_keys
- cargo:cycle_chord_inside_an_open_switcher_cancels_only_on_escape
- journey:J-SW-STEP
- proof:G-SWITCHER
- proof:G-SWITCHER-GROUP
- proof:G-SWITCHER-FADE
- proof:G-WINDOW-SWITCHER
- cargo:strip_shrinks_to_fit_under_the_app_list_at_1280x800
- cargo:strip_centres_under_the_icon_but_clamps_to_the_edges
- cargo:switcher_thumbnails_fit_the_window_with_its_shadows
- cargo:switch_group_steps_through_the_apps_windows_like_gnome
- cargo:switcher_keys_close_and_quit_like_gnome
- cargo:window_backed_apps_stand_alone_like_gnome
- cargo:toplevel_icon_assignment_is_double_buffered_and_survives_resource_destroy
- proof:G-WINDOW-ICONS
- runa:the_switcher_lists_apps_and_their_windows
- runa:the_windows_of_an_app_come_after_half_a_second
- proof:S-RUNA-WINDOWS

**Evidence:**

GTK shell draws GNOME's centered icon strip, one icon per app with GNOME's 8x4 arrow under apps with several windows, and the selected title;
Alt release focuses it;
recorded against GNOME 51 in `docs/gnome-parity.md`: Alt+Tab switcher 0.5% off;
an app's windows show as GNOME's thumbnails (compositor-drawn, the window and its client shadows fitted as `_createWindowClone` fits the actor) after 500 ms or on Down/Alt+Above_Tab, shrunk to fit under the app row down to the monitor's edge and scrolled when wider than the monitor;
switch-windows shows GNOME's WindowSwitcher: square 140px items around 128px previews (`WINDOW_PREVIEW_SIZE`), the app's 48px icon drawn over each preview's bottom-right corner (a surface the compositor stacks above the window images), and one title under the list, the selected window's (G-WINDOW-SWITCHER; the paired capture's popup, items and icons land on GNOME's pixels);
thumbnails fade in and the popup fades out over 100 ms, the switcher keeps the keyboard (arrows, Q, W, F4; a cycle chord such as GNOME's Alt+Escape does not cycle, and Escape or Tab cancel, `switcherPopup.js:211-219`)
In a headless Runa session: Alt+Tab lists the apps by name, shows a picture of each window of the chosen app after its wait, focuses that app when Alt is let go and changes nothing on Escape, and switch-windows has a picture of every window (S-RUNA-WINDOWS, `runa/windows`).
