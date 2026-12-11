//! Keyboard lock LEDs (Caps, Num and Scroll Lock) follow the seat's
//! shared XKB lock state on every physical keyboard, as in Mutter 51:
//! `meta-seat-impl.c` `meta_seat_impl_sync_leds_in_impl` computes the
//! LED mask from the keymap's `Caps Lock`, `Num Lock` and `Scroll Lock`
//! indicators after every XKB state change and calls
//! `libinput_device_led_update` on each keyboard device; a keyboard that
//! appears later (hotplug, or libinput re-adding every device when the
//! session comes back from another VT) relights the current mask.
//!
//! The seat has one keyboard and one XKB state, so the lock state is
//! already shared: Caps Lock pressed on one keyboard shifts typing on
//! every keyboard, and its LED lights on all of them.

use smithay::input::keyboard::LedState;

/// The LEDs to light, in libinput's bits (`enum libinput_led`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LedMask(u8);

impl LedMask {
    pub const NUM_LOCK: LedMask = LedMask(1 << 0);
    pub const CAPS_LOCK: LedMask = LedMask(1 << 1);
    pub const SCROLL_LOCK: LedMask = LedMask(1 << 2);

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn contains(self, other: LedMask) -> bool {
        self.0 & other.0 == other.0
    }

    /// The mask for the seat's LED state: a lock the keymap has no
    /// indicator for stays dark.
    pub fn from_state(state: LedState) -> Self {
        let mut bits = 0;
        if state.num == Some(true) {
            bits |= Self::NUM_LOCK.0;
        }
        if state.caps == Some(true) {
            bits |= Self::CAPS_LOCK.0;
        }
        if state.scroll == Some(true) {
            bits |= Self::SCROLL_LOCK.0;
        }
        LedMask(bits)
    }
}

/// An input device that may carry lock LEDs (a libinput device on
/// hardware; a fake in tests).
pub trait LedDevice {
    /// Whether the device is a keyboard (libinput's keyboard capability).
    fn is_keyboard(&self) -> bool;
    /// `libinput_device_led_update`.
    fn set_leds(&mut self, leds: LedMask);
}

/// The mask last applied to the seat's keyboards.
#[derive(Debug, Default)]
pub struct KeyboardLeds {
    /// `None` until the seat's keyboard first reports its state.
    current: Option<LedMask>,
}

impl KeyboardLeds {
    pub fn current(&self) -> Option<LedMask> {
        self.current
    }

    /// The seat's LED state now: when it changed (or is the first one
    /// seen), light it on every keyboard. Returns whether it applied.
    pub fn update<'a, D: LedDevice + 'a>(
        &mut self,
        state: Option<LedState>,
        devices: impl IntoIterator<Item = &'a mut D>,
    ) -> bool {
        let Some(mask) = state.map(LedMask::from_state) else {
            return false;
        };
        if self.current == Some(mask) {
            return false;
        }
        self.current = Some(mask);
        for device in devices {
            if device.is_keyboard() {
                device.set_leds(mask);
            }
        }
        true
    }

    /// A device arrived, the newest last in `devices`. A new keyboard
    /// relights the current mask on every keyboard, itself included: the
    /// kernel's console keyboard handler sets each keyboard's LEDs to the
    /// text console's own lock state (the `kbd-*` LED triggers fire for
    /// all of them) whenever a keyboard connects, before libinput sees it.
    pub fn device_added<D: LedDevice>(&self, devices: &mut [D]) {
        let Some(mask) = self.current else {
            return;
        };
        if !devices.last().is_some_and(LedDevice::is_keyboard) {
            return;
        }
        for device in devices.iter_mut().filter(|device| device.is_keyboard()) {
            device.set_leds(mask);
        }
    }
}

#[cfg(feature = "drm")]
impl LedDevice for smithay::reexports::input::Device {
    fn is_keyboard(&self) -> bool {
        self.has_capability(smithay::reexports::input::DeviceCapability::Keyboard)
    }

    fn set_leds(&mut self, leds: LedMask) {
        use smithay::reexports::input::Led;
        self.led_update(Led::from_bits_truncate(u32::from(leds.bits())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::input::keyboard::{xkb, LedMapping};

    #[derive(Default)]
    struct Fake {
        keyboard: bool,
        writes: Vec<LedMask>,
    }

    impl Fake {
        fn keyboard() -> Self {
            Self {
                keyboard: true,
                writes: Vec::new(),
            }
        }
    }

    impl LedDevice for Fake {
        fn is_keyboard(&self) -> bool {
            self.keyboard
        }
        fn set_leds(&mut self, leds: LedMask) {
            self.writes.push(leds);
        }
    }

    fn state(num: bool, caps: bool, scroll: bool) -> LedState {
        LedState {
            num: Some(num),
            caps: Some(caps),
            scroll: Some(scroll),
        }
    }

    #[test]
    fn libinput_bits() {
        // enum libinput_led: NUM_LOCK 1, CAPS_LOCK 2, SCROLL_LOCK 4.
        assert_eq!(LedMask::NUM_LOCK.bits(), 1);
        assert_eq!(LedMask::CAPS_LOCK.bits(), 2);
        assert_eq!(LedMask::SCROLL_LOCK.bits(), 4);
        #[cfg(feature = "drm")]
        {
            use smithay::reexports::input::Led;
            assert_eq!(Led::NUMLOCK.bits(), 1);
            assert_eq!(Led::CAPSLOCK.bits(), 2);
            assert_eq!(Led::SCROLLLOCK.bits(), 4);
        }
    }

    #[test]
    fn mask_from_state() {
        assert_eq!(LedMask::from_state(LedState::default()), LedMask(0));
        assert_eq!(
            LedMask::from_state(state(false, true, false)),
            LedMask::CAPS_LOCK
        );
        assert_eq!(LedMask::from_state(state(true, true, true)).bits(), 7);
        // A keymap without a Scroll Lock indicator leaves it dark.
        let no_scroll = LedState {
            num: Some(true),
            caps: Some(false),
            scroll: None,
        };
        assert_eq!(LedMask::from_state(no_scroll), LedMask::NUM_LOCK);
    }

    /// The mask from a real keymap's indicators: locking Caps Lock and
    /// Num Lock lights theirs, Scroll Lock stays dark.
    #[test]
    fn mask_from_xkb_lock_state() {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let Some(keymap) =
            xkb::Keymap::new_from_names(&context, "", "", "us", "", None, xkb::COMPILE_NO_FLAGS)
        else {
            eprintln!("no xkeyboard-config here; skipping");
            return;
        };
        let mapping = LedMapping::from_keymap(&keymap);
        assert!(mapping.caps.is_some() && mapping.num.is_some());
        let mut xkb_state = xkb::State::new(&keymap);
        assert_eq!(
            LedMask::from_state(LedState::from_state(&xkb_state, &mapping)),
            LedMask(0)
        );
        let caps = keymap.mod_get_index(xkb::MOD_NAME_CAPS);
        let num = keymap.mod_get_index(xkb::MOD_NAME_NUM);
        xkb_state.update_mask(0, 0, 1 << caps, 0, 0, 0);
        assert_eq!(
            LedMask::from_state(LedState::from_state(&xkb_state, &mapping)),
            LedMask::CAPS_LOCK
        );
        xkb_state.update_mask(0, 0, (1 << caps) | (1 << num), 0, 0, 0);
        let mask = LedMask::from_state(LedState::from_state(&xkb_state, &mapping));
        assert!(mask.contains(LedMask::CAPS_LOCK) && mask.contains(LedMask::NUM_LOCK));
        assert!(!mask.contains(LedMask::SCROLL_LOCK));
    }

    #[test]
    fn applies_to_every_keyboard_only_on_change() {
        let mut leds = KeyboardLeds::default();
        let mut devices = vec![Fake::keyboard(), Fake::default(), Fake::keyboard()];
        // No keyboard on the seat yet: nothing to light.
        assert!(!leds.update(None, &mut devices));
        // The first state is applied even when dark, clearing whatever
        // the previous owner (a VT console) left lit.
        assert!(leds.update(Some(LedState::default()), &mut devices));
        assert!(leds.update(Some(state(false, true, false)), &mut devices));
        // Unchanged: no device is written again.
        assert!(!leds.update(Some(state(false, true, false)), &mut devices));
        assert_eq!(devices[0].writes, [LedMask(0), LedMask::CAPS_LOCK]);
        assert_eq!(devices[2].writes, devices[0].writes);
        // The pointer has no LEDs to drive.
        assert!(devices[1].writes.is_empty());
        assert_eq!(leds.current(), Some(LedMask::CAPS_LOCK));
    }

    #[test]
    fn a_new_keyboard_takes_the_current_mask() {
        let mut leds = KeyboardLeds::default();
        // Before the seat reports, a new keyboard is left alone.
        let mut early = vec![Fake::keyboard()];
        leds.device_added(&mut early);
        assert!(early[0].writes.is_empty());

        let mut devices = vec![Fake::keyboard()];
        leds.update(Some(state(true, true, false)), &mut devices);
        // Hotplug (or libinput re-adding devices after a VT switch): the
        // new keyboard and the others (which the kernel's console handler
        // just reset) all take the current mask.
        devices.push(Fake::keyboard());
        leds.device_added(&mut devices);
        assert_eq!(devices[0].writes, [LedMask(3), LedMask(3)]);
        assert_eq!(devices[1].writes, [LedMask(3)]);
        // A mouse arriving writes nothing anywhere.
        devices.push(Fake::default());
        leds.device_added(&mut devices);
        assert!(devices[2].writes.is_empty());
        assert_eq!(devices[0].writes.len(), 2);
        // Caps Lock off from either keyboard darkens both.
        leds.update(Some(state(true, false, false)), &mut devices);
        assert_eq!(devices[0].writes.last(), Some(&LedMask::NUM_LOCK));
        assert_eq!(devices[1].writes.last(), Some(&LedMask::NUM_LOCK));
        assert!(devices[2].writes.is_empty());
    }
}
