//! The file watch of a drive: tells the [`Alarm`] of its worker which files
//! changed, so that the next sync comes sooner. It syncs nothing itself.
//!
//! Each folder that a scan would enter has an inotify watch. Deletions and
//! moves out are not told. Nothing here logs: a path may be private.

use std::collections::BTreeMap;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;

use rustix::event::{eventfd, poll, EventfdFlags, PollFd, PollFlags};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::fs::{statat, AtFlags, Dir, FileType};
use rustix::io::Errno;

use crate::schedule::Alarm;
use crate::tree::{left_out, RelPath, Tree, MAX_DEPTH};

/// Starts the watch of the folder `root`, which ends and lets go of its watches
/// when the alarm is stopped. Returns once the folders there are watched. A
/// folder that cannot be watched is left to the timer.
pub(crate) fn start(root: &Path, alarm: &Arc<Alarm>) {
    let _ = try_start(root, alarm);
}

fn try_start(root: &Path, alarm: &Arc<Alarm>) -> io::Result<()> {
    let stop = Arc::new(eventfd(0, EventfdFlags::CLOEXEC)?);
    let inotify = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
    let mut watcher = Watcher {
        tree: Tree::open(root)?,
        inotify,
        folders: BTreeMap::new(),
    };
    // What is there now is for the sync that follows.
    watcher.add(None, &mut Vec::new());
    alarm.stops(stop.clone());
    let alarm = alarm.clone();
    std::thread::Builder::new()
        .name("clouddrive-watch".into())
        .spawn(move || watcher.run(&stop, &alarm))?;
    Ok(())
}

struct Watcher {
    tree: Tree,
    inotify: OwnedFd,
    /// The folder of each watch, `None` for the root.
    folders: BTreeMap<i32, Option<RelPath>>,
}

/// What one read of events told.
#[derive(Default)]
struct Batch {
    files: Vec<RelPath>,
    /// A file is still being written.
    writing: bool,
    /// Events were lost.
    overflow: bool,
}

impl Watcher {
    fn run(mut self, stop: &OwnedFd, alarm: &Alarm) {
        let mut buffer = [MaybeUninit::uninit(); 4096];
        loop {
            let mut ready = [
                PollFd::new(stop, PollFlags::IN),
                PollFd::new(&self.inotify, PollFlags::IN),
            ];
            match poll(&mut ready, None) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(_) => return,
            }
            if !ready[0].revents().is_empty() {
                return;
            }
            let Ok(events) = self.read(&mut buffer) else {
                return;
            };
            let mut batch = Batch::default();
            for (watch, flags, name) in events {
                self.handle(watch, flags, name.as_deref(), &mut batch);
            }
            if batch.overflow {
                // Folders may have appeared unseen. The files do not matter.
                self.add(None, &mut Vec::new());
                alarm.changed_unknown();
            }
            if !batch.files.is_empty() {
                alarm.changed(batch.files);
            } else if batch.writing {
                alarm.still_changing();
            }
        }
    }

    /// The events that are there now: (watch, flags, name).
    fn read(
        &self,
        buffer: &mut [MaybeUninit<u8>],
    ) -> io::Result<Vec<(i32, ReadFlags, Option<String>)>> {
        let mut reader = inotify::Reader::new(&self.inotify, buffer);
        let mut events = Vec::new();
        loop {
            match reader.next() {
                Ok(event) => {
                    let name = event.file_name();
                    // A name that is not UTF-8 cannot be synced.
                    let name = name.and_then(|name| name.to_str().ok());
                    events.push((event.wd(), event.events(), name.map(str::to_owned)));
                    // So that a stream of events cannot keep it here.
                    if events.len() >= 1024 && reader.is_buffer_empty() {
                        return Ok(events);
                    }
                }
                Err(Errno::WOULDBLOCK) => return Ok(events),
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn handle(&mut self, watch: i32, flags: ReadFlags, name: Option<&str>, batch: &mut Batch) {
        if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
            batch.overflow = true;
            return;
        }
        if flags.contains(ReadFlags::IGNORED) {
            self.folders.remove(&watch);
            return;
        }
        let (Some(folder), Some(name)) = (self.folders.get(&watch), name) else {
            return;
        };
        let is_folder = flags.contains(ReadFlags::ISDIR);
        let kind = if is_folder {
            FileType::Directory
        } else {
            FileType::RegularFile
        };
        if left_out(name.as_bytes(), kind) {
            return;
        }
        let Some(path) = RelPath::child(folder.as_ref(), name) else {
            return;
        };
        let appeared =
            flags.intersects(ReadFlags::CREATE | ReadFlags::MOVED_TO | ReadFlags::CLOSE_WRITE);
        if is_folder {
            if flags.contains(ReadFlags::MOVED_FROM) {
                self.release(&path);
            } else if appeared {
                self.add(Some(path), &mut batch.files);
            }
        } else if appeared {
            batch.files.push(path);
        } else if flags.contains(ReadFlags::MODIFY) {
            batch.writing = true;
        }
    }

    /// Watches the folder at `path` and those below it, and adds the files in
    /// them to `files`. Each is watched before it is read, so that no file
    /// falls between.
    fn add(&mut self, path: Option<RelPath>, files: &mut Vec<RelPath>) {
        let mut folders = vec![path];
        while let Some(path) = folders.pop() {
            // Stops at the limit of watches of the person.
            if self.add_one(path, &mut folders, files) == Err(Errno::NOSPC) {
                return;
            }
        }
    }

    fn add_one(
        &mut self,
        path: Option<RelPath>,
        folders: &mut Vec<Option<RelPath>>,
        files: &mut Vec<RelPath>,
    ) -> Result<(), Errno> {
        let depth = path.as_ref().map_or(0, |path| path.parents().count() + 1);
        if depth >= MAX_DEPTH {
            return Ok(());
        }
        // Gone, a symlink, or on another file system.
        let Ok(folder) = self.tree.folder_to_watch(path.as_ref()) else {
            return Ok(());
        };
        // Of the folder that is open, so that no symlink can lead elsewhere.
        let opened = format!("/proc/self/fd/{}", folder.as_raw_fd());
        let events = WatchFlags::CREATE
            | WatchFlags::CLOSE_WRITE
            | WatchFlags::MOVED_TO
            | WatchFlags::MOVED_FROM
            | WatchFlags::MODIFY
            | WatchFlags::ONLYDIR
            | WatchFlags::EXCL_UNLINK;
        let watch = inotify::add_watch(&self.inotify, opened.as_str(), events)?;
        self.folders.insert(watch, path.clone());
        for entry in Dir::read_from(&folder)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let Ok(stat) = statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW) else {
                continue;
            };
            let kind = FileType::from_raw_mode(stat.st_mode);
            if left_out(name.to_bytes(), kind) {
                continue;
            }
            let child = name.to_str().ok();
            let Some(child) = child.and_then(|name| RelPath::child(path.as_ref(), name)) else {
                continue;
            };
            if kind == FileType::Directory {
                folders.push(Some(child));
            } else {
                files.push(child);
            }
        }
        Ok(())
    }

    /// Lets go of the watches of a folder that was moved, and of those below.
    fn release(&mut self, moved: &RelPath) {
        self.folders.retain(|watch, folder| {
            let below = folder
                .as_ref()
                .is_some_and(|folder| folder == moved || folder.parents().any(|p| p == *moved));
            if below {
                let _ = inotify::remove_watch(&self.inotify, *watch);
            }
            !below
        });
    }
}
