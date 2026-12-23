# P-SY-04

**Behavior:** XWayland apps run by default

**Status:** pass

**Owner:** green main CI run 38878636595 (e67f6a8b) passed first-client mapping, on-demand start, actual server restart with native-ID preservation and socket/lock cleanup in the nested session; the marlin-vm lifecycle job, which then ran all the installed-image X11 gates on the source-built Marlin image in a KVM VM, succeeded on main in [CI run 51036066194](https://github.com/tuna-os/tuna-desktop/actions/runs/51036066194) (#587); the app-integration boot has since moved to the integration leg (#2057); an X11 client's own modal dialog (`_NET_WM_STATE_MODAL`) is recognised and dims its parent as Mutter's attached dialogs do (MD-X11, P-AN-06), but the compositor does not yet redirect the parent's focus to it or block pointer and touch input to the parent, as Mutter does; physical GPU/VT qualification remains separate (#1049)

**Tests:**

- proof:G-X11-APP
- proof:G-X11-DEMAND
- proof:G-X11-RESTART
- proof:G-X11-CLEANUP
- proof:G-X11-INPUT-FOCUS
- proof:G-X11-ICONIC
- cargo:on_by_default_when_xwayland_is_installed
- cargo:running_disconnect_keeps_backoff_and_total_restart_budget
- proof:G-X11-MENU
- proof:G-X11-TOOLTIP
- cargo:a_menu_belongs_to_the_window_it_is_transient_for
- cargo:a_raise_above_another_unmanaged_window_reorders
- proof:V-XWAYLAND
- proof:V-X11-INPUT-FOCUS
- proof:V-X11-ICONIC
- proof:V-X11-RESTART
- proof:V-X11-CLEANUP
- proof:V-X11-RESIZE
- proof:V-X11-DIALOG
- proof:V-X11-CLIPBOARD
- proof:V-X11-CAPTURE
- cargo:the_clipboard_crosses_between_x11_and_wayland
- cargo:the_primary_selection_crosses_between_x11_and_wayland
- cargo:a_client_keeps_the_selection_it_took
- cargo:an_x11_copy_outlives_its_application
- cargo:an_x11_copy_outlives_its_server
- cargo:a_copy_made_before_the_server_started_pastes_into_x11
- cargo:a_server_lost_mid_transfer_leaves_the_session_running
- cargo:a_password_copied_in_an_x11_app_stays_sensitive
- cargo:a_late_x11_answer_does_not_replace_a_newer_wayland_copy
- cargo:a_late_answer_counts_only_for_the_current_x11_owner
- cargo:a_wayland_copy_survives_an_x11_owner_that_never_answered
- cargo:a_large_x11_copy_arrives_whole
- cargo:an_unfinished_x11_copy_is_not_retained
- cargo:a_refused_x11_copy_is_not_retained
- cargo:events_of_a_lost_server_are_ignored

**Evidence:**

default builds reserve compositor-owned sockets and advertise DISPLAY;
first X11 connection consumes that exact owner to start the pinned Smithay 0.7.0 server;
bounded restart preserves native windows;
the X server's input focus follows the focused X11 window (Mutter's meta_x11_display_set_input_focus), not the X pointer;
override-redirect X11 windows (menus, tooltips) are drawn where the X server has them, above windows and the top bar and below the shell's overlay surfaces, take the pointer by input region and never focus or a window-list entry (`windows/unmanaged.rs`);
a press outside every Xwayland surface is handed to a grabbing X11 client;
a minimized X11 window (Super+H, the window menu, its frame's button or its own WM_CHANGE_STATE IconicState) is WM_STATE IconicState with _NET_WM_STATE_HIDDEN, and NormalState without once restored (Mutter's meta_window_x11_set_wm_state and set_net_wm_state, #1076, #1078), as is a window on a workspace that is not active (#1161);
a client's `_NET_ACTIVE_WINDOW` request activates the window for a pager, and for an application when nothing is focused or the focused window is the same process, else the window demands attention (Mutter's focus-stealing prevention, which compares X server user time that Tuna does not track);
on the installed Marlin image (V-XWAYLAND, marlin-vm app-integration boot) no Xwayland runs before the first X11 client, a `GDK_BACKEND=x11` GTK 4 app starts it on demand, the session's systemd user environment publishes the reserved DISPLAY, and its window maps, takes focus and receives a QMP key and click;
the clipboard and primary selection cross between X11 and Wayland clients both ways and an X11 copy is retained like any other (`x11_selection.rs`, Mutter's meta-x11-selection.c);
the installed-image gates require that an X11 app is resized by a real drag, opens its own dialog as the focused transient child, exchanges clipboard text with a Wayland app and is saved alone by Alt+Print (V-X11-RESIZE, V-X11-DIALOG, V-X11-CLIPBOARD, V-X11-CAPTURE, same boot), and Xwayland's restart and cleanup pass on the lifecycle boot (V-X11-RESTART, V-X11-CLEANUP).
Presses on shell surfaces do not dismiss an X11 menu, as in GNOME.
