# P-WM-11

**Behavior:** An app that stops responding gets the "not responding" dialog with Force Quit and Wait

**Status:** partial

**Owner:** Deviation: a "not responding" dialog on its way out goes at once, without the rest of its 150 ms exit animation, when its window goes (after Force Quit) or when the dialog shows again for that window; owner: compositor and shell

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
- cargo:the_dialog_leaves_as_gnomes_does
- cargo:a_close_dialog_on_its_way_out_takes_no_input
- cargo:a_hiding_close_dialog_takes_no_input
- cargo:a_close_dialog_moves_with_its_window_at_once
- cargo:card_layout_adds_up_to_gnomes
- proof:G-X11-PING
- proof:G-CLOSE-DIALOG
- proof:CLOSE-DIALOG-SCALE-IN
- proof:CLOSE-DIALOG-SCALE-OUT
- proof:V-CLOSE-DIALOG
- runa:each_window_that_does_not_answer_has_its_own_dialog
- runa:the_dialog_over_a_stuck_window_keeps_its_own_buttons
- proof:S-RUNA-WINDOWS
- proof:G-RUNA-STUCK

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
The dialog leaves as `vfunc_hide` has it ([#2555](https://github.com/tuna-os/tuna-desktop/issues/2555)): the window's dimming goes at once, and the card fades and scales out to 0.8 over 150 ms with `EASE_OUT_QUAD`, only fades with reduced motion, and goes at once with animations off.
CLOSE-DIALOG-SCALE-OUT measures that on the shell's real dialog, after checking that its card is as high as its wrapped text needs and centered over the window: Wait is answered at once and only once, a dialog shown again meanwhile works, and removing every dialog, as the lock does, takes the leaving one too.
A dialog on its way out takes neither the keyboard nor the pointer from the window beneath, and G-CLOSE-DIALOG sees the fade run in the nested session after Escape and after a click on Wait.
The dialog is drawn at its window's own place in every frame, so it does not lag behind a moving window.
In Runa the dialog's surface names its window as well (`runa/src/surfaces.rs`, with `runa/patches/rune-wayland-namespace.patch`), and its default button has the focus; G-RUNA-STUCK (`runa/stuck`) checks there that a larger window covers the dialog, that Escape and Enter need no click, and that each of two hung windows has a dialog of its own.
V-CLOSE-DIALOG runs the same sequence on the installed image in the marlin-vm lifecycle lane, with a GTK 4 window and QMP pointer input.
The paired GNOME 51 frame is scripted: `.github/workflows/gnome-reference-capture.yml`, mode `close-dialog`, captures GNOME's own dialog and Tuna Desktop's over the same stopped window and compares them.
Run 51411158346 (main 7fb83a807, 1280x800) is the current comparison, taken after the layout fix below and with the stacking, keyboard focus and scale-in of #2498.
The hung window is 320,206,640,420 on both sides, and Tuna Desktop's dialog layer has the same rectangle.
The whole frames differ by a mean of 2.79, with 0.7% of pixels off by more than 24 levels; the window crop by a mean of 3.55, with 2.8% off.
Run 51396863703 (main 0d3caac39, 1280x800, 2026-12-23), which has the layout fix but not those #2498 changes, gave the same figures.
Before the layout fix (run 51348356945, main 8569804ee) the whole frames differed by a mean of 4.80 (3.0% off) and the window crop by 11.23 (11.6% off).
The layout fix corrected the card: it had 12 px instead of 18 px between the title and the description, no extra 12 px above the title, and a width that followed the font instead of GNOME's 411 px of content.
It changed the default button's background too, so the improvement is not the layout's alone.
The layout now follows GNOME's figures, committed as `tests/gnome-reference/close-dialog-reference.json` and measured the same in the repeat runs: the cargo test holds the code's widths, gaps and paddings to them, and G-CLOSE-DIALOG the running card's and buttons' sizes.
This is still not a pixel match: 2.8% of the window crop is off, so the row stays `partial`.
What makes up that 2.8% has not been broken down: it is a recorded measurement, not a known defect with a fix waiting, and this row tracks it.
Accepted difference: after Force Quit the dialog goes at once with its killed window instead of fading out over the window's close effect, and a dialog on its way out goes at once when the dialog shows again for the same window, where GNOME draws both.
After Force Quit: the dialog is a layer surface that the compositor draws only as part of its window, so it goes when the window does.
Shown again: the compositor takes one dialog per window, so the shell removes the leaving one when it shows the new one.
The difference is at most the 150 ms exit animation, neither the answer nor input is affected, and no follow-up is planned.
([#1035](https://github.com/tuna-os/tuna-desktop/issues/1035))
In a headless Runa session: a window that answers is never asked about, one held by SIGSTOP is, a click on Wait leaves the app running and the question comes back, and a click on Force Quit ends the app, its window and the question (S-RUNA-WINDOWS, `runa/windows`).
