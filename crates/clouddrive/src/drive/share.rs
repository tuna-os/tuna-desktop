//! What a share request is checked against before a person could be asked (ADR
//! 0020, *Confirming a share change*). Everything here only reads: nothing
//! creates, changes or removes a share.

use std::collections::BTreeSet;

use super::{
    breaks_text, is_invisible, lock, parse, Drive, DriveError, ItemState, MAX_SHARE_ID,
    MAX_SHARE_NAME,
};
use crate::engine::{Access, EngineError, ListedShare, Recipient, ShareDetails, ShareKind};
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
    /// Success changes nothing and is no permission to change anything.
    pub fn check_share_request(&self, path: &str, request: ShareRequest) -> Result<(), DriveError> {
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
        match request {
            ShareRequest::Add {
                kind: ShareKind::PublicLink,
                ..
            } => Ok(()),
            ShareRequest::Add {
                kind, recipient, ..
            } => {
                let found = self.sharees(recipient)?;
                let listed = |sharee: &Recipient| sharee.kind == kind && sharee.id == recipient;
                if found.iter().any(listed) {
                    Ok(())
                } else {
                    Err(DriveError::UnsupportedShare)
                }
            }
            ShareRequest::Change { id, .. } => {
                self.check_listed(&shares, file.as_deref(), id, |share| share.can_edit)
            }
            ShareRequest::Remove { id } => {
                self.check_listed(&shares, file.as_deref(), id, |share| share.can_delete)
            }
        }
    }

    /// The rules for which shares a change or a removal takes.
    fn check_listed(
        &self,
        shares: &[ShareDetails],
        file: Option<&str>,
        id: &str,
        allowed: fn(&ShareDetails) -> bool,
    ) -> Result<(), DriveError> {
        let share = shares.iter().find(|share| share.listed.id == id);
        let share = share.ok_or(DriveError::NoShare)?;
        let (Some(file), Some(of)) = (file, share.file.as_deref()) else {
            return Err(DriveError::UnsupportedShare);
        };
        if file != of {
            return Err(DriveError::NoShare);
        }
        if !matches!(share.share_type, 0 | 1 | 3) || !allowed(share) {
            return Err(DriveError::UnsupportedShare);
        }
        // Whatever keeps it from being learned.
        let user = self.contact(self.engine.user_id());
        let Ok(Some(user)) = user else {
            return Err(DriveError::UnsupportedShare);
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
        Ok(())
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

/// Whether a share's id can go into an address.
fn is_share_id(id: &str) -> bool {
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
}
