//! The portal's decisions, apart from the bus: who may see the identity,
//! what a reply holds, and what `SignIn` hands the browser.

use std::collections::HashMap;
use std::future::Future;

use crate::caller::Caller;

/// The reply fields that may exist. Anything else, above all a token or a
/// private key, is never put in a reply: [`Portal`] builds replies only
/// from these.
pub const IDENTITY_FIELDS: [&str; 5] = [
    "user-id",
    "display-name",
    "avatar",
    "homeserver-url",
    "p2panda-key",
];
pub const COLLABORATOR_FIELDS: [&str; 3] = ["user-id", "display-name", "verified"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub user_id: String,
    pub display_name: String,
    pub avatar: String,
    pub homeserver_url: String,
    pub p2panda_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collaborator {
    pub user_id: String,
    pub display_name: String,
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortalError {
    /// The user said no, or has revoked the grant.
    Denied,
    /// There is no account to speak for.
    NoAccount,
    Failed(String),
}

impl std::fmt::Display for PortalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied => f.write_str("access to the identity was denied"),
            Self::NoAccount => f.write_str("no account is signed in"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

/// What the browser sign-in is prefilled with (MSC4198 `login_hint`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInHint {
    pub app_id: String,
    pub homeserver_url: String,
    /// `mxid:@user:server`, the MSC4198 form.
    pub login_hint: String,
}

pub type Fut<'a, T> = std::pin::Pin<Box<dyn Future<Output = Result<T, PortalError>> + Send + 'a>>;

/// The host side the portal stands on.
pub trait Backend: Send + Sync + 'static {
    /// `org.tunaos.Identity1`, never carrying a token.
    fn identity(&self) -> Fut<'_, Identity>;
    /// One person by Matrix id or p2panda key, if known.
    fn resolve(&self, query: &str) -> Fut<'_, Option<Collaborator>>;
    /// The permission store's verdict for `app`: `None` means ask.
    fn grant(&self, app: &str) -> Fut<'_, Option<bool>>;
    fn set_grant(&self, app: &str, allow: bool) -> Fut<'_, ()>;
    /// The shell's consent dialog. `None` means no dialog could ask, so
    /// there is no verdict to remember; `Some` is the user's answer.
    fn consent(&self, app: &str) -> Fut<'_, Option<bool>>;
    /// Open the browser sign-in for the app's own device.
    fn open_sign_in(&self, hint: SignInHint) -> Fut<'_, ()>;
}

pub struct Portal<B> {
    backend: B,
}

impl<B: Backend> Portal<B> {
    pub fn new(backend: B) -> Self {
        Self { backend }
    }

    /// Allowed, asking once if the store has no verdict. Host callers are
    /// the user's own processes and are not asked.
    async fn authorize(&self, caller: &Caller) -> Result<(), PortalError> {
        let Caller::Flatpak(app) = caller else {
            return Ok(());
        };
        match self.backend.grant(app).await? {
            Some(true) => Ok(()),
            Some(false) => Err(PortalError::Denied),
            None => {
                let answer = self.backend.consent(app).await?;
                // Only a verdict the user gave is remembered.
                if let Some(allow) = answer {
                    self.backend.set_grant(app, allow).await?;
                }
                if answer == Some(true) {
                    Ok(())
                } else {
                    Err(PortalError::Denied)
                }
            }
        }
    }

    pub async fn get_identity(
        &self,
        caller: &Caller,
    ) -> Result<HashMap<&'static str, String>, PortalError> {
        self.authorize(caller).await?;
        let id = self.backend.identity().await?;
        Ok(HashMap::from([
            ("user-id", id.user_id),
            ("display-name", id.display_name),
            ("avatar", id.avatar),
            ("homeserver-url", id.homeserver_url),
            ("p2panda-key", id.p2panda_key),
        ]))
    }

    /// The reply has one entry per query, in order. A person who is not
    /// known gets an entry with an empty user id, an empty display name and
    /// `verified` false.
    pub async fn resolve_collaborators(
        &self,
        caller: &Caller,
        queries: &[String],
    ) -> Result<Vec<(String, String, bool)>, PortalError> {
        self.authorize(caller).await?;
        // Bounded: one app cannot make the host resolve without limit.
        if queries.len() > 256 {
            return Err(PortalError::Failed("too many collaborators".into()));
        }
        let mut out = Vec::with_capacity(queries.len());
        for query in queries {
            out.push(match self.backend.resolve(query).await? {
                Some(c) => (c.user_id, c.display_name, c.verified),
                None => (String::new(), String::new(), false),
            });
        }
        Ok(out)
    }

    /// Opens the browser prefilled. The browser's page is the consent, so
    /// no grant is needed; nothing comes back.
    pub async fn sign_in(&self, caller: &Caller, hint: &str) -> Result<(), PortalError> {
        let app_id = match caller {
            Caller::Flatpak(app) => app.clone(),
            Caller::Host => return Err(PortalError::Failed("SignIn is for sandboxed apps".into())),
        };
        let identity = self.backend.identity().await?;
        let user = if hint.is_empty() {
            &identity.user_id
        } else {
            hint
        };
        if !valid_user_id(user) {
            return Err(PortalError::Failed(
                "the hint is not a Matrix user id".into(),
            ));
        }
        self.backend
            .open_sign_in(SignInHint {
                app_id,
                homeserver_url: identity.homeserver_url,
                login_hint: format!("mxid:{user}"),
            })
            .await
    }
}

fn valid_user_id(id: &str) -> bool {
    id.len() <= 255
        && id.starts_with('@')
        && id.contains(':')
        && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    pub const TOKEN: &str = "mat_secret-access-token";
    pub const PRIVATE: &str = "private-key-seed";

    #[derive(Default)]
    pub struct Fake {
        pub grants: Mutex<HashMap<String, bool>>,
        pub answer: bool,
        /// No dialog available: consent returns `None`.
        pub no_dialog: bool,
        pub asked: Mutex<u32>,
        pub opened: Mutex<Vec<SignInHint>>,
    }

    impl Backend for Fake {
        fn identity(&self) -> Fut<'_, Identity> {
            Box::pin(async {
                Ok(Identity {
                    user_id: "@alice:example.org".into(),
                    display_name: "Alice".into(),
                    avatar: "mxc://example.org/a".into(),
                    homeserver_url: "https://example.org".into(),
                    p2panda_key: "ab12".into(),
                })
            })
        }
        fn resolve(&self, query: &str) -> Fut<'_, Option<Collaborator>> {
            let known = query == "@bob:example.org";
            Box::pin(async move {
                Ok(known.then(|| Collaborator {
                    user_id: "@bob:example.org".into(),
                    display_name: "Bob".into(),
                    verified: true,
                }))
            })
        }
        fn grant(&self, app: &str) -> Fut<'_, Option<bool>> {
            let v = self.grants.lock().unwrap().get(app).copied();
            Box::pin(async move { Ok(v) })
        }
        fn set_grant(&self, app: &str, allow: bool) -> Fut<'_, ()> {
            self.grants.lock().unwrap().insert(app.into(), allow);
            Box::pin(async { Ok(()) })
        }
        fn consent(&self, _app: &str) -> Fut<'_, Option<bool>> {
            *self.asked.lock().unwrap() += 1;
            let a = (!self.no_dialog).then_some(self.answer);
            Box::pin(async move { Ok(a) })
        }
        fn open_sign_in(&self, hint: SignInHint) -> Fut<'_, ()> {
            self.opened.lock().unwrap().push(hint);
            Box::pin(async { Ok(()) })
        }
    }

    fn app() -> Caller {
        Caller::Flatpak("org.example.Letters".into())
    }

    fn run<T>(f: impl Future<Output = T>) -> T {
        futures_lite::future::block_on(f)
    }

    #[test]
    fn resolve_rejects_more_than_256_queries() {
        let portal = Portal::new(Fake {
            answer: true,
            ..Default::default()
        });
        let q = |n: usize| vec!["@bob:example.org".to_string(); n];
        assert!(matches!(
            run(portal.resolve_collaborators(&app(), &q(257))),
            Err(PortalError::Failed(_))
        ));
        assert_eq!(
            run(portal.resolve_collaborators(&app(), &q(256)))
                .unwrap()
                .len(),
            256
        );
    }

    #[test]
    fn identity_after_consent_then_nothing_after_revocation() {
        let portal = Portal::new(Fake {
            answer: true,
            ..Default::default()
        });
        let id = run(portal.get_identity(&app())).unwrap();
        assert_eq!(id["user-id"], "@alice:example.org");
        // The grant is remembered: the second call does not ask again.
        run(portal.get_identity(&app())).unwrap();
        assert_eq!(*portal.backend.asked.lock().unwrap(), 1);
        // Settings revokes it.
        run(portal.backend.set_grant("org.example.Letters", false)).unwrap();
        assert_eq!(run(portal.get_identity(&app())), Err(PortalError::Denied));
        assert_eq!(
            run(portal.resolve_collaborators(&app(), &["@bob:example.org".into()])),
            Err(PortalError::Denied)
        );
    }

    #[test]
    fn refusal_is_remembered() {
        let portal = Portal::new(Fake::default());
        assert_eq!(run(portal.get_identity(&app())), Err(PortalError::Denied));
        assert_eq!(run(portal.get_identity(&app())), Err(PortalError::Denied));
        assert_eq!(*portal.backend.asked.lock().unwrap(), 1);
    }

    #[test]
    fn resolves_in_order_and_marks_the_unknown() {
        let portal = Portal::new(Fake {
            answer: true,
            ..Default::default()
        });
        let got = run(portal.resolve_collaborators(
            &app(),
            &["@zed:example.org".into(), "@bob:example.org".into()],
        ))
        .unwrap();
        assert_eq!(got[0], (String::new(), String::new(), false));
        assert_eq!(got[1], ("@bob:example.org".into(), "Bob".into(), true));
    }

    #[test]
    fn sign_in_prefills_the_hint_and_needs_no_grant() {
        let portal = Portal::new(Fake::default());
        run(portal.sign_in(&app(), "")).unwrap();
        run(portal.sign_in(&app(), "@carol:example.org")).unwrap();
        let opened = portal.backend.opened.lock().unwrap();
        assert_eq!(opened[0].login_hint, "mxid:@alice:example.org");
        assert_eq!(opened[0].homeserver_url, "https://example.org");
        assert_eq!(opened[1].login_hint, "mxid:@carol:example.org");
        assert_eq!(*portal.backend.asked.lock().unwrap(), 0);
        drop(opened);
        assert!(run(portal.sign_in(&app(), "not a user")).is_err());
        assert!(run(portal.sign_in(&Caller::Host, "")).is_err());
    }

    #[test]
    fn no_reply_carries_a_token_or_private_key() {
        let portal = Portal::new(Fake {
            answer: true,
            ..Default::default()
        });
        let id = run(portal.get_identity(&app())).unwrap();
        let mut keys: Vec<_> = id.keys().copied().collect();
        keys.sort_unstable();
        let mut want = IDENTITY_FIELDS.to_vec();
        want.sort_unstable();
        assert_eq!(keys, want);
        let all = format!(
            "{id:?}{:?}",
            run(portal.resolve_collaborators(&app(), &["@bob:example.org".into()])).unwrap()
        );
        assert!(!all.contains(TOKEN) && !all.contains(PRIVATE));
        for field in IDENTITY_FIELDS.iter().chain(COLLABORATOR_FIELDS.iter()) {
            assert!(!field.contains("token") && !field.contains("private"));
        }
    }

    #[test]
    fn refusal_without_a_dialog_is_not_remembered() {
        let portal = Portal::new(Fake {
            no_dialog: true,
            ..Fake::default()
        });
        let caller = Caller::Flatpak("org.example.App".into());
        let r = run(portal.get_identity(&caller));
        assert!(matches!(r, Err(PortalError::Denied)));
        assert!(portal.backend.grants.lock().unwrap().is_empty());
    }

    #[test]
    fn a_users_refusal_is_remembered() {
        let portal = Portal::new(Fake::default());
        let caller = Caller::Flatpak("org.example.App".into());
        assert!(run(portal.get_identity(&caller)).is_err());
        assert_eq!(
            portal.backend.grants.lock().unwrap().get("org.example.App"),
            Some(&false)
        );
    }
}
