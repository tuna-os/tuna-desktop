//! What keeps programs from downloading a whole drive by opening its files
//! (ADR 0020): a limit on the downloads that opens through a mount may start,
//! and no download at all for known background readers.
//!
//! Nothing here logs: names and errors may be private.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// LocalSearch's indexer and extractor, and their names before the rename.
const LOCALSEARCH: [&str; 4] = [
    "localsearch-3",
    "tracker-miner-fs-3",
    "localsearch-extractor-3",
    "tracker-extract-3",
];

/// Programs that run other ones: a `.thumbnailer` file that names one says
/// nothing about who the reader is, and refusing it would refuse much else.
/// Compared without a version, such as of `python3.12`.
const LAUNCHERS: [&str; 30] = [
    "ash",
    "bash",
    "busybox",
    "bwrap",
    "coreutils",
    "csh",
    "dash",
    "env",
    "fish",
    "flatpak",
    "flatpak-spawn",
    "gjs",
    "gjs-console",
    "ionice",
    "java",
    "ksh",
    "lua",
    "mono",
    "nice",
    "node",
    "perl",
    "python",
    "ruby",
    "sh",
    "snap",
    "systemd-run",
    "tcsh",
    "timeout",
    "wine",
    "zsh",
];

/// How many downloads, and of how many bytes, may start in any `window`.
#[derive(Debug, Clone, Copy)]
pub struct Limit {
    pub downloads: usize,
    pub bytes: u64,
    pub window: Duration,
}

impl Default for Limit {
    fn default() -> Self {
        Self {
            downloads: 20,
            bytes: 1 << 30,
            window: Duration::from_secs(60),
        }
    }
}

struct Limiter {
    limit: Limit,
    /// The downloads of the last window, with their sizes.
    started: VecDeque<(Instant, u64)>,
    /// When a refusal was last to be told.
    told: Option<Instant>,
}

/// A download that may not start.
#[derive(Debug, PartialEq, Eq)]
struct Refused {
    /// Whether to tell the person: at most once in a window.
    tell: bool,
}

impl Limiter {
    fn new(limit: Limit) -> Self {
        Self {
            limit,
            started: VecDeque::new(),
            told: None,
        }
    }

    /// Counts a download of `size` bytes that starts `now`, if it may. One
    /// that is larger than the limit may when nothing else is in the window.
    fn admit(&mut self, size: u64, now: Instant) -> Result<(), Refused> {
        let window = self.limit.window;
        let past = |at: Instant| now.saturating_duration_since(at) >= window;
        while self.started.front().is_some_and(|&(at, _)| past(at)) {
            self.started.pop_front();
        }
        let bytes = self
            .started
            .iter()
            .fold(size, |sum, &(_, size)| sum.saturating_add(size));
        let fits = self.started.len() < self.limit.downloads && bytes <= self.limit.bytes;
        if fits || self.started.is_empty() {
            self.started.push_back((now, size));
            return Ok(());
        }
        let tell = self.told.is_none_or(past);
        if tell {
            self.told = Some(now);
        }
        Err(Refused { tell })
    }
}

/// The programs that are refused downloads.
#[derive(Debug, Default)]
pub struct Readers {
    /// Resolved paths.
    programs: Vec<PathBuf>,
}

impl Readers {
    /// The programs named by the installed `.thumbnailer` files.
    pub fn installed() -> Self {
        let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let home = variable("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(Path::new(&variable("HOME")?).join(".local/share")));
        let system = variable("XDG_DATA_DIRS").unwrap_or("/usr/local/share:/usr/share".into());
        let data: Vec<_> = home
            .into_iter()
            .chain(std::env::split_paths(&system))
            .filter(|folder| folder.is_absolute())
            .collect();
        let search = variable("PATH").unwrap_or("/usr/local/bin:/usr/bin:/bin".into());
        Self::from_data_folders(&data, &search)
    }

    /// Those of the `thumbnailers` folders in `data`. A name without a folder
    /// is looked up in `search`, a list as `PATH` is.
    pub fn from_data_folders(data: &[PathBuf], search: &OsStr) -> Self {
        let files = data
            .iter()
            .filter_map(|folder| fs::read_dir(folder.join("thumbnailers")).ok())
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| path.extension() == Some(OsStr::new("thumbnailer")));
        let mut programs: Vec<_> = files
            .filter_map(|file| fs::read_to_string(file).ok())
            .filter_map(|text| program(&text, search))
            .collect();
        programs.sort();
        programs.dedup();
        Self { programs }
    }

    /// Whether the process or thread `pid` runs one of them, or LocalSearch.
    /// A process that cannot be read does not.
    fn include(&self, pid: u32) -> bool {
        fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|program| self.is_reader(&program))
    }

    fn is_reader(&self, program: &Path) -> bool {
        let name = program.file_name().and_then(OsStr::to_str);
        name.is_some_and(|name| LOCALSEARCH.contains(&name))
            || self.programs.iter().any(|reader| reader == program)
    }
}

fn is_launcher(program: &Path) -> bool {
    let name = program.file_name().and_then(OsStr::to_str).unwrap_or("");
    let version = |c: char| c.is_ascii_digit() || matches!(c, '.' | '-');
    LAUNCHERS.contains(&name.trim_end_matches(version))
}

/// The resolved program of the `Exec` line of a `.thumbnailer` file, unless it
/// is a launcher or is not installed.
fn program(text: &str, search: &OsStr) -> Option<PathBuf> {
    let exec = text
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("Exec")?
                .trim_start()
                .strip_prefix('=')
        })?
        .trim_start();
    let named = match exec.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None => exec.split_whitespace().next()?,
    };
    let named = Path::new(named);
    let found = if named.is_absolute() {
        named.canonicalize().ok()?
    } else {
        std::env::split_paths(search)
            .filter(|folder| folder.is_absolute())
            .find_map(|folder| folder.join(named).canonicalize().ok())?
    };
    // Both, as `sh` may be a link to a program of another name.
    (!is_launcher(named) && !is_launcher(&found)).then_some(found)
}

type Notify = Box<dyn Fn() + Send + Sync>;

/// What the opens through a mount are held to.
pub struct Guard {
    limiter: Mutex<Limiter>,
    readers: Readers,
    notify: Notify,
}

impl Guard {
    /// `notify` tells the person that the limit was hit. It must not wait.
    pub fn new(limit: Limit, readers: Readers, notify: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            limiter: Mutex::new(Limiter::new(limit)),
            readers,
            notify: Box::new(notify),
        }
    }

    /// The one of all drives of the process: the default limit, the installed
    /// readers as of the first use, and a desktop notification.
    pub(crate) fn shared() -> Arc<Self> {
        static SHARED: OnceLock<Arc<Guard>> = OnceLock::new();
        let guard = || {
            let readers = Readers::installed();
            Arc::new(Self::new(
                Limit::default(),
                readers,
                crate::open::notify_limit,
            ))
        };
        SHARED.get_or_init(guard).clone()
    }

    /// Whether the process or thread `pid` may not start a download.
    pub(crate) fn refuses(&self, pid: u32) -> bool {
        self.readers.include(pid)
    }

    /// Counts a download of `size` bytes that is about to start, if it may.
    pub(crate) fn admit(&self, size: u64) -> bool {
        let admitted = {
            let mut limiter = self.limiter.lock().unwrap_or_else(PoisonError::into_inner);
            limiter.admit(size, Instant::now())
        };
        if admitted == Err(Refused { tell: true }) {
            (self.notify)();
        }
        admitted.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn at_most_the_limit_of_downloads_starts_in_any_window() {
        let limit = Limit {
            downloads: 2,
            bytes: 100,
            window: 60 * SECOND,
        };
        let (mut limiter, start) = (Limiter::new(limit), Instant::now());
        let mut admit = |size, after| limiter.admit(size, start + after * SECOND);
        assert_eq!(admit(1, 0), Ok(()));
        assert_eq!(admit(1, 30), Ok(()));
        assert_eq!(admit(1, 40), Err(Refused { tell: true }));
        assert_eq!(admit(1, 59), Err(Refused { tell: false }));
        // The first is a window old, and the refused ones were not counted.
        assert_eq!(admit(1, 60), Ok(()));
        assert_eq!(admit(1, 89), Err(Refused { tell: false }));
        assert_eq!(admit(1, 90), Ok(()));
        // A window after it was last told.
        assert_eq!(admit(1, 100), Err(Refused { tell: true }));
    }

    #[test]
    fn a_larger_download_starts_only_alone() {
        let limit = Limit {
            downloads: 20,
            bytes: 100,
            window: 60 * SECOND,
        };
        let (mut limiter, start) = (Limiter::new(limit), Instant::now());
        let mut admit = |size, after| limiter.admit(size, start + after * SECOND).is_ok();
        assert!(admit(u64::MAX, 0));
        assert!(!admit(1, 1));
        assert!(admit(60, 60));
        assert!(admit(40, 61));
        assert!(!admit(1, 62));
        assert!(!admit(101, 119));
        assert!(admit(101, 121));
    }

    #[test]
    fn the_person_is_told_of_the_limit_once() {
        let told = Arc::new(AtomicUsize::new(0));
        let count = told.clone();
        let limit = Limit {
            downloads: 1,
            ..Limit::default()
        };
        let guard = Guard::new(limit, Readers::default(), move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        assert!(guard.admit(1));
        assert!(!guard.admit(1) && !guard.admit(1));
        assert_eq!(told.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn readers_are_the_programs_of_thumbnailer_files_but_no_launchers() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (bin, data) = (base.join("bin"), base.join("data"));
        let thumbnailers = data.join("thumbnailers");
        fs::create_dir_all(&thumbnailers).unwrap();
        fs::create_dir(&bin).unwrap();
        for program in ["by-name", "by-path", "quoted one", "python3.12", "dash"] {
            fs::write(bin.join(program), "").unwrap();
        }
        symlink("dash", bin.join("sh")).unwrap();
        symlink("python3.12", bin.join("python3")).unwrap();
        let by_path = bin.join("by-path").display().to_string();
        let quoted = format!("\"{}\"", bin.join("quoted one").display());
        let execs = [
            "by-name %i %o",
            &by_path,
            &quoted,
            "sh -c 'by-name'",
            "python3 script",
            "env A=1 by-name",
            "not-installed %i",
        ];
        for (at, exec) in execs.iter().enumerate() {
            let text = format!("[Thumbnailer Entry]\nTryExec=sh\nExec={exec}\n");
            fs::write(thumbnailers.join(format!("{at}.thumbnailer")), text).unwrap();
        }
        fs::write(thumbnailers.join("other.txt"), "Exec=dash").unwrap();
        let readers = Readers::from_data_folders(&[data], bin.as_os_str());
        let expected = ["by-name", "by-path", "quoted one"].map(|name| bin.join(name));
        assert_eq!(readers.programs, expected);
    }

    #[test]
    fn localsearch_is_a_reader_with_its_indexer_and_its_extractor() {
        let readers = Readers::default();
        for name in [
            "localsearch-3",
            "tracker-miner-fs-3",
            "localsearch-extractor-3",
            "tracker-extract-3",
        ] {
            assert!(
                readers.is_reader(&Path::new("/usr/libexec").join(name)),
                "{name}"
            );
        }
        // The command line tool, which a person runs.
        assert!(!readers.is_reader(Path::new("/usr/bin/localsearch")));
    }

    #[test]
    fn a_reader_is_told_by_the_program_of_its_process() {
        let own = std::env::current_exe().unwrap().canonicalize().unwrap();
        let readers = Readers {
            programs: vec![own],
        };
        assert!(readers.include(std::process::id()));
        // A thread id stands for its process.
        let thread = fs::read_link("/proc/thread-self").unwrap();
        let thread = thread.file_name().unwrap().to_str().unwrap();
        assert!(readers.include(thread.parse().unwrap()));
        assert!(!Readers::default().include(std::process::id()));
        // One that cannot be read is let through.
        assert!(!readers.include(u32::MAX));
    }
}
