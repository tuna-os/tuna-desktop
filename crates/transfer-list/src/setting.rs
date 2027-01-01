//! The settings that can be carried, and the values each may have.
//!
//! No key here holds a command or a file path. Adding one is a reviewed
//! change.

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::{short, Installed, Why};

/// The most input sources or keyboard options in one value.
const MAX_ENTRIES: usize = 32;
/// The most pinned apps.
const MAX_PINNED: usize = 100;

enum Rule {
    OneOf(&'static [&'static str]),
    Real(f64, f64),
    Whole(i32, i32),
    Switch,
    Sources,
    XkbOptions,
    ButtonLayout,
    DesktopIds,
}

/// A GSettings key that can be carried.
pub struct Key {
    pub schema: &'static str,
    pub name: &'static str,
    /// What the person sees.
    pub title: &'static str,
    rule: Rule,
    /// Where GNOME keeps it, when an extension does: `(uuid, schema)`.
    pub gnome: Option<(&'static str, &'static str)>,
}

const fn key(schema: &'static str, name: &'static str, title: &'static str, rule: Rule) -> Key {
    Key {
        schema,
        name,
        title,
        rule,
        gnome: None,
    }
}

/// A key an extension's equivalent has, under the same name.
const fn extension_key(
    uuid: &'static str,
    source: &'static str,
    schema: &'static str,
    name: &'static str,
    title: &'static str,
    rule: Rule,
) -> Key {
    Key {
        schema,
        name,
        title,
        rule,
        gnome: Some((uuid, source)),
    }
}

const fn dock(name: &'static str, title: &'static str, rule: Rule) -> Key {
    extension_key(
        "dash-to-dock@micxgx.gmail.com",
        "org.gnome.shell.extensions.dash-to-dock",
        "org.tuna.shell.dock",
        name,
        title,
        rule,
    )
}

const fn caffeine(name: &'static str, title: &'static str, rule: Rule) -> Key {
    extension_key(
        "caffeine@patapon.info",
        "org.gnome.shell.extensions.caffeine",
        "org.tuna.shell.caffeine",
        name,
        title,
        rule,
    )
}

const fn blur(
    source: &'static str,
    schema: &'static str,
    name: &'static str,
    title: &'static str,
    rule: Rule,
) -> Key {
    extension_key("blur-my-shell@aunetx", source, schema, name, title, rule)
}

const INTERFACE: &str = "org.gnome.desktop.interface";
const INPUT_SOURCES: &str = "org.gnome.desktop.input-sources";
const TOUCHPAD: &str = "org.gnome.desktop.peripherals.touchpad";
const WM: &str = "org.gnome.desktop.wm.preferences";

/// Every key that can be carried.
pub static KEYS: [Key; 42] = [
    key(
        INTERFACE,
        "color-scheme",
        "Light or dark style",
        Rule::OneOf(&["default", "prefer-dark", "prefer-light"]),
    ),
    key(
        INTERFACE,
        "accent-color",
        "Accent color",
        Rule::OneOf(&[
            "blue", "teal", "green", "yellow", "orange", "red", "pink", "purple", "slate",
        ]),
    ),
    key(
        INTERFACE,
        "text-scaling-factor",
        "Text size",
        Rule::Real(0.5, 3.0),
    ),
    key(
        INTERFACE,
        "clock-format",
        "Clock format",
        Rule::OneOf(&["24h", "12h"]),
    ),
    key(
        INTERFACE,
        "cursor-size",
        "Pointer size",
        Rule::Whole(16, 128),
    ),
    key(
        INPUT_SOURCES,
        "sources",
        "Keyboard layouts and input methods",
        Rule::Sources,
    ),
    key(
        INPUT_SOURCES,
        "xkb-options",
        "Keyboard options",
        Rule::XkbOptions,
    ),
    key(
        TOUCHPAD,
        "natural-scroll",
        "Touchpad natural scrolling",
        Rule::Switch,
    ),
    key(TOUCHPAD, "tap-to-click", "Tap to click", Rule::Switch),
    key(WM, "button-layout", "Title bar buttons", Rule::ButtonLayout),
    key(
        WM,
        "num-workspaces",
        "Number of workspaces",
        Rule::Whole(1, 36),
    ),
    key(
        "org.gnome.mutter",
        "dynamic-workspaces",
        "Add workspaces as needed",
        Rule::Switch,
    ),
    key(
        "org.gnome.shell",
        "favorite-apps",
        "Pinned apps",
        Rule::DesktopIds,
    ),
    key(
        INTERFACE,
        "show-battery-percentage",
        "Battery percentage",
        Rule::Switch,
    ),
    key(INTERFACE, "enable-hot-corners", "Hot corner", Rule::Switch),
    key(
        INTERFACE,
        "clock-show-weekday",
        "Weekday in the clock",
        Rule::Switch,
    ),
    key(
        INTERFACE,
        "clock-show-seconds",
        "Seconds in the clock",
        Rule::Switch,
    ),
    key(
        "org.gnome.settings-daemon.plugins.color",
        "night-light-enabled",
        "Night Light",
        Rule::Switch,
    ),
    dock(
        "dock-position",
        "Dock position",
        Rule::OneOf(&["TOP", "RIGHT", "BOTTOM", "LEFT"]),
    ),
    dock("dock-fixed", "Dock always shown", Rule::Switch),
    dock("autohide", "Dock hides itself", Rule::Switch),
    dock("intellihide", "Dock dodges windows", Rule::Switch),
    dock(
        "intellihide-mode",
        "Which windows the dock dodges",
        Rule::OneOf(&[
            "ALL_WINDOWS",
            "FOCUS_APPLICATION_WINDOWS",
            "MAXIMIZED_WINDOWS",
            "ALWAYS_ON_TOP",
        ]),
    ),
    dock("extend-height", "Dock as a panel", Rule::Switch),
    dock("dash-max-icon-size", "Dock icon size", Rule::Whole(16, 128)),
    dock("show-trash", "Trash in the dock", Rule::Switch),
    dock("show-mounts", "Drives in the dock", Rule::Switch),
    dock("show-running", "Running apps in the dock", Rule::Switch),
    dock("show-favorites", "Pinned apps in the dock", Rule::Switch),
    dock(
        "show-show-apps-button",
        "Show Apps button in the dock",
        Rule::Switch,
    ),
    dock("show-apps-at-top", "Show Apps button first", Rule::Switch),
    dock("multi-monitor", "Dock on every screen", Rule::Switch),
    dock(
        "click-action",
        "Clicking a dock icon",
        Rule::OneOf(&[
            "skip",
            "minimize",
            "launch",
            "cycle-windows",
            "minimize-or-overview",
            "previews",
            "minimize-or-previews",
            "focus-or-previews",
            "focus-or-appspread",
            "focus-minimize-or-previews",
            "focus-minimize-or-appspread",
            "quit",
        ]),
    ),
    dock(
        "scroll-action",
        "Scrolling on a dock icon",
        Rule::OneOf(&["do-nothing", "cycle-windows", "switch-workspace"]),
    ),
    caffeine(
        "restore-state",
        "Caffeine stays on after logging out",
        Rule::Switch,
    ),
    caffeine(
        "show-indicator",
        "Caffeine's top bar icon",
        Rule::OneOf(&["only-active", "always", "never"]),
    ),
    caffeine(
        "show-notifications",
        "Caffeine's notifications",
        Rule::Switch,
    ),
    caffeine("show-timer", "Caffeine's time left", Rule::Switch),
    blur(
        "org.gnome.shell.extensions.blur-my-shell",
        "org.tuna.shell.blur-my-shell",
        "sigma",
        "Blur strength",
        Rule::Whole(0, 200),
    ),
    blur(
        "org.gnome.shell.extensions.blur-my-shell",
        "org.tuna.shell.blur-my-shell",
        "brightness",
        "Blur brightness",
        Rule::Real(0.0, 1.0),
    ),
    blur(
        "org.gnome.shell.extensions.blur-my-shell.panel",
        "org.tuna.shell.blur-my-shell.panel",
        "blur",
        "Blurred top bar",
        Rule::Switch,
    ),
    blur(
        "org.gnome.shell.extensions.blur-my-shell.dash-to-dock",
        "org.tuna.shell.blur-my-shell.dash-to-dock",
        "blur",
        "Blurred dock",
        Rule::Switch,
    ),
];

/// An input source, `(type, name)` in GSettings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// `us` or `us+dvorak`.
    Xkb(String),
    /// An engine's name.
    Ibus(String),
}

/// A checked value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Real(f64),
    Whole(i32),
    Switch(bool),
    Sources(Vec<Source>),
    Texts(Vec<String>),
}

impl Value {
    fn json(&self) -> Json {
        match self {
            Self::Text(text) => Json::from(text.as_str()),
            Self::Real(real) => Json::from(*real),
            Self::Whole(whole) => Json::from(*whole),
            Self::Switch(on) => Json::from(*on),
            Self::Texts(texts) => Json::from(texts.clone()),
            Self::Sources(sources) => sources
                .iter()
                .map(|source| match source {
                    Source::Xkb(name) => Json::from(vec!["xkb", name]),
                    Source::Ibus(name) => Json::from(vec!["ibus", name]),
                })
                .collect(),
        }
    }
}

/// A setting to apply: a key of [`KEYS`] and a value its rule allows.
#[derive(Clone)]
pub struct Setting {
    key: &'static Key,
    value: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawSetting {
    schema: String,
    key: String,
    value: Json,
}

#[derive(Serialize)]
pub(crate) struct Written {
    schema: &'static str,
    key: &'static str,
    value: Json,
}

impl RawSetting {
    pub(crate) fn key(&self) -> Option<&'static Key> {
        KEYS.iter()
            .find(|key| key.schema == self.schema && key.name == self.key)
    }

    pub(crate) fn check(&self, installed: &Installed) -> Result<Setting, Why> {
        Setting::new(self.key().ok_or(Why::Key)?, &self.value, installed)
    }
}

impl Setting {
    /// `value` is as the list has it: a string, number or boolean, a list of
    /// strings, or for `sources` a list of `[type, name]`.
    pub fn new(key: &'static Key, value: &Json, installed: &Installed) -> Result<Self, Why> {
        let value = match &key.rule {
            Rule::OneOf(allowed) => {
                let text = value.as_str().ok_or(Why::Malformed)?;
                if !allowed.contains(&text) {
                    return Err(Why::Value);
                }
                Value::Text(text.to_owned())
            }
            Rule::Real(min, max) => {
                let real = value.as_f64().ok_or(Why::Malformed)?;
                if !(*min..=*max).contains(&real) {
                    return Err(Why::Value);
                }
                Value::Real(real)
            }
            Rule::Whole(min, max) => {
                let whole = value.as_i64().ok_or(Why::Malformed)?;
                let whole = i32::try_from(whole).map_err(|_| Why::Value)?;
                if !(*min..=*max).contains(&whole) {
                    return Err(Why::Value);
                }
                Value::Whole(whole)
            }
            Rule::Switch => Value::Switch(value.as_bool().ok_or(Why::Malformed)?),
            Rule::Sources => Value::Sources(sources(value, installed)?),
            Rule::XkbOptions => {
                let mut options = Vec::new();
                for option in entries(value)? {
                    let option = option.as_str().ok_or(Why::Malformed)?;
                    if !installed.xkb.has_option(option) {
                        return Err(Why::KeyboardOption);
                    }
                    options.push(option.to_owned());
                }
                Value::Texts(options)
            }
            Rule::DesktopIds => {
                let mut ids = Vec::new();
                let pinned = value.as_array().ok_or(Why::Malformed)?;
                if pinned.len() > MAX_PINNED {
                    return Err(Why::TooLong);
                }
                for id in pinned {
                    let id = id.as_str().ok_or(Why::Malformed)?;
                    if !is_desktop_id(id) {
                        return Err(Why::Value);
                    }
                    ids.push(id.to_owned());
                }
                Value::Texts(ids)
            }
            Rule::ButtonLayout => {
                let text = short(value.as_str().ok_or(Why::Malformed)?)?;
                if !is_button_layout(text) {
                    return Err(Why::Value);
                }
                Value::Text(text.to_owned())
            }
        };
        Ok(Self { key, value })
    }

    pub fn key(&self) -> &'static Key {
        self.key
    }

    pub fn value(&self) -> &Value {
        &self.value
    }

    pub(crate) fn written(&self) -> Written {
        Written {
            schema: self.key.schema,
            key: self.key.name,
            value: self.value.json(),
        }
    }
}

fn entries(value: &Json) -> Result<&Vec<Json>, Why> {
    let entries = value.as_array().ok_or(Why::Malformed)?;
    if entries.len() > MAX_ENTRIES {
        return Err(Why::TooLong);
    }
    Ok(entries)
}

fn sources(value: &Json, installed: &Installed) -> Result<Vec<Source>, Why> {
    entries(value)?
        .iter()
        .map(|source| {
            let [kind, name] = source.as_array().ok_or(Why::Malformed)?.as_slice() else {
                return Err(Why::Malformed);
            };
            let name = name.as_str().ok_or(Why::Malformed)?;
            match kind.as_str().ok_or(Why::Malformed)? {
                "xkb" if installed.xkb.has_layout(name) => Ok(Source::Xkb(name.to_owned())),
                "xkb" => Err(Why::KeyboardLayout),
                "ibus" if installed.ibus.contains(name) => Ok(Source::Ibus(name.to_owned())),
                "ibus" => Err(Why::InputMethod),
                _ => Err(Why::Value),
            }
        })
        .collect()
}

/// A launcher's file name, as `org.example.App.desktop`: never a path.
fn is_desktop_id(id: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-+".contains(c);
    short(id).is_ok()
        && id.strip_suffix(".desktop").is_some_and(|name| {
            !name.is_empty() && !name.starts_with(['.', '-']) && name.chars().all(plain)
        })
}

/// GNOME's buttons, separated by `,`, with at most one `:` between the sides.
fn is_button_layout(text: &str) -> bool {
    text.matches(':').count() <= 1
        && text.split(':').all(|side| {
            side.is_empty()
                || side.split(',').all(|button| {
                    matches!(
                        button,
                        "appmenu" | "menu" | "icon" | "minimize" | "maximize" | "close" | "spacer"
                    )
                })
        })
}
