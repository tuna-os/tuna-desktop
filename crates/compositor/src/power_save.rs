//! Display power saving: `org.gnome.Mutter.DisplayConfig`'s read-write
//! `PowerSaveMode` (#355). GNOME Settings Daemon's power plugin blanks
//! the screen by writing 3 (off) on idle, on lid/blank actions and before
//! suspend, and writes 0 (on) when the user returns or the system resumes
//! (`gsd-power-manager.c`, `disable_monitors`/`enable_monitors`).
//!
//! Mirrors Mutter 51:
//! - `meta-monitor-manager.c` `power_save_mode_changed`: a write of -1
//!   (unknown) is ignored, an unsupported manager never leaves -1, and any
//!   other value becomes the mode; a write equal to the mode changes
//!   nothing.
//! - `meta-monitor-manager-native.c`: standby (1), suspend (2) and off (3)
//!   all disable the KMS device (every CRTC off); on (0) leaves it to the
//!   next frame to modeset the outputs back.
//! - `meta-onscreen-native.c`/`meta-renderer-native.c`: while the mode is
//!   not on nothing is scanned out and frames complete on a 100 ms dummy
//!   page flip, so clients keep receiving (slow) frame callbacks.
//! - `meta-monitor-manager.c`: orientation tracking is inhibited while the
//!   mode is not on.
//!
//! Tuna's optional `power-off-monitors` key (#2031, niri's action) blanks
//! through the same mode. GNOME Settings Daemon relights only what it
//! blanked, so the next input ends a blank the key made
//! ([`PowerSave::wakes`]); one written over D-Bus stays its writer's.
//!
//! The event loop owns the applied mode; the D-Bus thread reads it
//! through [`PowerSaveShare`].

use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use tuna_shell_control::PadOsdEvent;

use crate::tablet::TabletEvent;
use crate::windows::ManagerInput;

/// Mutter's `META_POWER_SAVE_ON`.
pub const ON: i32 = 0;
/// Mutter's `META_POWER_SAVE_OFF`.
pub const OFF: i32 = 3;
/// Mutter's `META_POWER_SAVE_UNSUPPORTED` (the D-Bus "unknown").
pub const UNSUPPORTED: i32 = -1;

/// Mutter's dummy page flip while powered off
/// (`meta_renderer_native_queue_power_save_page_flip`, `timeout_ms = 100`).
pub const FRAME_INTERVAL: Duration = Duration::from_millis(100);

/// What a requested mode does to the outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    /// Ignored (-1, or equal to the current mode).
    Unchanged,
    /// Scan out again: the next frame modesets every output.
    PowerOn,
    /// Stop scanning out. `disable_outputs` is Mutter's native switch:
    /// only standby, suspend and off turn the CRTCs off.
    PowerOff { disable_outputs: bool },
}

/// The applied mode, owned by the event loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerSave {
    mode: i32,
    /// The `power-off-monitors` key turned the outputs off, so the next
    /// input turns them on.
    by_key: bool,
}

impl Default for PowerSave {
    /// Mutter starts every monitor manager on.
    fn default() -> Self {
        Self {
            mode: ON,
            by_key: false,
        }
    }
}

impl PowerSave {
    pub fn mode(self) -> i32 {
        self.mode
    }

    /// Whether outputs are scanned out (Mutter compares against ON).
    pub fn is_on(self) -> bool {
        self.mode == ON
    }

    /// Apply a `PowerSaveMode` write.
    pub fn request(&mut self, mode: i32) -> Transition {
        if mode == UNSUPPORTED || self.mode == UNSUPPORTED || mode == self.mode {
            return Transition::Unchanged;
        }
        self.mode = mode;
        if mode == ON {
            self.by_key = false;
            Transition::PowerOn
        } else {
            Transition::PowerOff {
                disable_outputs: matches!(mode, 1..=3),
            }
        }
    }

    /// The `power-off-monitors` key: off until the next input. Outputs
    /// already off stay with whoever turned them off.
    pub fn request_by_key(&mut self) -> Transition {
        if !self.is_on() {
            return Transition::Unchanged;
        }
        let transition = self.request(OFF);
        self.by_key = !self.is_on();
        transition
    }

    /// Whether an input turns the outputs back on: `input_wakes` is
    /// [`input_wakes`] or [`tablet_wakes`] of it.
    pub fn wakes(self, input_wakes: bool) -> bool {
        self.by_key && input_wakes
    }
}

/// Whether `input` ends a blank the key made: a press, motion, scroll or
/// touch. Not the end of one, or letting go of the shortcut would relight
/// the outputs at once.
pub fn input_wakes(input: &ManagerInput) -> bool {
    match *input {
        ManagerInput::Key { pressed, .. } | ManagerInput::Button { pressed, .. } => pressed,
        // The end of a finger scroll carries no distance.
        ManagerInput::Axis {
            horizontal,
            vertical,
            ..
        } => horizontal != 0.0 || vertical != 0.0,
        ManagerInput::Motion { .. }
        | ManagerInput::RelativeMotion { .. }
        | ManagerInput::CornerPressure { .. }
        | ManagerInput::SwipeBegin { .. }
        | ManagerInput::SwipeUpdate { .. }
        | ManagerInput::PinchBegin { .. }
        | ManagerInput::PinchUpdate { .. }
        | ManagerInput::HoldBegin { .. }
        | ManagerInput::TouchDown { .. }
        | ManagerInput::TouchMotion { .. } => true,
        ManagerInput::SwipeEnd { .. }
        | ManagerInput::PinchEnd { .. }
        | ManagerInput::HoldEnd { .. }
        | ManagerInput::TouchUp { .. }
        | ManagerInput::TouchFrame { .. }
        | ManagerInput::TouchCancel { .. } => false,
    }
}

/// [`input_wakes`] for a tablet event. Hotplug and the compositor's own
/// effects are not input.
pub fn tablet_wakes(event: &TabletEvent) -> bool {
    match event {
        TabletEvent::Tip { down: pressed, .. }
        | TabletEvent::Button { pressed, .. }
        | TabletEvent::PadButton { pressed, .. }
        | TabletEvent::EmulateKeybinding { pressed, .. }
        | TabletEvent::PadOsdInput {
            event: PadOsdEvent::Button { pressed, .. },
            ..
        } => *pressed,
        // No value: the finger left the ring or strip.
        TabletEvent::PadRing { angle: value, .. }
        | TabletEvent::PadStrip {
            position: value, ..
        } => value.is_some(),
        TabletEvent::ProximityIn { .. }
        | TabletEvent::Motion { .. }
        | TabletEvent::RequestPadOsd { .. }
        | TabletEvent::PadOsdInput { .. } => true,
        TabletEvent::ProximityOut { .. }
        | TabletEvent::TabletAdded(_)
        | TabletEvent::TabletRemoved(_)
        | TabletEvent::PadAdded { .. }
        | TabletEvent::PadRemoved(_)
        | TabletEvent::SetOutput { .. }
        | TabletEvent::ShowOsd { .. }
        | TabletEvent::ClosePadOsd { .. } => false,
    }
}

/// The applied mode, published by the loop for DisplayConfig's getter and
/// the orientation sensor client.
#[derive(Debug, Default)]
pub struct PowerSaveShare {
    mode: AtomicI32,
    /// Runs when the mode changes (the sensor client follows it).
    pub changed: crate::orientation::ChangeHook,
}

impl PowerSaveShare {
    pub fn mode(&self) -> i32 {
        self.mode.load(Ordering::SeqCst)
    }

    pub fn is_on(&self) -> bool {
        self.mode() == ON
    }

    pub fn publish(&self, mode: i32) {
        if self.mode.swap(mode, Ordering::SeqCst) != mode {
            self.changed.fire();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_on_like_mutter() {
        let state = PowerSave::default();
        assert_eq!(state.mode(), ON);
        assert!(state.is_on());
        assert_eq!(PowerSaveShare::default().mode(), ON);
    }

    #[test]
    fn gsd_blank_and_unblank_turn_outputs_off_and_on() {
        let mut state = PowerSave::default();
        assert_eq!(
            state.request(3),
            Transition::PowerOff {
                disable_outputs: true
            }
        );
        assert_eq!(state.mode(), 3);
        assert!(!state.is_on());
        assert_eq!(state.request(3), Transition::Unchanged);
        assert_eq!(state.request(ON), Transition::PowerOn);
        assert!(state.is_on());
        assert_eq!(state.request(ON), Transition::Unchanged);
    }

    #[test]
    fn standby_and_suspend_disable_outputs_like_off() {
        for mode in [1, 2] {
            let mut state = PowerSave::default();
            assert_eq!(
                state.request(mode),
                Transition::PowerOff {
                    disable_outputs: true
                }
            );
            assert_eq!(state.mode(), mode);
        }
        let mut state = PowerSave::default();
        state.request(1);
        assert_eq!(
            state.request(3),
            Transition::PowerOff {
                disable_outputs: true
            }
        );
        assert_eq!(state.mode(), 3);
    }

    #[test]
    fn unknown_is_never_entered_or_left() {
        let mut state = PowerSave::default();
        assert_eq!(state.request(UNSUPPORTED), Transition::Unchanged);
        assert_eq!(state.mode(), ON);
        state.request(3);
        assert_eq!(state.request(UNSUPPORTED), Transition::Unchanged);
        assert_eq!(state.mode(), 3);
        let mut unsupported = PowerSave {
            mode: UNSUPPORTED,
            by_key: false,
        };
        assert_eq!(unsupported.request(3), Transition::Unchanged);
        assert_eq!(unsupported.request(ON), Transition::Unchanged);
        assert_eq!(unsupported.mode(), UNSUPPORTED);
    }

    #[test]
    fn values_outside_mutters_switch_stop_scanout_without_disabling() {
        let mut state = PowerSave::default();
        assert_eq!(
            state.request(7),
            Transition::PowerOff {
                disable_outputs: false
            }
        );
        assert_eq!(state.mode(), 7);
        assert!(!state.is_on());
        assert_eq!(state.request(ON), Transition::PowerOn);
    }

    use crate::windows::{AxisStop, ScrollSource};

    const OFF_BY_KEY: Transition = Transition::PowerOff {
        disable_outputs: true,
    };

    fn key(pressed: bool) -> ManagerInput {
        ManagerInput::Key {
            keycode: 25,
            pressed,
            time: 1,
        }
    }

    fn motion() -> ManagerInput {
        ManagerInput::Motion {
            pos: (1.0, 2.0).into(),
            time: 1,
        }
    }

    #[test]
    fn a_key_blank_wakes_on_the_next_press_or_motion() {
        for input in [key(true), motion()] {
            let mut state = PowerSave::default();
            assert!(!state.wakes(input_wakes(&input)), "already on");
            assert_eq!(state.request_by_key(), OFF_BY_KEY);
            assert_eq!(state.mode(), OFF);
            assert!(state.wakes(input_wakes(&input)), "{input:?}");
            assert_eq!(state.request(ON), Transition::PowerOn);
            assert!(!state.wakes(input_wakes(&input)), "{input:?}");
        }
    }

    #[test]
    fn releasing_the_shortcut_leaves_a_key_blank_off() {
        let mut state = PowerSave::default();
        state.request_by_key();
        assert!(!state.wakes(input_wakes(&key(false))));
        assert_eq!(state.mode(), OFF);
        // The release did not use the wake up.
        assert!(state.wakes(input_wakes(&key(true))));
    }

    #[test]
    fn input_does_not_wake_a_dbus_blank() {
        let mut state = PowerSave::default();
        state.request(OFF);
        assert!(!state.wakes(input_wakes(&key(true))));
        assert!(!state.wakes(input_wakes(&motion())));
        // Nor does the key take over a blank its writer will end.
        assert_eq!(state.request_by_key(), Transition::Unchanged);
        assert!(!state.wakes(input_wakes(&key(true))));
    }

    #[test]
    fn a_dbus_on_forgets_the_key_blank() {
        let mut state = PowerSave::default();
        state.request_by_key();
        // gsd's own idle blank meanwhile changes nothing: input still wakes.
        assert_eq!(state.request(OFF), Transition::Unchanged);
        assert!(state.wakes(true));
        assert_eq!(state.request(ON), Transition::PowerOn);
        // A later D-Bus blank is the writer's to end again.
        state.request(OFF);
        assert!(!state.wakes(true));
    }

    #[test]
    fn an_unsupported_manager_never_blanks_by_key() {
        let mut state = PowerSave {
            mode: UNSUPPORTED,
            by_key: false,
        };
        assert_eq!(state.request_by_key(), Transition::Unchanged);
        assert!(!state.wakes(true));
    }

    #[test]
    fn presses_motion_scroll_and_touch_wake_and_releases_do_not() {
        let button = |pressed| ManagerInput::Button {
            button: 0x110,
            pressed,
            time: 1,
        };
        let axis = |vertical, stop| ManagerInput::Axis {
            horizontal: 0.0,
            vertical,
            source: ScrollSource::Finger,
            inverted: false,
            stop,
            time: 1,
        };
        let stopped = AxisStop {
            horizontal: false,
            vertical: true,
        };
        let pos = (1.0, 2.0).into();
        for input in [
            button(true),
            axis(3.0, AxisStop::NONE),
            ManagerInput::RelativeMotion {
                delta: pos,
                delta_unaccel: pos,
                utime: 1000,
            },
            ManagerInput::SwipeBegin {
                fingers: 3,
                time: 1,
            },
            ManagerInput::TouchDown {
                slot: 0,
                pos,
                time: 1,
            },
            ManagerInput::TouchMotion {
                slot: 0,
                pos,
                time: 1,
            },
        ] {
            assert!(input_wakes(&input), "{input:?}");
        }
        for input in [
            button(false),
            axis(0.0, stopped),
            ManagerInput::SwipeEnd {
                cancelled: false,
                time: 1,
            },
            ManagerInput::PinchEnd {
                cancelled: false,
                time: 1,
            },
            ManagerInput::HoldEnd {
                cancelled: false,
                time: 1,
            },
            ManagerInput::TouchUp { slot: 0, time: 1 },
            ManagerInput::TouchFrame { time: 1 },
            ManagerInput::TouchCancel { time: 1 },
        ] {
            assert!(!input_wakes(&input), "{input:?}");
        }
    }

    #[test]
    fn a_pad_button_wakes_on_its_press_only() {
        // A pad button may itself be bound to the shortcut.
        for pressed in [true, false] {
            let emulated = TabletEvent::EmulateKeybinding {
                accel: "<Shift><Super>p".into(),
                pressed,
                time: 1,
            };
            assert_eq!(tablet_wakes(&emulated), pressed);
            let shown = TabletEvent::PadOsdInput {
                pad: 1,
                event: PadOsdEvent::Button { button: 0, pressed },
                time: 1,
            };
            assert_eq!(tablet_wakes(&shown), pressed);
        }
        // Not the person's input: the compositor's own effect.
        assert!(!tablet_wakes(&TabletEvent::ClosePadOsd { pad: 1 }));
    }

    #[test]
    fn share_publishes_the_applied_mode() {
        let share = PowerSaveShare::default();
        share.publish(3);
        assert_eq!(share.mode(), 3);
        assert!(!share.is_on());
        share.publish(ON);
        assert!(share.is_on());
    }
}
