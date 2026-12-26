//! Where a GVfs client, such as Files, shows the files of a drive's account:
//! the only GVfs locations that map to a drive (ADR 0020).

use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use url::Url;

use crate::tree::RelPath;

const USER: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// The collection and user of an account.
pub(super) struct Location {
    address: Url,
    user: String,
}

impl Location {
    /// `address` is the collection's `https` address, without a user.
    pub(super) fn new(address: &str, user: &str) -> Option<Self> {
        let address = Url::parse(address).ok()?;
        let user = user.to_owned();
        Some(Self { address, user })
    }

    /// The URI of the collection, ending in `/`.
    pub(super) fn uri(&self) -> String {
        let web = self.address.as_str().trim_end_matches('/');
        let (scheme, rest) = web.split_once("://").unwrap_or_default();
        let scheme = if scheme == "https" { "davs" } else { "dav" };
        let user = utf8_percent_encode(&self.user, USER);
        format!("{scheme}://{user}@{rest}/")
    }

    /// The path of `uri` below the collection, if it is of the same server and
    /// user and names a plain item below it. The URI is untrusted.
    pub(super) fn relative(&self, uri: &str) -> Option<String> {
        // `Url` would drop or rewrite these, and so name another item.
        if uri.contains(|c: char| c == '\\' || c.is_whitespace() || c.is_control()) {
            return None;
        }
        let (scheme, rest) = uri.split_once("://")?;
        let dots =
            |part: &str| matches!(&*percent_decode_str(part).collect::<Vec<_>>(), b"." | b"..");
        if rest.split('/').any(dots) {
            return None;
        }
        let scheme = match scheme {
            "davs" => "https",
            "dav" => "http",
            _ => return None,
        };
        let url = Url::parse(&format!("{scheme}://{rest}")).ok()?;
        let same = url.scheme() == self.address.scheme()
            && url.host() == self.address.host()
            && url.port_or_known_default() == self.address.port_or_known_default()
            && percent_decode_str(url.username()).decode_utf8().ok()? == self.user.as_str()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none();
        if !same {
            return None;
        }
        let decoded = |part| percent_decode_str(part).decode_utf8().ok();
        let mut parts = url.path_segments()?;
        for base in self
            .address
            .path_segments()?
            .filter(|part| !part.is_empty())
        {
            if decoded(parts.next()?)? != decoded(base)? {
                return None;
            }
        }
        let mut path: Option<RelPath> = None;
        for part in parts {
            // Refuses an empty name, and one with an encoded slash.
            path = Some(RelPath::child(path.as_ref(), &decoded(part)?)?);
        }
        path.map(|path| path.as_str().to_owned())
    }
}
