//! What a share request is checked against before a person could be asked (ADR
//! 0020, *Confirming a share change*). Everything here only reads: nothing
//! creates, changes or removes a share.

mod send;

use std::collections::BTreeSet;

use zbus::Variant as Value;

use super::{
    breaks_text, is_invisible, lock, parse, Drive, DriveError, ItemState, MAX_SHARE_ID,
    MAX_SHARE_NAME,
};
use crate::engine::{Access, EngineError, ListedShare, Recipient, ShareDetails, ShareKind};
use crate::service::Values;
use crate::tree::RelPath;

/// A change that a caller asks for. The access of a new or changed share is
/// only shown to the person, so no rule here depends on it.
#[derive(Debug, Clone, Copy)]
pub enum ShareRequest<'a> {
    /// A new share with a person or a group of the server, by its id.
    Add {
        kind: ShareKind,
        recipient: &'a str,
        access: Access,
    },
    Change {
        id: &'a str,
        access: Access,
    },
    Remove {
        id: &'a str,
    },
}

/// What a dialog says about a request that passed the rules, from the drive's
/// records and the server's answers.
#[derive(Debug)]
pub(crate) struct Asked {
    operation: &'static str,
    path: RelPath,
    host: Option<String>,
    kind: ShareKind,
    /// The display name and id of a person or group.
    recipient: Option<(String, String)>,
    new_access: Option<Access>,
    share: Option<ShareDetails>,
    /// The server's id of the file.
    file: Option<String>,
}

fn wire(access: Access) -> &'static str {
    match access {
        Access::View => "view",
        Access::Edit => "edit",
    }
}

impl Asked {
    /// The `a{sv}` of `Confirm` for the drive of this name, with exactly the
    /// keys of ADR 0020. `None` without a server to name.
    pub(crate) fn values(&self, drive: &str) -> Result<Option<Values>, DriveError> {
        let path = self.path.as_str();
        let file_name = path.rsplit('/').next().unwrap_or(path);
        if !is_plain(file_name) || !is_plain(drive) || path.contains(breaks_text) {
            return Err(DriveError::UnsupportedShare);
        }
        let Some(host) = self.host.clone() else {
            return Ok(None);
        };
        let kind = match self.kind {
            ShareKind::Person => "person",
            ShareKind::Group => "group",
            ShareKind::PublicLink => "public-link",
            ShareKind::Other => return Err(DriveError::UnsupportedShare),
        };
        let mut values = Values::from([
            ("operation", Value::from(self.operation)),
            ("recipient-kind", Value::from(kind)),
            ("file-name", Value::from(shown(file_name))),
            ("path", Value::from(shown(path))),
            ("drive", Value::from(shown(drive))),
            ("host", Value::from(host)),
        ]);
        if let Some((name, id)) = &self.recipient {
            values.insert("recipient-name", Value::from(shown(name)));
            values.insert("recipient-id", Value::from(id.clone()));
        }
        if let Some(access) = self.new_access {
            values.insert("new-access", Value::from(wire(access)));
        }
        if let Some(share) = &self.share {
            let listed = &share.listed;
            values.insert("access", Value::from(wire(listed.share.access)));
            values.insert("creator-name", Value::from(shown(&listed.creator)));
            let creator = share.owner.clone().unwrap_or_default();
            values.insert("creator-id", Value::from(creator));
            if self.kind == ShareKind::PublicLink {
                let label = shown(listed.label.as_deref().unwrap_or_default());
                values.insert("link-label", Value::from(label));
                values.insert("created", Value::from(listed.created));
            } else {
                values.insert("can-share-on", Value::from(share.can_share_on));
            }
        }
        Ok(Some(values))
    }

    /// Whether this would let a public link that is there edit the file.
    /// Nextcloud does so without the password or expiry that it enforces on a
    /// new link (ADR 0020), so this is never sent.
    pub(crate) fn changes_link_to_edit(&self) -> bool {
        self.share.is_some()
            && self.kind == ShareKind::PublicLink
            && self.new_access == Some(Access::Edit)
    }

    /// The `a{sv}` of `Warn`.
    pub(crate) fn warning(&self) -> Values {
        let path = self.path.as_str();
        let file_name = path.rsplit('/').next().unwrap_or(path);
        Values::from([("file-name", Value::from(shown(file_name)))])
    }

    /// The request that this was asked for.
    fn request(&self) -> Result<ShareRequest<'_>, DriveError> {
        Ok(match (&self.share, self.new_access) {
            (Some(share), Some(access)) => ShareRequest::Change {
                id: &share.listed.id,
                access,
            },
            (Some(share), None) => ShareRequest::Remove {
                id: &share.listed.id,
            },
            (None, Some(access)) => ShareRequest::Add {
                kind: self.kind,
                recipient: self.recipient.as_ref().map_or("", |(_, id)| id),
                access,
            },
            (None, None) => return Err(DriveError::InvalidRequest),
        })
    }
}

/// `text` as it would be shown to a person.
fn shown(text: &str) -> String {
    text.chars()
        .map(|c| if is_invisible(c) { '\u{fffd}' } else { c })
        .collect()
}

/// Whether a name or an id is short enough and on one line.
fn is_plain(text: &str) -> bool {
    text.len() <= MAX_SHARE_NAME && !text.contains(breaks_text)
}

/// Whether an id of a person or group can be shown exactly as it is.
fn is_clean_id(id: &str) -> bool {
    !id.trim().is_empty() && is_plain(id) && !id.contains(is_invisible)
}

fn unusable() -> DriveError {
    // Repeats nothing of the server's.
    EngineError::Other("the server gives an unusable id or name".into()).into()
}

impl Drive {
    /// Applies every rule that refuses a request without asking the person.
    /// Success gives what to ask the person, changes nothing and is no
    /// permission to change anything.
    pub(crate) fn check_share_request(
        &self,
        path: &str,
        request: ShareRequest,
    ) -> Result<Asked, DriveError> {
        self.check_request(path, request, false)
    }

    /// The reads after a yes and before sending (ADR 0020, *After a yes*):
    /// applies the rules again and compares with `asked`, the dialog of the
    /// drive of this name. Before what would be a `POST`, gives the ids of all
    /// the account's shares. Only reads, as [`Self::check_share_request`].
    pub(crate) fn recheck_share_request(
        &self,
        asked: &Asked,
        drive: &str,
    ) -> Result<Option<Vec<String>>, DriveError> {
        let request = asked.request()?;
        let now = match self.check_request(asked.path.as_str(), request, true) {
            Ok(now) => now,
            // The file, share or recipient is gone or no longer as it was.
            Err(
                DriveError::NotFound
                | DriveError::NoShare
                | DriveError::UnsupportedShare
                | DriveError::Unsynced,
            ) => return Err(DriveError::ShareChanged),
            Err(DriveError::NoSharing) => return Err(no_sharing()),
            Err(error) => return Err(error),
        };
        let (Some(file), Some(file_now)) = (&asked.file, &now.file) else {
            return Err(no_file_id());
        };
        if file != file_now || asked.values(drive)? != now.values(drive)? {
            return Err(DriveError::ShareChanged);
        }
        if !matches!(request, ShareRequest::Add { .. }) {
            return Ok(None);
        }
        let ids = self
            .contact(self.engine.account_share_ids())
            // A 404 of the whole list says nothing about the file.
            .map_err(unread)?
            .ok_or_else(no_sharing)?;
        if !ids.iter().all(|id| is_share_id(id)) {
            return Err(unusable());
        }
        Ok(Some(ids))
    }

    fn check_request(
        &self,
        path: &str,
        request: ShareRequest,
        after_yes: bool,
    ) -> Result<Asked, DriveError> {
        parse(path)?;
        // Before anything is asked of the server.
        match request {
            ShareRequest::Add {
                kind, recipient, ..
            } => match kind {
                ShareKind::PublicLink if recipient.is_empty() => {}
                ShareKind::Person | ShareKind::Group if !recipient.is_empty() => {
                    if !is_clean_id(recipient) {
                        return Err(DriveError::UnsupportedShare);
                    }
                }
                _ => return Err(DriveError::InvalidRequest),
            },
            ShareRequest::Change { id, .. } | ShareRequest::Remove { id } => {
                if !is_share_id(id) {
                    return Err(DriveError::NoShare);
                }
            }
        }
        let path = self.shareable(path)?;
        match self.state(path.as_str())? {
            ItemState::Synced | ItemState::OnlineOnly => {}
            ItemState::Folder => return Err(DriveError::NotFound),
            _ => return Err(DriveError::Unsynced),
        }
        // Also that the server has a file there, not a folder.
        let file = self.contact(self.engine.file_id(path.as_str()))?;
        let shares = self
            .contact(self.engine.share_details(path.as_str()))?
            .ok_or(DriveError::NoSharing)?;
        if !are_usable(shares.iter().map(|share| &share.listed)) {
            return Err(unusable());
        }
        let asked = |operation, kind, new_access| Asked {
            operation,
            path: path.clone(),
            host: self.engine.server_host(),
            kind,
            recipient: None,
            new_access,
            share: None,
            file: file.clone(),
        };
        match request {
            ShareRequest::Add {
                kind: kind @ ShareKind::PublicLink,
                access,
                ..
            } => Ok(asked("share", kind, Some(access))),
            ShareRequest::Add {
                kind,
                recipient,
                access,
            } => {
                let found = self.sharees(recipient)?;
                let listed = |sharee: &Recipient| sharee.kind == kind && sharee.id == recipient;
                let found = found.into_iter().find(listed);
                let found = found.ok_or(DriveError::UnsupportedShare)?;
                Ok(Asked {
                    recipient: Some((found.name, found.id)),
                    ..asked("share", kind, Some(access))
                })
            }
            ShareRequest::Change { id, access } => {
                let share =
                    self.check_listed(&shares, file.as_deref(), id, after_yes, |share| {
                        share.can_edit
                    })?;
                Ok(existing(
                    asked("change", share.listed.share.kind, Some(access)),
                    share,
                ))
            }
            ShareRequest::Remove { id } => {
                let share =
                    self.check_listed(&shares, file.as_deref(), id, after_yes, |share| {
                        share.can_delete
                    })?;
                Ok(existing(
                    asked("remove", share.listed.share.kind, None),
                    share,
                ))
            }
        }
    }

    /// The rules for which shares a change or a removal takes.
    fn check_listed<'s>(
        &self,
        shares: &'s [ShareDetails],
        file: Option<&str>,
        id: &str,
        after_yes: bool,
        allowed: fn(&ShareDetails) -> bool,
    ) -> Result<&'s ShareDetails, DriveError> {
        let share = shares.iter().find(|share| share.listed.id == id);
        let share = share.ok_or(DriveError::NoShare)?;
        let (Some(file), Some(of)) = (file, share.file.as_deref()) else {
            // After a yes, what cannot be read is not a change.
            return Err(if after_yes {
                no_file_id()
            } else {
                DriveError::UnsupportedShare
            });
        };
        if file != of {
            return Err(DriveError::NoShare);
        }
        if !matches!(share.share_type, 0 | 1 | 3) || !allowed(share) {
            return Err(DriveError::UnsupportedShare);
        }
        let user = match self.contact(self.engine.user_id()) {
            Ok(Some(user)) => user,
            // After a yes, what cannot be read is not a change.
            Err(error) if after_yes => return Err(unread(error)),
            Ok(None) if after_yes => {
                return Err(EngineError::Other("the user id cannot be learned".into()).into())
            }
            // Whatever keeps it from being learned.
            _ => return Err(DriveError::UnsupportedShare),
        };
        let owners = [&share.owner, &share.file_owner];
        if !owners
            .into_iter()
            .any(|owner| owner.as_deref() == Some(&user))
        {
            return Err(DriveError::UnsupportedShare);
        }
        // The dialog names who made the share.
        if !share.owner.as_deref().is_some_and(is_clean_id) {
            return Err(DriveError::UnsupportedShare);
        }
        match share.share_type {
            // A link is told apart only by what the dialog shows of it.
            3 => {
                let seen = |share: &ShareDetails| {
                    // Spaces around a text are not seen.
                    let text = |text: &str| shown(text).trim().to_owned();
                    let label = text(share.listed.label.as_deref().unwrap_or_default());
                    let creator = text(&share.listed.creator);
                    let owner = share.owner.as_deref().map(text);
                    (label, creator, owner, share.listed.created)
                };
                let twin =
                    |other: &&ShareDetails| other.share_type == 3 && seen(other) == seen(share);
                if shares.iter().filter(twin).count() > 1 {
                    return Err(DriveError::UnsupportedShare);
                }
            }
            kind => {
                let recipient = share.recipient.as_deref();
                let own = kind == 0 && recipient == Some(&user);
                if own || !recipient.is_some_and(is_clean_id) {
                    return Err(DriveError::UnsupportedShare);
                }
            }
        }
        Ok(share)
    }

    /// The path of a file whose shares can be asked for.
    pub(super) fn shareable(&self, path: &str) -> Result<RelPath, DriveError> {
        let path = parse(path)?;
        let folder = lock(&self.records)
            .keys()
            .any(|file| file.parents().any(|parent| parent == path));
        if folder {
            return Err(DriveError::NotFound);
        }
        Ok(path)
    }
}

/// A failed read of what is not the file, so that its "not found" does not
/// pass for a file that is gone.
fn unread(error: EngineError) -> DriveError {
    match error {
        EngineError::NotFound => EngineError::Other("the server cannot be read".into()).into(),
        error => error.into(),
    }
}

/// After a yes, an id of the file that is not given is a read that failed.
fn no_file_id() -> DriveError {
    EngineError::Other("the server gives no id of the file".into()).into()
}

/// After a yes, sharing that is gone is a read that failed.
fn no_sharing() -> DriveError {
    EngineError::Other("the server no longer offers sharing".into()).into()
}

/// `asked` about a share that the server has, one of a person or group by the
/// server's name and id.
fn existing(asked: Asked, share: &ShareDetails) -> Asked {
    let name = share.listed.share.name.clone().unwrap_or_default();
    let recipient = share.recipient.clone().map(|id| (name, id));
    Asked {
        recipient,
        share: Some(share.clone()),
        ..asked
    }
}

/// Whether a share's id can go into an address.
pub(super) fn is_share_id(id: &str) -> bool {
    (1..=MAX_SHARE_ID).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
}

/// Whether every share has usable names and an id of its own that can go into
/// an address. Two shares with one id cannot be told apart.
pub(super) fn are_usable<'a>(shares: impl IntoIterator<Item = &'a ListedShare>) -> bool {
    let mut seen = BTreeSet::new();
    shares.into_iter().all(|listed| {
        let texts = [
            listed.share.name.as_deref(),
            listed.label.as_deref(),
            Some(listed.creator.as_str()),
        ];
        is_share_id(&listed.id)
            && seen.insert(listed.id.as_str())
            && !listed.creator.is_empty()
            && texts.into_iter().flatten().all(is_plain)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_that_reorder_text_or_are_not_seen_are_shown_as_replacements() {
        for c in "\u{ad}\u{61c}\u{200b}\u{200e}\u{202e}\u{2066}\u{feff}\u{fe0f}\u{e0041}".chars() {
            assert_eq!(shown(&format!("a{c}b")), "a\u{fffd}b", "{c:?}");
            assert!(!is_clean_id(&format!("a{c}b")), "{c:?}");
        }
        assert_eq!(shown("Zoë 山田 🎈"), "Zoë 山田 🎈");
        assert!(is_clean_id("zoë@example.test"));
    }

    #[test]
    fn a_file_or_drive_name_that_breaks_text_is_not_shown() {
        let asked = |path: &str| Asked {
            operation: "share",
            path: parse(path).unwrap(),
            host: Some("cloud.example".into()),
            kind: ShareKind::PublicLink,
            recipient: None,
            new_access: Some(Access::View),
            share: None,
            file: None,
        };
        let long = "x".repeat(MAX_SHARE_NAME + 1);
        for path in ["a\nb", "a\u{2028}/b", &long] {
            assert!(asked(path).values("Drive").is_err(), "{path:?}");
        }
        assert!(asked("a").values("Dr\u{2029}ive").is_err());
        let values = asked("d\u{200b}/a").values("Drive").unwrap().unwrap();
        assert_eq!(values["path"], Value::from("d\u{fffd}/a"));
    }
}
