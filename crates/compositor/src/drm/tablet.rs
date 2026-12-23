//! libinput tablets on the hardware session (P-IN-05, #344).
//!
//! Mutter 51's native backend, `src/backends/native/meta-seat-impl.c`
//! (`process_device_event`, `process_tablet_axis`,
//! `input_device_update_tool`): tools come into proximity on a tablet,
//! their position is the tablet's normalized position mapped onto the
//! desktop (absolute) or their motion added to the last position
//! (relative, and always for mouse and lens tools), axes are sent before
//! a tip goes down and after it comes up, and pressure passes the tool's
//! curve. GNOME's per-device settings apply as each device and tool
//! appears, and again on every settings change
//! (`meta-input-settings.c` `apply_mappable_device_settings`,
//! `apply_stylus_settings`).
//!
//! Nothing here holds a libinput handle (#1931, ADR 0015): devices and tools
//! arrive as owned data, and their settings leave as [`DeviceCommand`]s
//! ([`Tablets::take_commands`]) for the device table (`drm/devices.rs`).
//!
//! The pressure range needs libinput 1.26 and the eraser button 1.29.
//! Mutter 51 requires libinput 1.31, so on GNOME's own systems both exist;
//! an older libinput leaves those two settings unapplied and this says so
//! once per tool.
//!
//! Stylus and pad buttons, rings and strips that settings give an action
//! are taken here as Mutter's tablet action mappers take them
//! (`meta-tool-action-mapper.c`, `meta-pad-action-mapper.c`,
//! `meta-tablet-action-mapper.c`; policy in `crate::tablet_actions`), and
//! while the pad OSD is shown pad events are its, not a client's
//! (`events.c`'s `current_pad_osd`).

use std::collections::BTreeSet;

use smithay::backend::input::{TabletToolDescriptor, TabletToolType};
use smithay::utils::{Logical, Point, Rectangle};
use smithay::wayland::tablet_manager::{TabletDescriptor, TabletPadDescriptor};
use tuna_shell_control::{
    PadOsd, PadOsdButton, PadOsdEvent, PadOsdLabels, PadOsdPad, PadOsdTarget,
};

use super::devices::{DeviceCommand, DeviceInfo, GroupId, TabletInfo, ToolConfig};
use super::input_event::{
    DeviceId, PadRecord, PadRecordEvent, RawToolAxes, ToolRecord, ToolRecordEvent, ToolSample,
};
use super::libwacom::{Libwacom, WacomInfo};
use crate::input_mapper::{stage_size, InputIdentity, Monitor};
use crate::tablet::{
    map_tool_button, stylus_pressure, stylus_settings_path, tablet_settings_path, ButtonAction,
    DeviceMapping, Mapping, PressureCurve, StylusSettings, TabletEvent, TabletSettings, ToolAxes,
    ToolButton, BTN_STYLUS3,
};
use crate::tablet_actions::{
    cycle_monitor, feature_directions, feature_label, group_switch_osd, mode_switch_label,
    pad_button_label, pad_button_outcome, pad_button_settings_path, pad_feature_settings_path,
    DirectionTracker, PadButtonOutcome, PadDirection, PadFeature,
};
use crate::tablet_settings::{Kind, Snapshot};

/// `meta_display_show_osd`'s icon for tablets and pads.
const TABLET_OSD_ICON: &str = "input-tablet-symbolic";

/// The tool in proximity of one tablet.
struct CurrentTool {
    /// Its id for commands, and what libinput can configure of it.
    config: ToolConfig,
    desc: TabletToolDescriptor,
    path: String,
    eraser: bool,
    mouse_or_lens: bool,
    curve: PressureCurve,
    applied: Option<StylusSettings>,
    /// The libinput config this tool's libinput lacked, reported once.
    unsupported_reported: bool,
}

struct TabletDevice {
    id: DeviceId,
    group: GroupId,
    desc: TabletDescriptor,
    /// Whether libinput takes a calibration matrix for it, and its default.
    calibration: bool,
    default_calibration: Option<[f32; 6]>,
    /// Whether libinput takes left-handed for it.
    can_left_handed: bool,
    identity: InputIdentity,
    vendor: u32,
    product: u32,
    path: String,
    mapping: DeviceMapping,
    mapped_to: Option<String>,
    applied: Option<TabletSettings>,
    tool: Option<CurrentTool>,
    /// Last position, where relative motion continues from.
    pos: Point<f64, Logical>,
    wacom: Option<WacomInfo>,
}

struct PadDevice {
    /// The id its events name it by.
    source: DeviceId,
    group: GroupId,
    /// Whether libinput takes left-handed for it.
    can_left_handed: bool,
    desc: TabletPadDescriptor,
    /// Stable id the shell's pad OSD names it by.
    id: u32,
    vendor: u32,
    product: u32,
    devnode: String,
    wacom: Option<WacomInfo>,
    /// `PadMappingInfo::group_modes`: each group's mode as the action
    /// mapper last saw it switch.
    group_modes: Vec<u32>,
}

impl PadDevice {
    /// Left-handed turns pads too (`update_tablet_left_handed`), once their
    /// settings have been read.
    fn left_handed_command(&self, settings: &Snapshot) -> Option<DeviceCommand> {
        let settings = settings
            .tablets
            .get(&tablet_settings_path(self.vendor, self.product))?;
        self.can_left_handed
            .then_some(DeviceCommand::ConfigureTablet {
                id: self.source,
                calibration: None,
                left_handed: Some(settings.left_handed),
            })
    }

    /// `clutter_input_device_get_mode_switch_button_group`.
    fn mode_switch_group(&self, button: u32) -> Option<usize> {
        self.desc
            .groups
            .iter()
            .position(|group| group.mode_switch_buttons.contains(&button))
    }

    /// libwacom's name, else the device's (`pretty_name` fallbacks).
    fn pretty_name(&self) -> &str {
        self.wacom
            .as_ref()
            .map_or(self.desc.name.as_str(), |w| w.name.as_str())
    }

    fn button_settings_path(&self, button: u32) -> String {
        pad_button_settings_path(self.vendor, self.product, button)
    }

    /// Every feature path a mode of its group may read.
    fn feature_paths(&self) -> Vec<String> {
        let mut paths = Vec::new();
        for group in &self.desc.groups {
            for (feature, numbers) in [
                (PadFeature::Ring, &group.rings),
                (PadFeature::Strip, &group.strips),
            ] {
                for number in numbers {
                    for mode in 0..group.modes.max(1) {
                        for direction in feature_directions(feature) {
                            paths.push(pad_feature_settings_path(
                                self.vendor,
                                self.product,
                                feature,
                                *number,
                                direction,
                                mode,
                            ));
                        }
                    }
                }
            }
        }
        paths
    }

    /// `get_current_pad_mode`: features are assumed spread evenly over
    /// the groups.
    fn feature_mode(&self, number: u32) -> u32 {
        let groups = self.group_modes.len();
        if groups == 0 {
            return 0;
        }
        self.group_modes[number as usize % groups]
    }
}

/// Every connected tablet and pad on the hardware seat.
#[derive(Default)]
pub struct Tablets {
    tablets: Vec<TabletDevice>,
    pads: Vec<PadDevice>,
    settings: Snapshot,
    monitors: Vec<Monitor>,
    events: Vec<TabletEvent>,
    /// Settings for the device table to apply, in order.
    commands: Vec<DeviceCommand>,
    next_pad: u32,
    /// The pad action mapper's `last_pad_action_info`.
    directions: DirectionTracker,
    /// The pad whose OSD the shell shows (`display->current_pad_osd`).
    osd: Option<u32>,
    /// libwacom, opened on the first tablet device (`None` inside: absent).
    libwacom: Option<Option<Libwacom>>,
}

/// The evdev node libwacom and GNOME Settings name a device by.
fn devnode(info: &DeviceInfo) -> String {
    format!("/dev/input/{}", info.sysname)
}

impl CurrentTool {
    /// `apply_stylus_settings`: the pressure curve and range for the
    /// tool's kind, and its eraser button. Returns what libinput is to
    /// apply, if anything changed.
    #[must_use]
    fn apply(&mut self, settings: &StylusSettings, device_name: &str) -> Option<DeviceCommand> {
        if self.applied.as_ref() == Some(settings) {
            return None;
        }
        let mut command = None;
        if let Some((curve, range)) = stylus_pressure(settings, self.eraser) {
            self.curve = PressureCurve::new(curve);
            command = Some(DeviceCommand::ConfigureTool {
                id: self.config.id,
                pressure_range: range,
                eraser_button: (self.config.eraser_button == Some(true))
                    .then_some(settings.eraser_button_mode),
            });
            let no_range = !self.config.pressure_range;
            let no_eraser = self.config.eraser_button.is_none();
            if (no_range || no_eraser) && !self.unsupported_reported {
                self.unsupported_reported = true;
                eprintln!(
                    "tuna-compositor: tablet: {device_name}: this libinput has no {}; left at the device default",
                    match (no_range, no_eraser) {
                        (true, true) => "pressure range or eraser button configuration",
                        (true, false) => "pressure range configuration",
                        _ => "eraser button configuration",
                    }
                );
            }
        }
        eprintln!(
            "tuna-compositor: tablet: {device_name} {} settings {} curve={:?} range={:?} buttons={:?}/{:?}/{:?}",
            if self.eraser { "eraser" } else { "stylus" },
            self.path,
            if self.eraser { &settings.eraser_pressure_curve } else { &settings.pressure_curve },
            if self.eraser { &settings.eraser_pressure_range } else { &settings.pressure_range },
            settings.button_action,
            settings.secondary_button_action,
            settings.tertiary_button_action,
        );
        self.applied = Some(settings.clone());
        command
    }
}

/// `translate_tablet_axes`: what the tool has, pressure through its curve.
fn tool_axes(raw: &RawToolAxes, curve: &PressureCurve) -> ToolAxes {
    ToolAxes {
        pressure: raw.pressure.map(|pressure| curve.translate(pressure)),
        distance: raw.distance,
        tilt: raw.tilt,
        rotation: raw.rotation,
        slider: raw.slider,
        wheel: raw.wheel,
    }
}

/// A position normalized over the tablet, normalized over the desktop
/// extents: scaled to them in whole pixels, as `get_x_transformed` takes
/// them (truncated, unlike `over_stage`), and back.
fn absolute_norm(norm: (f64, f64), stage: (f64, f64)) -> (f64, f64) {
    (
        norm.0 * stage.0.trunc() / stage.0,
        norm.1 * stage.1.trunc() / stage.1,
    )
}

/// `pos` moved by a tool's motion, kept on the monitors.
fn relative_position(
    pos: Point<f64, Logical>,
    delta: (f64, f64),
    monitors: &[Rectangle<i32, Logical>],
) -> Point<f64, Logical> {
    super::clamp_to_outputs((pos.x + delta.0, pos.y + delta.1).into(), monitors)
}

impl Tablets {
    /// libwacom's entry for a device node, opening libwacom once.
    fn wacom(&mut self, info: &DeviceInfo) -> Option<WacomInfo> {
        self.libwacom
            .get_or_insert_with(Libwacom::open)
            .as_ref()?
            .lookup(&devnode(info))
    }

    /// A tablet or pad arrived: it joins, and its settings apply.
    pub fn device_added(&mut self, id: DeviceId, info: &DeviceInfo, tablet: TabletInfo) {
        let TabletInfo {
            group,
            tablet,
            pad,
            calibration,
            default_calibration,
            left_handed: can_left_handed,
        } = tablet;
        let (vendor, product) = (info.vendor, info.product);
        if let Some(desc) = tablet {
            let identity = InputIdentity {
                name: info.name.clone(),
                size_mm: info.size_mm,
            };
            let mut tablet = TabletDevice {
                id,
                group,
                calibration,
                default_calibration,
                can_left_handed,
                path: tablet_settings_path(vendor, product),
                vendor,
                product,
                mapping: DeviceMapping::new(&identity, &TabletSettings::default(), &self.monitors)
                    .0,
                identity,
                mapped_to: None,
                applied: None,
                tool: None,
                pos: (0.0, 0.0).into(),
                desc: desc.clone(),
                wacom: self.wacom(info),
            };
            eprintln!(
                "tuna-compositor: tablet: added {} ({vendor:04x}:{product:04x}) size={:?} libwacom={:?}",
                tablet.identity.name, tablet.identity.size_mm, tablet.wacom
            );
            self.commands.extend(Self::apply_tablet(
                &mut tablet,
                &self.settings,
                &self.monitors,
            ));
            self.tablets.push(tablet);
            self.events.push(TabletEvent::TabletAdded(desc.clone()));
            // A pad in the same device group pairs with it now.
            for pad in self.pads.iter().filter(|pad| pad.group == group) {
                eprintln!(
                    "tuna-compositor: tablet: pad {} paired={}",
                    pad.desc.name, desc.name
                );
                self.events.push(TabletEvent::PadAdded {
                    pad: pad.desc.clone(),
                    tablet: Some(desc.clone()),
                });
            }
        }
        if let Some(desc) = pad {
            let tablet = self
                .tablets
                .iter()
                .find(|t| t.group == group)
                .map(|t| t.desc.clone());
            eprintln!(
                "tuna-compositor: tablet: pad {} buttons={} groups={} paired={}",
                desc.name,
                desc.buttons,
                desc.groups.len(),
                tablet.as_ref().map_or("none", |t| t.name.as_str())
            );
            let wacom = self.wacom(info);
            self.next_pad += 1;
            let pad = PadDevice {
                source: id,
                group,
                can_left_handed,
                desc: desc.clone(),
                id: self.next_pad,
                vendor,
                product,
                devnode: devnode(info),
                wacom,
                group_modes: vec![0; desc.groups.len()],
            };
            self.commands
                .extend(pad.left_handed_command(&self.settings));
            self.pads.push(pad);
            self.events
                .push(TabletEvent::PadAdded { pad: desc, tablet });
        }
    }

    pub fn device_removed(&mut self, id: DeviceId) {
        if let Some(index) = self.tablets.iter().position(|t| t.id == id) {
            let tablet = self.tablets.remove(index);
            if let Some(tool) = tablet.tool {
                self.events.push(TabletEvent::ProximityOut {
                    tablet: tablet.desc.clone(),
                    tool: tool.desc,
                    time: 0,
                });
            }
            eprintln!("tuna-compositor: tablet: removed {}", tablet.identity.name);
            self.events.push(TabletEvent::TabletRemoved(tablet.desc));
        }
        if let Some(index) = self.pads.iter().position(|p| p.source == id) {
            let pad = self.pads.remove(index);
            // gnome-shell's PadOsd closes when its pad is removed.
            if self.osd == Some(pad.id) {
                self.osd = None;
                self.events.push(TabletEvent::ClosePadOsd { pad: pad.id });
            }
            self.events.push(TabletEvent::PadRemoved(pad.desc));
        }
    }

    /// The settings paths the connected tablets and the tools in
    /// proximity read, and every pad action path.
    pub(crate) fn wanted(&self) -> BTreeSet<(Kind, String)> {
        let mut wanted = BTreeSet::new();
        for tablet in &self.tablets {
            wanted.insert((Kind::Tablet, tablet.path.clone()));
            if let Some(tool) = &tablet.tool {
                wanted.insert((Kind::Stylus, tool.path.clone()));
            }
        }
        for pad in &self.pads {
            wanted.insert((Kind::Tablet, tablet_settings_path(pad.vendor, pad.product)));
            for button in 0..pad.desc.buttons {
                wanted.insert((Kind::PadButton, pad.button_settings_path(button)));
            }
            for path in pad.feature_paths() {
                wanted.insert((Kind::PadButton, path));
            }
        }
        wanted
    }

    /// `apply_mappable_device_settings` for one tablet: mapping, area,
    /// keep-aspect, left-handed. Returns what libinput is to apply, if
    /// anything changed.
    #[must_use]
    fn apply_tablet(
        tablet: &mut TabletDevice,
        snapshot: &Snapshot,
        monitors: &[Monitor],
    ) -> Option<DeviceCommand> {
        let settings = snapshot
            .tablets
            .get(&tablet.path)
            .cloned()
            .unwrap_or_default();
        let (mapping, picked) = DeviceMapping::new(&tablet.identity, &settings, monitors);
        let mapped_to = picked.map(|index| monitors[index].connector.clone());
        let changed = tablet.applied.as_ref() != Some(&settings)
            || tablet.mapping != mapping
            || tablet.mapped_to != mapped_to;
        tablet.mapping = mapping;
        tablet.mapped_to = mapped_to;
        if !changed {
            return None;
        }
        let calibration = settings.area().filter(|_| tablet.calibration).map(|area| {
            // libinput reports no default matrix when it is the identity;
            // restoring the default then means the identity.
            crate::tablet::area_matrix(area)
                .or(tablet.default_calibration)
                .unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0])
        });
        let left_handed = tablet.can_left_handed.then_some(settings.left_handed);
        eprintln!(
            "tuna-compositor: tablet: {} settings {} mapping={:?} output={} keep_aspect={} area={:?} left_handed={}",
            tablet.identity.name,
            tablet.path,
            settings.mapping,
            tablet.mapped_to.as_deref().unwrap_or("desktop"),
            settings.keep_aspect,
            settings.area,
            settings.left_handed,
        );
        tablet.applied = Some(settings);
        (calibration.is_some() || left_handed.is_some()).then_some(DeviceCommand::ConfigureTablet {
            id: tablet.id,
            calibration,
            left_handed,
        })
    }

    /// A completed settings read: apply what changed.
    pub(crate) fn set_settings(&mut self, snapshot: Snapshot) {
        self.settings = snapshot;
        self.reapply();
    }

    /// The monitors changed: remap every tablet.
    pub fn set_monitors(&mut self, monitors: Vec<Monitor>) {
        if self.monitors == monitors {
            return;
        }
        self.monitors = monitors;
        self.reapply();
    }

    fn reapply(&mut self) {
        for tablet in &mut self.tablets {
            self.commands
                .extend(Self::apply_tablet(tablet, &self.settings, &self.monitors));
            if let Some(tool) = &mut tablet.tool {
                let settings = self
                    .settings
                    .styluses
                    .get(&tool.path)
                    .cloned()
                    .unwrap_or_default();
                self.commands
                    .extend(tool.apply(&settings, &tablet.identity.name));
            }
        }
        for pad in &self.pads {
            self.commands
                .extend(pad.left_handed_command(&self.settings));
        }
    }

    /// The settings to apply since the last call, in order. Take them after
    /// every call that may change a setting, a mapping or what is present.
    #[must_use]
    pub fn take_commands(&mut self) -> Vec<DeviceCommand> {
        std::mem::take(&mut self.commands)
    }

    pub fn take_events(&mut self) -> Vec<TabletEvent> {
        std::mem::take(&mut self.events)
    }

    /// Where a tool event puts the tool: mapped onto the desktop, or moved
    /// by its motion (relative mapping and mouse or lens tools).
    fn position(
        tablet: &mut TabletDevice,
        sample: &ToolSample,
        relative: bool,
        monitors: &[Monitor],
    ) -> Point<f64, Logical> {
        let stage = stage_size(monitors);
        if stage.0 <= 0.0 || stage.1 <= 0.0 {
            return tablet.pos;
        }
        let pos = if relative {
            let rects: Vec<_> = monitors.iter().map(|m| m.rect).collect();
            relative_position(tablet.pos, sample.delta, &rects)
        } else {
            tablet
                .mapping
                .translate(absolute_norm(sample.norm, stage), stage)
        };
        tablet.pos = pos;
        pos
    }

    /// One tablet tool event. A tool's settings apply as it comes into
    /// proximity.
    pub fn tool_event(&mut self, record: ToolRecord) {
        let Some(tablet) = self.tablets.iter_mut().find(|t| t.id == record.device.id) else {
            return;
        };
        let monitors = &self.monitors;
        let time = record.time;
        let mut cycle = None;
        match record.event {
            ToolRecordEvent::ProximityOut => {
                if let Some(current) = tablet.tool.take() {
                    self.events.push(TabletEvent::ProximityOut {
                        tablet: tablet.desc.clone(),
                        tool: current.desc,
                        time,
                    });
                }
            }
            ToolRecordEvent::ProximityIn {
                tool: desc,
                config,
                sample,
            } => {
                let eraser = desc.tool_type == TabletToolType::Eraser;
                let mouse_or_lens =
                    matches!(desc.tool_type, TabletToolType::Mouse | TabletToolType::Lens);
                let path =
                    stylus_settings_path(desc.hardware_serial, tablet.vendor, tablet.product);
                let mut current = CurrentTool {
                    config,
                    desc: desc.clone(),
                    path,
                    eraser,
                    mouse_or_lens,
                    curve: PressureCurve::default(),
                    applied: None,
                    unsupported_reported: false,
                };
                // Applied at once from the last read; a first tool's own
                // path reads in the background and applies when it lands.
                let settings = self
                    .settings
                    .styluses
                    .get(&current.path)
                    .cloned()
                    .unwrap_or_default();
                self.commands
                    .extend(current.apply(&settings, &tablet.identity.name));
                eprintln!(
                    "tuna-compositor: tablet: {} tool {:?} serial={:x} in proximity",
                    tablet.identity.name, desc.tool_type, desc.hardware_serial
                );
                // Relative motion continues from the tablet's last stylus
                // position, not the pointer (meta_seat_impl_lookup_stylus_state
                // via get_onscreen_coords_for_source_device).
                let relative = mouse_or_lens || tablet.mapping.mode == Mapping::Relative;
                // Mutter moves nothing on proximity (process_device_event
                // only notifies it): libinput's delta on entering is the jump
                // from where the tool left, which relative mode must drop.
                let pos = if relative {
                    tablet.pos
                } else {
                    Self::position(tablet, &sample, relative, monitors)
                };
                let axes = tool_axes(&sample.axes, &current.curve);
                tablet.tool = Some(current);
                self.events.push(TabletEvent::ProximityIn {
                    tablet: tablet.desc.clone(),
                    tool: desc,
                    pos,
                    axes,
                    time,
                });
            }
            ToolRecordEvent::Axis(sample) => {
                let Some(current) = &tablet.tool else {
                    return;
                };
                let relative = current.mouse_or_lens || tablet.mapping.mode == Mapping::Relative;
                let (desc, axes) = (
                    current.desc.clone(),
                    tool_axes(&sample.axes, &current.curve),
                );
                let pos = Self::position(tablet, &sample, relative, monitors);
                self.events.push(TabletEvent::Motion {
                    tablet: tablet.desc.clone(),
                    tool: desc,
                    pos,
                    axes,
                    time,
                });
            }
            ToolRecordEvent::Tip { down, sample } => {
                let Some(current) = &tablet.tool else {
                    return;
                };
                let relative = current.mouse_or_lens || tablet.mapping.mode == Mapping::Relative;
                let (desc, axes) = (
                    current.desc.clone(),
                    tool_axes(&sample.axes, &current.curve),
                );
                // Axes before the tip goes down, after it comes up.
                let pos = Self::position(tablet, &sample, relative, monitors);
                let motion = TabletEvent::Motion {
                    tablet: tablet.desc.clone(),
                    tool: desc.clone(),
                    pos,
                    axes,
                    time,
                };
                let tip = TabletEvent::Tip {
                    tablet: tablet.desc.clone(),
                    tool: desc,
                    down,
                    pos,
                    time,
                };
                if down {
                    self.events.extend([motion, tip]);
                } else {
                    self.events.extend([tip, motion]);
                }
            }
            ToolRecordEvent::Button { button, pressed } => {
                let Some(current) = &tablet.tool else {
                    return;
                };
                let settings = current.applied.clone().unwrap_or_default();
                let eraser_button = current
                    .config
                    .eraser_button
                    .unwrap_or(false)
                    .then_some(BTN_STYLUS3);
                let desc = current.desc.clone();
                match map_tool_button(button, &settings, eraser_button, current.mouse_or_lens) {
                    ToolButton::Tip => self.events.push(TabletEvent::Tip {
                        tablet: tablet.desc.clone(),
                        tool: desc,
                        down: pressed,
                        pos: tablet.pos,
                        time,
                    }),
                    ToolButton::Button(button) => self.events.push(TabletEvent::Button {
                        tablet: tablet.desc.clone(),
                        tool: desc,
                        button,
                        pressed,
                        time,
                    }),
                    ToolButton::Action(action, accel) => {
                        // meta_tool_action_mapper_handle_button. Mouse and
                        // lens tools follow the mouse settings there and
                        // reach it with Clutter button 0, which events.c
                        // drops: nothing happens.
                        if !current.mouse_or_lens {
                            match action {
                                ButtonAction::SwitchMonitor if pressed => {
                                    cycle = Some((
                                        tablet.vendor,
                                        tablet.product,
                                        tablet.wacom.as_ref().map_or_else(
                                            || tablet.identity.name.clone(),
                                            |w| w.name.clone(),
                                        ),
                                        tablet.wacom.as_ref().is_some_and(|w| w.integrated),
                                    ));
                                }
                                ButtonAction::Keybinding => {
                                    self.events.push(TabletEvent::EmulateKeybinding {
                                        accel,
                                        pressed,
                                        time,
                                    })
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        if let Some((vendor, product, name, integrated)) = cycle {
            self.cycle_output(vendor, product, &name, integrated);
        }
    }

    /// `meta_tablet_action_mapper_cycle_tablet_output`: map the device to
    /// the monitor after the one its `output` names (from the span of all
    /// monitors to the first; integrated tablets never take the span), and
    /// say so on screen.
    fn cycle_output(&mut self, vendor: u32, product: u32, name: &str, integrated: bool) {
        let path = tablet_settings_path(vendor, product);
        let settings = self
            .settings
            .tablets
            .get(&path)
            .cloned()
            .unwrap_or_default();
        // meta_tablet_action_mapper_find_monitor: exactly three values,
        // not all empty, naming a monitor's EDID.
        let current = settings
            .output
            .as_ref()
            .filter(|o| o.len() == 3 && o.iter().any(|v| !v.is_empty()))
            .and_then(|o| {
                self.monitors
                    .iter()
                    .position(|m| m.vendor == o[0] && m.product == o[1] && m.serial == o[2])
            });
        let Some(next) = cycle_monitor(current, self.monitors.len(), integrated) else {
            return;
        };
        let output = next.map_or_else(Default::default, |index| {
            let monitor = &self.monitors[index];
            [
                monitor.vendor.clone(),
                monitor.product.clone(),
                monitor.serial.clone(),
            ]
        });
        let connector = next.map(|index| self.monitors[index].connector.clone());
        eprintln!(
            "tuna-compositor: tablet: {name} switch-monitor to {}",
            connector.as_deref().unwrap_or("all monitors")
        );
        self.events.push(TabletEvent::SetOutput { path, output });
        // meta_display_show_tablet_mapping_notification.
        self.events.push(TabletEvent::ShowOsd {
            connector,
            icon: TABLET_OSD_ICON,
            label: name.to_owned(),
        });
    }

    /// The monitor a pad's tablet is mapped to (`lookup_tablet_monitor`).
    fn pad_connector(&self, index: usize) -> Option<String> {
        let group = self.pads[index].group;
        self.tablets
            .iter()
            .find(|t| t.group == group)
            .and_then(|t| t.mapped_to.clone())
    }

    /// `meta_pad_action_mapper_handle_button`; `true` when taken.
    fn pad_button_action(
        &mut self,
        index: usize,
        button: u32,
        pressed: bool,
        mode: u32,
        time: u32,
    ) -> bool {
        if let Some(group) = self.pads[index].mode_switch_group(button) {
            let n_modes = self.pads[index].desc.groups[group].modes;
            if pressed && n_modes > 0 {
                let label = group_switch_osd(self.pads[index].pretty_name(), mode, n_modes);
                let connector = self.pad_connector(index);
                self.events.push(TabletEvent::ShowOsd {
                    connector,
                    icon: TABLET_OSD_ICON,
                    label,
                });
                self.pads[index].group_modes[group] = mode;
            }
        }
        let pad = &self.pads[index];
        let settings = self
            .settings
            .pad_buttons
            .get(&pad.button_settings_path(button))
            .cloned()
            .unwrap_or_default();
        match pad_button_outcome(&settings) {
            PadButtonOutcome::Deliver => false,
            PadButtonOutcome::SwitchMonitor => {
                if pressed {
                    let (vendor, product) = (pad.vendor, pad.product);
                    let name = pad.pretty_name().to_owned();
                    let integrated = pad.wacom.as_ref().is_some_and(|w| w.integrated);
                    self.cycle_output(vendor, product, &name, integrated);
                }
                true
            }
            PadButtonOutcome::Help => {
                if pressed {
                    self.events
                        .push(TabletEvent::RequestPadOsd { pad: pad.id, time });
                }
                true
            }
            PadButtonOutcome::Keybinding(accel) => {
                self.events.push(TabletEvent::EmulateKeybinding {
                    accel,
                    pressed,
                    time,
                });
                true
            }
        }
    }

    /// `meta_pad_action_mapper_handle_action`: a ring or strip with a
    /// keybinding in either direction is taken; moving it types the one
    /// for the direction it moved. `true` when taken.
    fn pad_feature_action(
        &mut self,
        index: usize,
        feature: PadFeature,
        number: u32,
        mode: u32,
        value: f64,
        time: u32,
    ) -> bool {
        let pad = &self.pads[index];
        let accel = |direction| {
            self.settings
                .pad_buttons
                .get(&pad_feature_settings_path(
                    pad.vendor,
                    pad.product,
                    feature,
                    number,
                    direction,
                    mode,
                ))
                .map(|s| s.keybinding.clone())
                .unwrap_or_default()
        };
        let [first, second] = feature_directions(feature);
        let (accel1, accel2) = (accel(first), accel(second));
        let handled = !accel1.is_empty() || !accel2.is_empty();
        let id = pad.id;
        if let Some(direction) = self.directions.direction(id, feature, number, value) {
            let accel = match direction {
                PadDirection::Up | PadDirection::Cw => accel1,
                PadDirection::Down | PadDirection::Ccw => accel2,
            };
            if !accel.is_empty() {
                for pressed in [true, false] {
                    self.events.push(TabletEvent::EmulateKeybinding {
                        accel: accel.clone(),
                        pressed,
                        time,
                    });
                }
            }
        }
        handled
    }

    /// One pad event (events.c's pad branch): the action mapper
    /// first (only mode switches while the pad OSD is shown), then the
    /// OSD or the focused client.
    pub fn pad_event(&mut self, record: PadRecord) {
        let Some(index) = self.pads.iter().position(|p| p.source == record.device.id) else {
            return;
        };
        let time = record.time;
        let osd_open = self.osd.is_some();
        let id = self.pads[index].id;
        match record.event {
            PadRecordEvent::Button {
                button,
                pressed,
                mode,
            } => {
                let switch_group = self.pads[index].mode_switch_group(button);
                // Clients learn a mode switch whatever happens to the
                // button next (meta_wayland_compositor_update runs first).
                if let Some(group) = switch_group {
                    self.events.push(TabletEvent::PadButton {
                        pad: self.pads[index].desc.clone(),
                        button,
                        pressed,
                        mode: Some((group, mode)),
                        time,
                    });
                }
                let taken = (!osd_open || switch_group.is_some())
                    && self.pad_button_action(index, button, pressed, mode, time);
                if taken {
                    return;
                }
                if osd_open {
                    self.events.push(TabletEvent::PadOsdInput {
                        pad: id,
                        event: PadOsdEvent::Button { button, pressed },
                        time,
                    });
                } else if switch_group.is_none() {
                    self.events.push(TabletEvent::PadButton {
                        pad: self.pads[index].desc.clone(),
                        button,
                        pressed,
                        mode: None,
                        time,
                    });
                }
            }
            PadRecordEvent::Ring {
                number: ring,
                mode,
                position: angle,
                finger,
            } => {
                if osd_open {
                    self.events.push(TabletEvent::PadOsdInput {
                        pad: id,
                        event: PadOsdEvent::Ring { ring, mode },
                        time,
                    });
                } else if !self.pad_feature_action(index, PadFeature::Ring, ring, mode, angle, time)
                {
                    self.events.push(TabletEvent::PadRing {
                        pad: self.pads[index].desc.clone(),
                        ring,
                        angle: (angle >= 0.0).then_some(angle),
                        finger,
                        time,
                    });
                }
            }
            PadRecordEvent::Strip {
                number: strip,
                mode,
                position,
                finger,
            } => {
                if osd_open {
                    self.events.push(TabletEvent::PadOsdInput {
                        pad: id,
                        event: PadOsdEvent::Strip { strip, mode },
                        time,
                    });
                } else if !self.pad_feature_action(
                    index,
                    PadFeature::Strip,
                    strip,
                    mode,
                    position,
                    time,
                ) {
                    self.events.push(TabletEvent::PadStrip {
                        pad: self.pads[index].desc.clone(),
                        strip,
                        position: (position >= 0.0).then_some(position),
                        finger,
                        time,
                    });
                }
            }
        }
    }

    /// Every pad the shell may ask an OSD for: id and device node.
    pub fn pad_targets(&self) -> Vec<(u32, String)> {
        self.pads
            .iter()
            .map(|p| (p.id, p.devnode.clone()))
            .collect()
    }

    /// The pad a shell request names.
    pub fn resolve_pad(&self, target: &PadOsdTarget) -> Option<u32> {
        self.pads
            .iter()
            .find(|p| match target {
                PadOsdTarget::Pad(id) => p.id == *id,
                PadOsdTarget::DeviceNode(node) => p.devnode == *node,
            })
            .map(|p| p.id)
    }

    /// The pad whose OSD is shown.
    pub fn pad_osd_shown(&self) -> Option<u32> {
        self.osd
    }

    /// The shell showed (`Some`) or closed (`None`) the pad OSD.
    pub fn set_pad_osd_shown(&mut self, pad: Option<u32>) {
        self.osd = pad;
    }

    /// `meta_display_request_pad_osd`: what `show-pad-osd` carries, or
    /// `None` when Mutter shows nothing (an OSD is up, the pad is gone,
    /// or libwacom has no layout for it). Labels are the action mapper's;
    /// the caller adds clients' feedback.
    pub fn pad_osd(&self, pad: u32, edition_mode: bool) -> Option<(TabletPadDescriptor, PadOsd)> {
        if self.osd.is_some() {
            return None;
        }
        let index = self.pads.iter().position(|p| p.id == pad)?;
        let device = &self.pads[index];
        let layout_path = device.wacom.as_ref()?.layout.clone()?;
        let settings_path = tablet_settings_path(device.vendor, device.product);
        let left_handed = self
            .settings
            .tablets
            .get(&settings_path)
            .is_some_and(|s| s.left_handed);
        let group_pads = self
            .pads
            .iter()
            .filter(|p| p.id == pad || p.group == device.group)
            .map(|p| PadOsdPad {
                pad: p.id,
                name: p.desc.name.clone(),
            })
            .collect();
        let (desc, labels) = self.pad_osd_labels(pad)?;
        Some((
            desc,
            PadOsd {
                pad,
                name: device.desc.name.clone(),
                layout_path,
                settings_path,
                left_handed,
                edition_mode,
                connector: self.pad_connector(index),
                group_pads,
                labels,
            },
        ))
    }

    /// The action mapper's labels for a pad in its current modes
    /// (`meta_pad_action_mapper_get_button_label`, `get_feature_label`).
    pub fn pad_osd_labels(&self, pad: u32) -> Option<(TabletPadDescriptor, PadOsdLabels)> {
        let device = self.pads.iter().find(|p| p.id == pad)?;
        let label = |path: String| {
            self.settings
                .pad_buttons
                .get(&path)
                .cloned()
                .unwrap_or_default()
        };
        let buttons = (0..device.desc.buttons)
            .map(|button| match device.mode_switch_group(button) {
                Some(group) => PadOsdButton {
                    label: Some(mode_switch_label(group as u32, device.desc.groups.len())),
                    mode_switch_group: Some(group as u32),
                },
                None => PadOsdButton {
                    label: pad_button_label(&label(device.button_settings_path(button))),
                    mode_switch_group: None,
                },
            })
            .collect();
        let count = |feature: PadFeature| {
            device
                .desc
                .groups
                .iter()
                .flat_map(|g| match feature {
                    PadFeature::Ring => g.rings.clone(),
                    PadFeature::Strip => g.strips.clone(),
                })
                .max()
                .map_or(0, |n| n + 1)
        };
        let features = |feature: PadFeature| -> (Vec<[Option<String>; 2]>, Vec<u32>) {
            (0..count(feature))
                .map(|number| {
                    let mode = device.feature_mode(number);
                    let [first, second] = feature_directions(feature).map(|direction| {
                        feature_label(Some(&label(pad_feature_settings_path(
                            device.vendor,
                            device.product,
                            feature,
                            number,
                            direction,
                            mode,
                        ))))
                    });
                    ([first, second], mode)
                })
                .unzip()
        };
        let (rings, ring_modes) = features(PadFeature::Ring);
        let (strips, strip_modes) = features(PadFeature::Strip);
        Some((
            device.desc.clone(),
            PadOsdLabels {
                buttons,
                rings,
                strips,
                ring_modes,
                strip_modes,
            },
        ))
    }

    /// What the compositor state file reports: each tablet's mapping and
    /// tool, each pad, and the pad OSD. `calibration` reads a tablet's
    /// matrix live from libinput, so the file shows what really arrived and
    /// not what was asked for. Where the tool is stays out while `locked`,
    /// as the pointer's position does.
    pub fn introspect(
        &self,
        calibration: impl Fn(DeviceId) -> Option<[f32; 6]>,
        locked: bool,
    ) -> serde_json::Value {
        serde_json::json!({
            "tablets": self.tablets.iter().map(|t| serde_json::json!({
                "name": t.identity.name,
                "id": format!("{:04x}:{:04x}", t.vendor, t.product),
                "settings_path": t.path,
                "size_mm": t.identity.size_mm,
                "libwacom": t.wacom.as_ref().map(|w| &w.name),
                "mapping": format!("{:?}", t.mapping.mode).to_lowercase(),
                "output": t.mapped_to,
                "keep_aspect_ratio": t.mapping.absolute.output_ratio,
                "area": t.applied.as_ref().map(|s| s.area.clone()),
                "left_handed": t.applied.as_ref().map(|s| s.left_handed),
                "calibration": calibration(t.id),
                "tool": t.tool.as_ref().map(|tool| serde_json::json!({
                    "type": format!("{:?}", tool.desc.tool_type).to_lowercase(),
                    "serial": format!("{:x}", tool.desc.hardware_serial),
                    "settings_path": tool.path,
                    "position": (!locked).then_some([t.pos.x, t.pos.y]),
                    "pressure_curve": tool.applied.as_ref().map(|s| if tool.eraser {
                        s.eraser_pressure_curve.clone()
                    } else {
                        s.pressure_curve.clone()
                    }),
                })),
            })).collect::<Vec<_>>(),
            "pads": self.pads.iter().map(|p| serde_json::json!({
                "id": p.id,
                "name": p.desc.name,
                "devnode": p.devnode,
                "libwacom": p.wacom.as_ref().map(|w| &w.name),
                "layout": p.wacom.as_ref().and_then(|w| w.layout.as_ref()),
                "buttons": p.desc.buttons,
                "group_modes": p.group_modes,
                "groups": p.desc.groups.iter().map(|g| serde_json::json!({
                    "buttons": g.buttons,
                    "mode_switch_buttons": g.mode_switch_buttons,
                    "rings": g.rings,
                    "strips": g.strips,
                    "modes": g.modes,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "pad_osd": self.osd,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::devices::ToolId;
    use super::super::input_event::{test_ids, RecordDevice};
    use super::*;
    use crate::tablet::EraserButtonMode;
    use smithay::backend::input::TabletToolCapabilities;

    const IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    const TABLET_PATH: &str = "/org/gnome/desktop/peripherals/tablets/056a:0357/";

    /// Tablets that never consult the host's libwacom.
    fn tablets() -> Tablets {
        Tablets {
            libwacom: Some(None),
            ..Tablets::default()
        }
    }

    fn info(name: &str) -> DeviceInfo {
        DeviceInfo {
            name: name.into(),
            sysname: "event-none".into(),
            vendor: 0x056a,
            product: 0x0357,
            ..DeviceInfo::default()
        }
    }

    fn pen(group: u64) -> TabletInfo {
        TabletInfo {
            group: GroupId(group),
            tablet: Some(TabletDescriptor {
                name: format!("pen {group}"),
                usb_id: None,
                syspath: None,
            }),
            pad: None,
            calibration: true,
            default_calibration: None,
            left_handed: true,
        }
    }

    fn pad(group: u64) -> TabletInfo {
        TabletInfo {
            tablet: None,
            pad: Some(TabletPadDescriptor {
                name: format!("pad {group}"),
                syspath: None,
                buttons: 0,
                groups: Vec::new(),
            }),
            calibration: false,
            ..pen(group)
        }
    }

    fn snapshot(area: [f64; 4], left_handed: bool) -> Snapshot {
        let settings = TabletSettings {
            area: area.to_vec(),
            left_handed,
            ..TabletSettings::default()
        };
        Snapshot {
            tablets: [(TABLET_PATH.to_owned(), settings)].into(),
            ..Snapshot::default()
        }
    }

    fn proximity_in(device: DeviceId, tool_type: TabletToolType, config: ToolConfig) -> ToolRecord {
        ToolRecord {
            device: RecordDevice {
                id: device,
                touch: false,
            },
            time: 1,
            event: ToolRecordEvent::ProximityIn {
                tool: TabletToolDescriptor {
                    tool_type,
                    hardware_serial: 0,
                    hardware_id_wacom: 0,
                    capabilities: TabletToolCapabilities::empty(),
                },
                config,
                sample: ToolSample {
                    norm: (0.5, 0.5),
                    delta: (0.0, 0.0),
                    axes: RawToolAxes::default(),
                },
            },
        }
    }

    /// Each pad arrival's pad and the tablet it paired with.
    fn pairs(tablets: &mut Tablets) -> Vec<(String, Option<String>)> {
        tablets
            .take_events()
            .into_iter()
            .filter_map(|event| match event {
                TabletEvent::PadAdded { pad, tablet } => Some((pad.name, tablet.map(|t| t.name))),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_pad_pairs_with_the_tablet_of_its_group_in_either_order() {
        let paired = |pad: &str, tablet: Option<&str>| (pad.to_owned(), tablet.map(str::to_owned));
        let mut ids = test_ids();
        let mut id = || ids.next().unwrap();
        let mut tablets = tablets();
        // The tablet first, and beside it a pad of another group.
        tablets.device_added(id(), &info("pen"), pen(1));
        tablets.device_added(id(), &info("pad"), pad(2));
        tablets.device_added(id(), &info("pad"), pad(1));
        assert_eq!(
            pairs(&mut tablets),
            [paired("pad 2", None), paired("pad 1", Some("pen 1"))]
        );
        // The pad was first: only it pairs with the newcomer.
        tablets.device_added(id(), &info("pen"), pen(2));
        assert_eq!(pairs(&mut tablets), [paired("pad 2", Some("pen 2"))]);

        // The pad OSD's monitor is its own tablet's.
        tablets.tablets[0].mapped_to = Some("DP-1".into());
        tablets.tablets[1].mapped_to = Some("DP-2".into());
        assert_eq!(tablets.pad_connector(0).as_deref(), Some("DP-2"));
        assert_eq!(tablets.pad_connector(1).as_deref(), Some("DP-1"));
    }

    #[test]
    fn tablet_settings_become_commands_only_when_they_change() {
        let id = test_ids().next().unwrap();
        let command = |calibration, left_handed| {
            vec![DeviceCommand::ConfigureTablet {
                id,
                calibration,
                left_handed,
            }]
        };
        let none: Vec<DeviceCommand> = Vec::new();
        let left_half = [0.0, 0.5, 0.0, 0.0];
        let doubled = [2.0, 0.0, 0.0, 0.0, 1.0, 0.0];

        let mut tablets = tablets();
        tablets.device_added(id, &info("pen"), pen(1));
        // The defaults: the whole tablet, which is the identity.
        assert_eq!(
            tablets.take_commands(),
            command(Some(IDENTITY), Some(false))
        );
        tablets.set_settings(snapshot(left_half, true));
        assert_eq!(tablets.take_commands(), command(Some(doubled), Some(true)));
        tablets.set_settings(snapshot(left_half, true));
        assert_eq!(tablets.take_commands(), none, "unchanged");
        tablets.set_settings(snapshot([0.0; 4], false));
        assert_eq!(
            tablets.take_commands(),
            command(Some(IDENTITY), Some(false))
        );

        // A cleared area goes back to libinput's default where it has one.
        tablets.tablets[0].default_calibration = Some([0.5; 6]);
        tablets.set_settings(snapshot([0.0; 4], true));
        assert_eq!(tablets.take_commands(), command(Some([0.5; 6]), Some(true)));

        // What libinput cannot set is not asked for.
        tablets.tablets[0].can_left_handed = false;
        tablets.set_settings(snapshot(left_half, false));
        assert_eq!(tablets.take_commands(), command(Some(doubled), None));
        tablets.tablets[0].calibration = false;
        tablets.set_settings(snapshot([0.0; 4], false));
        assert_eq!(tablets.take_commands(), none);
    }

    #[test]
    fn pads_take_left_handed_on_arrival_and_on_every_reapply() {
        let id = test_ids().next().unwrap();
        let left_handed = |left_handed| {
            [DeviceCommand::ConfigureTablet {
                id,
                calibration: None,
                left_handed: Some(left_handed),
            }]
        };
        let mut unread = tablets();
        unread.device_added(id, &info("pad"), pad(1));
        assert_eq!(unread.take_commands(), [], "no settings read yet");
        for on in [true, true, false] {
            unread.set_settings(snapshot([0.0; 4], on));
            assert_eq!(unread.take_commands(), left_handed(on));
        }

        let mut read = tablets();
        read.set_settings(snapshot([0.0; 4], true));
        read.device_added(id, &info("pad"), pad(1));
        assert_eq!(read.take_commands(), left_handed(true));

        let mut fixed = tablets();
        fixed.set_settings(snapshot([0.0; 4], true));
        let no_left_handed = TabletInfo {
            left_handed: false,
            ..pad(1)
        };
        fixed.device_added(id, &info("pad"), no_left_handed);
        assert_eq!(fixed.take_commands(), []);
    }

    #[test]
    fn a_tool_takes_its_settings_as_it_comes_into_proximity() {
        let id = test_ids().next().unwrap();
        let mut settings = snapshot([0.0; 4], false);
        let stylus = StylusSettings {
            pressure_range: vec![10, 90],
            eraser_pressure_range: vec![20, 80],
            eraser_button_mode: EraserButtonMode::Button,
            ..StylusSettings::default()
        };
        let path = stylus_settings_path(0, 0x056a, 0x0357);
        settings.styluses.insert(path.clone(), stylus);
        let mut tablets = tablets();
        tablets.set_settings(settings.clone());
        tablets.device_added(id, &info("pen"), pen(1));
        let _ = tablets.take_commands();

        let config = |tool, eraser_button| ToolConfig {
            id: ToolId(tool),
            eraser_button,
            pressure_range: true,
        };
        let command = |tool, pressure_range, eraser_button| {
            [DeviceCommand::ConfigureTool {
                id: ToolId(tool),
                pressure_range,
                eraser_button,
            }]
        };
        // The stylus range, and the eraser button of a pen that has one.
        let button = Some(EraserButtonMode::Button);
        tablets.tool_event(proximity_in(id, TabletToolType::Pen, config(5, Some(true))));
        assert_eq!(tablets.take_commands(), command(5, [0.1, 0.9], button));
        // The eraser end reads the eraser's keys; it has no such button.
        let eraser = proximity_in(id, TabletToolType::Eraser, config(6, Some(false)));
        tablets.tool_event(eraser);
        assert_eq!(tablets.take_commands(), command(6, [0.2, 0.8], None));

        // Unchanged settings are not written again; changed ones are.
        tablets.set_settings(settings.clone());
        assert_eq!(tablets.take_commands(), []);
        let stylus = settings.styluses.get_mut(&path).unwrap();
        stylus.eraser_pressure_range = vec![30, 70];
        tablets.set_settings(settings);
        assert_eq!(tablets.take_commands(), command(6, [0.3, 0.7], None));
    }

    #[test]
    fn a_libinput_without_the_tool_calls_is_reported_once_per_tool() {
        let id = test_ids().next().unwrap();
        let mut tablets = tablets();
        tablets.device_added(id, &info("pen"), pen(1));
        for (eraser_button, pressure_range, reported) in [
            (Some(false), true, false),
            (None, true, true),
            (Some(true), false, true),
        ] {
            let config = ToolConfig {
                id: ToolId(0),
                eraser_button,
                pressure_range,
            };
            tablets.tool_event(proximity_in(id, TabletToolType::Pen, config));
            let tool = tablets.tablets[0].tool.as_ref().unwrap();
            assert_eq!(tool.unsupported_reported, reported, "{config:?}");
        }
    }

    #[test]
    fn the_state_file_reports_the_calibration_it_reads_live() {
        let id = test_ids().next().unwrap();
        let mut tablets = tablets();
        tablets.device_added(id, &info("pen"), pen(1));
        // Not the identity just asked for.
        let state = tablets.introspect(|asked| (asked == id).then_some([0.5; 6]), false);
        assert_eq!(
            state["tablets"][0]["calibration"],
            serde_json::json!([0.5, 0.5, 0.5, 0.5, 0.5, 0.5])
        );
        let state = tablets.introspect(|_| None, false);
        assert!(state["tablets"][0]["calibration"].is_null());
    }

    fn vkms_monitor(connector: &str, x: i32) -> Monitor {
        Monitor {
            connector: connector.into(),
            vendor: "Tuna Desktop".into(),
            product: connector.into(),
            serial: connector.into(),
            width_mm: 0,
            height_mm: 0,
            rect: Rectangle::new((x, 0).into(), (1000, 800).into()),
            transform: 0,
            mode: (1000, 800),
            builtin: false,
        }
    }

    /// H-TABLET-CYCLE's sequence (`scripts/tuna-hotplug-stress`), without a
    /// kernel: the setting each press stores comes back as a settings read.
    #[test]
    fn switch_monitor_cycles_the_pen_over_the_connected_monitors_across_hotplug() {
        let id = test_ids().next().unwrap();
        let [a, b, c] = [("A", 0), ("B", 1000), ("C", 2000)].map(|(n, x)| vkms_monitor(n, x));
        let mut settings = Snapshot::default();
        settings.styluses.insert(
            stylus_settings_path(0, 0x056a, 0x0357),
            StylusSettings {
                secondary_button_action: ButtonAction::SwitchMonitor,
                ..StylusSettings::default()
            },
        );
        let mut tablets = tablets();
        tablets.set_settings(settings.clone());
        tablets.device_added(id, &info("pen"), pen(1));
        let config = ToolConfig {
            id: ToolId(0),
            eraser_button: Some(false),
            pressure_range: true,
        };
        let device = RecordDevice { id, touch: false };
        let record = |event| ToolRecord {
            device,
            time: 1,
            event,
        };
        // Where the state file says a pen a quarter in lands, and the output.
        let landed = |tablets: &mut Tablets| {
            tablets.tool_event(record(ToolRecordEvent::Axis(ToolSample {
                norm: (0.25, 0.5),
                delta: (0.0, 0.0),
                axes: RawToolAxes::default(),
            })));
            let state = tablets.introspect(|_| None, false);
            let tablet = &state["tablets"][0];
            (
                tablet["output"].as_str().map(str::to_owned),
                tablet["tool"]["position"][0].as_f64().unwrap(),
            )
        };
        let mut press = |tablets: &mut Tablets| {
            let _ = tablets.take_events();
            tablets.tool_event(record(ToolRecordEvent::Button {
                button: crate::tablet::BTN_STYLUS2,
                pressed: true,
            }));
            for event in tablets.take_events() {
                if let TabletEvent::SetOutput { path, output } = event {
                    settings.tablets.entry(path).or_default().output = Some(output.to_vec());
                }
            }
            tablets.set_settings(settings.clone());
            landed(tablets)
        };
        let on = |name: &str, x: f64| (Some(name.to_owned()), x);

        tablets.set_monitors(vec![a.clone(), b.clone(), c.clone()]);
        tablets.tool_event(proximity_in(id, TabletToolType::Pen, config));
        assert_eq!(landed(&mut tablets), (None, 750.0));
        for _ in 0..2 {
            assert_eq!(press(&mut tablets), on("A", 250.0));
            assert_eq!(press(&mut tablets), on("B", 1250.0));
            assert_eq!(press(&mut tablets), on("C", 2250.0));
            assert_eq!(press(&mut tablets), (None, 750.0));
        }

        // Its monitor unplugged, the tablet spans what is left and cycles it.
        for _ in 0..3 {
            press(&mut tablets);
        }
        tablets.set_monitors(vec![a.clone(), b.clone()]);
        assert_eq!(landed(&mut tablets), (None, 500.0));
        assert_eq!(press(&mut tablets), on("A", 250.0));
        assert_eq!(press(&mut tablets), on("B", 1250.0));
        assert_eq!(press(&mut tablets), (None, 500.0));

        // Plugged back, it joins the cycle again.
        tablets.set_monitors(vec![a, b, c]);
        let lap: Vec<_> = (0..4).map(|_| press(&mut tablets).0).collect();
        let lap: Vec<_> = lap.iter().map(Option::as_deref).collect();
        assert_eq!(lap, [Some("A"), Some("B"), Some("C"), None]);

        // Locked, the state file says nothing of where the pen is.
        let locked = tablets.introspect(|_| None, true);
        assert!(locked["tablets"][0]["tool"]["position"].is_null());
    }

    #[test]
    fn raw_tool_axes_take_the_pressure_curve_and_absent_axes_stay_absent() {
        // A curve that bends pressure, so a skipped one would show.
        let curve = PressureCurve::new([0.75, 0.0, 1.0, 0.25]);
        let bent = curve.translate(0.25);
        assert!((bent - 0.25).abs() > 0.05, "{bent}");
        let raw = RawToolAxes {
            pressure: Some(0.25),
            distance: Some(0.5),
            tilt: Some((-12.0, 30.0)),
            rotation: Some(90.0),
            slider: Some(-0.5),
            wheel: Some((15.0, 1)),
        };
        assert_eq!(
            tool_axes(&raw, &curve),
            ToolAxes {
                pressure: Some(bent),
                distance: Some(0.5),
                tilt: Some((-12.0, 30.0)),
                rotation: Some(90.0),
                slider: Some(-0.5),
                wheel: Some((15.0, 1)),
            }
        );
        assert_eq!(
            tool_axes(&RawToolAxes::default(), &curve),
            ToolAxes::default()
        );
    }

    #[test]
    fn absolute_tablet_positions_scale_to_the_truncated_stage() {
        // `x_transformed(stage as u32) / stage`: 1000 of 1000.75 pixels,
        // where rounding would give 1001.
        let (x, y) = absolute_norm((0.5, 1.0), (1000.75, 800.0));
        assert!((x - 500.0 / 1000.75).abs() < 1e-12, "{x}");
        assert_eq!(y, 1.0);
    }

    #[test]
    fn relative_tablet_motion_accumulates_and_stays_on_the_monitors() {
        let monitors = [Rectangle::new((0, 0).into(), (100, 80).into())];
        let first = relative_position((10.0, 10.0).into(), (5.5, -2.0), &monitors);
        assert_eq!(first, (15.5, 8.0).into());
        let second = relative_position(first, (4.5, 2.0), &monitors);
        assert_eq!(second, (20.0, 10.0).into());
        let edge = relative_position(second, (500.0, -500.0), &monitors);
        assert_eq!(edge, (99.0, 0.0).into());
    }
}
