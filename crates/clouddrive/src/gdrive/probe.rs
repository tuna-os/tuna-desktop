//! Measures the access token that GOA gives for a Google account, for ADR
//! 0020's slice 5 (sub-slice 5). It decides whether a Google Drive engine can
//! use that token at all.
//!
//! A run sends two requests with one token: a `POST` to Google's `tokeninfo`
//! endpoint, which says the scopes that the token was granted, and one
//! read-only Drive v3 `files.list` with `pageSize=1`. It records the HTTP
//! status of each, the scopes, how many files the listing held, and the
//! `reason` code of a refusal. No file name, id or other account data is
//! recorded.
//!
//! The token is held in memory only. It goes in the header of the `files.list`
//! and in the body of the `tokeninfo` request, never in an address, and only
//! to the two addresses that the probe was made with, which are `https`, or
//! `http` to a loopback IP address. No redirect is followed. It is in no
//! report or error: a text of the server's that holds it is not recorded.
//!
//! A run on a system with a GOA built with `google_files` and a freshly added
//! Google account is what answers the question: the mock in
//! `tests/support/google.rs` only shows that the probe reports what it is
//! told.

use std::fmt;
use std::io::Read;

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::Value;
use ureq::http::{header, HeaderValue, Request};
use zeroize::Zeroizing;

use super::TokenSource;
use crate::engine::EngineError;
use crate::onedrive::agent;
use crate::webdav::{checked_address, failure, other, InvalidAccount, METADATA_CAP};

/// Where Google says what a token is.
pub const TOKENINFO_URL: &str = "https://oauth2.googleapis.com/tokeninfo";
/// The Drive v3 API.
pub const DRIVE_URL: &str = "https://www.googleapis.com/drive/v3";

/// The most bytes read of any answer.
const MAX_ANSWER: u64 = 1024 * 1024;
/// The longest access token taken. They are about 2 KiB.
const MAX_TOKEN: usize = 16 * 1024;
/// The most scopes recorded, and the longest one.
const MAX_SCOPES: usize = 64;
const MAX_SCOPE: usize = 256;
/// The longest `reason` recorded.
const MAX_REASON: usize = 64;
/// What every scope of Drive starts with.
const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive";
/// Stands for a scope that is not recorded.
const UNUSABLE: &str = "(unusable scope)";

/// What a form value leaves as it is: the unreserved characters of RFC 3986.
const FORM: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// What the one `files.list` held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listing {
    /// The files in the answer: at most the one that was asked for.
    pub files: usize,
    /// Whether the answer has a `nextPageToken`.
    pub more: bool,
}

/// What a run measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The status of `tokeninfo`.
    pub tokeninfo_status: u16,
    /// The scopes that `tokeninfo` gave, empty if it refused the token.
    pub scopes: Vec<String>,
    /// The status of `files.list`. A `3xx` was not followed.
    pub files_status: u16,
    /// The listing of a `200`.
    pub listing: Option<Listing>,
    /// The `reason` that `files.list` gave for a refusal, such as
    /// `insufficientPermissions`.
    pub reason: Option<String>,
}

impl Report {
    /// The scopes that give access to Drive.
    pub fn drive_scopes(&self) -> Vec<&str> {
        let all = self.scopes.iter().map(String::as_str);
        all.filter(|scope| scope.starts_with(DRIVE_SCOPE)).collect()
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "tokeninfo -> {}; scopes:", self.tokeninfo_status)?;
        if self.scopes.is_empty() {
            write!(f, " none")?;
        }
        for scope in &self.scopes {
            write!(f, " {scope}")?;
        }
        let drive = self.drive_scopes();
        if drive.is_empty() {
            write!(f, "; no scope of Drive")?;
        } else {
            write!(f, "; {} scope(s) of Drive", drive.len())?;
        }
        write!(f, "; files.list -> {}", self.files_status)?;
        if let Some(listing) = self.listing {
            let more = if listing.more {
                ", with more pages"
            } else {
                ""
            };
            write!(f, ": {} file(s) listed{more}", listing.files)?;
        }
        if let Some(reason) = &self.reason {
            write!(f, ": reason {reason}")?;
        }
        Ok(())
    }
}

struct Reply {
    status: u16,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// Measures a Google token. It sends nothing until [`run`](Self::run), and
/// writes nothing to the account.
pub struct Probe {
    /// Follows no redirect.
    agent: ureq::Agent,
    token: TokenSource,
    tokeninfo: String,
    files: String,
}

/// Says nothing about the account.
impl fmt::Debug for Probe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Probe").finish_non_exhaustive()
    }
}

impl Probe {
    /// A probe of Google itself: [`TOKENINFO_URL`] and [`DRIVE_URL`].
    pub fn google(token: TokenSource) -> Self {
        Self::new(TOKENINFO_URL, DRIVE_URL, token).expect("Google's addresses are valid")
    }

    /// A probe of the `tokeninfo` endpoint and the Drive v3 API behind these
    /// addresses. Plain `http` is allowed only to a loopback IP address, as for
    /// [`OneDrive::new`](crate::onedrive::OneDrive::new).
    pub fn new(
        tokeninfo_url: &str,
        drive_url: &str,
        token: TokenSource,
    ) -> Result<Self, InvalidAccount> {
        let tokeninfo = checked_address(tokeninfo_url, "")?;
        let drive = checked_address(drive_url, "")?;
        let plain = tokeninfo.scheme() == "http" || drive.scheme() == "http";
        let base = drive.as_str().trim_end_matches('/');
        Ok(Self {
            agent: agent(plain, Some(METADATA_CAP)),
            token,
            tokeninfo: tokeninfo.to_string(),
            // Only the files that the user sees, and no more of them than one.
            files: format!("{base}/files?pageSize=1&fields=nextPageToken,files(id)"),
        })
    }

    /// Asks the source for one token, and sends it with both requests, so that
    /// the scopes are those of the token that `files.list` used.
    pub fn run(&self) -> Result<Report, EngineError> {
        let token = (self.token)().ok_or_else(|| other("the account must sign in again"))?;
        let plain = token.bytes().all(|byte| byte.is_ascii_graphic());
        if !plain || !(1..=MAX_TOKEN).contains(&token.len()) {
            return Err(other("the access token cannot be sent"));
        }
        let form = Zeroizing::new(format!(
            "access_token={}",
            utf8_percent_encode(&token, FORM)
        ));
        let content_type = [("content-type", "application/x-www-form-urlencoded")];
        let info = self.send(
            "POST",
            &self.tokeninfo,
            None,
            &content_type,
            form.as_bytes(),
        )?;
        let line = Zeroizing::new(format!("Bearer {}", token.as_str()));
        let mut authorization = HeaderValue::try_from(line.as_str())
            .map_err(|_| other("the access token cannot be sent"))?;
        authorization.set_sensitive(true);
        let accept = [("accept", "application/json")];
        let list = self.send("GET", &self.files, Some(authorization), &accept, b"")?;

        let listing = match list.status {
            200 => Some(listing_of(&list)?),
            _ => None,
        };
        let usable = |text: &str| !text.is_empty() && !text.contains(token.as_str());
        let scopes = if info.status == 200 {
            scopes_of(&info, usable)
        } else {
            Vec::new()
        };
        Ok(Report {
            tokeninfo_status: info.status,
            scopes,
            files_status: list.status,
            listing,
            reason: reason_of(&list).filter(|reason| usable(reason)),
        })
    }

    fn send(
        &self,
        method: &str,
        address: &str,
        authorization: Option<HeaderValue>,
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
        let response = self.agent.run(request).map_err(failure)?;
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
}

/// The scopes of a `tokeninfo` answer, which names them in one text, apart by
/// spaces. One that is not plain, or holds the token, is not recorded.
fn scopes_of(reply: &Reply, usable: impl Fn(&str) -> bool) -> Vec<String> {
    let json = reply.json();
    let text = json.as_ref().and_then(|answer| answer["scope"].as_str());
    let all = text.unwrap_or_default().split_whitespace();
    let plain = |scope: &&str| {
        scope.len() <= MAX_SCOPE && scope.bytes().all(|byte| byte.is_ascii_graphic())
    };
    all.take(MAX_SCOPES)
        .map(|scope| match plain(&scope) && usable(scope) {
            true => scope.to_owned(),
            false => UNUSABLE.to_owned(),
        })
        .collect()
}

/// What a `200` of `files.list` held: a malformed answer is an error, not an
/// empty Drive.
fn listing_of(reply: &Reply) -> Result<Listing, EngineError> {
    let json = reply.json();
    let files = json.as_ref().and_then(|answer| answer["files"].as_array());
    let files = files.ok_or_else(|| other("the service's answer is malformed"))?;
    let more = json
        .as_ref()
        .is_some_and(|answer| answer["nextPageToken"].is_string());
    Ok(Listing {
        files: files.len(),
        more,
    })
}

/// The code that Google gives for a refusal, such as `insufficientPermissions`
/// or `accessNotConfigured`, and nothing of its message.
fn reason_of(reply: &Reply) -> Option<String> {
    if (200..300).contains(&reply.status) {
        return None;
    }
    let json = reply.json()?;
    let error = &json["error"];
    let reason = error["errors"][0]["reason"]
        .as_str()
        .or_else(|| error["status"].as_str())?;
    let plain = reason
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'));
    (plain && reason.len() <= MAX_REASON).then(|| reason.to_owned())
}
