//! An in-memory remote for the tests: it can go offline, fail, and change a
//! file behind the drive's back.

// Each test binary uses its own part of this module.
#![allow(dead_code)]

pub mod bus;
pub mod goa;
pub mod google;
pub mod graph;
pub mod https;
pub mod shell;
pub mod system;
pub mod webdav;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tuna_clouddrive::engine::{
    Access, Engine, EngineError, ItemKind, RemoteItem, Revision, SearchHit, Share, ShareKind,
    Version,
};
use tuna_clouddrive::schedule::Schedule;

/// So long that the file watch starts no sync.
const NEVER_QUIET: Duration = Duration::from_secs(3600);

/// Many syncs a second.
pub const FAST: Schedule = Schedule {
    shortest: Duration::from_millis(10),
    longest: Duration::from_millis(50),
    quiet: NEVER_QUIET,
};

/// The first sync, and then none that a test could see.
pub const ONCE: Schedule = Schedule {
    shortest: Duration::from_secs(3600),
    longest: Duration::from_secs(3600),
    quiet: NEVER_QUIET,
};

pub fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "not in time: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Time for a sync that must not come. Being too short cannot fail a test.
pub fn give_it_time() {
    std::thread::sleep(Duration::from_millis(200));
}

type Hook = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Remote {
    files: BTreeMap<String, (Vec<u8>, u64)>,
    web_urls: BTreeMap<String, String>,
    versions: BTreeMap<String, Vec<Version>>,
    shares: BTreeMap<String, Vec<Share>>,
    /// What the versions that can be restored hold, by file and id.
    contents: BTreeMap<(String, String), Vec<u8>>,
    /// Those of `files` that have no bytes to transfer.
    web_only: BTreeSet<String>,
    /// Those of `files` whose listing has neither size nor time.
    unlisted: BTreeSet<String>,
    /// Listed at the top level exactly as given, whatever they contain.
    raw_names: Vec<String>,
    clock: u64,
    /// Listings of the top folder that were asked for.
    listings: usize,
    /// Fetches that returned content.
    fetches: usize,
    /// Revision queries, one per file asked about.
    revisions: usize,
    /// How long each listing takes.
    list_delay: Duration,
    offline: bool,
    failure: Option<String>,
    during_list: Option<Hook>,
    during_fetch: Option<Hook>,
    during_revision: Option<Hook>,
    during_upload: Option<Hook>,
    before_upload: Option<Hook>,
    during_restore: Option<Hook>,
}

#[derive(Default)]
pub struct MockRemote(Mutex<Remote>);

impl MockRemote {
    pub fn with(files: &[(&str, &str)]) -> std::sync::Arc<Self> {
        let mock = Self::default();
        for (path, content) in files {
            mock.write(path, content);
        }
        std::sync::Arc::new(mock)
    }

    fn lock(&self) -> MutexGuard<'_, Remote> {
        self.0.lock().unwrap()
    }

    /// Changes (or creates) a file remotely, as another device would. It is an
    /// ordinary file afterwards.
    pub fn write(&self, path: &str, content: &str) {
        let mut remote = self.lock();
        remote.clock += 1;
        let revision = remote.clock;
        remote.web_only.remove(path);
        remote
            .files
            .insert(path.to_owned(), (content.as_bytes().to_vec(), revision));
    }

    /// Turns a file into a web-only item. `read` still returns what it held, to
    /// show that nothing was uploaded.
    pub fn set_web_only(&self, path: &str) {
        let mut remote = self.lock();
        assert!(remote.files.contains_key(path), "{path}");
        remote.web_only.insert(path.to_owned());
    }

    /// Lists a file without its size and time.
    pub fn omit_metadata(&self, path: &str) {
        self.lock().unlisted.insert(path.to_owned());
    }

    pub fn remove(&self, path: &str) {
        let mut remote = self.lock();
        remote.files.remove(path);
        remote.web_only.remove(path);
    }

    pub fn read(&self, path: &str) -> Option<String> {
        let remote = self.lock();
        let (content, _) = remote.files.get(path)?;
        Some(String::from_utf8(content.clone()).unwrap())
    }

    /// Every file on the remote, sorted.
    pub fn paths(&self) -> Vec<String> {
        self.lock().files.keys().cloned().collect()
    }

    /// How often a sync or refresh began so far, also one that then failed.
    pub fn listings(&self) -> usize {
        self.lock().listings
    }

    /// How many revision queries were made so far: one request per file.
    pub fn revisions(&self) -> usize {
        self.lock().revisions
    }

    /// Makes every listing take this long, as a slow server does.
    pub fn set_list_delay(&self, delay: Duration) {
        self.lock().list_delay = delay;
    }

    /// How many files were downloaded so far.
    pub fn fetches(&self) -> usize {
        self.lock().fetches
    }

    /// The address the remote gives for a file's page, whatever it contains.
    pub fn set_web_url(&self, path: &str, url: &str) {
        self.lock().web_urls.insert(path.to_owned(), url.to_owned());
    }

    /// The shares the remote gives for a file. Without a call the file has no
    /// sharing.
    pub fn set_shares(&self, path: &str, shares: &[(ShareKind, Access, Option<&str>)]) {
        let share = |&(kind, access, name): &(ShareKind, Access, Option<&str>)| Share {
            kind,
            access,
            name: name.map(str::to_owned),
        };
        let shares = shares.iter().map(share).collect();
        self.lock().shares.insert(path.to_owned(), shares);
    }

    /// The earlier versions the remote gives for a file, in this order and
    /// whatever they contain: (id, modified, size). Without a call the file has
    /// no version history.
    pub fn set_versions(&self, path: &str, versions: &[(&str, i64, u64)]) {
        let version = |&(id, modified, size): &(&str, i64, u64)| Version {
            id: id.to_owned(),
            modified,
            size,
        };
        let versions = versions.iter().map(version).collect();
        self.lock().versions.insert(path.to_owned(), versions);
    }

    /// Adds an earlier version that can be restored.
    pub fn add_version(&self, path: &str, id: &str, modified: i64, content: &str) {
        let mut remote = self.lock();
        let version = Version {
            id: id.to_owned(),
            modified,
            size: content.len() as u64,
        };
        remote
            .versions
            .entry(path.to_owned())
            .or_default()
            .push(version);
        let key = (path.to_owned(), id.to_owned());
        remote.contents.insert(key, content.as_bytes().to_vec());
    }

    /// Runs once as the next restore arrives, before its revision check.
    pub fn during_next_restore(&self, hook: impl FnOnce() + Send + 'static) {
        self.lock().during_restore = Some(Box::new(hook));
    }

    pub fn set_offline(&self, offline: bool) {
        self.lock().offline = offline;
    }

    /// Every call fails with this text until it is cleared.
    pub fn set_failure(&self, failure: Option<&str>) {
        self.lock().failure = failure.map(str::to_owned);
    }

    pub fn list_raw_name(&self, name: &str) {
        self.lock().raw_names.push(name.to_owned());
    }

    /// Runs once while the next listing is in progress.
    pub fn during_next_list(&self, hook: impl FnOnce() + Send + 'static) {
        self.lock().during_list = Some(Box::new(hook));
    }

    /// Runs once while the next fetch is in progress.
    pub fn during_next_fetch(&self, hook: impl FnOnce() + Send + 'static) {
        self.lock().during_fetch = Some(Box::new(hook));
    }

    /// Runs once while the next revision query is in progress.
    pub fn during_next_revision(&self, hook: impl FnOnce() + Send + 'static) {
        self.lock().during_revision = Some(Box::new(hook));
    }

    /// Runs once as the next upload starts, before any of its content is read.
    pub fn during_next_upload(&self, hook: impl FnOnce() + Send + 'static) {
        self.lock().during_upload = Some(Box::new(hook));
    }

    /// Runs once as the next upload arrives, before its revision check.
    pub fn before_next_upload(&self, hook: impl FnOnce() + Send + 'static) {
        self.lock().before_upload = Some(Box::new(hook));
    }

    fn up(&self) -> Result<MutexGuard<'_, Remote>, EngineError> {
        let remote = self.lock();
        if remote.offline {
            return Err(EngineError::Offline);
        }
        match &remote.failure {
            Some(text) => Err(EngineError::Other(text.clone())),
            None => Ok(remote),
        }
    }

    /// As `up`, for the calls that need the bytes of `path`.
    fn up_with_bytes(&self, path: &str) -> Result<MutexGuard<'_, Remote>, EngineError> {
        let remote = self.up()?;
        if remote.web_only.contains(path) {
            return Err(EngineError::WebOnly);
        }
        Ok(remote)
    }
}

fn revision(number: u64) -> Revision {
    Revision::new(number.to_string())
}

impl Engine for MockRemote {
    fn list(&self, folder: &str) -> Result<Vec<RemoteItem>, EngineError> {
        let delay = {
            let mut remote = self.lock();
            remote.listings += usize::from(folder.is_empty());
            remote.list_delay
        };
        std::thread::sleep(delay);
        let hook = self.up()?.during_list.take();
        if let Some(hook) = hook {
            hook();
        }
        let remote = self.up()?;
        let prefix = match folder {
            "" => String::new(),
            folder => format!("{folder}/"),
        };
        let mut items = BTreeMap::new();
        for (path, (content, number)) in &remote.files {
            let Some(rest) = path.strip_prefix(&prefix) else {
                continue;
            };
            let (name, kind) = match rest.split_once('/') {
                Some((name, _)) => (name, ItemKind::Folder),
                None if remote.web_only.contains(path) => (rest, ItemKind::WebOnly),
                None => (rest, ItemKind::File(revision(*number))),
            };
            let listed = matches!(kind, ItemKind::File(_)) && !remote.unlisted.contains(path);
            let size = listed.then_some(content.len() as u64);
            let modified = listed.then_some(1_700_000_000 + *number as i64);
            items.insert(name.to_owned(), (kind, size, modified));
        }
        let raw = remote.raw_names.iter().filter(|_| folder.is_empty());
        Ok(items
            .into_iter()
            .chain(raw.map(|name| (name.clone(), (ItemKind::File(revision(0)), None, None))))
            .map(|(name, (kind, size, modified))| RemoteItem {
                name,
                kind,
                size,
                modified,
            })
            .collect())
    }

    fn revision(&self, path: &str) -> Result<Revision, EngineError> {
        self.lock().revisions += 1;
        let hook = self.up()?.during_revision.take();
        if let Some(hook) = hook {
            hook();
        }
        let remote = self.up_with_bytes(path)?;
        let (_, number) = remote.files.get(path).ok_or(EngineError::NotFound)?;
        Ok(revision(*number))
    }

    fn fetch(&self, path: &str, into: &mut dyn Write) -> Result<Revision, EngineError> {
        let (content, number, hook) = {
            let mut remote = self.up()?;
            let hook = remote.during_fetch.take();
            let (content, number) = remote.files.get(path).ok_or(EngineError::NotFound)?;
            (content.clone(), *number, hook)
        };
        if let Some(hook) = hook {
            hook();
        }
        self.up_with_bytes(path)?.fetches += 1;
        into.write_all(&content).map_err(EngineError::Local)?;
        Ok(revision(number))
    }

    fn upload(
        &self,
        path: &str,
        content: &mut dyn Read,
        size: u64,
        replaces: Option<&Revision>,
    ) -> Result<Revision, EngineError> {
        let hook = self.lock().during_upload.take();
        if let Some(hook) = hook {
            hook();
        }
        let mut bytes = Vec::new();
        content
            .read_to_end(&mut bytes)
            .map_err(EngineError::Local)?;
        assert_eq!(bytes.len() as u64, size, "{path}");
        let hook = self.up()?.before_upload.take();
        if let Some(hook) = hook {
            hook();
        }
        let mut remote = self.up_with_bytes(path)?;
        let current = remote.files.get(path).map(|(_, number)| revision(*number));
        if current.as_ref() != replaces {
            return Err(EngineError::RevisionMismatch);
        }
        remote.clock += 1;
        let number = remote.clock;
        remote.files.insert(path.to_owned(), (bytes, number));
        Ok(revision(number))
    }

    fn web_url(&self, path: &str) -> Result<Option<String>, EngineError> {
        let remote = self.up()?;
        if !remote.files.contains_key(path) {
            return Err(EngineError::NotFound);
        }
        Ok(remote.web_urls.get(path).cloned())
    }

    fn shares(&self, path: &str) -> Result<Option<Vec<Share>>, EngineError> {
        let remote = self.up()?;
        if !remote.files.contains_key(path) {
            return Err(EngineError::NotFound);
        }
        Ok(remote.shares.get(path).cloned())
    }

    fn versions(&self, path: &str) -> Result<Option<Vec<Version>>, EngineError> {
        let remote = self.up_with_bytes(path)?;
        if !remote.files.contains_key(path) {
            return Err(EngineError::NotFound);
        }
        Ok(remote.versions.get(path).cloned())
    }

    fn restore(
        &self,
        path: &str,
        id: &str,
        expected: &Revision,
    ) -> Result<Option<()>, EngineError> {
        let hook = self.up()?.during_restore.take();
        if let Some(hook) = hook {
            hook();
        }
        let mut remote = self.up_with_bytes(path)?;
        let (replaced, number) = remote.files.get(path).ok_or(EngineError::NotFound)?.clone();
        if revision(number) != *expected {
            return Err(EngineError::RevisionMismatch);
        }
        if !remote.versions.contains_key(path) {
            return Ok(None);
        }
        let key = (path.to_owned(), id.to_owned());
        let content = remote
            .contents
            .get(&key)
            .ok_or(EngineError::NotFound)?
            .clone();
        remote.clock += 1;
        let now = remote.clock;
        remote.files.insert(path.to_owned(), (content, now));
        // The replaced content is an earlier version now.
        let version = Version {
            id: format!("replaced-{number}"),
            modified: number as i64,
            size: replaced.len() as u64,
        };
        let key = (path.to_owned(), version.id.clone());
        remote.contents.insert(key, replaced);
        remote
            .versions
            .entry(path.to_owned())
            .or_default()
            .push(version);
        Ok(Some(()))
    }

    fn delete(&self, path: &str, replaces: &Revision) -> Result<(), EngineError> {
        let mut remote = self.up()?;
        let (_, number) = remote.files.get(path).ok_or(EngineError::NotFound)?;
        if revision(*number) != *replaces {
            return Err(EngineError::RevisionMismatch);
        }
        remote.files.remove(path);
        Ok(())
    }
}

/// The engine of the WebDAV test server, which is `http`, with its web
/// addresses as `https`: the drive refuses any other.
pub struct Https(pub tuna_clouddrive::webdav::WebDav);

impl Engine for Https {
    fn list(&self, folder: &str) -> Result<Vec<RemoteItem>, EngineError> {
        self.0.list(folder)
    }

    fn revision(&self, path: &str) -> Result<Revision, EngineError> {
        self.0.revision(path)
    }

    fn fetch(&self, path: &str, into: &mut dyn Write) -> Result<Revision, EngineError> {
        self.0.fetch(path, into)
    }

    fn upload(
        &self,
        path: &str,
        content: &mut dyn Read,
        size: u64,
        replaces: Option<&Revision>,
    ) -> Result<Revision, EngineError> {
        self.0.upload(path, content, size, replaces)
    }

    fn search(
        &self,
        query: &str,
        limit: usize,
        wanted: &dyn Fn() -> bool,
    ) -> Result<Vec<SearchHit>, EngineError> {
        self.0.search(query, limit, wanted)
    }

    fn web_url(&self, path: &str) -> Result<Option<String>, EngineError> {
        let url = self.0.web_url(path)?;
        Ok(url.map(|url| url.replacen("http:", "https:", 1)))
    }

    fn versions(&self, path: &str) -> Result<Option<Vec<Version>>, EngineError> {
        self.0.versions(path)
    }

    fn restore(
        &self,
        path: &str,
        id: &str,
        expected: &Revision,
    ) -> Result<Option<()>, EngineError> {
        self.0.restore(path, id, expected)
    }

    fn delete(&self, path: &str, replaces: &Revision) -> Result<(), EngineError> {
        self.0.delete(path, replaces)
    }
}
