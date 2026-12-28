//! Which camera and microphone a recording takes: the card above the
//! screenshot UI's panel, shown for those that are turned on. The choice is
//! kept in `org.tuna.shell.screenshot`.

use std::cell::{Cell, RefCell};
use std::process::Command;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::gio;
use gtk4::prelude::*;

const SCHEMA: &str = "org.tuna.shell.screenshot";
const CAMERA_KEY: &str = "webcam-device";
const MICROPHONE_KEY: &str = "microphone-device";
/// The height of one row of the card.
const ROW: i32 = 48;

/// A choice: what is saved and passed on, and what is shown. The first of
/// each list is saved as nothing: leave it to the system.
type Choice = (String, String);

/// The microphones of `pactl -f json list sources`: every source that is not
/// the monitor of an output.
fn microphones(listing: &[u8]) -> Vec<Choice> {
    let sources: Vec<serde_json::Value> = serde_json::from_slice(listing).unwrap_or_default();
    sources
        .iter()
        .filter_map(|source| {
            let name = source["name"].as_str()?;
            let shown = source["description"].as_str().unwrap_or(name);
            (!name.ends_with(".monitor")).then(|| (name.to_owned(), shown.to_owned()))
        })
        .collect()
}

fn settings() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(SCHEMA, true))
        .filter(|schema| schema.has_key(CAMERA_KEY) && schema.has_key(MICROPHONE_KEY))
        .map(|_| gio::Settings::new(SCHEMA))
}

/// One row: an icon and a list of what there is.
struct Picker {
    row: gtk::Box,
    list: gtk::DropDown,
    choices: RefCell<Vec<Choice>>,
    key: &'static str,
    /// Set while the list is being filled, which is not a choice.
    filling: Rc<Cell<bool>>,
}

impl Picker {
    fn new(icon: &str, label: &str, key: &'static str) -> Rc<Self> {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_visible(false);
        row.append(&gtk::Image::from_icon_name(icon));
        let list = gtk::DropDown::from_strings(&[]);
        list.set_hexpand(true);
        list.update_property(&[gtk::accessible::Property::Label(label)]);
        row.append(&list);
        let picker = Rc::new(Self {
            row,
            list,
            choices: RefCell::default(),
            key,
            filling: Rc::default(),
        });
        let weak = Rc::downgrade(&picker);
        picker.list.connect_selected_notify(move |_| {
            let Some(picker) = weak.upgrade() else { return };
            if picker.filling.get() {
                return;
            }
            if let Some(settings) = settings() {
                if let Err(e) = settings.set_string(picker.key, &picker.chosen()) {
                    eprintln!("tuna-shell-gtk: {} was not saved: {e}", picker.key);
                }
            }
        });
        picker
    }

    fn fill(&self, system: &str, found: Vec<Choice>) {
        let saved = settings().map(|s| s.string(self.key).to_string());
        let mut choices = vec![(String::new(), system.to_owned())];
        choices.extend(found);
        let at = saved
            .and_then(|saved| choices.iter().position(|c| c.0 == saved))
            .unwrap_or(0);
        let shown: Vec<&str> = choices.iter().map(|c| c.1.as_str()).collect();
        self.filling.set(true);
        self.list.set_model(Some(&gtk::StringList::new(&shown)));
        self.list.set_selected(at as u32);
        self.filling.set(false);
        self.choices.replace(choices);
    }

    /// What is chosen, empty for the system's own pick.
    fn chosen(&self) -> String {
        self.choices
            .borrow()
            .get(self.list.selected() as usize)
            .map(|c| c.0.clone())
            .unwrap_or_default()
    }
}

pub struct Sources {
    pub root: gtk::Box,
    camera: Rc<Picker>,
    microphone: Rc<Picker>,
}

impl Sources {
    pub fn new(width: i32) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("screenshot-ui-sources");
        root.set_size_request(width, -1);
        root.set_visible(false);
        let camera = Picker::new("camera-web-symbolic", "Camera", CAMERA_KEY);
        let microphone = Picker::new(
            "audio-input-microphone-symbolic",
            "Microphone",
            MICROPHONE_KEY,
        );
        root.append(&camera.row);
        root.append(&microphone.row);
        Self {
            root,
            camera,
            microphone,
        }
    }

    /// List what is plugged in now.
    pub fn refresh(&self) {
        let cameras = crate::webcam_bubble::cameras()
            .into_iter()
            .map(|(_, name)| (name.clone(), name))
            .collect();
        self.camera.fill("Automatic", cameras);
        let listing = Command::new("pactl")
            .args(["-f", "json", "list", "sources"])
            .output()
            .map(|out| out.stdout)
            .map_err(|e| eprintln!("tuna-shell-gtk: microphones were not listed: {e}"))
            .unwrap_or_default();
        self.microphone
            .fill("Default Microphone", microphones(&listing));
    }

    /// Show a row for each source that is turned on. Returns the card's
    /// height, 0 when it is hidden.
    pub fn show(&self, camera: bool, microphone: bool) -> i32 {
        self.camera.row.set_visible(camera);
        self.microphone.row.set_visible(microphone);
        let rows = i32::from(camera) + i32::from(microphone);
        self.root.set_visible(rows > 0);
        if rows > 0 {
            rows * ROW + 12
        } else {
            0
        }
    }

    /// The camera's name, empty to choose automatically.
    pub fn camera(&self) -> String {
        self.camera.chosen()
    }

    /// The microphone's source name, empty for the default one.
    pub fn microphone(&self) -> String {
        self.microphone.chosen()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_monitors_are_not_microphones() {
        let listing = br#"[
            {"name": "alsa_output.pci.monitor", "description": "Monitor of Speakers"},
            {"name": "alsa_input.usb", "description": "Insta360 Link 2C"}
        ]"#;
        assert_eq!(
            microphones(listing),
            [("alsa_input.usb".to_owned(), "Insta360 Link 2C".to_owned())]
        );
        assert!(microphones(b"not json").is_empty());
    }
}
