//! Directory watches survive atomic file replacement. If the requested
//! directory does not exist yet, watch the next component in its nearest
//! existing ancestor and move the watch down after it appears.

use gio::glib;
use gio::prelude::*;
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use tuna_extension::image::Image;

use super::host::SHELL;

#[derive(Clone, Copy)]
pub(super) enum Interest {
    Manifests,
    Directory,
    File,
}

pub(super) struct Watch {
    path: PathBuf,
    interest: Interest,
    notify: Rc<dyn Fn()>,
    monitor: Option<(PathBuf, (u64, u64), gio::FileMonitor)>,
}

impl Watch {
    pub(super) fn new(path: PathBuf, interest: Interest, notify: Rc<dyn Fn()>) -> Self {
        let mut watch = Self {
            path,
            interest,
            notify,
            monitor: None,
        };
        watch.refresh();
        watch
    }

    pub(super) fn refresh(&mut self) {
        let dir = match self.interest {
            Interest::File => self.path.parent().expect("absolute executable path"),
            _ => &self.path,
        };
        let Some((anchor, identity)) = dir.ancestors().find_map(|path| {
            let m = fs::metadata(path).ok()?;
            m.is_dir().then(|| (path, (m.dev(), m.ino())))
        }) else {
            self.cancel();
            return;
        };
        if self
            .monitor
            .as_ref()
            .is_some_and(|(path, old, _)| path == anchor && *old == identity)
        {
            return;
        }
        // The nearest existing ancestor: watch the directory itself, or
        // else the first missing component under that ancestor.
        let next = dir
            .strip_prefix(anchor)
            .ok()
            .and_then(|rest| rest.components().next());
        let (interest, target) = match next {
            Some(next) => (Interest::File, anchor.join(next)),
            None => (self.interest, self.path.clone()),
        };
        let anchor = anchor.to_owned();
        self.cancel();
        match gio::File::for_path(&anchor)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            Ok(monitor) => {
                let notify = self.notify.clone();
                let watched = anchor.clone();
                monitor.connect_changed(move |_, src, dest, _| {
                    let matches = |file: &gio::File| {
                        file.path().is_some_and(|path| {
                            path == watched
                                || match interest {
                                    Interest::File => path == target,
                                    Interest::Directory => true,
                                    Interest::Manifests => {
                                        path.extension().is_some_and(|e| e == "toml")
                                    }
                                }
                        })
                    };
                    if matches(src) || dest.is_some_and(matches) {
                        notify();
                    }
                });
                self.monitor = Some((anchor, identity, monitor));
            }
            Err(error) => eprintln!("{SHELL}: cannot watch {}: {error}", anchor.display()),
        }
    }

    fn cancel(&mut self) {
        if let Some((_, _, monitor)) = self.monitor.take() {
            monitor.cancel();
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// A file or a directory to be told about, which need not exist yet.
///
/// Gio's own monitor of a path whose parent is missing looks for it again
/// every four seconds, for as long as it is missing. This one sleeps on the
/// nearest directory there is, and moves down as the rest appears.
pub struct PathWatch {
    _watch: Rc<RefCell<Option<Watch>>>,
}

impl PathWatch {
    pub fn file(path: PathBuf, changed: impl Fn() + 'static) -> Self {
        Self::new(path, Interest::File, changed)
    }

    /// Anything in the directory.
    // Runa builds this file too, and watches the apps with it.
    #[allow(dead_code)]
    pub fn directory(path: PathBuf, changed: impl Fn() + 'static) -> Self {
        Self::new(path, Interest::Directory, changed)
    }

    fn new(path: PathBuf, interest: Interest, changed: impl Fn() + 'static) -> Self {
        let slot: Rc<RefCell<Option<Watch>>> = Rc::default();
        let weak = Rc::downgrade(&slot);
        let changed = Rc::new(changed);
        let notify = Rc::new(move || {
            let (weak, changed) = (weak.clone(), changed.clone());
            // Not from within the monitor that is about to be replaced.
            glib::MainContext::ref_thread_default().spawn_local(async move {
                let Some(slot) = weak.upgrade() else { return };
                if let Some(watch) = slot.borrow_mut().as_mut() {
                    watch.refresh();
                }
                changed();
            });
        });
        *slot.borrow_mut() = Some(Watch::new(path, interest, notify));
        Self { _watch: slot }
    }
}

pub(super) struct Binary {
    path: Watch,
    resolved: Option<Watch>,
    image: Option<Image>,
}

impl Binary {
    pub(super) fn new(path: PathBuf, notify: Rc<dyn Fn()>) -> Self {
        let mut watch = Self {
            path: Watch::new(path, Interest::File, notify),
            resolved: None,
            image: None,
        };
        watch.refresh();
        watch
    }

    pub(super) fn path(&self) -> &Path {
        &self.path.path
    }

    pub(super) fn refresh(&mut self) -> bool {
        self.path.refresh();
        // Also follow changes to the target of a packaged symlink. Keep
        // that watch if the target temporarily vanishes during a rebuild.
        if let Ok(path) = self.path.path.canonicalize() {
            if path == self.path.path {
                self.resolved = None;
            } else if self.resolved.as_ref().is_none_or(|w| w.path != path) {
                self.resolved = Some(Watch::new(path, Interest::File, self.path.notify.clone()));
            }
        }
        if let Some(target) = self.resolved.as_mut() {
            target.refresh();
        }
        let next = Image::read(&self.path.path);
        let replaced = next.is_some() && next != self.image;
        self.image = next;
        replaced
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::time::{Duration, Instant};

    fn wait_for(context: &glib::MainContext, events: &Cell<usize>) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while events.get() == 0 && Instant::now() < deadline {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(events.replace(0) > 0, "Gio did not report the change");
    }

    #[test]
    fn a_new_discovery_dir_then_atomic_manifest_install_are_observed() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("tuna/extensions");
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let events = Rc::new(Cell::new(0));
                let sink = events.clone();
                let mut watch = Watch::new(
                    dir.clone(),
                    Interest::Manifests,
                    Rc::new(move || sink.set(sink.get() + 1)),
                );
                fs::create_dir_all(&dir).unwrap();
                wait_for(&context, &events);
                watch.refresh();
                let manifest = dir.join("org.example.New.toml");
                let staging = dir.join("temp");
                fs::write(&staging, "new").unwrap();
                fs::rename(&staging, &manifest).unwrap();
                wait_for(&context, &events);
                fs::remove_file(manifest).unwrap();
                wait_for(&context, &events);
            })
            .unwrap();
    }

    #[test]
    fn a_followed_file_is_seen_once_its_missing_directories_appear() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("run/tuna-update/status.json");
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let events = Rc::new(Cell::new(0));
                let sink = events.clone();
                let _follow = PathWatch::file(file.clone(), move || sink.set(sink.get() + 1));
                fs::create_dir(root.path().join("run")).unwrap();
                wait_for(&context, &events);
                fs::create_dir(file.parent().unwrap()).unwrap();
                wait_for(&context, &events);
                fs::write(&file, "{}").unwrap();
                wait_for(&context, &events);
            })
            .unwrap();
    }

    #[test]
    fn a_symlink_target_replaced_atomically_reports_one_new_image() {
        let root = tempfile::tempdir().unwrap();
        let target_dir = root.path().join("libexec");
        fs::create_dir(&target_dir).unwrap();
        let target = target_dir.join("image");
        let link = root.path().join("extension");
        fs::write(&target, "first").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&target, &link).unwrap();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let events = Rc::new(Cell::new(0));
                let sink = events.clone();
                let mut watch = Binary::new(link, Rc::new(move || sink.set(sink.get() + 1)));
                let staging = target_dir.join("new");
                fs::write(&staging, "second").unwrap();
                fs::set_permissions(&staging, fs::Permissions::from_mode(0o700)).unwrap();
                fs::rename(staging, &target).unwrap();
                wait_for(&context, &events);
                assert!(watch.refresh());
                assert!(
                    !watch.refresh(),
                    "two events for one image must not relaunch it twice"
                );
                fs::remove_file(&target).unwrap();
                wait_for(&context, &events);
                assert!(!watch.refresh(), "the executable is not available yet");
                fs::write(&target, "third").unwrap();
                wait_for(&context, &events);
                assert!(
                    !watch.refresh(),
                    "a non-executable staging file is not ready"
                );
                fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
                wait_for(&context, &events);
                assert!(watch.refresh());
            })
            .unwrap();
    }
}
