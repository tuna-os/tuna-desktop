//! A read-only engine for OneDrive, over Microsoft Graph (ADR 0020, slice 5).
//!
//! A revision is an item's `cTag`, which changes with its content. Nothing is
//! written to the service: `upload`, `restore` and `delete` answer
//! [`EngineError::Unsupported`] and send no request, so a local change stays
//! on this device.
//!
//! The access token comes from a [`TokenSource`], asked for at each request,
//! and goes only to the Graph address: a link from a listing must have its
//! origin, and a download goes to its own pre-authenticated address without
//! the token, also when that redirects. The token is never stored or logged
//! here. `ureq` hides credentials in what it gives the `log` crate, but not
//! paths at the trace level: a program that installs a logger must leave `ureq`
//! out.
//!
//! [`Probe`] is the one thing here that writes: it measures, in a scratch folder,
//! what OneDrive does with a conditional write, and the engine does not use it.
//!
//! Microsoft 365 accounts in GOA use it (`accounts.rs`). It has been run only
//! against the mock in `tests/support/graph.rs`, not a real Microsoft account.

use std::fmt;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use percent_encoding::utf8_percent_encode;
use serde::de::IgnoredAny;
use serde::Deserialize;
use serde_json::Value;
use ureq::http::{header, HeaderValue, Request, Response};
use ureq::Body;
use url::Url;
use zeroize::Zeroizing;

mod probe;
pub use probe::{Case, Measurement, Probe, Step};

use crate::engine::{Engine, EngineError, ItemKind, RemoteItem, Revision, Version};
use crate::webdav::{
    checked_address, failure, is_complete_and_plain, other, worth_repeating, InvalidAccount,
    COMPONENT, CONNECT_TIMEOUT, MAX_LISTING, METADATA_CAP, STALL_TIMEOUT, TRANSFER_TIMEOUT,
};

/// The most pages that one listing may have, so that links that lead back to
/// each other end.
const MAX_PAGES: usize = 1000;
/// The most redirects that a download follows.
const MAX_REDIRECTS: usize = 3;
/// The longest name that a file system takes.
const MAX_NAME: usize = 255;
/// The most items that Graph is asked for in one page.
const PAGE_SIZE: usize = 200;
/// The longest `cTag` taken as a revision.
const MAX_REVISION: usize = 1024;

const SELECT: &str = "name,size,cTag,lastModifiedDateTime,file,folder,package,remoteItem";

/// Gives the access token for the next request, or `None` if there is none, as
/// when the account needs to sign in again. It is asked before each request
/// and must not block for long.
pub type TokenSource = Box<dyn Fn() -> Option<Zeroizing<String>> + Send + Sync>;

/// One OneDrive, as the signed-in user's `/me/drive`.
pub struct OneDrive {
    /// Sends the token, and follows no redirect.
    graph: ureq::Agent,
    /// Sends no credential at all.
    download: ureq::Agent,
    token: TokenSource,
    /// Scheme, host and port, without a slash at the end.
    origin: String,
    /// The path of the Graph version, such as `/v1.0`, without a slash at the
    /// end.
    base: String,
}

/// Says nothing about the account.
impl fmt::Debug for OneDrive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OneDrive").finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct Page {
    /// Required: an answer without it is malformed, not an empty folder.
    value: Vec<Item>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<String>,
}

/// A drive item, as far as a listing or a download needs it.
#[derive(Deserialize)]
struct Item {
    name: Option<String>,
    size: Option<Value>,
    #[serde(rename = "cTag")]
    ctag: Option<String>,
    #[serde(rename = "lastModifiedDateTime")]
    modified: Option<Value>,
    #[serde(rename = "webUrl")]
    web_url: Option<String>,
    #[serde(rename = "@microsoft.graph.downloadUrl")]
    download: Option<String>,
    file: Option<IgnoredAny>,
    folder: Option<IgnoredAny>,
    package: Option<IgnoredAny>,
}

impl Item {
    fn size(&self) -> Option<u64> {
        let size = self.size.as_ref()?.as_u64()?;
        (size <= i64::MAX as u64).then_some(size)
    }

    fn modified(&self) -> Option<i64> {
        unix_time(self.modified.as_ref()?.as_str()?)
    }

    fn kind(&self) -> Result<ItemKind, EngineError> {
        if self.folder.is_some() {
            return Ok(ItemKind::Folder);
        }
        // A notebook or a shortcut has no bytes to fetch.
        if self.file.is_none() || self.package.is_some() {
            return Ok(ItemKind::WebOnly);
        }
        let ctag = self.ctag.as_deref();
        let usable = |ctag: &&str| {
            !ctag.is_empty() && ctag.len() <= MAX_REVISION && !ctag.contains(char::is_control)
        };
        let ctag = ctag.filter(usable);
        let ctag = ctag.ok_or_else(|| other("the service gives no usable cTag for a file"))?;
        Ok(ItemKind::File(Revision::new(ctag)))
    }

    /// The revision of a file.
    fn revision(&self) -> Result<Revision, EngineError> {
        match self.kind()? {
            ItemKind::File(revision) => Ok(revision),
            ItemKind::Folder => Err(EngineError::NotFound),
            ItemKind::WebOnly => Err(EngineError::WebOnly),
        }
    }
}

/// In seconds since the Unix epoch, from `2023-11-14T22:13:20Z`, with or
/// without fractions of a second.
fn unix_time(date: &str) -> Option<i64> {
    let number = |text: &str, length: usize| -> Option<i64> {
        let valid = text.len() == length && text.bytes().all(|b| b.is_ascii_digit());
        valid.then(|| text.parse().ok())?
    };
    let (day, time) = date.strip_suffix('Z')?.split_once('T')?;
    let mut day = day.split('-');
    let (year, month, day) = (day.next()?, day.next()?, day.next()?);
    let (year, month, day) = (number(year, 4)?, number(month, 2)?, number(day, 2)?);
    let time = time.split_once('.').map_or(time, |(whole, fraction)| {
        let digits = !fraction.is_empty() && fraction.bytes().all(|b| b.is_ascii_digit());
        if digits {
            whole
        } else {
            ""
        }
    });
    let mut time = time.split(':');
    let (hour, minute, second) = (time.next()?, time.next()?, time.next()?);
    let (hour, minute, second) = (number(hour, 2)?, number(minute, 2)?, number(second, 2)?);
    if time.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let february = if leap { 29 } else { 28 };
    let lengths = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=12).contains(&month) || !(1..=lengths[month as usize - 1]).contains(&day) {
        return None;
    }
    // The leap days in the years from 0 up to `year`, without it.
    let leap_days = |year: i64| (year + 3) / 4 - (year + 99) / 100 + (year + 399) / 400;
    let days = (year - 1970) * 365 + leap_days(year) - leap_days(1970)
        + lengths[..month as usize - 1].iter().sum::<i64>()
        + day
        - 1;
    Some(((days * 24 + hour) * 60 + minute) * 60 + second)
}

/// Whether a component of a path may be named in a request.
fn usable_component(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && name.len() <= MAX_NAME && !name.contains(char::is_control)
}

/// Whether a download may go to this address: `https`, or `http` to a loopback
/// IP address as for [`checked_address`].
fn usable_download(url: &Url) -> bool {
    match url.scheme() {
        "https" => url.host().is_some(),
        "http" => checked_address(url.as_str(), "").is_ok(),
        _ => false,
    }
}

/// What a request that was not answered with success means.
fn refused(status: u16) -> EngineError {
    match status {
        // The token expired or was revoked, and the account must sign in
        // again.
        401 => other("the account must sign in again (HTTP status 401)"),
        404 => EngineError::NotFound,
        // Throttled, or unavailable: trying again later may work.
        429 | 502..=504 => EngineError::Offline,
        status => other(format!("HTTP status {status}")),
    }
}

/// A client for an API that takes the token: it follows no redirect, so the
/// token cannot reach another address, and gives a status of 400 or more as an
/// answer. Plain `http` (only to a loopback address, which the caller checks)
/// goes around any proxy.
pub(crate) fn agent(plain_http: bool, global: Option<Duration>) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .build();
    let mut config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        // The token must not reach another address, and a download is
        // followed by hand.
        .max_redirects(0)
        .accept_encoding("identity")
        .timeout_global(global)
        .timeout_resolve(Some(CONNECT_TIMEOUT))
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(STALL_TIMEOUT))
        .timeout_per_write(Some(STALL_TIMEOUT))
        .timeout_send_request(Some(STALL_TIMEOUT))
        .timeout_recv_response(Some(STALL_TIMEOUT))
        .timeout_recv_body(Some(TRANSFER_TIMEOUT))
        .tls_config(tls)
        .user_agent(concat!("tuna-clouddrive/", env!("CARGO_PKG_VERSION")));
    if plain_http {
        config = config.proxy(None);
    }
    ureq::Agent::new_with_config(config.build())
}

impl OneDrive {
    /// The drive behind a Graph address, such as `https://graph.microsoft.com/v1.0`.
    /// Plain `http` is allowed only to a loopback IP address. Sends nothing.
    pub fn new(graph_url: &str, token: TokenSource) -> Result<Self, InvalidAccount> {
        let url = checked_address(graph_url, "")?;
        let plain = url.scheme() == "http";
        let agent = |global| agent(plain, global);
        Ok(Self {
            graph: agent(Some(METADATA_CAP)),
            download: agent(None),
            token,
            origin: url.origin().ascii_serialization(),
            base: url.path().trim_end_matches('/').to_owned(),
        })
    }

    /// The address of an item, or of its children.
    fn address(&self, path: &str, children: bool) -> Result<String, EngineError> {
        let mut address = format!("{}{}/me/drive/root", self.origin, self.base);
        if !path.is_empty() {
            address.push(':');
            for name in path.split('/') {
                if !usable_component(name) {
                    return Err(other("not a path below the drive"));
                }
                address.push('/');
                address.extend(utf8_percent_encode(name, COMPONENT));
            }
            if children {
                address.push(':');
            }
        }
        if children {
            address.push_str("/children");
        }
        Ok(address)
    }

    fn authorization(&self) -> Result<HeaderValue, EngineError> {
        let token = (self.token)().ok_or_else(|| refused(401))?;
        let line = Zeroizing::new(format!("Bearer {}", token.as_str()));
        let mut value = HeaderValue::try_from(line.as_str())
            .map_err(|_| other("the access token cannot be sent"))?;
        value.set_sensitive(true);
        Ok(value)
    }

    /// A `GET` to Graph, which sends the token. `address` must be made of the
    /// drive's own parts or checked against its origin.
    fn get(&self, address: &str) -> Result<Response<Body>, EngineError> {
        let authorization = self.authorization()?;
        let send = || {
            let request = Request::get(address)
                .header(header::AUTHORIZATION, authorization.clone())
                .header(header::ACCEPT, "application/json")
                .body(())?;
            self.graph.run(request)
        };
        let response = match send() {
            Err(error) if worth_repeating(&error) => send(),
            result => result,
        };
        let response = response.map_err(failure)?;
        match response.status().as_u16() {
            200 => Ok(response),
            status => Err(refused(status)),
        }
    }

    /// The JSON of an answer, read while `budget` bytes are left.
    fn json<T: for<'a> Deserialize<'a>>(
        response: Response<Body>,
        budget: &mut u64,
    ) -> Result<T, EngineError> {
        let mut body = Vec::new();
        let mut reader = response.into_body().into_reader().take(*budget + 1);
        reader
            .read_to_end(&mut body)
            .map_err(|error| failure(error.into()))?;
        if body.len() as u64 > *budget {
            return Err(other("the service's listing is too large"));
        }
        *budget -= body.len() as u64;
        serde_json::from_slice(&body).map_err(|_| other("the service's answer is malformed"))
    }

    /// The item at `path`.
    fn item(&self, path: &str) -> Result<Item, EngineError> {
        let select = "name,size,cTag,webUrl,file,folder,package,remoteItem,\
                      @microsoft.graph.downloadUrl";
        let address = format!("{}?$select={select}", self.address(path, false)?);
        let mut budget = MAX_LISTING;
        Self::json(self.get(&address)?, &mut budget)
    }

    /// Whether a link that Graph gave goes to Graph itself, below its path.
    fn own_link(&self, link: &str) -> bool {
        let Ok(url) = Url::parse(link) else {
            return false;
        };
        url.origin().ascii_serialization() == self.origin
            && url.path().starts_with(&format!("{}/", self.base))
    }

    /// Writes what `address` gives, which needs no credential, and follows
    /// redirects without sending any.
    fn transfer(&self, address: &str, into: &mut dyn Write) -> Result<(), EngineError> {
        let mut url = Url::parse(address).map_err(|_| other("the download address is invalid"))?;
        for _ in 0..=MAX_REDIRECTS {
            if !usable_download(&url) {
                return Err(other("the download address is not safe to use"));
            }
            let request = Request::get(url.as_str())
                .body(())
                .map_err(|_| other("the download address is invalid"))?;
            let response = self.download.run(request).map_err(failure)?;
            match response.status().as_u16() {
                200 if is_complete_and_plain(response.headers()) => {
                    return copy(response.into_body().into_reader(), into);
                }
                200 => return Err(other("the download has no length, or is encoded")),
                301 | 302 | 303 | 307 | 308 => {
                    let next = response.headers().get(header::LOCATION);
                    let next = next.and_then(|location| location.to_str().ok());
                    url = next
                        .and_then(|location| url.join(location).ok())
                        .ok_or_else(|| other("the download redirects nowhere"))?;
                }
                // A download address that Graph gave is one for a file that
                // exists, so this is not "no such file".
                404 => return Err(other("HTTP status 404 for the download")),
                status => return Err(refused(status)),
            }
        }
        Err(other("the download redirects too often"))
    }
}

fn copy(mut content: impl Read, into: &mut dyn Write) -> Result<(), EngineError> {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        // `ureq` fails if the content ends before the announced length.
        match content.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(count) => into
                .write_all(&buffer[..count])
                .map_err(EngineError::Local)?,
            Err(error) => return Err(failure(error.into())),
        }
    }
}

impl Engine for OneDrive {
    fn list(&self, folder: &str) -> Result<Vec<RemoteItem>, EngineError> {
        let mut address = format!(
            "{}?$select={SELECT}&$top={PAGE_SIZE}",
            self.address(folder, true)?
        );
        let mut budget = MAX_LISTING;
        let mut items = Vec::new();
        for _ in 0..MAX_PAGES {
            let page: Page = Self::json(self.get(&address)?, &mut budget)?;
            for item in page.value {
                let name = item
                    .name
                    .clone()
                    .ok_or_else(|| other("an item has no name"))?;
                let kind = item.kind()?;
                let (size, modified) = match kind {
                    ItemKind::File(_) => (item.size(), item.modified()),
                    _ => (None, None),
                };
                items.push(RemoteItem {
                    name,
                    kind,
                    size,
                    modified,
                });
            }
            match page.next {
                None => return Ok(items),
                Some(next) if self.own_link(&next) => address = next,
                Some(_) => return Err(other("the listing links to another server")),
            }
        }
        Err(other("the listing has too many pages"))
    }

    fn revision(&self, path: &str) -> Result<Revision, EngineError> {
        self.item(path)?.revision()
    }

    fn fetch(&self, path: &str, into: &mut dyn Write) -> Result<Revision, EngineError> {
        let item = self.item(path)?;
        let revision = item.revision()?;
        match item.download.as_deref() {
            Some(address) => self.transfer(address, into)?,
            // Graph gives no address for a file of no bytes.
            None if item.size() == Some(0) => {}
            None => return Err(other("the service gives no download address")),
        }
        Ok(revision)
    }

    fn upload(
        &self,
        _path: &str,
        _content: &mut dyn Read,
        _size: u64,
        _replaces: Option<&Revision>,
    ) -> Result<Revision, EngineError> {
        Err(EngineError::Unsupported)
    }

    fn web_url(&self, path: &str) -> Result<Option<String>, EngineError> {
        let item = self.item(path)?;
        if item.folder.is_some() {
            return Err(EngineError::NotFound);
        }
        Ok(item.web_url)
    }

    /// Not read yet: the history is not used by a read-only engine.
    fn versions(&self, path: &str) -> Result<Option<Vec<Version>>, EngineError> {
        self.item(path)?.revision()?;
        Ok(None)
    }

    fn server_host(&self) -> Option<String> {
        let (_, host) = self.origin.split_once("://")?;
        Some(host.to_owned())
    }

    fn restore(
        &self,
        _path: &str,
        _id: &str,
        _expected: &Revision,
    ) -> Result<Option<()>, EngineError> {
        Err(EngineError::Unsupported)
    }

    fn delete(&self, _path: &str, _replaces: &Revision) -> Result<(), EngineError> {
        Err(EngineError::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_graph_time_is_read_as_unix_time() {
        assert_eq!(unix_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_time("2023-11-14T22:13:20Z"), Some(1_700_000_000));
        assert_eq!(unix_time("2023-11-14T22:13:20.123Z"), Some(1_700_000_000));
        assert_eq!(unix_time("2024-02-29T00:00:00Z"), Some(1_709_164_800));
    }

    #[test]
    fn a_malformed_graph_time_is_refused() {
        for date in [
            "",
            "2023-11-14",
            "2023-11-14T22:13:20",
            "2023-11-14T22:13:20+01:00",
            "2023-11-14T22:13:20.Z",
            "2023-13-14T22:13:20Z",
            "2023-02-29T00:00:00Z",
            "2023-11-14T24:00:00Z",
            "2023-11-14T22:13:60Z",
        ] {
            assert_eq!(unix_time(date), None, "{date}");
        }
    }
}
