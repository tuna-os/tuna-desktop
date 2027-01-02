//! The Google token probe, against the stand-in for Online Accounts on a
//! private bus and the server in `support/google.rs`. It has not been run with
//! a GOA built with `google_files` and a real Google account.

mod support;

use support::bus::{connect, Bus};
use support::goa::{self, Account, Goa};
use support::google::GoogleServer;
use tuna_clouddrive::engine::EngineError;
use tuna_clouddrive::gdrive::{goa_token_source, Listing, Probe, Report, TokenSource};
use zbus::Connection;

const DRIVE: &str = "https://www.googleapis.com/auth/drive";
const EMAIL: &str = "https://www.googleapis.com/auth/userinfo.email";
/// What the tokens of the Google account in GOA start with.
const BASE: &str = "google-access-token";

fn google(id: &str, token: &str) -> Account {
    let mut account = Account::oauth2(id, "google");
    account.token = Some(token.to_owned());
    account
}

fn probe_of(server: &GoogleServer, source: TokenSource) -> Probe {
    Probe::new(&server.tokeninfo_url(), &server.drive_url(), source).unwrap()
}

fn fixed(token: &str) -> TokenSource {
    let token = token.to_owned();
    Box::new(move || Some(token.clone().into()))
}

/// What an error says: `Display` of `Other` hides it.
fn says(error: &EngineError) -> String {
    match error {
        EngineError::Other(text) => text.clone(),
        error => error.to_string(),
    }
}

/// The texts hold none of the tokens.
fn said_nothing_of(text: &str, tokens: &[String]) {
    for token in tokens {
        assert!(!text.contains(token.as_str()), "{text}");
    }
}

#[test]
fn gdrive_probe_reports_the_scopes() {
    let bus = Bus::start();
    let client: Connection = zbus::block_on(connect(&bus.address).build()).unwrap();
    let goa = Goa::start(&bus.address, &[google("g", BASE), Account::onedrive("m")]);
    let source = |account: Option<&str>| zbus::block_on(goa_token_source(&client, account));

    // A token with the scope of Drive: the scopes as Google says them, and a
    // listing of one file, with more to come.
    let scopes = ["openid", EMAIL, DRIVE];
    let server = GoogleServer::with(BASE, &scopes, &["a.txt", "b.txt"]);
    let report = probe_of(&server, source(None).unwrap()).run().unwrap();
    assert_eq!(
        report,
        Report {
            tokeninfo_status: 200,
            scopes: scopes.map(str::to_owned).to_vec(),
            files_status: 200,
            listing: Some(Listing {
                files: 1,
                more: true
            }),
            reason: None,
        }
    );
    assert_eq!(report.drive_scopes(), [DRIVE]);
    let text = report.to_string();
    assert!(text.contains("tokeninfo -> 200") && text.contains("1 scope(s) of Drive"));
    assert!(text.contains("files.list -> 200: 1 file(s) listed, with more pages"));

    // Two read-only requests with one token that GOA gave once, and the token
    // is in no address.
    let given = goa.given();
    assert_eq!(given.len(), 1);
    assert_eq!(given[0].0, "g");
    let token = given[0].1.clone();
    let seen = server.requests();
    let methods: Vec<_> = seen
        .iter()
        .map(|r| (r.method.as_str(), r.target.as_str()))
        .collect();
    assert_eq!(methods.len(), 2, "{methods:?}");
    assert_eq!(methods[0], ("POST", "/tokeninfo"));
    assert!(methods[1].1.starts_with("/drive/v3/files?pageSize=1&"));
    assert_eq!(methods[1].0, "GET");
    assert!(seen.iter().all(|r| !r.target.contains(&token)));
    assert_eq!(
        seen[0].content_type.as_deref(),
        Some("application/x-www-form-urlencoded")
    );
    assert!(seen[0].authorization.is_none());
    assert_eq!(seen[0].body, format!("access_token={token}"));
    assert_eq!(seen[1].authorization, Some(format!("Bearer {token}")));
    assert!(server.elsewhere().is_empty());
    said_nothing_of(&format!("{report:?}{report}"), &[token]);

    // A token without the scope of Drive: Google refuses the listing, and the
    // report says why, and that no scope of Drive was granted.
    let server = GoogleServer::with(BASE, &["openid", EMAIL], &["a.txt"]);
    let report = probe_of(&server, source(None).unwrap()).run().unwrap();
    assert_eq!(report.tokeninfo_status, 200);
    assert_eq!(report.scopes, ["openid", EMAIL]);
    assert!(report.drive_scopes().is_empty());
    assert_eq!(report.files_status, 403);
    assert_eq!(report.listing, None);
    assert_eq!(report.reason.as_deref(), Some("insufficientPermissions"));
    let text = report.to_string();
    assert!(text.contains("no scope of Drive") && text.contains("files.list -> 403"));
    assert!(text.contains("reason insufficientPermissions"));
    assert!(!text.contains("insufficient authentication scopes"));

    // A token that Google refuses altogether: no scopes, and a 401 for the
    // listing.
    let server = GoogleServer::with("another-", &[DRIVE], &["a.txt"]);
    let report = probe_of(&server, source(None).unwrap()).run().unwrap();
    assert_eq!(report.tokeninfo_status, 400);
    assert!(report.scopes.is_empty());
    assert_eq!(report.files_status, 401);
    assert_eq!(report.reason.as_deref(), Some("authError"));
    assert_eq!(server.requests().len(), 2);

    // Every token that GOA gave was asked for by a run, and none is in any
    // report.
    let given: Vec<String> = goa.given().into_iter().map(|(_, token)| token).collect();
    assert_eq!(given.len(), 3);
    assert!(given.iter().all(|token| token.starts_with(BASE)));

    // The account that the token comes from: the only Google account, or the
    // one that is named. An account of another provider is not one.
    goa.add(&google("h", "google-second-token"));
    let ambiguous = source(None).err().unwrap();
    assert!(says(&ambiguous).contains("more than one"), "{ambiguous:?}");
    let server = GoogleServer::with("google-", &[DRIVE], &[]);
    let report = probe_of(&server, source(Some("h")).unwrap()).run().unwrap();
    assert_eq!(report.files_status, 200);
    assert_eq!(
        report.listing,
        Some(Listing {
            files: 0,
            more: false
        })
    );
    assert_eq!(goa.given().last().unwrap().0, "h");
    for id in ["m", "nobody"] {
        let none = source(Some(id)).err().unwrap();
        assert!(says(&none).contains("no Google account"), "{none:?}");
    }

    // An account that cannot give a token is a sign in, and GOA's words are
    // in no error. Nothing is sent.
    goa.change_silently("h", |account| account.token = None);
    let server = GoogleServer::with("google-", &[DRIVE], &[]);
    let error = probe_of(&server, source(Some("h")).unwrap())
        .run()
        .unwrap_err();
    assert!(matches!(&error, EngineError::Other(text) if text.contains("sign in")));
    said_nothing_of(&format!("{error:?}{error}"), &[goa::FAILURE.to_owned()]);
    assert!(server.requests().is_empty());
}

#[test]
fn gdrive_probe_follows_no_redirect() {
    let server = GoogleServer::with(BASE, &[DRIVE], &["a.txt"]);
    server.redirect_to_elsewhere();
    let token = format!("{BASE}-0001");
    let report = probe_of(&server, fixed(&token)).run().unwrap();
    // The 302 is the answer, and nothing went to the address it names.
    assert_eq!((report.tokeninfo_status, report.files_status), (302, 302));
    assert!(report.scopes.is_empty() && report.listing.is_none());
    assert_eq!(server.requests().len(), 2);
    assert!(server.elsewhere().is_empty());
    said_nothing_of(&format!("{report:?}{report}"), &[token]);
}

#[test]
fn gdrive_probe_records_no_text_with_the_token() {
    // A server that puts the token in what it answers, as a scope and as the
    // reason for a refusal: the report has neither.
    let token = format!("{BASE}-0001");
    let server = GoogleServer::with(BASE, &[EMAIL], &[]);
    server.echo_the_token();
    let report = probe_of(&server, fixed(&token)).run().unwrap();
    assert_eq!(report.scopes, [EMAIL, "(unusable scope)"]);
    assert_eq!(report.files_status, 403);
    assert_eq!(report.reason, None);
    said_nothing_of(&format!("{report:?}{report}"), std::slice::from_ref(&token));

    // A token that cannot go in a header, or none at all, stops the probe
    // before any request, and the error is the same for each.
    for bad in ["", "two words", "new\nline", "caf\u{e9}"] {
        let error = probe_of(&server, fixed(bad)).run().unwrap_err();
        assert!(matches!(&error, EngineError::Other(_)), "{bad:?}");
        if !bad.is_empty() {
            said_nothing_of(&format!("{error:?}{error}"), &[bad.to_owned()]);
        }
    }
    let tokenless = probe_of(&server, Box::new(|| None));
    assert!(matches!(tokenless.run(), Err(EngineError::Other(text)) if text.contains("sign in")));
    assert_eq!(
        server.requests().len(),
        2,
        "only the first run sent anything"
    );
}

#[test]
fn gdrive_probe_takes_plain_http_only_to_loopback() {
    let ok = |tokeninfo: &str, drive: &str| Probe::new(tokeninfo, drive, Box::new(|| None)).is_ok();
    let (tokeninfo, drive) = (
        "https://accounts.example/tokeninfo",
        "https://drive.example/v3",
    );
    assert!(ok(tokeninfo, drive));
    assert!(ok(
        "http://127.0.0.1:1/tokeninfo",
        "http://[::1]:1/drive/v3"
    ));
    // A host name is not a loopback address, even one that resolves to it.
    assert!(!ok("http://localhost:1/tokeninfo", drive));
    assert!(!ok(tokeninfo, "http://localhost:1/drive/v3"));
    assert!(!ok("http://accounts.example/tokeninfo", drive));
    assert!(!ok(tokeninfo, "http://drive.example/v3"));
    assert!(!ok("ftp://127.0.0.1/tokeninfo", drive));
    // No user name, password, query or fragment in an address.
    for bad in [
        "https://user:secret@drive.example/v3",
        "https://drive.example/v3?key=1",
        "https://drive.example/v3#top",
    ] {
        assert!(!ok(tokeninfo, bad), "{bad}");
    }
    // Google's own addresses are accepted, and nothing is sent on making them.
    drop(Probe::google(Box::new(|| None)));
}
