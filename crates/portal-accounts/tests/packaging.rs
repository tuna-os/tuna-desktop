//! What a package needs to start the portal on its first call: the
//! activation files agree with the interface, both package recipes install
//! them, and the binary answers their version check (#1548).

use std::path::Path;
use std::process::{Command, Output};

const SERVICE: &str = "share/dbus-1/services/org.tunaos.portal.Accounts.service";
const UNIT: &str = "share/systemd/user/tuna-portal-accounts.service";
const BINARY: &str = "/usr/bin/tuna-portal-accounts";

fn read(path: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn has_line(text: &str, line: &str) -> bool {
    text.lines().any(|l| l.trim() == line)
}

fn run(arg: &str) -> Output {
    // No bus: an argument that fell through to serving would fail.
    Command::new(env!("CARGO_BIN_EXE_tuna-portal-accounts"))
        .arg(arg)
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .output()
        .unwrap()
}

#[test]
fn activation_files_start_the_portal_under_its_bus_name() {
    let name = tuna_portal_accounts::BUS_NAME;
    let service = read(SERVICE);
    for line in [
        format!("Name={name}"),
        format!("Exec={BINARY}"),
        "SystemdService=tuna-portal-accounts.service".to_owned(),
    ] {
        assert!(has_line(&service, &line), "{SERVICE} lacks {line}");
    }
    let unit = read(UNIT);
    for line in [
        "Type=dbus".to_owned(),
        format!("BusName={name}"),
        format!("ExecStart={BINARY}"),
    ] {
        assert!(has_line(&unit, &line), "{UNIT} lacks {line}");
    }
}

#[test]
fn package_recipes_build_and_install_the_portal() {
    for recipe in [
        "packaging/arch/PKGBUILD",
        "packaging/copr/tuna-desktop.spec",
    ] {
        let text = read(recipe);
        for needle in ["-p tuna-portal-accounts", SERVICE, UNIT] {
            assert!(text.contains(needle), "{recipe} lacks {needle}");
        }
    }
}

#[test]
fn version_is_the_release_the_package_checks() {
    let stamp = option_env!("TUNA_VERSION").filter(|v| !v.is_empty());
    let version = stamp.map_or(env!("CARGO_PKG_VERSION"), |v| {
        v.strip_prefix('v').unwrap_or(v)
    });
    let out = run("--version");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!("tuna-portal-accounts {version}\n")
    );
}

#[test]
fn an_unknown_argument_is_refused() {
    assert_eq!(run("--bogus").status.code(), Some(2));
}
