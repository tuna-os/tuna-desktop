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
//! - `image`: on an image-based system, a staged deployment (restart to
//!   finish) or a cached update the system found. On composefs only root
//!   may run `bootc status`, so a privileged service publishes `bootc status
//!   --json`, world-readable, in `/run/tuna-update/bootc-status.json` (write it
//!   aside and rename); `/run/composefs/staged-deployment` also says staged.
//!   Without the file, ostree (`/run/ostree-booted`) is asked directly:
//!   `bootc status --json`, else `rpm-ostree status --json`.
//!
//! Checks run off the main thread: the first a minute after start, then
//! every `check-interval` minutes, again soon after a Flatpak transaction
//! (`.changed` in an installation) or a change of the published image
//! status or staged marker, never on a metered network. A source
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

/// Where the system image's state shows.
#[derive(Debug, Clone)]
pub struct ImagePaths {
    /// Present on ostree, where the session user may ask `bootc` itself.
    ostree_booted: PathBuf,
    /// `bootc status --json` as a privileged service publishes it: on
    /// composefs only root may run it.
    published: PathBuf,
    /// Present on composefs while a deployment is staged.
    composefs_staged: PathBuf,
}

impl ImagePaths {
    pub fn under(root: &Path) -> Self {
        Self {
            ostree_booted: root.join("run/ostree-booted"),
            published: root.join("run/tuna-update/bootc-status.json"),
            composefs_staged: root.join("run/composefs/staged-deployment"),
        }
    }

    /// This system's, or those under `TUNA_SYSTEM_STATUS_ROOT` (proofs).
    pub fn system() -> Self {
        let root = std::env::var_os("TUNA_SYSTEM_STATUS_ROOT");
        Self::under(Path::new(root.as_deref().unwrap_or("/".as_ref())))
    }

    fn present(&self) -> bool {
        self.ostree_booted.exists() || self.published.exists() || self.composefs_staged.exists()
    }

    /// The image's state; `ask` runs the status commands. Blocking.
    pub fn image(&self, ask: impl FnOnce() -> Option<Image>) -> Image {
        // The marker can be newer than what was published.
        if self.composefs_staged.exists() {
            return Image::Staged;
        }
        std::fs::read_to_string(&self.published)
            .ok()
            .and_then(|json| parse_bootc(&json))
            .or_else(|| self.ostree_booted.exists().then(ask).flatten())
            .unwrap_or_default()
    }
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
    pub fn present(self, image: &ImagePaths) -> bool {
        match self {
            Source::Flatpak => true,
            Source::Image => image.present(),
        }
    }

    /// Run the check; blocking, so only off the main thread.
    pub fn check(self) -> Summary {
        match self {
            Source::Flatpak => run(&["flatpak", "remote-ls", "--updates", "--columns=ref"])
                .map(|out| parse_flatpak(&out))
                .unwrap_or_default(),
            Source::Image => {
                let image = ImagePaths::system().image(|| {
                    run(&["bootc", "status", "--json"])
                        .and_then(|out| parse_bootc(&out))
                        .or_else(|| {
                            run(&["rpm-ostree", "status", "--json"])
                                .and_then(|out| parse_rpm_ostree(&out))
                        })
                });
                Summary {
                    image,
                    ..Summary::default()
                }
            }
        }
    }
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
pub fn chosen(names: &[String], image: &ImagePaths) -> Vec<Source> {
    let mut sources = Vec::new();
    for source in names.iter().filter_map(|n| Source::from_name(n)) {
        if source.present(image) && !sources.contains(&source) {
            sources.push(source);
        }
    }
    sources
}

/// What says to check again: flatpak's record that an installation
/// changed, the published image status and the composefs staged marker.
pub fn changed_files() -> Vec<PathBuf> {
    let image = ImagePaths::system();
    vec![
        glib::user_data_dir().join("flatpak/.changed"),
        PathBuf::from("/var/lib/flatpak/.changed"),
        image.published,
        image.composefs_staged,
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

    /// An empty filesystem root of the test's own.
    fn root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tuna-updates-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("run/tuna-update")).unwrap();
        std::fs::create_dir_all(dir.join("run/composefs")).unwrap();
        dir
    }

    #[test]
    fn the_image_source_needs_an_image_based_system() {
        let names: Vec<String> = ["image", "flatpak", "flatpak", "bogus"]
            .map(String::from)
            .to_vec();
        for marker in [
            "run/ostree-booted",
            "run/tuna-update/bootc-status.json",
            "run/composefs/staged-deployment",
        ] {
            let dir = root("present");
            let paths = ImagePaths::under(&dir);
            assert_eq!(chosen(&names, &paths), [Source::Flatpak]);
            std::fs::write(dir.join(marker), "").unwrap();
            assert_eq!(
                chosen(&names, &paths),
                [Source::Image, Source::Flatpak],
                "{marker}"
            );
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn composefs_reads_what_was_published_and_never_asks_bootc() {
        let dir = root("composefs");
        let paths = ImagePaths::under(&dir);
        let ask = || panic!("only root may ask bootc on composefs");
        let published = dir.join("run/tuna-update/bootc-status.json");
        std::fs::write(
            &published,
            r#"{"status":{"staged":null,"booted":{"image":{"imageDigest":"sha256:a"},"cachedUpdate":{"imageDigest":"sha256:b"}}}}"#,
        )
        .unwrap();
        assert_eq!(paths.image(ask), Image::Available);
        // A deployment staged since the file was published.
        std::fs::write(dir.join("run/composefs/staged-deployment"), "").unwrap();
        assert_eq!(paths.image(ask), Image::Staged);
        // The marker alone is enough, also beside a broken file.
        std::fs::write(&published, "not json").unwrap();
        assert_eq!(paths.image(ask), Image::Staged);
        std::fs::remove_file(dir.join("run/composefs/staged-deployment")).unwrap();
        assert_eq!(paths.image(ask), Image::None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ostree_still_asks_the_status_commands() {
        let dir = root("ostree");
        let paths = ImagePaths::under(&dir);
        std::fs::write(dir.join("run/ostree-booted"), "").unwrap();
        assert_eq!(paths.image(|| Some(Image::Available)), Image::Available);
        assert_eq!(paths.image(|| None), Image::None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
