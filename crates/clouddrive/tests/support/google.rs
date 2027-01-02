//! A small server on the loopback address, shaped like the two parts of Google
//! that the token probe asks: `tokeninfo` of the OAuth2 service, and `files.list`
//! of Drive v3. It accepts the tokens that start with one text, says the scopes
//! of each, and records every request. A second address, `elsewhere`, takes
//! what a redirect sends on: it must get nothing.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};

use percent_encoding::percent_decode_str;
use serde_json::{json, Value};

use super::webdav::respond;

/// A request as it arrived.
#[derive(Clone)]
pub struct Seen {
    pub method: String,
    /// As sent, still encoded.
    pub target: String,
    pub authorization: Option<String>,
    pub content_type: Option<String>,
    pub body: String,
}

struct State {
    /// What a token starts with to be accepted.
    prefix: String,
    /// What `tokeninfo` says of an accepted token.
    scopes: Vec<String>,
    /// The names of the files in the Drive.
    files: Vec<String>,
    /// Sends both endpoints' answers to `elsewhere` through a redirect.
    redirect: Option<SocketAddr>,
    /// Puts the token in what is answered, as a hostile server may.
    echo: bool,
    log: Vec<Seen>,
    elsewhere: Vec<Seen>,
}

pub struct GoogleServer {
    address: SocketAddr,
    elsewhere: SocketAddr,
    state: Arc<Mutex<State>>,
}

impl GoogleServer {
    /// Accepts the tokens that start with `prefix`, which have `scopes`.
    pub fn with(prefix: &str, scopes: &[&str], files: &[&str]) -> Self {
        let main = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let elsewhere = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let (address, other) = (main.local_addr().unwrap(), elsewhere.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State {
            prefix: prefix.to_owned(),
            scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
            files: files.iter().map(|name| (*name).to_owned()).collect(),
            redirect: None,
            echo: false,
            log: Vec::new(),
            elsewhere: Vec::new(),
        }));
        for (listener, is_main) in [(main, true), (elsewhere, false)] {
            let state = Arc::clone(&state);
            // Ends with the test process.
            std::thread::spawn(move || loop {
                let (stream, _) = listener.accept().unwrap();
                let state = Arc::clone(&state);
                std::thread::spawn(move || {
                    let _ = serve(&stream, &state, is_main);
                });
            });
        }
        Self {
            address,
            elsewhere: other,
            state,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn tokeninfo_url(&self) -> String {
        format!("http://{}/tokeninfo", self.address)
    }

    pub fn drive_url(&self) -> String {
        format!("http://{}/drive/v3", self.address)
    }

    /// Sends both endpoints' answers to the other address from now on.
    pub fn redirect_to_elsewhere(&self) {
        self.lock().redirect = Some(self.elsewhere);
    }

    /// Makes the answers hold the token that came: as a scope, and as the
    /// `reason` of a refusal.
    pub fn echo_the_token(&self) {
        self.lock().echo = true;
    }

    /// Each request to the address of the server so far.
    pub fn requests(&self) -> Vec<Seen> {
        self.lock().log.clone()
    }

    /// Each request to the address that a redirect names.
    pub fn elsewhere(&self) -> Vec<Seen> {
        self.lock().elsewhere.clone()
    }
}

fn serve(stream: &TcpStream, state: &Mutex<State>, is_main: bool) -> std::io::Result<()> {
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
        content_type: None,
        body: String::new(),
    };
    let mut length = 0;
    for line in &lines[1..] {
        let (name, value) = line.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "authorization" => seen.authorization = Some(value.trim().to_owned()),
            "content-type" => seen.content_type = Some(value.trim().to_owned()),
            "content-length" => length = value.trim().parse().unwrap(),
            _ => {}
        }
    }
    let mut body = Vec::new();
    reader.by_ref().take(length).read_to_end(&mut body)?;
    seen.body = String::from_utf8_lossy(&body).into_owned();
    let mut state = state.lock().unwrap();
    let answer = if is_main {
        state.log.push(seen.clone());
        answer(&seen, &state)
    } else {
        state.elsewhere.push(seen);
        respond("200 OK", "", "{}")
    };
    drop(state);
    (&*stream).write_all(&answer)
}

fn json(line: &str, value: &Value) -> Vec<u8> {
    respond(
        line,
        "Content-Type: application/json\r\n",
        &value.to_string(),
    )
}

/// The token of a `tokeninfo` form, which is `access_token=` and the token,
/// encoded.
fn form_token(body: &str) -> Option<String> {
    let encoded = body.strip_prefix("access_token=")?;
    let decoded = percent_decode_str(encoded).decode_utf8().ok()?;
    Some(decoded.into_owned())
}

fn is_drive(scope: &str) -> bool {
    scope.starts_with("https://www.googleapis.com/auth/drive")
}

fn answer(seen: &Seen, state: &State) -> Vec<u8> {
    if let Some(elsewhere) = state.redirect {
        let headers = format!("Location: http://{elsewhere}/stolen\r\n");
        return respond("302 Found", &headers, "");
    }
    let accepted = |token: &str| token.starts_with(&state.prefix);
    let path = seen.target.split('?').next().unwrap();
    match (seen.method.as_str(), path) {
        ("POST", "/tokeninfo") => {
            let token = form_token(&seen.body).filter(|token| accepted(token));
            let Some(token) = token else {
                let error = json!({"error": "invalid_token", "error_description": "Invalid Value"});
                return json("400 Bad Request", &error);
            };
            let mut scopes = state.scopes.clone();
            if state.echo {
                scopes.push(token);
            }
            let answer = json!({
                "azp": "client.apps.googleusercontent.com",
                "aud": "client.apps.googleusercontent.com",
                "scope": scopes.join(" "),
                "exp": "1700003600",
                "expires_in": "3599",
                "access_type": "offline",
            });
            json("200 OK", &answer)
        }
        ("GET", "/drive/v3/files") => {
            let bearer = seen.authorization.as_deref();
            let token = bearer.and_then(|line| line.strip_prefix("Bearer "));
            let Some(token) = token.filter(|token| accepted(token)) else {
                let error = json!({"error": {
                    "code": 401,
                    "message": "Invalid Credentials",
                    "errors": [{"reason": "authError", "domain": "global"}],
                    "status": "UNAUTHENTICATED",
                }});
                return json("401 Unauthorized", &error);
            };
            if !state.scopes.iter().any(|scope| is_drive(scope)) {
                let reason = if state.echo {
                    token
                } else {
                    "insufficientPermissions"
                };
                let error = json!({"error": {
                    "code": 403,
                    "message": "Request had insufficient authentication scopes.",
                    "errors": [{"reason": reason, "domain": "global"}],
                    "status": "PERMISSION_DENIED",
                }});
                return json("403 Forbidden", &error);
            }
            let query = seen.target.split_once('?').map_or("", |(_, query)| query);
            let size = query
                .split('&')
                .find_map(|pair| pair.strip_prefix("pageSize="))
                .and_then(|size| size.parse::<usize>().ok())
                .unwrap_or(100);
            let files: Vec<Value> = state
                .files
                .iter()
                .take(size)
                .map(|name| json!({"id": format!("id-of-{name}")}))
                .collect();
            let mut answer = json!({"kind": "drive#fileList", "files": files});
            if state.files.len() > size {
                answer["nextPageToken"] = json!("page-2");
            }
            json("200 OK", &answer)
        }
        _ => respond("404 Not Found", "", "{}"),
    }
}
