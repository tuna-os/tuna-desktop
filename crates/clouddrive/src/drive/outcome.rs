//! What a share change led to (ADR 0020, *After sending* and *The link*).
//! These are only decisions: nothing here asks or sends anything to a server,
//! and nothing sends a share change yet.
// Only the tests call this until share changes are sent.
#![cfg_attr(not(test), expect(dead_code))]

use std::fmt;

use super::safe_web_url;
use super::share::is_share_id;
use crate::engine::{Access, Engine, ShareById, ShareKind, ShareState};

/// Nextcloud's right to share on.
const SHARE_ON: u32 = 16;

/// What the person confirmed of a new or changed share.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Confirmed<'a> {
    /// The server's id of the file.
    pub(crate) file: &'a str,
    pub(crate) kind: ShareKind,
    /// The id of a person or group.
    pub(crate) recipient: Option<&'a str>,
    pub(crate) access: Access,
}

/// The request that was to be sent.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Request<'a> {
    /// A new share.
    Post {
        confirmed: Confirmed<'a>,
        /// The ids of all the account's shares, listed before it.
        before: &'a [String],
        /// The account's user id.
        user: &'a str,
    },
    /// A change of a share that was `before`.
    Put {
        confirmed: Confirmed<'a>,
        before: &'a ShareState,
    },
    /// The removal of a share that was `before`.
    Delete { before: &'a ShareState },
}

/// The address of a new public link. It gives access, so it has no `Display`
/// and `Debug` does not show it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Link(String);

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Link(..)")
    }
}

impl Link {
    /// The link of the `token` that the server answered with, if the token and
    /// the address are usable.
    pub(crate) fn new(engine: &dyn Engine, token: Option<&str>) -> Option<Self> {
        let address = engine.public_link(token?)?;
        // The checks of `GetWebUrl`.
        safe_web_url(&address).map(Self)
    }

    /// For `ShowLink` of the prompter that confirmed it, and nothing else.
    pub(crate) fn address(&self) -> &str {
        &self.0
    }
}

/// How sending the request ended.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Sent<A> {
    /// The request never left, as the server could not be reached. A timeout
    /// or a lost connection after it left is [`Sent::Unclear`].
    NeverLeft,
    Refused,
    Accepted(A),
    /// No clear answer.
    Unclear,
}

/// What the answer to a `POST` names. A `PUT` or `DELETE` names nothing.
#[derive(Debug, Default)]
pub(crate) struct Named<'a> {
    pub(crate) id: Option<&'a str>,
    /// Of a public link, from [`Link::new`].
    pub(crate) link: Option<Link>,
}

/// What was read after sending.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ReadBack<'a> {
    /// The share, asked for by its id.
    Share(&'a ShareById),
    /// The ids of all the account's shares, after a refused `POST`.
    Ids(&'a [String]),
    /// The check could not be made.
    Failed,
}

/// The result of the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Success,
    Offline,
    Failed,
    CheckShare,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decision {
    pub(crate) outcome: Outcome,
    /// The id of a new share to remove. [`after_removal`] then gives the
    /// result of the call in place of `outcome`.
    pub(crate) remove: Option<String>,
    /// Whether to call `Warn`.
    pub(crate) warn: bool,
}

/// How an answer of the sharing API to a change ended. `code` is the status
/// code of the OCS answer, if it is one.
pub(crate) fn ending(status: u16, code: Option<&str>) -> Sent<()> {
    match (status, code) {
        (200, Some("200")) => Sent::Accepted(()),
        // The limit on new shares, which answers with an empty body.
        (429, _) => Sent::Refused,
        // The API's own refusal: its code is the status.
        (400..=499, Some(code)) if code.parse() == Ok(status) => Sent::Refused,
        _ => Sent::Unclear,
    }
}

/// The table of *After sending*.
pub(crate) fn after_sending(request: Request, sent: Sent<Named>, read: ReadBack) -> Decision {
    match sent {
        Sent::NeverLeft => decided(Outcome::Offline),
        Sent::Refused if unchanged(request, read) => decided(Outcome::Failed),
        Sent::Refused | Sent::Unclear => decided(Outcome::CheckShare),
        Sent::Accepted(named) => accepted(request, named, read),
    }
}

fn decided(outcome: Outcome) -> Decision {
    Decision {
        outcome,
        remove: None,
        warn: outcome == Outcome::CheckShare,
    }
}

/// Whether reading again shows that a refused request changed nothing.
fn unchanged(request: Request, read: ReadBack) -> bool {
    match (request, read) {
        (Request::Post { before, .. }, ReadBack::Ids(now)) => {
            now.iter().all(|id| before.contains(id))
        }
        (
            Request::Put { before, .. } | Request::Delete { before },
            ReadBack::Share(ShareById::Present(now)),
        ) => now == before,
        _ => false,
    }
}

fn accepted(request: Request, named: Named, read: ReadBack) -> Decision {
    let check = decided(Outcome::CheckShare);
    let ReadBack::Share(now) = read else {
        return check;
    };
    match (request, now) {
        (
            Request::Post {
                confirmed,
                before,
                user,
            },
            ShareById::Present(share),
        ) => {
            // Only a share that is new may be removed or have its link offered.
            let new = named.id.filter(|id| {
                is_share_id(id)
                    && !before.iter().any(|old| old == id)
                    && share.owner.as_deref() == Some(user)
            });
            let Some(id) = new else {
                return check;
            };
            let (wanted, granted) = permissions(confirmed, share);
            if !is_of(confirmed, share) || granted & !wanted != 0 {
                removing(id)
            } else if granted != wanted {
                check
            } else if confirmed.kind == ShareKind::PublicLink && named.link.is_none() {
                link_not_given(id)
            } else {
                decided(Outcome::Success)
            }
        }
        (Request::Put { confirmed, .. }, ShareById::Present(share)) => {
            let (wanted, granted) = permissions(confirmed, share);
            if is_of(confirmed, share) && granted == wanted {
                decided(Outcome::Success)
            } else {
                check
            }
        }
        (Request::Delete { .. }, ShareById::Gone) => decided(Outcome::Success),
        _ => check,
    }
}

/// Whether the share is of the confirmed file, kind and recipient.
fn is_of(confirmed: Confirmed, share: &ShareState) -> bool {
    let (share_type, recipient) = match confirmed.kind {
        ShareKind::Person => (0, confirmed.recipient),
        ShareKind::Group => (1, confirmed.recipient),
        // A link has a secret where others have the recipient.
        ShareKind::PublicLink => (3, share.recipient.as_deref()),
        ShareKind::Other => return false,
    };
    share.file.as_deref() == Some(confirmed.file)
        && share.share_type == share_type
        && share.recipient.as_deref() == recipient
}

/// The confirmed permissions, and those of the share that are compared.
fn permissions(confirmed: Confirmed, share: &ShareState) -> (u32, u32) {
    let wanted = match confirmed.access {
        Access::View => 1,
        Access::Edit => 3,
    };
    // The server may give a link the right to share on.
    let ignored = match confirmed.kind {
        ShareKind::PublicLink => SHARE_ON,
        _ => 0,
    };
    (wanted, share.permissions & !ignored)
}

fn removing(id: &str) -> Decision {
    Decision {
        remove: Some(id.to_owned()),
        ..decided(Outcome::Failed)
    }
}

/// A new public link that nobody has been given: it has no usable address, or
/// `ShowLink` failed or did not reply in time. `id` must be of the new share.
pub(crate) fn link_not_given(id: &str) -> Decision {
    removing(id)
}

/// After the removal of a share that [`Decision::remove`] named.
pub(crate) fn after_removal(sent: Sent<()>, read: ReadBack) -> Decision {
    match (sent, read) {
        (Sent::Accepted(()), ReadBack::Share(ShareById::Gone)) => decided(Outcome::Failed),
        _ => decided(Outcome::CheckShare),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::MAX_SHARE_ID;
    use crate::webdav::WebDav;

    fn state(share_type: u32, permissions: u32) -> ShareState {
        ShareState {
            file: Some("4711".into()),
            share_type,
            recipient: matches!(share_type, 0 | 1).then(|| "bob".into()),
            permissions,
            owner: Some("alice-id".into()),
        }
    }

    fn present(share_type: u32, permissions: u32) -> ShareById {
        ShareById::Present(state(share_type, permissions))
    }

    fn confirmed(kind: ShareKind, access: Access) -> Confirmed<'static> {
        Confirmed {
            file: "4711",
            kind,
            recipient: (kind != ShareKind::PublicLink).then_some("bob"),
            access,
        }
    }

    fn person(access: Access) -> Confirmed<'static> {
        confirmed(ShareKind::Person, access)
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn engine(address: &str) -> WebDav {
        WebDav::new(address, "alice", "password").unwrap()
    }

    fn a_link() -> Link {
        let engine = engine("https://cloud.example/remote.php/webdav");
        Link::new(&engine, Some("Ab1-")).unwrap()
    }

    /// A `POST` with shares 7 and 8 listed before it, answered with `id`.
    fn post(confirmed: Confirmed, id: &str, read: ReadBack) -> Decision {
        let before = ids(&["7", "8"]);
        let request = Request::Post {
            confirmed,
            before: &before,
            user: "alice-id",
        };
        let link = (confirmed.kind == ShareKind::PublicLink).then(a_link);
        let named = Named { id: Some(id), link };
        after_sending(request, Sent::Accepted(named), read)
    }

    /// Each kind of request, with what was there before it.
    fn every_request(run: impl Fn(Request)) {
        let before = ids(&["7"]);
        let old = state(0, 1);
        run(Request::Post {
            confirmed: person(Access::View),
            before: &before,
            user: "alice-id",
        });
        run(Request::Put {
            confirmed: person(Access::Edit),
            before: &old,
        });
        run(Request::Delete { before: &old });
    }

    fn accepted() -> Sent<Named<'static>> {
        Sent::Accepted(Named::default())
    }

    fn only(outcome: Outcome) -> Decision {
        Decision {
            outcome,
            remove: None,
            warn: outcome == Outcome::CheckShare,
        }
    }

    fn removing(id: &str) -> Decision {
        Decision {
            outcome: Outcome::Failed,
            remove: Some(id.into()),
            warn: false,
        }
    }

    #[test]
    fn a_request_that_never_left_is_offline() {
        every_request(|request| {
            let decision = after_sending(request, Sent::NeverLeft, ReadBack::Failed);
            assert_eq!(decision, only(Outcome::Offline), "{request:?}");
        });
    }

    fn refused(request: Request, read: ReadBack) -> Decision {
        after_sending(request, Sent::Refused, read)
    }

    #[test]
    fn a_refusal_is_failed_only_if_reading_again_shows_no_change() {
        let before = ids(&["7", "8"]);
        let post = Request::Post {
            confirmed: person(Access::View),
            before: &before,
            user: "alice-id",
        };
        let old = state(0, 1);
        let put = Request::Put {
            confirmed: person(Access::Edit),
            before: &old,
        };
        let delete = Request::Delete { before: &old };
        for now in [ids(&["7", "8"]), ids(&["8"])] {
            let decision = refused(post, ReadBack::Ids(&now));
            assert_eq!(decision, only(Outcome::Failed));
        }
        let more = ids(&["7", "8", "9"]);
        for read in [ReadBack::Ids(&more), ReadBack::Failed] {
            assert_eq!(refused(post, read), only(Outcome::CheckShare));
        }
        let (same, changed, gone) = (present(0, 1), present(0, 3), ShareById::Gone);
        for request in [put, delete] {
            let decision = refused(request, ReadBack::Share(&same));
            assert_eq!(decision, only(Outcome::Failed));
            for read in [
                ReadBack::Share(&changed),
                ReadBack::Share(&gone),
                ReadBack::Failed,
            ] {
                assert_eq!(refused(request, read), only(Outcome::CheckShare));
            }
        }
    }

    #[test]
    fn a_post_answered_with_a_share_that_is_not_new_removes_nothing() {
        let check = only(Outcome::CheckShare);
        // Listed before, whatever it grants now.
        for read in [present(0, 1), present(0, 31)] {
            let decision = post(person(Access::View), "8", ReadBack::Share(&read));
            assert_eq!(decision, check);
        }
        // Made by another account, or by nobody it names.
        for owner in [Some("carol".to_owned()), None] {
            let read = ShareById::Present(ShareState {
                owner,
                ..state(0, 31)
            });
            let decision = post(person(Access::View), "9", ReadBack::Share(&read));
            assert_eq!(decision, check);
        }
        // Not an id.
        for id in ["", "9/..", "nine"] {
            let read = present(0, 31);
            let decision = post(person(Access::View), id, ReadBack::Share(&read));
            assert_eq!(decision, check, "{id}");
        }
        // No link is offered for it, nor removed.
        let link = confirmed(ShareKind::PublicLink, Access::View);
        let read = present(3, 1);
        assert_eq!(post(link, "7", ReadBack::Share(&read)), check);
    }

    #[test]
    fn a_new_share_that_is_as_confirmed_is_a_success() {
        for (confirmed, read) in [
            (person(Access::View), present(0, 1)),
            (person(Access::Edit), present(0, 3)),
            (confirmed(ShareKind::Group, Access::View), present(1, 1)),
            // The right to share on is not compared for a link.
            (
                confirmed(ShareKind::PublicLink, Access::View),
                present(3, 17),
            ),
            (
                confirmed(ShareKind::PublicLink, Access::Edit),
                present(3, 19),
            ),
        ] {
            let decision = post(confirmed, "9", ReadBack::Share(&read));
            assert_eq!(decision, only(Outcome::Success), "{read:?}");
        }
        // Nor is what a link has in `share_with`.
        let read = ShareById::Present(ShareState {
            recipient: Some("redacted".into()),
            ..state(3, 1)
        });
        let link = confirmed(ShareKind::PublicLink, Access::View);
        let decision = post(link, "9", ReadBack::Share(&read));
        assert_eq!(decision, only(Outcome::Success));
    }

    #[test]
    fn a_new_share_that_grants_more_than_confirmed_is_removed() {
        let other_file = ShareState {
            file: Some("4712".into()),
            ..state(0, 1)
        };
        let no_file = ShareState {
            file: None,
            ..state(0, 1)
        };
        let other_recipient = ShareState {
            recipient: Some("carol".into()),
            ..state(0, 1)
        };
        let more = [
            other_file,
            no_file,
            other_recipient,
            // Another kind.
            state(1, 1),
            state(3, 1),
            state(6, 1),
            // Permissions that were not confirmed.
            state(0, 3),
            state(0, 17),
            // More of one and less of another.
            state(0, 2),
        ];
        for share in more {
            let read = ShareById::Present(share);
            let decision = post(person(Access::View), "9", ReadBack::Share(&read));
            assert_eq!(decision, removing("9"), "{read:?}");
        }
        let link = confirmed(ShareKind::PublicLink, Access::View);
        let read = present(3, 3);
        assert_eq!(post(link, "9", ReadBack::Share(&read)), removing("9"));
    }

    #[test]
    fn a_new_or_changed_share_that_differs_otherwise_is_only_to_be_checked() {
        // A new share with less than confirmed.
        for (confirmed, read) in [
            (person(Access::Edit), present(0, 1)),
            (
                confirmed(ShareKind::PublicLink, Access::Edit),
                present(3, 17),
            ),
        ] {
            let decision = post(confirmed, "9", ReadBack::Share(&read));
            assert_eq!(decision, only(Outcome::CheckShare), "{read:?}");
        }
        // A changed one with anything else, more included.
        let old = state(0, 1);
        let put = Request::Put {
            confirmed: person(Access::Edit),
            before: &old,
        };
        let other_file = ShareState {
            file: Some("4712".into()),
            ..state(0, 3)
        };
        let other_recipient = ShareState {
            recipient: Some("carol".into()),
            ..state(0, 3)
        };
        for share in [
            other_file,
            other_recipient,
            state(1, 3),
            state(0, 1),
            state(0, 19),
            state(0, 31),
        ] {
            let read = ShareById::Present(share);
            let decision = after_sending(put, accepted(), ReadBack::Share(&read));
            assert_eq!(decision, only(Outcome::CheckShare), "{read:?}");
        }
    }

    #[test]
    fn a_change_or_removal_that_the_server_shows_is_a_success() {
        let old = state(0, 1);
        let put = Request::Put {
            confirmed: person(Access::Edit),
            before: &old,
        };
        let read = present(0, 3);
        let decision = after_sending(put, accepted(), ReadBack::Share(&read));
        assert_eq!(decision, only(Outcome::Success));

        let old = state(3, 19);
        let put = Request::Put {
            confirmed: confirmed(ShareKind::PublicLink, Access::View),
            before: &old,
        };
        let read = present(3, 17);
        let decision = after_sending(put, accepted(), ReadBack::Share(&read));
        assert_eq!(decision, only(Outcome::Success));

        let delete = Request::Delete { before: &old };
        let gone = ShareById::Gone;
        let decision = after_sending(delete, accepted(), ReadBack::Share(&gone));
        assert_eq!(decision, only(Outcome::Success));
        let still = present(3, 19);
        let decision = after_sending(delete, accepted(), ReadBack::Share(&still));
        assert_eq!(decision, only(Outcome::CheckShare));
    }

    #[test]
    fn no_clear_answer_or_check_leaves_the_share_to_be_checked() {
        let (more, gone) = (present(0, 31), ShareById::Gone);
        every_request(|request| {
            // Even if the server then shows what was confirmed.
            for read in [
                ReadBack::Share(&more),
                ReadBack::Share(&gone),
                ReadBack::Failed,
            ] {
                let decision = after_sending(request, Sent::Unclear, read);
                assert_eq!(decision, only(Outcome::CheckShare), "{request:?}");
            }
            let decision = after_sending(request, accepted(), ReadBack::Failed);
            assert_eq!(decision, only(Outcome::CheckShare), "{request:?}");
        });
        // A new share that is not there when asked for.
        let decision = post(person(Access::View), "9", ReadBack::Share(&gone));
        assert_eq!(decision, only(Outcome::CheckShare));
    }

    #[test]
    fn a_new_link_that_cannot_be_given_is_removed() {
        let before = ids(&["7"]);
        let request = Request::Post {
            confirmed: confirmed(ShareKind::PublicLink, Access::View),
            before: &before,
            user: "alice-id",
        };
        let named = Named {
            id: Some("9"),
            link: None,
        };
        let read = present(3, 17);
        let decision = after_sending(request, Sent::Accepted(named), ReadBack::Share(&read));
        assert_eq!(decision, removing("9"));
        // As when `ShowLink` fails or does not reply.
        assert_eq!(link_not_given("9"), removing("9"));
    }

    #[test]
    fn a_removal_that_is_not_certain_leaves_the_share_to_be_checked() {
        let (gone, still) = (ShareById::Gone, present(0, 3));
        let decision = after_removal(Sent::Accepted(()), ReadBack::Share(&gone));
        assert_eq!(decision, only(Outcome::Failed));
        for (sent, read) in [
            (Sent::Accepted(()), ReadBack::Share(&still)),
            (Sent::Accepted(()), ReadBack::Failed),
            (Sent::NeverLeft, ReadBack::Failed),
            (Sent::Refused, ReadBack::Share(&still)),
            (Sent::Refused, ReadBack::Share(&gone)),
            (Sent::Unclear, ReadBack::Share(&gone)),
        ] {
            assert_eq!(after_removal(sent, read), only(Outcome::CheckShare));
        }
    }

    #[test]
    fn only_the_apis_own_answers_say_how_a_change_ended() {
        let accepted = ending(200, Some("200"));
        assert!(matches!(accepted, Sent::Accepted(())), "{accepted:?}");
        // The limit on new shares has an empty body.
        for (status, code) in [(429, None), (403, Some("403")), (404, Some("404"))] {
            let ended = ending(status, code);
            assert!(matches!(ended, Sent::Refused), "{status} {ended:?}");
        }
        for (status, code) in [
            (200, None),
            (200, Some("404")),
            (302, None),
            (403, None),
            (404, None),
            (404, Some("998")),
            (500, Some("996")),
            (503, None),
        ] {
            let ended = ending(status, code);
            assert!(matches!(ended, Sent::Unclear), "{status} {ended:?}");
        }
    }

    #[test]
    fn a_link_is_made_of_the_accounts_address_and_a_usable_token() {
        let token = "A".repeat(32);
        for (address, expected) in [
            (
                "https://cloud.example/remote.php/webdav",
                "https://cloud.example/index.php/s/",
            ),
            (
                "https://cloud.example:8443/my%20cloud/remote.php/dav/files/alice",
                "https://cloud.example:8443/my%20cloud/index.php/s/",
            ),
        ] {
            let engine = engine(address);
            for token in ["a", "Ab1-", &token] {
                let link = Link::new(&engine, Some(token)).unwrap();
                assert_eq!(link.address(), format!("{expected}{token}"));
                assert_eq!(format!("{link:?}"), "Link(..)");
            }
        }
    }

    #[test]
    fn an_unusable_token_or_address_gives_no_link() {
        let https = engine("https://cloud.example/remote.php/webdav");
        let long = "A".repeat(33);
        for token in [
            None,
            Some(""),
            Some(long.as_str()),
            Some("ab_c"),
            Some("a/b"),
            Some("a.b"),
            Some("a?b"),
            Some("é"),
        ] {
            assert_eq!(Link::new(&https, token), None, "{token:?}");
        }
        // `GetWebUrl` refuses an address that is not https.
        let http = engine("http://127.0.0.1:1/remote.php/webdav");
        assert_eq!(Link::new(&http, Some("Ab1")), None);
        // Not an address of Nextcloud.
        let other = engine("https://cloud.example/dav");
        assert_eq!(Link::new(&other, Some("Ab1")), None);
    }

    #[test]
    fn a_share_id_longer_than_the_drive_takes_is_not_new() {
        let read = present(0, 31);
        let long = "9".repeat(MAX_SHARE_ID + 1);
        let decision = post(person(Access::View), &long, ReadBack::Share(&read));
        assert_eq!(decision, only(Outcome::CheckShare));
    }
}
