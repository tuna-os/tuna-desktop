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
    /// The app's own OAuth authorization request, already carrying
    /// `login_hint`: this is what the browser opens.
    pub authorization_url: String,
    /// `mxid:@user:server`, the MSC4198 form, or an account address as it
    /// is.
    pub login_hint: String,
}

pub type Fut<'a, T> = std::pin::Pin<Box<dyn Future<Output = Result<T, PortalError>> + Send + 'a>>;

/// What a person consents to. Each is asked and stored per app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Grant {
    /// Seeing who the person is.
    Identity,
    /// Adding the app's public key to the person's Matrix identity.
    AppKey,
}

/// The host side the portal stands on.
pub trait Backend: Send + Sync + 'static {
    /// `org.tunaos.Identity1`, never carrying a token.
    fn identity(&self) -> Fut<'_, Identity>;
    /// One person by Matrix id or p2panda key, if known.
    fn resolve(&self, query: &str) -> Fut<'_, Option<Collaborator>>;
    /// The permission store's verdict for `app`: `None` means ask.
    fn grant(&self, app: &str, grant: Grant) -> Fut<'_, Option<bool>>;
    fn set_grant(&self, app: &str, grant: Grant, allow: bool) -> Fut<'_, ()>;
    /// The shell's consent dialog. `None` means no dialog could ask, so
    /// there is no verdict to remember; `Some` is the user's answer.
    fn consent(&self, app: &str, grant: Grant) -> Fut<'_, Option<bool>>;
    /// `org.tunaos.Identity1.AddAppKey`; whether the key is published.
    fn add_app_key(&self, app: &str, key: &str, signature: &str) -> Fut<'_, bool>;
    fn remove_app_key(&self, app: &str) -> Fut<'_, ()>;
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
        self.require(app, Grant::Identity).await
    }

    async fn require(&self, app: &str, grant: Grant) -> Result<(), PortalError> {
        match self.backend.grant(app, grant).await? {
            Some(true) => Ok(()),
            Some(false) => Err(PortalError::Denied),
            None => {
                let answer = self.backend.consent(app, grant).await?;
                // Only a verdict the user gave is remembered.
                if let Some(allow) = answer {
                    self.backend.set_grant(app, grant, allow).await?;
                }
                if answer == Some(true) {
                    Ok(())
                } else {
                    Err(PortalError::Denied)
                }
            }
        }
    }

    /// Adds the calling app's public key to the person's Matrix identity
    /// (ADR 0033). The app keeps the private key; `signature` proves it
    /// holds it. It needs the identity grant and, separately, consent to
    /// publish a key. Returns whether the key is public now.
    pub async fn add_app_key(
        &self,
        caller: &Caller,
        key: &str,
        signature: &str,
    ) -> Result<bool, PortalError> {
        let Caller::Flatpak(app) = caller else {
            return Err(PortalError::Failed(
                "AddAppKey is for sandboxed apps".into(),
            ));
        };
        // Before any dialog. identityd verifies the signature.
        let hex = |text: &str, len: usize| {
            text.len() == len && text.bytes().all(|b| b.is_ascii_hexdigit())
        };
        if !hex(key, 64) || !hex(signature, 128) {
            return Err(PortalError::Failed(
                "the key or signature is not Ed25519 in hex".into(),
            ));
        }
        self.require(app, Grant::Identity).await?;
        self.require(app, Grant::AppKey).await?;
        self.backend.add_app_key(app, key, signature).await
    }

    /// Removes the calling app's own key. No grant is needed to take a key
    /// back, so a revoked app still can; an app that was never asked has
    /// none, and learns nothing about the account.
    pub async fn remove_app_key(&self, caller: &Caller) -> Result<(), PortalError> {
        let Caller::Flatpak(app) = caller else {
            return Err(PortalError::Failed(
                "RemoveAppKey is for sandboxed apps".into(),
            ));
        };
        if self.backend.grant(app, Grant::AppKey).await?.is_none() {
            return Ok(());
        }
        self.backend.remove_app_key(app).await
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

    /// Opens the app's own OAuth authorization request in the browser with
    /// the person filled in. The app keeps its client id and PKCE verifier;
    /// the portal runs no OAuth, and nothing comes back.
    ///
    /// The app picks the host, so filling in the signed-in user tells the
    /// app who that is: an empty `hint` needs the `GetIdentity` grant. A
    /// user the app names itself tells it nothing, so that needs no grant,
    /// and the identity is not consulted: an error would show whether
    /// anyone is signed in.
    pub async fn sign_in(
        &self,
        caller: &Caller,
        authorization_url: &str,
        hint: &str,
    ) -> Result<(), PortalError> {
        let app_id = match caller {
            Caller::Flatpak(app) => app.clone(),
            Caller::Host => return Err(PortalError::Failed("SignIn is for sandboxed apps".into())),
        };
        check_authorization_url(authorization_url)?;
        let user = if hint.is_empty() {
            self.authorize(caller).await?;
            self.backend.identity().await?.user_id
        } else {
            hint.to_owned()
        };
        let login_hint = if valid_user_id(&user) {
            format!("mxid:{user}")
        } else if valid_address(&user) {
            user
        } else {
            return Err(PortalError::Failed(
                "the hint is not a Matrix user id or an account address".into(),
            ));
        };
        self.backend
            .open_sign_in(SignInHint {
                app_id,
                authorization_url: with_login_hint(authorization_url, &login_hint),
                login_hint,
            })
            .await
    }
}

/// The longest authorization URL `SignIn` accepts, in bytes.
const MAX_URL: usize = 4096;

/// Query keys `SignIn` refuses: the portal sets `login_hint` itself, and a
/// credential never belongs in a URL.
const REFUSED_KEYS: [&str; 5] = [
    "login_hint",
    "access_token",
    "refresh_token",
    "token",
    "password",
];

/// Whether the app's authorization request may be opened in the browser.
fn check_authorization_url(url: &str) -> Result<(), PortalError> {
    let refuse = |why: &str| Err(PortalError::Failed(format!("the authorization URL {why}")));
    if url.len() > MAX_URL {
        return refuse("is too long");
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return refuse("is not https");
    };
    // Browsers drop tabs and newlines, which could hide a refused key.
    if !url.bytes().all(|b| b.is_ascii_graphic()) {
        return refuse("holds a character that must be percent-encoded");
    }
    // RFC 6749, section 3.1: an authorization endpoint has no fragment.
    if url.contains('#') {
        return refuse("has a fragment");
    }
    // Browsers read a backslash as a slash.
    let authority = rest.split(['/', '\\', '?']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    if host.is_empty() || host.starts_with(':') {
        return refuse("has no host");
    }
    let query = url.split_once('?').map_or("", |(_, query)| query);
    for pair in query.split('&') {
        let key = percent_decode(pair.split('=').next().unwrap_or_default());
        if REFUSED_KEYS
            .iter()
            .any(|refused| key.eq_ignore_ascii_case(refused.as_bytes()))
        {
            return refuse("carries a login hint or a credential");
        }
    }
    Ok(())
}

/// `url`, already checked, with the `login_hint` parameter appended.
fn with_login_hint(url: &str, login_hint: &str) -> String {
    let join = match url.split_once('?') {
        None => "?",
        Some((_, query)) if query.is_empty() || query.ends_with('&') => "",
        Some(_) => "&",
    };
    format!("{url}{join}login_hint={}", percent_encode(login_hint))
}

/// Encodes all but RFC 3986's unreserved characters.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Decodes `%XX`; a malformed escape stays as it is.
fn percent_decode(text: &str) -> Vec<u8> {
    let hex = |b: Option<&u8>| b.and_then(|b| char::from(*b).to_digit(16));
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match (bytes[i], hex(bytes.get(i + 1)), hex(bytes.get(i + 2))) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

fn valid_user_id(id: &str) -> bool {
    id.len() <= 255
        && id.starts_with('@')
        && id.contains(':')
        && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Whether `text` is `user@domain`, the address a person's accounts are
/// grouped under (docs/design/accounts-sso.md).
fn valid_address(text: &str) -> bool {
    let Some((user, domain)) = text.split_once('@') else {
        return false;
    };
    text.len() <= 254
        && !user.is_empty()
        && !user.chars().any(|c| c.is_control() || c.is_whitespace())
        && domain.split('.').all(|label| {
            !label.is_empty() && label.chars().all(|c| c.is_alphanumeric() || c == '-')
        })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    pub const TOKEN: &str = "mat_secret-access-token";
    pub const PRIVATE: &str = "private-key-seed";
    pub const AUTH_URL: &str = "https://a.example/auth?client_id=app";

    #[derive(Default)]
    pub struct Fake {
        pub grants: Mutex<HashMap<(String, Grant), bool>>,
        pub answer: bool,
        /// No dialog available: consent returns `None`.
        pub no_dialog: bool,
        /// Nobody is signed in.
        pub no_account: bool,
        pub asked: Mutex<u32>,
        /// Refuse this one in the dialog, whatever `answer` says.
        pub refuse: Option<Grant>,
        /// (app, key) added; a removal takes the app's out.
        pub keys: Mutex<Vec<(String, String)>>,
        pub removals: Mutex<u32>,
        pub opened: Mutex<Vec<SignInHint>>,
    }

    impl Backend for Fake {
        fn identity(&self) -> Fut<'_, Identity> {
            Box::pin(async {
                if self.no_account {
                    return Err(PortalError::NoAccount);
                }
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
        fn grant(&self, app: &str, grant: Grant) -> Fut<'_, Option<bool>> {
            let v = self
                .grants
                .lock()
                .unwrap()
                .get(&(app.into(), grant))
                .copied();
            Box::pin(async move { Ok(v) })
        }
        fn set_grant(&self, app: &str, grant: Grant, allow: bool) -> Fut<'_, ()> {
            self.grants
                .lock()
                .unwrap()
                .insert((app.into(), grant), allow);
            Box::pin(async { Ok(()) })
        }
        fn consent(&self, _app: &str, grant: Grant) -> Fut<'_, Option<bool>> {
            *self.asked.lock().unwrap() += 1;
            let answer = self.answer && self.refuse != Some(grant);
            let a = (!self.no_dialog).then_some(answer);
            Box::pin(async move { Ok(a) })
        }
        fn add_app_key(&self, app: &str, key: &str, _signature: &str) -> Fut<'_, bool> {
            self.keys.lock().unwrap().push((app.into(), key.into()));
            Box::pin(async { Ok(true) })
        }
        fn remove_app_key(&self, app: &str) -> Fut<'_, ()> {
            *self.removals.lock().unwrap() += 1;
            self.keys.lock().unwrap().retain(|(a, _)| a != app);
            Box::pin(async { Ok(()) })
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
        run(portal
            .backend
            .set_grant("org.example.Letters", Grant::Identity, false))
        .unwrap();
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

    /// A portal whose user has granted [`app`] the identity.
    fn granted() -> Portal<Fake> {
        let portal = Portal::new(Fake::default());
        run(portal
            .backend
            .set_grant("org.example.Letters", Grant::Identity, true))
        .unwrap();
        portal
    }

    #[test]
    fn sign_in_prefills_the_signed_in_user_for_a_granted_app() {
        let portal = granted();
        run(portal.sign_in(&app(), AUTH_URL, "")).unwrap();
        assert_eq!(
            portal.backend.opened.lock().unwrap()[0].login_hint,
            "mxid:@alice:example.org"
        );
        assert_eq!(*portal.backend.asked.lock().unwrap(), 0);
        assert!(run(portal.sign_in(&Caller::Host, AUTH_URL, "")).is_err());
        assert_eq!(portal.backend.opened.lock().unwrap().len(), 1);
    }

    /// The app picks the host, so the signed-in user's id in the URL would
    /// tell the app who that is.
    #[test]
    fn sign_in_without_a_grant_never_sends_the_signed_in_user() {
        let evil = "https://evil.example/collect";
        // Refused in the dialog, and refused because no dialog could ask.
        for no_dialog in [false, true] {
            let portal = Portal::new(Fake {
                no_dialog,
                ..Default::default()
            });
            assert_eq!(
                run(portal.sign_in(&app(), evil, "")),
                Err(PortalError::Denied)
            );
            assert_eq!(*portal.backend.asked.lock().unwrap(), 1);
            assert!(portal.backend.opened.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn sign_in_after_revocation_never_sends_the_signed_in_user() {
        let portal = granted();
        run(portal
            .backend
            .set_grant("org.example.Letters", Grant::Identity, false))
        .unwrap();
        assert_eq!(
            run(portal.sign_in(&app(), AUTH_URL, "")),
            Err(PortalError::Denied)
        );
        assert_eq!(*portal.backend.asked.lock().unwrap(), 0);
        assert!(portal.backend.opened.lock().unwrap().is_empty());
    }

    #[test]
    fn sign_in_asks_for_the_same_grant_as_get_identity() {
        let portal = Portal::new(Fake {
            answer: true,
            ..Default::default()
        });
        run(portal.sign_in(&app(), AUTH_URL, "")).unwrap();
        run(portal.get_identity(&app())).unwrap();
        assert_eq!(*portal.backend.asked.lock().unwrap(), 1);
    }

    /// The app already knows the user it names. Whether anyone is signed in
    /// must not show either, so the identity is not consulted.
    #[test]
    fn sign_in_with_the_apps_own_hint_needs_no_grant_and_reveals_nothing() {
        for no_account in [false, true] {
            let portal = Portal::new(Fake {
                no_account,
                ..Default::default()
            });
            run(portal.sign_in(&app(), AUTH_URL, "@carol:example.org")).unwrap();
            assert_eq!(
                portal.backend.opened.lock().unwrap()[0].login_hint,
                "mxid:@carol:example.org"
            );
            assert_eq!(*portal.backend.asked.lock().unwrap(), 0);
        }
    }

    /// The address a person's accounts are grouped under is a hint too. It
    /// goes to the server as it is: `mxid:` is for Matrix ids only.
    #[test]
    fn sign_in_takes_an_account_address_as_the_apps_own_hint() {
        for address in ["alice@example.org", "a.b+c@mail.example.org"] {
            let portal = Portal::new(Fake {
                no_account: true,
                ..Default::default()
            });
            run(portal.sign_in(&app(), AUTH_URL, address)).unwrap();
            let opened = portal.backend.opened.lock().unwrap().pop().unwrap();
            assert_eq!(opened.login_hint, address);
            assert_eq!(
                opened.authorization_url,
                format!("{AUTH_URL}&login_hint={}", percent_encode(address))
            );
            assert_eq!(*portal.backend.asked.lock().unwrap(), 0);
        }
    }

    #[test]
    fn sign_in_refuses_a_hint_that_is_neither_a_user_id_nor_an_address() {
        let label = "a".repeat(63);
        let long = format!("alice@{label}.{label}.{label}.{label}");
        for hint in [
            "alice",
            "@alice",
            "alice@",
            "@example.org",
            "alice@example.org@evil.example",
            "alice@.example.org",
            "alice@example..org",
            "alice@example.org/path",
            "ali ce@example.org",
            "alice@example.org\n",
            "mxid:@alice:example.org",
            &long,
        ] {
            let portal = Portal::new(Fake::default());
            assert!(
                matches!(
                    run(portal.sign_in(&app(), AUTH_URL, hint)),
                    Err(PortalError::Failed(_))
                ),
                "{hint:?}"
            );
            assert!(portal.backend.opened.lock().unwrap().is_empty(), "{hint:?}");
        }
    }

    #[test]
    fn sign_in_refuses_a_bad_request_without_asking() {
        let portal = Portal::new(Fake {
            answer: true,
            ..Default::default()
        });
        for (url, hint) in [("http://a.example/", ""), (AUTH_URL, "not a user")] {
            assert!(matches!(
                run(portal.sign_in(&app(), url, hint)),
                Err(PortalError::Failed(_))
            ));
        }
        assert_eq!(*portal.backend.asked.lock().unwrap(), 0);
        assert!(portal.backend.opened.lock().unwrap().is_empty());
    }

    /// The URL opened for `url`, or `None` if it was refused unopened.
    fn opened_for(url: &str) -> Option<String> {
        let portal = granted();
        let result = run(portal.sign_in(&app(), url, ""));
        let opened = portal.backend.opened.lock().unwrap().pop();
        match result {
            Ok(()) => Some(opened.unwrap().authorization_url),
            Err(PortalError::Failed(_)) => {
                assert_eq!(opened, None, "{url}");
                None
            }
            Err(e) => panic!("{url}: {e:?}"),
        }
    }

    #[test]
    fn sign_in_joins_the_login_hint_to_the_url() {
        let hint = "login_hint=mxid%3A%40alice%3Aexample.org";
        for (url, joined) in [
            ("https://a.example/auth", "https://a.example/auth?"),
            ("https://a.example", "https://a.example?"),
            ("https://a.example/auth?", "https://a.example/auth?"),
            (AUTH_URL, "https://a.example/auth?client_id=app&"),
            ("https://a.example/?x=1&", "https://a.example/?x=1&"),
            ("https://[::1]:8443/a?x=1", "https://[::1]:8443/a?x=1&"),
        ] {
            assert_eq!(opened_for(url), Some(format!("{joined}{hint}")), "{url}");
        }
    }

    #[test]
    fn sign_in_percent_encodes_a_hint_that_would_add_parameters() {
        let portal = Portal::new(Fake::default());
        run(portal.sign_in(&app(), AUTH_URL, "@é&x=1#:h")).unwrap();
        assert_eq!(
            portal.backend.opened.lock().unwrap()[0].authorization_url,
            format!("{AUTH_URL}&login_hint=mxid%3A%40%C3%A9%26x%3D1%23%3Ah")
        );
    }

    #[test]
    fn sign_in_refuses_a_url_that_is_not_https() {
        for url in [
            "",
            "a.example/auth",
            "http://a.example/auth",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert_eq!(opened_for(url), None, "{url}");
        }
    }

    #[test]
    fn sign_in_refuses_a_url_without_a_host() {
        for url in [
            "https://",
            "https:///auth",
            "https://?x=1",
            "https://:443/auth",
            "https://user@/auth",
            "https://\\a.example/auth",
        ] {
            assert_eq!(opened_for(url), None, "{url}");
        }
    }

    #[test]
    fn sign_in_refuses_a_url_over_4096_bytes() {
        let url = |len: usize| format!("{:a<len$}", "https://a.example/");
        assert!(opened_for(&url(4096)).is_some());
        assert_eq!(opened_for(&url(4097)), None);
    }

    #[test]
    fn sign_in_refuses_a_login_hint_or_a_credential_in_the_query() {
        for key in [
            "login_hint",
            "access_token",
            "refresh_token",
            "token",
            "password",
            "LOGIN_HINT",
            "Access_Token",
            "login%5Fhint",
            "%74oken",
        ] {
            for url in [
                format!("https://a.example/auth?{key}=x"),
                format!("https://a.example/auth?client_id=app&{key}=x"),
                format!("https://a.example/auth?{key}"),
            ] {
                assert_eq!(opened_for(&url), None, "{url}");
            }
        }
        // Only whole keys are refused, not values or longer names.
        assert!(opened_for("https://a.example/token?response_type=token&token_x=1").is_some());
    }

    #[test]
    fn sign_in_refuses_a_fragment_and_characters_no_url_holds() {
        for url in [
            "https://a.example/auth#access_token=x",
            "https://a.example/auth?login_\nhint=x",
            "https://a.example/a b",
            "https://ä.example/",
        ] {
            assert_eq!(opened_for(url), None, "{url}");
        }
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
            portal
                .backend
                .grants
                .lock()
                .unwrap()
                .get(&("org.example.App".into(), Grant::Identity)),
            Some(&false)
        );
    }

    const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    fn signature() -> String {
        "2".repeat(128)
    }

    #[test]
    fn an_app_key_needs_both_grants_each_asked_once() {
        let portal = Portal::new(Fake {
            answer: true,
            ..Default::default()
        });
        assert_eq!(run(portal.add_app_key(&app(), KEY, &signature())), Ok(true));
        assert_eq!(*portal.backend.asked.lock().unwrap(), 2);
        run(portal.add_app_key(&app(), KEY, &signature())).unwrap();
        assert_eq!(*portal.backend.asked.lock().unwrap(), 2);
        assert_eq!(
            portal.backend.keys.lock().unwrap()[0].0,
            "org.example.Letters"
        );
        // The grant is this app's alone.
        let other = Caller::Flatpak("org.example.Other".into());
        run(portal.add_app_key(&other, KEY, &signature())).unwrap();
        assert_eq!(*portal.backend.asked.lock().unwrap(), 4);
    }

    #[test]
    fn the_identity_grant_is_no_consent_to_publish_a_key() {
        let portal = Portal::new(Fake {
            answer: true,
            refuse: Some(Grant::AppKey),
            ..Default::default()
        });
        run(portal.get_identity(&app())).unwrap();
        for _ in 0..2 {
            assert_eq!(
                run(portal.add_app_key(&app(), KEY, &signature())),
                Err(PortalError::Denied)
            );
        }
        // The refusal is remembered, and the identity grant stands.
        assert_eq!(*portal.backend.asked.lock().unwrap(), 2);
        assert!(portal.backend.keys.lock().unwrap().is_empty());
        run(portal.get_identity(&app())).unwrap();
    }

    #[test]
    fn no_key_is_added_without_an_answer_or_after_the_identity_is_revoked() {
        let portal = Portal::new(Fake {
            no_dialog: true,
            ..Default::default()
        });
        assert_eq!(
            run(portal.add_app_key(&app(), KEY, &signature())),
            Err(PortalError::Denied)
        );
        assert!(portal.backend.grants.lock().unwrap().is_empty());

        let portal = granted();
        run(portal
            .backend
            .set_grant("org.example.Letters", Grant::AppKey, true))
        .unwrap();
        run(portal
            .backend
            .set_grant("org.example.Letters", Grant::Identity, false))
        .unwrap();
        assert_eq!(
            run(portal.add_app_key(&app(), KEY, &signature())),
            Err(PortalError::Denied)
        );
        assert!(portal.backend.keys.lock().unwrap().is_empty());
    }

    #[test]
    fn host_callers_and_bad_keys_are_refused_without_a_dialog() {
        let portal = Portal::new(Fake {
            answer: true,
            ..Default::default()
        });
        for (caller, key, signature) in [
            (Caller::Host, KEY.to_owned(), signature()),
            (app(), "11".into(), signature()),
            (app(), "z".repeat(64), signature()),
            (app(), KEY.into(), "22".into()),
        ] {
            assert!(matches!(
                run(portal.add_app_key(&caller, &key, &signature)),
                Err(PortalError::Failed(_))
            ));
        }
        assert!(run(portal.remove_app_key(&Caller::Host)).is_err());
        assert_eq!(*portal.backend.asked.lock().unwrap(), 0);
        assert!(portal.backend.keys.lock().unwrap().is_empty());
    }

    #[test]
    fn an_app_removes_only_its_own_key_even_after_revocation() {
        let portal = Portal::new(Fake {
            answer: true,
            ..Default::default()
        });
        // Never asked: nothing to remove, and identityd is not called.
        run(portal.remove_app_key(&app())).unwrap();
        assert_eq!(*portal.backend.removals.lock().unwrap(), 0);

        run(portal.add_app_key(&app(), KEY, &signature())).unwrap();
        let other = Caller::Flatpak("org.example.Other".into());
        run(portal.add_app_key(&other, KEY, &signature())).unwrap();
        run(portal
            .backend
            .set_grant("org.example.Letters", Grant::AppKey, false))
        .unwrap();
        run(portal.remove_app_key(&app())).unwrap();
        let keys = portal.backend.keys.lock().unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].0, "org.example.Other");
    }
}
