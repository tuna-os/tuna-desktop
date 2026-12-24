//! `org.gnome.Shell.SearchProvider2` over the drives that are open: a search
//! by name on each storage service. It transfers and changes nothing, and logs
//! nothing: a query, a path and an error text may be private.
//!
//! A result's id is its local path, so nothing is kept between the calls.

use std::collections::HashMap;
use std::sync::{mpsc, Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use zbus::object_server::SignalEmitter;
use zbus::{Connection, Variant};

use super::{lock, Shared};
use crate::engine::Engine;
use crate::tree::RelPath;

pub(super) const PATH: &str = "/org/tuna/CloudDrive/SearchProvider";
/// Shorter queries are not sent: they match too much.
const SHORTEST: usize = 3;
/// For the answers of all drives. Well below the shell's 5 seconds.
const DEADLINE: Duration = Duration::from_secs(3);
const PER_DRIVE: usize = 5;
/// Searches of one drive that may run at once. More than one, so that the last
/// query typed need not wait for an older one on a slow server.
const AT_ONCE: usize = 3;

/// The searches of one drive. So few run at once that typing does not pile up
/// requests on a slow server. Of those that wait, only the latest goes on.
#[derive(Default)]
pub(super) struct Turn {
    /// How many searches are running, and the number of the latest one.
    state: Mutex<(usize, u64)>,
    changed: Condvar,
}

impl Turn {
    /// `None` if a later search came, or none was over by `deadline`.
    pub(super) fn run<R>(&self, deadline: Instant, work: impl FnOnce() -> R) -> Option<R> {
        let mut state = lock(&self.state);
        state.1 += 1;
        let number = state.1;
        self.changed.notify_all();
        while state.0 >= AT_ONCE && state.1 == number {
            let left = deadline.checked_duration_since(Instant::now())?;
            let waited = self.changed.wait_timeout(state, left);
            state = waited.unwrap_or_else(|poisoned| poisoned.into_inner()).0;
        }
        if state.1 != number {
            return None;
        }
        state.0 += 1;
        drop(state);
        let result = work();
        lock(&self.state).0 -= 1;
        self.changed.notify_all();
        Some(result)
    }
}

/// The ids of what the drives found, one of each drive in turn: the shell
/// shows only the first few. Blocks until the deadline at most.
fn search(shared: &Arc<Shared>, terms: &[String]) -> Vec<String> {
    // Empty ones must not count towards the length of the query.
    let words = terms.iter().map(String::as_str);
    let words: Vec<&str> = words.flat_map(str::split_whitespace).collect();
    let query = words.join(" ");
    if query.chars().count() < SHORTEST {
        return Vec::new();
    }
    // Not the folders themselves: a drive must not stay in use for a search.
    let drives: Vec<(String, Arc<dyn Engine>, Arc<Turn>)> = {
        let state = lock(&shared.state);
        let drives = state.entries.iter().map(|entry| {
            let folder = &entry.served.folder;
            let turn = entry.served.searches.clone();
            (folder.root.clone(), folder.drive.engine(), turn)
        });
        drives.collect()
    };
    let deadline = Instant::now() + DEADLINE;
    let (sender, answers) = mpsc::channel();
    let mut found: Vec<Vec<String>> = vec![Vec::new(); drives.len()];
    for (number, (root, engine, turn)) in drives.into_iter().enumerate() {
        let (sender, query) = (sender.clone(), query.clone());
        // A drive whose thread cannot start has no results.
        let shared = Arc::downgrade(shared);
        let _ = std::thread::Builder::new()
            .name("clouddrive-search".into())
            .spawn(move || {
                // The drive may be removed while this waits.
                let wanted = || is_served(&shared, &turn);
                let search = || wanted().then(|| engine.search(&query, PER_DRIVE, &wanted));
                let hits = turn.run(deadline, search).flatten();
                let hits = hits.and_then(Result::ok).unwrap_or_default();
                let ids = hits
                    .into_iter()
                    .filter(|hit| is_safe(&hit.path))
                    .take(PER_DRIVE);
                let ids = ids.map(|hit| format!("{root}/{}", hit.path)).collect();
                // Fails if the answer came too late.
                let _ = sender.send((number, ids));
            });
    }
    drop(sender);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match answers.recv_timeout(left) {
            Ok((number, ids)) => found[number] = ids,
            Err(_) => break,
        }
    }
    let longest = found.iter().map(Vec::len).max().unwrap_or(0);
    let each = (0..longest).flat_map(|at| found.iter().filter_map(move |ids| ids.get(at)));
    each.cloned().collect()
}

/// Whether the drive with this turn is still served: not once its account has
/// Files switched off.
pub(super) fn is_served(shared: &Weak<Shared>, turn: &Arc<Turn>) -> bool {
    shared.upgrade().is_some_and(|shared| {
        let state = lock(&shared.state);
        let mut entries = state.entries.iter();
        entries.any(|entry| Arc::ptr_eq(&entry.served.searches, turn))
    })
}

/// Whether a path, which is untrusted, names something below a drive.
pub(super) fn is_safe(path: &str) -> bool {
    !path.contains(char::is_control) && RelPath::new(path).is_some()
}

pub(super) struct SearchProvider(pub(super) Arc<Shared>);

impl SearchProvider {
    async fn results(&self, terms: Vec<String>) -> Vec<String> {
        let shared = self.0.clone();
        blocking::unblock(move || search(&shared, &terms)).await
    }
}

#[zbus::interface(name = "org.gnome.Shell.SearchProvider2")]
impl SearchProvider {
    async fn get_initial_result_set(&self, terms: Vec<String>) -> Vec<String> {
        self.results(terms).await
    }

    async fn get_subsearch_result_set(
        &self,
        _previous: Vec<String>,
        terms: Vec<String>,
    ) -> Vec<String> {
        self.results(terms).await
    }

    /// The name of each file, with the drive it is in. Asks no server.
    async fn get_result_metas(&self, ids: Vec<String>) -> Vec<HashMap<String, Variant<'static>>> {
        let meta = |id: String| {
            let (served, relative) = self.0.find(&id)?;
            let name = relative.rsplit('/').next()?.to_owned();
            let fields = [
                ("name", name),
                ("description", served.folder.name.clone()),
                ("gicon", "text-x-generic".to_owned()),
                ("id", id),
            ];
            let fields = fields.map(|(key, value)| (key.to_owned(), Variant::from(value)));
            Some(HashMap::from(fields))
        };
        ids.into_iter().filter_map(meta).collect()
    }

    /// Opens the file's page on the storage service, if it has one. Never
    /// downloads or changes a file.
    async fn activate_result(
        &self,
        id: String,
        _terms: Vec<String>,
        _timestamp: u32,
        #[zbus(connection)] connection: &Connection,
    ) {
        let Ok(emitter) = SignalEmitter::new(connection, super::PATH) else {
            return;
        };
        let (shared, emitter) = (self.0.clone(), emitter.into_owned());
        let url = blocking::unblock(move || {
            let (served, relative) = shared.find(&id)?;
            let url = served.folder.drive.web_url(&relative);
            shared.signal_status(&emitter);
            url.ok()
        });
        let Some(url) = url.await else {
            return;
        };
        let options = HashMap::<&str, Variant>::new();
        // Through the desktop portal, so the address is in no command line.
        // There is nobody to tell if it fails.
        let _ = connection
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.OpenURI"),
                "OpenURI",
                &("", url.as_str(), options),
            )
            .await;
    }

    async fn launch_search(&self, _terms: Vec<String>, _timestamp: u32) {}
}
