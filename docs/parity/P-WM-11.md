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
- cargo:a_window_over_the_hung_one_covers_its_close_dialog
- cargo:the_close_dialog_takes_the_keyboard_with_its_window
- cargo:a_close_dialog_over_an_unfocused_window_takes_no_keyboard
- cargo:a_close_dialog_is_drawn_right_above_its_window
- cargo:a_close_dialog_follows_its_windows_animations
- cargo:a_sliding_close_dialog_takes_the_pointer_where_it_is_drawn
- cargo:the_scale_in_is_clutters_ease_out_back
- cargo:card_layout_adds_up_to_gnomes
- proof:G-X11-PING
- proof:G-CLOSE-DIALOG
- proof:CLOSE-DIALOG-SCALE-IN
- proof:V-CLOSE-DIALOG

**Evidence:**

Implemented in #1060 (`crates/compositor/src/unresponsive.rs`, `windows/alive.rs`, `crates/shell-gtk/src/close_dialog.rs`, wire 0.50) following mutter 51 ping/`check-alive-timeout` and gnome-shell `closeDialog.js`.
X11 windows that list `_NET_WM_PING` are pinged with it and answer through the root window (`meta_window_x11_ping`, vendored Smithay X11-PING-API-PATCH.diff), and Force Quit kills an X11 client by its XRes pid or `XKillClient` (`meta_window_x11_kill`);
X11 windows without `_NET_WM_PING` are never pinged, as in Mutter.
G-X11-PING proves it nested with a GTK 3 window on Xwayland held by SIGSTOP.
G-CLOSE-DIALOG proves the Wayland path nested, from the source build and from the installed `.deb`: a libadwaita window held by SIGSTOP gets the dialog, a click on Wait hides it and leaves the app running, it comes back while the app is still hung, and a click on Force Quit kills the app.
The dialog is part of its window, as a child of GNOME's window actor is ([#2498](https://github.com/tuna-os/tuna-desktop/issues/2498)): its layer surface names the window, and the compositor draws and hit-tests it right above that window and gives it the keyboard while the window has focus.
It moves, scales and fades with the window through a workspace switch, a size change and the restore and map effects, and takes input where it is drawn.
G-CLOSE-DIALOG proves that too: a window over the hung one covers the dialog and gets the click there, and with no click first Escape answers Wait and Enter answers Force Quit.
The card scales in from 0.8 over 150 ms with Clutter's `EASE_OUT_BACK`, and not at all with animations off; CLOSE-DIALOG-SCALE-IN measures both on the real GTK card.
V-CLOSE-DIALOG runs the same sequence on the installed image in the marlin-vm lifecycle lane, with a GTK 4 window and QMP pointer input.
The paired GNOME 51 frame is scripted: `.github/workflows/gnome-reference-capture.yml`, mode `close-dialog`, captures GNOME's own dialog and Tuna Desktop's over the same stopped window and compares them.
Run 51396863703 (main 0d3caac39, 1280x800, 2026-12-23) is the reviewed one. It has the layout fix below, but not the stacking, keyboard focus and scale-in of #2498, which landed after it.
The hung window is 320,206,640,420 on both sides, and Tuna Desktop's dialog layer has the same rectangle.
The whole frames differ by a mean of 2.79, with 0.7% of pixels off by more than 24 levels; the window crop by a mean of 3.55, with 2.8% off.
Before the layout fix (run 51348356945, main 8569804ee) the whole frames differed by a mean of 4.80 (3.0% off) and the window crop by 11.23 (11.6% off).
That fix corrected the card's spacing and width and the default button's background together, so the improvement is not the layout's alone.
The layout follows GNOME's figures, committed as `tests/gnome-reference/close-dialog-reference.json` and measured the same in the repeat run: the cargo test holds the code's widths, gaps and paddings to them, and G-CLOSE-DIALOG the running card's and buttons' sizes.
This is not a pixel match.
Remaining differences, followed up in [#2498](https://github.com/tuna-os/tuna-desktop/issues/2498): the dialog hides at once, without GNOME's 150 ms fade and scale-out, and follows a moving window as the shell receives its new frame.
([#1035](https://github.com/tuna-os/tuna-desktop/issues/1035))
