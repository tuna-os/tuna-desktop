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
use std::time::Duration;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use percent_encoding::{
    percent_decode_str, percent_encode, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC,
};
use roxmltree::{Document, Node};
use ureq::http::{header, HeaderMap, HeaderValue, Request, Response};
use ureq::{AsSendBody, Body, SendBody};
use url::{Host, Url};

use crate::engine::{Engine, EngineError, ItemKind, RemoteItem, Revision, Version};
use crate::tree::Exactly;

/// For the name lookup, and again for the connection with its TLS handshake.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the server may be silent, or accept no data. This includes the
/// wait for its answer once an upload is sent, when it may still have to
/// store or scan the file.
const STALL_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// For one whole request or answer body, however steadily it moves. A file that
/// needs longer cannot be synced.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);
/// The largest answer to a listing. It is held in memory.
const MAX_LISTING: u64 = 64 * 1024 * 1024;

const DAV: &str = "DAV:";
const OWNCLOUD: &str = "http://owncloud.org/ns";
const PROPFIND: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:prop><d:resourcetype/><d:getetag/><oc:fileid/></d:prop></d:propfind>"#;

/// All but the characters that never need encoding (RFC 3986, 2.3).
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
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
}

/// Says nothing about the account: the name, address and password are private.
impl fmt::Debug for WebDav {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebDav").finish_non_exhaustive()
    }
}

/// One `response` of a listing.
struct Resource {
    /// The components of its path on the server, decoded.
    path: Vec<Vec<u8>>,
    folder: bool,
    etag: Option<String>,
    file_id: Option<String>,
}

impl Resource {
    fn revision(&self) -> Result<Revision, EngineError> {
        let etag = self.etag.as_deref().and_then(strong);
        etag.ok_or_else(|| other("the server gives no strong ETag for a file"))
    }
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

fn other(text: impl Into<String>) -> EngineError {
    EngineError::Other(text.into())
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
fn is_complete_and_plain(headers: &HeaderMap) -> bool {
    let delimited = headers.contains_key(header::CONTENT_LENGTH)
        || headers.contains_key(header::TRANSFER_ENCODING);
    let plain = headers
        .get(header::CONTENT_ENCODING)
        .is_none_or(|encoding| encoding == "identity");
    delimited && plain
}

/// A request that got no answer, or not all of it.
fn failure(error: ureq::Error) -> EngineError {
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
            let text = |space, name| Some(found(space, name)?.text()?.trim().to_owned());
            // Without it a folder would pass for a file.
            let kind = found(DAV, "resourcetype").ok_or_else(malformed)?;
            Ok(Resource {
                path,
                folder: child(kind, DAV, "collection").is_some(),
                etag: text(DAV, "getetag"),
                file_id: text(OWNCLOUD, "fileid"),
            })
        })
        .collect()
}

/// The decoded path of an `href`: an absolute path, or an absolute address on
/// `host`. The scheme and port may differ, as they do behind a reverse proxy:
/// no request is ever sent to an `href`. It is not parsed as a URL, which would
/// resolve `..`.
fn href_path(href: &str, host: &str) -> Option<Vec<Vec<u8>>> {
    if href.contains(['?', '#']) {
        return None;
    }
    if href.starts_with('/') && !href.starts_with("//") {
        return Some(components(href));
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
    same.then(|| components(path))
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
        let mut request = Request::builder()
            .method(method)
            .uri(address)
            .header(header::AUTHORIZATION, self.authorization.clone());
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(body).map_err(|error| failure(error.into()))?;
        self.agent.run(request).map_err(failure)
    }

    fn propfind(
        &self,
        path: &str,
        folder: bool,
        depth: &str,
    ) -> Result<Vec<Resource>, EngineError> {
        let headers = [
            ("Depth", depth),
            ("Content-Type", "application/xml; charset=utf-8"),
        ];
        let address = self.address(path, folder)?;
        let response = self.send("PROPFIND", &address, &headers, PROPFIND)?;
        match response.status().as_u16() {
            207 => {}
            404 => return Err(EngineError::NotFound),
            _ => return Err(refusal("PROPFIND", &response)),
        }
        let mut body = Vec::new();
        let mut reader = response.into_body().into_reader().take(MAX_LISTING + 1);
        reader
            .read_to_end(&mut body)
            .map_err(|error| failure(error.into()))?;
        if body.len() as u64 > MAX_LISTING {
            return Err(other("the server's listing is too large"));
        }
        let body = String::from_utf8(body).map_err(|_| other("the listing is not UTF-8"))?;
        let host = Url::parse(&self.origin).map_err(|error| other(error.to_string()))?;
        resources(&body, host.host_str().unwrap_or_default())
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
            items.push(RemoteItem { name, kind });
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
        let file_id = self.file(path)?.file_id;
        let entry = self
            .collection
            .iter()
            .position(|name| name == b"remote.php");
        let (Some(id), Some(entry)) = (file_id, entry) else {
            return Ok(None);
        };
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(None);
        }
        let base = encode(&self.collection[..entry]);
        Ok(Some(format!("{}{base}/index.php/f/{id}", self.origin)))
    }

    /// Nextcloud keeps versions in a separate DAV collection, which this does not
    /// ask yet (ADR 0020).
    fn versions(&self, path: &str) -> Result<Option<Vec<Version>>, EngineError> {
        // Also without a history: the file must exist.
        self.file(path)?;
        Ok(None)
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

/// The other tests are in `tests/webdav.rs`; these need short timeouts.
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
