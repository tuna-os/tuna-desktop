//! Settings pages of the Extensions window (`tuna-extensions`,
//! docs/extensions.md): each extension's GSettings keys, and Tuna's
//! built-in features that replace GNOME Shell extensions (Dock, Blur,
//! Window Layout, Caffeine, the AppIndicator tray, fuzzy search, Gradia
//! and the sound output hider and renamer).
//!
//! Every row is bound to the key the shell or the extension already
//! watches, so a change applies at once. Nothing here has a default of
//! its own: what a row shows is what the key holds.
//!
//! Rows come from an extension manifest's `[settings]` table when it
//! lists them ([`SettingsSpec`]), or from the schema itself: booleans are
//! switches, enums and strings with choices are combo rows, numbers are
//! spin rows, strings are entry rows and string arrays are editable lists
//! ([`control_for`]). Custom Command Menu's `command1`…`command99` slots
//! are edited as one list ([`Command`]).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use tuna_extension::manifest::{SettingsChoice, SettingsRow, SettingsSpec};

/// Where extensions ship their compiled schemas
/// (docs/extension-ports.md, "How settings carry over").
pub const EXTENSION_SCHEMA_DIR: &str = "/usr/share/tuna/extensions/schemas";

// ---------------------------------------------------------------------
// Schema to widget
// ---------------------------------------------------------------------

/// A key's `range` (`g_settings_schema_key_get_range`).
#[derive(Debug, Clone, PartialEq)]
pub enum KeyRange {
    /// Any value of the type.
    Any,
    /// An enum or `<choices>`: the allowed strings.
    Enum(Vec<String>),
    /// `<range min max>`.
    Range(f64, f64),
    /// Flags, or anything unknown.
    Other,
}

/// Read a `(sv)` range as GSettings describes it.
pub fn parse_range(range: &glib::Variant) -> KeyRange {
    if range.type_().as_str() != "(sv)" {
        return KeyRange::Other;
    }
    let kind = range.child_value(0);
    let Some(value) = range.child_value(1).as_variant() else {
        return KeyRange::Other;
    };
    match kind.str().unwrap_or("") {
        "type" => KeyRange::Any,
        "enum" if value.type_().as_str() == "as" => (0..value.n_children())
            .map(|i| value.child_value(i).str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .map_or(KeyRange::Other, KeyRange::Enum),
        "range" if value.n_children() == 2 => {
            match (number(&value.child_value(0)), number(&value.child_value(1))) {
                (Some(min), Some(max)) => KeyRange::Range(min, max),
                _ => KeyRange::Other,
            }
        }
        _ => KeyRange::Other,
    }
}

/// A numeric variant as `f64`.
pub fn number(v: &glib::Variant) -> Option<f64> {
    match v.type_().as_str() {
        "y" => v.get::<u8>().map(f64::from),
        "n" => v.get::<i16>().map(f64::from),
        "q" => v.get::<u16>().map(f64::from),
        "i" => v.get::<i32>().map(f64::from),
        "u" => v.get::<u32>().map(f64::from),
        "x" => v.get::<i64>().map(|n| n as f64),
        "t" => v.get::<u64>().map(|n| n as f64),
        "d" => v.get::<f64>(),
        _ => None,
    }
}

/// A numeric type's bounds, or `None` for a type that is not a number.
/// 64-bit and floating types stay within `i32` so a spin row can hold
/// them.
fn type_bounds(vtype: &str) -> Option<(f64, f64)> {
    let int = (f64::from(i32::MIN), f64::from(i32::MAX));
    Some(match vtype {
        "y" => (0.0, f64::from(u8::MAX)),
        "n" => (f64::from(i16::MIN), f64::from(i16::MAX)),
        "q" => (0.0, f64::from(u16::MAX)),
        "i" | "x" | "d" => int,
        "u" | "t" => (0.0, int.1),
        _ => return None,
    })
}

/// The widget a key gets.
#[derive(Debug, Clone, PartialEq)]
pub enum Control {
    Switch,
    /// `(stored value, label)`: an enum nick, a string choice, or an
    /// integer written in decimal.
    Choice(Vec<(String, String)>),
    Spin {
        min: f64,
        max: f64,
        step: f64,
        digits: u32,
    },
    Entry,
    StringList,
    /// Fractions above 0 and up to 1, edited as text.
    FractionList,
    /// Custom Command Menu's command slots.
    CommandList,
}

/// `FOCUS_APPLICATION_WINDOWS` → "Focus application windows",
/// `only-active` → "Only active".
pub fn humanize(name: &str) -> String {
    let words = name.replace(['_', '-'], " ").to_lowercase();
    let mut chars = words.trim().chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn choices_for(vtype: &str, range: &KeyRange, choices: &[SettingsChoice]) -> Vec<(String, String)> {
    if let KeyRange::Enum(nicks) = range {
        if choices.is_empty() {
            return nicks.iter().map(|n| (n.clone(), humanize(n))).collect();
        }
        return choices
            .iter()
            .filter(|c| nicks.contains(&c.value))
            .map(|c| (c.value.clone(), c.label.clone()))
            .collect();
    }
    let numeric = type_bounds(vtype);
    choices
        .iter()
        .filter(|c| match numeric {
            None => true,
            Some((min, max)) => c
                .value
                .parse::<i64>()
                .is_ok_and(|n| (min..=max).contains(&(n as f64)) && in_range(range, n as f64)),
        })
        .map(|c| (c.value.clone(), c.label.clone()))
        .collect()
}

fn in_range(range: &KeyRange, n: f64) -> bool {
    match range {
        KeyRange::Range(min, max) => (*min..=*max).contains(&n),
        _ => true,
    }
}

/// The widget for a key of GVariant type `vtype` and `range`, as the
/// manifest row (if any) asks; `None` when the key cannot be edited that
/// way (a tuple, a dictionary, flags, or a widget that does not fit the
/// type).
pub fn control_for(vtype: &str, range: &KeyRange, row: Option<&SettingsRow>) -> Option<Control> {
    let widget = row.and_then(|r| r.widget.as_deref());
    let choices = row.map(|r| r.choices.as_slice()).unwrap_or(&[]);
    if widget == Some("command-list") {
        return Some(Control::CommandList);
    }
    if matches!(range, KeyRange::Other) {
        return None;
    }
    let numeric = type_bounds(vtype);
    let enumerated = matches!(range, KeyRange::Enum(_));
    let choice = |vtype| {
        let list = choices_for(vtype, range, choices);
        (!list.is_empty()).then_some(Control::Choice(list))
    };
    match (widget, vtype) {
        (None | Some("switch"), "b") => Some(Control::Switch),
        (None | Some("string-list"), "as") => Some(Control::StringList),
        (Some("fraction-list"), "ad") => Some(Control::FractionList),
        (None | Some("combo"), "s") if enumerated || !choices.is_empty() => choice("s"),
        (None | Some("entry"), "s") => Some(Control::Entry),
        (None | Some("combo"), _) if numeric.is_some() && vtype != "d" && !choices.is_empty() => {
            choice(vtype)
        }
        (None | Some("spin"), _) => {
            let (mut min, mut max) = numeric?;
            if let KeyRange::Range(lo, hi) = range {
                min = min.max(*lo);
                max = max.min(*hi);
            }
            if let Some(row) = row {
                min = row.min.map_or(min, |m| min.max(m));
                max = row.max.map_or(max, |m| max.min(m));
            }
            let float = vtype == "d";
            let step = row
                .and_then(|r| r.step)
                .unwrap_or(if float { 0.05 } else { 1.0 });
            let digits = if !float || step >= 1.0 {
                0
            } else if step >= 0.1 {
                1
            } else {
                2
            };
            (min <= max).then_some(Control::Spin {
                min,
                max,
                step,
                digits,
            })
        }
        _ => None,
    }
}

/// Rows for a schema with no declared rows: every key that
/// [`control_for`] can edit, by name, titled from its summary.
pub fn generic_rows(keys: &[(String, String, KeyRange, String)]) -> Vec<SettingsRow> {
    let mut keys: Vec<_> = keys.iter().collect();
    keys.sort_by(|a, b| a.0.cmp(&b.0));
    keys.into_iter()
        .filter(|(_, vtype, range, _)| {
            control_for(vtype, range, None).is_some_and(|c| c != Control::CommandList)
        })
        .map(|(key, _, _, summary)| {
            let summary = summary
                .trim()
                .trim_matches('"')
                .trim_end_matches('.')
                .trim();
            let title = if summary.is_empty() || summary.len() > 64 || summary.contains('\n') {
                humanize(key)
            } else {
                let mut chars = summary.chars();
                chars
                    .next()
                    .map(|c| c.to_uppercase().chain(chars).collect())
                    .unwrap_or_default()
            };
            row(key, &title, "", "")
        })
        .collect()
}

/// A declared row.
pub fn row(key: &str, title: &str, subtitle: &str, group: &str) -> SettingsRow {
    SettingsRow {
        key: Some(key.to_owned()),
        title: title.to_owned(),
        subtitle: subtitle.to_owned(),
        group: group.to_owned(),
        widget: None,
        choices: Vec::new(),
        min: None,
        max: None,
        step: None,
    }
}

fn with_choices(mut r: SettingsRow, choices: &[(&str, &str)]) -> SettingsRow {
    r.choices = choices
        .iter()
        .map(|(value, label)| SettingsChoice {
            value: (*value).to_owned(),
            label: (*label).to_owned(),
        })
        .collect();
    r
}

fn with_bounds(mut r: SettingsRow, min: f64, max: f64, step: f64) -> SettingsRow {
    r.min = Some(min);
    r.max = Some(max);
    r.step = Some(step);
    r
}

fn with_widget(mut r: SettingsRow, widget: &str) -> SettingsRow {
    r.widget = Some(widget.to_owned());
    r
}

// ---------------------------------------------------------------------
// Custom Command Menu's command slots
// ---------------------------------------------------------------------

/// `command1` … `command99` (tuna-os/ohio `extensions/src/command_menu.rs`).
pub const COMMAND_SLOTS: u32 = 99;

/// One `commandN` value: `(label, command, icon, visible)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub label: String,
    pub command: String,
    pub icon: String,
    pub visible: bool,
}

impl Default for Command {
    fn default() -> Self {
        Self {
            label: String::new(),
            command: String::new(),
            icon: String::new(),
            visible: true,
        }
    }
}

impl Command {
    /// An empty slot, as the menu skips it.
    pub fn is_blank(&self) -> bool {
        self.label.is_empty() && self.command.is_empty() && self.icon.is_empty()
    }

    fn to_variant(&self) -> glib::Variant {
        (
            self.label.as_str(),
            self.command.as_str(),
            self.icon.as_str(),
            self.visible,
        )
            .to_variant()
    }
}

/// Slots in `command-order`, then any not listed, each once (the port's
/// own order).
pub fn ordered_slots(order: &[i32]) -> Vec<u32> {
    let mut slots: Vec<u32> = Vec::new();
    for n in order {
        if let Ok(n) = u32::try_from(*n) {
            if (1..=COMMAND_SLOTS).contains(&n) && !slots.contains(&n) {
                slots.push(n);
            }
        }
    }
    for n in 1..=COMMAND_SLOTS {
        if !slots.contains(&n) {
            slots.push(n);
        }
    }
    slots
}

/// The commands the menu holds, in menu order, empty slots left out.
pub fn commands_from(order: &[i32], slots: &BTreeMap<u32, Command>) -> Vec<Command> {
    ordered_slots(order)
        .into_iter()
        .filter_map(|n| slots.get(&n))
        .filter(|c| !c.is_blank())
        .cloned()
        .collect()
}

/// The 99 slot values that store `commands` in order: the commands
/// first, then empty slots.
pub fn slot_values(commands: &[Command]) -> Vec<Command> {
    (0..COMMAND_SLOTS as usize)
        .map(|i| commands.get(i).cloned().unwrap_or_default())
        .collect()
}

/// Read the command list.
pub fn read_commands(settings: &gio::Settings) -> Vec<Command> {
    let mut slots = BTreeMap::new();
    for n in 1..=COMMAND_SLOTS {
        if let Some((label, command, icon, visible)) = settings
            .value(&format!("command{n}"))
            .get::<(String, String, String, bool)>()
        {
            slots.insert(
                n,
                Command {
                    label,
                    command,
                    icon,
                    visible,
                },
            );
        }
    }
    let order = settings
        .value("command-order")
        .get::<Vec<i32>>()
        .unwrap_or_default();
    commands_from(&order, &slots)
}

/// Store `commands` (at most 99) in slot order, as one change. A slot
/// that ends up at its schema default is reset rather than written, so
/// dconf keeps only what the user set.
pub fn write_commands(settings: &gio::Settings, commands: &[Command]) {
    let Some(schema) = settings.settings_schema() else {
        return;
    };
    let backend: gio::SettingsBackend = settings.property("backend");
    let path: Option<String> = settings.property("path");
    // A separate object in delay-apply mode, so the writes land together
    // and the shared object keeps applying its bindings at once.
    let batch = gio::Settings::new_full(&schema, Some(&backend), path.as_deref());
    batch.delay();
    let put = |key: &str, value: glib::Variant| {
        if schema.key(key).default_value() == value {
            batch.reset(key);
        } else {
            let _ = batch.set_value(key, &value);
        }
    };
    for (i, command) in slot_values(commands).iter().enumerate() {
        put(&format!("command{}", i + 1), command.to_variant());
    }
    let order: Vec<i32> = (1..=COMMAND_SLOTS as i32).collect();
    put("command-order", order.to_variant());
    batch.apply();
}

// ---------------------------------------------------------------------
// Built-in features
// ---------------------------------------------------------------------

/// A Tuna built-in that replaces a GNOME Shell extension
/// (docs/extension-ports.md, docs/dock-and-blur.md).
pub struct Builtin {
    /// Stable id for tests and the page name.
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// The schema of the on/off key.
    pub schema: &'static str,
    /// The key that turns it on; `None` for one that is always on.
    pub toggle: Option<&'static str>,
    /// `(schema, row)`: its settings page.
    pub rows: Vec<(&'static str, SettingsRow)>,
    /// The sound output hider and renamer's device list.
    pub audio_devices: bool,
}

const DOCK: &str = "org.tuna.shell.dock";
const BLUR: &str = "org.tuna.shell.blur";
const BLUR_LOOK: &str = "org.tuna.shell.blur-my-shell";
const BLUR_APPS: &str = "org.tuna.shell.blur-my-shell.applications";
/// The window layout (#2039), and the scrolling layout's options.
const WM: &str = "org.tuna.shell.wm";
const STRIP: &str = "org.tuna.shell.strip";
const CAFFEINE: &str = "org.tuna.shell.caffeine";
/// Tuna's own brightness schema (`floor`, #1650).
const BRIGHTNESS: &str = "org.tuna.shell.brightness";
pub const AUDIO_DEVICES: &str = "org.tuna.shell.audio-devices";

/// Every built-in, in the order the window lists them.
pub fn builtins() -> Vec<Builtin> {
    let click = [
        ("skip", "Raise"),
        ("minimize", "Minimize"),
        ("launch", "Open New Window"),
        ("cycle-windows", "Cycle Windows"),
        ("minimize-or-overview", "Minimize or Show Overview"),
        ("focus-or-appspread", "Focus or Show Overview"),
        (
            "focus-minimize-or-appspread",
            "Focus, Minimize or Show Overview",
        ),
        ("quit", "Quit"),
    ];
    vec![
        Builtin {
            id: "dock",
            title: "Dock",
            description: "Keep the dash on screen outside the overview, like Dash to Dock",
            schema: DOCK,
            toggle: Some("enabled"),
            rows: vec![
                (
                    DOCK,
                    with_choices(
                        row("dock-position", "Position", "", "Position and Size"),
                        &[
                            ("BOTTOM", "Bottom"),
                            ("LEFT", "Left"),
                            ("RIGHT", "Right"),
                            ("TOP", "Top"),
                        ],
                    ),
                ),
                (
                    DOCK,
                    with_bounds(
                        row(
                            "dash-max-icon-size",
                            "Icon Size",
                            "The largest size, in pixels",
                            "Position and Size",
                        ),
                        16.0,
                        128.0,
                        2.0,
                    ),
                ),
                (
                    DOCK,
                    row(
                        "extend-height",
                        "Panel Mode",
                        "Extend the dock along its whole edge",
                        "Position and Size",
                    ),
                ),
                (
                    DOCK,
                    row(
                        "multi-monitor",
                        "Show on All Displays",
                        "",
                        "Position and Size",
                    ),
                ),
                (
                    DOCK,
                    row(
                        "dock-fixed",
                        "Always Show",
                        "Keep the dock shown and keep windows clear of it",
                        "Visibility",
                    ),
                ),
                (
                    DOCK,
                    row(
                        "intellihide",
                        "Hide for Windows",
                        "Hide the dock while windows overlap it",
                        "Visibility",
                    ),
                ),
                (
                    DOCK,
                    with_choices(
                        row("intellihide-mode", "Windows to Avoid", "", "Visibility"),
                        &[
                            ("FOCUS_APPLICATION_WINDOWS", "Focused App’s Windows"),
                            ("MAXIMIZED_WINDOWS", "Maximized Windows"),
                            ("ALL_WINDOWS", "All Windows"),
                        ],
                    ),
                ),
                (
                    DOCK,
                    row(
                        "autohide",
                        "Show at Screen Edge",
                        "Reveal a hidden dock when the pointer reaches its edge",
                        "Visibility",
                    ),
                ),
                (
                    DOCK,
                    row(
                        "autohide-in-fullscreen",
                        "Show Over Fullscreen Windows",
                        "",
                        "Visibility",
                    ),
                ),
                (DOCK, row("show-favorites", "Favorites", "", "Contents")),
                (DOCK, row("show-running", "Running Apps", "", "Contents")),
                (
                    DOCK,
                    row("show-show-apps-button", "Show Apps Button", "", "Contents"),
                ),
                (
                    DOCK,
                    row("show-apps-at-top", "Show Apps Button First", "", "Contents"),
                ),
                (DOCK, row("show-trash", "Trash", "", "Contents")),
                (DOCK, row("show-mounts", "Mounted Volumes", "", "Contents")),
                (
                    DOCK,
                    with_choices(row("click-action", "Click Action", "", "Behavior"), &click),
                ),
                (
                    DOCK,
                    with_choices(
                        row("scroll-action", "Scroll Action", "", "Behavior"),
                        &[
                            ("do-nothing", "Do Nothing"),
                            ("cycle-windows", "Cycle Windows"),
                            ("switch-workspace", "Switch Workspace"),
                        ],
                    ),
                ),
                (
                    DOCK,
                    with_choices(
                        row(
                            "running-indicator-style",
                            "Running Indicator",
                            "",
                            "Behavior",
                        ),
                        &[
                            ("DEFAULT", "Dot"),
                            ("DOTS", "Dots"),
                            ("SQUARES", "Squares"),
                            ("DASHES", "Dashes"),
                            ("SEGMENTED", "Segmented"),
                            ("SOLID", "Solid"),
                        ],
                    ),
                ),
            ],
            audio_devices: false,
        },
        Builtin {
            id: "blur",
            title: "Blur",
            description:
                "Blur behind the top bar, the dash, menus and the overview, like Blur my Shell",
            schema: BLUR,
            toggle: Some("enabled"),
            rows: vec![
                (BLUR, row("panel", "Top Bar", "", "Shell")),
                (
                    BLUR,
                    row(
                        "panel-opaque-near-windows",
                        "Opaque Next to Windows",
                        "Turn the top bar opaque while a window touches it",
                        "Shell",
                    ),
                ),
                (BLUR, row("dash", "Dash and Dock", "", "Shell")),
                (
                    "org.tuna.shell.panel",
                    row(
                        "transparent",
                        "Transparent Top Bar",
                        "No background or tint, also next to windows",
                        "Shell",
                    ),
                ),
                (
                    DOCK,
                    row(
                        "transparent",
                        "Transparent Dock",
                        "No background or tint on the dock and dash",
                        "Shell",
                    ),
                ),
                (BLUR, row("quick-settings", "Quick Settings", "", "Shell")),
                (
                    BLUR,
                    row(
                        "popups",
                        "Menus and Pop-ups",
                        "Menus, notifications, on-screen displays, the switcher and dialogs",
                        "Shell",
                    ),
                ),
                (BLUR, row("app-folder", "App Folders", "", "Shell")),
                (
                    BLUR,
                    row(
                        "overview",
                        "Overview",
                        "The blurred wallpaper behind the overview",
                        "Shell",
                    ),
                ),
                (
                    BLUR_LOOK,
                    with_bounds(
                        row(
                            "sigma",
                            "Blur Strength",
                            "The blur radius is twice this",
                            "Look",
                        ),
                        0.0,
                        200.0,
                        1.0,
                    ),
                ),
                (
                    BLUR_LOOK,
                    with_bounds(
                        row(
                            "brightness",
                            "Brightness",
                            "How bright the blurred backdrop stays",
                            "Look",
                        ),
                        0.0,
                        1.0,
                        0.05,
                    ),
                ),
                (
                    BLUR_APPS,
                    row(
                        "blur",
                        "Blur Behind App Windows",
                        "For translucent windows of the apps listed below",
                        "Apps",
                    ),
                ),
                (BLUR_APPS, row("enable-all", "All Apps", "", "Apps")),
                (
                    BLUR_APPS,
                    with_widget(
                        row(
                            "whitelist",
                            "Blurred Apps",
                            "App ids, or their last part such as Ghostty",
                            "Apps",
                        ),
                        "string-list",
                    ),
                ),
                (
                    BLUR_APPS,
                    with_widget(row("blacklist", "Never Blurred", "", "Apps"), "string-list"),
                ),
            ],
            audio_devices: false,
        },
        Builtin {
            id: "window-layout",
            title: "Window Layout",
            description: "Windowed, Mosaic, or Scrolling columns like PaperWM and niri",
            schema: WM,
            toggle: None,
            rows: vec![
                (
                    WM,
                    with_choices(
                        row(
                            "layout-mode",
                            "Layout",
                            "Super+Shift+T switches between Scrolling and the layout before it",
                            "",
                        ),
                        &[
                            ("windowed", "Windowed"),
                            ("mosaic", "Mosaic"),
                            ("scrolling", "Scrolling"),
                        ],
                    ),
                ),
                (
                    WM,
                    row(
                        "round-all-corners",
                        "Rounded Corners for All Apps",
                        "Floating and scrolling windows; maximized, tiled and fullscreen ones stay square",
                        "",
                    ),
                ),
                (
                    STRIP,
                    with_choices(
                        row(
                            "focus-indicator",
                            "Focus Indicator",
                            "How the focused column is marked",
                            "Scrolling Layout",
                        ),
                        &[("paperwm", "Selection"), ("ring", "Ring"), ("none", "None")],
                    ),
                ),
                (
                    STRIP,
                    with_choices(
                        row(
                            "center-focused-column",
                            "Center Focused Column",
                            "",
                            "Scrolling Layout",
                        ),
                        &[
                            ("never", "Never"),
                            ("on-overflow", "When Too Wide"),
                            ("always", "Always"),
                            ("edge", "Nearest Edge"),
                        ],
                    ),
                ),
                (
                    STRIP,
                    row(
                        "default-column-width",
                        "New Column Width",
                        "As a fraction of the work area; 0 lets the window choose",
                        "Scrolling Layout",
                    ),
                ),
                (
                    STRIP,
                    with_widget(
                        row(
                            "preset-column-widths",
                            "Preset Column Widths",
                            "Fractions of the work area for Super+R, such as 0.5, 0.75",
                            "Scrolling Layout",
                        ),
                        "fraction-list",
                    ),
                ),
                (
                    STRIP,
                    row(
                        "gaps",
                        "Gaps",
                        "Space around columns, in pixels",
                        "Scrolling Layout",
                    ),
                ),
                (
                    STRIP,
                    row(
                        "focus-follows-mouse-max-scroll",
                        "Hover Focus Scroll Limit",
                        "For focus on hover, as a fraction of the work area",
                        "Scrolling Layout",
                    ),
                ),
                (
                    STRIP,
                    row(
                        "strut-left",
                        "Left",
                        "In pixels",
                        "Scrolling Layout Margins",
                    ),
                ),
                (
                    STRIP,
                    row("strut-right", "Right", "", "Scrolling Layout Margins"),
                ),
                (
                    STRIP,
                    row("strut-top", "Top", "", "Scrolling Layout Margins"),
                ),
                (
                    STRIP,
                    row("strut-bottom", "Bottom", "", "Scrolling Layout Margins"),
                ),
                (
                    STRIP,
                    with_choices(
                        row("touchpad-swipe", "Three-Finger Swipe", "", "Touchpad"),
                        &[
                            ("niri", "Scroll Columns and Switch Workspaces"),
                            ("gnome", "GNOME Gestures"),
                        ],
                    ),
                ),
            ],
            audio_devices: false,
        },
        Builtin {
            id: "caffeine",
            title: "Caffeine",
            description: "A Quick Settings toggle that keeps the computer awake",
            schema: CAFFEINE,
            toggle: Some("show-toggle"),
            rows: vec![
                (
                    CAFFEINE,
                    with_choices(
                        row("show-indicator", "Top Bar Icon", "", ""),
                        &[
                            ("only-active", "While On"),
                            ("always", "Always"),
                            ("never", "Never"),
                        ],
                    ),
                ),
                (
                    CAFFEINE,
                    row(
                        "show-notifications",
                        "Announce Changes",
                        "Show a notice when Caffeine turns on or off",
                        "",
                    ),
                ),
                (
                    CAFFEINE,
                    row(
                        "show-timer",
                        "Show Time Left",
                        "In the toggle while a timer runs",
                        "",
                    ),
                ),
                (
                    CAFFEINE,
                    row(
                        "restore-state",
                        "Restore at Login",
                        "Turn Caffeine back on if it was on when the session ended",
                        "",
                    ),
                ),
            ],
            audio_devices: false,
        },
        Builtin {
            id: "tray",
            title: "App Indicators",
            description: "Show apps’ status icons in the top bar, like AppIndicator Support",
            schema: "org.tuna.shell.tray",
            toggle: Some("enabled"),
            rows: Vec::new(),
            audio_devices: false,
        },
        Builtin {
            id: "fuzzy-search",
            title: "Fuzzy App Search",
            description: "Also find apps whose names contain the typed letters in order",
            schema: "org.tuna.shell.search",
            toggle: Some("fuzzy-app-search"),
            rows: Vec::new(),
            audio_devices: false,
        },
        Builtin {
            id: "gradia",
            title: "Gradia Screenshots",
            description: "Offer Open in Gradia and Extract Text for saved screenshots",
            schema: "org.tuna.shell.screenshot",
            toggle: Some("gradia-integration"),
            rows: Vec::new(),
            audio_devices: false,
        },
        Builtin {
            id: "store-pages",
            title: "Store Pages",
            description: "App Details and Uninstall in the app grid’s menu, through Bazaar",
            schema: "org.tuna.shell.app-menu",
            toggle: Some("flatpak-store-pages"),
            rows: vec![(
                "org.tuna.shell.app-menu",
                row(
                    "store-app-id",
                    "Store App ID",
                    "Desktop ID of the app store (empty uses the default appstream: handler)",
                    "",
                ),
            )],
            audio_devices: false,
        },
        Builtin {
            id: "brightness",
            title: "Screen Brightness",
            description: "How dark the brightness slider may go",
            schema: BRIGHTNESS,
            toggle: None,
            rows: vec![(
                BRIGHTNESS,
                with_choices(
                    row(
                        "floor",
                        "Lowest Brightness",
                        "Off turns the backlight fully off at 0 % on most panels, which can \
                         leave the screen black; the lock screen keeps GNOME’s floor",
                        "",
                    ),
                    &[
                        ("gnome", "GNOME Default"),
                        ("minimum", "Dimmest Lit Level"),
                        ("off", "Off"),
                    ],
                ),
            )],
            audio_devices: false,
        },
        Builtin {
            id: "audio-devices",
            title: "Sound Outputs",
            description: "Hide or rename outputs in the sound menu",
            schema: AUDIO_DEVICES,
            toggle: None,
            rows: Vec::new(),
            audio_devices: true,
        },
    ]
}

/// Sound output names to list: those the shell has seen, then any only
/// hidden or renamed, each once.
pub fn output_names(
    available: &[String],
    excluded: &[String],
    renamed: &HashMap<String, String>,
) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut extra: Vec<&String> = excluded.iter().chain(renamed.keys()).collect();
    extra.sort();
    for name in available.iter().chain(extra) {
        if !name.is_empty() && !names.contains(name) {
            names.push(name.clone());
        }
    }
    names
}

// ---------------------------------------------------------------------
// Settings objects
// ---------------------------------------------------------------------

/// Where the window finds schemas and the settings it binds to, one
/// `gio::Settings` per schema so every row of a schema shares it.
pub struct Store {
    sources: Vec<gio::SettingsSchemaSource>,
    backend: Option<gio::SettingsBackend>,
    cache: RefCell<HashMap<String, Option<gio::Settings>>>,
}

impl Store {
    /// The extensions' private schema directories
    /// (`$TUNA_EXTENSION_SCHEMA_DIR`, then [`EXTENSION_SCHEMA_DIR`]),
    /// then the system's schemas, as the ports look them up.
    pub fn system() -> Self {
        let parent = gio::SettingsSchemaSource::default();
        let mut dirs = Vec::new();
        if let Some(dir) = std::env::var_os("TUNA_EXTENSION_SCHEMA_DIR") {
            dirs.push(PathBuf::from(dir));
        }
        dirs.push(PathBuf::from(EXTENSION_SCHEMA_DIR));
        let mut sources: Vec<gio::SettingsSchemaSource> = dirs
            .iter()
            .filter(|dir| dir.join("gschemas.compiled").exists())
            .filter_map(|dir| {
                gio::SettingsSchemaSource::from_directory(dir, parent.as_ref(), false).ok()
            })
            .collect();
        sources.extend(parent);
        Self::new(sources, None)
    }

    /// `sources` in order; `backend` for tests (a memory backend).
    pub fn new(
        sources: Vec<gio::SettingsSchemaSource>,
        backend: Option<gio::SettingsBackend>,
    ) -> Self {
        Self {
            sources,
            backend,
            cache: RefCell::new(HashMap::new()),
        }
    }

    /// The settings of `schema`, or `None` when it is installed nowhere.
    pub fn settings(&self, schema: &str) -> Option<gio::Settings> {
        if let Some(found) = self.cache.borrow().get(schema) {
            return found.clone();
        }
        let found = self
            .sources
            .iter()
            .find_map(|source| source.lookup(schema, true))
            .map(|found| gio::Settings::new_full(&found, self.backend.as_ref(), None));
        self.cache
            .borrow_mut()
            .insert(schema.to_owned(), found.clone());
        found
    }
}

fn key_info(settings: &gio::Settings, key: &str) -> Option<(String, KeyRange)> {
    let schema = settings.settings_schema()?;
    if !schema.has_key(key) {
        return None;
    }
    let k = schema.key(key);
    Some((k.value_type().as_str().to_owned(), parse_range(&k.range())))
}

// ---------------------------------------------------------------------
// Widgets
// ---------------------------------------------------------------------

/// A built settings page and the rows on it, by `(schema, key)`
/// (`command-list` for the command editor). The page owns its editors:
/// keep it as long as its widgets are shown.
pub struct Page {
    pub page: adw::PreferencesPage,
    pub rows: Vec<(String, String, gtk::Widget)>,
    // Ownership only: the page keeps its editors alive as long as its
    // widgets are shown. The GTK tests read them through the accessors.
    pub _commands: Option<Rc<CommandEditor>>,
    pub _lists: Vec<Rc<StringListRow>>,
    pub audio: Option<Rc<AudioDevices>>,
}

impl Page {
    #[cfg(test)]
    pub fn commands(&self) -> &Option<Rc<CommandEditor>> {
        &self._commands
    }

    #[cfg(test)]
    pub fn lists(&self) -> &[Rc<StringListRow>] {
        &self._lists
    }

    #[cfg(test)]
    pub fn row(&self, schema: &str, key: &str) -> Option<&gtk::Widget> {
        self.rows
            .iter()
            .find(|(s, k, _)| s == schema && k == key)
            .map(|(_, _, w)| w)
    }
}

/// How a page reports what it did (an undo toast).
pub type Notify = Rc<dyn Fn(adw::Toast)>;

/// A page from `(settings, row)` pairs. Consecutive rows with the same
/// group share a preferences group.
pub fn build_page(rows: &[(gio::Settings, SettingsRow)], notify: &Notify) -> Page {
    let page = adw::PreferencesPage::new();
    let mut built = Vec::new();
    let mut commands = None;
    let mut lists = Vec::new();
    let mut current: Option<(String, adw::PreferencesGroup)> = None;
    for (settings, spec) in rows {
        let schema_id = settings
            .settings_schema()
            .map(|s| s.id().to_string())
            .unwrap_or_default();
        if spec.widget.as_deref() == Some("command-list") {
            let editor = CommandEditor::new(settings, &spec.title, notify);
            page.add(&editor.group);
            built.push((
                schema_id,
                "command-list".to_owned(),
                editor.group.clone().upcast(),
            ));
            commands = Some(editor);
            current = None;
            continue;
        }
        let Some(key) = spec.key.as_deref() else {
            continue;
        };
        let Some((vtype, range)) = key_info(settings, key) else {
            continue;
        };
        let Some(control) = control_for(&vtype, &range, Some(spec)) else {
            continue;
        };
        let widget = if control == Control::StringList {
            let list = StringListRow::new(settings, key, spec);
            let row = list.row.clone().upcast();
            lists.push(list);
            row
        } else {
            let Some(widget) = key_row(settings, key, spec, &vtype, &control) else {
                continue;
            };
            widget
        };
        let group = match &current {
            Some((name, group)) if *name == spec.group => group.clone(),
            _ => {
                let group = adw::PreferencesGroup::new();
                if !spec.group.is_empty() {
                    group.set_title(&spec.group);
                }
                page.add(&group);
                current = Some((spec.group.clone(), group.clone()));
                group
            }
        };
        group.add(&widget);
        built.push((schema_id, key.to_owned(), widget));
    }
    Page {
        page,
        rows: built,
        _commands: commands,
        _lists: lists,
        audio: None,
    }
}

/// One key's row, bound to the key (string lists and the command list
/// are built by [`build_page`], which keeps their editors).
pub fn key_row(
    settings: &gio::Settings,
    key: &str,
    spec: &SettingsRow,
    vtype: &str,
    control: &Control,
) -> Option<gtk::Widget> {
    let subtitle = spec.subtitle.as_str();
    Some(match control {
        Control::Switch => {
            let row = adw::SwitchRow::builder()
                .title(&spec.title)
                .subtitle(subtitle)
                .build();
            settings.bind(key, &row, "active").build();
            row.upcast()
        }
        Control::Spin {
            min,
            max,
            step,
            digits,
        } => {
            let row = adw::SpinRow::with_range(*min, *max, *step);
            row.set_title(&spec.title);
            row.set_subtitle(subtitle);
            row.set_digits(*digits);
            settings.bind(key, &row, "value").build();
            row.upcast()
        }
        Control::Choice(choices) => combo_row(settings, key, spec, vtype, choices)?.upcast(),
        Control::Entry => entry_row(settings, key, &spec.title).upcast(),
        Control::FractionList => fraction_list_row(settings, key, spec).upcast(),
        Control::StringList | Control::CommandList => return None,
    })
}

fn choice_variant(vtype: &str, value: &str) -> Option<glib::Variant> {
    Some(match vtype {
        "s" => value.to_variant(),
        "y" => value.parse::<u8>().ok()?.to_variant(),
        "n" => value.parse::<i16>().ok()?.to_variant(),
        "q" => value.parse::<u16>().ok()?.to_variant(),
        "i" => value.parse::<i32>().ok()?.to_variant(),
        "u" => value.parse::<u32>().ok()?.to_variant(),
        "x" => value.parse::<i64>().ok()?.to_variant(),
        "t" => value.parse::<u64>().ok()?.to_variant(),
        _ => return None,
    })
}

fn combo_row(
    settings: &gio::Settings,
    key: &str,
    spec: &SettingsRow,
    vtype: &str,
    choices: &[(String, String)],
) -> Option<adw::ComboRow> {
    let values: Vec<glib::Variant> = choices
        .iter()
        .map(|(value, _)| choice_variant(vtype, value))
        .collect::<Option<_>>()?;
    let labels: Vec<&str> = choices.iter().map(|(_, label)| label.as_str()).collect();
    let row = adw::ComboRow::builder()
        .title(&spec.title)
        .subtitle(&spec.subtitle)
        .model(&gtk::StringList::new(&labels))
        .build();
    let (get, set) = (values.clone(), values);
    settings
        .bind(key, &row, "selected")
        .mapping(move |variant, _| {
            let index = get
                .iter()
                .position(|v| v == variant)
                .map_or(gtk::INVALID_LIST_POSITION, |i| i as u32);
            Some(index.to_value())
        })
        .set_mapping(move |value, _| {
            let index = value.get::<u32>().ok()?;
            set.get(index as usize).cloned()
        })
        .build();
    Some(row)
}

/// A string key, written when the row's apply button (or Enter) is
/// pressed, and following outside changes while it is not being edited.
fn entry_row(settings: &gio::Settings, key: &str, title: &str) -> adw::EntryRow {
    let row = adw::EntryRow::builder()
        .title(title)
        .show_apply_button(true)
        .text(settings.string(key).as_str())
        .build();
    {
        let (settings, key) = (settings.clone(), key.to_owned());
        row.connect_apply(move |row| {
            let _ = settings.set_string(&key, &row.text());
        });
    }
    let weak = row.downgrade();
    settings.connect_changed(Some(key), move |settings, key| {
        let Some(row) = weak.upgrade() else { return };
        let value = settings.string(key);
        if row.text() != value && !row.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
            row.set_text(&value);
        }
    });
    row
}

/// `0.25, 0.5` (or with spaces alone) as fractions above 0 and up to 1;
/// `None` when it names none or anything else.
pub fn parse_fractions(text: &str) -> Option<Vec<f64>> {
    let list = text
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .map(|word| word.parse::<f64>().ok().filter(|n| *n > 0.0 && *n <= 1.0))
        .collect::<Option<Vec<f64>>>()?;
    (!list.is_empty()).then_some(list)
}

fn fractions_text(settings: &gio::Settings, key: &str) -> String {
    settings
        .value(key)
        .get::<Vec<f64>>()
        .unwrap_or_default()
        .iter()
        .map(f64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// An `ad` key of fractions, written like [`entry_row`]. Text that is
/// not a list of them is marked and not written.
fn fraction_list_row(settings: &gio::Settings, key: &str, spec: &SettingsRow) -> adw::EntryRow {
    let row = adw::EntryRow::builder()
        .title(&spec.title)
        .tooltip_text(&spec.subtitle)
        .show_apply_button(true)
        .text(fractions_text(settings, key))
        .build();
    row.connect_changed(|row| row.remove_css_class("error"));
    {
        let (settings, key) = (settings.clone(), key.to_owned());
        row.connect_apply(move |row| match parse_fractions(&row.text()) {
            Some(list) => {
                let _ = settings.set_value(&key, &list.to_variant());
            }
            None => row.add_css_class("error"),
        });
    }
    let weak = row.downgrade();
    settings.connect_changed(Some(key), move |settings, key| {
        let Some(row) = weak.upgrade() else { return };
        if !row.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
            row.set_text(&fractions_text(settings, key));
        }
    });
    row
}

/// An `as` key as an expander: one row per item with a remove button,
/// and an entry row that adds one.
pub struct StringListRow {
    pub row: adw::ExpanderRow,
    pub add: adw::EntryRow,
    items: RefCell<Vec<adw::ActionRow>>,
    settings: gio::Settings,
    key: String,
}

impl StringListRow {
    pub fn new(settings: &gio::Settings, key: &str, spec: &SettingsRow) -> Rc<Self> {
        let row = adw::ExpanderRow::builder()
            .title(&spec.title)
            .subtitle(&spec.subtitle)
            .build();
        let add = adw::EntryRow::builder()
            .title("Add…")
            .show_apply_button(true)
            .build();
        row.add_row(&add);
        let this = Rc::new(Self {
            row,
            add,
            items: RefCell::new(Vec::new()),
            settings: settings.clone(),
            key: key.to_owned(),
        });
        {
            let weak = Rc::downgrade(&this);
            this.add.connect_apply(move |entry| {
                let Some(this) = weak.upgrade() else { return };
                let text = entry.text().trim().to_owned();
                if text.is_empty() {
                    return;
                }
                let mut list = this.values();
                if !list.contains(&text) {
                    list.push(text);
                    this.store(&list);
                }
                entry.set_text("");
            });
        }
        {
            let weak = Rc::downgrade(&this);
            settings.connect_changed(Some(key), move |_, _| {
                if let Some(this) = weak.upgrade() {
                    this.fill();
                }
            });
        }
        this.fill();
        this
    }

    pub fn values(&self) -> Vec<String> {
        self.settings
            .strv(&self.key)
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    fn store(&self, list: &[String]) {
        let list: Vec<&str> = list.iter().map(String::as_str).collect();
        let _ = self.settings.set_strv(&self.key, list.as_slice());
    }

    fn fill(self: &Rc<Self>) {
        for old in self.items.borrow_mut().drain(..) {
            self.row.remove(&old);
        }
        let values = self.values();
        // The add row stays last: take it out and put it back.
        self.row.remove(&self.add);
        for value in &values {
            let item = adw::ActionRow::builder().title(value).build();
            let remove = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Remove")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            remove.update_property(&[gtk::accessible::Property::Label(&format!("Remove {value}"))]);
            let (weak, value) = (Rc::downgrade(self), value.clone());
            remove.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    let mut list = this.values();
                    list.retain(|v| *v != value);
                    this.store(&list);
                }
            });
            item.add_suffix(&remove);
            self.row.add_row(&item);
            self.items.borrow_mut().push(item);
        }
        self.row.add_row(&self.add);
    }
}

/// Custom Command Menu's command list: one expander per command with
/// its name, command, icon and visibility, moved up or down, removed
/// with an undo toast, or added at the end.
pub struct CommandEditor {
    pub group: adw::PreferencesGroup,
    pub add: gtk::Button,
    settings: gio::Settings,
    model: RefCell<Vec<Command>>,
    rows: RefCell<Vec<adw::ExpanderRow>>,
    expanded: Cell<Option<usize>>,
    notify: Notify,
}

impl CommandEditor {
    pub fn new(settings: &gio::Settings, title: &str, notify: &Notify) -> Rc<Self> {
        let group = adw::PreferencesGroup::builder()
            .title(title)
            .description(
                "Shown in the top bar menu in this order. The name “---” makes a separator, \
                 “---Text” starts a section called Text, a name starting with “*” joins \
                 the entry above it, and “$(command)” in a name shows the command’s output.",
            )
            .build();
        let add = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text("Add Command")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        group.set_header_suffix(Some(&add));
        let this = Rc::new(Self {
            group,
            add,
            settings: settings.clone(),
            model: RefCell::new(read_commands(settings)),
            rows: RefCell::new(Vec::new()),
            expanded: Cell::new(None),
            notify: notify.clone(),
        });
        {
            let weak = Rc::downgrade(&this);
            this.add.connect_clicked(move |_| {
                let Some(this) = weak.upgrade() else { return };
                let index = {
                    let mut model = this.model.borrow_mut();
                    model.push(Command {
                        label: "New Command".into(),
                        ..Command::default()
                    });
                    model.len() - 1
                };
                this.expanded.set(Some(index));
                this.commit(true);
            });
        }
        {
            // Another writer (dconf, gsettings, a second window): show
            // what is stored now. Our own writes read back unchanged.
            let weak = Rc::downgrade(&this);
            let pending = Rc::new(Cell::new(false));
            settings.connect_changed(None, move |_, key| {
                if !(key.starts_with("command") || key == "command-order") || pending.get() {
                    return;
                }
                pending.set(true);
                let (weak, pending) = (weak.clone(), pending.clone());
                glib::idle_add_local_once(move || {
                    pending.set(false);
                    let Some(this) = weak.upgrade() else { return };
                    let stored = read_commands(&this.settings);
                    if *this.model.borrow() != stored {
                        *this.model.borrow_mut() = stored;
                        this.rebuild();
                    }
                });
            });
        }
        this.rebuild();
        this
    }

    #[cfg(test)]
    pub fn commands(&self) -> Vec<Command> {
        self.model.borrow().clone()
    }

    /// Store the model; rebuild the rows when the list itself changed.
    fn commit(self: &Rc<Self>, rebuild: bool) {
        write_commands(&self.settings, &self.model.borrow());
        if rebuild {
            self.rebuild();
        }
    }

    fn rebuild(self: &Rc<Self>) {
        for old in self.rows.borrow_mut().drain(..) {
            self.group.remove(&old);
        }
        let model = self.model.borrow().clone();
        self.add.set_sensitive(model.len() < COMMAND_SLOTS as usize);
        for (index, command) in model.iter().enumerate() {
            let row = self.command_row(index, command, model.len());
            self.group.add(&row);
            self.rows.borrow_mut().push(row);
        }
    }

    fn edit(self: &Rc<Self>, index: usize, change: impl FnOnce(&mut Command)) {
        if let Some(command) = self.model.borrow_mut().get_mut(index) {
            change(command);
        }
        self.commit(false);
        if let (Some(row), Some(command)) = (
            self.rows.borrow().get(index),
            self.model.borrow().get(index),
        ) {
            row.set_title(&command_title(command));
            row.set_subtitle(&command.command);
        }
    }

    fn command_row(
        self: &Rc<Self>,
        index: usize,
        command: &Command,
        len: usize,
    ) -> adw::ExpanderRow {
        let row = adw::ExpanderRow::builder()
            .title(command_title(command))
            .subtitle(&command.command)
            .expanded(self.expanded.get() == Some(index))
            .build();
        // Commands can hold markup-like text; show it as typed.
        row.set_use_markup(false);
        {
            let weak = Rc::downgrade(self);
            row.connect_expanded_notify(move |row| {
                if let Some(this) = weak.upgrade() {
                    if row.is_expanded() {
                        this.expanded.set(Some(index));
                    } else if this.expanded.get() == Some(index) {
                        this.expanded.set(None);
                    }
                }
            });
        }
        let field = |title: &str, value: &str, set: fn(&mut Command, String)| {
            let entry = adw::EntryRow::builder()
                .title(title)
                .text(value)
                .show_apply_button(true)
                .build();
            let weak = Rc::downgrade(self);
            entry.connect_apply(move |entry| {
                if let Some(this) = weak.upgrade() {
                    let text = entry.text().to_string();
                    this.edit(index, |c| set(c, text));
                }
            });
            row.add_row(&entry);
        };
        field("Name", &command.label, |c, v| c.label = v);
        field("Command", &command.command, |c, v| c.command = v);
        field("Icon Name", &command.icon, |c, v| c.icon = v);
        let visible = adw::SwitchRow::builder()
            .title("Show in Menu")
            .active(command.visible)
            .build();
        {
            let weak = Rc::downgrade(self);
            visible.connect_active_notify(move |switch| {
                if let Some(this) = weak.upgrade() {
                    let on = switch.is_active();
                    this.edit(index, |c| c.visible = on);
                }
            });
        }
        row.add_row(&visible);

        let actions = adw::ActionRow::new();
        let button = |icon: &str, tip: &str, sensitive: bool| {
            let b = gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tip)
                .valign(gtk::Align::Center)
                .sensitive(sensitive)
                .css_classes(["flat"])
                .build();
            actions.add_suffix(&b);
            b
        };
        let up = button("go-up-symbolic", "Move Up", index > 0);
        let down = button("go-down-symbolic", "Move Down", index + 1 < len);
        let remove = button("user-trash-symbolic", "Remove", true);
        remove.add_css_class("error");
        for (b, delta) in [(&up, -1isize), (&down, 1)] {
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                let Some(this) = weak.upgrade() else { return };
                let to = index as isize + delta;
                {
                    let mut model = this.model.borrow_mut();
                    if to < 0 || to as usize >= model.len() {
                        return;
                    }
                    model.swap(index, to as usize);
                }
                this.expanded.set(Some(to as usize));
                this.commit(true);
            });
        }
        {
            let weak = Rc::downgrade(self);
            remove.connect_clicked(move |_| {
                let Some(this) = weak.upgrade() else { return };
                let removed = this.model.borrow_mut().remove(index);
                this.expanded.set(None);
                this.commit(true);
                let toast = adw::Toast::builder()
                    .title(format!("“{}” removed", command_title(&removed)))
                    .button_label("Undo")
                    .build();
                let weak = Rc::downgrade(&this);
                toast.connect_button_clicked(move |_| {
                    let Some(this) = weak.upgrade() else { return };
                    {
                        let mut model = this.model.borrow_mut();
                        let at = index.min(model.len());
                        model.insert(at, removed.clone());
                    }
                    this.commit(true);
                });
                (this.notify)(toast);
            });
        }
        row.add_row(&actions);
        row
    }
}

fn command_title(command: &Command) -> String {
    if command.label.is_empty() {
        "Untitled Command".to_owned()
    } else {
        command.label.clone()
    }
}

/// The sound outputs: each one's menu name (empty keeps the original)
/// and whether the sound menu lists it.
pub struct AudioDevices {
    pub group: adw::PreferencesGroup,
    settings: gio::Settings,
    shown: RefCell<Vec<(String, adw::EntryRow, gtk::Switch)>>,
    empty: adw::ActionRow,
}

impl AudioDevices {
    pub fn new(settings: &gio::Settings) -> Rc<Self> {
        let group = adw::PreferencesGroup::builder()
            .title("Sound Outputs")
            .description(
                "Hidden outputs are left out of the sound menu in Quick Settings; the output \
                 in use is always listed. A name replaces the output’s own name there.",
            )
            .build();
        let empty = adw::ActionRow::builder()
            .title("No Outputs Seen Yet")
            .subtitle("Outputs appear here once the sound menu has listed them")
            .build();
        let this = Rc::new(Self {
            group,
            settings: settings.clone(),
            shown: RefCell::new(Vec::new()),
            empty,
        });
        let weak = Rc::downgrade(&this);
        settings.connect_changed(None, move |_, key| {
            if matches!(
                key,
                "available-output-names" | "excluded-output-names" | "output-names-map"
            ) {
                if let Some(this) = weak.upgrade() {
                    this.update();
                }
            }
        });
        this.update();
        this
    }

    fn read(&self) -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let strv = |key| -> Vec<String> {
            self.settings
                .strv(key)
                .iter()
                .map(|s| s.to_string())
                .collect()
        };
        let renamed: HashMap<String, String> = self
            .settings
            .value("output-names-map")
            .get()
            .unwrap_or_default();
        (
            strv("available-output-names"),
            strv("excluded-output-names"),
            renamed,
        )
    }

    /// The rows, by output name.
    #[cfg(test)]
    pub fn rows(&self) -> Vec<(String, adw::EntryRow, gtk::Switch)> {
        self.shown.borrow().clone()
    }

    fn update(self: &Rc<Self>) {
        let (available, excluded, renamed) = self.read();
        let names = output_names(&available, &excluded, &renamed);
        let same = self
            .shown
            .borrow()
            .iter()
            .map(|(n, _, _)| n)
            .eq(names.iter());
        if same && !names.is_empty() {
            // Update in place, so focus stays where it is.
            for (name, entry, switch) in self.shown.borrow().iter() {
                switch.set_active(!excluded.contains(name));
                let text = renamed.get(name).cloned().unwrap_or_default();
                if entry.text() != text
                    && !entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN)
                {
                    entry.set_text(&text);
                }
            }
            return;
        }
        for (_, entry, _) in self.shown.borrow_mut().drain(..) {
            self.group.remove(&entry);
        }
        if self.empty.parent().is_some() {
            self.group.remove(&self.empty);
        }
        if names.is_empty() {
            self.group.add(&self.empty);
        }
        for name in names {
            let entry = adw::EntryRow::builder()
                .title(&name)
                .text(renamed.get(&name).map(String::as_str).unwrap_or(""))
                .show_apply_button(true)
                .build();
            let switch = gtk::Switch::builder()
                .valign(gtk::Align::Center)
                .active(!excluded.contains(&name))
                .tooltip_text("Show in Sound Menu")
                .build();
            switch.update_property(&[gtk::accessible::Property::Label(&format!(
                "Show {name} in the sound menu"
            ))]);
            entry.add_suffix(&switch);
            {
                let (settings, name) = (self.settings.clone(), name.clone());
                entry.connect_apply(move |entry| {
                    let mut map: HashMap<String, String> =
                        settings.value("output-names-map").get().unwrap_or_default();
                    let text = entry.text().trim().to_owned();
                    if text.is_empty() {
                        map.remove(&name);
                    } else {
                        map.insert(name.clone(), text);
                    }
                    let _ = settings.set_value("output-names-map", &map.to_variant());
                });
            }
            {
                let (settings, name) = (self.settings.clone(), name.clone());
                switch.connect_active_notify(move |switch| {
                    let mut list: Vec<String> = settings
                        .strv("excluded-output-names")
                        .iter()
                        .map(|s| s.to_string())
                        .collect();
                    let hidden = list.contains(&name);
                    if switch.is_active() == hidden {
                        list.retain(|n| *n != name);
                        if !switch.is_active() {
                            list.push(name.clone());
                        }
                        let list: Vec<&str> = list.iter().map(String::as_str).collect();
                        let _ = settings.set_strv("excluded-output-names", list.as_slice());
                    }
                });
            }
            self.group.add(&entry);
            self.shown.borrow_mut().push((name, entry, switch));
        }
    }
}

/// A built-in's settings page, or `None` when it has no settings or
/// none of its schemas is installed.
pub fn builtin_page(store: &Store, builtin: &Builtin, notify: &Notify) -> Option<Page> {
    let rows: Vec<(gio::Settings, SettingsRow)> = builtin
        .rows
        .iter()
        .filter_map(|(schema, row)| Some((store.settings(schema)?, row.clone())))
        .collect();
    let mut page = build_page(&rows, notify);
    if builtin.audio_devices {
        let settings = store.settings(builtin.schema)?;
        let devices = AudioDevices::new(&settings);
        page.page.add(&devices.group);
        page.rows.push((
            builtin.schema.to_owned(),
            "output-names".to_owned(),
            devices.group.clone().upcast(),
        ));
        page.audio = Some(devices);
    }
    (!page.rows.is_empty()).then_some(page)
}

/// An extension's settings page from its manifest's `[settings]` table:
/// the declared rows, or with none, every key of the schema the window
/// can edit. `None` when the schema is not installed or nothing on it
/// can be shown.
pub fn extension_page(store: &Store, spec: &SettingsSpec, notify: &Notify) -> Option<Page> {
    let settings = store.settings(&spec.schema)?;
    let rows = if spec.rows.is_empty() {
        let schema = settings.settings_schema()?;
        let keys: Vec<(String, String, KeyRange, String)> = schema
            .list_keys()
            .iter()
            .map(|key| {
                let k = schema.key(key);
                (
                    key.to_string(),
                    k.value_type().as_str().to_owned(),
                    parse_range(&k.range()),
                    k.summary().map(|s| s.to_string()).unwrap_or_default(),
                )
            })
            .collect();
        generic_rows(&keys)
    } else {
        spec.rows.clone()
    };
    let rows: Vec<(gio::Settings, SettingsRow)> =
        rows.into_iter().map(|r| (settings.clone(), r)).collect();
    let page = build_page(&rows, notify);
    (!page.rows.is_empty()).then_some(page)
}

/// A built-in's row on the main page: its switch, bound to the key the
/// shell watches, and a settings button when it has a page.
pub fn builtin_row(
    store: &Store,
    builtin: &Builtin,
    open: Option<Rc<dyn Fn()>>,
) -> Option<(adw::ActionRow, Option<gtk::Switch>)> {
    let settings = store.settings(builtin.schema)?;
    if builtin.toggle.is_none() && open.is_none() {
        // Nothing to switch and none of its keys installed.
        return None;
    }
    let row = adw::ActionRow::builder()
        .title(builtin.title)
        .subtitle(builtin.description)
        .build();
    if let Some(open) = open {
        let button = settings_button(builtin.title);
        button.connect_clicked(move |_| open());
        row.add_suffix(&button);
        if builtin.toggle.is_none() {
            row.set_activatable_widget(Some(&button));
        }
    }
    let switch = match builtin.toggle {
        Some(key) if settings.settings_schema()?.has_key(key) => {
            let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
            switch.update_property(&[gtk::accessible::Property::Label(&format!(
                "Turn on {}",
                builtin.title
            ))]);
            settings.bind(key, &switch, "active").build();
            row.add_suffix(&switch);
            row.set_activatable_widget(Some(&switch));
            Some(switch)
        }
        Some(_) => return None,
        None => None,
    };
    Some((row, switch))
}

/// The gear button that opens a settings page.
pub fn settings_button(name: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name("emblem-system-symbolic")
        .tooltip_text(format!("{name} Settings"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    button
}

/// A navigation page holding `page` under its own header bar.
pub fn subpage(title: &str, tag: &str, page: &adw::PreferencesPage) -> adw::NavigationPage {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(page));
    let nav = adw::NavigationPage::new(&view, title);
    nav.set_tag(Some(tag));
    nav
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The GTK tests (tests/extension_settings.rs) call these accessors
    /// and read these fields; this unit-test build does not, so name
    /// them here rather than allow dead code.
    #[test]
    fn gtk_test_accessors_are_named() {
        let _ = Page::row;
        let _ = CommandEditor::commands;
        let _ = AudioDevices::rows;
        let _ = Page::commands;
        let _ = Page::lists;
    }

    fn choice(value: &str, label: &str) -> SettingsChoice {
        SettingsChoice {
            value: value.into(),
            label: label.into(),
        }
    }

    #[test]
    fn types_map_to_widgets() {
        assert_eq!(
            control_for("b", &KeyRange::Any, None),
            Some(Control::Switch)
        );
        assert_eq!(control_for("s", &KeyRange::Any, None), Some(Control::Entry));
        assert_eq!(
            control_for("as", &KeyRange::Any, None),
            Some(Control::StringList)
        );
        assert_eq!(
            control_for("i", &KeyRange::Any, None),
            Some(Control::Spin {
                min: f64::from(i32::MIN),
                max: f64::from(i32::MAX),
                step: 1.0,
                digits: 0
            })
        );
        assert_eq!(
            control_for("d", &KeyRange::Range(0.0, 1.0), None),
            Some(Control::Spin {
                min: 0.0,
                max: 1.0,
                step: 0.05,
                digits: 2
            })
        );
        // Tuples, dictionaries and flags have no generic widget.
        for t in ["(sssb)", "a{ss}", "a{sas}", "ai"] {
            assert_eq!(control_for(t, &KeyRange::Any, None), None, "{t}");
        }
        assert_eq!(control_for("as", &KeyRange::Other, None), None);
    }

    #[test]
    fn enums_become_choices_labelled_by_the_manifest_or_their_nicks() {
        let nicks = KeyRange::Enum(vec!["TOP".into(), "BOTTOM".into(), "only-active".into()]);
        assert_eq!(
            control_for("s", &nicks, None),
            Some(Control::Choice(vec![
                ("TOP".into(), "Top".into()),
                ("BOTTOM".into(), "Bottom".into()),
                ("only-active".into(), "Only active".into()),
            ]))
        );
        let mut r = row("dock-position", "Position", "", "");
        r.choices = vec![
            choice("BOTTOM", "Bottom Edge"),
            choice("NOPE", "Not a nick"),
        ];
        assert_eq!(
            control_for("s", &nicks, Some(&r)),
            Some(Control::Choice(vec![(
                "BOTTOM".into(),
                "Bottom Edge".into()
            )]))
        );
    }

    #[test]
    fn integers_with_choices_are_combos_within_their_range() {
        let mut r = row("menuoptions-setting", "Top Bar Button", "", "");
        r.choices = vec![
            choice("0", "Commands"),
            choice("2", "Icon"),
            choice("x", "bad"),
            choice("9", "out of range"),
        ];
        assert_eq!(
            control_for("i", &KeyRange::Range(0.0, 2.0), Some(&r)),
            Some(Control::Choice(vec![
                ("0".into(), "Commands".into()),
                ("2".into(), "Icon".into()),
            ]))
        );
        // A string key with declared choices is a combo too.
        assert!(matches!(
            control_for("s", &KeyRange::Any, Some(&r)),
            Some(Control::Choice(_))
        ));
    }

    #[test]
    fn spin_bounds_narrow_to_the_key_and_the_row() {
        let r = with_bounds(row("port", "Port", "", ""), 0.0, 70000.0, 1.0);
        assert_eq!(
            control_for("i", &KeyRange::Range(1.0, 65535.0), Some(&r)),
            Some(Control::Spin {
                min: 1.0,
                max: 65535.0,
                step: 1.0,
                digits: 0
            })
        );
        let r = with_bounds(row("sigma", "Strength", "", ""), 0.0, 50.0, 1.0);
        assert!(matches!(
            control_for("i", &KeyRange::Range(0.0, 200.0), Some(&r)),
            Some(Control::Spin { max, .. }) if max == 50.0
        ));
        assert!(matches!(
            control_for("u", &KeyRange::Any, None),
            Some(Control::Spin { min, .. }) if min == 0.0
        ));
        let r = with_bounds(row("brightness", "B", "", ""), 0.0, 1.0, 0.1);
        assert!(matches!(
            control_for("d", &KeyRange::Any, Some(&r)),
            Some(Control::Spin { digits: 1, .. })
        ));
    }

    #[test]
    fn a_declared_widget_must_fit_the_type() {
        let mut r = row("k", "K", "", "");
        r.widget = Some("switch".into());
        assert_eq!(control_for("s", &KeyRange::Any, Some(&r)), None);
        r.widget = Some("string-list".into());
        assert_eq!(control_for("i", &KeyRange::Any, Some(&r)), None);
        r.widget = Some("entry".into());
        assert_eq!(
            control_for("s", &KeyRange::Any, Some(&r)),
            Some(Control::Entry)
        );
        r.widget = Some("combo".into());
        assert_eq!(
            control_for("s", &KeyRange::Any, Some(&r)),
            None,
            "no choices"
        );
        r.widget = Some("command-list".into());
        assert_eq!(
            control_for("(sssb)", &KeyRange::Any, Some(&r)),
            Some(Control::CommandList)
        );
    }

    #[test]
    fn fraction_lists_parse_and_need_their_widget() {
        assert_eq!(parse_fractions("0.25, 0.5 1"), Some(vec![0.25, 0.5, 1.0]));
        for bad in ["", " , ", "0", "-0.5", "1.01", "50%", "inf", "NaN"] {
            assert_eq!(parse_fractions(bad), None, "{bad:?}");
        }
        let r = with_widget(row("k", "K", "", ""), "fraction-list");
        assert_eq!(
            control_for("ad", &KeyRange::Any, Some(&r)),
            Some(Control::FractionList)
        );
        assert_eq!(control_for("as", &KeyRange::Any, Some(&r)), None);
        // An extension's own `ad` key could hold any numbers.
        assert_eq!(control_for("ad", &KeyRange::Any, None), None);
    }

    #[test]
    fn ranges_parse_from_gsettings_variants() {
        let any = ("type", "b".to_variant()).to_variant();
        assert_eq!(parse_range(&any), KeyRange::Any);
        let nicks = vec!["a", "b"];
        let e = ("enum", nicks.to_variant()).to_variant();
        assert_eq!(
            parse_range(&e),
            KeyRange::Enum(vec!["a".into(), "b".into()])
        );
        let r = ("range", (1i32, 65535i32).to_variant()).to_variant();
        assert_eq!(parse_range(&r), KeyRange::Range(1.0, 65535.0));
        let d = ("range", (0.0f64, 1.0f64).to_variant()).to_variant();
        assert_eq!(parse_range(&d), KeyRange::Range(0.0, 1.0));
        let f = ("flags", nicks.to_variant()).to_variant();
        assert_eq!(parse_range(&f), KeyRange::Other);
    }

    #[test]
    fn generic_rows_skip_what_cannot_be_edited_and_sort_by_key() {
        let keys = vec![
            (
                "port".into(),
                "i".into(),
                KeyRange::Range(1.0, 65535.0),
                "Sharing web interface and API port".into(),
            ),
            (
                "command1".into(),
                "(sssb)".into(),
                KeyRange::Any,
                String::new(),
            ),
            (
                "icon-name".into(),
                "s".into(),
                KeyRange::Any,
                "\"custom icon\"".into(),
            ),
            ("flags".into(), "as".into(), KeyRange::Other, String::new()),
            (
                "enable-tooltip".into(),
                "b".into(),
                KeyRange::Any,
                String::new(),
            ),
        ];
        let rows = generic_rows(&keys);
        let got: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.key.as_deref().unwrap(), r.title.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("enable-tooltip", "Enable tooltip"),
                ("icon-name", "Custom icon"),
                ("port", "Sharing web interface and API port"),
            ]
        );
    }

    fn cmd(label: &str, command: &str) -> Command {
        Command {
            label: label.into(),
            command: command.into(),
            ..Command::default()
        }
    }

    #[test]
    fn commands_follow_the_order_and_skip_empty_slots() {
        let mut slots = BTreeMap::new();
        slots.insert(1, cmd("One", "a"));
        slots.insert(2, Command::default());
        slots.insert(3, cmd("Three", "c"));
        slots.insert(
            4,
            Command {
                visible: false,
                ..cmd("Hidden", "d")
            },
        );
        // Order lists 3 first, a duplicate and an out-of-range slot.
        let got = commands_from(&[3, 3, 0, 120, 1], &slots);
        let labels: Vec<&str> = got.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Three", "One", "Hidden"],
            "hidden ones stay editable"
        );
        assert_eq!(ordered_slots(&[]).len(), COMMAND_SLOTS as usize);
    }

    #[test]
    fn slot_values_pack_commands_first_then_blank_slots() {
        let values = slot_values(&[cmd("A", "a"), cmd("B", "b")]);
        assert_eq!(values.len(), COMMAND_SLOTS as usize);
        assert_eq!(values[1].label, "B");
        assert!(values[2..].iter().all(|c| c.is_blank() && c.visible));
    }

    #[test]
    fn output_names_list_seen_outputs_then_hidden_or_renamed_ones() {
        let renamed: HashMap<String, String> = [("Old – USB".to_owned(), "Desk".to_owned())].into();
        let names = output_names(
            &["Speakers – Built-in".into(), "HDMI – GPU".into()],
            &["HDMI – GPU".into(), "Gone – BT".into()],
            &renamed,
        );
        assert_eq!(
            names,
            [
                "Speakers – Built-in",
                "HDMI – GPU",
                "Gone – BT",
                "Old – USB"
            ]
        );
    }

    #[test]
    fn every_builtin_row_names_a_key_of_its_schema() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let xml = std::fs::read_to_string(path).unwrap();
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let keys_of = |schema: &str| -> Vec<String> {
            doc.descendants()
                .filter(|n| n.has_tag_name("schema") && n.attribute("id") == Some(schema))
                .flat_map(|n| n.children().filter(|k| k.has_tag_name("key")))
                .filter_map(|k| k.attribute("name").map(str::to_owned))
                .collect()
        };
        for b in builtins() {
            let keys = keys_of(b.schema);
            assert!(!keys.is_empty(), "{}: schema {} missing", b.id, b.schema);
            if let Some(toggle) = b.toggle {
                assert!(keys.contains(&toggle.to_owned()), "{}: {toggle}", b.id);
            }
            for (schema, r) in &b.rows {
                let key = r.key.as_deref().unwrap();
                assert!(
                    keys_of(schema).contains(&key.to_owned()),
                    "{}: {schema} {key}",
                    b.id
                );
            }
        }
    }
}
