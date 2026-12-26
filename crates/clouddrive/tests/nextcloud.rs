//! The service's share changes against a real Nextcloud (ADR 0020, condition
//! 4), with sending turned on and a stand-in compositor and prompter. Every
//! case is checked by what the server then holds.
//!
//! Needs a disposable server with an `admin` account, on which it creates
//! users, groups, files and shares and changes the sharing policies:
//! `TUNA_NC_URL=http://127.0.0.1:8099 TUNA_NC_ADMIN_PASSWORD=... cargo test
//! -p tuna-clouddrive --test nextcloud -- --ignored`

mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::prelude::{Engine as _, BASE64_STANDARD};
use roxmltree::{Document, Node};
use support::bus::{call, connect, Bus};
use support::https::Https;
use support::shell::{Answer, Shell};
use support::wait_until;
use tuna_clouddrive::drive::Drive;
use tuna_clouddrive::service::{self, Confirmation, Folder};
use tuna_clouddrive::webdav::WebDav;
use zbus::Connection;

const SHARES: &str = "/ocs/v2.php/apps/files_sharing/api/v1/shares";
const CONFIG: &str = "/ocs/v2.php/apps/provisioning_api/api/v1/config/apps/core/shareapi_";
const PERSON: &str = "0";
const GROUP: &str = "1";
const LINK: &str = "3";

/// A user of the server.
#[derive(Clone)]
struct User {
    id: String,
    password: String,
}

/// What the server holds of a share.
#[derive(Debug, Clone, PartialEq)]
struct Held {
    id: String,
    kind: String,
    /// Empty for a public link, where it stands for the password.
    with: String,
    permissions: String,
    owner: String,
    expiry: String,
    protected: bool,
    token: String,
}

struct Server {
    url: String,
    admin: User,
    /// In every name, so that a second run does not meet the first one's.
    run: String,
}

impl Server {
    fn from_environment() -> Self {
        let variable = |name| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
        let run = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        Self {
            url: variable("TUNA_NC_URL"),
            admin: User {
                id: "admin".into(),
                password: variable("TUNA_NC_ADMIN_PASSWORD"),
            },
            run: format!("{:x}", run.as_millis()),
        }
    }

    /// The HTTP status and body of a request of `who`.
    fn request(&self, who: &User, method: &str, path: &str, body: &str) -> (u16, String) {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .proxy(None)
            .build()
            .into();
        let credentials = BASE64_STANDARD.encode(format!("{}:{}", who.id, who.password));
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.url))
            .header("Authorization", format!("Basic {credentials}"))
            .header("OCS-APIRequest", "true")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body.to_owned())
            .unwrap();
        let mut response = agent.run(request).unwrap();
        let status = response.status().as_u16();
        (status, response.body_mut().read_to_string().unwrap())
    }

    /// An OCS call that must succeed, and its answer.
    #[track_caller]
    fn must(&self, who: &User, method: &str, path: &str, form: &[(&str, &str)]) -> String {
        let form = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let (status, body) = self.request(who, method, path, &form);
        assert_eq!(status, 200, "{method} {path}: {body}");
        body
    }

    fn group(&self, name: &str) -> String {
        let id = format!("{name}-{}", self.run);
        let groups = "/ocs/v2.php/cloud/groups";
        self.must(&self.admin, "POST", groups, &[("groupid", &id)]);
        id
    }

    fn user(&self, name: &str) -> User {
        let user = User {
            id: format!("{name}-{}", self.run),
            password: format!("Pr0be!{}-{name}", self.admin.password),
        };
        let email = format!("{}@example.test", user.id);
        let form = [
            ("userid", &*user.id),
            ("password", &user.password),
            ("email", &email),
        ];
        self.must(&self.admin, "POST", "/ocs/v2.php/cloud/users", &form);
        user
    }

    fn join(&self, user: &User, group: &str) {
        let path = format!("/ocs/v2.php/cloud/users/{}/groups", user.id);
        self.must(&self.admin, "POST", &path, &[("groupid", group)]);
    }

    fn upload(&self, who: &User, name: &str) {
        let path = format!("/remote.php/dav/files/{}/{name}", who.id);
        assert_eq!(self.request(who, "PUT", &path, "probe").0, 201, "{name}");
    }

    /// The status of reading a file of `who`.
    fn reads(&self, who: &User, name: &str) -> u16 {
        let path = format!("/remote.php/dav/files/{}/{name}", who.id);
        self.request(who, "GET", &path, "").0
    }

    /// A share made on the server itself, not through the service.
    fn share(&self, who: &User, name: &str, form: &[(&str, &str)]) -> String {
        let path = format!("/{name}");
        let form = [&[("path", &*path)], form].concat();
        let body = self.must(who, "POST", SHARES, &form);
        let document = Document::parse(&body).unwrap();
        let data = child(document.root_element(), "data");
        child(data, "id").text().unwrap().to_owned()
    }

    fn unshare(&self, who: &User, id: &str) {
        self.must(who, "DELETE", &format!("{SHARES}/{id}"), &[]);
    }

    /// Every share of the file, as `who` is told.
    fn held(&self, who: &User, name: &str) -> Vec<Held> {
        let path = format!("{SHARES}?path=/{name}&reshares=true");
        let body = self.must(who, "GET", &path, &[]);
        let document = Document::parse(&body).unwrap();
        let data = child(document.root_element(), "data");
        let mut shares: Vec<Held> = data
            .children()
            .filter(Node::is_element)
            .map(|share| {
                let text = |name| {
                    let found = share.children().find(|c| c.has_tag_name(name));
                    found.and_then(|c| c.text()).unwrap_or_default().to_owned()
                };
                let kind = text("share_type");
                Held {
                    id: text("id"),
                    with: if kind == LINK {
                        String::new()
                    } else {
                        text("share_with")
                    },
                    kind,
                    permissions: text("permissions"),
                    owner: text("uid_owner"),
                    expiry: text("expiration"),
                    protected: !text("password").is_empty(),
                    token: text("token"),
                }
            })
            .collect();
        shares.sort_by_key(|share| share.id.parse::<u64>().unwrap());
        shares
    }

    #[track_caller]
    fn only(&self, who: &User, name: &str) -> Held {
        let mut held = self.held(who, name);
        assert_eq!(held.len(), 1, "{name}: {held:?}");
        held.remove(0)
    }

    /// Turns on these sharing policies, and the others off.
    fn policy(&self, on: &[&str]) {
        for key in [
            "default_expire_date",
            "enforce_expire_date",
            "enforce_links_password",
        ] {
            let path = format!("{CONFIG}{key}");
            if on.contains(&key) {
                self.must(&self.admin, "POST", &path, &[("value", "yes")]);
            } else {
                self.must(&self.admin, "DELETE", &path, &[]);
            }
        }
    }
}

#[track_caller]
fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Node<'a, 'i> {
    node.children().find(|c| c.has_tag_name(name)).unwrap()
}

/// The service with the drive of one account, sending on, and a prompter.
struct Service {
    client: Connection,
    shell: Shell,
    now: Arc<Mutex<Instant>>,
    sent: Arc<Mutex<Vec<&'static str>>>,
    root: String,
    _served: Connection,
    _bus: Bus,
    _dir: tempfile::TempDir,
}

impl Service {
    /// Of the account that signs in to `server` as `login`.
    fn start(server: &Server, login: &str, password: &str) -> Self {
        let bus = Bus::start();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        // What GNOME Online Accounts gives every Nextcloud account.
        let address = format!("{}/remote.php/webdav", server.url);
        let engine = Https::new(WebDav::new(&address, login, password).unwrap());
        let sent = engine.sent.clone();
        let store = dir.path().join("store.json");
        let drive = Drive::with_store(&root, Arc::new(engine), &store, "nc").unwrap();
        drive.refresh(&|_| {}).unwrap();
        let now = Arc::new(Mutex::new(Instant::now()));
        let clock = now.clone();
        let confirmation = Confirmation {
            genuine: Arc::new(|_, _| true),
            now: Arc::new(move || *clock.lock().unwrap()),
            answer_time: Duration::from_secs(60),
            send_share_changes: true,
        };
        let connect = || connect(&bus.address).method_timeout(Duration::from_secs(60));
        let folder = Folder::new("Nextcloud", drive);
        let builder = service::serve_with_confirmation(connect(), vec![folder], confirmation);
        let served = zbus::block_on(builder.build()).unwrap();
        let client = zbus::block_on(connect().build()).unwrap();
        let shell = Shell::start(&bus.address);
        let root = root.canonicalize().unwrap().to_str().unwrap().to_owned();
        Self {
            client,
            shell,
            now,
            sent,
            root,
            _served: served,
            _bus: bus,
            _dir: dir,
        }
    }

    fn of(server: &Server, user: &User) -> Self {
        Self::start(server, &user.id, &user.password)
    }

    fn path(&self, name: &str) -> String {
        format!("{}/{name}", self.root)
    }

    /// Past the wait after the last dialog, with a yes for the next.
    fn yes(&self, answer: Answer) {
        *self.now.lock().unwrap() += Duration::from_secs(10);
        self.shell.forget_answers();
        self.shell.answer(answer);
    }

    fn share(&self, name: &str, kind: &str, id: &str, access: &str) -> Result<(), String> {
        self.yes(Answer::Yes);
        let body = (self.path(name), kind, id, access);
        call(&self.client, "RequestShare", &body)
    }

    fn change(&self, name: &str, id: &str, access: &str) -> Result<(), String> {
        self.yes(Answer::Yes);
        let body = (self.path(name), id, access);
        call(&self.client, "RequestShareChange", &body)
    }

    fn remove(&self, name: &str, id: &str) -> Result<(), String> {
        self.yes(Answer::Yes);
        call(&self.client, "RequestShareRemoval", &(self.path(name), id))
    }

    /// What was sent since the last look.
    fn sent(&self) -> Vec<&'static str> {
        std::mem::take(&mut self.sent.lock().unwrap())
    }

    /// Refused with this error, without a dialog and with nothing sent.
    #[track_caller]
    fn refused(&self, request: impl FnOnce(&Self) -> Result<(), String>, name: &str) {
        let shown = self.shell.shown();
        refused_as(request(self), name);
        assert_eq!(self.shell.shown(), shown, "a dialog");
        assert!(self.sent().is_empty());
    }

    /// The link that the prompter was offered last is the share's.
    #[track_caller]
    fn offered(&self, server: &Server, share: &Held) {
        let address = server.url.replacen("http://", "https://", 1);
        let link = format!("{address}/index.php/s/{}", share.token);
        assert_eq!(self.shell.links().last(), Some(&link));
    }
}

#[track_caller]
fn refused_as(result: Result<(), String>, name: &str) {
    let error = result.unwrap_err();
    let expected = format!("org.tuna.CloudDrive.Error.{name}: ");
    assert!(error.starts_with(&expected), "{error}");
}

#[track_caller]
fn assert_share(share: &Held, kind: &str, with: &str, permissions: &str, owner: &User) {
    let got = (&*share.kind, &*share.with, &*share.permissions);
    assert_eq!(got, (kind, with, permissions), "{share:?}");
    assert_eq!(share.owner, owner.id, "{share:?}");
}

/// A person, a group and a public link at view and edit, each made, changed
/// where allowed, and removed.
fn each_kind(server: &Server, other: &User, group: &str) {
    let owner = server.user("kinds");
    let names = ["person.txt", "group.txt", "link1.txt", "link3.txt"];
    names.iter().for_each(|name| server.upload(&owner, name));
    let service = Service::of(server, &owner);

    for (name, kind, word, with) in [
        ("person.txt", PERSON, "person", &*other.id),
        ("group.txt", GROUP, "group", group),
    ] {
        for (access, permissions, then, after) in
            [("view", "1", "edit", "3"), ("edit", "3", "view", "1")]
        {
            service.share(name, word, with, access).unwrap();
            let made = server.only(&owner, name);
            assert_share(&made, kind, with, permissions, &owner);
            assert_eq!((&*made.expiry, made.protected), ("", false));
            service.change(name, &made.id, then).unwrap();
            let changed = server.only(&owner, name);
            assert_share(&changed, kind, with, after, &owner);
            service.remove(name, &made.id).unwrap();
            assert_eq!(server.held(&owner, name), []);
            assert_eq!(service.sent(), ["POST", "PUT", "DELETE"]);
        }
    }

    // The server adds the right to share on (16) to a link.
    for (name, access, permissions) in [("link1.txt", "view", "17"), ("link3.txt", "edit", "19")] {
        service.share(name, "public-link", "", access).unwrap();
        let made = server.only(&owner, name);
        assert_share(&made, LINK, "", permissions, &owner);
        assert_eq!((&*made.expiry, made.protected), ("", false));
        service.offered(server, &made);
        assert_eq!(service.sent(), ["POST"]);
    }
    let view = server.only(&owner, "link1.txt");
    service.refused(
        |s| s.change("link1.txt", &view.id, "edit"),
        "UnsupportedShare",
    );
    assert_eq!(server.only(&owner, "link1.txt"), view);
    let edit = server.only(&owner, "link3.txt");
    service.change("link3.txt", &edit.id, "view").unwrap();
    assert_share(&server.only(&owner, "link3.txt"), LINK, "", "17", &owner);
    for (name, id) in [("link1.txt", view.id), ("link3.txt", edit.id)] {
        service.remove(name, &id).unwrap();
        assert_eq!(server.held(&owner, name), []);
    }
    assert!(service.shell.warnings().is_empty());
}

/// A share id that is gone, before the request and while its dialog is open.
fn removed_id(server: &Server, other: &User) {
    let owner = server.user("removed");
    server.upload(&owner, "gone.txt");
    let form = [("shareType", PERSON), ("shareWith", &*other.id)];
    let id = server.share(&owner, "gone.txt", &form);
    server.unshare(&owner, &id);
    let service = Service::of(server, &owner);
    service.refused(|s| s.change("gone.txt", &id, "edit"), "NotFound");
    service.refused(|s| s.remove("gone.txt", &id), "NotFound");

    let id = server.share(&owner, "gone.txt", &form);
    let shown = service.shell.shown();
    service.yes(Answer::Later);
    let body = (service.path("gone.txt"), &*id, "edit");
    std::thread::scope(|scope| {
        let asked = scope.spawn(|| call::<_, ()>(&service.client, "RequestShareChange", &body));
        wait_until("the dialog", || service.shell.shown() > shown);
        server.unshare(&owner, &id);
        service.shell.say_yes();
        refused_as(asked.join().unwrap(), "Changed");
    });
    assert!(service.sent().is_empty());
    assert_eq!(server.held(&owner, "gone.txt"), []);
}

/// The account signs in with its e-mail address, which is not its user id.
fn sign_in_name(server: &Server, other: &User) {
    let owner = server.user("signin");
    server.upload(&owner, "signin.txt");
    let email = format!("{}@example.test", owner.id);
    let service = Service::start(server, &email, &owner.password);
    service
        .share("signin.txt", "person", &other.id, "view")
        .unwrap();
    let made = server.only(&owner, "signin.txt");
    assert_share(&made, PERSON, &other.id, "1", &owner);
    service.change("signin.txt", &made.id, "edit").unwrap();
    assert_eq!(server.only(&owner, "signin.txt").permissions, "3");
    service.remove("signin.txt", &made.id).unwrap();
    assert_eq!(server.held(&owner, "signin.txt"), []);
    assert_eq!(service.sent(), ["POST", "PUT", "DELETE"]);
}

/// A group share that a third person made of another's file, with the account
/// in the group.
fn third_persons_group_share(server: &Server, group: &str) {
    let (owner, middle) = (server.user("owner"), server.user("middle"));
    let member = server.user("member");
    server.join(&member, group);
    server.upload(&owner, "third.txt");
    let form = [
        ("shareType", PERSON),
        ("shareWith", &*middle.id),
        ("permissions", "19"),
    ];
    server.share(&owner, "third.txt", &form);
    let form = [("shareType", GROUP), ("shareWith", group)];
    let id = server.share(&middle, "third.txt", &form);
    assert_eq!(server.reads(&member, "third.txt"), 200);
    let held = server.held(&middle, "third.txt");
    let service = Service::of(server, &member);
    service.refused(|s| s.remove("third.txt", &id), "UnsupportedShare");
    service.refused(|s| s.change("third.txt", &id, "edit"), "UnsupportedShare");
    assert_eq!(server.held(&middle, "third.txt"), held);
    assert_eq!(server.reads(&member, "third.txt"), 200);
}

/// Removing a share whose recipient made a public link and a further share.
fn reshared_removal(server: &Server, other: &User, group: &str) {
    for (name, kind) in [("by-person.txt", PERSON), ("by-group.txt", GROUP)] {
        let owner = server.user(&format!("outer{kind}"));
        let inner = server.user(&format!("inner{kind}"));
        let with = if kind == PERSON {
            &*inner.id
        } else {
            server.join(&inner, group);
            group
        };
        server.upload(&owner, name);
        let form = [
            ("shareType", kind),
            ("shareWith", with),
            ("permissions", "19"),
        ];
        let outer = server.share(&owner, name, &form);
        server.share(&inner, name, &[("shareType", LINK)]);
        let form = [
            ("shareType", PERSON),
            ("shareWith", &*other.id),
            ("permissions", "1"),
        ];
        let further = server.share(&inner, name, &form);
        assert_eq!(server.held(&owner, name).len(), 3);
        let service = Service::of(server, &owner);
        service.remove(name, &outer).unwrap();
        assert_eq!(service.sent(), ["DELETE"]);
        // The link is gone, and the further share is now the owner's.
        let left = server.only(&owner, name);
        assert_eq!(left.id, further);
        assert_share(&left, PERSON, &other.id, "1", &owner);
    }
}

/// Link policies, each with links made, changed and removed by the service.
fn link_policies(server: &Server, other: &User) {
    for (slug, policy) in [
        ("default", &["default_expire_date"][..]),
        ("enforced", &["default_expire_date", "enforce_expire_date"]),
        ("password", &["enforce_links_password"]),
    ] {
        server.policy(&[]);
        let password = policy.contains(&"enforce_links_password");
        let owner = server.user(slug);
        let names = ["older1.txt", "older3.txt", "new1.txt", "new3.txt", "p.txt"];
        names.iter().for_each(|name| server.upload(&owner, name));
        // Links from before the policy, which have neither.
        for (name, permissions) in [("older1.txt", "1"), ("older3.txt", "3")] {
            let form = [("shareType", LINK), ("permissions", permissions)];
            server.share(&owner, name, &form);
        }
        server.policy(policy);
        let service = Service::of(server, &owner);

        // Create: an added expiry is success, a required password is none.
        for (name, access, permissions) in [("new1.txt", "view", "17"), ("new3.txt", "edit", "19")]
        {
            let offered = service.shell.links().len();
            let made = service.share(name, "public-link", "", access);
            assert_eq!(service.sent(), ["POST"]);
            if password {
                refused_as(made, "Failed");
                assert_eq!(server.held(&owner, name), [], "{slug}");
                assert_eq!(service.shell.links().len(), offered);
                // One made with a password, to change and remove.
                let form = [
                    ("shareType", LINK),
                    ("permissions", if access == "edit" { "3" } else { "1" }),
                    ("password", &*owner.password),
                ];
                server.share(&owner, name, &form);
            } else {
                made.unwrap();
                service.offered(server, &server.only(&owner, name));
            }
            let link = server.only(&owner, name);
            assert_share(&link, LINK, "", permissions, &owner);
            assert_eq!(link.protected, password, "{slug}: {link:?}");
            assert_eq!(!link.expiry.is_empty(), !password, "{slug}: {link:?}");
        }

        // Change: never to edit; to view keeps what the link has.
        for name in ["older1.txt", "new1.txt"] {
            let before = server.only(&owner, name);
            service.refused(|s| s.change(name, &before.id, "edit"), "UnsupportedShare");
            assert_eq!(server.only(&owner, name), before, "{slug}");
        }
        for name in ["older3.txt", "new3.txt"] {
            let before = server.only(&owner, name);
            service.change(name, &before.id, "view").unwrap();
            assert_eq!(service.sent(), ["PUT"]);
            let after = Held {
                permissions: "17".into(),
                ..before
            };
            assert_eq!(server.only(&owner, name), after, "{slug}");
        }

        // Remove.
        for name in ["older1.txt", "older3.txt", "new1.txt", "new3.txt"] {
            let id = server.only(&owner, name).id;
            service.remove(name, &id).unwrap();
            assert_eq!(service.sent(), ["DELETE"]);
            assert_eq!(server.held(&owner, name), [], "{slug}");
        }

        // A share with a person gets neither.
        service.share("p.txt", "person", &other.id, "view").unwrap();
        let person = server.only(&owner, "p.txt");
        assert_share(&person, PERSON, &other.id, "1", &owner);
        assert_eq!((&*person.expiry, person.protected), ("", false));
        service.change("p.txt", &person.id, "edit").unwrap();
        service.remove("p.txt", &person.id).unwrap();
        assert_eq!(server.held(&owner, "p.txt"), []);
        assert!(service.shell.warnings().is_empty(), "{slug}");
    }
}

#[test]
#[ignore = "needs a disposable Nextcloud: TUNA_NC_URL and TUNA_NC_ADMIN_PASSWORD"]
fn confirmed_share_changes_hold_on_a_real_nextcloud() {
    let server = Server::from_environment();
    server.policy(&[]);
    let other = server.user("other");
    let group = server.group("team");
    each_kind(&server, &other, &group);
    removed_id(&server, &other);
    sign_in_name(&server, &other);
    third_persons_group_share(&server, &group);
    reshared_removal(&server, &other, &server.group("reshare"));
    link_policies(&server, &other);
    server.policy(&[]);
}
