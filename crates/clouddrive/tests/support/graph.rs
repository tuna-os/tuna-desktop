//! A small Microsoft Graph server on the loopback address, shaped like the
//! OneDrive part of it: items by path and their children in pages, and
//! pre-authenticated download addresses on a second server, so that another
//! origin gets them. It checks the bearer token itself, and counts every
//! request that would write.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};

use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use tuna_clouddrive::onedrive::OneDrive;

use super::webdav::{respond, status};

pub const TOKEN: &str = "graph-access-token-0001";

/// A request as it arrived.
#[derive(Clone)]
pub struct Seen {
    pub method: String,
    /// As sent, still encoded.
    pub target: String,
    pub authorization: Option<String>,
    pub if_match: Option<String>,
    pub content_range: Option<String>,
    pub body: Vec<u8>,
}

/// An upload session, as far as the probe needs it.
struct Session {
    path: String,
    /// The file's version when the session was made, if it existed.
    version: Option<u64>,
    deferred: bool,
    /// What the last fragment sent, held until a commit.
    data: Option<Vec<u8>>,
}

/// Answers in place of the server, with a whole HTTP response, or `None` to let
/// it go on.
type Rule = Box<dyn FnMut(&Seen) -> Option<Vec<u8>> + Send>;

struct State {
    /// Content and version.
    files: BTreeMap<String, (Vec<u8>, u64)>,
    folders: BTreeSet<String>,
    clock: u64,
    /// What the server accepts as the token.
    token: String,
    /// Also accepted: any token that starts with this.
    token_prefix: Option<String>,
    page_size: usize,
    /// Items that a listing of the top folder has besides, as JSON.
    extra: Vec<Value>,
    /// Files without a `cTag`.
    no_ctag: BTreeSet<String>,
    /// Files that only a browser opens.
    package: BTreeSet<String>,
    /// Sends each download to the final address through a redirect.
    redirect: bool,
    sessions: BTreeMap<u64, Session>,
    /// Whether a session also refuses a file that changed after it was made.
    sessions_refuse_changes: bool,
    log: Vec<Seen>,
    downloads: Vec<Seen>,
    rule: Option<Rule>,
}

pub struct GraphServer {
    api: SocketAddr,
    state: Arc<Mutex<State>>,
}

fn ctag(version: u64) -> String {
    format!("\"c:{{guid}},{version}\"")
}

fn modified(version: u64) -> String {
    format!("2023-11-14T22:13:{version:02}Z")
}

impl State {
    fn write(&mut self, path: &str, content: Vec<u8>) {
        self.clock += 1;
        for (end, _) in path.match_indices('/') {
            self.folders.insert(path[..end].to_owned());
        }
        self.files.insert(path.to_owned(), (content, self.clock));
    }

    fn is_folder(&self, path: &str) -> bool {
        path.is_empty() || self.folders.contains(path)
    }

    fn item(&self, path: &str) -> Option<Value> {
        let name = path.rsplit('/').next().unwrap();
        if self.is_folder(path) {
            return Some(json!({"name": name, "folder": {"childCount": 0}}));
        }
        let (content, version) = self.files.get(path)?;
        let mut item = json!({
            "name": name,
            "size": content.len(),
            "lastModifiedDateTime": modified(*version),
            "webUrl": format!("https://onedrive.example/{path}"),
        });
        if self.package.contains(path) {
            item["package"] = json!({"type": "oneNote"});
        } else {
            item["file"] = json!({});
        }
        if !self.no_ctag.contains(path) {
            item["cTag"] = json!(ctag(*version));
        }
        Some(item)
    }

    fn children(&self, folder: &str) -> Vec<Value> {
        let prefix = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let below = |path: &String| {
            let rest = path.strip_prefix(&prefix)?;
            (!rest.is_empty() && !rest.contains('/')).then(|| path.clone())
        };
        let folders = self.folders.iter().filter_map(below);
        let files = self.files.keys().filter_map(below);
        let mut items: Vec<Value> = folders
            .chain(files)
            .filter_map(|path| self.item(&path))
            .collect();
        if folder.is_empty() {
            items.extend(self.extra.clone());
        }
        items
    }
}

impl GraphServer {
    pub fn with(files: &[(&str, &str)]) -> Self {
        let api = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let download = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let (api_address, download_address) =
            (api.local_addr().unwrap(), download.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State {
            files: BTreeMap::new(),
            folders: BTreeSet::new(),
            clock: 0,
            token: TOKEN.to_owned(),
            token_prefix: None,
            page_size: 200,
            extra: Vec::new(),
            no_ctag: BTreeSet::new(),
            package: BTreeSet::new(),
            redirect: false,
            sessions: BTreeMap::new(),
            sessions_refuse_changes: true,
            log: Vec::new(),
            downloads: Vec::new(),
            rule: None,
        }));
        for (listener, is_api) in [(api, true), (download, false)] {
            let state = Arc::clone(&state);
            // Ends with the test process.
            std::thread::spawn(move || loop {
                let (stream, _) = listener.accept().unwrap();
                let state = Arc::clone(&state);
                std::thread::spawn(move || {
                    let _ = serve(&stream, &state, is_api, (api_address, download_address));
                });
            });
        }
        let server = Self {
            api: api_address,
            state,
        };
        for (path, content) in files {
            server.write(path, content);
        }
        server
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn url(&self) -> String {
        format!("http://{}/v1.0", self.api)
    }

    /// An engine with the right token.
    pub fn engine(&self) -> OneDrive {
        self.engine_with(Box::new(|| Some(TOKEN.to_owned().into())))
    }

    pub fn engine_with(&self, token: tuna_clouddrive::onedrive::TokenSource) -> OneDrive {
        OneDrive::new(&self.url(), token).unwrap()
    }

    /// Changes (or creates) a file, as another device would.
    pub fn write(&self, path: &str, content: &str) {
        self.lock().write(path, content.as_bytes().to_vec());
    }

    pub fn read(&self, path: &str) -> Option<String> {
        let state = self.lock();
        let (content, _) = state.files.get(path)?;
        Some(String::from_utf8(content.clone()).unwrap())
    }

    pub fn paths(&self) -> Vec<String> {
        self.lock().files.keys().cloned().collect()
    }

    pub fn set_page_size(&self, size: usize) {
        self.lock().page_size = size;
    }

    /// Lists this item, as JSON, in the top folder too.
    pub fn add_item(&self, item: Value) {
        self.lock().extra.push(item);
    }

    pub fn omit_ctag(&self, path: &str) {
        self.lock().no_ctag.insert(path.to_owned());
    }

    pub fn keep_ctag(&self, path: &str) {
        self.lock().no_ctag.remove(path);
    }

    pub fn set_package(&self, path: &str) {
        self.lock().package.insert(path.to_owned());
    }

    /// Makes an upload session take the last fragment, or the commit, of a file
    /// that changed after the session was made, as it may on a real server.
    pub fn sessions_overwrite_changes(&self) {
        self.lock().sessions_refuse_changes = false;
    }

    pub fn redirect_downloads(&self, redirect: bool) {
        self.lock().redirect = redirect;
    }

    /// Accepts only this token from now on, as after it expired.
    pub fn set_token(&self, token: &str) {
        self.lock().token = token.to_owned();
    }

    /// Accepts also each token that starts with `prefix`, as those of an
    /// account in GOA, which gives a new one each time.
    pub fn accept_tokens_starting_with(&self, prefix: &str) {
        self.lock().token_prefix = Some(prefix.to_owned());
    }

    pub fn answer(&self, rule: impl FnMut(&Seen) -> Option<Vec<u8>> + Send + 'static) {
        self.lock().rule = Some(Box::new(rule));
    }

    pub fn answer_normally(&self) {
        self.lock().rule = None;
    }

    /// Each request to the Graph address so far.
    pub fn requests(&self) -> Vec<Seen> {
        self.lock().log.clone()
    }

    /// Each request to the download addresses so far.
    pub fn downloads(&self) -> Vec<Seen> {
        self.lock().downloads.clone()
    }

    /// The requests so far that are not a `GET`: each would write.
    pub fn writes(&self) -> Vec<String> {
        let state = self.lock();
        let all = state.log.iter().chain(&state.downloads);
        all.filter(|seen| seen.method != "GET")
            .map(|seen| format!("{} {}", seen.method, seen.target))
            .collect()
    }
}

fn serve(
    stream: &TcpStream,
    state: &Mutex<State>,
    is_api: bool,
    (api, download): (SocketAddr, SocketAddr),
) -> std::io::Result<()> {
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
    let mut seen = Seen {
        method: first.next().unwrap(),
        target: first.next().unwrap(),
        authorization: None,
        if_match: None,
        content_range: None,
        body: Vec::new(),
    };
    let mut length = 0;
    for line in &lines[1..] {
        let (name, value) = line.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "authorization" => seen.authorization = Some(value.trim().to_owned()),
            "if-match" => seen.if_match = Some(value.trim().to_owned()),
            "content-range" => seen.content_range = Some(value.trim().to_owned()),
            "content-length" => length = value.trim().parse().unwrap(),
            _ => {}
        }
    }
    let mut body = Vec::new();
    reader.by_ref().take(length).read_to_end(&mut body)?;
    seen.body = body;
    let rule = {
        let mut state = state.lock().unwrap();
        if is_api {
            state.log.push(seen.clone());
        } else {
            state.downloads.push(seen.clone());
        }
        state.rule.take()
    };
    // The rule runs without the lock.
    let ruled = rule.and_then(|mut rule| {
        let answer = rule(&seen);
        state.lock().unwrap().rule.get_or_insert(rule);
        answer
    });
    let answer = match ruled {
        Some(answer) => answer,
        None if is_api => graph(&seen, &mut state.lock().unwrap(), api, download),
        None => content(&seen, &mut state.lock().unwrap()),
    };
    (&*stream).write_all(&answer)
}

/// The path below `prefix` of an address, without its query, decoded.
fn below(target: &str, prefix: &str) -> Option<(String, String)> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let rest = path.strip_prefix(prefix)?;
    let decoded = percent_decode_str(rest).decode_utf8().ok()?;
    Some((decoded.into_owned(), query.to_owned()))
}

fn graph(seen: &Seen, state: &mut State, api: SocketAddr, download: SocketAddr) -> Vec<u8> {
    let bearer = seen
        .authorization
        .as_deref()
        .and_then(|a| a.strip_prefix("Bearer "));
    let prefixed = |prefix: &String| bearer.is_some_and(|token| token.starts_with(prefix.as_str()));
    if bearer != Some(state.token.as_str()) && !state.token_prefix.as_ref().is_some_and(prefixed) {
        return respond(
            "401 Unauthorized",
            "",
            r#"{"error":{"code":"InvalidAuthenticationToken"}}"#,
        );
    }
    if seen.method != "GET" {
        return write(seen, state, download);
    }
    let Some((path, query)) = below(&seen.target, "/v1.0/me/drive/root") else {
        return status("404 Not Found");
    };
    let json = |value: Value| {
        respond(
            "200 OK",
            "Content-Type: application/json\r\n",
            &value.to_string(),
        )
    };
    let not_found = || respond("404 Not Found", "", r#"{"error":{"code":"itemNotFound"}}"#);
    let (item, children) = match path.as_str() {
        "" => ("", false),
        "/children" => ("", true),
        path => {
            let Some(path) = path.strip_prefix(":/") else {
                return not_found();
            };
            match path.strip_suffix(":/children") {
                Some(path) => (path, true),
                None => (path.strip_suffix(':').unwrap_or(path), false),
            }
        }
    };
    if !children {
        let Some(mut found) = state.item(item) else {
            return not_found();
        };
        if state.files.contains_key(item) {
            let version = state.files[item].1;
            found["@microsoft.graph.downloadUrl"] = json!(format!(
                "http://{download}/download/{version}/{}",
                utf8(item)
            ));
        }
        return json(found);
    }
    if !state.is_folder(item) {
        return not_found();
    }
    let all = state.children(item);
    let skip: usize = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("$skiptoken="))
        .map_or(0, |skip| skip.parse().unwrap());
    let page: Vec<Value> = all
        .iter()
        .skip(skip)
        .take(state.page_size)
        .cloned()
        .collect();
    let mut answer = json!({"value": page});
    if skip + state.page_size < all.len() {
        let next = format!(
            "http://{}{}?$top=200&$skiptoken={}",
            api,
            seen.target.split('?').next().unwrap(),
            skip + state.page_size
        );
        answer["@odata.nextLink"] = json!(next);
    }
    json(answer)
}

fn item_answer(state: &State, path: &str, line: &str) -> Vec<u8> {
    let item = state.item(path).unwrap().to_string();
    respond(line, "Content-Type: application/json\r\n", &item)
}

fn precondition_failed() -> Vec<u8> {
    respond(
        "412 Precondition Failed",
        "",
        r#"{"error":{"code":"preconditionFailed"}}"#,
    )
}

/// What a `PUT` of a file's content, or the creation of an upload session,
/// does. A condition that the server documents is refused with `412`; a
/// session refuses a change after its creation only while the test says so.
fn write(seen: &Seen, state: &mut State, download: SocketAddr) -> Vec<u8> {
    let target = below(&seen.target, "/v1.0/me/drive/root:/");
    let Some((rest, query)) = target else {
        return status("405 Method Not Allowed");
    };
    let version = |state: &State, path: &str| state.files.get(path).map(|(_, version)| *version);
    let stale = |state: &State, path: &str| {
        let current = version(state, path).map(ctag);
        seen.if_match.is_some() && seen.if_match != current
    };
    match (seen.method.as_str(), rest.rsplit_once(":/")) {
        ("PUT", Some((path, "content"))) => {
            let exists = state.files.contains_key(path);
            if exists && query.contains("conflictBehavior=fail") {
                return respond(
                    "409 Conflict",
                    "",
                    r#"{"error":{"code":"nameAlreadyExists"}}"#,
                );
            }
            if stale(state, path) {
                return precondition_failed();
            }
            state.write(path, seen.body.clone());
            let line = if exists { "200 OK" } else { "201 Created" };
            item_answer(state, path, line)
        }
        ("POST", Some((path, "createUploadSession"))) => {
            if stale(state, path) {
                return precondition_failed();
            }
            let id = state.sessions.len() as u64 + 1;
            let deferred = serde_json::from_slice::<Value>(&seen.body)
                .is_ok_and(|body| body["deferCommit"] == json!(true));
            state.sessions.insert(
                id,
                Session {
                    path: path.to_owned(),
                    version: version(state, path),
                    deferred,
                    data: None,
                },
            );
            let upload = format!("http://{download}/upload/{id}");
            respond(
                "200 OK",
                "Content-Type: application/json\r\n",
                &json!({"uploadUrl": upload}).to_string(),
            )
        }
        _ => status("405 Method Not Allowed"),
    }
}

/// The last fragment of a session, or its commit, which writes the file.
fn finish(state: &mut State, id: u64, data: Vec<u8>, commit_match: Option<&str>) -> Vec<u8> {
    let session = &state.sessions[&id];
    let path = session.path.clone();
    let current = state.files.get(&path).map(|(_, version)| *version);
    let changed = current != session.version;
    let stale = commit_match.is_some_and(|tag| Some(tag) != current.map(ctag).as_deref());
    if state.sessions_refuse_changes && (changed || stale) {
        return precondition_failed();
    }
    state.write(&path, data);
    let line = if current.is_some() {
        "200 OK"
    } else {
        "201 Created"
    };
    item_answer(state, &path, line)
}

/// A request to an upload address: a fragment, or a commit.
fn upload(seen: &Seen, state: &mut State) -> Vec<u8> {
    let id = seen
        .target
        .strip_prefix("/upload/")
        .and_then(|id| id.parse().ok());
    let Some(id) = id.filter(|id| state.sessions.contains_key(id)) else {
        return status("404 Not Found");
    };
    match seen.method.as_str() {
        "PUT" if seen.content_range.is_some() => {
            if state.sessions[&id].deferred {
                state.sessions.get_mut(&id).unwrap().data = Some(seen.body.clone());
                return status("202 Accepted");
            }
            finish(state, id, seen.body.clone(), None)
        }
        "POST" => match state.sessions.get_mut(&id).and_then(|s| s.data.take()) {
            Some(data) => finish(state, id, data, seen.if_match.as_deref()),
            None => status("400 Bad Request"),
        },
        _ => status("405 Method Not Allowed"),
    }
}

fn utf8(path: &str) -> String {
    use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
    path.split('/')
        .map(|name| utf8_percent_encode(name, NON_ALPHANUMERIC).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

/// A download: the address is enough to get the bytes.
fn content(seen: &Seen, state: &mut State) -> Vec<u8> {
    if seen.method != "GET" {
        return upload(seen, state);
    }
    let found = ["/download/", "/final/"]
        .into_iter()
        .find_map(|prefix| below(&seen.target, prefix));
    // The version comes first.
    let path = found.and_then(|(rest, _)| Some(rest.split_once('/')?.1.to_owned()));
    let Some((bytes, _)) = path.as_ref().and_then(|path| state.files.get(path)) else {
        return status("404 Not Found");
    };
    if state.redirect && seen.target.starts_with("/download/") {
        let location = seen.target.replacen("/download/", "/final/", 1);
        return respond("302 Found", &format!("Location: {location}\r\n"), "");
    }
    let mut answer = format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        bytes.len()
    )
    .into_bytes();
    answer.extend_from_slice(bytes);
    answer
}
