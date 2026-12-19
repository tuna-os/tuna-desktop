//! The backend the binary runs today: it speaks for nobody and asks nobody.
//!
//! No shell consent dialog, permission store or identity service is wired
//! in yet, so every sandboxed app is refused and `GetIdentity` has no
//! account to report. Failing closed keeps the service safe to activate
//! while those pieces land.

use crate::core::{Backend, Collaborator, Fut, Identity, PortalError, SignInHint};

#[derive(Debug, Default)]
pub struct HostBackend;

impl Backend for HostBackend {
    fn identity(&self) -> Fut<'_, Identity> {
        Box::pin(async { Err(PortalError::NoAccount) })
    }
    fn resolve(&self, _query: &str) -> Fut<'_, Option<Collaborator>> {
        Box::pin(async { Ok(None) })
    }
    fn grant(&self, _app: &str) -> Fut<'_, Option<bool>> {
        Box::pin(async { Ok(Some(false)) })
    }
    fn set_grant(&self, _app: &str, _allow: bool) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn consent(&self, _app: &str) -> Fut<'_, bool> {
        Box::pin(async { Ok(false) })
    }
    fn open_sign_in(&self, _hint: SignInHint) -> Fut<'_, ()> {
        Box::pin(async { Err(PortalError::NoAccount) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caller::Caller;
    use crate::core::Portal;

    #[test]
    fn host_backend_refuses_every_sandboxed_app() {
        let portal = Portal::new(HostBackend);
        let app = Caller::Flatpak("org.example.App".into());
        let r = futures_lite::future::block_on(portal.get_identity(&app));
        assert_eq!(r.unwrap_err(), PortalError::Denied);
        let r = futures_lite::future::block_on(portal.resolve_collaborators(&app, &[]));
        assert_eq!(r.unwrap_err(), PortalError::Denied);
    }
}
