//! Every shipped port manifest parses as a system manifest and names a
//! binary this crate builds (docs/extension-ports.md).

use std::path::Path;

use tuna_extension::Manifest;

/// Tuna's own extensions in this crate: no GNOME extension to name.
const NATIVE: &[&str] = &["org.tuna.extensions.AgentQuota"];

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
            !m.gnome_uuids.is_empty() || NATIVE.contains(&m.id.as_str()),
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

/// Every `[settings]` table names a schema shipped in the ports' schema
/// directory, and every row a key of it, so the Extensions window never
/// shows a dead row.
#[test]
fn settings_rows_name_shipped_keys() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../share/tuna/extensions");
    let compiled = tempfile::tempdir().unwrap();
    for entry in std::fs::read_dir(src.join("schemas")).unwrap() {
        let path = entry.unwrap().path();
        std::fs::copy(&path, compiled.path().join(path.file_name().unwrap())).unwrap();
    }
    let status = std::process::Command::new("glib-compile-schemas")
        .arg(compiled.path())
        .status()
        .unwrap();
    assert!(status.success());
    let source = gio::SettingsSchemaSource::from_directory(compiled.path(), None, false).unwrap();
    let mut with_settings = 0;
    for entry in std::fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let m = Manifest::parse(&std::fs::read_to_string(&path).unwrap(), &path, true).unwrap();
        let Some(spec) = m.settings else { continue };
        with_settings += 1;
        let schema = source
            .lookup(&spec.schema, false)
            .unwrap_or_else(|| panic!("{}: {} is not shipped", m.id, spec.schema));
        for row in &spec.rows {
            match row.key.as_deref() {
                Some(key) => assert!(schema.has_key(key), "{}: no key {key}", m.id),
                None => assert!(schema.has_key("command1") && schema.has_key("command-order")),
            }
        }
    }
    assert!(with_settings >= 4);
}

/// Every package recipe that ships the extension ports ships the Tailscale
/// extension's Nautilus plugin beside them, as data under nautilus-python's
/// system extension directory (docs/extension-ports.md "Tailscale").
#[test]
fn recipes_shipping_ports_install_the_tailscale_nautilus_plugin() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let plugin = "share/nautilus-python/extensions/tuna-tailscale.py";
    assert!(root.join(plugin).is_file(), "{plugin} is missing");
    let mut shipping = 0;
    for recipe in [
        "packaging/arch/PKGBUILD",
        "packaging/copr/tuna-desktop.spec",
        "scripts/tuna-release",
    ] {
        let text = std::fs::read_to_string(root.join(recipe)).unwrap();
        if !text.contains("tuna-ext-") {
            continue;
        }
        shipping += 1;
        // The RPM spec writes the same install with `-p` and rpm's macro.
        let joined = text
            .replace("\\\n", " ")
            .replace("install -Dpm", "install -Dm")
            .replace("%{_datadir}", "/usr/share");
        assert!(
            joined.lines().any(|line| {
                let line = line.trim_start();
                line.starts_with("install -Dm0644 ")
                    && line.contains(plugin)
                    && line.contains("/usr/share/nautilus-python/extensions/tuna-tailscale.py")
            }),
            "{recipe} ships the extension ports but not {plugin}"
        );
    }
    assert_eq!(
        shipping, 3,
        "the .deb, Arch and Fedora recipes ship the ports"
    );
}

/// Every port has a listing picture, and every one it names is shipped as
/// a PNG (scripts/tuna-extension-screenshots).
#[test]
fn listing_screenshots_are_shipped() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../share/tuna/extensions");
    for entry in std::fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let m = Manifest::parse(&std::fs::read_to_string(&path).unwrap(), &path, true).unwrap();
        // Agent Quota has no nested proof gate to take its picture in
        // yet (docs/parity-ledger.md P-EX-10).
        if m.id != "org.tuna.extensions.AgentQuota" {
            assert!(!m.screenshots.is_empty(), "{}: no screenshot", m.id);
        }
        for shot in &m.screenshots {
            let data = std::fs::read(&shot.file)
                .unwrap_or_else(|e| panic!("{}: {e}", shot.file.display()));
            assert!(data.starts_with(b"\x89PNG"), "{}", shot.file.display());
        }
    }
}
