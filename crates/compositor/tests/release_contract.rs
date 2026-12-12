//! Static release contract: the plan criteria that need no build and no
//! package tooling.
//!
//! `scripts/tuna-release` must stay an executable fail-fast script that
//! stamps `TUNA_VERSION`, stages the seven binaries plus the session entry,
//! generates the control metadata from the stamp, and builds via
//! `dpkg-deb`. `docs/release.md` must keep the checklist and the
//! notes-template sections; `docs/install.md` must keep the package-install
//! path with its upgrade/uninstall data-preservation notes. The full
//! end-to-end proof stays in CI and `scripts/check-release-package`.
//! Follows the `launch_script.rs` pin-the-contract pattern.

use std::path::PathBuf;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned()
}

fn read_workspace(rel: &str) -> String {
    let path = workspace_root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{rel} reads: {err}"))
}

#[test]
fn release_script_is_an_executable_fail_fast_script() {
    let rel = "scripts/tuna-release";
    let meta = std::fs::metadata(workspace_root().join(rel)).expect("release script exists");
    #[cfg(unix)]
    assert_ne!(
        std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111,
        0,
        "release script must be executable"
    );

    let status = std::process::Command::new("sh")
        .arg("-n")
        .arg(workspace_root().join(rel))
        .status()
        .expect("sh runs");
    assert!(status.success(), "release script passes sh -n");

    let body = read_workspace(rel);
    assert!(body.contains("set -eu"), "release script must fail fast");
}

#[test]
fn release_script_stages_layout_and_metadata_from_the_stamp() {
    let body = read_workspace("scripts/tuna-release");
    for token in [
        "TUNA_VERSION",
        "tuna-compositor",
        "tuna-session",
        "tuna-shell-gtk",
        "tuna-shell-host",
        "tuna-ibus-bridge",
        "tuna-x11-frames",
        "tuna.desktop",
        "pam.d/tuna-lock",
        "share/pam.d/tuna-lock-fingerprint",
        "DEBIAN/control",
        "Version:",
        "Depends:",
        "dpkg-deb",
        "--version",
    ] {
        assert!(
            body.contains(token),
            "release script must derive the package from the stamp ({token})"
        );
    }
}

#[test]
fn both_lock_pam_services_ship_as_preserved_configuration() {
    // #1162 F5: fingerprint unlock runs its own `tuna-lock-fingerprint`
    // service, shipped exactly like `tuna-lock`: a dpkg conffile and an
    // Arch backup entry, so local edits or removals survive upgrades.
    let release = read_workspace("scripts/tuna-release");
    let conffiles = release
        .lines()
        .find(|line| line.contains("DEBIAN/conffiles\"") && line.starts_with("printf"))
        .expect("release script writes DEBIAN/conffiles");
    let pkgbuild = read_workspace("packaging/arch/PKGBUILD");
    let backup = pkgbuild
        .lines()
        .find(|line| line.starts_with("backup=("))
        .expect("PKGBUILD declares backup files");
    for service in ["tuna-lock", "tuna-lock-fingerprint"] {
        assert!(
            release.contains(&format!(
                "install -m0644 share/pam.d/{service} \"$STAGE/etc/pam.d/{service}\""
            )),
            "release script stages {service} 0644"
        );
        assert!(
            conffiles.contains(&format!("/etc/pam.d/{service} ")),
            "{service} is a dpkg conffile"
        );
        assert!(
            pkgbuild.contains(&format!(
                "install -Dm0644 \"$root/share/pam.d/{service}\" \"$pkgdir/etc/pam.d/{service}\""
            )),
            "PKGBUILD installs {service} 0644"
        );
        assert!(
            backup.contains(&format!("'etc/pam.d/{service}'")),
            "{service} is an Arch backup file"
        );
    }
}

#[test]
fn smartcard_lock_pam_service_ships_in_the_arch_package() {
    // #366: smart-card unlock runs its own `tuna-lock-smartcard` service
    // (pam_sss, as GDM's gdm-smartcard), shipped like the other lock
    // services as an Arch backup file. The Debian package does not carry it
    // yet: its conffile list is pinned by the transition policy.
    let pkgbuild = read_workspace("packaging/arch/PKGBUILD");
    let backup = pkgbuild
        .lines()
        .find(|line| line.starts_with("backup=("))
        .expect("PKGBUILD declares backup files");
    assert!(backup.contains("'etc/pam.d/tuna-lock-smartcard'"));
    assert!(pkgbuild.contains(
        "install -Dm0644 \"$root/share/pam.d/tuna-lock-smartcard\" \"$pkgdir/etc/pam.d/tuna-lock-smartcard\""
    ));
    let service = read_workspace("share/pam.d/tuna-lock-smartcard");
    let rules: Vec<Vec<&str>> = service
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.split_whitespace().collect())
        .collect();
    assert_eq!(
        rules,
        vec![
            vec!["auth", "required", "pam_sss.so", "require_cert_auth"],
            vec!["account", "include", "login"]
        ],
        "smart-card PAM: pam_sss may only complete on a card (#1655), \
         login's account stack still applies"
    );
}

#[test]
fn debian_archive_is_root_owned_and_ships_the_gtk_shell() {
    // #476: system files must not keep the build user's uid/gid.
    let release = read_workspace("scripts/tuna-release");
    assert!(
        release.contains("dpkg-deb --root-owner-group --build"),
        "release script must normalize archive ownership to root"
    );
    // #468: the preferred GTK shell is listed, owned and installed cleanly.
    let check = read_workspace("scripts/check-deb-clean-install");
    for token in [
        "dpkg-deb -c",
        "root/root",
        "./usr/bin/tuna-shell-gtk",
        "apt-get install",
    ] {
        assert!(check.contains(token), "clean-install check keeps {token}");
    }
    let ci = read_workspace(".github/workflows/ci.yml");
    assert!(
        ci.contains("scripts/check-deb-clean-install package-artifacts/*.deb"),
        "CI must install the built .deb on a clean image"
    );
}

#[test]
fn release_notes_template_keeps_the_required_sections() {
    let doc = read_workspace("docs/release.md");
    for token in [
        "## Checklist",
        "scripts/tuna-release",
        "git tag vX.Y.Z",
        "## Release notes template",
        "## Changes",
        "## Known limitations",
        "## Supported configurations",
        "## Upgrade and uninstall",
    ] {
        assert!(
            doc.contains(token),
            "release doc must keep the runbook shape ({token})"
        );
    }
}

#[test]
fn install_doc_covers_package_install_and_data_preservation() {
    let doc = read_workspace("docs/install.md");
    for token in [
        "apt install",
        "Dependencies resolve automatically",
        "login screen",
        "Upgrading",
        "removing the package",
        "preserv",
    ] {
        assert!(
            doc.contains(token),
            "install doc must cover the package flow ({token})"
        );
    }
}

#[test]
fn release_requires_a_filled_visual_review() {
    let script = read_workspace("scripts/tuna-release");
    for token in ["docs/reviews/$RELEASE_TAG.md", "TBD"] {
        assert!(
            script.contains(token),
            "release script checks review: {token}"
        );
    }
    let template = read_workspace("docs/reviews/TEMPLATE.md");
    for section in [
        "## Reviewer",
        "## Inputs",
        "## Journeys",
        "## Sign-off",
        "marlin:gnome",
    ] {
        assert!(
            template.contains(section),
            "review template keeps {section}"
        );
    }
    assert!(
        read_workspace("docs/release.md").contains("docs/reviews/vX.Y.Z.md"),
        "release checklist names the review step"
    );
}

#[test]
fn arch_package_stamps_and_checks_the_version() {
    let pkgbuild = read_workspace("packaging/arch/PKGBUILD");
    for token in [
        "TUNA_VERSION",
        "tuna-compositor",
        "tuna-session",
        "tuna-shell-host",
        "tuna-shell-gtk",
        "tuna-ibus-bridge",
        "tuna-x11-frames",
        "gtk4-layer-shell",
        "pam.d/tuna-lock",
        "pam.d/tuna-lock-fingerprint",
        "tuna.desktop",
        "check()",
        "--locked",
    ] {
        assert!(pkgbuild.contains(token), "PKGBUILD keeps {token}");
    }
    let containerfile = read_workspace("packaging/marlin/Containerfile");
    assert!(containerfile.contains("ghcr.io/tuna-os/marlin:gnome"));
    // Selectable at login now that the lock screen unlocks through PAM
    // under GDM (#62): the session and its PAM service must both ship.
    assert!(containerfile.contains("Name=Tuna Desktop (preview)"));
    assert!(containerfile.contains("test -f /etc/pam.d/tuna-lock"));
    assert!(containerfile.contains("test -f /etc/pam.d/tuna-lock-fingerprint"));
    assert!(!containerfile.contains("mv /usr/share/wayland-sessions/tuna.desktop"));
    // Both installed executables are checked through the bounded diagnostic
    // loop; a missing executable or failed version command aborts the build.
    assert!(containerfile.contains("for bin in tuna-compositor tuna-shell-gtk; do"));
    assert!(containerfile.contains("command -v \"$bin\" && test -f \"/usr/bin/$bin\""));
    assert!(containerfile.contains("test -x \"/usr/bin/$bin\""));
    assert!(containerfile.contains("\"$bin\" --version || exit 1;"));
}

/// #1164: both package formats ship the login screen, inactive. The unit
/// replaces GNOME Shell's greeter unit; the drop-in that selects it is data
/// an image copies over GDM's own drop-in, never a file at GDM's path.
#[test]
fn packages_ship_the_login_screen_inactive() {
    for (path, unit, drop_in) in [
        (
            "scripts/tuna-release",
            "\"$STAGE/usr/lib/systemd/user/tuna-greeter.service\"",
            "\"$STAGE/usr/share/tuna-desktop/greeter/gnome-login.session.conf\"",
        ),
        (
            "packaging/arch/PKGBUILD",
            "\"$pkgdir/usr/lib/systemd/user/tuna-greeter.service\"",
            "\"$pkgdir/usr/share/tuna-desktop/greeter/gnome-login.session.conf\"",
        ),
    ] {
        let body = read_workspace(path);
        for token in [
            "-p tuna-greeter",
            "tuna-x11-frames tuna-greeter; do",
            "share/systemd/user/tuna-greeter.service",
            "share/greeter/gnome-login.session.conf",
            unit,
            drop_in,
        ] {
            assert!(body.contains(token), "{path} ships the greeter ({token})");
        }
        assert!(
            !body.contains("gnome-session@gnome-login.target.d/"),
            "{path} must not enable the login screen by itself"
        );
    }
    let unit = read_workspace("share/systemd/user/tuna-greeter.service");
    for line in [
        "ExecStart=/usr/bin/tuna-compositor --greeter",
        "Type=simple",
        "OnFailure=gnome-session-shutdown.target",
        "CollectMode=inactive-or-failed",
        "Requisite=gnome-session-initialized.target",
        "PartOf=gnome-session-initialized.target",
        "Before=gnome-session-initialized.target",
        "Restart=no",
    ] {
        assert!(
            unit.lines().any(|l| l == line),
            "tuna-greeter.service: {line}"
        );
    }
    let drop_in = read_workspace("share/greeter/gnome-login.session.conf");
    let requires: Vec<&str> = drop_in
        .lines()
        .filter(|l| l.starts_with("Requires="))
        .collect();
    assert_eq!(
        requires,
        [
            "Requires=gnome-session-basic-services.target",
            "Requires=tuna-greeter.service"
        ]
    );
    let containerfile = read_workspace("packaging/marlin/Containerfile");
    assert!(containerfile.contains("tuna-greeter --version"));
    assert!(containerfile.contains("test -f /usr/lib/systemd/user/tuna-greeter.service"));
}

fn extract_semver_from_pkgbuild(body: &str) -> &str {
    body.lines()
        .find_map(|line| line.strip_prefix("_semver="))
        .map(str::trim)
        .expect("PKGBUILD defines _semver")
}

#[test]
fn copr_spec_and_flake_match_arch_version_and_ship_runtime_contract() {
    let pkgbuild = read_workspace("packaging/arch/PKGBUILD");
    let semver = extract_semver_from_pkgbuild(&pkgbuild);

    let spec = read_workspace("packaging/copr/tuna-desktop.spec");
    assert!(
        spec.contains(&format!("!?tuna_semver:{semver}")),
        "COPR spec fallback semver must match PKGBUILD _semver ({semver})"
    );
    for token in [
        "TUNA_VERSION",
        "gtk4-layer-shell-devel",
        "-p tuna-extension-ports",
        "-p tuna-identityd",
        "tuna-compositor",
        "tuna-session",
        "tuna-shell-host",
        "tuna-shell-gtk",
        "tuna-ibus-bridge",
        "tuna-wallpaper-svg",
        "tuna-x11-frames",
        "tuna-greeter",
        "tuna-extensions",
        "tuna-identityd",
        "share/pam.d/tuna-lock",
        "share/pam.d/tuna-lock-fingerprint",
        "share/pam.d/tuna-lock-smartcard",
        "share/wayland-sessions/tuna.desktop",
        "%check",
        "--locked",
    ] {
        assert!(spec.contains(token), "COPR spec keeps {token}");
    }

    let flake = read_workspace("flake.nix");
    assert!(
        flake.contains(&format!("semver = \"{semver}\";")),
        "flake.nix semver must match PKGBUILD _semver ({semver})"
    );
    for token in [
        "TUNA_VERSION",
        "gtk4-layer-shell",
        "tuna-extension-ports",
        "tuna-identityd",
        "tuna-shell-gtk",
        "share/dbus-1/services/org.kde.StatusNotifierWatcher.service",
        "share/glib-2.0/schemas/org.tuna.shell.gschema.xml",
        "nested =",
        "devShells =",
    ] {
        assert!(flake.contains(token), "flake.nix keeps {token}");
    }

    let aur = workspace_root().join("scripts/tuna-aur-pkgbuild");
    let meta = std::fs::metadata(&aur).expect("scripts/tuna-aur-pkgbuild exists");
    #[cfg(unix)]
    assert_ne!(
        std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111,
        0,
        "scripts/tuna-aur-pkgbuild must be executable"
    );
}
