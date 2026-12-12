//! Tray items that start before the shell (tuna-desktop #1484): the
//! session bus must be able to activate `org.kde.StatusNotifierWatcher`,
//! which needs both the shipped service file and every package recipe
//! installing it.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const SERVICE: &str = "share/dbus-1/services/org.kde.StatusNotifierWatcher.service";
const NAME: &str = "org.kde.StatusNotifierWatcher";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    std::fs::read_to_string(repo_root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn every_package_recipe_installs_the_early_watcher_service() {
    for recipe in [
        "packaging/arch/PKGBUILD",
        "packaging/copr/tuna-desktop.spec",
        "scripts/tuna-release",
    ] {
        let text = read(recipe);
        assert!(
            text.lines().any(|line| {
                line.trim_start().starts_with("install ") && line.contains(SERVICE)
            }),
            "{recipe} does not install {SERVICE}"
        );
    }
}

/// A private session bus that activates the shipped service file, with
/// the built host binary in place of the installed one: an item that
/// registers while nothing owns the watcher name is accepted and kept.
#[test]
fn an_item_started_before_the_shell_activates_the_watcher() {
    let dir = tempfile::tempdir().expect("tempdir");
    let installed = "Exec=/usr/bin/tuna-shell-host ";
    let service = read(SERVICE);
    assert!(service.contains(installed), "unexpected Exec line");
    let built = format!("Exec={} ", env!("CARGO_BIN_EXE_tuna-shell-host"));
    std::fs::write(
        dir.path().join(format!("{NAME}.service")),
        service.replace(installed, &built),
    )
    .expect("service file");
    let config = dir.path().join("bus.conf");
    std::fs::write(
        &config,
        format!(
            r#"<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <servicedir>{}</servicedir>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#,
            dir.path().display()
        ),
    )
    .expect("bus config");

    let Ok(mut daemon) = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address"])
        .env("XDG_CURRENT_DESKTOP", "Tuna:GNOME")
        .stdout(Stdio::piped())
        .spawn()
    else {
        eprintln!("SKIP activation test: no dbus-daemon on PATH");
        return;
    };
    let mut address = String::new();
    std::io::BufReader::new(daemon.stdout.take().expect("stdout"))
        .read_line(&mut address)
        .expect("bus address");

    let result: zbus::Result<(String, Vec<String>)> = zbus::block_on(async {
        let item = zbus::connection::Builder::address(address.trim())
            .build()
            .await?;
        item.call_method(
            Some(NAME),
            "/StatusNotifierWatcher",
            Some(NAME),
            "RegisterStatusNotifierItem",
            &("/StatusNotifierItem",),
        )
        .await?;
        let reply = item
            .call_method(
                Some(NAME),
                "/StatusNotifierWatcher",
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(NAME, "RegisteredStatusNotifierItems"),
            )
            .await?;
        let value: zbus::OwnedVariant = reply.body().deserialize()?;
        let me = item.unique_name().expect("unique name").to_string();
        Ok((me, Vec::<String>::try_from(value)?))
    });
    let _ = daemon.kill();
    let _ = daemon.wait();

    let (me, items) = result.expect("registration activates the watcher");
    assert_eq!(items, [format!("{me}/StatusNotifierItem")]);
}
