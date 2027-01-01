//! Hide and rename sound devices in the Quick Settings sound menu.
//!
//! This is a built-in port of two GNOME Shell extensions that Bluefin
//! Dakota ships: *Quick Settings Audio Devices Hider*
//! (`quicksettings-audio-devices-hider@marcinjahn.com`) and *Quick
//! Settings Audio Devices Renamer*
//! (`quicksettings-audio-devices-renamer@marcinjahn.com`), both
//! © 2023 Marcin Jahn, MIT licence. Only their behaviour and settings
//! layout are ported; no upstream code is reused.
//!
//! Settings live in `org.tuna.shell.audio-devices`. The keys have the
//! upstream names and types, so a dconf copy of the old values carries
//! over unchanged:
//!
//! - `excluded-output-names` (`as`): outputs left out of the menu,
//!   matched on the name the menu shows. The output that is in use stays
//!   listed, so the menu always says where sound is going.
//! - `output-names-map` (`a{ss}`): the menu name to show for an output,
//!   keyed by its original name. An empty custom name is ignored.
//! - `available-output-names` (`as`): written by the shell with every
//!   output's original name, so users can see what to put in the two
//!   keys above.
//! - `excluded-input-names`, `available-input-names` and
//!   `input-names-map`: kept so migrated values are not lost. Tuna's
//!   Quick Settings have no input device menu yet, so nothing reads them.
//! - `migrated` (`b`): whether the one-shot import from the extensions'
//!   dconf paths has run (see [`migration_writes`]).
//!
//! Upstream also matches on display names. GNOME's are
//! `description – origin` (gvc), Tuna's are `port – node description`
//! (PipeWire), so an imported name that no longer matches any output
//! simply has no effect; `available-output-names` lists the new names.

use std::collections::HashMap;

use gio::prelude::*;

use crate::audio_state::Output;

pub const SCHEMA: &str = "org.tuna.shell.audio-devices";

/// The extensions' dconf paths and the keys imported from each: the
/// user's choices, not the `available-*` lists they regenerate.
const LEGACY: [(&str, &str, &str); 4] = [
    (
        "/org/gnome/shell/extensions/quicksettings-audio-devices-hider/",
        "excluded-output-names",
        "as",
    ),
    (
        "/org/gnome/shell/extensions/quicksettings-audio-devices-hider/",
        "excluded-input-names",
        "as",
    ),
    (
        "/org/gnome/shell/extensions/quicksettings-audio-devices-renamer/",
        "output-names-map",
        "a{ss}",
    ),
    (
        "/org/gnome/shell/extensions/quicksettings-audio-devices-renamer/",
        "input-names-map",
        "a{ss}",
    ),
];

/// The user's hide and rename choices for outputs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Prefs {
    pub excluded_outputs: Vec<String>,
    pub output_names: HashMap<String, String>,
}

impl Prefs {
    pub fn read(settings: &gio::Settings) -> Self {
        Self {
            excluded_outputs: settings
                .strv("excluded-output-names")
                .into_iter()
                .map(String::from)
                .collect(),
            output_names: settings
                .value("output-names-map")
                .get::<HashMap<String, String>>()
                .unwrap_or_default(),
        }
    }

    /// The name the menu shows for an output originally called `name`.
    pub fn label(&self, name: &str) -> String {
        match self.output_names.get(name) {
            Some(custom) if !custom.trim().is_empty() => custom.clone(),
            _ => name.to_owned(),
        }
    }
}

/// One menu row: the output and the name it is shown under.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub output: Output,
    pub label: String,
}

/// The outputs the menu lists, in order: hidden ones dropped unless in
/// use, the rest under their custom names.
pub fn present(outputs: &[Output], prefs: &Prefs) -> Vec<Row> {
    outputs
        .iter()
        .filter(|o| o.selected || !prefs.excluded_outputs.contains(&o.name))
        .map(|o| Row {
            output: o.clone(),
            label: prefs.label(&o.name),
        })
        .collect()
}

/// Every output's original name, once each, in menu order.
pub fn available_names(outputs: &[Output]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for output in outputs {
        if !names.contains(&output.name) {
            names.push(output.name.clone());
        }
    }
    names
}

/// The writes that import the extensions' settings. `read` answers a
/// dconf key path with its GVariant text (`dconf read` output), or
/// `None` when unset. A value that does not parse as the key's type is
/// skipped; `keep` says whether a Tuna key already holds a user value,
/// which the import never overwrites.
pub fn migration_writes(
    read: impl Fn(&str) -> Option<String>,
    keep: impl Fn(&str) -> bool,
) -> Vec<(&'static str, glib::Variant)> {
    let mut writes = Vec::new();
    for (dir, key, ty) in LEGACY {
        if keep(key) {
            continue;
        }
        let Some(text) = read(&format!("{dir}{key}")) else {
            continue;
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let Ok(value) =
            glib::Variant::parse(Some(glib::VariantTy::new(ty).expect("valid type")), text)
        else {
            continue;
        };
        writes.push((key, value));
    }
    writes
}

/// Run the one-shot import unless it already ran. It reads the old
/// keys with `dconf read` off the main loop and marks itself done even
/// when dconf is missing (then no old values can exist).
pub fn migrate(settings: &gio::Settings) {
    if settings.boolean("migrated") {
        return;
    }
    let settings = settings.clone();
    glib::spawn_future_local(async move {
        let mut values: HashMap<String, String> = HashMap::new();
        for (dir, key, _) in LEGACY {
            let path = format!("{dir}{key}");
            let Ok(process) = gio::Subprocess::newv(
                &[
                    std::ffi::OsStr::new("dconf"),
                    "read".as_ref(),
                    path.as_ref(),
                ],
                gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
            ) else {
                break;
            };
            if let Ok((Some(out), _)) = process.communicate_utf8_future(None).await {
                values.insert(path, out.to_string());
            }
        }
        let writes = migration_writes(
            |path| values.get(path).cloned(),
            |key| settings.user_value(key).is_some(),
        );
        for (key, value) in writes {
            if let Err(e) = settings.set_value(key, &value) {
                eprintln!("tuna-shell-gtk: audio devices: importing {key} failed: {e}");
            }
        }
        let _ = settings.set_boolean("migrated", true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(sink: u64, name: &str, selected: bool) -> Output {
        Output {
            sink,
            device: None,
            route: None,
            name: name.to_owned(),
            selected,
        }
    }

    fn outputs() -> Vec<Output> {
        vec![
            output(1, "Speakers – Built-in Audio", true),
            output(2, "HDMI – Monitor", false),
            output(3, "Headphones – Built-in Audio", false),
        ]
    }

    #[test]
    fn excluded_outputs_drop_out_but_the_one_in_use_stays() {
        let prefs = Prefs {
            excluded_outputs: vec!["HDMI – Monitor".into(), "Speakers – Built-in Audio".into()],
            ..Prefs::default()
        };
        let rows = present(&outputs(), &prefs);
        let names: Vec<_> = rows.iter().map(|r| r.output.sink).collect();
        // The in-use speakers stay; HDMI goes; headphones untouched.
        assert_eq!(names, vec![1, 3]);
    }

    #[test]
    fn no_prefs_lists_everything_unchanged() {
        let rows = present(&outputs(), &Prefs::default());
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.label == r.output.name));
    }

    #[test]
    fn renamed_outputs_show_their_custom_name_and_blank_is_ignored() {
        let mut prefs = Prefs::default();
        prefs
            .output_names
            .insert("HDMI – Monitor".into(), "Living room TV".into());
        prefs
            .output_names
            .insert("Headphones – Built-in Audio".into(), "  ".into());
        let rows = present(&outputs(), &prefs);
        assert_eq!(rows[1].label, "Living room TV");
        assert_eq!(rows[1].output.name, "HDMI – Monitor");
        assert_eq!(rows[2].label, "Headphones – Built-in Audio");
    }

    #[test]
    fn hiding_matches_the_original_name_not_the_custom_one() {
        let mut prefs = Prefs::default();
        prefs
            .output_names
            .insert("HDMI – Monitor".into(), "TV".into());
        prefs.excluded_outputs = vec!["TV".into()];
        assert_eq!(present(&outputs(), &prefs).len(), 3);
        prefs.excluded_outputs = vec!["HDMI – Monitor".into()];
        assert_eq!(present(&outputs(), &prefs).len(), 2);
    }

    #[test]
    fn available_names_are_unique_and_ordered() {
        let mut list = outputs();
        list.push(output(4, "HDMI – Monitor", false));
        assert_eq!(
            available_names(&list),
            vec![
                "Speakers – Built-in Audio",
                "HDMI – Monitor",
                "Headphones – Built-in Audio"
            ]
        );
    }

    #[test]
    fn migration_imports_choices_and_skips_bad_unset_and_kept_keys() {
        let read = |path: &str| -> Option<String> {
            match path {
                "/org/gnome/shell/extensions/quicksettings-audio-devices-hider/excluded-output-names" => {
                    Some("['HDMI – Monitor']\n".into())
                }
                "/org/gnome/shell/extensions/quicksettings-audio-devices-hider/excluded-input-names" => {
                    Some("not a variant".into())
                }
                "/org/gnome/shell/extensions/quicksettings-audio-devices-renamer/output-names-map" => {
                    Some("{'HDMI – Monitor': 'TV'}".into())
                }
                _ => None,
            }
        };
        let writes = migration_writes(read, |_| false);
        let keys: Vec<_> = writes.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, vec!["excluded-output-names", "output-names-map"]);
        assert_eq!(
            writes[0].1.get::<Vec<String>>().unwrap(),
            vec!["HDMI – Monitor".to_owned()]
        );
        let map = writes[1].1.get::<HashMap<String, String>>().unwrap();
        assert_eq!(map.get("HDMI – Monitor").map(String::as_str), Some("TV"));

        // A key the user already set in Tuna is never overwritten.
        let writes = migration_writes(read, |key| key == "output-names-map");
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].0, "excluded-output-names");
        // Nothing to import, nothing written.
        assert!(migration_writes(|_| None, |_| false).is_empty());
    }

    #[test]
    fn migration_and_prefs_round_trip_through_the_shipped_schema() {
        // Runa builds this file too, from another folder of the repository.
        let schema = "share/glib-2.0/schemas/org.tuna.shell.gschema.xml";
        let xml = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .find_map(|root| std::fs::read_to_string(root.join(schema)).ok())
            .expect("shipped schema");
        let fixture = crate::test_settings::SettingsFixture::new(&xml);
        let settings = fixture.settings(SCHEMA);
        assert!(!settings.boolean("migrated"));
        assert_eq!(Prefs::read(&settings), Prefs::default());
        let read = |path: &str| {
            path.ends_with("hider/excluded-output-names")
                .then(|| "['HDMI – Monitor']".to_owned())
                .or_else(|| {
                    path.ends_with("renamer/output-names-map")
                        .then(|| "{'Speakers – Built-in Audio': 'Desk'}".to_owned())
                })
        };
        for (key, value) in migration_writes(read, |key| settings.user_value(key).is_some()) {
            settings.set_value(key, &value).expect("write");
        }
        let prefs = Prefs::read(&settings);
        assert_eq!(prefs.excluded_outputs, vec!["HDMI – Monitor".to_owned()]);
        let rows = present(&outputs(), &prefs);
        assert_eq!(
            rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
            vec!["Desk", "Headphones – Built-in Audio"]
        );
    }
}
