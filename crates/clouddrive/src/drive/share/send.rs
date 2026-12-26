//! Sending a confirmed share change, and what follows it (ADR 0020, *After a
//! yes* and *After sending*). The service calls this only once a test has
//! turned sending on.

use std::sync::Arc;

use super::{is_share_id, unread, unusable, Asked};
use crate::drive::outcome::{
    after_removal, after_sending, link_not_given, Confirmed, Decision, Link, Named, Outcome,
    ReadBack, Request,
};
use crate::drive::{Drive, DriveError};
use crate::engine::{
    Access, EngineError, Made, Sent, ShareById, ShareChange, ShareKind, ShareState,
};

/// A request that may be sent now, with what was there just before it.
pub(crate) struct Prepared {
    asked: Arc<Asked>,
    before: Before,
}

enum Before {
    /// Of a new share: the ids of the account's shares, and its user id.
    New { ids: Vec<String>, user: String },
    /// The share to change or remove.
    Share(ShareState),
}

/// Where a sent request has got to.
pub(crate) struct After {
    pub(crate) outcome: Outcome,
    /// Whether to call `Warn`.
    pub(crate) warn: bool,
    /// A new public link and the id of its share, to give to `ShowLink`, or
    /// else to [withdraw](Drive::withdraw_share).
    pub(crate) link: Option<(String, Link)>,
}

impl After {
    fn nothing_sent() -> Self {
        Self {
            outcome: Outcome::Failed,
            warn: false,
            link: None,
        }
    }
}

impl Drive {
    /// The last reads before sending what `asked` was confirmed for, with the
    /// `ids` that [`Drive::recheck_share_request`] gave. Only reads; an error
    /// means that nothing may be sent.
    pub(crate) fn prepare_share(
        &self,
        asked: &Arc<Asked>,
        ids: Option<Vec<String>>,
    ) -> Result<Prepared, DriveError> {
        let before = match (&asked.share, ids) {
            (None, Some(ids)) => {
                let user = self
                    .contact(self.engine.user_id())
                    .map_err(unread)?
                    .ok_or_else(|| EngineError::Other("the user id cannot be learned".into()))?;
                Before::New { ids, user }
            }
            (Some(share), _) => {
                let now = self
                    .contact(self.engine.share_by_id(&share.listed.id))
                    .map_err(unread)?;
                let ShareById::Present(now) = now else {
                    return Err(DriveError::ShareChanged);
                };
                // It is what a refused request is compared with, so it must
                // be what the dialog showed.
                let edit = now.permissions & (2 | 4 | 8) != 0;
                if now.file != asked.file
                    || now.share_type != share.share_type
                    || now.recipient != share.recipient
                    || now.owner != share.owner
                    || edit != (share.listed.share.access == Access::Edit)
                    || (now.permissions & 16 != 0) != share.can_share_on
                {
                    return Err(DriveError::ShareChanged);
                }
                Before::Share(now)
            }
            (None, None) => return Err(unusable()),
        };
        Ok(Prepared {
            asked: asked.clone(),
            before,
        })
    }

    /// Sends the request, once, then checks what the server holds and removes
    /// a new share that grants more than was confirmed.
    pub(crate) fn send_share(&self, prepared: Prepared) -> After {
        let Prepared { asked, before } = prepared;
        // The recheck refuses a request without it.
        let file = asked.file.as_deref().unwrap_or_default();
        let confirmed = |access| Confirmed {
            file,
            kind: asked.kind,
            recipient: asked.recipient.as_ref().map(|(_, id)| id.as_str()),
            access,
        };
        let (change, request) = match (&before, &asked.share, asked.new_access) {
            (Before::New { ids, user }, _, Some(access)) => (
                ShareChange::Add {
                    path: asked.path.as_str(),
                    kind: asked.kind,
                    recipient: confirmed(access).recipient,
                    access,
                },
                Request::Post {
                    confirmed: confirmed(access),
                    before: ids,
                    user,
                },
            ),
            (Before::Share(old), Some(share), Some(access)) => (
                ShareChange::Change {
                    id: &share.listed.id,
                    access,
                },
                Request::Put {
                    confirmed: confirmed(access),
                    before: old,
                },
            ),
            (Before::Share(old), Some(share), None) => (
                ShareChange::Remove {
                    id: &share.listed.id,
                },
                Request::Delete { before: old },
            ),
            // `prepare_share` makes no other pair. Nothing is sent.
            _ => return After::nothing_sent(),
        };
        let sent = self.engine.change_share(change);
        let made = match &sent {
            Sent::Accepted(made) => made.clone(),
            _ => Made::default(),
        };
        let link = (asked.kind == ShareKind::PublicLink && asked.share.is_none())
            .then(|| Link::new(&*self.engine, made.token.as_deref()))
            .flatten();
        let named = Named {
            id: made.id.as_deref(),
            link: link.clone(),
        };
        let sent = match sent {
            Sent::NeverLeft => Sent::NeverLeft,
            Sent::Refused => Sent::Refused,
            Sent::Unclear => Sent::Unclear,
            Sent::Accepted(_) => Sent::Accepted(named),
        };
        // The id to read the share by, and the ids after a refused `POST`.
        let id = match &asked.share {
            Some(share) => Some(share.listed.id.as_str()),
            None => made.id.as_deref().filter(|id| is_share_id(id)),
        };
        let mut share = None;
        let mut ids = None;
        match (&sent, id) {
            (Sent::Refused, _) if asked.share.is_none() => {
                let listed = self.contact(self.engine.account_share_ids()).ok().flatten();
                ids = listed.filter(|ids| ids.iter().all(|id| is_share_id(id)));
            }
            (Sent::Accepted(_) | Sent::Refused, Some(id)) => share = self.read_share(id),
            _ => {}
        }
        let read = match (&share, &ids) {
            (Some(share), _) => ReadBack::Share(share),
            (_, Some(ids)) => ReadBack::Ids(ids),
            _ => ReadBack::Failed,
        };
        let decision = after_sending(request, sent, read);
        let link = made.id.zip(link);
        self.settle(decision, link)
    }

    /// Removes a new public link that nobody was given. `id` must be of the
    /// share that [`Drive::send_share`] gave the link of.
    pub(crate) fn withdraw_share(&self, id: &str) -> After {
        self.settle(link_not_given(id), None)
    }

    fn read_share(&self, id: &str) -> Option<ShareById> {
        self.contact(self.engine.share_by_id(id)).ok()
    }

    /// Removes what the decision says to remove, and gives the result.
    fn settle(&self, mut decision: Decision, link: Option<(String, Link)>) -> After {
        if let Some(id) = decision.remove.take() {
            let sent = self.engine.change_share(ShareChange::Remove { id: &id });
            let (sent, share) = match sent {
                Sent::Accepted(_) => (Sent::Accepted(()), self.read_share(&id)),
                _ => (Sent::Unclear, None),
            };
            let read = share.as_ref().map_or(ReadBack::Failed, ReadBack::Share);
            decision = after_removal(sent, read);
        }
        After {
            outcome: decision.outcome,
            warn: decision.warn,
            link: link.filter(|_| decision.outcome == Outcome::Success),
        }
    }
}
