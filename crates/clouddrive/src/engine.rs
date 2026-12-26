//! What the drive needs from a storage service.

use std::fmt;
use std::io::{self, Read, Write};

/// The remote's name for one version of a file. Opaque: only compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision(String);

impl Revision {
    pub fn new(revision: impl Into<String>) -> Self {
        Self(revision.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    Folder,
    File(Revision),
    /// A document without bytes, which only the service's own web page can
    /// open. It has no revision to sync.
    WebOnly,
}

/// One entry of a remote folder. The name is untrusted: the drive checks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteItem {
    pub name: String,
    pub kind: ItemKind,
    /// A file's size in bytes, `None` if the service does not tell.
    pub size: Option<u64>,
    /// When a file was last modified, in seconds since the Unix epoch, `None`
    /// if the service does not tell.
    pub modified: Option<i64>,
}

/// A file that a search found. Both are untrusted: the caller checks them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// Relative to the drive's root, as for the other calls.
    pub path: String,
    pub name: String,
}

/// A file among those changed last. Both are untrusted: the caller checks them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFile {
    /// Relative to the drive's root, as for the other calls.
    pub path: String,
    /// When it was last modified, in seconds since the Unix epoch.
    pub modified: i64,
}

/// An earlier version of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// The remote's name for it. Opaque and untrusted: the drive checks it.
    pub id: String,
    /// When its content was saved, in seconds since the Unix epoch.
    pub modified: i64,
    /// In bytes.
    pub size: u64,
}

/// Who a share is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareKind {
    Person,
    Group,
    /// Anybody who has its link.
    PublicLink,
    /// Any other, such as a chat room or a link sent by mail.
    Other,
}

/// What a share lets its recipient do with the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    View,
    Edit,
}

/// One share of a file. It has no link or token: those give access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub kind: ShareKind,
    pub access: Access,
    /// The recipient's name for people to read. Private and untrusted: the
    /// drive checks it.
    pub name: Option<String>,
}

/// A person or group of the server that a file could be shared with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipient {
    /// [`ShareKind::Person`] or [`ShareKind::Group`].
    pub kind: ShareKind,
    /// The server's id for it. Private and untrusted, as is the name: the
    /// drive checks both.
    pub id: String,
    /// Its name for people to read.
    pub name: String,
}

/// A share with what tells it apart from others, for changing or removing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedShare {
    /// The share's id, which is not a link token. Untrusted: the drive checks
    /// it, as it does the three texts.
    pub id: String,
    pub share: Share,
    /// What its creator called it, mostly for a public link.
    pub label: Option<String>,
    /// The display name of the person who made it.
    pub creator: String,
    /// In seconds since the Unix epoch.
    pub created: i64,
}

/// What decides whether a share may be changed or removed. All of it is
/// untrusted, and `None` where the server does not say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareDetails {
    pub listed: ListedShare,
    /// The share type of Nextcloud: `listed.share.kind` does not tell all
    /// apart.
    pub share_type: u32,
    /// The user id of who made the share.
    pub owner: Option<String>,
    /// The user id of who owns the file.
    pub file_owner: Option<String>,
    /// The id of the person or group it is with. `None` for a link, where the
    /// server has a secret there.
    pub recipient: Option<String>,
    /// The id of the file it is of.
    pub file: Option<String>,
    pub can_edit: bool,
    pub can_delete: bool,
    /// Whether those it is with may share the file on.
    pub can_share_on: bool,
}

/// What a share is now, as far as the checks after sending compare it (ADR
/// 0020, *After sending*). It has no link or token. All of it is untrusted,
/// and `None` where the server does not say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareState {
    /// The id of the file it is of.
    pub file: Option<String>,
    /// The share type of Nextcloud.
    pub share_type: u32,
    /// The id of the person or group it is with. `None` for any other share.
    pub recipient: Option<String>,
    /// Nextcloud's permission bits.
    pub permissions: u32,
    /// The user id of who made the share.
    pub owner: Option<String>,
}

/// The answer to asking for one share by its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareById {
    Present(ShareState),
    /// The service says itself that there is no such share. Anything less
    /// certain is an error.
    Gone,
}

/// A change of the shares on the service, with only what a person confirmed.
#[derive(Debug, Clone, Copy)]
pub enum ShareChange<'a> {
    /// A new share of the file at `path`. A public link has no recipient.
    Add {
        path: &'a str,
        kind: ShareKind,
        recipient: Option<&'a str>,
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

/// How sending a [`ShareChange`] ended.
#[derive(Debug, Clone, Copy)]
pub enum Sent<A> {
    /// The request never left, as the server could not be reached. A timeout
    /// or a lost connection after it left is [`Sent::Unclear`].
    NeverLeft,
    Refused,
    Accepted(A),
    /// No clear answer.
    Unclear,
}

/// What the answer to an accepted change names. Only that of a new share names
/// anything.
#[derive(Default, Clone)]
pub struct Made {
    pub id: Option<String>,
    /// Of a public link. It gives access, so `Debug` does not show it.
    pub token: Option<String>,
}

impl fmt::Debug for Made {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Made").field("id", &self.id).finish()
    }
}

#[derive(Debug)]
pub enum EngineError {
    /// The service cannot be reached; trying again later may work.
    Offline,
    /// No such file.
    NotFound,
    /// The remote file is not at the revision the call named.
    RevisionMismatch,
    /// The item has no bytes ([`ItemKind::WebOnly`]).
    WebOnly,
    /// This storage service cannot do what was asked.
    Unsupported,
    /// Reading or writing the local content the drive passed in failed.
    Local(io::Error),
    /// Anything else. The text may hold request details, so it never leaves
    /// the process: `Display` and the D-Bus service leave it out.
    Other(String),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Offline => f.write_str("the storage service cannot be reached"),
            Self::NotFound => f.write_str("the storage service has no such file"),
            Self::RevisionMismatch => f.write_str("the file changed on the storage service"),
            Self::WebOnly => f.write_str("the file can only be opened in the browser"),
            Self::Unsupported => f.write_str("the storage service cannot do this"),
            Self::Local(error) => write!(f, "local file: {error}"),
            Self::Other(_) => f.write_str("the storage service reported an error"),
        }
    }
}

impl std::error::Error for EngineError {}

/// A storage service. Paths are relative to the drive, with `/` between
/// components; `""` is the top folder. Calls may block, and the drive never
/// makes them on a D-Bus thread.
///
/// Only [`list`](Self::list) knows folders: to the other calls a folder is
/// [`EngineError::NotFound`].
///
/// For an [`ItemKind::WebOnly`] item [`revision`](Self::revision),
/// [`fetch`](Self::fetch), [`upload`](Self::upload),
/// [`versions`](Self::versions) and [`restore`](Self::restore) return [`EngineError::WebOnly`], and
/// [`web_url`](Self::web_url) works as for a file.
pub trait Engine: Send + Sync {
    fn list(&self, folder: &str) -> Result<Vec<RemoteItem>, EngineError>;

    /// The current revision of a file.
    fn revision(&self, path: &str) -> Result<Revision, EngineError>;

    /// Writes a file's content to `into` and returns the revision it had. A
    /// web-only item is refused before any byte is written.
    fn fetch(&self, path: &str, into: &mut dyn Write) -> Result<Revision, EngineError>;

    /// Stores a file and returns its new revision. `size` is the exact number
    /// of bytes to send: success means that all of them were read from
    /// `content` and stored, and no more. `replaces` is the
    /// revision being replaced, or `None` for a file that must not exist
    /// yet; otherwise nothing changes and the result is
    /// [`EngineError::RevisionMismatch`].
    fn upload(
        &self,
        path: &str,
        content: &mut dyn Read,
        size: u64,
        replaces: Option<&Revision>,
    ) -> Result<Revision, EngineError>;

    /// The address of a file's own page on the service, for a person signed in
    /// there (Drive `webViewLink`, Graph `webUrl`), or `None` if it has none.
    /// Asking must never create a sharing link or change permissions, and the
    /// address must not contain a credential.
    fn web_url(&self, path: &str) -> Result<Option<String>, EngineError>;

    /// The earlier versions of a file, in any order and without the current one,
    /// or `None` if the service offers no version history for it. An empty list
    /// means that it has a history but no earlier version. Read-only: asking
    /// must never create, restore or delete a version.
    fn versions(&self, path: &str) -> Result<Option<Vec<Version>>, EngineError>;

    /// The host name of the server in ASCII, with any port, for a person to
    /// read. `None` without a server.
    fn server_host(&self) -> Option<String> {
        None
    }

    /// The shares of a file, or `None` if the service offers no sharing for
    /// it. Read-only: asking must never create, change or remove a share.
    /// Works for a web-only item too.
    fn shares(&self, _path: &str) -> Result<Option<Vec<Share>>, EngineError> {
        Ok(None)
    }

    /// As [`shares`](Self::shares), with each share's id.
    fn listed_shares(&self, _path: &str) -> Result<Option<Vec<ListedShare>>, EngineError> {
        Ok(None)
    }

    /// People and groups of the server that match `query`, those that match
    /// exactly first, or `None` if the service offers no sharing. Read-only.
    fn find_recipients(&self, _query: &str) -> Result<Option<Vec<Recipient>>, EngineError> {
        Ok(None)
    }

    /// As [`listed_shares`](Self::listed_shares), with what decides whether
    /// each may be changed. Read-only.
    fn share_details(&self, _path: &str) -> Result<Option<Vec<ShareDetails>>, EngineError> {
        Ok(None)
    }

    /// The ids of all the shares of the account, of any file or folder, or
    /// `None` if the service offers no sharing. Untrusted: the drive checks
    /// them. Read-only.
    fn account_share_ids(&self) -> Result<Option<Vec<String>>, EngineError> {
        Ok(None)
    }

    /// The share with this id, which must be all digits. Read-only.
    fn share_by_id(&self, _id: &str) -> Result<ShareById, EngineError> {
        Err(EngineError::Unsupported)
    }

    /// The address of the public link with this token, made of the account's
    /// own address and never of one that the server gives, or `None` if the
    /// token cannot be used or the service has no such links. Sends nothing.
    /// The address gives access: it must not be logged or stored.
    fn public_link(&self, _token: &str) -> Option<String> {
        None
    }

    /// Sends one request that creates, changes or removes a share, and never
    /// sends it again. The only call here that changes a share.
    fn change_share(&self, _change: ShareChange) -> Sent<Made> {
        Sent::NeverLeft
    }

    /// The service's own id of a file, or `None` if it has none.
    fn file_id(&self, _path: &str) -> Result<Option<String>, EngineError> {
        Ok(None)
    }

    /// The service's id of the signed-in user, which can differ from the name
    /// used to sign in, or `None` if it has none.
    fn user_id(&self) -> Result<Option<String>, EngineError> {
        Ok(None)
    }

    /// Files whose name contains every word of `query`, in any order, at most
    /// `limit` of them, without regard to case if the service ignores it. Every
    /// character of a word is literal. Read-only. Should give up after a few
    /// seconds: a person is waiting, and later searches may wait for this one.
    ///
    /// `wanted` turns false when the drive is removed. An engine that sends
    /// more than one request asks before each further one, and then returns no
    /// hits instead.
    fn search(
        &self,
        _query: &str,
        _limit: usize,
        _wanted: &dyn Fn() -> bool,
    ) -> Result<Vec<SearchHit>, EngineError> {
        Err(EngineError::Unsupported)
    }

    /// The files that were modified last, the newest first, at most `limit` of
    /// them. Read-only, and as for [`search`](Self::search) it should give up
    /// after a few seconds and heed `wanted`.
    fn recent(
        &self,
        _limit: usize,
        _wanted: &dyn Fn() -> bool,
    ) -> Result<Vec<RecentFile>, EngineError> {
        Err(EngineError::Unsupported)
    }

    /// Makes the content of an earlier version, named by its id, that of a
    /// file still at `expected`; otherwise nothing changes and the result is
    /// [`EngineError::RevisionMismatch`]. The replaced content is kept as an
    /// earlier version. `None` if the service offers no version history for
    /// the file, and [`EngineError::NotFound`] for an id that
    /// [`versions`](Self::versions) does not list.
    fn restore(&self, path: &str, id: &str, expected: &Revision)
        -> Result<Option<()>, EngineError>;

    /// Deletes a file still at `replaces`. The sync core does not call this
    /// yet: a missing local file is a placeholder, not a deletion (ADR 0020).
    fn delete(&self, path: &str, replaces: &Revision) -> Result<(), EngineError>;
}
