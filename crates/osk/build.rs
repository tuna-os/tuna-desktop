//! Bundle GNOME Shell's on-screen keyboard layouts and emoji list
//! (osk-layouts/README.md) as GNOME's gnome-shell-osk-layouts.gresource does,
//! and the icons the keyboard draws: GNOME Shell 51's own (no icon theme has
//! them), taken from the shell's copies (`../shell-common/icons/README.md`) so
//! every program that embeds the keyboard (the shell, the greeter) shows
//! them.

use std::fmt::Write as _;
use std::path::Path;

fn main() {
    let root = Path::new("osk-layouts");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut names: Vec<_> = std::fs::read_dir(root)
        .expect("osk-layouts dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".json"))
        .collect();
    names.sort();
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gresources>\n  <gresource prefix=\"/org/tuna/Shell/osk-layouts\">\n",
    );
    for name in &names {
        let _ = writeln!(xml, "    <file>{name}</file>");
    }
    xml.push_str("  </gresource>\n</gresources>\n");
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    let manifest = Path::new(&out).join("osk-layouts.gresource.xml");
    write_manifest(&manifest, &xml);
    glib_build_tools::compile_resources(
        &[root],
        manifest.to_str().expect("utf-8"),
        "osk-layouts.gresource",
    );
    bundle_icons(&out);
}

/// GNOME Shell's icons the keyboard's keys and menus name (`view.rs`, and
/// the layouts' `iconName`s that are not in the Adwaita icon theme).
const ICONS: [&str; 9] = [
    "scalable/status/osk-caps-lock-symbolic.svg",
    "scalable/status/osk-delete-symbolic.svg",
    "scalable/status/osk-emoji-picker-symbolic.svg",
    "scalable/status/osk-enter-symbolic.svg",
    "scalable/status/osk-hide-symbolic.svg",
    "scalable/status/osk-layout-symbolic.svg",
    "scalable/status/osk-shift-symbolic.svg",
    "scalable/status/osk-zwnj-symbolic.svg",
    "scalable/actions/ornament-dot-checked-symbolic.svg",
];

fn bundle_icons(out: &str) {
    let root = Path::new("../shell-common/icons");
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gresources>\n  <gresource prefix=\"/org/tuna/Osk/icons\">\n",
    );
    for icon in ICONS {
        let path = root.join(icon);
        println!("cargo:rerun-if-changed={}", path.display());
        assert!(path.is_file(), "missing keyboard icon {}", path.display());
        let _ = writeln!(
            xml,
            "    <file preprocess=\"xml-stripblanks\">{icon}</file>"
        );
    }
    xml.push_str("  </gresource>\n</gresources>\n");
    let manifest = Path::new(out).join("osk-icons.gresource.xml");
    write_manifest(&manifest, &xml);
    glib_build_tools::compile_resources(
        &[root],
        manifest.to_str().expect("utf-8"),
        "osk-icons.gresource",
    );
}

/// Writes a GResource manifest dated to the epoch. glib-build-tools registers
/// it as an input of this script, and Cargo reruns a script (rebuilding the
/// crate) on the next command when an input is newer than the script's start,
/// as a manifest it has just written is. Its contents come from files and
/// lists that Cargo watches anyway.
fn write_manifest(path: &Path, contents: &str) {
    std::fs::write(path, contents).expect("write manifest");
    std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|file| file.set_modified(std::time::UNIX_EPOCH))
        .expect("date manifest");
}
