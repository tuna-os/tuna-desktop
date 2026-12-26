# P-WM-06

**Behavior:** App menus and popovers open as xdg popups and close on outside click

**Status:** pass (nested)

**Owner:** —

**Tests:**

- cargo:popup_is_configured_where_the_positioner_asked
- cargo:press_on_another_client_dismisses_the_grab_and_is_consumed
- cargo:a_window_whose_grabbed_popup_holds_the_keyboard_stays_focused
- cargo:a_bar_under_a_fullscreen_window_opens_no_menu
- cargo:a_popover_fields_cursor_belongs_to_its_window_for_the_keyboard_slide
- proof:G-APP-POPOVER
- proof:G-CAL-OPEN
- proof:V-APP-POPOVER

**Evidence:**

xdg popups with positioner constraints and the grab rule (`crates/compositor/src/popup.rs`);
a grabbed popup holding the keyboard is its window's focus, as in Mutter (the popup grab steers wl_keyboard to the topmost popup while the window keeps focus and stays activated): a press on that window leaves the keyboard on the popover, and a popover field's caret slides its window for the on-screen keyboard;
recorded against GNOME 51 in `docs/gnome-parity.md`: an app's popover 0.5% off, the window placed by Mutter's cascade (first free slot);
on the installed Marlin image (V-APP-POPOVER, marlin-vm lifecycle, `scripts/lib/vm_desktop_gates.py`) a real QMP click opens a GTK menu popover and a click on another client dismisses it without reaching that client
