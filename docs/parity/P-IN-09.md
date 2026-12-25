# P-IN-09

**Behavior:** Keyboard lock LEDs: Caps, Num and Scroll Lock LEDs on every physical keyboard follow the seat's shared lock state, also on hotplug and after a VT switch back

**Status:** pass

**Owner:** —

**Tests:**

- proof:D-KEYBOARD-LEDS
- cargo:mask_from_xkb_lock_state
- cargo:mask_from_state
- cargo:applies_to_every_keyboard_only_on_change
- cargo:a_new_keyboard_takes_the_current_mask
- cargo:libinput_bits
- cargo:drm::devices::tests::a_new_keyboard_relights_every_keyboard_and_another_device_none

**Evidence:**

As in Mutter 51 (`meta-seat-impl.c` `meta_seat_impl_sync_leds_in_impl`), the compositor computes the LED mask from the keymap's xkb indicators (Smithay `LedState`) and calls `libinput_device_led_update` on every keyboard when it changes, after each input dispatch and each runtime tick.
A keyboard being added relights every keyboard, because the kernel's console handler resets them all when a keyboard connects;
this also covers libinput re-adding devices after a VT switch back (`crates/compositor/src/keyboard_leds.rs`).
The LEDs reach each keyboard as an owned command that the device table carries out (`crates/compositor/src/drm/devices.rs`).
D-KEYBOARD-LEDS reads two uinput keyboards' LEDs back from the kernel.
The VT switch-back path is covered by code and unit tests only ([#1619](https://github.com/tuna-os/tuna-desktop/issues/1619))
