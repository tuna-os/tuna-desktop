use gio::glib;

const SHELL: &str = "org.gnome.Shell";
const SHELL_PATH: &str = "/org/gnome/Shell";
const MICROPHONE_ICON: &str = "audio-input-microphone-symbolic";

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
