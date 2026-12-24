//! The seat's libinput devices as the DRM backend's main loop knows them
//! (#1931, ADR 0015 slice (b)).
//!
//! libinput's devices and tablet tools must not cross threads. The
//! [`DeviceTable`] is what holds them, beside the input source. The main loop
//! knows a device by its [`DeviceId`] and the [`DeviceInfo`] (and, for tablets
//! and pads, [`TabletInfo`]) read when it arrived, and a tool by the
//! [`ToolConfig`] read when it came into proximity. It changes them by a
//! [`DeviceCommand`] that the table carries out. All of those are owned,
//! `Send` data.
//!
//! With `TUNA_HW_CURSOR=1` the source and the table are on the input thread
//! (`drm/input_thread.rs`). Otherwise both are on the main loop, which then
//! shares the table through a [`SharedDeviceTable`]. The state file's live
//! readback comes from the table as well, sent over by the input thread.

use std::cell::RefCell;
use std::rc::Rc;

use smithay::input::keyboard::LedState;
use smithay::reexports::input::event::switch::Switch;
use smithay::reexports::input::event::tablet_tool::TabletTool;
use smithay::reexports::input::{Device, DeviceCapability, Led};
use smithay::wayland::tablet_manager::{
    TabletDescriptor, TabletPadDescriptor, TabletPadGroupDescriptor,
};
use tuna_shell_control::InputSettings;

use super::input_event::DeviceId;
use super::libinput::{self, libinput_policy, DeviceCaps, LibinputPolicy};
use crate::keyboard_leds::{KeyboardLeds, LedDevice, LedMask};
use crate::tablet::EraserButtonMode;

/// What the main loop needs to know of a device, read once when it arrives.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceInfo {
    pub name: String,
    pub sysname: String,
    pub vendor: u32,
    pub product: u32,
    pub size_mm: Option<(f64, f64)>,
    /// libinput's capabilities.
    pub keyboard: bool,
    pub pointer: bool,
    pub touch: bool,
    pub switch: bool,
    pub tablet_tool: bool,
    pub tablet_pad: bool,
    /// The switches a device with the switch capability has.
    pub lid_switch: bool,
    pub tablet_mode_switch: bool,
    /// The settings families it takes.
    pub caps: DeviceCaps,
    /// Whether it counts toward Mutter's `two_finger_devices`.
    pub two_finger_scroll: bool,
}

impl DeviceInfo {
    pub fn of(device: &Device) -> Self {
        let has = |capability| device.has_capability(capability);
        let switch = has(DeviceCapability::Switch);
        let has_switch = |which| switch && device.switch_has_switch(which) == Ok(true);
        Self {
            name: device.name().to_owned(),
            sysname: device.sysname().to_owned(),
            vendor: device.id_vendor(),
            product: device.id_product(),
            size_mm: device.size(),
            keyboard: has(DeviceCapability::Keyboard),
            pointer: has(DeviceCapability::Pointer),
            touch: has(DeviceCapability::Touch),
            switch,
            tablet_tool: has(DeviceCapability::TabletTool),
            tablet_pad: has(DeviceCapability::TabletPad),
            lid_switch: has_switch(Switch::Lid),
            tablet_mode_switch: has_switch(Switch::TabletMode),
            caps: DeviceCaps::of(device),
            two_finger_scroll: libinput::has_two_finger_scroll(device),
        }
    }
}

/// A libinput device group: two present devices have the same id exactly when
/// libinput groups them (a tablet with its pad).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupId(pub(super) u64);

/// What the tablets need to know of a tablet or pad beyond its
/// [`DeviceInfo`], read once when it arrives.
#[derive(Debug, Clone, PartialEq)]
pub struct TabletInfo {
    pub group: GroupId,
    /// Set for a device with the tablet tool capability.
    pub tablet: Option<TabletDescriptor>,
    /// Set for a device with the tablet pad capability.
    pub pad: Option<TabletPadDescriptor>,
    /// Whether it takes a calibration matrix, and libinput's default one.
    pub calibration: bool,
    pub default_calibration: Option<[f32; 6]>,
    /// Whether it takes left-handed.
    pub left_handed: bool,
}

impl TabletInfo {
    pub fn of(device: &Device, group: GroupId) -> Self {
        let has = |capability| device.has_capability(capability);
        Self {
            group,
            tablet: has(DeviceCapability::TabletTool).then(|| TabletDescriptor::from(device)),
            pad: has(DeviceCapability::TabletPad).then(|| pad_descriptor(device)),
            calibration: device.config_calibration_has_matrix(),
            default_calibration: device.config_calibration_default_matrix(),
            left_handed: device.config_left_handed_is_available(),
        }
    }
}

fn pad_descriptor(device: &Device) -> TabletPadDescriptor {
    let buttons = device.tablet_pad_number_of_buttons().max(0) as u32;
    let rings = device.tablet_pad_number_of_rings().max(0) as u32;
    let strips = device.tablet_pad_number_of_strips().max(0) as u32;
    let groups = (0..device.tablet_pad_number_of_mode_groups().max(0) as u32)
        .filter_map(|index| device.tablet_pad_mode_group(index))
        .map(|group| TabletPadGroupDescriptor {
            buttons: (0..buttons).filter(|b| group.has_button(*b)).collect(),
            mode_switch_buttons: (0..buttons)
                .filter(|b| group.has_button(*b) && group.button_is_toggle(*b))
                .collect(),
            rings: (0..rings).filter(|r| group.has_ring(*r)).collect(),
            strips: (0..strips).filter(|s| group.has_strip(*s)).collect(),
            modes: group.number_of_modes(),
        })
        .collect();
    TabletPadDescriptor {
        name: device.name().to_owned(),
        syspath: smithay::backend::input::Device::syspath(device),
        buttons,
        groups,
    }
}

/// One tool from its proximity in to its proximity out. Never reused within
/// a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolId(pub(super) u64);

/// A tool's id for commands, and what libinput can configure of it, read
/// once as it comes into proximity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolConfig {
    pub id: ToolId,
    /// Whether it has a firmware eraser button libinput can turn into a
    /// button; `None` when this libinput has no such calls.
    pub eraser_button: Option<bool>,
    /// Whether this libinput has the pressure range calls.
    pub pressure_range: bool,
}

impl ToolConfig {
    pub fn of(id: ToolId, tool: &TabletTool) -> Self {
        Self {
            id,
            eraser_button: libinput::has_eraser_button(tool),
            pressure_range: libinput::has_pressure_range_config(),
        }
    }
}

/// A change to one device or tool, for the [`DeviceTable`] to carry out.
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceCommand {
    /// Apply GNOME's settings, already resolved for the device.
    Configure {
        id: DeviceId,
        policy: LibinputPolicy,
    },
    /// Light exactly these lock LEDs.
    SetLeds { id: DeviceId, leds: LedMask },
    /// Set what is given on a tablet or pad.
    ConfigureTablet {
        id: DeviceId,
        calibration: Option<[f32; 6]>,
        left_handed: Option<bool>,
    },
    /// Set a tool's pressure range and, if given, its eraser button.
    ConfigureTool {
        id: ToolId,
        pressure_range: [f64; 2],
        eraser_button: Option<EraserButtonMode>,
    },
}

/// What a [`DeviceCommand`] does to a device (a libinput device on
/// hardware; a fake in tests).
pub trait CommandTarget {
    fn configure(&mut self, policy: &LibinputPolicy);
    fn set_leds(&mut self, leds: LedMask);
    fn set_calibration(&mut self, matrix: [f32; 6]);
    fn set_left_handed(&mut self, left_handed: bool);
}

/// What a [`DeviceCommand`] does to a tablet tool.
pub trait ToolTarget {
    fn set_pressure_range(&mut self, range: [f64; 2]);
    fn set_eraser_button(&mut self, mode: EraserButtonMode);
}

/// Whether libinput has two devices in one device group.
pub trait Grouped {
    fn same_group(&self, other: &Self) -> bool;
}

impl CommandTarget for Device {
    fn configure(&mut self, policy: &LibinputPolicy) {
        libinput::apply(policy, self);
    }

    /// `libinput_device_led_update`.
    fn set_leds(&mut self, leds: LedMask) {
        self.led_update(Led::from_bits_truncate(u32::from(leds.bits())));
    }

    fn set_calibration(&mut self, matrix: [f32; 6]) {
        let _ = self.config_calibration_set_matrix(matrix);
    }

    fn set_left_handed(&mut self, left_handed: bool) {
        let _ = self.config_left_handed_set(left_handed);
    }
}

impl ToolTarget for TabletTool {
    fn set_pressure_range(&mut self, range: [f64; 2]) {
        libinput::set_pressure_range(self, range);
    }

    fn set_eraser_button(&mut self, mode: EraserButtonMode) {
        libinput::set_eraser_button(self, mode);
    }
}

impl Grouped for Device {
    fn same_group(&self, other: &Self) -> bool {
        self.device_group() == other.device_group()
    }
}

/// The devices present and the tools in proximity, by id.
#[derive(Debug)]
pub struct DeviceTable<D, T = TabletTool> {
    /// The next id of each kind.
    next_device: u64,
    next_group: u64,
    next_tool: u64,
    known: Vec<Known<D>>,
    /// The tool in proximity of each tablet.
    tools: Vec<(ToolId, DeviceId, T)>,
}

#[derive(Debug)]
struct Known<D> {
    id: DeviceId,
    device: D,
    /// Assigned to tablets and pads only.
    group: Option<GroupId>,
}

/// The table as the input source and whatever carries out the commands share
/// it on one thread. On the main loop the source calls the backend for every
/// event and the backend answers with commands, so nothing may hold a borrow
/// while an event callback runs.
pub type SharedDeviceTable = Rc<RefCell<DeviceTable<Device>>>;

impl<D, T> Default for DeviceTable<D, T> {
    fn default() -> Self {
        Self {
            next_device: 0,
            next_group: 0,
            next_tool: 0,
            known: Vec::new(),
            tools: Vec::new(),
        }
    }
}

impl<D, T> DeviceTable<D, T> {
    pub fn get(&self, id: DeviceId) -> Option<&D> {
        self.known
            .iter()
            .find(|known| known.id == id)
            .map(|known| &known.device)
    }

    /// Every device present.
    pub(super) fn iter(&self) -> impl Iterator<Item = (DeviceId, &D)> {
        self.known.iter().map(|known| (known.id, &known.device))
    }

    /// Drop a device that left, with the tool in its proximity.
    pub(super) fn forget(&mut self, id: DeviceId) {
        self.known.retain(|known| known.id != id);
        self.forget_tool(id);
    }

    /// `tool` came into proximity of `tablet`, in place of any other.
    pub(super) fn tool_in(&mut self, tablet: DeviceId, tool: T) -> ToolId {
        self.forget_tool(tablet);
        let id = ToolId(self.next_tool);
        self.next_tool += 1;
        self.tools.push((id, tablet, tool));
        id
    }

    /// Drop the tool that left the proximity of `tablet`.
    pub(super) fn forget_tool(&mut self, tablet: DeviceId) {
        self.tools.retain(|(_, on, _)| *on != tablet);
    }
}

impl<D: PartialEq + Clone, T> DeviceTable<D, T> {
    /// The id of `device`, assigned on first sight.
    pub(super) fn id(&mut self, device: &D) -> DeviceId {
        if let Some(known) = self.known.iter().find(|known| known.device == *device) {
            return known.id;
        }
        let id = DeviceId(self.next_device);
        self.next_device += 1;
        self.known.push(Known {
            id,
            device: device.clone(),
            group: None,
        });
        id
    }
}

impl<D: PartialEq + Clone + Grouped, T> DeviceTable<D, T> {
    /// The id of a tablet's or pad's device group: that of a present one in
    /// the same group, else a new one.
    pub(super) fn group(&mut self, device: &D) -> GroupId {
        let id = self.id(device);
        let found = self
            .known
            .iter()
            .filter(|known| known.device.same_group(device))
            .find_map(|known| known.group);
        let group = found.unwrap_or_else(|| {
            let group = GroupId(self.next_group);
            self.next_group += 1;
            group
        });
        if let Some(known) = self.known.iter_mut().find(|known| known.id == id) {
            known.group = Some(group);
        }
        group
    }
}

impl<D: CommandTarget, T: ToolTarget> DeviceTable<D, T> {
    fn device_mut(&mut self, id: DeviceId) -> Option<&mut D> {
        self.known
            .iter_mut()
            .find(|known| known.id == id)
            .map(|known| &mut known.device)
    }

    /// Carry out `commands` in order. One for a device or tool that is not
    /// here (any more) is ignored.
    pub fn execute(&mut self, commands: impl IntoIterator<Item = DeviceCommand>) {
        for command in commands {
            match command {
                DeviceCommand::Configure { id, policy } => {
                    if let Some(device) = self.device_mut(id) {
                        device.configure(&policy);
                    }
                }
                DeviceCommand::SetLeds { id, leds } => {
                    if let Some(device) = self.device_mut(id) {
                        device.set_leds(leds);
                    }
                }
                DeviceCommand::ConfigureTablet {
                    id,
                    calibration,
                    left_handed,
                } => {
                    if let Some(device) = self.device_mut(id) {
                        if let Some(matrix) = calibration {
                            device.set_calibration(matrix);
                        }
                        if let Some(left_handed) = left_handed {
                            device.set_left_handed(left_handed);
                        }
                    }
                }
                DeviceCommand::ConfigureTool {
                    id,
                    pressure_range,
                    eraser_button,
                } => {
                    if let Some((_, _, tool)) = self.tools.iter_mut().find(|(t, ..)| *t == id) {
                        tool.set_pressure_range(pressure_range);
                        if let Some(mode) = eraser_button {
                            tool.set_eraser_button(mode);
                        }
                    }
                }
            }
        }
    }
}

/// The devices on the seat in order of arrival, and the commands that keep
/// their settings and lock LEDs current.
#[derive(Debug, Default)]
pub struct SeatDevices {
    present: Vec<(DeviceId, DeviceInfo)>,
    /// Caps/Num/Scroll Lock LEDs on every keyboard, from the seat's XKB
    /// state (Mutter's `meta_seat_impl_sync_leds_in_impl`).
    leds: KeyboardLeds,
}

impl SeatDevices {
    pub fn ids(&self) -> impl Iterator<Item = DeviceId> + '_ {
        self.present.iter().map(|(id, _)| *id)
    }

    /// Whether any device present is one that `matches`.
    pub fn any(&self, matches: impl Fn(&DeviceInfo) -> bool) -> bool {
        self.present.iter().any(|(_, info)| matches(info))
    }

    /// Whether any present touchpad scrolls with two fingers (Mutter's
    /// `two_finger_devices`), which makes edge scrolling yield.
    fn two_finger_available(&self) -> bool {
        self.any(|info| info.two_finger_scroll)
    }

    /// A device arrived. A keyboard relights the seat's lock LEDs at once,
    /// on every keyboard: on hotplug (the kernel's console handler has just
    /// reset them all) and when libinput re-adds every device after a VT
    /// switch back. Then the device takes its settings; Mutter counts a
    /// two-finger touchpad before applying them.
    #[must_use]
    pub fn added(
        &mut self,
        id: DeviceId,
        info: DeviceInfo,
        settings: &InputSettings,
    ) -> Vec<DeviceCommand> {
        let caps = info.caps;
        self.present.push((id, info));
        let mut targets = self.led_targets();
        self.leds.device_added(&mut targets);
        let mut commands = led_commands(targets);
        commands.push(DeviceCommand::Configure {
            id,
            policy: libinput_policy(settings, caps, self.two_finger_available()),
        });
        commands
    }

    /// A device left. Mutter reapplies every setting once the last touchpad
    /// that scrolls with two fingers leaves (edge scrolling may return).
    #[must_use]
    pub fn removed(&mut self, id: DeviceId, settings: &InputSettings) -> Vec<DeviceCommand> {
        let had_two_finger = self.two_finger_available();
        self.present.retain(|(present, _)| *present != id);
        if had_two_finger && !self.two_finger_available() {
            self.configure(settings)
        } else {
            Vec::new()
        }
    }

    /// GNOME's settings for every device.
    #[must_use]
    pub fn configure(&self, settings: &InputSettings) -> Vec<DeviceCommand> {
        let two_finger = self.two_finger_available();
        self.present
            .iter()
            .map(|(id, info)| DeviceCommand::Configure {
                id: *id,
                policy: libinput_policy(settings, info.caps, two_finger),
            })
            .collect()
    }

    /// The seat keyboard's LED state now, for every keyboard when it
    /// changed.
    #[must_use]
    pub fn sync_leds(&mut self, state: Option<LedState>) -> Vec<DeviceCommand> {
        let mut targets = self.led_targets();
        self.leds.update(state, &mut targets);
        led_commands(targets)
    }

    fn led_targets(&self) -> Vec<LedTarget> {
        self.present
            .iter()
            .map(|(id, info)| LedTarget {
                id: *id,
                keyboard: info.keyboard,
                leds: None,
            })
            .collect()
    }
}

/// Takes what [`KeyboardLeds`] lights on a device, to send as a command.
struct LedTarget {
    id: DeviceId,
    keyboard: bool,
    leds: Option<LedMask>,
}

impl LedDevice for LedTarget {
    fn is_keyboard(&self) -> bool {
        self.keyboard
    }

    fn set_leds(&mut self, leds: LedMask) {
        self.leds = Some(leds);
    }
}

fn led_commands(targets: Vec<LedTarget>) -> Vec<DeviceCommand> {
    targets
        .into_iter()
        .filter_map(|LedTarget { id, leds, .. }| {
            leds.map(|leds| DeviceCommand::SetLeds { id, leds })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::libinput::ScrollPolicy;
    use super::*;

    /// A device handle: clones share the writes, as libinput's do.
    #[derive(Debug, Clone)]
    struct Fake {
        name: &'static str,
        writes: Rc<RefCell<Vec<Write>>>,
    }

    #[derive(Debug, Clone, PartialEq)]
    enum Write {
        Policy(LibinputPolicy),
        Leds(LedMask),
        Calibration([f32; 6]),
        LeftHanded(bool),
        PressureRange([f64; 2]),
        EraserButton(EraserButtonMode),
    }

    impl Fake {
        fn new(name: &'static str) -> Self {
            Self {
                name,
                writes: Rc::default(),
            }
        }

        fn take(&self) -> Vec<Write> {
            self.writes.take()
        }
    }

    impl PartialEq for Fake {
        fn eq(&self, other: &Self) -> bool {
            self.name == other.name
        }
    }

    impl CommandTarget for Fake {
        fn configure(&mut self, policy: &LibinputPolicy) {
            self.writes.borrow_mut().push(Write::Policy(policy.clone()));
        }

        fn set_leds(&mut self, leds: LedMask) {
            self.writes.borrow_mut().push(Write::Leds(leds));
        }

        fn set_calibration(&mut self, matrix: [f32; 6]) {
            self.writes.borrow_mut().push(Write::Calibration(matrix));
        }

        fn set_left_handed(&mut self, left_handed: bool) {
            self.writes
                .borrow_mut()
                .push(Write::LeftHanded(left_handed));
        }
    }

    impl ToolTarget for Fake {
        fn set_pressure_range(&mut self, range: [f64; 2]) {
            self.writes.borrow_mut().push(Write::PressureRange(range));
        }

        fn set_eraser_button(&mut self, mode: EraserButtonMode) {
            self.writes.borrow_mut().push(Write::EraserButton(mode));
        }
    }

    type FakeTable = DeviceTable<Fake, Fake>;

    /// Grouped by the name up to the first space.
    impl Grouped for &str {
        fn same_group(&self, other: &Self) -> bool {
            self.split(' ').next() == other.split(' ').next()
        }
    }

    /// The table and the main loop's list, joined as the backend joins them.
    #[derive(Default)]
    struct Seat {
        table: FakeTable,
        devices: SeatDevices,
        settings: InputSettings,
    }

    impl Seat {
        fn add(&mut self, fake: &Fake, info: DeviceInfo) -> DeviceId {
            let id = self.table.id(fake);
            self.table
                .execute(self.devices.added(id, info, &self.settings));
            id
        }

        fn remove(&mut self, id: DeviceId) {
            self.table.execute(self.devices.removed(id, &self.settings));
            self.table.forget(id);
        }

        fn caps_lock(&mut self) {
            self.table.execute(self.devices.sync_leds(Some(LedState {
                caps: Some(true),
                ..LedState::default()
            })));
        }
    }

    fn keyboard() -> DeviceInfo {
        DeviceInfo {
            keyboard: true,
            ..DeviceInfo::default()
        }
    }

    fn mouse() -> DeviceInfo {
        DeviceInfo {
            pointer: true,
            caps: DeviceCaps {
                pointer: true,
                ..DeviceCaps::default()
            },
            ..DeviceInfo::default()
        }
    }

    fn touchpad(two_finger_scroll: bool) -> DeviceInfo {
        DeviceInfo {
            caps: DeviceCaps {
                pointer: true,
                touchpad: true,
                ..DeviceCaps::default()
            },
            two_finger_scroll,
            ..mouse()
        }
    }

    /// What each settings write said of two-finger scrolling being there.
    fn two_finger_writes(fake: &Fake) -> Vec<bool> {
        fake.take()
            .into_iter()
            .map(|write| match write {
                Write::Policy(LibinputPolicy {
                    scroll:
                        Some(ScrollPolicy::Touchpad {
                            two_finger_available,
                            ..
                        }),
                    ..
                }) => two_finger_available,
                other => panic!("not a touchpad's settings: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn device_ids_are_stable_and_never_reused() {
        let mut table: DeviceTable<&str> = DeviceTable::default();
        let mouse = table.id(&"mouse");
        let keyboard = table.id(&"keyboard");
        assert_ne!(mouse, keyboard);
        assert_eq!(table.id(&"mouse"), mouse);
        assert_eq!(table.get(mouse), Some(&"mouse"));
        table.forget(mouse);
        assert_eq!(table.get(mouse), None);
        assert_eq!(table.id(&"keyboard"), keyboard);
        // The same handle again is a new device.
        let back = table.id(&"mouse");
        assert!(back != mouse && back != keyboard);
    }

    #[test]
    fn a_command_for_an_unknown_or_removed_device_does_nothing() {
        let (gone, stays) = (Fake::new("gone"), Fake::new("stays"));
        let mut table = FakeTable::default();
        let (gone_id, stays_id) = (table.id(&gone), table.id(&stays));
        table.forget(gone_id);
        let settings = InputSettings::default();
        let policy = libinput_policy(&settings, DeviceCaps::default(), false);
        let commands = |id| {
            [
                DeviceCommand::Configure {
                    id,
                    policy: policy.clone(),
                },
                DeviceCommand::SetLeds {
                    id,
                    leds: LedMask::CAPS_LOCK,
                },
            ]
        };
        table.execute(commands(gone_id));
        table.execute(commands(DeviceId(99)));
        assert_eq!(gone.take(), []);
        assert_eq!(stays.take(), []);
        // The device that is there takes its own, in order.
        table.execute(commands(stays_id));
        assert_eq!(
            stays.take(),
            [Write::Policy(policy), Write::Leds(LedMask::CAPS_LOCK)]
        );
    }

    #[test]
    fn devices_share_a_group_id_exactly_when_libinput_groups_them() {
        let mut table: DeviceTable<&str> = DeviceTable::default();
        let pen = table.group(&"cintiq pen");
        assert_eq!(table.group(&"cintiq pen"), pen, "stable");
        let other = table.group(&"intuos pen");
        assert_ne!(other, pen);
        assert_eq!(table.group(&"cintiq pad"), pen);
        // The group lives on in the pad while the pen is away.
        let pen_id = table.id(&"cintiq pen");
        table.forget(pen_id);
        assert_eq!(table.group(&"cintiq pen"), pen);
        // Once every member has left, the group is a new one.
        for device in ["cintiq pen", "cintiq pad"] {
            let id = table.id(&device);
            table.forget(id);
        }
        let back = table.group(&"cintiq pad");
        assert!(back != pen && back != other);
    }

    #[test]
    fn tablet_and_tool_commands_reach_only_what_is_there() {
        let (tablet, pen, eraser) = (Fake::new("tablet"), Fake::new("pen"), Fake::new("eraser"));
        let mut table = FakeTable::default();
        let tablet_id = table.id(&tablet);
        let configure_tool = |id| DeviceCommand::ConfigureTool {
            id,
            pressure_range: [0.25, 1.0],
            eraser_button: Some(EraserButtonMode::Button),
        };
        let tool_writes = [
            Write::PressureRange([0.25, 1.0]),
            Write::EraserButton(EraserButtonMode::Button),
        ];
        let matrix = [2.0, 0.0, -0.5, 0.0, 1.0, 0.0];
        let configure_tablet = |calibration, left_handed| DeviceCommand::ConfigureTablet {
            id: tablet_id,
            calibration,
            left_handed,
        };

        table.execute([
            configure_tablet(Some(matrix), Some(true)),
            configure_tablet(None, None),
        ]);
        assert_eq!(
            tablet.take(),
            [Write::Calibration(matrix), Write::LeftHanded(true)]
        );
        let pen_id = table.tool_in(tablet_id, pen.clone());
        table.execute([configure_tool(pen_id)]);
        assert_eq!(pen.take(), tool_writes);

        // Out of proximity: the pen's id is dead, also once the pen is back.
        table.forget_tool(tablet_id);
        let eraser_id = table.tool_in(tablet_id, eraser.clone());
        table.execute([configure_tool(pen_id)]);
        assert_eq!((pen.take(), eraser.take()), (vec![], vec![]));
        table.forget_tool(tablet_id);
        let back = table.tool_in(tablet_id, pen.clone());
        assert!(back != pen_id && back != eraser_id);

        // A removed tablet takes its tool with it.
        table.forget(tablet_id);
        table.execute([configure_tool(back), configure_tablet(None, Some(false))]);
        assert_eq!((pen.take(), tablet.take()), (vec![], vec![]));
    }

    #[test]
    fn a_new_keyboard_relights_every_keyboard_and_another_device_none() {
        let fakes = ["first", "second", "mouse"].map(Fake::new);
        let [first, second, pointer] = &fakes;
        let leds = |fake: &Fake| {
            fake.take()
                .into_iter()
                .filter(|write| matches!(write, Write::Leds(_)))
                .count()
        };
        let mut seat = Seat::default();
        seat.add(first, keyboard());
        assert_eq!(leds(first), 0, "the seat has not reported yet");
        seat.caps_lock();
        assert_eq!(first.take(), [Write::Leds(LedMask::CAPS_LOCK)]);
        seat.caps_lock();
        assert_eq!(leds(first), 0, "unchanged");

        seat.add(second, keyboard());
        assert_eq!(first.take(), [Write::Leds(LedMask::CAPS_LOCK)]);
        // The newcomer's LEDs come before its settings.
        assert!(matches!(
            second.take()[..],
            [Write::Leds(LedMask::CAPS_LOCK), Write::Policy(_)]
        ));

        seat.add(pointer, mouse());
        assert_eq!(fakes.each_ref().map(leds), [0, 0, 0]);
    }

    #[test]
    fn a_two_finger_touchpad_counts_for_its_own_settings() {
        let (edge, two) = (Fake::new("edge"), Fake::new("two"));
        let mut seat = Seat::default();
        seat.add(&edge, touchpad(false));
        assert_eq!(two_finger_writes(&edge), [false]);
        seat.add(&two, touchpad(true));
        assert_eq!(two_finger_writes(&two), [true]);
        // Only the newcomer is configured.
        assert_eq!(edge.take(), []);
    }

    #[test]
    fn the_last_two_finger_touchpad_leaving_reconfigures_the_rest() {
        let fakes = ["edge", "mouse", "one", "two"].map(Fake::new);
        let [edge, pointer, one, two] = &fakes;
        let mut seat = Seat::default();
        seat.add(edge, touchpad(false));
        let mouse_id = seat.add(pointer, mouse());
        let one_id = seat.add(one, touchpad(true));
        let two_id = seat.add(two, touchpad(true));
        for fake in &fakes {
            fake.take();
        }

        // One is left: nothing changes.
        seat.remove(one_id);
        assert!(fakes.iter().all(|fake| fake.take().is_empty()));
        seat.remove(two_id);
        assert_eq!(two_finger_writes(edge), [false]);
        assert_eq!(pointer.take().len(), 1);
        assert_eq!(two.take(), [], "a device that left takes no settings");
        // A device that did not count changes nothing.
        seat.remove(mouse_id);
        assert!(fakes.iter().all(|fake| fake.take().is_empty()));
    }
}
