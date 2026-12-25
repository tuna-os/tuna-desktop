//! The offer to copy a new public link.

use std::time::{Duration, Instant};

/// The offer closes after this long.
pub const OFFER_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// Why `ShowLink` fails.
#[derive(Debug, PartialEq, Eq)]
pub enum ShowLinkError {
    /// No public link was just confirmed for this connection.
    NotAllowed,
    /// The session is not known to be unlocked and active.
    Unavailable,
    /// Not an address that may be offered.
    Address,
}

/// An offer. Not `Debug`: the address is never logged.
pub struct LinkOffer {
    pub file_name: String,
    pub drive: String,
    pub address: String,
    pub(super) expires: Instant,
}

/// An absolute `https` address with a host, no user name or password, and no
/// whitespace or control characters. Only ASCII, and no `\`, which URL
/// parsers read as `/`.
pub(super) fn is_link_address(address: &str) -> bool {
    if !address.chars().all(|c| c.is_ascii_graphic() && c != '\\') {
        return false;
    }
    let Some((scheme, rest)) = address.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (host_ok, port) = match authority.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((host, port)) => (host.parse::<std::net::Ipv6Addr>().is_ok(), port),
            None => return false,
        },
        None => {
            let end = authority.find(':').unwrap_or(authority.len());
            let (host, port) = authority.split_at(end);
            // No `@`, so no user name, and no percent-encoding.
            let host_char = |c: char| c.is_ascii_alphanumeric() || "-._".contains(c);
            (!host.is_empty() && host.chars().all(host_char), port)
        }
    };
    let port_ok = port.is_empty()
        || port.strip_prefix(':').is_some_and(|number| {
            number.chars().all(|c| c.is_ascii_digit()) && number.parse::<u16>().is_ok()
        });
    scheme.eq_ignore_ascii_case("https") && host_ok && port_ok
}

#[cfg(test)]
mod tests {
    use super::super::request::tests::{request, values};
    use super::super::{ConfirmError, Refusal, SharePromptGate};
    use super::*;

    const SERVICE: &str = ":1.7";
    const URL: &str = "https://cloud.example/index.php/s/abc";

    fn unlocked(now: Instant) -> SharePromptGate {
        let mut gate = SharePromptGate::default();
        gate.set_available(true, now);
        gate
    }

    /// A public link confirmed by [`SERVICE`].
    fn confirmed(now: Instant) -> SharePromptGate {
        let mut gate = unlocked(now);
        gate.confirm(SERVICE, &request("share", "public-link"), now)
            .unwrap();
        assert!(gate.close(true, now));
        gate
    }

    #[test]
    fn share_prompt_allows_one_link_offer_after_a_confirmed_public_link() {
        let now = Instant::now();
        let mut gate = confirmed(now);
        assert!(gate.show_link(":1.8", URL, now).is_err(), "another name");
        assert_eq!(gate.show_link(SERVICE, URL, now), Ok(()));
        let offer = gate.link_offer(now).unwrap();
        assert_eq!(
            (&*offer.file_name, &*offer.drive, &*offer.address),
            ("plan.odt", "Nextcloud", URL)
        );
        assert!(gate.show_link(SERVICE, URL, now).is_err(), "only once");
    }

    #[test]
    fn share_prompt_allows_no_link_offer_without_that_confirmation() {
        let now = Instant::now();
        assert!(unlocked(now).show_link(SERVICE, URL, now).is_err());
        for (operation, kind, yes) in [
            ("share", "public-link", false),
            ("share", "person", true),
            ("change", "public-link", true),
            ("remove", "public-link", true),
        ] {
            let mut gate = unlocked(now);
            gate.confirm(SERVICE, &request(operation, kind), now)
                .unwrap();
            gate.close(yes, now);
            assert!(
                gate.show_link(SERVICE, URL, now).is_err(),
                "{operation} {kind}"
            );
        }
        // The next Confirm, whatever becomes of it, or the name leaving.
        let mut gate = confirmed(now);
        assert!(gate.confirm(":1.8", &values(&[]), now).is_err());
        assert!(gate.show_link(SERVICE, URL, now).is_err());
        let mut gate = confirmed(now);
        gate.caller_left(SERVICE, now);
        assert!(gate.show_link(SERVICE, URL, now).is_err());
    }

    #[test]
    fn share_prompt_takes_only_an_https_address_without_a_user() {
        let now = Instant::now();
        for good in [URL, "HTTPS://[::1]:8443/s/a", "https://cloud.example:443"] {
            assert_eq!(
                confirmed(now).show_link(SERVICE, good, now),
                Ok(()),
                "{good}"
            );
        }
        for bad in [
            "",
            "http://cloud.example/s/a",
            "cloud.example/s/a",
            "https:cloud.example",
            "https://",
            "https:///s/a",
            "https://:443/",
            "https://me@cloud.example/",
            "https://me:secret@cloud.example/",
            "https://cloud.example\\@evil.example/",
            "https://cloud.example:x/",
            "https://cloud.example:70000/",
            "https://[zz]/",
            "https://cloud.example/a b",
            "https://cloud.example/a\n",
            " https://cloud.example/",
            "https://bücher.example/",
            "https://a%40b/",
        ] {
            let mut gate = confirmed(now);
            assert_eq!(
                gate.show_link(SERVICE, bad, now),
                Err(ShowLinkError::Address),
                "{bad:?}"
            );
            assert!(gate.link_offer(now).is_none());
        }
    }

    #[test]
    fn share_prompt_is_busy_while_a_link_offer_is_open_for_two_minutes() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let ask = request("share", "person");
        let mut gate = confirmed(start);
        gate.show_link(SERVICE, URL, start).unwrap();
        assert_eq!(
            gate.confirm(":1.9", &ask, at(119)),
            Err(ConfirmError::Refused(Refusal::Busy))
        );
        assert!(gate.link_offer(at(119)).is_some());
        assert!(gate.link_offer(at(120)).is_none());
        assert!(gate.confirm(":1.9", &ask, at(120)).is_ok());
        let mut gate = confirmed(start);
        gate.show_link(SERVICE, URL, start).unwrap();
        gate.close_link_offer();
        assert!(gate.confirm(SERVICE, &ask, at(10)).is_ok());
    }

    #[test]
    fn share_prompt_hides_the_link_offer_and_holds_warnings_while_locked() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut gate = confirmed(start);
        gate.set_available(false, start);
        assert_eq!(
            gate.show_link(SERVICE, URL, start),
            Err(ShowLinkError::Unavailable)
        );

        let mut gate = confirmed(start);
        gate.show_link(SERVICE, URL, start).unwrap();
        gate.set_available(false, at(1));
        assert!(gate.link_offer(at(1)).is_none(), "hidden");
        let warning = values(&[("file-name", "plan.odt".into())]);
        assert_eq!(gate.warn(&warning), Ok(()), "accepted while locked");
        assert!(gate.take_warnings().is_empty(), "held");
        gate.set_available(true, at(100));
        assert!(gate.link_offer(at(100)).is_some(), "returns");
        assert!(gate.link_offer(at(120)).is_none(), "the time ran on");
        assert_eq!(gate.take_warnings().len(), 1);
        assert!(gate.take_warnings().is_empty());
        assert!(gate.warn(&values(&[])).is_err());
    }
}
