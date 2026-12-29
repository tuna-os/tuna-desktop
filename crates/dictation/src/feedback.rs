use gio::glib;
use gio::prelude::*;
use std::process::{Command, Stdio};

const SHELL: &str = "org.gnome.Shell";
const SHELL_PATH: &str = "/org/gnome/Shell";
const MICROPHONE_ICON: &str = "audio-input-microphone-symbolic";
const SOUND_SCHEMA: &str = "org.gnome.desktop.sound";
pub const START_CUE: &str = "message-new-instant";
pub const STOP_CUE: &str = "complete";

/// The shell's OSD, as GNOME's own services show one.
pub fn osd(session: &gio::DBusConnection, label: &str) {
    let params = glib::VariantDict::new(None);
    params.insert("icon", MICROPHONE_ICON);
    params.insert("label", label);
    let args = glib::Variant::tuple_from_iter([params.end()]);
    session.call(
        Some(SHELL),
        SHELL_PATH,
        SHELL,
        "ShowOSD",
        Some(&args),
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        1000,
        gio::Cancellable::NONE,
        |_| {},
    );
}

fn event_sounds_on() -> bool {
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return false;
    };
    match source.lookup(SOUND_SCHEMA, true) {
        Some(schema) if schema.has_key("event-sounds") => {
            gio::Settings::new(SOUND_SCHEMA).boolean("event-sounds")
        }
        _ => false,
    }
}

/// A freedesktop sound-theme cue, when the person has event sounds on.
pub fn cue(id: &str) {
    if !event_sounds_on() {
        return;
    }
    if let Ok(mut child) = Command::new("canberra-gtk-play")
        .args(["-i", id, "-d", "Dictation"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        drop(gio::spawn_blocking(move || child.wait()));
    }
}
