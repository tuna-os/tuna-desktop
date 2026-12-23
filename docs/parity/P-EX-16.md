# P-EX-16

**Behavior:** Key to turn off the displays (Tuna addition beyond GNOME 51, opt-in, after niri's `power-off-monitors`): `org.tuna.shell.keybindings power-off-monitors` blanks every display until the next press, motion, scroll, touch or tablet input; empty (the default) reproduces GNOME 51

**Status:** partial

**Owner:** Deliberate addition, unbound by default so GNOME 51 is unchanged. Owner: shell; tracked in [#2031](https://github.com/tuna-os/tuna-desktop/issues/2031)

**Tests:**

- proof:G-POWER-OFF-KEY
- cargo:a_key_blank_wakes_on_the_next_press_or_motion
- cargo:releasing_the_shortcut_leaves_a_key_blank_off
- cargo:input_does_not_wake_a_dbus_blank
- cargo:a_dbus_on_forgets_the_key_blank
- cargo:an_unsupported_manager_never_blanks_by_key
- cargo:presses_motion_scroll_and_touch_wake_and_releases_do_not
- cargo:a_pad_button_wakes_on_its_press_only
- cargo:hub_carries_power_off_monitors_and_gates_lock_and_minor
- cargo:refracted_blur_commands_follow_set_lock_blur_and_roundtrip
- cargo:the_power_off_monitors_key_is_unbound_by_default_and_follows_a_rebinding

**Evidence:**

The shell sends wire 0.93 `PowerOffMonitors`, refused while locked; the compositor applies the DisplayConfig `PowerSaveMode` 3 path of [P-ST-03](P-ST-03.md) and remembers that the key did it (`crates/compositor/src/power_save.rs`), as gnome-settings-daemon relights only what it blanked.
G-POWER-OFF-KEY binds the key live, checks that the displays stay off when it is released, and that pointer motion repaints them.
The nested proof switches no CRTC off: the hardware path is the one D-POWER-SAVE already covers.
Not proven: the key on real hardware, and waking by touch or tablet (unit-tested only)
