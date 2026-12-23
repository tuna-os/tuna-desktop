# P-WM-11

**Behavior:** An app that stops responding gets the "not responding" dialog with Force Quit and Wait

**Status:** partial

**Owner:** —

**Tests:**

- cargo:unanswered_ping_shows_the_close_dialog_until_a_late_pong
- cargo:answering_window_is_never_reported
- cargo:force_quit_disconnects_the_unresponsive_client
- cargo:zero_check_alive_timeout_disables_the_check
- cargo:lock_hides_the_close_dialog_and_stops_pinging
- cargo:strings_match_gnome_shell_51
- proof:G-X11-PING
- proof:G-CLOSE-DIALOG
- proof:V-CLOSE-DIALOG

**Evidence:**

Implemented in #1060 (`crates/compositor/src/unresponsive.rs`, `windows/alive.rs`, `crates/shell-gtk/src/close_dialog.rs`, wire 0.50) following mutter 51 ping/`check-alive-timeout` and gnome-shell `closeDialog.js`.
X11 windows that list `_NET_WM_PING` are pinged with it and answer through the root window (`meta_window_x11_ping`, vendored Smithay X11-PING-API-PATCH.diff), and Force Quit kills an X11 client by its XRes pid or `XKillClient` (`meta_window_x11_kill`);
X11 windows without `_NET_WM_PING` are never pinged, as in Mutter.
G-X11-PING proves it nested with a GTK 3 window on Xwayland held by SIGSTOP.
G-CLOSE-DIALOG proves the Wayland path nested, from the source build and from the installed `.deb`: a libadwaita window held by SIGSTOP gets the dialog, a click on Wait hides it and leaves the app running, it comes back while the app is still hung, and a click on Force Quit kills the app.
V-CLOSE-DIALOG runs the same sequence on the installed image in the marlin-vm lifecycle lane, with a GTK 4 window and QMP pointer input.
The paired GNOME 51 frame is scripted: `.github/workflows/gnome-reference-capture.yml`, mode `close-dialog`, captures GNOME's own dialog and Tuna Desktop's over the same stopped window and compares them.
Still missing: a review of its measured result.
The first dispatched run (51186239284) captured the GNOME side and its Tuna Desktop side failed;
the second (51257921188) also failed on the Tuna Desktop side, with no close dialog for the stopped window.
The suspected cause was the first-login welcome dialog covering that window.
With that dialog suppressed, run 51293513225 (main 1dd8d5630) captured and compared both sides.
Its figures have not been reviewed or recorded here yet, so this row does not say whether the dialogs match.
Later runs also print the comparison and both dialogs' details as job notices.
([#1035](https://github.com/tuna-os/tuna-desktop/issues/1035))
