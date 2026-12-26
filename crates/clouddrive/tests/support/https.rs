//! The WebDAV engine behind `https` public links.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use tuna_clouddrive::engine::{
    Engine, EngineError, ListedShare, Made, Recipient, RemoteItem, Revision, Sent, Share,
    ShareById, ShareChange, ShareDetails, Version,
};
use tuna_clouddrive::webdav::WebDav;

/// The WebDAV engine, whose test server speaks `http` only, with the `https`
/// public links that a real account has.
///
/// It keeps the method of every share change that was to be sent.
pub struct Https {
    webdav: WebDav,
    pub sent: Arc<Mutex<Vec<&'static str>>>,
}

impl Https {
    pub fn new(webdav: WebDav) -> Self {
        Self {
            webdav,
            sent: Arc::default(),
        }
    }
}

impl Engine for Https {
    fn list(&self, folder: &str) -> Result<Vec<RemoteItem>, EngineError> {
        self.webdav.list(folder)
    }
    fn revision(&self, path: &str) -> Result<Revision, EngineError> {
        self.webdav.revision(path)
    }
    fn fetch(&self, path: &str, into: &mut dyn Write) -> Result<Revision, EngineError> {
        self.webdav.fetch(path, into)
    }
    fn upload(
        &self,
        path: &str,
        content: &mut dyn Read,
        size: u64,
        replaces: Option<&Revision>,
    ) -> Result<Revision, EngineError> {
        self.webdav.upload(path, content, size, replaces)
    }
    fn web_url(&self, path: &str) -> Result<Option<String>, EngineError> {
        self.webdav.web_url(path)
    }
    fn versions(&self, path: &str) -> Result<Option<Vec<Version>>, EngineError> {
        self.webdav.versions(path)
    }
    fn server_host(&self) -> Option<String> {
        self.webdav.server_host()
    }
    fn shares(&self, path: &str) -> Result<Option<Vec<Share>>, EngineError> {
        self.webdav.shares(path)
    }
    fn listed_shares(&self, path: &str) -> Result<Option<Vec<ListedShare>>, EngineError> {
        self.webdav.listed_shares(path)
    }
    fn find_recipients(&self, query: &str) -> Result<Option<Vec<Recipient>>, EngineError> {
        self.webdav.find_recipients(query)
    }
    fn share_details(&self, path: &str) -> Result<Option<Vec<ShareDetails>>, EngineError> {
        self.webdav.share_details(path)
    }
    fn account_share_ids(&self) -> Result<Option<Vec<String>>, EngineError> {
        self.webdav.account_share_ids()
    }
    fn share_by_id(&self, id: &str) -> Result<ShareById, EngineError> {
        self.webdav.share_by_id(id)
    }
    fn public_link(&self, token: &str) -> Option<String> {
        let address = self.webdav.public_link(token)?;
        Some(address.replacen("http://", "https://", 1))
    }
    fn change_share(&self, change: ShareChange) -> Sent<Made> {
        self.sent.lock().unwrap().push(match change {
            ShareChange::Add { .. } => "POST",
            ShareChange::Change { .. } => "PUT",
            ShareChange::Remove { .. } => "DELETE",
        });
        self.webdav.change_share(change)
    }
    fn file_id(&self, path: &str) -> Result<Option<String>, EngineError> {
        self.webdav.file_id(path)
    }
    fn user_id(&self) -> Result<Option<String>, EngineError> {
        self.webdav.user_id()
    }
    fn restore(
        &self,
        path: &str,
        id: &str,
        expected: &Revision,
    ) -> Result<Option<()>, EngineError> {
        self.webdav.restore(path, id, expected)
    }
    fn delete(&self, path: &str, expected: &Revision) -> Result<(), EngineError> {
        self.webdav.delete(path, expected)
    }
}
