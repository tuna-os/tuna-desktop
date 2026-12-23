# P-PN-08

**Behavior:** Right-clicking or long-pressing the wallpaper opens the background menu: Change Background…, Display Settings, Settings (`backgroundMenu.js`, `layout.js`)

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-BACKGROUND-MENU
- cargo:a_right_click_on_the_bare_wallpaper_opens_the_menu_at_the_pointer
- cargo:a_held_primary_press_on_the_wallpaper_opens_it_after_500_ms
- cargo:a_finger_held_on_the_wallpaper_opens_it_after_500_ms
- cargo:a_tap_a_drag_a_second_finger_or_a_claimed_touch_is_no_long_press
- cargo:a_finger_and_the_mouse_do_not_end_each_others_long_press
- cargo:a_released_or_dragged_press_is_no_long_press
- cargo:a_right_click_on_a_window_leaves_the_menu_to_the_app
- cargo:the_overview_and_the_lock_screen_open_no_menu
- cargo:the_menu_position_is_local_to_the_output_it_is_on
- cargo:background_menu_reaches_current_peers_and_is_gated_at_minor101
- cargo:rows_open_the_background_display_and_settings_panels

**Evidence:**

The wallpaper is the compositor's, so `crates/compositor/src/background_menu.rs` recognizes GNOME's two gestures on a press that lands on no window, layer surface or popup while the overview is closed: the secondary button on press, and the primary button or one finger held 500 ms within 36 px (`ClutterPressGesture`).
It sends wire 0.101 `BackgroundMenu`;
the shell opens the window menu's popup there (`crates/shell-gtk/src/background_menu.rs`) and each row runs `gnome-control-center background`, `display` or bare.
The nested proof drives real clicks and a held press against a stand-in `gnome-control-center`.
Not done: the long press is fixed at GNOME's 500 ms default, touch is unit-tested only, and there is no paired capture against GNOME 51.
([#1184](https://github.com/tuna-os/tuna-desktop/issues/1184))
