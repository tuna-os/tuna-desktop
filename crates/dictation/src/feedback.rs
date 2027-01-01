use crate::state::Preedit;
use gio::glib;
use gio::prelude::*;
use std::process::{Command, Stdio};

const SHELL: &str = "org.gnome.Shell";
const SHELL_PATH: &str = "/org/gnome/Shell";
const MICROPHONE_ICON: &str = "audio-input-microphone-symbolic";
const SOUND_SCHEMA: &str = "org.gnome.desktop.sound";
const START_CUE: &str = "message-new-instant";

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

/// The sound-theme cue for `preedit`. Only the start needs one: Hex sounds
/// its own cues when a dictation it was told to start stops, but none as it
/// starts.
fn cue_for(preedit: Preedit) -> Option<&'static str> {
    (preedit == Preedit::Listening).then_some(START_CUE)
}

/// Play the cue for `preedit`, when the person has event sounds on.
pub fn cue(preedit: Preedit) {
    let Some(id) = cue_for(preedit).filter(|_| event_sounds_on()) else {
        return;
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listening_has_a_cue_as_hex_sounds_the_stop_itself() {
        assert_eq!(cue_for(Preedit::Listening), Some("message-new-instant"));
        assert_eq!(cue_for(Preedit::Starting), None);
        assert_eq!(cue_for(Preedit::Transcribing), None);
    }
}
