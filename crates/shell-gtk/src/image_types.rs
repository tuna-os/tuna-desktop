//! What counts as a picture for `hotplug_sniffer.rs`.

use std::collections::HashSet;

use gtk4::gdk_pixbuf;

/// The image types gdk-pixbuf can load (`init_mimetypes`).
pub fn image_types() -> HashSet<String> {
    gdk_pixbuf::Pixbuf::formats()
        .iter()
        .flat_map(|format| format.mime_types())
        .map(String::from)
        .collect()
}
