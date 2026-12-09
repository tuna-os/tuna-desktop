//! Every shipped port manifest parses as a system manifest and names a
//! binary this crate builds (docs/extension-ports.md).

use std::path::Path;

use tuna_extension::Manifest;

#[test]
fn shipped_manifests_are_valid_and_name_a_port_binary() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../share/tuna/extensions");
    let cargo =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let m = Manifest::parse(&text, &path, true)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let bin = m.exec.file_name().unwrap().to_str().unwrap();
        assert!(
            m.exec.starts_with("/usr/libexec/tuna-extensions/"),
            "{}",
            m.exec.display()
        );
        assert!(
            cargo.contains(&format!("name = \"{bin}\"")),
            "{bin} is not a [[bin]] of tuna-extension-ports"
        );
        assert!(
            !m.gnome_uuids.is_empty(),
            "{}: ports name their GNOME uuid",
            m.id
        );
        seen += 1;
    }
    assert!(seen > 0);
}

#[test]
fn shipped_schemas_compile() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../share/tuna/extensions/schemas");
    let status = std::process::Command::new("glib-compile-schemas")
        .args(["--strict", "--dry-run"])
        .arg(&dir)
        .status()
        .unwrap();
    assert!(status.success());
}
