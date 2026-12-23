//! libinput events as the DRM backend's consumers take them (#1931, ADR
//! 0015 slice (b1)).
//!
//! libinput's contexts, devices and events must not cross threads. The
//! input source therefore turns every event but the tablets' into an
//! [`InputRecord`]: owned, `Send` data that an input thread can later hand
//! to the main loop. Devices are named by a [`DeviceId`] from the
//! [`Converter`]'s table.
//!
//! Remaining half of (b1): [`SourceEvent`]'s other variants (`DeviceAdded`,
//! `DeviceRemoved`, `TabletTool`, `TabletPad`) still hold libinput handles,
//! so [`SourceEvent`] itself is not `Send` yet.

use smithay::backend::input::{
    AbsolutePositionEvent, ButtonState, Event, GestureBeginEvent, GestureEndEvent,
    GesturePinchUpdateEvent, GestureSwipeUpdateEvent, InputEvent, KeyState, KeyboardKeyEvent,
    PointerButtonEvent, PointerMotionEvent, Switch, SwitchState, SwitchToggleEvent,
};
use smithay::backend::libinput::LibinputInputBackend;
use smithay::reexports::input::event::gesture::GestureEventCoordinates;
use smithay::reexports::input::event::keyboard::KeyboardEventTrait;
use smithay::reexports::input::event::touch::TouchEventSlot;
use smithay::reexports::input::event::{TabletPadEvent, TabletToolEvent};
use smithay::reexports::input::{Device, DeviceCapability};
use smithay::utils::{Logical, Point};

use crate::windows::{AxisReading, ManagerInput};

/// One libinput device from its arrival to its removal. Never reused within
/// a session: a device that comes back is a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(u64);

/// The device a record came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordDevice {
    pub id: DeviceId,
    /// Whether it has libinput's touch capability.
    pub touch: bool,
}

/// One input event as plain data. `time` is libinput's, in microseconds;
/// `norm` is a position normalized over the device.
#[derive(Debug, Clone, PartialEq)]
pub enum InputRecord {
    RelativeMotion {
        device: RecordDevice,
        delta: Point<f64, Logical>,
        delta_unaccel: Point<f64, Logical>,
        time: u64,
    },
    AbsoluteMotion {
        device: RecordDevice,
        norm: (f64, f64),
        time: u64,
    },
    Button {
        device: RecordDevice,
        button: u32,
        pressed: bool,
        time: u64,
    },
    /// The reading carries the time.
    Axis {
        device: RecordDevice,
        reading: AxisReading,
    },
    Key {
        /// The kernel's evdev code.
        keycode: u32,
        pressed: bool,
        time: u64,
    },
    SwipeBegin {
        device: RecordDevice,
        fingers: u32,
        time: u64,
    },
    SwipeUpdate {
        delta: Point<f64, Logical>,
        delta_unaccel: Point<f64, Logical>,
        time: u64,
    },
    SwipeEnd {
        cancelled: bool,
        time: u64,
    },
    PinchBegin {
        device: RecordDevice,
        fingers: u32,
        time: u64,
    },
    PinchUpdate {
        delta: Point<f64, Logical>,
        scale: f64,
        rotation: f64,
        time: u64,
    },
    PinchEnd {
        cancelled: bool,
        time: u64,
    },
    HoldBegin {
        device: RecordDevice,
        fingers: u32,
        time: u64,
    },
    HoldEnd {
        cancelled: bool,
        time: u64,
    },
    /// `slot` is the seat's, unique across touchscreens.
    TouchDown {
        device: RecordDevice,
        slot: u32,
        norm: (f64, f64),
        time: u64,
    },
    TouchMotion {
        device: RecordDevice,
        slot: u32,
        norm: (f64, f64),
        time: u64,
    },
    TouchUp {
        slot: u32,
        time: u64,
    },
    TouchFrame {
        time: u64,
    },
    TouchCancel {
        time: u64,
    },
    SwitchToggle {
        device: RecordDevice,
        /// The device's sysname, which names a lid switch.
        sysname: String,
        /// `None`: a switch libinput knows and we do not.
        switch: Option<Switch>,
        state: SwitchState,
        time: u64,
    },
}

/// Records are what may cross to another thread.
const _: () = {
    const fn crosses_threads<T: Send + 'static>() {}
    crosses_threads::<InputRecord>();
};

impl InputRecord {
    /// The device whose use GNOME's `last-device-changed` follows here:
    /// none for keys and switches, nor for the events that only continue or
    /// end what another began.
    pub fn device(&self) -> Option<RecordDevice> {
        match self {
            Self::RelativeMotion { device, .. }
            | Self::AbsoluteMotion { device, .. }
            | Self::Button { device, .. }
            | Self::Axis { device, .. }
            | Self::SwipeBegin { device, .. }
            | Self::PinchBegin { device, .. }
            | Self::HoldBegin { device, .. }
            | Self::TouchDown { device, .. }
            | Self::TouchMotion { device, .. } => Some(*device),
            Self::Key { .. }
            | Self::SwipeUpdate { .. }
            | Self::SwipeEnd { .. }
            | Self::PinchUpdate { .. }
            | Self::PinchEnd { .. }
            | Self::HoldEnd { .. }
            | Self::TouchUp { .. }
            | Self::TouchFrame { .. }
            | Self::TouchCancel { .. }
            | Self::SwitchToggle { .. } => None,
        }
    }

    /// The manager input of a record that needs no backend state. `None`
    /// for positions, which the backend maps onto the desktop, and for
    /// switches, which the window manager does not take.
    pub fn direct_input(&self) -> Option<ManagerInput> {
        let ms = |time: u64| (time / 1000) as u32;
        Some(match *self {
            Self::Button {
                button,
                pressed,
                time,
                ..
            } => ManagerInput::Button {
                button,
                pressed,
                time: ms(time),
            },
            Self::Axis { reading, .. } => reading.input(),
            Self::Key {
                keycode,
                pressed,
                time,
            } => ManagerInput::Key {
                keycode,
                pressed,
                time: ms(time),
            },
            // Touchpad swipes (#60): three or more fingers are the shell's.
            Self::SwipeBegin { fingers, time, .. } => ManagerInput::SwipeBegin {
                fingers,
                time: ms(time),
            },
            Self::SwipeUpdate {
                delta,
                delta_unaccel,
                time,
            } => ManagerInput::SwipeUpdate {
                delta,
                delta_unaccel,
                time: ms(time),
            },
            Self::SwipeEnd { cancelled, time } => ManagerInput::SwipeEnd {
                cancelled,
                time: ms(time),
            },
            // Touchpad pinches and holds (P-IN-02): GNOME 51's shell
            // takes none of them, so every finger count reaches the
            // client under the pointer (meta-wayland-pointer.c:999-1005).
            Self::PinchBegin { fingers, time, .. } => ManagerInput::PinchBegin {
                fingers,
                time: ms(time),
            },
            Self::PinchUpdate {
                delta,
                scale,
                rotation,
                time,
            } => ManagerInput::PinchUpdate {
                delta,
                scale,
                rotation,
                time: ms(time),
            },
            Self::PinchEnd { cancelled, time } => ManagerInput::PinchEnd {
                cancelled,
                time: ms(time),
            },
            Self::HoldBegin { fingers, time, .. } => ManagerInput::HoldBegin {
                fingers,
                time: ms(time),
            },
            Self::HoldEnd { cancelled, time } => ManagerInput::HoldEnd {
                cancelled,
                time: ms(time),
            },
            Self::TouchUp { slot, time } => ManagerInput::TouchUp {
                slot,
                time: ms(time),
            },
            Self::TouchFrame { time } => ManagerInput::TouchFrame { time: ms(time) },
            Self::TouchCancel { time } => ManagerInput::TouchCancel { time: ms(time) },
            Self::RelativeMotion { .. }
            | Self::AbsoluteMotion { .. }
            | Self::TouchDown { .. }
            | Self::TouchMotion { .. }
            | Self::SwitchToggle { .. } => return None,
        })
    }
}

/// Relative motion that took the pointer to `pos`, already clamped to the
/// outputs; `corner` is the hot corner it pressed hard enough.
pub fn relative_motion_inputs(
    pos: Point<f64, Logical>,
    delta: Point<f64, Logical>,
    delta_unaccel: Point<f64, Logical>,
    corner: Option<Point<f64, Logical>>,
    utime: u64,
) -> Vec<ManagerInput> {
    let time = (utime / 1000) as u32;
    let mut inputs = vec![
        ManagerInput::Motion { pos, time },
        // Raw motion for relative-pointer clients (#89).
        ManagerInput::RelativeMotion {
            delta,
            delta_unaccel,
            utime,
        },
    ];
    inputs.extend(corner.map(|pos| ManagerInput::CornerPressure { pos, time }));
    inputs
}

/// A normalized position over desktop extents `(w, h)`, which libinput
/// scales to in whole pixels.
pub fn over_stage(norm: (f64, f64), (w, h): (f64, f64)) -> (f64, f64) {
    (norm.0 * w.round(), norm.1 * h.round())
}

/// What the libinput source hands the main loop.
#[derive(Debug)]
pub enum SourceEvent {
    Input(InputRecord),
    DeviceAdded { id: DeviceId, device: Device },
    DeviceRemoved { id: DeviceId, device: Device },
    TabletTool(TabletToolEvent),
    TabletPad(TabletPadEvent),
}

/// The ids of the devices present, by handle.
#[derive(Debug)]
struct DeviceIds<D> {
    next: u64,
    known: Vec<(DeviceId, D)>,
}

impl<D: PartialEq + Clone> DeviceIds<D> {
    /// The id of `device`, assigned on first sight.
    fn id(&mut self, device: &D) -> DeviceId {
        if let Some((id, _)) = self.known.iter().find(|(_, known)| known == device) {
            return *id;
        }
        let id = DeviceId(self.next);
        self.next += 1;
        self.known.push((id, device.clone()));
        id
    }

    fn forget(&mut self, id: DeviceId) {
        self.known.retain(|(known, _)| *known != id);
    }
}

/// Turns libinput's events into [`SourceEvent`]s and owns the table from
/// [`DeviceId`] to libinput device.
#[derive(Debug)]
pub struct Converter {
    devices: DeviceIds<Device>,
}

impl Default for Converter {
    fn default() -> Self {
        Self {
            devices: DeviceIds {
                next: 0,
                known: Vec::new(),
            },
        }
    }
}

impl Converter {
    /// Hand `event` to `callback`. A removed device keeps its id until the
    /// callback has returned.
    pub(super) fn emit(
        &mut self,
        event: InputEvent<LibinputInputBackend>,
        callback: impl FnOnce(SourceEvent),
    ) {
        let event = self.convert(event);
        let removed = match &event {
            SourceEvent::DeviceRemoved { id, .. } => Some(*id),
            _ => None,
        };
        callback(event);
        if let Some(id) = removed {
            self.devices.forget(id);
        }
    }

    fn device_of(&mut self, event: &impl Event<LibinputInputBackend>) -> RecordDevice {
        let device = event.device();
        RecordDevice {
            id: self.devices.id(&device),
            touch: device.has_capability(DeviceCapability::Touch),
        }
    }

    fn convert(&mut self, event: InputEvent<LibinputInputBackend>) -> SourceEvent {
        SourceEvent::Input(match event {
            InputEvent::DeviceAdded { device } => {
                let id = self.devices.id(&device);
                return SourceEvent::DeviceAdded { id, device };
            }
            InputEvent::DeviceRemoved { device } => {
                let id = self.devices.id(&device);
                return SourceEvent::DeviceRemoved { id, device };
            }
            // Wrap the event, never `into_tablet_tool_event`: input 0.9
            // builds the enum from the raw pointer and then drops (and
            // destroys) the event it came from.
            InputEvent::TabletToolAxis { event } => {
                return SourceEvent::TabletTool(TabletToolEvent::Axis(event));
            }
            InputEvent::TabletToolProximity { event } => {
                return SourceEvent::TabletTool(TabletToolEvent::Proximity(event));
            }
            InputEvent::TabletToolTip { event } => {
                return SourceEvent::TabletTool(TabletToolEvent::Tip(event));
            }
            InputEvent::TabletToolButton { event } => {
                return SourceEvent::TabletTool(TabletToolEvent::Button(event));
            }
            InputEvent::Special(event) => return SourceEvent::TabletPad(event),
            InputEvent::PointerMotion { event } => InputRecord::RelativeMotion {
                device: self.device_of(&event),
                delta: event.delta(),
                delta_unaccel: event.delta_unaccel(),
                time: event.time(),
            },
            InputEvent::PointerMotionAbsolute { event } => InputRecord::AbsoluteMotion {
                device: self.device_of(&event),
                norm: normalized(&event),
                time: event.time(),
            },
            InputEvent::PointerButton { event } => InputRecord::Button {
                device: self.device_of(&event),
                button: event.button_code(),
                pressed: PointerButtonEvent::state(&event) == ButtonState::Pressed,
                time: event.time(),
            },
            InputEvent::PointerAxis { event } => InputRecord::Axis {
                device: self.device_of(&event),
                reading: AxisReading::of(&event),
            },
            InputEvent::Keyboard { event } => InputRecord::Key {
                keycode: event.key(),
                pressed: KeyboardKeyEvent::state(&event) == KeyState::Pressed,
                time: Event::time(&event),
            },
            InputEvent::GestureSwipeBegin { event } => InputRecord::SwipeBegin {
                device: self.device_of(&event),
                fingers: event.fingers(),
                time: event.time(),
            },
            InputEvent::GestureSwipeUpdate { event } => InputRecord::SwipeUpdate {
                delta: event.delta(),
                delta_unaccel: (event.dx_unaccelerated(), event.dy_unaccelerated()).into(),
                time: event.time(),
            },
            InputEvent::GestureSwipeEnd { event } => InputRecord::SwipeEnd {
                cancelled: event.cancelled(),
                time: event.time(),
            },
            InputEvent::GesturePinchBegin { event } => InputRecord::PinchBegin {
                device: self.device_of(&event),
                fingers: event.fingers(),
                time: event.time(),
            },
            InputEvent::GesturePinchUpdate { event } => InputRecord::PinchUpdate {
                delta: event.delta(),
                scale: event.scale(),
                rotation: event.rotation(),
                time: event.time(),
            },
            InputEvent::GesturePinchEnd { event } => InputRecord::PinchEnd {
                cancelled: event.cancelled(),
                time: event.time(),
            },
            InputEvent::GestureHoldBegin { event } => InputRecord::HoldBegin {
                device: self.device_of(&event),
                fingers: event.fingers(),
                time: event.time(),
            },
            InputEvent::GestureHoldEnd { event } => InputRecord::HoldEnd {
                cancelled: event.cancelled(),
                time: event.time(),
            },
            InputEvent::TouchDown { event } => InputRecord::TouchDown {
                device: self.device_of(&event),
                slot: event.seat_slot(),
                norm: normalized(&event),
                time: event.time(),
            },
            InputEvent::TouchMotion { event } => InputRecord::TouchMotion {
                device: self.device_of(&event),
                slot: event.seat_slot(),
                norm: normalized(&event),
                time: event.time(),
            },
            InputEvent::TouchUp { event } => InputRecord::TouchUp {
                slot: event.seat_slot(),
                time: event.time(),
            },
            InputEvent::TouchFrame { event } => InputRecord::TouchFrame { time: event.time() },
            InputEvent::TouchCancel { event } => InputRecord::TouchCancel { time: event.time() },
            InputEvent::SwitchToggle { event } => InputRecord::SwitchToggle {
                device: self.device_of(&event),
                sysname: event.device().sysname().to_owned(),
                switch: SwitchToggleEvent::switch(&event),
                state: SwitchToggleEvent::state(&event),
                time: event.time(),
            },
        })
    }
}

/// Where on its device an absolute event is, 0 to 1 on each axis.
fn normalized(event: &impl AbsolutePositionEvent<LibinputInputBackend>) -> (f64, f64) {
    (event.x_transformed(1), event.y_transformed(1))
}

/// Distinct ids for the tests of what looks devices up by id.
#[cfg(test)]
pub(super) fn test_ids() -> impl Iterator<Item = DeviceId> {
    (0..).map(DeviceId)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::{AxisAmount, AxisStop, ScrollSource};
    use smithay::backend::input::{AxisRelativeDirection, AxisSource};
    use smithay::utils::Rectangle;

    const DEVICE: RecordDevice = RecordDevice {
        id: DeviceId(7),
        touch: false,
    };

    fn axis(source: AxisSource, horizontal: AxisAmount, vertical: AxisAmount) -> InputRecord {
        InputRecord::Axis {
            device: DEVICE,
            reading: AxisReading {
                source,
                horizontal,
                vertical,
                vertical_direction: AxisRelativeDirection::Inverted,
                time: 5_999,
            },
        }
    }

    fn value(value: f64) -> AxisAmount {
        AxisAmount {
            value: Some(value),
            v120: None,
        }
    }

    #[test]
    fn input_record_relative_motion_reports_the_clamped_position_and_the_raw_delta() {
        let outputs = [Rectangle::new((0, 0).into(), (100, 80).into())];
        let (delta, unaccel) = ((50.0, 3.0).into(), (20.0, 1.5).into());
        let pos = crate::drm::clamp_to_outputs((140.0, 13.0).into(), &outputs);
        let motion = [
            ManagerInput::Motion {
                pos: (99.0, 13.0).into(),
                time: 1_234,
            },
            ManagerInput::RelativeMotion {
                delta,
                delta_unaccel: unaccel,
                utime: 1_234_567,
            },
        ];
        assert_eq!(
            relative_motion_inputs(pos, delta, unaccel, None, 1_234_567),
            motion
        );
        // A pressed hot corner follows the motion.
        let corner: Point<f64, Logical> = (0.0, 0.0).into();
        let inputs = relative_motion_inputs(pos, delta, unaccel, Some(corner), 1_234_567);
        assert_eq!(inputs[..2], motion);
        assert_eq!(
            inputs[2..],
            [ManagerInput::CornerPressure {
                pos: corner,
                time: 1_234
            }]
        );
    }

    #[test]
    fn input_record_wheel_is_value120_and_falls_back_to_the_scroll_value() {
        let detent = AxisAmount {
            value: Some(15.0),
            v120: Some(120.0),
        };
        let expected = |horizontal, vertical| {
            Some(ManagerInput::Axis {
                horizontal,
                vertical,
                source: ScrollSource::Wheel,
                inverted: true,
                stop: AxisStop::NONE,
                time: 5,
            })
        };
        let wheel = axis(AxisSource::Wheel, AxisAmount::default(), detent);
        assert_eq!(wheel.direct_input(), expected(0.0, 120.0));
        // Without value120; and a wheel's zero stops nothing.
        let plain = axis(AxisSource::Wheel, value(0.0), value(15.0));
        assert_eq!(plain.direct_input(), expected(0.0, 15.0));
    }

    #[test]
    fn input_record_finger_scroll_stops_only_the_axis_that_reports_zero() {
        let expected = |vertical, stopped| {
            Some(ManagerInput::Axis {
                horizontal: 0.0,
                vertical,
                source: ScrollSource::Finger,
                inverted: true,
                stop: AxisStop {
                    horizontal: false,
                    vertical: stopped,
                },
                time: 5,
            })
        };
        let moving = axis(AxisSource::Finger, AxisAmount::default(), value(-2.5));
        assert_eq!(moving.direct_input(), expected(-2.5, false));
        let finished = axis(AxisSource::Finger, AxisAmount::default(), value(0.0));
        assert_eq!(finished.direct_input(), expected(0.0, true));
    }

    #[test]
    fn input_record_key_keeps_the_evdev_code_and_whole_milliseconds() {
        let key = InputRecord::Key {
            keycode: 30,
            pressed: true,
            time: 2_999,
        };
        assert_eq!(
            key.direct_input(),
            Some(ManagerInput::Key {
                keycode: 30,
                pressed: true,
                time: 2,
            })
        );
        // GNOME's last-device-changed skips keyboards.
        assert_eq!(key.device(), None);
    }

    #[test]
    fn input_record_positions_and_switches_are_left_to_the_backend() {
        let down = InputRecord::TouchDown {
            device: DEVICE,
            slot: 0,
            norm: (0.5, 0.5),
            time: 0,
        };
        assert_eq!(down.direct_input(), None);
        assert_eq!(down.device(), Some(DEVICE));
        let lid = InputRecord::SwitchToggle {
            device: DEVICE,
            sysname: "event3".into(),
            switch: Some(Switch::Lid),
            state: SwitchState::On,
            time: 0,
        };
        assert_eq!(lid.direct_input(), None);
        assert_eq!(lid.device(), None);
    }

    #[test]
    fn device_ids_are_stable_and_never_reused() {
        let mut ids = DeviceIds {
            next: 0,
            known: Vec::new(),
        };
        let mouse = ids.id(&"mouse");
        let keyboard = ids.id(&"keyboard");
        assert_ne!(mouse, keyboard);
        assert_eq!(ids.id(&"mouse"), mouse);
        ids.forget(mouse);
        assert_eq!(ids.id(&"keyboard"), keyboard);
        // The same handle again is a new device.
        let back = ids.id(&"mouse");
        assert!(back != mouse && back != keyboard);
    }
}
