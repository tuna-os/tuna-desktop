//! The seat's libinput devices as the DRM backend's main loop knows them
//! (#1931, ADR 0015 slice (b1)).
//!
//! libinput's devices must not cross threads. The [`DeviceTable`] is what
//! holds them, beside the input source, and an input thread will take it
//! over. The main loop knows a device by its [`DeviceId`] and the
//! [`DeviceInfo`] read when it arrived ([`SeatDevices`]), and changes it by
//! a [`DeviceCommand`] that the table carries out. Both of those are owned,
//! `Send` data.
//!
//! For now everything runs on the main loop and shares the table through a
//! [`SharedDeviceTable`]. The tablets (`drm/tablet.rs`) still hold their own
//! handles.

use std::cell::RefCell;
use std::rc::Rc;

use smithay::input::keyboard::LedState;
use smithay::reexports::input::event::switch::Switch;
use smithay::reexports::input::{Device, DeviceCapability, Led};
use tuna_shell_control::InputSettings;

use super::input_event::DeviceId;
use super::libinput::{self, libinput_policy, DeviceCaps, LibinputPolicy};
use crate::keyboard_leds::{KeyboardLeds, LedDevice, LedMask};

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

/// A change to one device, for the [`DeviceTable`] to carry out.
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceCommand {
    /// Apply GNOME's settings, already resolved for the device.
    Configure {
        id: DeviceId,
        policy: LibinputPolicy,
    },
    /// Light exactly these lock LEDs.
    SetLeds { id: DeviceId, leds: LedMask },
}

/// What a [`DeviceCommand`] does to a device (a libinput device on
/// hardware; a fake in tests).
pub trait CommandTarget {
    fn configure(&mut self, policy: &LibinputPolicy);
    fn set_leds(&mut self, leds: LedMask);
}

impl CommandTarget for Device {
    fn configure(&mut self, policy: &LibinputPolicy) {
        libinput::apply(policy, self);
    }

    /// `libinput_device_led_update`.
    fn set_leds(&mut self, leds: LedMask) {
        self.led_update(Led::from_bits_truncate(u32::from(leds.bits())));
    }
}

/// The devices present, by id.
#[derive(Debug)]
pub struct DeviceTable<D> {
    next: u64,
    known: Vec<(DeviceId, D)>,
}

/// The table as the input source and the backend share it. The source calls
/// the backend for every event and the backend answers with commands, so
/// nothing may hold a borrow while an event callback runs.
pub type SharedDeviceTable = Rc<RefCell<DeviceTable<Device>>>;

impl<D> Default for DeviceTable<D> {
    fn default() -> Self {
        Self {
            next: 0,
            known: Vec::new(),
        }
    }
}

impl<D> DeviceTable<D> {
    pub fn get(&self, id: DeviceId) -> Option<&D> {
        self.known
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, device)| device)
    }

    pub(super) fn forget(&mut self, id: DeviceId) {
        self.known.retain(|(known, _)| *known != id);
    }
}

impl<D: PartialEq + Clone> DeviceTable<D> {
    /// The id of `device`, assigned on first sight.
    pub(super) fn id(&mut self, device: &D) -> DeviceId {
        if let Some((id, _)) = self.known.iter().find(|(_, known)| known == device) {
            return *id;
        }
        let id = DeviceId(self.next);
        self.next += 1;
        self.known.push((id, device.clone()));
        id
    }
}

impl<D: CommandTarget> DeviceTable<D> {
    /// Carry out `commands` in order. One for a device that is not here
    /// (any more) is ignored.
    pub fn execute(&mut self, commands: impl IntoIterator<Item = DeviceCommand>) {
        for command in commands {
            let (DeviceCommand::Configure { id, .. } | DeviceCommand::SetLeds { id, .. }) = command;
            let Some((_, device)) = self.known.iter_mut().find(|(known, _)| *known == id) else {
                continue;
            };
            match command {
                DeviceCommand::Configure { policy, .. } => device.configure(&policy),
                DeviceCommand::SetLeds { leds, .. } => device.set_leds(leds),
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
    }

    /// The table and the main loop's list, joined as the backend joins them.
    #[derive(Default)]
    struct Seat {
        table: DeviceTable<Fake>,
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
        let mut table = DeviceTable::default();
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
        let mut table = DeviceTable::default();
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
