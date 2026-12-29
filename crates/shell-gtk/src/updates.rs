//! The update indicator (#1713): Flatpak and system-image updates waiting.
//!
//! GNOME 51 has no shell-side update indicator (GNOME Software notifies),
//! so this is off by default (`org.tuna.shell.updates enabled`); an image
//! such as Ohio turns it on. While anything is waiting:
//!
//! - a status icon (`software-update-available-symbolic`) shows in the
//!   top bar's system area, its accessible name saying what is waiting;
//! - an "Updates" tile shows in Quick Settings, its subtitle the counts.
//!   Pressing it opens the store: `org.tuna.shell.app-menu store-app-id`,
//!   else whatever handles `appstream:` (Bazaar, whose own pages list the
//!   updates; it has no entry point for an updates page).
//!
//! Sources are pluggable (`sources`, default both):
//!
//! - `flatpak`: `flatpak remote-ls --updates --columns=ref`, every
//!   installation (user and system), apps and runtimes counted apart;
//! - `image`: on an image-based system (`/run/ostree-booted`), `bootc
//!   status --json`, else `rpm-ostree status --json`: a staged deployment
//!   (restart to finish) or a cached update the system found. On composefs
//!   there is no `/run/ostree-booted` and `bootc status` needs root, so the
//!   system publishes that JSON as `/run/tuna-update/bootc-status.json`
//!   (Ohio's update service does).
//!
//! Checks run off the main thread: the first a minute after start, then
//! every `check-interval` minutes, again soon after a Flatpak transaction
//! (`.changed` in an installation), never on a metered network. A source
//! that is missing or fails counts nothing; it never shows an error.

use std::path::{Path, PathBuf};
use std::time::Duration;

pub const ICON: &str = "software-update-available-symbolic";
pub const TITLE: &str = "Updates";
pub const SCHEMA: &str = "org.tuna.shell.updates";
/// The first check waits for the session to settle.
pub const FIRST_CHECK: Duration = Duration::from_secs(60);
/// After a Flatpak transaction, wait for the burst of writes to end.
pub const AFTER_CHANGE: Duration = Duration::from_secs(5);

/// The system image's update state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Image {
    #[default]
    None,
    /// The system found a newer image (`cachedUpdate`, `cached-update`).
    Available,
    /// A newer image is staged: a restart finishes the update.
    Staged,
}

/// What is waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    pub apps: u32,
    pub runtimes: u32,
    pub image: Image,
}

impl Summary {
    pub fn any(&self) -> bool {
        self.apps > 0 || self.runtimes > 0 || self.image != Image::None
    }

    /// The tile's subtitle and the icon's accessible name, e.g. "3 apps,
    /// system restart".
    pub fn describe(&self) -> Option<String> {
        let mut parts = Vec::new();
        match self.apps {
            0 => {}
            1 => parts.push("1 app".to_owned()),
            n => parts.push(format!("{n} apps")),
        }
        match self.runtimes {
            0 => {}
            1 => parts.push("1 runtime".to_owned()),
            n => parts.push(format!("{n} runtimes")),
        }
        match self.image {
            Image::None => {}
            Image::Available => parts.push("system".to_owned()),
            Image::Staged => parts.push("system restart".to_owned()),
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    pub fn merge(self, other: Summary) -> Summary {
        Summary {
            apps: self.apps + other.apps,
            runtimes: self.runtimes + other.runtimes,
            image: if self.image == Image::None {
                other.image
            } else {
                self.image
            },
        }
    }
}

/// `flatpak remote-ls --updates --columns=ref`: one ref per line
/// (`app/<id>/<arch>/<branch>`); a header or blank line is skipped.
pub fn parse_flatpak(stdout: &str) -> Summary {
    let mut summary = Summary::default();
    for line in stdout.lines().map(str::trim) {
        if line.starts_with("app/") {
            summary.apps += 1;
        } else if line.starts_with("runtime/") {
            summary.runtimes += 1;
        }
    }
    summary
}

fn non_null<'a>(value: &'a serde_json::Value, path: &[&str]) -> Option<&'a serde_json::Value> {
    let mut v = value;
    for key in path {
        v = v.get(key)?;
    }
    (!v.is_null()).then_some(v)
}

/// `bootc status --json` (`org.containers.bootc/v1` BootcHost): a staged
/// deployment, else the booted one's `cachedUpdate` (from `bootc upgrade
/// --check` or the update timer). `None` when it is not BootcHost JSON.
pub fn parse_bootc(json: &str) -> Option<Image> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let status = v.get("status")?;
    if non_null(status, &["staged"]).is_some() {
        return Some(Image::Staged);
    }
    let booted = non_null(status, &["booted"])?;
    let cached = non_null(booted, &["cachedUpdate"]);
    let current = booted
        .pointer("/image/imageDigest")
        .and_then(|d| d.as_str());
    Some(match cached {
        Some(update) if update.get("imageDigest").and_then(|d| d.as_str()) != current => {
            Image::Available
        }
        _ => Image::None,
    })
}

/// `rpm-ostree status --json`: a deployment marked `staged`, else a
/// `cached-update` from `rpm-ostree upgrade --check`.
pub fn parse_rpm_ostree(json: &str) -> Option<Image> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let deployments = v.get("deployments")?.as_array()?;
    if deployments
        .iter()
        .any(|d| d.get("staged").and_then(|s| s.as_bool()) == Some(true))
    {
        return Some(Image::Staged);
    }
    Some(if non_null(&v, &["cached-update"]).is_some() {
        Image::Available
    } else {
        Image::None
    })
}

/// A source of pending updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Flatpak,
    Image,
}

impl Source {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "flatpak" => Some(Self::Flatpak),
            "image" => Some(Self::Image),
            _ => None,
        }
    }

    /// Whether this system has the source at all.
    pub fn present(self, ostree_booted: &Path) -> bool {
        match self {
            Source::Flatpak => true,
            Source::Image => ostree_booted.exists() || published(ostree_booted).exists(),
        }
    }

    /// Run the check; blocking, so only off the main thread.
    pub fn check(self) -> Summary {
        match self {
            Source::Flatpak => run(&["flatpak", "remote-ls", "--updates", "--columns=ref"])
                .map(|out| parse_flatpak(&out))
                .unwrap_or_default(),
            Source::Image => {
                let image = run(&["bootc", "status", "--json"])
                    .and_then(|out| parse_bootc(&out))
                    .or_else(|| {
                        let file = published(Path::new("/run/ostree-booted"));
                        parse_bootc(&std::fs::read_to_string(file).ok()?)
                    })
                    .or_else(|| {
                        run(&["rpm-ostree", "status", "--json"])
                            .and_then(|out| parse_rpm_ostree(&out))
                    })
                    .unwrap_or_default();
                Summary {
                    image,
                    ..Summary::default()
                }
            }
        }
    }
}

/// Where a privileged service leaves `bootc status --json`, beside
/// `ostree_booted` in `/run`.
fn published(ostree_booted: &Path) -> PathBuf {
    ostree_booted.with_file_name("tuna-update/bootc-status.json")
}

/// `argv`'s stdout when it exits 0.
fn run(argv: &[&str]) -> Option<String> {
    let out = std::process::Command::new(argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The sources named in `names` that this system has, in order, once each.
pub fn chosen(names: &[String], ostree_booted: &Path) -> Vec<Source> {
    let mut sources = Vec::new();
    for source in names.iter().filter_map(|n| Source::from_name(n)) {
        if source.present(ostree_booted) && !sources.contains(&source) {
            sources.push(source);
        }
    }
    sources
}

/// Where flatpak records that an installation changed.
pub fn changed_files() -> Vec<PathBuf> {
    vec![
        glib::user_data_dir().join("flatpak/.changed"),
        PathBuf::from("/var/lib/flatpak/.changed"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatpak_counts_apps_and_runtimes_apart() {
        let out = "Ref\napp/org.mozilla.firefox/x86_64/stable\napp/io.github.kolunmi.Bazaar/x86_64/stable\nruntime/org.gnome.Platform/x86_64/51\n\n";
        assert_eq!(
            parse_flatpak(out),
            Summary {
                apps: 2,
                runtimes: 1,
                image: Image::None
            }
        );
        assert!(!parse_flatpak("").any());
    }

    #[test]
    fn bootc_staged_beats_a_cached_update() {
        let staged = r#"{"apiVersion":"org.containers.bootc/v1","kind":"BootcHost","status":{"staged":{"image":{"imageDigest":"sha256:b"}},"booted":{"image":{"imageDigest":"sha256:a"},"cachedUpdate":null}}}"#;
        assert_eq!(parse_bootc(staged), Some(Image::Staged));
        let cached = r#"{"status":{"staged":null,"booted":{"image":{"imageDigest":"sha256:a"},"cachedUpdate":{"imageDigest":"sha256:b"}}}}"#;
        assert_eq!(parse_bootc(cached), Some(Image::Available));
        // A cached "update" that is the booted image is none.
        let same = r#"{"status":{"staged":null,"booted":{"image":{"imageDigest":"sha256:a"},"cachedUpdate":{"imageDigest":"sha256:a"}}}}"#;
        assert_eq!(parse_bootc(same), Some(Image::None));
        let idle = r#"{"status":{"staged":null,"booted":{"image":{"imageDigest":"sha256:a"},"cachedUpdate":null}}}"#;
        assert_eq!(parse_bootc(idle), Some(Image::None));
        assert_eq!(parse_bootc("not json"), None);
        assert_eq!(parse_bootc(r#"{"deployments":[]}"#), None);
    }

    #[test]
    fn rpm_ostree_staged_and_cached() {
        assert_eq!(
            parse_rpm_ostree(r#"{"deployments":[{"staged":true},{"booted":true}]}"#),
            Some(Image::Staged)
        );
        assert_eq!(
            parse_rpm_ostree(
                r#"{"deployments":[{"booted":true}],"cached-update":{"checksum":"x"}}"#
            ),
            Some(Image::Available)
        );
        assert_eq!(
            parse_rpm_ostree(r#"{"deployments":[{"booted":true}],"cached-update":null}"#),
            Some(Image::None)
        );
        assert_eq!(parse_rpm_ostree("{}"), None);
    }

    #[test]
    fn the_description_names_each_kind() {
        let s = Summary {
            apps: 3,
            runtimes: 1,
            image: Image::Staged,
        };
        assert_eq!(
            s.describe().as_deref(),
            Some("3 apps, 1 runtime, system restart")
        );
        let one = Summary {
            apps: 1,
            ..Summary::default()
        };
        assert_eq!(one.describe().as_deref(), Some("1 app"));
        let image = Summary {
            image: Image::Available,
            ..Summary::default()
        };
        assert_eq!(image.describe().as_deref(), Some("system"));
        assert_eq!(Summary::default().describe(), None);
        assert_eq!(
            one.merge(image),
            Summary {
                apps: 1,
                runtimes: 0,
                image: Image::Available
            }
        );
    }

    #[test]
    fn a_published_bootc_status_is_enough_for_the_image_source() {
        let dir = std::env::temp_dir().join(format!("tuna-published-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("tuna-update")).unwrap();
        let booted = dir.join("ostree-booted");
        assert!(!Source::Image.present(&booted));
        std::fs::write(published(&booted), "{}").unwrap();
        assert!(Source::Image.present(&booted));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_image_source_needs_an_image_based_system() {
        let dir = std::env::temp_dir().join(format!("tuna-updates-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let booted = dir.join("ostree-booted");
        let names: Vec<String> = ["image", "flatpak", "flatpak", "bogus"]
            .map(String::from)
            .to_vec();
        assert_eq!(chosen(&names, &booted), [Source::Flatpak]);
        std::fs::write(&booted, "").unwrap();
        assert_eq!(chosen(&names, &booted), [Source::Image, Source::Flatpak]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
