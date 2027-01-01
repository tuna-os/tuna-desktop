//! The engine for Nextcloud and other WebDAV servers (RFC 4918).
//!
//! A revision is a strong ETag, kept verbatim. `If-Match` and
//! `If-None-Match` make the server itself refuse a stale upload, so there is
//! no gap between a check and the change. A server that ignores these headers
//! is not safe to use.
//!
//! Nothing here logs. `ureq` hides credentials in what it gives the `log`
//! crate, but not the server's name, nor paths at the trace level: a program
//! that installs a logger must leave `ureq` out.

use std::fmt;
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::prelude::{Engine as _, BASE64_STANDARD};
use percent_encoding::{
    percent_decode_str, percent_encode, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC,
};
use roxmltree::{Document, Node};
use ureq::http::{header, HeaderMap, HeaderValue, Request, Response};
use ureq::{AsSendBody, Body, SendBody};
use url::{Host, Url};

use crate::drive::ending;
use crate::engine::{
    Access, Engine, EngineError, ItemKind, ListedShare, Made, RecentFile, Recipient, RemoteItem,
    Revision, SearchHit, Sent, Share, ShareById, ShareChange, ShareDetails, ShareKind, ShareState,
    Version,
};
use crate::tree::Exactly;

/// For the name lookup, and again for the connection with its TLS handshake.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the server may be silent, or accept no data. This includes the
/// wait for its answer once an upload is sent, when it may still have to
/// store or scan the file.
pub(crate) const STALL_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// For one whole request or answer body, however steadily it moves. A file that
/// needs longer cannot be synced.
pub(crate) const TRANSFER_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);
/// For both requests of a search or of the recent files: a person is waiting.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(3);
/// How long a `PROPFIND` may go without a byte arriving. A listing that keeps
/// streaming is not cut by this.
const METADATA_SILENCE: Duration = Duration::from_secs(30);
/// For one whole `PROPFIND` and its answer, however steadily it moves, so that
/// a trickling server cannot hold a sync pass or a mount's `open` for long.
pub(crate) const METADATA_CAP: Duration = Duration::from_secs(10 * 60);
/// The largest answer to a listing. It is held in memory.
pub(crate) const MAX_LISTING: u64 = 64 * 1024 * 1024;

const DAV: &str = "DAV:";
const OWNCLOUD: &str = "http://owncloud.org/ns";
const PROPFIND: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:prop><d:resourcetype/><d:getetag/><d:getlastmodified/><d:getcontentlength/><oc:fileid/></d:prop></d:propfind>"#;
/// Asks who is signed in (RFC 5397).
const PROPFIND_PRINCIPAL: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:current-user-principal/></d:prop></d:propfind>"#;

/// Nextcloud's search for files whose name is like all of the patterns.
/// `scope` and `patterns` are XML text.
fn search_request(scope: &str, patterns: &[String], limit: usize) -> String {
    let names: String = patterns
        .iter()
        .map(|pattern| {
            format!("<d:like><d:prop><d:displayname/></d:prop><d:literal>{pattern}</d:literal></d:like>")
        })
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<d:searchrequest xmlns:d="DAV:"><d:basicsearch><d:select><d:prop><d:resourcetype/></d:prop></d:select><d:from><d:scope><d:href>{scope}</d:href><d:depth>infinity</d:depth></d:scope></d:from><d:where><d:and>{names}<d:not><d:is-collection/></d:not></d:and></d:where><d:orderby/><d:limit><d:nresults>{limit}</d:nresults></d:limit></d:basicsearch></d:searchrequest>"#
    )
}

/// Nextcloud's search for the files that were modified last. `scope` is XML
/// text.
fn recent_request(scope: &str, limit: usize) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<d:searchrequest xmlns:d="DAV:"><d:basicsearch><d:select><d:prop><d:resourcetype/><d:getlastmodified/></d:prop></d:select><d:from><d:scope><d:href>{scope}</d:href><d:depth>infinity</d:depth></d:scope></d:from><d:where><d:not><d:is-collection/></d:not></d:where><d:orderby><d:order><d:prop><d:getlastmodified/></d:prop><d:descending/></d:order></d:orderby><d:limit><d:nresults>{limit}</d:nresults></d:limit></d:basicsearch></d:searchrequest>"#
    )
}

/// `text` as XML character data, or `None` if XML cannot hold it.
fn xml_text(text: &str) -> Option<String> {
    if text
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
    {
        return None;
    }
    Some(
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;"),
    )
}

/// A `like` pattern for names that contain `text` (RFC 5323, 5.11).
fn containing(text: &str) -> String {
    let literal = text
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{literal}%")
}

/// All but the characters that never need encoding (RFC 3986, 2.3).
pub(crate) const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Why [`WebDav::new`] refused an account. Never repeats what it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidAccount(&'static str);

impl fmt::Display for InvalidAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for InvalidAccount {}

/// One WebDAV collection, as one user.
pub struct WebDav {
    agent: ureq::Agent,
    authorization: HeaderValue,
    /// Scheme, host and port, without a slash at the end.
    origin: String,
    /// The components of the collection's path, decoded.
    collection: Vec<Vec<u8>>,
    metadata_silence: Duration,
    metadata_cap: Duration,
}

/// Says nothing about the account: the name, address and password are private.
impl fmt::Debug for WebDav {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebDav").finish_non_exhaustive()
    }
}

/// The DAV entry point, the user id, and the folders below the user's files.
type SearchRoot<'a> = (Vec<Vec<u8>>, Vec<u8>, &'a [Vec<u8>]);

/// One `response` of a listing.
struct Resource {
    /// The components of its path on the server, decoded.
    path: Vec<Vec<u8>>,
    folder: bool,
    etag: Option<String>,
    file_id: Option<String>,
    /// As the server sent them: a bad one is unknown in a listing and must not
    /// break anything but [`WebDav::versions`].
    modified: Option<String>,
    size: Option<String>,
    /// The `href` of the user who is signed in, as the server sent it.
    principal: Option<String>,
}

impl Resource {
    fn revision(&self) -> Result<Revision, EngineError> {
        let etag = self.etag.as_deref().and_then(strong);
        etag.ok_or_else(|| other("the server gives no strong ETag for a file"))
    }

    /// The Nextcloud file id, if it can be put in an address.
    fn numeric_file_id(&self) -> Option<&str> {
        self.file_id.as_deref().filter(|id| is_digits(id))
    }

    /// In seconds since the Unix epoch.
    fn modified(&self) -> Option<i64> {
        unix_time(self.modified.as_deref()?)
    }

    /// In bytes, if a file system can hold a file of this size.
    fn size(&self) -> Option<u64> {
        let digits = self.size.as_deref().filter(|size| is_digits(size))?;
        let size = digits.parse().ok()?;
        (size <= i64::MAX as u64).then_some(size)
    }

    /// This entry of a versions collection as a version.
    fn version(&self, id: &[u8]) -> Result<Version, EngineError> {
        let id = String::from_utf8(id.to_vec());
        Ok(Version {
            id: id.map_err(|_| other("the id of a version is not UTF-8"))?,
            modified: self
                .modified()
                .ok_or_else(|| other("a version has no valid time"))?,
            size: self
                .size()
                .ok_or_else(|| other("a version has no valid size"))?,
        })
    }
}

/// The components of the DAV entry point, and the user's id.
type DavUser = (Vec<Vec<u8>>, Vec<u8>);

/// What [`WebDav::history`] found about a file.
struct History {
    /// The file as it was once the versions were read.
    file: Resource,
    /// The collection with the versions.
    collection: Vec<Vec<u8>>,
    /// The earlier versions.
    versions: Vec<Version>,
}

/// The content of an upload. Keeps the error of a failed read, which `ureq`
/// would mix up with those of the connection.
struct Source<'a> {
    content: Exactly<&'a mut dyn Read>,
    failed: Option<io::Error>,
}

impl Read for Source<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.content.read(buffer) {
                // `ureq` would give up.
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    let kind = error.kind();
                    self.failed = Some(error);
                    return Err(kind.into());
                }
                read => return read,
            }
        }
    }
}

pub(crate) fn other(text: impl Into<String>) -> EngineError {
    EngineError::Other(text.into())
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// An HTTP date in the form that servers must send (IMF-fixdate, RFC 9110,
/// 5.6.7), such as `Sun, 06 Nov 1994 08:49:37 GMT`, in seconds since the Unix
/// epoch.
fn unix_time(date: &str) -> Option<i64> {
    // 1 January 1970 was a Thursday.
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let number = |text: &str, length: usize| -> Option<i64> {
        let valid = text.len() == length && is_digits(text);
        valid.then(|| text.parse().ok())?
    };
    let (weekday, rest) = date.split_once(", ")?;
    let mut parts = rest.strip_suffix(" GMT")?.split(' ');
    let (day, month, year, time) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let (day, year) = (number(day, 2)?, number(year, 4)?);
    let month = MONTHS.iter().position(|name| *name == month)?;
    let mut time = time.split(':').map(|part| number(part, 2));
    let (hour, minute, second) = (time.next()??, time.next()??, time.next()??);
    if time.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let february = if leap { 29 } else { 28 };
    let lengths = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=lengths[month]).contains(&day) {
        return None;
    }
    // The leap days in the years from 0 up to `year`, without it.
    let leap_days = |year: i64| (year + 3) / 4 - (year + 99) / 100 + (year + 399) / 400;
    let days = (year - 1970) * 365 + leap_days(year) - leap_days(1970)
        + lengths[..month].iter().sum::<i64>()
        + day
        - 1;
    if WEEKDAYS[days.rem_euclid(7) as usize] != weekday {
        return None;
    }
    Some(((days * 24 + hour) * 60 + minute) * 60 + second)
}

/// `etag` as a revision, unless it is weak, empty or malformed. One that is
/// weak may stay the same when the content changes.
fn strong(etag: &str) -> Option<Revision> {
    let opaque = etag.strip_prefix('"')?.strip_suffix('"')?;
    let valid = !opaque.is_empty() && opaque.bytes().all(|b| b.is_ascii_graphic() && b != b'"');
    valid.then(|| Revision::new(etag))
}

fn header_revision(headers: &HeaderMap) -> Option<Revision> {
    strong(headers.get(header::ETAG)?.to_str().ok()?)
}

/// Whether the end of the content can be told from a lost connection, and the
/// content is the file's own bytes.
pub(crate) fn is_complete_and_plain(headers: &HeaderMap) -> bool {
    let delimited = headers.contains_key(header::CONTENT_LENGTH)
        || headers.contains_key(header::TRANSFER_ENCODING);
    let plain = headers
        .get(header::CONTENT_ENCODING)
        .is_none_or(|encoding| encoding == "identity");
    delimited && plain
}

/// Whether a request cannot have reached the server, which is so only if there
/// was no connection to send it on.
fn never_left(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::HostNotFound
        | ureq::Error::ConnectionFailed
        | ureq::Error::ConnectProxyFailed(_)
        | ureq::Error::Timeout(ureq::Timeout::Resolve | ureq::Timeout::Connect) => true,
        ureq::Error::Io(error) => error.kind() == io::ErrorKind::ConnectionRefused,
        _ => false,
    }
}

/// Whether a request that changes nothing may be sent again: it never left, or
/// the server closed the connection before answering.
pub(crate) fn worth_repeating(error: &ureq::Error) -> bool {
    let closed = |error: &io::Error| {
        matches!(
            error.kind(),
            io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::UnexpectedEof
        )
    };
    never_left(error) || matches!(error, ureq::Error::Io(error) if closed(error))
}

/// A request that got no answer, or not all of it.
pub(crate) fn failure(error: ureq::Error) -> EngineError {
    match error {
        // rustls reports a bad certificate or handshake as invalid data.
        ureq::Error::Io(error) if error.kind() == io::ErrorKind::InvalidData => {
            other(format!("TLS: {error}"))
        }
        ureq::Error::Io(_)
        | ureq::Error::Timeout(_)
        | ureq::Error::HostNotFound
        | ureq::Error::ConnectionFailed
        | ureq::Error::ConnectProxyFailed(_) => EngineError::Offline,
        error => other(error.to_string()),
    }
}

/// An answer that is not what was asked for. The caller has dealt with 404,
/// which means something else for each request.
fn refusal(method: &str, response: &Response<Body>) -> EngineError {
    match response.status().as_u16() {
        502..=504 => EngineError::Offline,
        status => other(format!("{method}: HTTP status {status}")),
    }
}

/// The components of a path or address, decoded after splitting it, so that an
/// encoded slash stays in its name.
fn components(path: &str) -> Vec<Vec<u8>> {
    path.split('/')
        .filter(|component| !component.is_empty())
        .map(|component| percent_decode_str(component).collect())
        .collect()
}

fn encode(components: &[Vec<u8>]) -> String {
    let mut path = String::new();
    for component in components {
        path.push('/');
        path.extend(percent_encode(component, COMPONENT));
    }
    path
}

/// Reads a `207 Multi-Status` body.
fn resources(body: &str, host: &str) -> Result<Vec<Resource>, EngineError> {
    fn child<'a, 'i>(node: Node<'a, 'i>, space: &str, name: &str) -> Option<Node<'a, 'i>> {
        node.children()
            .find(|node| node.has_tag_name((space, name)))
    }
    let malformed = || other("the server's listing is malformed");
    // Refuses a DTD, and with it any entity expansion.
    let document = Document::parse(body).map_err(|_| malformed())?;
    let root = document.root_element();
    if !root.has_tag_name((DAV, "multistatus")) {
        return Err(malformed());
    }
    root.children()
        .filter(|node| node.has_tag_name((DAV, "response")))
        .map(|response| {
            let href = child(response, DAV, "href").and_then(|node| node.text());
            let path = href
                .and_then(|href| href_path(href.trim(), host))
                .ok_or_else(malformed)?;
            // The properties the server has, not those it lacks.
            let found = |space, name| {
                response
                    .children()
                    .filter(|node| node.has_tag_name((DAV, "propstat")))
                    .filter(|node| {
                        child(*node, DAV, "status")
                            .and_then(|status| status.text())
                            .and_then(|status| status.split_whitespace().nth(1))
                            == Some("200")
                    })
                    .filter_map(|node| child(node, DAV, "prop"))
                    .find_map(|node| child(node, space, name))
            };
            let trimmed = |node: Node| Some(node.text()?.trim().to_owned());
            let text = |space, name| found(space, name).and_then(trimmed);
            // Without it a folder would pass for a file.
            let kind = found(DAV, "resourcetype").ok_or_else(malformed)?;
            Ok(Resource {
                path,
                folder: child(kind, DAV, "collection").is_some(),
                etag: text(DAV, "getetag"),
                file_id: text(OWNCLOUD, "fileid"),
                modified: text(DAV, "getlastmodified"),
                size: text(DAV, "getcontentlength"),
                principal: found(DAV, "current-user-principal")
                    .and_then(|node| child(node, DAV, "href"))
                    .and_then(trimmed),
            })
        })
        .collect()
}

/// A child of an OCS element, which has no namespace.
fn field<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|node| node.has_tag_name(name))
}

/// The status code and the `data` of an OCS answer, if it is one.
fn ocs<'a, 'i>(document: &'a Document<'i>) -> Option<(&'a str, Node<'a, 'i>)> {
    let root = document.root_element();
    if !root.has_tag_name("ocs") {
        return None;
    }
    let code = field(field(root, "meta")?, "statuscode")?.text()?;
    Some((code.trim(), field(root, "data")?))
}

/// One share of an OCS answer. Its `token`, `url` and `share_with` are not
/// read: each can give access, or is a secret.
fn share(element: Node) -> Result<Share, EngineError> {
    let malformed = || other("the server's list of shares is malformed");
    let text = |name| field(element, name).and_then(|node| node.text());
    let number = |name| -> Result<u32, EngineError> {
        let digits = text(name).map(str::trim).filter(|text| is_digits(text));
        digits
            .and_then(|digits| digits.parse().ok())
            .ok_or_else(malformed)
    };
    if !element.has_tag_name("element") {
        return Err(malformed());
    }
    match text("item_type") {
        Some("file") => {}
        // Like the other calls, this one is only about files.
        Some("folder") => return Err(EngineError::NotFound),
        _ => return Err(malformed()),
    }
    let kind = match number("share_type")? {
        // 6 is a person on another server.
        0 | 6 => ShareKind::Person,
        1 => ShareKind::Group,
        3 => ShareKind::PublicLink,
        _ => ShareKind::Other,
    };
    // Update, create and delete (the other bits are read and share).
    let access = match number("permissions")? & (2 | 4 | 8) {
        0 => Access::View,
        _ => Access::Edit,
    };
    let name = text("share_with_displayname")
        .filter(|name| !name.is_empty() && kind != ShareKind::PublicLink)
        .map(str::to_owned);
    Ok(Share { kind, access, name })
}

/// As [`share`], with the fields that only `ListShareIds` needs.
fn listed_share(element: Node) -> Result<ListedShare, EngineError> {
    let malformed = || other("the server's list of shares is malformed");
    let text = |name| field(element, name).and_then(|node| node.text());
    let share = share(element)?;
    let id = text("id").ok_or_else(malformed)?;
    let label = text("label").filter(|label| !label.is_empty());
    let creator = text("displayname_owner").ok_or_else(malformed)?;
    let created = text("stime")
        .map(str::trim)
        .filter(|time| is_digits(time))
        .and_then(|time| time.parse().ok())
        .ok_or_else(malformed)?;
    Ok(ListedShare {
        id: id.to_owned(),
        share,
        label: label.map(str::to_owned),
        creator: creator.to_owned(),
        created,
    })
}

/// As [`listed_share`], with what decides whether it may be changed. A field
/// that is missing allows nothing.
fn share_details(element: Node) -> Result<ShareDetails, EngineError> {
    let text = |name| field(element, name).and_then(|node| node.text());
    let listed = listed_share(element)?;
    // `listed_share` has checked that it is a number.
    let share_type = text("share_type").and_then(|text| text.trim().parse().ok());
    let share_type = share_type.ok_or_else(|| other("a share has no type"))?;
    let owned = |name| text(name).map(str::to_owned);
    Ok(ShareDetails {
        listed,
        share_type,
        owner: owned("uid_owner"),
        file_owner: owned("uid_file_owner"),
        // A link has the hash of its password there.
        recipient: owned("share_with").filter(|_| matches!(share_type, 0 | 1)),
        file: owned("file_source"),
        // Nextcloud's XML has `1` for true and nothing for false.
        can_edit: text("can_edit") == Some("1"),
        can_delete: text("can_delete") == Some("1"),
        // `listed_share` has checked that it is a number.
        can_share_on: text("permissions")
            .and_then(|text| text.trim().parse::<u32>().ok())
            .is_some_and(|permissions| permissions & 16 != 0),
    })
}

/// The share with this id in the `data` of an answer, which must be all it
/// has.
fn share_state(data: Node, id: &str) -> Result<ShareState, EngineError> {
    let malformed = || other("the server's share is malformed");
    let mut elements = data.children().filter(Node::is_element);
    let (Some(element), None) = (elements.next(), elements.next()) else {
        return Err(malformed());
    };
    let text = |name| field(element, name).and_then(|node| node.text());
    let number = |name| {
        let digits = text(name).map(str::trim).filter(|text| is_digits(text));
        digits
            .and_then(|digits| digits.parse::<u32>().ok())
            .ok_or_else(malformed)
    };
    if !element.has_tag_name("element") || text("id") != Some(id) {
        return Err(malformed());
    }
    let share_type = number("share_type")?;
    let owned = |name| text(name).map(str::to_owned);
    Ok(ShareState {
        file: owned("file_source"),
        share_type,
        // A link has the hash of its password there.
        recipient: owned("share_with").filter(|_| matches!(share_type, 0 | 1)),
        permissions: number("permissions")?,
        owner: owned("uid_owner"),
    })
}

/// The people and groups of the `data` of a sharee search, those that match
/// exactly first. Other kinds are left out.
fn recipients(data: Node) -> Result<Vec<Recipient>, EngineError> {
    let malformed = || other("the server's search for recipients is malformed");
    let exact = field(data, "exact").ok_or_else(malformed)?;
    let mut found = Vec::new();
    for (parent, list) in [
        (exact, "users"),
        (exact, "groups"),
        (data, "users"),
        (data, "groups"),
    ] {
        let list = field(parent, list).ok_or_else(malformed)?;
        for element in list.children().filter(Node::is_element) {
            let value = field(element, "value").ok_or_else(malformed)?;
            let text = |node, name| field(node, name).map(|child| child.text().unwrap_or_default());
            let kind = match text(value, "shareType").ok_or_else(malformed)?.trim() {
                "0" => ShareKind::Person,
                "1" => ShareKind::Group,
                _ => continue,
            };
            found.push(Recipient {
                kind,
                id: text(value, "shareWith").ok_or_else(malformed)?.to_owned(),
                name: text(element, "label").ok_or_else(malformed)?.to_owned(),
            });
        }
    }
    Ok(found)
}

/// The decoded path of an `href`.
fn href_path(href: &str, host: &str) -> Option<Vec<Vec<u8>>> {
    raw_href_path(href, host).map(components)
}

/// The path of an `href`, still encoded and without its first slash. The `href`
/// is an absolute path, or an absolute address on `host`. The scheme and port may
/// differ, as they do behind a reverse proxy: no request is ever sent to an
/// `href`. It is not parsed as a URL, which would resolve `..`.
fn raw_href_path<'a>(href: &'a str, host: &str) -> Option<&'a str> {
    if href.contains(['?', '#']) {
        return None;
    }
    if let Some(path) = href.strip_prefix('/') {
        return (!path.starts_with('/')).then_some(path);
    }
    let (scheme, rest) = href.split_once("://")?;
    if !["http", "https"]
        .iter()
        .any(|s| scheme.eq_ignore_ascii_case(s))
    {
        return None;
    }
    let (_, path) = rest.split_once('/')?;
    let same = Url::parse(href).ok()?.host_str() == Some(host);
    same.then_some(path)
}

/// The user id in the `href` of a principal, which must be exactly
/// `<entry>/principals/users/<id>/`. The id is safe as one component of an
/// address once it is encoded again.
fn principal_user(href: &str, host: &str, entry: &[Vec<u8>]) -> Option<Vec<u8>> {
    let path = raw_href_path(href, host)?.strip_suffix('/')?;
    // Unlike `components`, this keeps empty ones, so that they do not match.
    let path: Vec<Vec<u8>> = path
        .split('/')
        .map(|component| percent_decode_str(component).collect())
        .collect();
    let [principals, users, id] = path.strip_prefix(entry)? else {
        return None;
    };
    // Some servers decode an encoded slash before they split the path.
    let safe = !matches!(id.as_slice(), b"" | b"." | b"..") && !id.contains(&b'/');
    (principals == b"principals" && users == b"users" && safe).then(|| id.clone())
}

/// The address, if [`WebDav::new`] takes it and the user name.
pub(crate) fn checked_address(collection_url: &str, user: &str) -> Result<Url, InvalidAccount> {
    let url = Url::parse(collection_url)
        .map_err(|_| InvalidAccount("the server address is not valid"))?;
    let loopback = match url.host() {
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    };
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err(InvalidAccount("the server address is not https")),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(InvalidAccount("the server address contains a user name"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(InvalidAccount("the server address has a query or fragment"));
    }
    // It ends the user name in the header.
    if user.contains(':') {
        return Err(InvalidAccount("the user name contains a colon"));
    }
    Ok(url)
}

impl WebDav {
    /// A collection at an `https` address, such as
    /// `https://cloud.example/remote.php/dav/files/user`. Plain `http` is
    /// allowed only to a loopback IP address. Sends nothing.
    pub fn new(
        collection_url: &str,
        user: &str,
        app_password: &str,
    ) -> Result<Self, InvalidAccount> {
        let timeouts = (STALL_TIMEOUT, TRANSFER_TIMEOUT);
        Self::with_timeouts(collection_url, user, app_password, timeouts)
    }

    fn with_timeouts(
        collection_url: &str,
        user: &str,
        app_password: &str,
        (stall, transfer): (Duration, Duration),
    ) -> Result<Self, InvalidAccount> {
        let url = checked_address(collection_url, user)?;
        let credentials = BASE64_STANDARD.encode(format!("{user}:{app_password}"));
        let mut authorization = HeaderValue::try_from(format!("Basic {credentials}"))
            .map_err(|_| InvalidAccount("the credentials cannot be sent"))?;
        authorization.set_sensitive(true);

        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .build();
        let mut config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            // The answer is then the redirect itself: the credential must not
            // reach another address.
            .max_redirects(0)
            // PROPFIND and MKCOL.
            .allow_non_standard_methods(true)
            // A compressed answer would have another ETag, or a weak one.
            .accept_encoding("identity")
            .timeout_resolve(Some(CONNECT_TIMEOUT))
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_per_read(Some(stall))
            .timeout_per_write(Some(stall))
            .timeout_send_request(Some(stall))
            .timeout_recv_response(Some(stall))
            .timeout_send_body(Some(transfer))
            .timeout_recv_body(Some(transfer))
            .tls_config(tls)
            .user_agent(concat!("tuna-clouddrive/", env!("CARGO_PKG_VERSION")));
        if url.scheme() == "http" {
            // A proxy from the environment would see the credential. With https
            // it sees only the server's name.
            config = config.proxy(None);
        }
        Ok(Self {
            agent: ureq::Agent::new_with_config(config.build()),
            authorization,
            origin: url.origin().ascii_serialization(),
            collection: components(url.path()),
            metadata_silence: METADATA_SILENCE,
            metadata_cap: METADATA_CAP,
        })
    }

    /// The address of an item; that of a folder ends in a slash.
    fn address(&self, path: &str, folder: bool) -> Result<String, EngineError> {
        let mut address = format!("{}{}", self.origin, encode(&self.collection));
        for name in path.split('/').filter(|_| !path.is_empty()) {
            // Encoding does not disarm these.
            if matches!(name, "" | "." | "..") {
                return Err(other("not a path below the collection"));
            }
            address.push('/');
            address.extend(utf8_percent_encode(name, COMPONENT));
        }
        if folder {
            address.push('/');
        }
        Ok(address)
    }

    fn send(
        &self,
        method: &str,
        address: &str,
        headers: &[(&str, &str)],
        body: impl AsSendBody,
    ) -> Result<Response<Body>, EngineError> {
        self.send_until(None, method, address, headers, body)
    }

    /// Like [`send`](Self::send), but with the answer read by `deadline`.
    fn send_until(
        &self,
        deadline: Option<Instant>,
        method: &str,
        address: &str,
        headers: &[(&str, &str)],
        body: impl AsSendBody,
    ) -> Result<Response<Body>, EngineError> {
        let sent = self.run(deadline, None, method, address, headers, body);
        sent.map_err(failure)
    }

    fn run(
        &self,
        deadline: Option<Instant>,
        silence: Option<Duration>,
        method: &str,
        address: &str,
        headers: &[(&str, &str)],
        body: impl AsSendBody,
    ) -> Result<Response<Body>, ureq::Error> {
        let mut request = Request::builder()
            .method(method)
            .uri(address)
            .header(header::AUTHORIZATION, self.authorization.clone());
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let mut request = request.body(body)?;
        if let Some(deadline) = deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            request = self
                .agent
                .configure_request(request)
                .timeout_global(Some(left))
                .build();
        }
        if let Some(silence) = silence {
            request = self
                .agent
                .configure_request(request)
                .timeout_per_read(Some(silence))
                .build();
        }
        self.agent.run(request)
    }

    fn run_twice(
        &self,
        deadline: Instant,
        method: &str,
        address: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Result<Response<Body>, ureq::Error> {
        let silence = Some(self.metadata_silence);
        match self.run(Some(deadline), silence, method, address, headers, body) {
            Err(error) if worth_repeating(&error) => {
                self.run(Some(deadline), silence, method, address, headers, body)
            }
            result => result,
        }
    }

    fn propfind(
        &self,
        path: &str,
        folder: bool,
        depth: &str,
    ) -> Result<Vec<Resource>, EngineError> {
        self.propfind_at(&self.address(path, folder)?, depth, PROPFIND, None)
    }

    /// `address` must be made of the account's own and checked parts, never of
    /// an `href`: the credential goes there.
    fn propfind_at(
        &self,
        address: &str,
        depth: &str,
        asked: &str,
        deadline: Option<Instant>,
    ) -> Result<Vec<Resource>, EngineError> {
        let headers = [
            ("Depth", depth),
            ("Content-Type", "application/xml; charset=utf-8"),
        ];
        let deadline = deadline.unwrap_or_else(|| Instant::now() + self.metadata_cap);
        let response = self
            .run_twice(deadline, "PROPFIND", address, &headers, asked)
            .map_err(failure)?;
        match response.status().as_u16() {
            207 => {}
            404 => return Err(EngineError::NotFound),
            _ => return Err(refusal("PROPFIND", &response)),
        }
        self.listing(response)
    }

    /// The content of a `207 Multi-Status` answer.
    fn listing(&self, response: Response<Body>) -> Result<Vec<Resource>, EngineError> {
        resources(&self.text(response)?, &self.host()?)
    }

    /// The body of an answer that lists something.
    fn text(&self, response: Response<Body>) -> Result<String, EngineError> {
        let mut body = Vec::new();
        let mut reader = response.into_body().into_reader().take(MAX_LISTING + 1);
        reader
            .read_to_end(&mut body)
            .map_err(|error| failure(error.into()))?;
        if body.len() as u64 > MAX_LISTING {
            return Err(other("the server's listing is too large"));
        }
        String::from_utf8(body).map_err(|_| other("the listing is not UTF-8"))
    }

    fn host(&self) -> Result<String, EngineError> {
        let origin = Url::parse(&self.origin).map_err(|error| other(error.to_string()))?;
        Ok(origin.host_str().unwrap_or_default().to_owned())
    }

    /// The decoded path of an item on the server.
    fn full_path(&self, path: &str) -> Vec<Vec<u8>> {
        let below = path.split('/').filter(|name| !name.is_empty());
        let below = below.map(|name| name.as_bytes().to_vec());
        self.collection.iter().cloned().chain(below).collect()
    }

    /// What the server has at `path`, a file or a folder.
    fn resource(&self, path: &str, folder: bool) -> Result<Resource, EngineError> {
        let mut found = self.propfind(path, folder, "0")?;
        match found.pop() {
            Some(item) if found.is_empty() && item.path == self.full_path(path) => Ok(item),
            _ => Err(other("the server described another item")),
        }
    }

    fn file(&self, path: &str) -> Result<Resource, EngineError> {
        let item = self.resource(path, false)?;
        if item.folder {
            return Err(EngineError::NotFound);
        }
        Ok(item)
    }

    /// The DAV entry point and the user's id, if this account is a user's
    /// files on Nextcloud. The user id is in the address, or the server tells
    /// it. It is not the name used to sign in, which can differ.
    fn dav_user(&self) -> Result<Option<DavUser>, EngineError> {
        let Some(entry) = self.collection.iter().position(|n| n == b"remote.php") else {
            return Ok(None);
        };
        let mut path = self.collection[..=entry].to_vec();
        path.push(b"dav".to_vec());
        let below: Vec<&[u8]> = self.collection[entry + 1..]
            .iter()
            .map(Vec::as_slice)
            .collect();
        let user = match below[..] {
            [b"dav", b"files", user, ..] => user.to_vec(),
            // What GNOME Online Accounts gives every Nextcloud account.
            [b"webdav", ..] => match self.signed_in_user(&path, None)? {
                Some(user) => user,
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        Ok(Some((path, user)))
    }

    /// The path of the collection with the versions of a file, if this account is
    /// a user's files on Nextcloud.
    fn versions_collection(&self, file_id: &str) -> Result<Option<Vec<Vec<u8>>>, EngineError> {
        let Some((mut path, user)) = self.dav_user()? else {
            return Ok(None);
        };
        path.extend([b"versions".to_vec(), user, b"versions".to_vec()]);
        path.push(file_id.into());
        Ok(Some(path))
    }

    /// The id of the user on Nextcloud, whose DAV entry point is at `entry`.
    /// `None` if there is nothing at `entry`.
    fn signed_in_user(
        &self,
        entry: &[Vec<u8>],
        deadline: Option<Instant>,
    ) -> Result<Option<Vec<u8>>, EngineError> {
        let address = format!("{}{}/", self.origin, encode(entry));
        let found = match self.propfind_at(&address, "0", PROPFIND_PRINCIPAL, deadline) {
            Err(EngineError::NotFound) => return Ok(None),
            found => found?,
        };
        let href = match found.as_slice() {
            [root] if root.path == entry => root.principal.as_deref(),
            _ => return Err(other("the server described another item")),
        };
        let host = self.host()?;
        let user = href.and_then(|href| principal_user(href, &host, entry));
        user.map(Some)
            .ok_or_else(|| other("the server gives no usable user id"))
    }

    /// Everything in a versions collection, which can include the current
    /// version.
    fn listed_versions(&self, collection: &[Vec<u8>]) -> Result<Vec<Version>, EngineError> {
        let address = format!("{}{}/", self.origin, encode(collection));
        let mut itself = false;
        let mut versions = Vec::new();
        for resource in self.propfind_at(&address, "1", PROPFIND, None)? {
            match resource.path.strip_prefix(collection) {
                Some([]) if resource.folder => itself = true,
                Some([id]) if !resource.folder => versions.push(resource.version(id)?),
                _ => return Err(other("the list of versions has something else")),
            }
        }
        if !itself {
            return Err(other("the list of versions does not have its collection"));
        }
        Ok(versions)
    }

    /// Where Nextcloud searches this collection, if it is a user's files or a
    /// folder in them.
    fn search_root(&self, deadline: Instant) -> Result<Option<SearchRoot<'_>>, EngineError> {
        let Some(at) = self.collection.iter().position(|n| n == b"remote.php") else {
            return Ok(None);
        };
        let mut entry = self.collection[..=at].to_vec();
        entry.push(b"dav".to_vec());
        let found = match &self.collection[at + 1..] {
            [dav, files, user, below @ ..] if dav == b"dav" && files == b"files" => {
                Some((user.clone(), below))
            }
            [webdav, below @ ..] if webdav == b"webdav" => self
                .signed_in_user(&entry, Some(deadline))?
                .map(|user| (user, below)),
            _ => None,
        };
        Ok(found.map(|(user, below)| (entry, user, below)))
    }

    /// The files below the collection that Nextcloud finds for a `SEARCH`, with
    /// their paths relative to it. `request` makes the body for a scope. Empty
    /// once no longer `wanted`; [`EngineError::Unsupported`] for other servers.
    fn search_files(
        &self,
        deadline: Instant,
        wanted: &dyn Fn() -> bool,
        request: impl FnOnce(&str) -> String,
    ) -> Result<Vec<(String, Resource)>, EngineError> {
        let Some((mut root, user, below)) = self.search_root(deadline)? else {
            return Err(EngineError::Unsupported);
        };
        let address = format!("{}{}/", self.origin, encode(&root));
        // A relative scope is a path as it is: Nextcloud does not decode it.
        let mut scope = String::new();
        for name in [&b"files"[..], &user]
            .into_iter()
            .chain(below.iter().map(Vec::as_slice))
        {
            let name = std::str::from_utf8(name).map_err(|_| EngineError::Unsupported)?;
            scope.push('/');
            scope.push_str(name);
        }
        let scope = xml_text(&scope).ok_or(EngineError::Unsupported)?;
        // The user id may have been asked for since the last look.
        if !wanted() {
            return Ok(Vec::new());
        }
        let request = request(&scope);
        let headers = [("Content-Type", "text/xml; charset=utf-8")];
        let response = self.send_until(
            Some(deadline),
            "SEARCH",
            &address,
            &headers,
            request.as_str(),
        )?;
        match response.status().as_u16() {
            207 => {}
            404 | 405 | 501 => return Err(EngineError::Unsupported),
            _ => return Err(refusal("SEARCH", &response)),
        }
        // Results are below the user's files, not at the collection's address.
        root.extend([b"files".to_vec(), user]);
        root.extend_from_slice(below);
        let below_root = |resource: Resource| {
            let names = resource.path.strip_prefix(root.as_slice())?;
            let names: Vec<&str> = names
                .iter()
                .map(|name| std::str::from_utf8(name).ok())
                .collect::<Option<_>>()?;
            let unsafe_name = |name: &&str| matches!(*name, "." | "..") || name.contains('/');
            if resource.folder || names.is_empty() || names.iter().any(unsafe_name) {
                return None;
            }
            Some((names.join("/"), resource))
        };
        let resources = self.listing(response)?;
        Ok(resources.into_iter().filter_map(below_root).collect())
    }

    /// The earlier versions of a file, or `None` if it has no history.
    /// Current servers list the current version too, which only its time
    /// tells apart.
    fn history(&self, path: &str) -> Result<Option<History>, EngineError> {
        // Also without a history: the file must exist.
        let file = self.file(path)?;
        let Some(id) = file.numeric_file_id() else {
            return Ok(None);
        };
        let Some(collection) = self.versions_collection(id)? else {
            return Ok(None);
        };
        let versions = match self.listed_versions(&collection) {
            // The server has no versions app, or the file is gone.
            Err(EngineError::NotFound) => None,
            versions => Some(versions?),
        };
        // If the file changed meanwhile, the version that was current could pass
        // for an earlier one.
        let now = self.file(path)?;
        if (&now.file_id, &now.etag, &now.modified) != (&file.file_id, &file.etag, &file.modified) {
            return Err(EngineError::RevisionMismatch);
        }
        let Some(mut versions) = versions else {
            return Ok(None);
        };
        let current = now
            .modified()
            .ok_or_else(|| other("the server gives no valid time for a file"))?;
        versions.retain(|version| version.modified != current);
        Ok(Some(History {
            file: now,
            collection,
            versions,
        }))
    }

    /// Nextcloud's OCS Share API, asked with one `GET` (ADR 0020). Other
    /// servers have no sharing. With `reshares`, so that shares which others
    /// made of the file are listed too.
    fn share_list<T>(
        &self,
        path: &str,
        parse: fn(Node) -> Result<T, EngineError>,
    ) -> Result<Option<Vec<T>>, EngineError> {
        if path.is_empty() {
            return Err(EngineError::NotFound);
        }
        // Refuses a path that leaves the collection.
        self.address(path, false)?;
        let Some(entry) = self.collection.iter().position(|n| n == b"remote.php") else {
            return Ok(None);
        };
        // The API takes the path below the user's files.
        let below = match &self.collection[entry + 1..] {
            [dav, files, _, below @ ..] if dav == b"dav" && files == b"files" => below,
            [webdav, below @ ..] if webdav == b"webdav" => below,
            _ => return Ok(None),
        };
        let mut file = below.to_vec();
        file.extend(path.split('/').map(|name| name.as_bytes().to_vec()));
        let address = format!(
            "{}{}/ocs/v2.php/apps/files_sharing/api/v1/shares?path={}&reshares=true",
            self.origin,
            encode(&self.collection[..entry]),
            encode(&file),
        );
        let headers = [("OCS-APIRequest", "true")];
        let response = self.send("GET", &address, &headers, ())?;
        let status = response.status().as_u16();
        if !matches!(status, 200 | 404) {
            return Err(refusal("GET", &response));
        }
        let body = self.text(response)?;
        // Refuses a DTD, and with it any entity expansion.
        let document = Document::parse(&body).ok();
        let answer = document.as_ref().and_then(ocs);
        match (status, answer) {
            (200, Some(("200", data))) => data
                .children()
                .filter(Node::is_element)
                .map(parse)
                .collect::<Result<_, _>>()
                .map(Some),
            // The API's own answer for a path that does not exist. Without
            // the app, or without Nextcloud, the address itself is unknown.
            (404, Some(("404", _))) => Err(EngineError::NotFound),
            (404, _) => Ok(None),
            _ => Err(other("the server's list of shares is malformed")),
        }
    }

    /// The account's address up to `remote.php`, where the server has its web
    /// pages. `None` without it.
    fn web_address(&self) -> Option<String> {
        let entry = self.collection.iter().position(|n| n == b"remote.php")?;
        let base = encode(&self.collection[..entry]);
        Some(format!("{}{base}", self.origin))
    }

    /// Where the server has its sharing API, for the same forms of address as
    /// for listing the shares of a file.
    fn sharing_api(&self) -> Option<String> {
        let entry = self.collection.iter().position(|n| n == b"remote.php")?;
        match &self.collection[entry + 1..] {
            [dav, files, _, ..] if dav == b"dav" && files == b"files" => {}
            [webdav, ..] if webdav == b"webdav" => {}
            _ => return None,
        }
        Some(format!(
            "{}{}/ocs/v2.php/apps/files_sharing/api/v1",
            self.origin,
            encode(&self.collection[..entry]),
        ))
    }

    /// The path of a file below the account's files, as the sharing API takes
    /// it.
    fn shared_path(&self, path: &str) -> Option<String> {
        // Refuses a path that leaves the collection.
        self.address(path, false)
            .ok()
            .filter(|_| !path.is_empty())?;
        let entry = self.collection.iter().position(|n| n == b"remote.php")?;
        let below = match &self.collection[entry + 1..] {
            [dav, files, _, below @ ..] if dav == b"dav" && files == b"files" => below,
            [webdav, below @ ..] if webdav == b"webdav" => below,
            _ => return None,
        };
        let below = below.iter().map(|name| std::str::from_utf8(name).ok());
        let names = below.chain(path.split('/').map(Some));
        Some(names.collect::<Option<Vec<_>>>()?.join("/"))
    }

    /// One `POST`, `PUT` or `DELETE` of the sharing API, with no field but
    /// those of `change`: in particular no expiry, password or attributes.
    fn send_share(&self, change: ShareChange) -> Sent<Made> {
        let permissions = |access| match access {
            Access::View => "1",
            Access::Edit => "3",
        };
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        // Nothing is sent for what cannot be put into a request.
        let Some(api) = self.sharing_api() else {
            return Sent::NeverLeft;
        };
        let (method, address) = match change {
            ShareChange::Add {
                path,
                kind,
                recipient,
                access,
            } => {
                let kind = match kind {
                    ShareKind::Person => "0",
                    ShareKind::Group => "1",
                    ShareKind::PublicLink => "3",
                    ShareKind::Other => return Sent::NeverLeft,
                };
                let Some(path) = self.shared_path(path) else {
                    return Sent::NeverLeft;
                };
                form.append_pair("path", &path)
                    .append_pair("shareType", kind);
                if let Some(recipient) = recipient {
                    form.append_pair("shareWith", recipient);
                }
                form.append_pair("permissions", permissions(access));
                ("POST", format!("{api}/shares"))
            }
            ShareChange::Change { id, access } if is_digits(id) => {
                form.append_pair("permissions", permissions(access));
                ("PUT", format!("{api}/shares/{id}"))
            }
            ShareChange::Remove { id } if is_digits(id) => ("DELETE", format!("{api}/shares/{id}")),
            _ => return Sent::NeverLeft,
        };
        let body = form.finish();
        let mut headers = vec![("OCS-APIRequest", "true")];
        let response = if body.is_empty() {
            self.run(None, None, method, &address, &headers, ())
        } else {
            headers.push(("Content-Type", "application/x-www-form-urlencoded"));
            self.run(None, None, method, &address, &headers, body.as_str())
        };
        let response = match response {
            Ok(response) => response,
            Err(error) if never_left(&error) => return Sent::NeverLeft,
            Err(_) => return Sent::Unclear,
        };
        let status = response.status().as_u16();
        // What cannot be read has no code, which only the status 429 survives.
        let body = self.text(response).unwrap_or_default();
        let document = Document::parse(&body).ok();
        let answer = document.as_ref().and_then(ocs);
        match ending(status, answer.map(|(code, _)| code)) {
            Sent::NeverLeft => Sent::NeverLeft,
            Sent::Refused => Sent::Refused,
            Sent::Unclear => Sent::Unclear,
            Sent::Accepted(()) => {
                let text = |name| {
                    let (_, data) = answer?;
                    field(data, name)?.text().map(str::to_owned)
                };
                Sent::Accepted(Made {
                    id: text("id"),
                    token: text("token"),
                })
            }
        }
    }

    /// The ids of all the account's shares, asked with one `GET` without a
    /// path (ADR 0020).
    fn every_share_id(&self) -> Result<Option<Vec<String>>, EngineError> {
        let Some(api) = self.sharing_api() else {
            return Ok(None);
        };
        let headers = [("OCS-APIRequest", "true")];
        let response = self.send("GET", &format!("{api}/shares"), &headers, ())?;
        match response.status().as_u16() {
            200 => {}
            // Without the sharing app, or without Nextcloud.
            404 => return Ok(None),
            _ => return Err(refusal("GET", &response)),
        }
        let body = self.text(response)?;
        // Refuses a DTD, and with it any entity expansion.
        let document = Document::parse(&body).ok();
        let malformed = || other("the server's list of shares is malformed");
        let Some(("200", data)) = document.as_ref().and_then(ocs) else {
            return Err(malformed());
        };
        let id = |element: Node| {
            let id = field(element, "id").and_then(|id| id.text());
            let id = id.filter(|_| element.has_tag_name("element"));
            id.map(str::to_owned).ok_or_else(malformed)
        };
        let shares = data.children().filter(Node::is_element);
        shares.map(id).collect::<Result<_, _>>().map(Some)
    }

    /// One share, asked with one `GET` by its id (ADR 0020).
    fn one_share(&self, id: &str) -> Result<ShareById, EngineError> {
        // It goes into the address.
        if !is_digits(id) {
            return Err(other("a share id is not a number"));
        }
        let Some(api) = self.sharing_api() else {
            return Err(EngineError::Unsupported);
        };
        let headers = [("OCS-APIRequest", "true")];
        let response = self.send("GET", &format!("{api}/shares/{id}"), &headers, ())?;
        let status = response.status().as_u16();
        if !matches!(status, 200 | 404) {
            return Err(refusal("GET", &response));
        }
        let body = self.text(response)?;
        // Refuses a DTD, and with it any entity expansion.
        let document = Document::parse(&body).ok();
        match (status, document.as_ref().and_then(ocs)) {
            (200, Some(("200", data))) => share_state(data, id).map(ShareById::Present),
            // The API's own "share does not exist". Its message is in the
            // user's language. An unknown address has another code or none.
            (404, Some(("404", _))) => Ok(ShareById::Gone),
            _ => Err(other("the server does not say what became of a share")),
        }
    }

    /// Nextcloud's sharee search, asked with one `GET` for people and groups
    /// of this server only, and never a global lookup (ADR 0020).
    fn sharees(&self, query: &str) -> Result<Option<Vec<Recipient>>, EngineError> {
        let Some(api) = self.sharing_api() else {
            return Ok(None);
        };
        let address = format!(
            "{api}/sharees?search={}&itemType=file\
             &shareType%5B%5D=0&shareType%5B%5D=1&lookup=false&perPage=20",
            utf8_percent_encode(query, COMPONENT),
        );
        let headers = [("OCS-APIRequest", "true")];
        let response = self.send("GET", &address, &headers, ())?;
        match response.status().as_u16() {
            200 => {}
            // Without the sharing app, or without Nextcloud.
            404 => return Ok(None),
            _ => return Err(refusal("GET", &response)),
        }
        let body = self.text(response)?;
        // Refuses a DTD, and with it any entity expansion.
        let document = Document::parse(&body).ok();
        match document.as_ref().and_then(ocs) {
            Some(("200", data)) => recipients(data).map(Some),
            _ => Err(other("the server's search for recipients is malformed")),
        }
    }

    /// Creates the folders above `path` that do not exist. Never the collection
    /// itself: if that is gone, the account is.
    fn create_parents(&self, path: &str) -> Result<(), EngineError> {
        let mut missing = Vec::new();
        let mut below = path;
        while let Some((folder, _)) = below.rsplit_once('/') {
            match self.resource(folder, true) {
                Ok(item) if item.folder => break,
                Ok(_) => return Err(other("the server has a file in place of a folder")),
                Err(EngineError::NotFound) => missing.push(folder),
                Err(error) => return Err(error),
            }
            below = folder;
        }
        for folder in missing.into_iter().rev() {
            let response = self.send("MKCOL", &self.address(folder, true)?, &[], ())?;
            // 405: another device created it meanwhile.
            if !matches!(response.status().as_u16(), 201 | 405) {
                return Err(refusal("MKCOL", &response));
            }
        }
        Ok(())
    }
}

impl Engine for WebDav {
    fn list(&self, folder: &str) -> Result<Vec<RemoteItem>, EngineError> {
        let own_path = self.full_path(folder);
        let mut itself = None;
        let mut items = Vec::new();
        for resource in self.propfind(folder, true, "1")? {
            if resource.path == own_path {
                itself = Some(resource.folder);
                continue;
            }
            let name = match resource.path.strip_prefix(own_path.as_slice()) {
                Some([name]) => name.clone(),
                _ => return Err(other("the listing has an item of another folder")),
            };
            let name = String::from_utf8(name).map_err(|_| other("a name is not UTF-8"))?;
            let kind = match resource.folder {
                true => ItemKind::Folder,
                false => ItemKind::File(resource.revision()?),
            };
            let (size, modified) = match kind {
                ItemKind::File(_) => (resource.size(), resource.modified()),
                _ => (None, None),
            };
            items.push(RemoteItem {
                name,
                kind,
                size,
                modified,
            });
        }
        match itself {
            Some(true) => Ok(items),
            Some(false) => Err(EngineError::NotFound),
            None => Err(other("the listing does not have the folder itself")),
        }
    }

    fn revision(&self, path: &str) -> Result<Revision, EngineError> {
        self.file(path)?.revision()
    }

    fn fetch(&self, path: &str, into: &mut dyn Write) -> Result<Revision, EngineError> {
        let response = self.send("GET", &self.address(path, false)?, &[], ())?;
        let revision = match response.status().as_u16() {
            200 if is_complete_and_plain(response.headers()) => header_revision(response.headers()),
            404 => return Err(EngineError::NotFound),
            _ => None,
        };
        let Some(revision) = revision else {
            let error = match response.status().as_u16() {
                200 => other("GET: no strong ETag, no length, or an encoded body"),
                _ => refusal("GET", &response),
            };
            if !matches!(error, EngineError::Offline) {
                // Servers answer a GET of a folder in many ways.
                self.file(path)?;
            }
            return Err(error);
        };
        let mut content = response.into_body().into_reader();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            // `ureq` fails if the content ends before the announced length.
            match content.read(&mut buffer) {
                Ok(0) => return Ok(revision),
                Ok(count) => into
                    .write_all(&buffer[..count])
                    .map_err(EngineError::Local)?,
                Err(error) => return Err(failure(error.into())),
            }
        }
    }

    fn upload(
        &self,
        path: &str,
        content: &mut dyn Read,
        size: u64,
        replaces: Option<&Revision>,
    ) -> Result<Revision, EngineError> {
        let address = self.address(path, false)?;
        let condition = match replaces {
            // `*` would match any version.
            Some(revision) if strong(revision.as_str()).is_none() => {
                return Err(other("the revision to replace is not a strong ETag"))
            }
            Some(revision) => ("If-Match", revision.as_str()),
            None => {
                // Not after a refused PUT: the content can be read only once.
                self.create_parents(path)?;
                ("If-None-Match", "*")
            }
        };
        let length = size.to_string();
        let mut headers = vec![condition, ("Content-Length", length.as_str())];
        if size > 0 {
            // Lets the server refuse a file, for example as too large, before
            // it is sent. If it closed the connection instead, that would look
            // like being offline. `ureq` waits a second and then sends anyway.
            headers.push(("Expect", "100-continue"));
        }
        let mut source = Source {
            content: Exactly::new(content, size),
            failed: None,
        };
        let result = self.send(
            "PUT",
            &address,
            &headers,
            SendBody::from_reader(&mut source),
        );
        if let Some(error) = source.failed {
            return Err(EngineError::Local(error));
        }
        let response = result?;
        match response.status().as_u16() {
            200 | 201 | 204 if source.content.left() > 0 => {
                Err(other("PUT: accepted before the content was sent"))
            }
            // Without an ETag the new version is not asked for: that could be
            // another writer's by now, and a later upload would replace it.
            200 | 201 | 204 => header_revision(response.headers())
                .ok_or_else(|| other("PUT: no strong ETag in the answer")),
            412 => Err(EngineError::RevisionMismatch),
            // The replaced file is gone. For a new one its folder is.
            404 if replaces.is_some() => Err(EngineError::RevisionMismatch),
            _ => Err(refusal("PUT", &response)),
        }
    }

    fn web_url(&self, path: &str) -> Result<Option<String>, EngineError> {
        // Also for a server that has no web pages: the file must exist.
        let file = self.file(path)?;
        let (Some(id), Some(address)) = (file.numeric_file_id(), self.web_address()) else {
            return Ok(None);
        };
        Ok(Some(format!("{address}/index.php/f/{id}")))
    }

    fn share_by_id(&self, id: &str) -> Result<ShareById, EngineError> {
        self.one_share(id)
    }

    fn public_link(&self, token: &str) -> Option<String> {
        let usable = (1..=32).contains(&token.len())
            && token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
        let address = self.web_address().filter(|_| usable)?;
        Some(format!("{address}/index.php/s/{token}"))
    }

    /// Nextcloud has a DAV collection with the versions of each file (ADR
    /// 0020). Other servers have no history.
    fn versions(&self, path: &str) -> Result<Option<Vec<Version>>, EngineError> {
        Ok(self.history(path)?.map(|history| history.versions))
    }

    fn shares(&self, path: &str) -> Result<Option<Vec<Share>>, EngineError> {
        self.share_list(path, share)
    }

    fn listed_shares(&self, path: &str) -> Result<Option<Vec<ListedShare>>, EngineError> {
        self.share_list(path, listed_share)
    }

    fn server_host(&self) -> Option<String> {
        let (_, host) = self.origin.split_once("://")?;
        Some(host.to_owned())
    }

    fn share_details(&self, path: &str) -> Result<Option<Vec<ShareDetails>>, EngineError> {
        self.share_list(path, share_details)
    }

    fn account_share_ids(&self) -> Result<Option<Vec<String>>, EngineError> {
        self.every_share_id()
    }

    fn change_share(&self, change: ShareChange) -> Sent<Made> {
        self.send_share(change)
    }

    fn file_id(&self, path: &str) -> Result<Option<String>, EngineError> {
        Ok(self.file(path)?.numeric_file_id().map(str::to_owned))
    }

    fn user_id(&self) -> Result<Option<String>, EngineError> {
        let Some((_, user)) = self.dav_user()? else {
            return Ok(None);
        };
        String::from_utf8(user)
            .map(Some)
            .map_err(|_| other("the user id is not UTF-8"))
    }

    fn find_recipients(&self, query: &str) -> Result<Option<Vec<Recipient>>, EngineError> {
        self.sharees(query)
    }

    /// Nextcloud restores a version that is moved into `restore/target`. The
    /// MOVE cannot be conditional on the file, so a change between the check of
    /// its ETag and the MOVE is not noticed. The server keeps the content it
    /// replaces as a version (ADR 0020).
    fn restore(
        &self,
        path: &str,
        id: &str,
        expected: &Revision,
    ) -> Result<Option<()>, EngineError> {
        // It must be one component of an address.
        if matches!(id, "" | "." | "..") || id.contains('/') {
            return Err(EngineError::NotFound);
        }
        let Some(history) = self.history(path)? else {
            return Ok(None);
        };
        if !history.versions.iter().any(|version| version.id == id) {
            return Err(EngineError::NotFound);
        }
        // Looked up just now.
        if history.file.revision()? != *expected {
            return Err(EngineError::RevisionMismatch);
        }
        let mut source = history.collection.clone();
        source.push(id.into());
        // From `versions/<file id>` of the user to `restore/target`.
        let mut target = history.collection;
        target.truncate(target.len() - 2);
        target.extend([b"restore".to_vec(), b"target".to_vec()]);
        let address = |path: &[Vec<u8>]| format!("{}{}", self.origin, encode(path));
        let destination = address(&target);
        let headers = [("Destination", destination.as_str())];
        let response = self.send("MOVE", &address(&source), &headers, ())?;
        match response.status().as_u16() {
            201 | 204 => {}
            // Only the file's own absence means that it is gone.
            404 => {
                self.file(path)?;
                return Err(refusal("MOVE", &response));
            }
            _ => return Err(refusal("MOVE", &response)),
        }
        // The server ignores a failed rollback and may still answer so.
        if self.file(path)?.etag == history.file.etag {
            return Err(other("MOVE: the file did not change"));
        }
        Ok(Some(()))
    }

    /// Nextcloud's WebDAV `SEARCH`. Other servers are not searched.
    fn search(
        &self,
        query: &str,
        limit: usize,
        wanted: &dyn Fn() -> bool,
    ) -> Result<Vec<SearchHit>, EngineError> {
        let deadline = Instant::now() + SEARCH_TIMEOUT;
        let words = query.split_whitespace();
        let patterns: Option<Vec<String>> = words.map(|word| xml_text(&containing(word))).collect();
        // No name that can be listed has a character that XML cannot hold, and
        // without a word every file would match.
        let Some(patterns) = patterns.filter(|patterns| !patterns.is_empty()) else {
            return Ok(Vec::new());
        };
        let request = |scope: &str| search_request(scope, &patterns, limit);
        let found = self.search_files(deadline, wanted, request)?;
        let hit = |(path, _): (String, Resource)| {
            let name = path.rsplit('/').next()?.to_owned();
            Some(SearchHit { name, path })
        };
        Ok(found.into_iter().filter_map(hit).take(limit).collect())
    }

    /// Also by Nextcloud's `SEARCH`. A file without a valid time is left out.
    fn recent(
        &self,
        limit: usize,
        wanted: &dyn Fn() -> bool,
    ) -> Result<Vec<RecentFile>, EngineError> {
        let deadline = Instant::now() + SEARCH_TIMEOUT;
        let request = |scope: &str| recent_request(scope, limit);
        let found = self.search_files(deadline, wanted, request)?;
        let file = |(path, resource): (String, Resource)| {
            let modified = resource.modified()?;
            Some(RecentFile { path, modified })
        };
        // All of them: the server's order is not relied on.
        Ok(found.into_iter().filter_map(file).collect())
    }

    fn delete(&self, path: &str, replaces: &Revision) -> Result<(), EngineError> {
        if strong(replaces.as_str()).is_none() {
            return Err(other("the revision to delete is not a strong ETag"));
        }
        // A DELETE of a folder would take everything in it.
        self.file(path)?;
        let headers = [("If-Match", replaces.as_str())];
        let response = self.send("DELETE", &self.address(path, false)?, &headers, ())?;
        match response.status().as_u16() {
            200 | 204 => Ok(()),
            404 => Err(EngineError::NotFound),
            412 => Err(EngineError::RevisionMismatch),
            _ => Err(refusal("DELETE", &response)),
        }
    }
}

/// The other tests are in `tests/webdav.rs`; these need short timeouts or a
/// private function.
#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener};
    use std::sync::mpsc;

    use super::*;

    const LONG: Duration = Duration::from_secs(60);
    const SHORT: Duration = Duration::from_millis(300);

    /// Runs `call` on an engine whose server sends `answer` and then a byte
    /// each `pause`, and reads nothing after the first part of the request.
    /// Fails if the call does not end long before [`LONG`].
    fn against_a_slow_server(
        answer: &'static str,
        pause: Duration,
        timeouts: (Duration, Duration),
        call: impl FnOnce(&WebDav) -> Result<(), EngineError> + Send + 'static,
    ) -> Result<(), EngineError> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://{}/dav", listener.local_addr().unwrap());
        // Ends with the test process, or when the client hangs up.
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(answer.as_bytes());
            loop {
                std::thread::sleep(pause);
                if stream.write_all(b"x").is_err() {
                    return;
                }
            }
        });
        let (done, result) = mpsc::channel();
        std::thread::spawn(move || {
            let engine = WebDav::with_timeouts(&url, "alice", "secret", timeouts).unwrap();
            let _ = done.send(call(&engine));
        });
        result
            .recv_timeout(LONG / 4)
            .expect("the call is given up in time")
    }

    #[test]
    fn an_http_date_is_read_as_unix_time() {
        for (date, expected) in [
            ("Thu, 01 Jan 1970 00:00:00 GMT", 0),
            ("Wed, 31 Dec 1969 23:59:59 GMT", -1),
            ("Sun, 06 Nov 1994 08:49:37 GMT", 784_111_777),
            ("Tue, 29 Feb 2000 12:00:00 GMT", 951_825_600),
            ("Thu, 29 Feb 2024 23:59:59 GMT", 1_709_251_199),
            ("Fri, 01 Mar 2024 00:00:00 GMT", 1_709_251_200),
            ("Mon, 01 Mar 2100 00:00:00 GMT", 4_107_542_400),
            ("Fri, 31 Dec 9999 23:59:59 GMT", 253_402_300_799),
            ("Sat, 01 Jan 0000 00:00:00 GMT", -62_167_219_200),
        ] {
            assert_eq!(unix_time(date), Some(expected), "{date}");
        }
    }

    #[test]
    fn a_malformed_http_date_is_refused() {
        for date in [
            "",
            "garbage",
            ", GMT",
            "784111777",
            "Sun, 00 Nov 1994 08:49:37 GMT",
            "Thu, 31 Nov 1994 08:49:37 GMT",
            "Wed, 29 Feb 2023 00:00:00 GMT",
            "Mon, 29 Feb 2100 00:00:00 GMT",
            "Sun, 06 Nox 1994 08:49:37 GMT",
            "Sun, 06 nov 1994 08:49:37 GMT",
            // It was a Sunday.
            "Mon, 06 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 06 Nov 1994 08:60:00 GMT",
            "Sun, 06 Nov 1994 08:49:60 GMT",
            "Sun, 06 Nov 1994 08:49 GMT",
            "Sun, 06 Nov 1994 08:49:37:00 GMT",
            "Sun, 06 Nov 1994 08:49:37 UTC",
            "Sun, 06 Nov 1994 08:49:37 +0100",
            "Sun, 06 Nov 1994 08:49:37",
            "Sun, 6 Nov 1994 08:49:37 GMT",
            "Sun, +6 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 94 08:49:37 GMT",
            "Sun, 06 Nov 99999999999999999999 08:49:37 GMT",
            "Sun,  06 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 08:49:37 x GMT",
            "Sun, ٠٦ Nov 1994 08:49:37 GMT",
            // The two obsolete forms.
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
        ] {
            assert_eq!(unix_time(date), None, "{date}");
        }
    }

    const LISTING: &str = r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/dav/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;

    fn list_from_server_sending(
        answer: String,
        piece: usize,
        pause: Duration,
        (silence, cap): (Duration, Duration),
    ) -> (Result<usize, EngineError>, Duration) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://{}/dav", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            for part in answer.as_bytes().chunks(piece) {
                if stream.write_all(part).is_err() {
                    return;
                }
                std::thread::sleep(pause);
            }
            std::thread::sleep(LONG);
        });
        let mut engine = WebDav::new(&url, "alice", "secret").unwrap();
        engine.metadata_silence = silence;
        engine.metadata_cap = cap;
        let started = Instant::now();
        let listed = engine.list("").map(|items| items.len());
        (listed, started.elapsed())
    }

    fn multistatus(length: usize, body: &str) -> String {
        format!("HTTP/1.1 207 Multi-Status\r\nContent-Length: {length}\r\n\r\n{body}")
    }

    #[test]
    fn a_listing_that_keeps_streaming_is_not_cut_by_the_silence_limit() {
        let (listed, took) = list_from_server_sending(
            multistatus(LISTING.len(), LISTING),
            25,
            Duration::from_millis(100),
            (Duration::from_millis(400), Duration::from_secs(30)),
        );
        assert_eq!(listed.unwrap(), 0);
        assert!(took > Duration::from_millis(400));
    }

    #[test]
    fn a_server_that_goes_silent_is_given_up_after_the_silence_limit() {
        let (listed, took) = list_from_server_sending(
            multistatus(LISTING.len(), &LISTING[..40]),
            40,
            LONG,
            (Duration::from_millis(400), Duration::from_secs(30)),
        );
        assert!(matches!(listed, Err(EngineError::Offline)));
        assert!(took < Duration::from_secs(5));
    }

    #[test]
    fn a_trickling_listing_is_given_up_at_the_cap() {
        let (listed, took) = list_from_server_sending(
            multistatus(100_000, &"x".repeat(100_000)),
            1,
            Duration::from_millis(20),
            (Duration::from_millis(400), Duration::from_secs(1)),
        );
        assert!(matches!(listed, Err(EngineError::Offline)));
        assert!(took < Duration::from_secs(5));
    }

    #[test]
    fn a_listing_is_repeated_once_after_the_server_drops_the_connection() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://{}/dav", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut dropped, _) = listener.accept().unwrap();
            let _ = dropped.read(&mut [0; 4096]);
            drop(dropped);
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let head = format!(
                "HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\n\r\n",
                LISTING.len()
            );
            let _ = stream.write_all(format!("{head}{LISTING}").as_bytes());
        });
        let engine = WebDav::new(&url, "alice", "secret").unwrap();
        assert!(engine.list("").unwrap().is_empty());
    }

    #[test]
    fn a_webdav_server_that_stalls_is_given_up_as_offline() {
        const BODY: &str = "HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: 1000\r\n\r\nabc";
        let list = |engine: &WebDav| engine.list("").map(drop);
        let fetch = |engine: &WebDav| engine.fetch("a.txt", &mut Vec::new()).map(drop);
        let upload = |engine: &WebDav| {
            // More than the connection's buffers hold.
            let size = 64 * 1024 * 1024;
            let revision = Revision::new("\"v1\"");
            engine
                .upload("a.txt", &mut io::repeat(b'x'), size, Some(&revision))
                .map(drop)
        };
        // Then the content is sent, and nobody reads it.
        const GO_ON: &str = "HTTP/1.1 100 Continue\r\n\r\n";
        const HEADERS: &str = "HTTP/1.1 200 OK\r\nX-Long: ";
        let stall = (SHORT, LONG);
        let transfer = (LONG, SHORT);
        let often = SHORT / 10;
        let results = [
            ("no answer", against_a_slow_server("", LONG, stall, list)),
            (
                "half a body",
                against_a_slow_server(BODY, LONG, stall, fetch),
            ),
            (
                "an upload",
                against_a_slow_server(GO_ON, LONG, stall, upload),
            ),
            // Never silent, but these would take far too long.
            (
                "slow headers",
                against_a_slow_server(HEADERS, often, stall, list),
            ),
            (
                "a slow body",
                against_a_slow_server(BODY, often, transfer, fetch),
            ),
            (
                "a slow upload",
                against_a_slow_server(GO_ON, LONG, transfer, upload),
            ),
        ];
        for (case, result) in results {
            assert!(
                matches!(result, Err(EngineError::Offline)),
                "{case}: {result:?}"
            );
        }
    }
}
