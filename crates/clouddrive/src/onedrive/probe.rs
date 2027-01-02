//! Measures what OneDrive does with a conditional write, for ADR 0020's slice 5
//! (sub-slice 3). It decides whether the engine may upload at all, and it is
//! the only code here that writes to a OneDrive: [`OneDrive`] itself stays
//! read-only.
//!
//! Each of five cases runs in a scratch folder, on files of its own, and
//! records the HTTP status of every request and the content that the server
//! kept. The files are left in the folder, so that the result can be checked
//! by eye. Nothing from an answer is recorded but statuses and the kept
//! content, and the token goes only to the Graph address, never to the upload
//! address that a session names, and is held in memory only.
//!
//! A run on a real account is what answers the question: the mock in
//! `tests/support/graph.rs` only shows that the probe reports what it is told.

use std::fmt;
use std::io::{self, Read, Write};

use serde_json::{json, Value};
use ureq::http::{header, Request};
use url::Url;

use super::{other, usable_component, usable_download, OneDrive, TokenSource};
use crate::engine::{Engine, EngineError};
use crate::webdav::{failure, InvalidAccount};

/// The most bytes read of any answer.
const MAX_ANSWER: u64 = 1024 * 1024;
/// The most bytes read back of a file that the probe wrote.
const MAX_KEPT: usize = 64 * 1024;

const ORIGINAL: &str = "original";
const OTHER_DEVICE: &str = "changed by another device";
const FROM_SESSION: &str = "written through the upload session";

/// What is asked of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Case {
    /// A session created with `if-match` set to a stale `cTag`.
    StaleSession,
    /// The file changes between the session's creation, with `if-match` set to
    /// its `cTag`, and the last fragment.
    ChangeDuringSession,
    /// As above, with `deferCommit`, and a commit that carries `if-match`.
    ChangeDuringDeferredSession,
    /// The single `PUT` of an empty file, with a stale `if-match`.
    EmptyPutWithStaleMatch,
    /// A new empty file under a taken name, with the conflict behaviour `fail`.
    EmptyFileUnderTakenName,
}

impl Case {
    fn label(self) -> &'static str {
        match self {
            Case::StaleSession => "session with a stale if-match",
            Case::ChangeDuringSession => "file changed during a session",
            Case::ChangeDuringDeferredSession => "file changed during a deferCommit session",
            Case::EmptyPutWithStaleMatch => "empty PUT with a stale if-match",
            Case::EmptyFileUnderTakenName => "empty new file under a taken name",
        }
    }
}

/// One request and the status that answered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub what: &'static str,
    pub status: u16,
}

/// What a case gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Measurement {
    pub case: Case,
    pub steps: Vec<Step>,
    /// The content of the file afterwards, or `None` if there is no such file.
    pub remained: Option<String>,
}

impl fmt::Display for Measurement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:", self.case.label())?;
        for step in &self.steps {
            write!(f, " {} -> {};", step.what, step.status)?;
        }
        match &self.remained {
            Some(content) => write!(f, " the file kept {content:?}"),
            None => write!(f, " there is no file"),
        }
    }
}

struct Reply {
    status: u16,
    body: Vec<u8>,
}

impl Reply {
    fn succeeded(&self) -> bool {
        (200..300).contains(&self.status)
    }

    fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// A file's content held back beyond [`MAX_KEPT`].
struct Capped(Vec<u8>);

impl Write for Capped {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len() + bytes.len() > MAX_KEPT {
            return Err(io::Error::other("the file is larger than the probe wrote"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Writes to a scratch folder of a OneDrive, to measure it.
pub struct Probe {
    drive: OneDrive,
}

impl Probe {
    /// As [`OneDrive::new`]: plain `http` only to a loopback IP address.
    pub fn new(graph_url: &str, token: TokenSource) -> Result<Self, InvalidAccount> {
        Ok(Self {
            drive: OneDrive::new(graph_url, token)?,
        })
    }

    /// Runs the five cases in `scratch`, a folder below the drive's root that
    /// the probe may write to (and create). The drive's root is refused.
    pub fn run(&self, scratch: &str) -> Result<Vec<Measurement>, EngineError> {
        if scratch.is_empty() || !scratch.split('/').all(usable_component) {
            return Err(other("the scratch folder is not a folder below the drive"));
        }
        let path = |name: &str| format!("{scratch}/{name}");
        Ok(vec![
            self.session_case(Case::StaleSession, &path("probe-stale.txt"))?,
            self.session_case(Case::ChangeDuringSession, &path("probe-change.txt"))?,
            self.session_case(
                Case::ChangeDuringDeferredSession,
                &path("probe-deferred.txt"),
            )?,
            self.empty_put(&path("probe-empty-put.txt"))?,
            self.empty_new_file(&path("probe-empty-new.txt"))?,
        ])
    }

    /// The first three cases, which differ in when the file changes and in
    /// `deferCommit`.
    fn session_case(&self, case: Case, path: &str) -> Result<Measurement, EngineError> {
        let stale = case == Case::StaleSession;
        let deferred = case == Case::ChangeDuringDeferredSession;
        let cached = self.put(path, ORIGINAL)?;
        if stale {
            self.put(path, OTHER_DEVICE)?;
        }
        let mut steps = Vec::new();
        let (status, upload) = self.create_session(path, &cached, deferred)?;
        steps.push(Step {
            what: "create session",
            status,
        });
        if !stale {
            self.put(path, OTHER_DEVICE)?;
        }
        if let Some(upload) = upload {
            let what = if stale {
                "upload the file"
            } else {
                "last fragment"
            };
            let status = self.fragment(&upload, FROM_SESSION)?;
            steps.push(Step { what, status });
            if deferred && (200..300).contains(&status) {
                let status = self.commit(&upload, &cached)?;
                steps.push(Step {
                    what: "commit",
                    status,
                });
            }
        }
        Ok(Measurement {
            case,
            steps,
            remained: self.remained(path)?,
        })
    }

    fn empty_put(&self, path: &str) -> Result<Measurement, EngineError> {
        let cached = self.put(path, ORIGINAL)?;
        self.put(path, OTHER_DEVICE)?;
        let address = format!("{}:/content", self.drive.address(path, false)?);
        let reply = self.graph("PUT", &address, &[("if-match", &cached)], b"")?;
        Ok(Measurement {
            case: Case::EmptyPutWithStaleMatch,
            steps: vec![Step {
                what: "PUT of no bytes",
                status: reply.status,
            }],
            remained: self.remained(path)?,
        })
    }

    fn empty_new_file(&self, path: &str) -> Result<Measurement, EngineError> {
        self.put(path, ORIGINAL)?;
        let address = format!(
            "{}:/content?@microsoft.graph.conflictBehavior=fail",
            self.drive.address(path, false)?
        );
        let reply = self.graph("PUT", &address, &[], b"")?;
        Ok(Measurement {
            case: Case::EmptyFileUnderTakenName,
            steps: vec![Step {
                what: "PUT of no bytes",
                status: reply.status,
            }],
            remained: self.remained(path)?,
        })
    }

    /// Sets a file's content without a condition, and gives its `cTag`.
    fn put(&self, path: &str, content: &str) -> Result<String, EngineError> {
        let address = format!("{}:/content", self.drive.address(path, false)?);
        let reply = self.graph("PUT", &address, &[], content.as_bytes())?;
        let ctag = reply.succeeded().then(|| reply.json()).flatten();
        let ctag = ctag.as_ref().and_then(|item| item["cTag"].as_str());
        match ctag {
            Some(ctag) => Ok(ctag.to_owned()),
            None => Err(other(format!(
                "a file of the scratch folder could not be written (HTTP status {})",
                reply.status
            ))),
        }
    }

    /// The status, and the address to send to if a session was made.
    fn create_session(
        &self,
        path: &str,
        if_match: &str,
        defer_commit: bool,
    ) -> Result<(u16, Option<String>), EngineError> {
        let mut body = json!({"item": {"@microsoft.graph.conflictBehavior": "replace"}});
        if defer_commit {
            body["deferCommit"] = json!(true);
        }
        let address = format!("{}:/createUploadSession", self.drive.address(path, false)?);
        let headers = [("if-match", if_match), ("content-type", "application/json")];
        let reply = self.graph("POST", &address, &headers, body.to_string().as_bytes())?;
        if !reply.succeeded() {
            return Ok((reply.status, None));
        }
        let upload = reply
            .json()
            .and_then(|answer| answer["uploadUrl"].as_str().map(str::to_owned));
        match upload {
            Some(upload) => Ok((reply.status, Some(upload))),
            None => Err(other(format!(
                "an upload session was made without an upload address (HTTP status {})",
                reply.status
            ))),
        }
    }

    /// Sends all of `content` as the only, and so the last, fragment.
    fn fragment(&self, upload: &str, content: &str) -> Result<u16, EngineError> {
        let range = format!("bytes 0-{}/{}", content.len() - 1, content.len());
        let headers = [("content-range", range.as_str())];
        Ok(self
            .upload("PUT", upload, &headers, content.as_bytes())?
            .status)
    }

    fn commit(&self, upload: &str, if_match: &str) -> Result<u16, EngineError> {
        Ok(self
            .upload("POST", upload, &[("if-match", if_match)], b"")?
            .status)
    }

    /// The content of the file now, or `None` if there is none.
    fn remained(&self, path: &str) -> Result<Option<String>, EngineError> {
        let mut kept = Capped(Vec::new());
        match self.drive.fetch(path, &mut kept) {
            Ok(_) => Ok(Some(String::from_utf8_lossy(&kept.0).into_owned())),
            Err(EngineError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// A request to Graph, which sends the token. `address` is made of the
    /// drive's own parts.
    fn graph(
        &self,
        method: &str,
        address: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Reply, EngineError> {
        let authorization = self.drive.authorization()?;
        send(
            &self.drive.graph,
            method,
            address,
            Some(authorization),
            headers,
            body,
        )
    }

    /// A request to an upload address that Graph gave, which sends no token.
    fn upload(
        &self,
        method: &str,
        address: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Reply, EngineError> {
        let url = Url::parse(address).map_err(|_| other("the upload address is invalid"))?;
        if !usable_download(&url) {
            return Err(other("the upload address is not safe to use"));
        }
        send(&self.drive.download, method, address, None, headers, body)
    }
}

fn send(
    agent: &ureq::Agent,
    method: &str,
    address: &str,
    authorization: Option<header::HeaderValue>,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<Reply, EngineError> {
    let mut request = Request::builder().method(method).uri(address);
    if let Some(authorization) = authorization {
        request = request.header(header::AUTHORIZATION, authorization);
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request
        .body(body)
        .map_err(|_| other("the request cannot be made"))?;
    let response = agent.run(request).map_err(failure)?;
    let status = response.status().as_u16();
    let mut answer = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_ANSWER)
        .read_to_end(&mut answer)
        .map_err(|error| failure(error.into()))?;
    Ok(Reply {
        status,
        body: answer,
    })
}
