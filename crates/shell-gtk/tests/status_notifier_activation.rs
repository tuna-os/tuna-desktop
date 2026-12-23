//! Tray items that start before the shell (tuna-desktop #1484): the
//! session bus must be able to activate `org.kde.StatusNotifierWatcher`,
//! which needs both the shipped service file and every package recipe
//! installing it. The recipes' extension ports are checked here too.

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

/// `recipe` without comments, quotes and line continuations, its source
/// and package roots spelled the way the .deb recipe's destinations are:
/// `target/release/x`, `share/x` and `/usr/x`.
fn normalized(recipe: &str) -> String {
    let mut text: String = read(recipe)
        .replace("\\\n", " ")
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .flat_map(|line| [line, "\n"])
        .collect();
    for (from, to) in [
        ("\"", ""),
        ("$root/", ""),
        ("$target/", "target/release/"),
        ("%{buildroot}", ""),
        ("$pkgdir", ""),
        ("$STAGE", ""),
        ("%{_libexecdir}", "/usr/libexec"),
        ("%{_datadir}", "/usr/share"),
    ] {
        text = text.replace(from, to);
    }
    text
}

/// Whether a `for` loop of `text` over a pattern matching `source` runs
/// `install` into `dest`.
fn loop_installs(text: &str, source: &str, dest: &str) -> bool {
    text.split("\nfor ").skip(1).any(|rest| {
        let (Some((head, _)), Some((body, _))) =
            (rest.split_once("; do"), rest.split_once("\ndone"))
        else {
            return false;
        };
        let Some((var, patterns)) = head.split_once(" in ") else {
            return false;
        };
        patterns.split_whitespace().any(|p| glob_matches(p, source))
            && body.lines().any(|line| {
                line.starts_with("install ")
                    && line.contains(&format!(" ${var} "))
                    && line.contains(&format!(" {dest}"))
            })
    })
}

/// A shell pattern with at most one `*`, which does not match `/`.
fn glob_matches(pattern: &str, path: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == path,
        Some((start, end)) => path
            .strip_prefix(start)
            .and_then(|rest| rest.strip_suffix(end))
            .is_some_and(|middle| !middle.contains('/')),
    }
}

/// The extension ports (docs/extension-ports.md): every binary
/// `tuna-extension-ports` declares, with every shipped manifest, schema and
/// icon, is in the .deb, Arch and RPM packages (#1983).
#[test]
fn every_package_recipe_installs_the_extension_ports() {
    let mut files: Vec<(String, &str)> = read("crates/extension-ports/Cargo.toml")
        .lines()
        .filter_map(|line| line.strip_prefix("name = \"")?.strip_suffix('"'))
        .filter(|name| name.starts_with("tuna-ext-"))
        .map(|name| {
            (
                format!("target/release/{name}"),
                "/usr/libexec/tuna-extensions/",
            )
        })
        .collect();
    assert!(!files.is_empty(), "no tuna-ext-* binaries declared");
    for (dir, suffix, dest) in [
        (
            "share/tuna/extensions",
            ".toml",
            "/usr/share/tuna/extensions/",
        ),
        (
            "share/tuna/extensions/schemas",
            ".gschema.xml",
            // The spec's one loop keeps the path below extensions/.
            "/usr/share/tuna/extensions/",
        ),
    ] {
        let before = files.len();
        for entry in std::fs::read_dir(repo_root().join(dir)).expect(dir) {
            let name = entry.expect(dir).file_name().into_string().expect(dir);
            if name.ends_with(suffix) {
                files.push((format!("{dir}/{name}"), dest));
            }
        }
        assert!(files.len() > before, "no {suffix} files in {dir}");
    }

    for recipe in [
        "packaging/arch/PKGBUILD",
        "packaging/copr/tuna-desktop.spec",
        "scripts/tuna-release",
    ] {
        let text = normalized(recipe);
        assert!(
            text.lines().any(|line| {
                line.starts_with("cargo build ") && line.contains(" -p tuna-extension-ports ")
            }),
            "{recipe} does not build tuna-extension-ports"
        );
        for (source, dest) in &files {
            assert!(
                loop_installs(&text, source, dest),
                "{recipe} does not install {source} into {dest}"
            );
        }
        for line in [
            "glib-compile-schemas --strict /usr/share/tuna/extensions/schemas",
            "cp -a share/tuna/extensions/icons/. /usr/share/tuna/extensions/icons/",
        ] {
            assert!(text.lines().any(|l| l == line), "{recipe} lacks `{line}`");
        }
    }

    // rpmbuild packages only what %files lists.
    let spec = normalized("packaging/copr/tuna-desktop.spec");
    let (_, listed) = spec.split_once("\n%files\n").expect("%files");
    for dir in ["/usr/libexec/tuna-extensions/", "/usr/share/tuna/"] {
        assert!(listed.lines().any(|l| l == dir), "%files lacks {dir}");
    }
}

/// A private session bus that activates the shipped service file, with
/// the built host binary in place of the installed one: an item that
/// registers while nothing owns the watcher name is accepted and kept.
#[test]
fn an_item_started_before_the_shell_activates_the_watcher() {
    let dir = tempfile::tempdir().expect("tempdir");
    let installed = "Exec=/usr/bin/tuna-shell-gtk ";
    let service = read(SERVICE);
    assert!(service.contains(installed), "unexpected Exec line");
    let built = format!("Exec={} ", env!("CARGO_BIN_EXE_tuna-shell-gtk"));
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
