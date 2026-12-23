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
- cargo:card_layout_adds_up_to_gnomes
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
Run 51348356945 (main 8569804ee, 1280x800) is the reviewed one, taken before the layout fix below.
The hung window is 320,206,640,420 on both sides, and Tuna Desktop's dialog layer has the same rectangle.
The whole frames differ by a mean of 4.80, with 3.0% of pixels off by more than 24 levels; the window crop by a mean of 11.23, with 11.6% off.
Part of that was the card's layout: 12 px instead of 18 px between the title and the description, no extra 12 px above the title, and a width that followed the font instead of GNOME's 411 px of content. How much of the difference the layout made was not measured.
The layout now follows GNOME's figures, committed as `tests/gnome-reference/close-dialog-reference.json`: the cargo test holds the code's widths, gaps and paddings to them, and G-CLOSE-DIALOG the running card's and buttons' sizes.
This is not a pixel match, and a repeat capture after the fix is still to be taken.
Remaining differences: the dialog stays above windows stacked over its window, it takes the keyboard when clicked rather than with its window, and GNOME's 150 ms scale-in is not drawn.
([#1035](https://github.com/tuna-os/tuna-desktop/issues/1035))
