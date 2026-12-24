//! libinput events as the DRM backend's consumers take them (#1931, ADR
//! 0015 slice (b)).
//!
//! libinput's contexts, devices and events must not cross threads. The
//! input source therefore turns every event into an [`InputRecord`],
//! [`ToolRecord`] or [`PadRecord`]: owned, `Send` data that the input thread
//! (`drm/input_thread.rs`) can hand to the main loop. Devices are named by a
//! [`DeviceId`] from the [`DeviceTable`], described by the [`DeviceInfo`]
//! their arrival carries, and changed by commands (`drm/devices.rs`).
//!
//! Tablet tools are named by a `ToolId` in the same way, and tablets and pads
//! carry a [`TabletInfo`]. No [`SourceEvent`] holds anything of libinput's.

use std::cell::RefCell;
use std::rc::Rc;

use smithay::backend::input::{
    AbsolutePositionEvent, ButtonState, Event, GestureBeginEvent, GestureEndEvent,
    GesturePinchUpdateEvent, GestureSwipeUpdateEvent, InputEvent, KeyState, KeyboardKeyEvent,
    PointerButtonEvent, PointerMotionEvent, Switch, SwitchState, SwitchToggleEvent,
    TabletToolDescriptor, TabletToolEvent,
};
use smithay::backend::libinput::LibinputInputBackend;
use smithay::reexports::input::event::gesture::GestureEventCoordinates;
use smithay::reexports::input::event::keyboard::KeyboardEventTrait;
use smithay::reexports::input::event::tablet_pad::{
    RingAxisSource, StripAxisSource, TabletPadEvent, TabletPadEventTrait,
};
use smithay::reexports::input::event::tablet_tool::{
    ProximityState, TabletToolEventTrait, TipState,
};
use smithay::reexports::input::event::touch::TouchEventSlot;
use smithay::reexports::input::event::{self, pointer};
use smithay::reexports::input::{Device, DeviceCapability};
use smithay::utils::{Logical, Point};

use super::devices::{
    DeviceCommand, DeviceInfo, DeviceTable, SharedDeviceTable, TabletInfo, ToolConfig,
};
use crate::windows::{AxisReading, ManagerInput};

/// One libinput device from its arrival to its removal. Never reused within
/// a session: a device that comes back is a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(pub(super) u64);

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

/// A tablet tool's axes as libinput reports them, before the stylus
/// settings; `None` when the tool lacks the axis or, for the wheel, it did
/// not turn.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RawToolAxes {
    /// Not yet through the pressure curve.
    pub pressure: Option<f64>,
    pub distance: Option<f64>,
    pub tilt: Option<(f64, f64)>,
    pub rotation: Option<f64>,
    pub slider: Option<f64>,
    /// Degrees and discrete clicks.
    pub wheel: Option<(f64, i32)>,
}

/// Where a tablet tool is and what its axes read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolSample {
    /// Normalized over the tablet.
    pub norm: (f64, f64),
    /// Motion since the tool's last event.
    pub delta: (f64, f64),
    pub axes: RawToolAxes,
}

/// One tablet tool event as plain data.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolRecord {
    pub device: RecordDevice,
    /// In milliseconds, unlike [`InputRecord`]'s.
    pub time: u32,
    pub event: ToolRecordEvent,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToolRecordEvent {
    /// The descriptor has the tool's type (eraser, mouse, lens) and serial.
    ProximityIn {
        tool: TabletToolDescriptor,
        config: ToolConfig,
        sample: ToolSample,
    },
    ProximityOut,
    Axis(ToolSample),
    Tip {
        down: bool,
        sample: ToolSample,
    },
    Button {
        button: u32,
        pressed: bool,
    },
}

impl ToolRecord {
    /// The device whose use GNOME's `last-device-changed` follows here (as
    /// [`InputRecord::device`]): only for a tool that moves or touches.
    pub fn used_device(&self) -> Option<RecordDevice> {
        match self.event {
            ToolRecordEvent::Axis(_) | ToolRecordEvent::Tip { .. } => Some(self.device),
            ToolRecordEvent::ProximityIn { .. }
            | ToolRecordEvent::ProximityOut
            | ToolRecordEvent::Button { .. } => None,
        }
    }
}

/// One tablet pad event as plain data.
#[derive(Debug, Clone, PartialEq)]
pub struct PadRecord {
    pub device: RecordDevice,
    /// In milliseconds, unlike [`InputRecord`]'s.
    pub time: u32,
    pub event: PadRecordEvent,
}

/// `mode` is the mode of the control's group; a `position` below 0 says the
/// finger left; `finger` is whether a finger is the source.
#[derive(Debug, Clone, PartialEq)]
pub enum PadRecordEvent {
    Button {
        button: u32,
        pressed: bool,
        mode: u32,
    },
    /// `position` is in degrees.
    Ring {
        number: u32,
        mode: u32,
        position: f64,
        finger: bool,
    },
    /// `position` is 0 to 1.
    Strip {
        number: u32,
        mode: u32,
        position: f64,
        finger: bool,
    },
}

/// Events (with their records and device descriptions) and commands are what
/// may cross to another thread.
const _: () = {
    const fn crosses_threads<T: Send + 'static>() {}
    crosses_threads::<DeviceCommand>();
    crosses_threads::<SourceEvent>();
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
    DeviceAdded {
        id: DeviceId,
        info: DeviceInfo,
        /// For tablets and pads only.
        tablet: Option<TabletInfo>,
    },
    DeviceRemoved {
        id: DeviceId,
    },
    TabletTool(ToolRecord),
    TabletPad(PadRecord),
}

/// Hand `event` to `callback`, which may use `devices` itself. A removed
/// device and a tool that leaves proximity stay in the table until the
/// callback has returned.
fn deliver<D, T>(
    devices: &RefCell<DeviceTable<D, T>>,
    event: SourceEvent,
    callback: impl FnOnce(SourceEvent),
) {
    let (mut removed, mut tool_out) = (None, None);
    match &event {
        SourceEvent::DeviceRemoved { id } => removed = Some(*id),
        SourceEvent::TabletTool(ToolRecord {
            device,
            event: ToolRecordEvent::ProximityOut,
            ..
        }) => tool_out = Some(device.id),
        _ => {}
    }
    callback(event);
    if let Some(id) = removed {
        devices.borrow_mut().forget(id);
    }
    if let Some(tablet) = tool_out {
        devices.borrow_mut().forget_tool(tablet);
    }
}

/// Turns libinput's events into [`SourceEvent`]s and keeps the table from
/// ids to libinput devices and tools.
#[derive(Debug, Default)]
pub struct Converter {
    devices: SharedDeviceTable,
}

impl Converter {
    /// The table, for the backend's commands.
    pub(super) fn devices(&self) -> SharedDeviceTable {
        Rc::clone(&self.devices)
    }

    /// Hand `event` to `callback`, unless it is one nothing here takes.
    pub(super) fn emit(
        &mut self,
        event: InputEvent<LibinputInputBackend>,
        callback: impl FnOnce(SourceEvent),
    ) {
        if let Some(event) = self.convert(event) {
            deliver(&self.devices, event, callback);
        }
    }

    fn device_of(&mut self, event: &impl Event<LibinputInputBackend>) -> RecordDevice {
        self.record_device(&event.device())
    }

    fn device_id(&mut self, device: &Device) -> DeviceId {
        self.devices.borrow_mut().id(device)
    }

    fn record_device(&mut self, device: &Device) -> RecordDevice {
        RecordDevice {
            id: self.device_id(device),
            touch: device.has_capability(DeviceCapability::Touch),
        }
    }

    /// A tool event's record. Reads the event it is given and never calls
    /// `into_tablet_tool_event`: input 0.9 builds that enum from the raw
    /// pointer and then drops (and destroys) the event it came from.
    fn tool_record<E>(&mut self, event: &E, kind: ToolRecordEvent) -> ToolRecord
    where
        E: Event<LibinputInputBackend> + TabletToolEventTrait,
    {
        ToolRecord {
            device: self.device_of(event),
            time: TabletToolEventTrait::time(event),
            event: kind,
        }
    }

    /// `None` for the pad event kinds nothing here takes (keys).
    fn pad_record(&mut self, event: &TabletPadEvent) -> Option<PadRecord> {
        let kind = match event {
            TabletPadEvent::Button(event) => PadRecordEvent::Button {
                button: event.button_number(),
                pressed: event.button_state() == pointer::ButtonState::Pressed,
                mode: event.mode(),
            },
            TabletPadEvent::Ring(event) => PadRecordEvent::Ring {
                number: event.number(),
                mode: event.mode(),
                position: event.position(),
                finger: event.source() == RingAxisSource::Finger,
            },
            TabletPadEvent::Strip(event) => PadRecordEvent::Strip {
                number: event.number(),
                mode: event.mode(),
                position: event.position(),
                finger: event.source() == StripAxisSource::Finger,
            },
            _ => return None,
        };
        Some(PadRecord {
            device: self.record_device(&event::EventTrait::device(event)),
            time: TabletPadEventTrait::time(event),
            event: kind,
        })
    }

    fn convert(&mut self, event: InputEvent<LibinputInputBackend>) -> Option<SourceEvent> {
        Some(SourceEvent::Input(match event {
            InputEvent::DeviceAdded { device } => {
                let id = self.device_id(&device);
                let info = DeviceInfo::of(&device);
                let tablet = (info.tablet_tool || info.tablet_pad).then(|| {
                    let group = self.devices.borrow_mut().group(&device);
                    TabletInfo::of(&device, group)
                });
                return Some(SourceEvent::DeviceAdded { id, info, tablet });
            }
            InputEvent::DeviceRemoved { device } => {
                let id = self.device_id(&device);
                return Some(SourceEvent::DeviceRemoved { id });
            }
            InputEvent::TabletToolAxis { event } => {
                let kind = ToolRecordEvent::Axis(tool_sample(&event));
                return Some(SourceEvent::TabletTool(self.tool_record(&event, kind)));
            }
            InputEvent::TabletToolProximity { event } => {
                let kind = match event.proximity_state() {
                    ProximityState::In => {
                        let tablet = self.device_of(&event).id;
                        let tool = TabletToolEventTrait::tool(&event);
                        let id = self.devices.borrow_mut().tool_in(tablet, tool.clone());
                        ToolRecordEvent::ProximityIn {
                            tool: TabletToolEvent::tool(&event),
                            config: ToolConfig::of(id, &tool),
                            sample: tool_sample(&event),
                        }
                    }
                    ProximityState::Out => ToolRecordEvent::ProximityOut,
                };
                return Some(SourceEvent::TabletTool(self.tool_record(&event, kind)));
            }
            InputEvent::TabletToolTip { event } => {
                let kind = ToolRecordEvent::Tip {
                    down: event.tip_state() == TipState::Down,
                    sample: tool_sample(&event),
                };
                return Some(SourceEvent::TabletTool(self.tool_record(&event, kind)));
            }
            InputEvent::TabletToolButton { event } => {
                let kind = ToolRecordEvent::Button {
                    button: event.button(),
                    pressed: event.button_state() == pointer::ButtonState::Pressed,
                };
                return Some(SourceEvent::TabletTool(self.tool_record(&event, kind)));
            }
            InputEvent::Special(event) => {
                return self.pad_record(&event).map(SourceEvent::TabletPad);
            }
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
        }))
    }
}

/// Where a tool event has the tool, with every axis the tool has.
fn tool_sample<E>(event: &E) -> ToolSample
where
    E: AbsolutePositionEvent<LibinputInputBackend> + TabletToolEventTrait,
{
    let tool = event.tool();
    ToolSample {
        norm: normalized(event),
        delta: (event.dx(), event.dy()),
        axes: RawToolAxes {
            pressure: tool.has_pressure().then(|| event.pressure()),
            distance: tool.has_distance().then(|| event.distance()),
            tilt: tool.has_tilt().then(|| (event.tilt_x(), event.tilt_y())),
            rotation: tool.has_rotation().then(|| event.rotation()),
            slider: tool.has_slider().then(|| event.slider_position()),
            wheel: (tool.has_wheel() && event.wheel_has_changed())
                .then(|| (event.wheel_delta(), event.wheel_delta_discrete() as i32)),
        },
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
    use super::super::devices::ToolId;
    use super::*;
    use crate::windows::{AxisAmount, AxisStop, ScrollSource};
    use smithay::backend::input::{
        AxisRelativeDirection, AxisSource, TabletToolCapabilities, TabletToolType,
    };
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
    fn only_a_tablet_tool_that_moves_or_touches_changes_the_last_device() {
        let device = RecordDevice {
            touch: true,
            ..DEVICE
        };
        let sample = ToolSample {
            norm: (0.5, 0.5),
            delta: (0.0, 0.0),
            axes: RawToolAxes::default(),
        };
        let used = |event| {
            ToolRecord {
                device,
                time: 5,
                event,
            }
            .used_device()
        };
        assert_eq!(used(ToolRecordEvent::Axis(sample)), Some(device));
        for down in [true, false] {
            let tip = ToolRecordEvent::Tip { down, sample };
            assert_eq!(used(tip), Some(device));
        }
        let tool = TabletToolDescriptor {
            tool_type: TabletToolType::Pen,
            hardware_serial: 1,
            hardware_id_wacom: 2,
            capabilities: TabletToolCapabilities::empty(),
        };
        let proximity_in = ToolRecordEvent::ProximityIn {
            tool,
            config: ToolConfig {
                id: ToolId(0),
                eraser_button: None,
                pressure_range: false,
            },
            sample,
        };
        assert_eq!(used(proximity_in), None);
        assert_eq!(used(ToolRecordEvent::ProximityOut), None);
        let button = ToolRecordEvent::Button {
            button: 0x14b,
            pressed: true,
        };
        assert_eq!(used(button), None);
    }

    #[test]
    fn a_callback_may_use_the_table_and_a_removed_device_outlives_it() {
        let table: RefCell<DeviceTable<&str>> = RefCell::default();
        let (mouse, keyboard) = {
            let mut table = table.borrow_mut();
            (table.id(&"mouse"), table.id(&"keyboard"))
        };
        let mut called = false;
        deliver(&table, SourceEvent::DeviceRemoved { id: mouse }, |event| {
            assert!(matches!(event, SourceEvent::DeviceRemoved { id } if id == mouse));
            // As a command would: a second borrow panics.
            assert_eq!(table.borrow_mut().id(&"mouse"), mouse);
            called = true;
        });
        assert!(called);
        assert_eq!(table.borrow().get(mouse), None);
        assert_eq!(table.borrow().get(keyboard), Some(&"keyboard"));
    }

    #[test]
    fn a_tool_outlives_the_callback_of_its_proximity_out() {
        /// Counts what the table still holds.
        type Tools = RefCell<DeviceTable<&'static str, Rc<()>>>;
        let table = Tools::default();
        let tablet = table.borrow_mut().id(&"tablet");
        let tool = Rc::new(());
        table.borrow_mut().tool_in(tablet, Rc::clone(&tool));
        let record = |event| {
            SourceEvent::TabletTool(ToolRecord {
                device: RecordDevice {
                    id: tablet,
                    touch: false,
                },
                time: 0,
                event,
            })
        };
        let button = ToolRecordEvent::Button {
            button: 0x14b,
            pressed: true,
        };
        deliver(&table, record(button), |_| {});
        assert_eq!(Rc::strong_count(&tool), 2, "still in proximity");
        deliver(&table, record(ToolRecordEvent::ProximityOut), |_| {
            // As a command would: a second borrow panics.
            let _table = table.borrow_mut();
            assert_eq!(Rc::strong_count(&tool), 2);
        });
        assert_eq!(Rc::strong_count(&tool), 1);
    }
}
