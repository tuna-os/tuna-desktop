//! A small WebDAV server on the loopback address, shaped like Nextcloud's. It
//! checks the credentials and the conditional headers itself.
//!
//! Each connection has a thread. The requests are handled one at a time, in the
//! order they were read, so that a [rule](DavServer::answer) sees them in a
//! single line, but a download held by [`DavServer::hold_gets`] waits before
//! that and so stops no other request.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::prelude::{Engine as _, BASE64_STANDARD};
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use tuna_clouddrive::webdav::WebDav;

pub const USER: &str = "alice";
pub const PASSWORD: &str = "s3cret-app-password";
/// Where the server has its collection. The user id differs from the name used to
/// sign in, as it can on Nextcloud.
pub const COLLECTION: &str = "/cloud/remote.php/dav/files/alice-id";
/// The same collection at the address that GNOME Online Accounts gives every
/// Nextcloud account. It does not have the user id.
pub const ACCOUNT_COLLECTION: &str = "/cloud/remote.php/webdav";
/// Where the server tells who is signed in.
pub const DAV_ROOT: &str = "/cloud/remote.php/dav/";
/// Where the server has a collection of versions for each file id.
pub const VERSIONS: &str = "/cloud/remote.php/dav/versions/alice-id/versions";

/// Where Nextcloud has its sharing API.
pub const SHARES: &str = "/cloud/ocs/v2.php/apps/files_sharing/api/v1/shares";

/// Where Nextcloud searches for people and groups to share with.
pub const SHAREES: &str = "/cloud/ocs/v2.php/apps/files_sharing/api/v1/sharees";

/// One request, before its body is read.
pub struct Received {
    pub method: String,
    /// As sent, still encoded.
    pub target: String,
    headers: BTreeMap<String, String>,
}

impl Received {
    /// `name` in lower case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

/// Answers in place of the server, with a whole HTTP response, or `None` to let
/// it go on.
type Rule = Box<dyn FnMut(&Received) -> Option<Vec<u8>> + Send>;

/// An earlier version: the id, HTTP date and size.
type Earlier = (String, String, usize);

#[derive(Default)]
struct State {
    /// Content and version.
    files: BTreeMap<String, (Vec<u8>, u64)>,
    folders: BTreeSet<String>,
    clock: u64,
    /// Added to each listing as given.
    extra: String,
    weak: bool,
    drop_upload_etags: bool,
    file_id: Option<String>,
    /// The file with earlier versions, and these. `None` without the versions app.
    versions: Option<(String, Vec<Earlier>)>,
    omit_current_version: bool,
    /// What the versions that can be restored hold, by id.
    contents: BTreeMap<String, Vec<u8>>,
    /// Files whose time is not that of their last write: a restored one.
    times: BTreeMap<String, String>,
    /// The shares of each path, as XML elements. `None` without the sharing app.
    shares: Option<BTreeMap<String, String>>,
    /// What every search for recipients answers, as XML. `None` without the
    /// sharing app.
    sharees: Option<String>,
    log: Vec<Received>,
    /// The method, address and body of each request that would change a share.
    changes: Vec<String>,
    /// Replaced in every share that is then made or changed.
    made: Vec<(String, String)>,
    /// Stops listening before it answers the next request.
    hang_up: bool,
    /// Takes each connection and closes it unanswered.
    offline: bool,
    rule: Option<Rule>,
}

impl State {
    fn write(&mut self, path: &str, content: Vec<u8>) {
        self.clock += 1;
        for (end, _) in path.match_indices('/') {
            self.folders.insert(path[..end].to_owned());
        }
        self.folders.remove(path);
        self.files.insert(path.to_owned(), (content, self.clock));
        self.times.remove(path);
    }

    fn etag(&self, path: &str) -> Option<String> {
        let (_, version) = self.files.get(path)?;
        let weak = if self.weak { "W/" } else { "" };
        Some(format!("{weak}\"v{version}\""))
    }

    /// When a file was last written, as an HTTP date. Each write is a second
    /// after the one before.
    fn modified(&self, path: &str) -> Option<String> {
        let (_, second) = self.files.get(path)?;
        if let Some(restored) = self.times.get(path) {
            return Some(restored.clone());
        }
        assert!(*second < 60);
        Some(format!("Tue, 14 Nov 2023 22:13:{second:02} GMT"))
    }

    fn is_folder(&self, path: &str) -> bool {
        path.is_empty() || self.folders.contains(path)
    }
}

/// What a held download shares with the thread that releases it.
#[derive(Default)]
struct Gate {
    open: Mutex<GateState>,
    changed: Condvar,
    /// The longest that a request waits.
    limit: Duration,
}

#[derive(Default)]
struct GateState {
    released: bool,
    /// The requests that wait now.
    waiting: usize,
}

impl Gate {
    /// Waits until the gate is released, or for `limit` at most: a test that
    /// forgets to release does not hang for good.
    fn pass(&self) {
        let mut state = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        state.waiting += 1;
        self.changed.notify_all();
        let (mut state, _) = self
            .changed
            .wait_timeout_while(state, self.limit, |state| !state.released)
            .unwrap_or_else(PoisonError::into_inner);
        state.waiting -= 1;
    }
}

/// What the connections' threads share besides the state.
#[derive(Default)]
struct Control {
    /// The downloads held, by path.
    holds: Mutex<BTreeMap<String, Arc<Gate>>>,
    /// One request at a time between the head and the log.
    serial: Mutex<()>,
    /// Until the listener is dropped.
    listening: AtomicBool,
}

impl Control {
    fn gate(&self, path: &str) -> Option<Arc<Gate>> {
        let holds = self.holds.lock().unwrap_or_else(PoisonError::into_inner);
        holds.get(path).cloned()
    }
}

pub struct DavServer {
    address: SocketAddr,
    state: Arc<Mutex<State>>,
    control: Arc<Control>,
}

/// An HTTP response without a body.
pub fn status(line: &str) -> Vec<u8> {
    respond(line, "", "")
}

/// `headers` are whole lines.
pub fn respond(line: &str, headers: &str, body: &str) -> Vec<u8> {
    let length = body.len();
    format!(
        "HTTP/1.1 {line}\r\nConnection: close\r\nContent-Length: {length}\r\n{headers}\r\n{body}"
    )
    .into_bytes()
}

/// One `response` of a listing. `properties` are those the server has.
pub fn entry(href: &str, properties: &str) -> String {
    format!(
        "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{properties}</d:prop>\
         <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
    )
}

pub fn file_entry(href: &str) -> String {
    entry(
        href,
        "<d:resourcetype/><d:getetag>&quot;x&quot;</d:getetag>",
    )
}

pub fn multistatus(entries: &str) -> Vec<u8> {
    let body = format!(
        "<?xml version=\"1.0\"?><d:multistatus xmlns:d=\"DAV:\" \
         xmlns:oc=\"http://owncloud.org/ns\">{entries}</d:multistatus>"
    );
    respond("207 Multi-Status", "", &body)
}

/// The answer about [`DAV_ROOT`], with these properties.
pub fn dav_root(properties: &str) -> Vec<u8> {
    let folder = "<d:resourcetype><d:collection/></d:resourcetype>";
    multistatus(&entry(DAV_ROOT, &format!("{folder}{properties}")))
}

fn href(collection: &str, path: &str) -> String {
    let encoded = path
        .split('/')
        .filter(|name| !name.is_empty())
        .map(|name| format!("/{}", utf8_percent_encode(name, NON_ALPHANUMERIC)));
    format!("{collection}{}", encoded.collect::<String>())
}

impl DavServer {
    pub fn with(files: &[(&str, &str)]) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        let control = Arc::new(Control::default());
        control.listening.store(true, Ordering::SeqCst);
        let (shared, shared_control) = (Arc::clone(&state), Arc::clone(&control));
        // Ends with the test process.
        std::thread::spawn(move || {
            loop {
                let (stream, _) = listener.accept().unwrap();
                // A request that [`hang_up`](DavServer::hang_up) was called for
                // is being answered, and its thread connects to end the
                // listening.
                if shared.lock().unwrap().hang_up {
                    drop(listener);
                    shared_control.listening.store(false, Ordering::SeqCst);
                    break;
                }
                if shared.lock().unwrap().offline {
                    continue;
                }
                let (shared, control) = (Arc::clone(&shared), Arc::clone(&shared_control));
                std::thread::spawn(move || {
                    // The client may hang up at any time.
                    let Ok(answer) = serve(&stream, &shared, &control) else {
                        return;
                    };
                    if shared.lock().unwrap().hang_up {
                        // No later connection is taken, and this one is not
                        // answered before the listener is gone.
                        let _ = TcpStream::connect(address);
                        let until = Instant::now() + Duration::from_secs(10);
                        while control.listening.load(Ordering::SeqCst) && Instant::now() < until {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                    }
                    let _ = (&stream).write_all(&answer);
                });
            }
        });
        let server = Self {
            address,
            state,
            control,
        };
        for (path, content) in files {
            server.write(path, content);
        }
        server
    }

    pub fn url(&self) -> String {
        format!("http://{}{COLLECTION}", self.address)
    }

    /// The address in an Online Accounts account.
    pub fn account_url(&self) -> String {
        format!("http://{}{ACCOUNT_COLLECTION}", self.address)
    }

    pub fn account_engine(&self) -> WebDav {
        WebDav::new(&self.account_url(), USER, PASSWORD).unwrap()
    }

    pub fn engine(&self) -> WebDav {
        WebDav::new(&self.url(), USER, PASSWORD).unwrap()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Changes (or creates) a file, as another device would.
    pub fn write(&self, path: &str, content: &str) {
        self.lock().write(path, content.into());
    }

    pub fn read(&self, path: &str) -> Option<String> {
        let state = self.lock();
        let (content, _) = state.files.get(path)?;
        Some(String::from_utf8(content.clone()).unwrap())
    }

    pub fn paths(&self) -> Vec<String> {
        self.lock().files.keys().cloned().collect()
    }

    /// Makes an empty folder, or puts one where a file is, as another device
    /// would.
    pub fn set_folder(&self, path: &str) {
        let mut state = self.lock();
        state.files.remove(path);
        state.folders.insert(path.to_owned());
    }

    pub fn set_extra_entries(&self, entries: &str) {
        self.lock().extra = entries.to_owned();
    }

    pub fn set_weak_etags(&self, weak: bool) {
        self.lock().weak = weak;
    }

    /// Uploads are stored, but the answer does not tell the ETag.
    pub fn drop_upload_etags(&self, drop: bool) {
        self.lock().drop_upload_etags = drop;
    }

    pub fn set_file_id(&self, id: &str) {
        self.lock().file_id = Some(id.to_owned());
    }

    /// Turns the versions app on and gives a file, which needs a
    /// [file id](Self::set_file_id), these earlier versions: the id, HTTP date
    /// and size of each.
    pub fn set_versions(&self, path: &str, versions: &[(&str, &str, usize)]) {
        let own = |&(id, date, size): &(&str, &str, usize)| (id.to_owned(), date.to_owned(), size);
        self.lock().versions = Some((path.to_owned(), versions.iter().map(own).collect()));
    }

    /// Turns the sharing app on and gives a file or folder these shares: the
    /// share type, permissions and recipient's display name of each. Each also
    /// has a token, an address and a recipient id, which are secrets. The
    /// account made each, may change and remove it, and the shares are of the
    /// [file id](Self::set_file_id) set before.
    pub fn set_shares(&self, path: &str, shares: &[(u32, u32, &str)]) {
        let mut state = self.lock();
        let item = match state.files.contains_key(path) {
            true => "file",
            false => "folder",
        };
        let file = state.file_id.clone().unwrap_or_default();
        let elements = shares
            .iter()
            .zip(7..)
            .map(|((kind, permissions, name), id)| {
                format!(
                    "<element><id>{id}</id><share_type>{kind}</share_type>\
                 <stime>784111777</stime><displayname_owner>Alice</displayname_owner>\
                 <label>for {id}</label>\
                 <permissions>{permissions}</permissions><item_type>{item}</item_type>\
                 <share_with>s3cret-id</share_with>\
                 <share_with_displayname>{name}</share_with_displayname>\
                 <file_source>{file}</file_source>\
                 <uid_owner>alice-id</uid_owner><uid_file_owner>alice-id</uid_file_owner>\
                 <can_edit>1</can_edit><can_delete>1</can_delete>\
                 <token>s3cret-token</token>\
                 <url>https://cloud.example/s/s3cret-token</url></element>"
                )
            });
        let elements = elements.collect();
        let all = state.shares.get_or_insert_with(BTreeMap::new);
        all.insert(path.to_owned(), elements);
    }

    /// Replaces text in the XML of the shares of a path.
    pub fn edit_shares(&self, path: &str, from: &str, to: &str) {
        let mut state = self.lock();
        let shares = state.shares.as_mut().and_then(|all| all.get_mut(path));
        let shares = shares.unwrap();
        assert!(shares.contains(from), "{from}");
        *shares = shares.replace(from, to);
    }

    /// Turns the sharee search on. Whatever is searched, it finds these: the
    /// share type, id, display name and whether it matches exactly. As XML, in
    /// the shape `tuna-nextcloud-share-probe` checks on a real server.
    pub fn set_sharees(&self, sharees: &[(u32, &str, &str, bool)]) {
        let list = |name: &str, group: bool, exact: bool| {
            let elements: String = sharees
                .iter()
                .filter(|found| (found.0 == 1) == group && found.3 == exact)
                .map(|(kind, id, label, _)| {
                    format!(
                        "<element><label>{label}</label><value><shareType>{kind}</shareType>\
                         <shareWith>{id}</shareWith></value></element>"
                    )
                })
                .collect();
            format!("<{name}>{elements}</{name}>")
        };
        self.lock().sharees = Some(format!(
            "<exact>{}{}</exact>{}{}",
            list("users", false, true),
            list("groups", true, true),
            list("users", false, false),
            list("groups", true, false),
        ));
    }

    /// What the version with this id holds, so that it can be restored.
    pub fn set_version_content(&self, id: &str, content: &str) {
        self.lock().contents.insert(id.to_owned(), content.into());
    }

    /// Leaves the current version out of the versions, as older servers do.
    pub fn omit_current_version(&self) {
        self.lock().omit_current_version = true;
    }

    /// Asked for each request after the credentials are checked, until it is
    /// replaced.
    pub fn answer(&self, rule: impl FnMut(&Received) -> Option<Vec<u8>> + Send + 'static) {
        self.lock().rule = Some(Box::new(rule));
    }

    pub fn answer_normally(&self) {
        self.lock().rule = None;
    }

    /// Another device writes a file just as the next `method` request arrives.
    pub fn write_before_next(&self, method: &'static str, path: &str, content: &str) {
        let (path, content) = (path.to_owned(), content.to_owned());
        let state = Arc::downgrade(&self.state);
        let mut done = false;
        self.answer(move |request| {
            if request.method == method && !std::mem::replace(&mut done, true) {
                // The rule runs without the lock.
                let state = state.upgrade().unwrap();
                state
                    .lock()
                    .unwrap()
                    .write(&path, content.clone().into_bytes());
            }
            None
        });
    }

    /// Writes a file, for use inside a [rule](Self::answer).
    pub fn writer(&self) -> impl Fn(&str, &str) + Send + 'static {
        let state = Arc::downgrade(&self.state);
        move |path, content| {
            // The rule runs without the lock.
            let state = state.upgrade().unwrap();
            state.lock().unwrap().write(path, content.into());
        }
    }

    /// The method and address of each request so far.
    pub fn requests(&self) -> Vec<String> {
        let state = self.lock();
        let line = |r: &Received| format!("{} {}", r.method, r.target);
        state.log.iter().map(line).collect()
    }

    /// Each request so far that would create, change or remove a share: the
    /// method, the address and the body.
    pub fn changes(&self) -> Vec<String> {
        self.lock().changes.clone()
    }

    /// From now on a share that is made or changed has `to` where it would
    /// have `from`, as a server might that does otherwise than asked.
    pub fn make_otherwise(&self, from: &str, to: &str) {
        self.lock().made.push((from.to_owned(), to.to_owned()));
    }

    /// Makes and changes shares as asked again.
    pub fn make_as_asked(&self) {
        self.lock().made.clear();
    }

    /// Closes each connection without an answer, as a server that cannot be
    /// reached does, until it is set back.
    pub fn set_offline(&self, offline: bool) {
        self.lock().offline = offline;
    }

    /// Answers the next request that this is called for, and is then gone:
    /// no later connection is taken.
    pub fn hang_up(&self) -> impl Fn() + Send + 'static {
        let state = Arc::downgrade(&self.state);
        move || state.upgrade().unwrap().lock().unwrap().hang_up = true
    }

    /// Holds the answer of each `GET` of the file `path` until
    /// [`release_gets`](Self::release_gets), or for `limit`, after which it
    /// answers as it would have. Other requests, also of the same file, go on
    /// meanwhile. A request for which no credentials were sent is not held.
    pub fn hold_gets(&self, path: &str, limit: Duration) {
        let gate = Arc::new(Gate {
            limit,
            ..Gate::default()
        });
        let mut holds = self.control.holds.lock().unwrap();
        holds.insert(path.trim_matches('/').to_owned(), gate);
    }

    /// Lets the `GET`s of `path` that wait, and each later one, be answered.
    pub fn release_gets(&self, path: &str) {
        if let Some(gate) = self.control.gate(path.trim_matches('/')) {
            gate.open.lock().unwrap().released = true;
            gate.changed.notify_all();
        }
    }

    /// How many `GET`s of `path` wait now.
    pub fn waiting_gets(&self, path: &str) -> usize {
        let gate = self.control.gate(path.trim_matches('/'));
        gate.map_or(0, |gate| gate.open.lock().unwrap().waiting)
    }

    /// Checks each request so far.
    pub fn each_request(&self, check: impl FnMut(&Received)) {
        self.lock().log.iter().for_each(check);
    }
}

/// The file that a request is for, if it is for one in a collection.
fn file_of(target: &str) -> Option<String> {
    let decoded = percent_decode_str(target).decode_utf8().ok()?;
    [COLLECTION, ACCOUNT_COLLECTION]
        .into_iter()
        .find_map(|collection| decoded.strip_prefix(collection))
        .map(|path| path.trim_matches('/').to_owned())
}

fn serve(stream: &TcpStream, state: &Mutex<State>, control: &Control) -> std::io::Result<Vec<u8>> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        match line.trim_end() {
            "" => break,
            line => lines.push(line.to_owned()),
        }
    }
    let mut first = lines[0].split(' ').map(str::to_owned);
    let headers = lines[1..].iter().map(|line| {
        let (name, value) = line.split_once(':').unwrap();
        (name.to_ascii_lowercase(), value.trim().to_owned())
    });
    let request = Received {
        method: first.next().unwrap(),
        target: first.next().unwrap(),
        headers: headers.collect(),
    };
    let expected = BASE64_STANDARD.encode(format!("{USER}:{PASSWORD}"));
    let known = request.header("authorization") == Some(&format!("Basic {expected}"));
    if known && request.method == "GET" {
        // Before anything is locked: the others go on.
        let gate = file_of(&request.target).and_then(|path| control.gate(&path));
        if let Some(gate) = gate {
            gate.pass();
        }
    }
    let _one_at_a_time = control
        .serial
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let answer = if !known {
        Some(status("401 Unauthorized"))
    } else {
        let rule = state.lock().unwrap().rule.take();
        rule.and_then(|mut rule| {
            let answer = rule(&request);
            state.lock().unwrap().rule.get_or_insert(rule);
            answer
        })
    };
    let changes = request.target.starts_with(SHARES) && request.method != "GET";
    let mut sent = Vec::new();
    let answer = match answer {
        Some(answer) => {
            // Closing with the body unread resets the connection and can cut the answer short.
            if request.header("expect") != Some("100-continue") {
                let length = request.header("content-length");
                let length = length.map_or(0, |length| length.parse().unwrap());
                reader.by_ref().take(length).read_to_end(&mut sent)?;
            }
            answer
        }
        None => {
            if request.header("expect") == Some("100-continue") {
                let mut stream = stream;
                stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
            }
            let length = request.header("content-length");
            let length = length.map_or(0, |length| length.parse().unwrap());
            let mut body = vec![0; length];
            reader.read_exact(&mut body)?;
            sent.clone_from(&body);
            handle(&request, body, &mut state.lock().unwrap())
        }
    };
    let mut state = state.lock().unwrap();
    if changes {
        let body = String::from_utf8_lossy(&sent);
        let line = format!("{} {} {body}", request.method, request.target);
        state.changes.push(line.trim_end().to_owned());
    }
    state.log.push(request);
    Ok(answer)
}

/// An answer of Nextcloud's OCS API, version 2.
pub fn ocs(line: &str, code: u32, data: &str) -> Vec<u8> {
    let body = format!(
        "<?xml version=\"1.0\"?><ocs><meta><status>x</status><statuscode>{code}</statuscode>\
         </meta><data>{data}</data></ocs>"
    );
    respond(line, "", &body)
}

/// The shares of one path, as far as the engine asks for them.
fn shares(request: &Received, query: &str, state: &State) -> Vec<u8> {
    if request.method != "GET" || request.header("ocs-apirequest") != Some("true") {
        return status("403 Forbidden");
    }
    let Some(shares) = &state.shares else {
        return ocs("404 Not Found", 998, "");
    };
    // Without a path: all the account's shares.
    if query.is_empty() {
        let all: String = shares.values().map(String::as_str).collect();
        return ocs("200 OK", 200, &all);
    }
    // One share by its id, or the answer of Nextcloud 35.0.4 without it.
    if let Some(id) = query.strip_prefix('/') {
        let id = format!("<element><id>{id}</id>");
        let all: String = shares.values().map(String::as_str).collect();
        let found = all
            .split_inclusive("</element>")
            .find(|one| one.starts_with(&id));
        return match found {
            Some(element) => ocs("200 OK", 200, element),
            None => respond(
                "404 Not Found",
                "",
                "<?xml version=\"1.0\"?><ocs><meta><status>failure</status>\
                 <statuscode>404</statuscode>\
                 <message>Wrong share ID, share does not exist</message></meta><data/></ocs>",
            ),
        };
    }
    let path = query
        .strip_prefix("?path=")
        .and_then(|query| query.strip_suffix("&reshares=true"));
    let Some(path) = path else {
        return ocs("400 Bad Request", 400, "");
    };
    let path = percent_decode_str(path).decode_utf8().unwrap();
    let path = path.trim_matches('/');
    if state.etag(path).is_none() && !state.is_folder(path) {
        return ocs("404 Not Found", 404, "");
    }
    ocs("200 OK", 200, shares.get(path).map_or("", String::as_str))
}

/// The answer of the sharee search.
fn sharees(request: &Received, state: &State) -> Vec<u8> {
    if request.method != "GET" || request.header("ocs-apirequest") != Some("true") {
        return status("403 Forbidden");
    }
    match &state.sharees {
        Some(found) => ocs("200 OK", 200, found),
        None => ocs("404 Not Found", 998, ""),
    }
}

/// A `POST`, `PUT` or `DELETE` of the sharing API, answered as Nextcloud
/// 35.0.4 does (ADR 0020, *Measured against Nextcloud 35.0.4*).
fn change_share(request: &Received, query: &str, body: &[u8], state: &mut State) -> Vec<u8> {
    if request.header("ocs-apirequest") != Some("true") {
        return status("403 Forbidden");
    }
    let form: BTreeMap<String, String> = url::form_urlencoded::parse(body).into_owned().collect();
    let made = state.made.clone();
    let alter = |element: String| {
        let made = made.iter();
        made.fold(element, |element, (from, to)| element.replace(from, to))
    };
    let answer = |element: &str| {
        let data = element.strip_prefix("<element>").unwrap();
        ocs("200 OK", 200, data.strip_suffix("</element>").unwrap())
    };
    let file = state.file_id.clone().unwrap_or_default();
    let Some(shares) = &mut state.shares else {
        return ocs("404 Not Found", 998, "");
    };
    if request.method == "POST" && query.is_empty() {
        let id = |one: &str| one.split_once("<id>")?.1.split_once('<')?.0.parse().ok();
        let elements = shares.values().flat_map(|all| all.split("</element>"));
        let last: u32 = elements.filter_map(id).max().unwrap_or(6);
        let kind = form["shareType"].as_str();
        let mut permissions: u32 = form["permissions"].parse().unwrap();
        let recipient = form.get("shareWith").map_or("", String::as_str);
        let mut link = String::new();
        if kind == "3" {
            // The right to share on, and the expiry of a server's default.
            permissions |= 16;
            link = "<token>NewLinkToken1</token><url>https://elsewhere.example/s/other</url>\
                    <expiration>2030-01-01 00:00:00</expiration>"
                .to_owned();
        }
        let element = alter(format!(
            "<element><id>{}</id><share_type>{kind}</share_type><stime>784111888</stime>\
             <displayname_owner>Alice</displayname_owner><permissions>{permissions}</permissions>\
             <item_type>file</item_type><share_with>{recipient}</share_with>\
             <file_source>{file}</file_source><uid_owner>alice-id</uid_owner>\
             <uid_file_owner>alice-id</uid_file_owner><can_edit>1</can_edit>\
             <can_delete>1</can_delete>{link}</element>",
            last + 1
        ));
        let path = form["path"].trim_matches('/').to_owned();
        shares.entry(path).or_default().push_str(&element);
        return answer(&element);
    }
    let start = format!("<element><id>{}</id>", query.trim_start_matches('/'));
    for all in shares.values_mut() {
        let Some(at) = all.find(&start) else {
            continue;
        };
        let end = at + all[at..].find("</element>").unwrap() + "</element>".len();
        let mut element = all[at..end].to_owned();
        if request.method == "DELETE" {
            all.replace_range(at..end, "");
            return ocs("200 OK", 200, "");
        }
        let (before, rest) = element.split_once("<permissions>").unwrap();
        let (_, after) = rest.split_once('<').unwrap();
        let mut permissions: u32 = form["permissions"].parse().unwrap();
        if element.contains("<share_type>3<") {
            permissions |= 16;
        }
        element = alter(format!("{before}<permissions>{permissions}<{after}"));
        all.replace_range(at..end, &element);
        return answer(&element);
    }
    ocs("404 Not Found", 404, "")
}

fn handle(request: &Received, body: Vec<u8>, state: &mut State) -> Vec<u8> {
    if request.target.starts_with(SHAREES) {
        return sharees(request, state);
    }
    if let Some(query) = request.target.strip_prefix(SHARES) {
        if request.method != "GET" {
            return change_share(request, query, &body, state);
        }
        return shares(request, query, state);
    }
    let decoded = percent_decode_str(&request.target).decode_utf8().unwrap();
    if let Some(id) = decoded.strip_prefix(VERSIONS) {
        return versions(request, &body, id.trim_matches('/'), state);
    }
    if decoded == DAV_ROOT && request.method == "SEARCH" {
        return search(&body, state);
    }
    if decoded == DAV_ROOT {
        return principal(request, &body);
    }
    let found = [COLLECTION, ACCOUNT_COLLECTION]
        .into_iter()
        .find_map(|collection| Some((collection, decoded.strip_prefix(collection)?)));
    let Some((collection, path)) = found else {
        return status("404 Not Found");
    };
    let path = path.trim_matches('/');
    let etag = state.etag(path);
    let exists = etag.is_some() || state.is_folder(path);
    let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
    let refused = |state: &State| {
        let (if_match, if_none_match) =
            (request.header("if-match"), request.header("if-none-match"));
        match (if_match, if_none_match) {
            (None, None) => Some(status("428 Precondition Required")),
            (Some(wanted), _) if state.etag(path).as_deref() != Some(wanted) => {
                Some(status("412 Precondition Failed"))
            }
            (_, Some("*")) if exists => Some(status("412 Precondition Failed")),
            _ => None,
        }
    };
    match request.method.as_str() {
        "PROPFIND" if exists => propfind(request, &body, collection, path, state),
        "GET" => match state.files.get(path) {
            Some((content, _)) => respond(
                "200 OK",
                &format!("ETag: {}\r\n", etag.unwrap()),
                std::str::from_utf8(content).unwrap(),
            ),
            // Nextcloud answers so for a folder.
            None if exists => respond("200 OK", "", "This is the WebDAV interface."),
            None => status("404 Not Found"),
        },
        "PUT" if request.header("content-length").is_none() => status("411 Length Required"),
        "PUT" => {
            if let Some(refused) = refused(state) {
                return refused;
            }
            if !state.is_folder(parent) {
                return status("409 Conflict");
            }
            state.write(path, body);
            if state.drop_upload_etags {
                return status("201 Created");
            }
            let etag = state.etag(path).unwrap();
            respond("201 Created", &format!("ETag: {etag}\r\n"), "")
        }
        "MKCOL" if exists => status("405 Method Not Allowed"),
        "MKCOL" if !state.is_folder(parent) => status("409 Conflict"),
        "MKCOL" => {
            state.folders.insert(path.to_owned());
            status("201 Created")
        }
        "DELETE" if etag.is_some() => {
            if let Some(refused) = refused(state) {
                return refused;
            }
            state.files.remove(path);
            status("204 No Content")
        }
        "DELETE" | "PROPFIND" => status("404 Not Found"),
        _ => status("501 Not Implemented"),
    }
}

/// Nextcloud's `SEARCH`, as far as the engine uses it: files below the scope
/// whose name is `like` the literal, without regard to case.
fn search(body: &[u8], state: &State) -> Vec<u8> {
    let body = std::str::from_utf8(body).unwrap();
    let Ok(document) = roxmltree::Document::parse(body) else {
        return status("400 Bad Request");
    };
    let text = |name: &str| {
        let mut nodes = document.descendants();
        let node = nodes.find(|node| node.has_tag_name(("DAV:", name)))?;
        Some(node.text().unwrap_or_default().to_owned())
    };
    // The scope is a path as it is, not an address.
    let below = text("href").and_then(|scope| {
        let below = scope.strip_prefix("/files/alice-id")?;
        (below.is_empty() || below.starts_with('/')).then(|| below.trim_matches('/').to_owned())
    });
    let patterns: Vec<Vec<char>> = document
        .descendants()
        .filter(|node| node.has_tag_name(("DAV:", "literal")))
        .map(|node| {
            node.text()
                .unwrap_or_default()
                .to_lowercase()
                .chars()
                .collect()
        })
        .collect();
    let recent = document
        .descendants()
        .any(|node| node.has_tag_name(("DAV:", "descending")));
    let (Some(below), false) = (below, patterns.is_empty() && !recent) else {
        return status("400 Bad Request");
    };
    let limit = text("nresults").map_or(usize::MAX, |limit| limit.parse().unwrap());
    let matches = |path: &&String| {
        let inside = below.is_empty() || path.starts_with(&format!("{below}/"));
        let name = path.rsplit('/').next().unwrap().to_lowercase();
        let name: Vec<char> = name.chars().collect();
        inside && patterns.iter().all(|pattern| like(pattern, &name))
    };
    let mut found: Vec<&String> = state.files.keys().filter(matches).collect();
    if recent {
        // The newest first. All times here are within one minute.
        found.sort_by_key(|path| std::cmp::Reverse(state.modified(path)));
    }
    let entries: String = found
        .into_iter()
        .take(limit)
        .map(|path| {
            let time = [("d:getlastmodified", &*state.modified(path).unwrap())];
            let properties = format!("<d:resourcetype/>{}", asked_for(&document, &time));
            entry(&href(COLLECTION, path), &properties)
        })
        .collect();
    multistatus(&entries)
}

/// SQL's `LIKE`, with a backslash as the escape.
fn like(pattern: &[char], name: &[char]) -> bool {
    match pattern {
        [] => name.is_empty(),
        ['%', rest @ ..] => (0..=name.len()).any(|skip| like(rest, &name[skip..])),
        ['_', rest @ ..] => !name.is_empty() && like(rest, &name[1..]),
        ['\\', wanted, rest @ ..] | [wanted, rest @ ..] => {
            name.first() == Some(wanted) && like(rest, &name[1..])
        }
    }
}

/// As [`asked`], for the properties that a search selects.
fn asked_for(document: &roxmltree::Document, properties: &[(&str, &str)]) -> String {
    let selects = |name: &str| {
        let name = name.trim_start_matches("d:");
        let mut nodes = document.descendants();
        nodes.any(|node| node.has_tag_name(("DAV:", name)))
    };
    let asked = properties.iter().filter(|(name, _)| selects(name));
    asked
        .map(|(name, value)| format!("<{name}>{value}</{name}>"))
        .collect()
}

/// `properties` as XML, but only those the request asks for.
fn asked(body: &[u8], properties: &[(&str, &str)]) -> String {
    let body = std::str::from_utf8(body).unwrap();
    let asked = properties
        .iter()
        .filter(|(name, _)| body.contains(&format!("<{name}/>")));
    asked
        .map(|(name, value)| format!("<{name}>{value}</{name}>"))
        .collect()
}

/// Who is signed in, if the request asks for it.
fn principal(request: &Received, body: &[u8]) -> Vec<u8> {
    if request.method != "PROPFIND" || request.header("depth") != Some("0") {
        return status("403 Forbidden");
    }
    let href = format!("<d:href>{DAV_ROOT}principals/users/alice-id/</d:href>");
    dav_root(&asked(body, &[("d:current-user-principal", &href)]))
}

/// Puts a version back, as `apps/files_versions` of Nextcloud does: it keeps
/// the current content as a version, unless one of the same time exists, and
/// gives the file the time of the restored one.
fn restore(request: &Received, id: &str, state: &mut State) -> Vec<u8> {
    let host = request.header("host").unwrap();
    let root = VERSIONS.strip_suffix("/versions").unwrap();
    let target = format!("http://{host}{root}/restore/target");
    if request.header("destination") != Some(&target) {
        return status("403 Forbidden");
    }
    let file_id = state.file_id.clone().unwrap_or_default();
    let version = id.strip_prefix(&format!("{file_id}/"));
    let (Some(version), Some((path, earlier))) = (version, &state.versions) else {
        return status("404 Not Found");
    };
    let path = path.clone();
    let found = earlier.iter().find(|(id, ..)| id == version);
    let (Some((_, date, _)), Some(content)) = (found, state.contents.get(version)) else {
        return status("404 Not Found");
    };
    let (date, content) = (date.clone(), content.clone());
    let current = state.modified(&path).unwrap();
    let replaced = state.files[&path].0.clone();
    let id = format!("replaced-{}", state.clock);
    if let Some((_, earlier)) = &mut state.versions {
        if earlier.iter().all(|(_, date, _)| *date != current) {
            state.contents.insert(id.clone(), replaced.clone());
            earlier.push((id, current, replaced.len()));
        }
    }
    state.write(&path, content);
    state.times.insert(path, date);
    status("201 Created")
}

/// The versions of the file with this id: read as a whole, or restored one.
fn versions(request: &Received, body: &[u8], id: &str, state: &mut State) -> Vec<u8> {
    if request.method == "MOVE" {
        return restore(request, id, state);
    }
    let (path, earlier) = match &state.versions {
        Some((path, earlier)) if state.file_id.as_deref() == Some(id) => (path, earlier),
        _ => return status("404 Not Found"),
    };
    if request.method != "PROPFIND" || request.header("depth") != Some("1") {
        return status("403 Forbidden");
    }
    let mut all = earlier.clone();
    if !state.omit_current_version {
        let modified = state.modified(path).unwrap();
        all.push(("current".to_owned(), modified, state.files[path].0.len()));
    }
    let folder = "<d:resourcetype><d:collection/></d:resourcetype>";
    let mut entries = entry(&format!("{VERSIONS}/{id}/"), folder);
    for (version, modified, size) in all {
        let properties = [
            ("d:getlastmodified", modified.as_str()),
            ("d:getcontentlength", &size.to_string()),
        ];
        let properties = format!("<d:resourcetype/>{}", asked(body, &properties));
        entries.push_str(&entry(&format!("{VERSIONS}/{id}/{version}"), &properties));
    }
    multistatus(&entries)
}

fn propfind(
    request: &Received,
    body: &[u8],
    collection: &str,
    path: &str,
    state: &State,
) -> Vec<u8> {
    let describe = |path: &str| match state.etag(path) {
        Some(etag) => {
            let id = state.file_id.as_ref();
            let id = id.map_or(String::new(), |id| format!("<oc:fileid>{id}</oc:fileid>"));
            let etag = etag.replace('"', "&quot;");
            let properties = [
                ("d:getlastmodified", &*state.modified(path).unwrap()),
                ("d:getcontentlength", &state.files[path].0.len().to_string()),
            ];
            let more = asked(body, &properties);
            entry(
                &href(collection, path),
                &format!("<d:resourcetype/><d:getetag>{etag}</d:getetag>{id}{more}"),
            )
        }
        None => entry(
            &format!("{}/", href(collection, path)),
            "<d:resourcetype><d:collection/></d:resourcetype>",
        ),
    };
    let mut entries = describe(path);
    match request.header("depth") {
        Some("0") => {}
        Some("1") => {
            let parent = |path: &str| path.rsplit_once('/').map_or("", |(p, _)| p).to_owned();
            let all = state.files.keys().chain(&state.folders);
            for child in all.filter(|child| state.is_folder(path) && parent(child) == path) {
                entries.push_str(&describe(child));
            }
            entries.push_str(&state.extra);
        }
        _ => return status("403 Forbidden"),
    }
    multistatus(&entries)
}
