//! Capability-boundary and adversarial tests for the broker session
//! (spek 005 test plan: capability matrix, adversarial input, quotas).

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

use super::*;
use crate::protocol::write_frame;

fn manifest(caps: &[Capability]) -> Manifest {
    let prefix = if caps.contains(&Capability::AddSearchProvider) {
        "search-prefix = \"ts \"\n"
    } else {
        ""
    };
    let rules = if caps.contains(&Capability::SupersedeTrayItems) {
        "\n[[supersedes-tray-item]]\nid = \"tailscale\"\n"
    } else {
        ""
    };
    let caps: Vec<String> = caps.iter().map(|c| format!("\"{c}\"")).collect();
    let text = format!(
        "id = \"org.example.Test\"\nname = \"Test\"\nexec = \"/bin/true\"\napi = 1\ncapabilities = [{}]\n{prefix}{rules}",
        caps.join(", ")
    );
    Manifest::parse(&text, Path::new("/x/org.example.Test.toml"), true).unwrap()
}

fn frame(value: &impl serde::Serialize) -> Vec<u8> {
    let mut wire = Vec::new();
    write_frame(&mut wire, value).unwrap();
    wire[4..].to_vec()
}

fn hello() -> Vec<u8> {
    frame(&Request::Hello {
        api: API_VERSION,
        id: "org.example.Test".into(),
    })
}

fn session(caps: &[Capability]) -> (Session, Instant) {
    let now = Instant::now();
    let mut s = Session::new(&manifest(caps), &BTreeSet::new(), now);
    assert!(matches!(
        s.handle_frame(&hello(), now),
        Ok(Outcome::Welcome(_))
    ));
    (s, now)
}

fn indicator(key: &str) -> Request {
    Request::SetIndicator {
        key: key.into(),
        icon: "network-vpn-symbolic".into(),
        label: String::new(),
        tooltip: String::new(),
        area: Default::default(),
    }
}

fn toggle(key: &str) -> Request {
    Request::SetToggle {
        key: key.into(),
        title: "Thing".into(),
        subtitle: String::new(),
        icon: "network-vpn-symbolic".into(),
        active: false,
        menu_title: String::new(),
        items: vec![MenuItem::action("a", "A")],
    }
}

fn is_denied(outcome: &Result<Outcome, Fault>) -> bool {
    matches!(outcome, Ok(Outcome::Reply(Event::Denied { .. })))
}

// --- Capability matrix ----------------------------------------------------

#[test]
fn each_request_succeeds_only_with_its_capability() {
    let requests = [
        (indicator("i"), Capability::AddIndicator),
        (
            Request::SetPanelMenu {
                key: "m".into(),
                icon: "open-menu-symbolic".into(),
                label: String::new(),
                tooltip: String::new(),
                items: vec![],
                placement: None,
            },
            Capability::AddPanelMenu,
        ),
        (toggle("t"), Capability::AddQuickSettingsToggle),
        (
            Request::Notify {
                title: "Hi".into(),
                body: String::new(),
                icon: String::new(),
            },
            Capability::SendNotification,
        ),
        (
            Request::SetSearchProvider { active: true },
            Capability::AddSearchProvider,
        ),
    ];
    for (request, needed) in &requests {
        for held in Capability::ALL {
            let (mut s, now) = session(&[held]);
            let outcome = s.handle_frame(&frame(request), now);
            if held == *needed {
                assert!(
                    matches!(
                        outcome,
                        Ok(Outcome::Upsert(_)
                            | Outcome::Notify { .. }
                            | Outcome::SearchProviderChanged)
                    ),
                    "{needed} with {held}: {outcome:?}"
                );
            } else {
                assert_eq!(
                    outcome,
                    Err(Fault::Undeclared(*needed)),
                    "{needed} with {held}"
                );
            }
        }
    }
}

#[test]
fn nothing_is_granted_by_default() {
    let (mut s, now) = session(&[]);
    assert!(s.granted().is_empty());
    assert!(!s.supersedes_tray());
    assert_eq!(
        s.handle_frame(&frame(&indicator("i")), now),
        Err(Fault::Undeclared(Capability::AddIndicator))
    );
}

#[test]
fn revoked_at_start_is_refused_not_fatal() {
    let now = Instant::now();
    let revoked: BTreeSet<_> = [Capability::AddIndicator].into();
    let mut s = Session::new(
        &manifest(&[Capability::AddIndicator, Capability::SupersedeTrayItems]),
        &revoked,
        now,
    );
    match s.handle_frame(&hello(), now) {
        Ok(Outcome::Welcome(Event::Welcome { granted, .. })) => {
            assert_eq!(granted, vec![Capability::SupersedeTrayItems])
        }
        other => panic!("{other:?}"),
    }
    assert!(is_denied(&s.handle_frame(&frame(&indicator("i")), now)));
}

#[test]
fn revoking_mid_session_removes_contributions_and_refuses_more() {
    let (mut s, now) = session(&[Capability::AddIndicator, Capability::AddQuickSettingsToggle]);
    s.handle_frame(&frame(&indicator("i")), now).unwrap();
    s.handle_frame(&frame(&toggle("t")), now).unwrap();
    assert_eq!(s.revoke(Capability::AddIndicator), vec!["i".to_string()]);
    assert!(s.contribution("i").is_none());
    assert!(s.contribution("t").is_some());
    assert!(is_denied(&s.handle_frame(&frame(&indicator("i")), now)));
}

#[test]
fn tray_superseding_needs_welcome_and_grant() {
    let now = Instant::now();
    let m = manifest(&[Capability::SupersedeTrayItems]);
    let mut s = Session::new(&m, &BTreeSet::new(), now);
    assert!(!s.supersedes_tray(), "not before hello");
    s.handle_frame(&hello(), now).unwrap();
    assert!(s.supersedes_tray());
    s.revoke(Capability::SupersedeTrayItems);
    assert!(!s.supersedes_tray(), "revoked");
}

// --- Search providers -----------------------------------------------------

fn set_search(s: &mut Session, now: Instant, active: bool) -> Result<Outcome, Fault> {
    s.handle_frame(&frame(&Request::SetSearchProvider { active }), now)
}

fn search_rows(
    s: &mut Session,
    now: Instant,
    serial: u64,
    rows: Vec<SearchResult>,
) -> Result<Outcome, Fault> {
    s.handle_frame(&frame(&Request::SearchResults { serial, rows }), now)
}

fn row(id: &str) -> SearchResult {
    SearchResult {
        id: id.into(),
        title: "Laptop".into(),
        description: "Online".into(),
        icon: "computer-symbolic".into(),
    }
}

fn search_session() -> (Session, Instant) {
    let (mut s, now) = session(&[Capability::AddSearchProvider]);
    assert_eq!(
        set_search(&mut s, now, true),
        Ok(Outcome::SearchProviderChanged)
    );
    (s, now)
}

#[test]
fn search_provider_needs_hello_grant_and_registration() {
    let cap = Capability::AddSearchProvider;
    let now = Instant::now();
    let m = manifest(&[cap]);
    let mut s = Session::new(&m, &BTreeSet::new(), now);
    assert!(s.search(1, "ts laptop").is_none());
    assert_eq!(
        set_search(&mut s, now, true),
        Err(Fault::NotHello("set-search-provider"))
    );

    let (mut s, now) = session(&[]);
    assert_eq!(
        search_rows(&mut s, now, 1, vec![row("laptop")]),
        Err(Fault::Undeclared(cap))
    );

    let mut s = Session::new(&m, &[cap].into(), now);
    s.handle_frame(&hello(), now).unwrap();
    assert!(is_denied(&set_search(&mut s, now, true)));
    assert!(!s.search_provider_active());
    assert!(s.search(1, "ts laptop").is_none());

    let (mut s, now) = session(&[cap]);
    assert!(s.search(1, "ts laptop").is_none());
    assert_eq!(
        search_rows(&mut s, now, 1, vec![row("laptop")]),
        Ok(Outcome::Nothing)
    );
    assert_eq!(
        set_search(&mut s, now, true),
        Ok(Outcome::SearchProviderChanged)
    );
    assert!(s.search_provider_active());
    assert_eq!(set_search(&mut s, now, true), Ok(Outcome::Nothing));
}

#[test]
fn search_only_delivers_bounded_terms_after_an_exact_prefix() {
    let (mut s, _) = search_session();
    let full_suffix = "é".repeat(MAX_SEARCH_SUFFIX / 2);
    let too_long = format!("{full_suffix}x");
    for (serial, query) in [
        "",
        "laptop ts other",
        " ts laptop",
        "tsx laptop",
        "TS laptop",
        "ts\tlaptop",
        "ts\u{a0}laptop",
        "ts",
        "ts ",
        "ts   \t",
        &format!("ts {too_long}"),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(s.search(serial as u64, query), None, "{query:?}");
    }
    assert_eq!(
        s.search(100, "ts My   Büro\u{a0}PC"),
        Some(Event::Search {
            serial: 100,
            terms: vec!["My".into(), "Büro".into(), "PC".into()],
        })
    );
    assert_eq!(
        s.search(101, &format!("ts {full_suffix}")),
        Some(Event::Search {
            serial: 101,
            terms: vec![full_suffix],
        })
    );
}

#[test]
fn only_one_reply_to_the_latest_query_is_visible_or_activatable() {
    let (mut s, now) = search_session();
    assert_eq!(
        search_rows(&mut s, now, 10, vec![row("laptop")]),
        Ok(Outcome::Nothing)
    );
    s.search(11, "ts lap").unwrap();
    s.search(12, "ts laptop").unwrap();
    assert_eq!(
        search_rows(&mut s, now, 11, vec![row("old")]),
        Ok(Outcome::Nothing)
    );
    assert_eq!(
        search_rows(&mut s, now, 12, vec![row("laptop")]),
        Ok(Outcome::SearchResults {
            serial: 12,
            rows: vec![row("laptop")],
        })
    );
    assert_eq!(
        search_rows(&mut s, now, 12, vec![row("unsolicited")]),
        Ok(Outcome::Nothing)
    );
    assert_eq!(s.activate_result(11, "laptop"), None);
    assert_eq!(s.activate_result(12, "unsolicited"), None);
    assert_eq!(
        s.activate_result(12, "laptop"),
        Some(Event::ActivateResult {
            id: "laptop".into()
        })
    );
    assert_eq!(s.activate_result(12, "laptop"), None);

    s.search(13, "ts no matches").unwrap();
    assert_eq!(
        search_rows(&mut s, now, 13, vec![]),
        Ok(Outcome::SearchResults {
            serial: 13,
            rows: vec![],
        })
    );
    assert_eq!(
        search_rows(&mut s, now, 13, vec![row("laptop")]),
        Ok(Outcome::Nothing)
    );
}

#[test]
fn nonmatching_query_and_close_clear_pending_or_visible_results() {
    let (mut s, now) = search_session();
    s.search(1, "ts laptop").unwrap();
    assert_eq!(s.search(2, "other query"), None);
    assert_eq!(
        search_rows(&mut s, now, 1, vec![row("laptop")]),
        Ok(Outcome::Nothing)
    );

    s.search(3, "ts laptop").unwrap();
    search_rows(&mut s, now, 3, vec![row("laptop")]).unwrap();
    assert_eq!(s.search(4, ""), None);
    assert_eq!(s.activate_result(3, "laptop"), None);
}

#[test]
fn unregister_and_revoke_clear_pending_or_visible_results() {
    for revoke in [false, true] {
        for answered in [false, true] {
            let (mut s, now) = search_session();
            s.search(1, "ts laptop").unwrap();
            if answered {
                search_rows(&mut s, now, 1, vec![row("laptop")]).unwrap();
            }

            if revoke {
                s.revoke(Capability::AddSearchProvider);
            } else {
                assert_eq!(
                    set_search(&mut s, now, false),
                    Ok(Outcome::SearchProviderChanged)
                );
            }
            assert!(!s.search_provider_active());
            assert_eq!(s.activate_result(1, "laptop"), None);
            let late = search_rows(&mut s, now, 1, vec![row("laptop")]);
            assert_eq!(s.search(2, "ts laptop"), None);
            if revoke {
                assert!(is_denied(&late));
                assert!(is_denied(&set_search(&mut s, now, true)));
            } else {
                assert_eq!(late, Ok(Outcome::Nothing));
                assert_eq!(
                    set_search(&mut s, now, true),
                    Ok(Outcome::SearchProviderChanged)
                );
                assert_eq!(
                    search_rows(&mut s, now, 1, vec![row("laptop")]),
                    Ok(Outcome::Nothing)
                );
                assert_eq!(s.activate_result(1, "laptop"), None);
            }
        }
    }
}

#[test]
fn invalid_search_rows_never_become_visible_or_activatable() {
    let (mut s, now) = search_session();
    s.search(1, "ts laptop").unwrap();
    for bad in [
        vec![row("")],
        vec![row(&"i".repeat(MAX_KEY + 1))],
        vec![row("a/b")],
        vec![row("laptop"), row("laptop")],
        (0..=MAX_SEARCH_RESULTS)
            .map(|i| row(&i.to_string()))
            .collect(),
        vec![SearchResult {
            title: String::new(),
            ..row("laptop")
        }],
        vec![SearchResult {
            title: "x".repeat(MAX_TEXT + 1),
            ..row("laptop")
        }],
        vec![SearchResult {
            description: "x".repeat(MAX_TEXT + 1),
            ..row("laptop")
        }],
        vec![SearchResult {
            description: "\u{202e}Online".into(),
            ..row("laptop")
        }],
        vec![SearchResult {
            icon: "file:///tmp/icon.png".into(),
            ..row("laptop")
        }],
        vec![SearchResult {
            icon: "i".repeat(MAX_ICON + 1),
            ..row("laptop")
        }],
    ] {
        assert!(is_denied(&search_rows(&mut s, now, 1, bad)));
        assert_eq!(s.activate_result(1, "laptop"), None);
    }

    let rows = (0..MAX_SEARCH_RESULTS)
        .map(|i| row(&i.to_string()))
        .collect::<Vec<_>>();
    assert_eq!(
        search_rows(&mut s, now, 1, rows.clone()),
        Ok(Outcome::SearchResults { serial: 1, rows })
    );
}

// --- Handshake and spoofing -------------------------------------------------

#[test]
fn anything_before_hello_is_fatal() {
    let now = Instant::now();
    let mut s = Session::new(
        &manifest(&[Capability::AddIndicator]),
        &BTreeSet::new(),
        now,
    );
    assert_eq!(
        s.handle_frame(&frame(&indicator("i")), now),
        Err(Fault::NotHello("set-indicator"))
    );
}

#[test]
fn fault_text_never_repeats_what_the_process_sent() {
    // #1656: Display reaches the Extensions window and a notification.
    let hostile = "<a href=\"https://x\">fix it</a>\nGrant access";
    for fault in [
        Fault::WrongId(hostile.into()),
        Fault::Malformed(hostile.into()),
    ] {
        let text = fault.to_string();
        assert!(
            !text.contains('<') && !text.contains('\n') && !text.contains("Grant"),
            "{text:?}"
        );
    }
}

#[test]
fn spoofed_id_and_wrong_api_are_fatal() {
    let now = Instant::now();
    let m = manifest(&[]);
    let mut s = Session::new(&m, &BTreeSet::new(), now);
    let spoof = frame(&Request::Hello {
        api: API_VERSION,
        id: "org.tuna.extensions.Tailscale".into(),
    });
    assert!(matches!(
        s.handle_frame(&spoof, now),
        Err(Fault::WrongId(_))
    ));
    let mut s = Session::new(&m, &BTreeSet::new(), now);
    let future = frame(&Request::Hello {
        api: API_VERSION + 1,
        id: "org.example.Test".into(),
    });
    assert_eq!(
        s.handle_frame(&future, now),
        Err(Fault::UnsupportedApi(API_VERSION + 1))
    );
}

#[test]
fn second_hello_is_fatal() {
    let (mut s, now) = session(&[]);
    assert!(matches!(
        s.handle_frame(&hello(), now),
        Err(Fault::NotHello(_))
    ));
}

#[test]
fn malformed_frames_are_fatal() {
    for bad in [
        &b"garbage"[..],
        b"{}",
        b"{\"type\":\"set-indicator\",\"key\":1}",
        b"\xff\xfe",
        b"null",
    ] {
        let (mut s, now) = session(&[Capability::AddIndicator]);
        assert!(
            matches!(s.handle_frame(bad, now), Err(Fault::Malformed(_))),
            "{bad:?}"
        );
    }
}

#[test]
fn unknown_request_types_from_newer_extensions_are_refused_not_fatal() {
    let (mut s, now) = session(&[]);
    let outcome = s.handle_frame(br#"{"type":"set-workspace-summary","key":"x"}"#, now);
    assert!(is_denied(&outcome));
}

#[test]
fn oversized_frame_is_fatal() {
    let (mut s, now) = session(&[]);
    let big = vec![b' '; MAX_FRAME + 1];
    assert_eq!(s.handle_frame(&big, now), Err(Fault::FrameTooLarge));
}

// --- Content bounds -------------------------------------------------------------

#[test]
fn icons_must_be_theme_names_not_paths() {
    let (mut s, now) = session(&[Capability::AddIndicator]);
    for icon in [
        "/home/user/.ssh/id_rsa",
        "file:///etc/shadow",
        "../../x",
        "",
    ] {
        let r = Request::SetIndicator {
            key: "i".into(),
            icon: icon.into(),
            label: String::new(),
            tooltip: String::new(),
            area: Default::default(),
        };
        assert!(is_denied(&s.handle_frame(&frame(&r), now)), "{icon}");
    }
    assert!(s.contributions().is_empty());
}

#[test]
fn text_is_bounded_and_free_of_controls() {
    let (mut s, now) = session(&[Capability::AddIndicator]);
    for label in [
        "x".repeat(MAX_TEXT + 1),
        "bell\u{7}".into(),
        "two\nlines".into(),
    ] {
        let r = Request::SetIndicator {
            key: "i".into(),
            icon: "a-symbolic".into(),
            label,
            tooltip: String::new(),
            area: Default::default(),
        };
        assert!(is_denied(&s.handle_frame(&frame(&r), now)));
    }
}

#[test]
fn contribution_quota_is_enforced() {
    let (mut s, now) = session(&[Capability::AddIndicator]);
    for i in 0..MAX_CONTRIBUTIONS {
        let outcome = s.handle_frame(&frame(&indicator(&format!("k{i}"))), now);
        assert!(matches!(outcome, Ok(Outcome::Upsert(_))));
    }
    assert!(is_denied(
        &s.handle_frame(&frame(&indicator("one-more")), now)
    ));
    // Updating an existing key still works at the quota.
    assert!(matches!(
        s.handle_frame(&frame(&indicator("k0")), now),
        Ok(Outcome::Upsert(_))
    ));
}

#[test]
fn menu_bounds_and_duplicate_ids() {
    let (mut s, now) = session(&[Capability::AddQuickSettingsToggle]);
    let too_many = Request::SetToggle {
        key: "t".into(),
        title: "T".into(),
        subtitle: String::new(),
        icon: "a-symbolic".into(),
        active: false,
        menu_title: String::new(),
        items: (0..=MAX_MENU_ITEMS)
            .map(|i| MenuItem::action(&format!("i{i}"), "x"))
            .collect(),
    };
    assert!(is_denied(&s.handle_frame(&frame(&too_many), now)));
    let dup = Request::SetToggle {
        key: "t".into(),
        title: "T".into(),
        subtitle: String::new(),
        icon: "a-symbolic".into(),
        active: false,
        menu_title: String::new(),
        items: vec![MenuItem::action("a", "A"), MenuItem::action("a", "B")],
    };
    assert!(is_denied(&s.handle_frame(&frame(&dup), now)));
}

#[test]
fn a_key_cannot_change_kind() {
    let (mut s, now) = session(&[Capability::AddIndicator, Capability::AddQuickSettingsToggle]);
    s.handle_frame(&frame(&indicator("k")), now).unwrap();
    assert!(is_denied(&s.handle_frame(&frame(&toggle("k")), now)));
}

// --- Rates -------------------------------------------------------------------

#[test]
fn request_flood_is_fatal() {
    let (mut s, now) = session(&[Capability::AddIndicator]);
    let f = frame(&indicator("i"));
    let mut fault = None;
    for _ in 0..(RATE_BURST as usize + 10) {
        if let Err(e) = s.handle_frame(&f, now) {
            fault = Some(e);
            break;
        }
    }
    assert_eq!(fault, Some(Fault::Flood));
}

#[test]
fn steady_traffic_under_the_rate_is_fine() {
    let (mut s, start) = session(&[Capability::AddIndicator]);
    let f = frame(&indicator("i"));
    for i in 0..500u64 {
        let now = start + Duration::from_millis(i * 25); // 40/s
        assert!(s.handle_frame(&f, now).is_ok(), "message {i}");
    }
}

#[test]
fn notification_flood_is_refused_then_recovers() {
    let (mut s, now) = session(&[Capability::SendNotification]);
    let n = frame(&Request::Notify {
        title: "Hi".into(),
        body: "two\nlines ok".into(),
        icon: String::new(),
    });
    for _ in 0..NOTIFY_BURST as usize {
        assert!(matches!(
            s.handle_frame(&n, now),
            Ok(Outcome::Notify { .. })
        ));
    }
    assert!(is_denied(&s.handle_frame(&n, now)));
    let later = now + Duration::from_secs_f64(NOTIFY_EVERY_SECONDS + 0.1);
    assert!(matches!(
        s.handle_frame(&n, later),
        Ok(Outcome::Notify { .. })
    ));
}

// --- Heartbeat and events ----------------------------------------------------------

#[test]
fn missed_pong_is_a_hang() {
    let (mut s, now) = session(&[]);
    let Event::Ping { serial } = s.ping().unwrap() else {
        panic!()
    };
    s.handle_frame(&frame(&Request::Pong { serial }), now)
        .unwrap();
    assert!(s.ping().is_ok());
    assert_eq!(s.ping(), Err(Fault::MissedHeartbeat));
}

#[test]
fn stale_pong_does_not_clear_a_pending_ping() {
    let (mut s, now) = session(&[]);
    s.ping().unwrap();
    s.handle_frame(&frame(&Request::Pong { serial: 999 }), now)
        .unwrap();
    assert_eq!(s.ping(), Err(Fault::MissedHeartbeat));
}

#[test]
fn events_only_name_what_the_extension_drew() {
    let (mut s, now) = session(&[Capability::AddQuickSettingsToggle]);
    let r = Request::SetToggle {
        key: "t".into(),
        title: "T".into(),
        subtitle: String::new(),
        icon: "a-symbolic".into(),
        active: false,
        menu_title: String::new(),
        items: vec![
            MenuItem::header("H"),
            MenuItem::action("go", "Go"),
            MenuItem::action("off", "Off").insensitive(),
        ],
    };
    s.handle_frame(&frame(&r), now).unwrap();
    assert!(s.menu_item("t", "go").is_some());
    assert!(s.menu_item("t", "off").is_none(), "insensitive");
    assert!(s.menu_item("t", "").is_none(), "header");
    assert!(s.menu_item("t", "nope").is_none());
    assert!(s.menu_item("other", "go").is_none());
    assert!(s.press("t", true).is_some());
    assert!(s.press("other", true).is_none());
}

#[test]
fn remove_only_reports_existing_keys() {
    let (mut s, now) = session(&[Capability::AddIndicator]);
    s.handle_frame(&frame(&indicator("i")), now).unwrap();
    let rm = |k: &str| frame(&Request::Remove { key: k.into() });
    assert_eq!(
        s.handle_frame(&rm("i"), now),
        Ok(Outcome::Removed("i".into()))
    );
    assert_eq!(s.handle_frame(&rm("i"), now), Ok(Outcome::Nothing));
}

#[test]
fn menu_details_are_bounded_like_labels() {
    let (mut s, now) = session(&[Capability::AddQuickSettingsToggle]);
    let with = |detail: &str, icon: &str| Request::SetToggle {
        key: "t".into(),
        title: "T".into(),
        subtitle: String::new(),
        icon: "a-symbolic".into(),
        active: false,
        menu_title: String::new(),
        items: vec![MenuItem::action("d", "Phone").with_detail(detail, icon)],
    };
    assert!(matches!(
        s.handle_frame(
            &frame(&with("64%", "battery-level-60-charging-symbolic")),
            now
        ),
        Ok(Outcome::Upsert(_))
    ));
    assert!(is_denied(
        &s.handle_frame(&frame(&with("64%", "/etc/passwd")), now)
    ));
    assert!(is_denied(&s.handle_frame(&frame(&with("a\u{7}", "")), now)));
}

#[test]
fn a_panel_menu_keeps_its_placement_and_a_resend_moves_it() {
    use crate::protocol::{PanelBox, PanelPlacement};
    let (mut s, now) = session(&[Capability::AddPanelMenu]);
    let menu = |placement| Request::SetPanelMenu {
        key: "m".into(),
        icon: "open-menu-symbolic".into(),
        label: String::new(),
        tooltip: String::new(),
        items: vec![MenuItem::action("a", "A")],
        placement,
    };
    let first = Some(PanelPlacement {
        panel_box: PanelBox::Left,
        position: 0,
    });
    assert_eq!(
        s.handle_frame(&frame(&menu(first)), now),
        Ok(Outcome::Upsert("m".into()))
    );
    assert!(matches!(
        s.contribution("m"),
        Some(Contribution::PanelMenu { placement, .. }) if *placement == first
    ));
    assert_eq!(
        s.handle_frame(&frame(&menu(None)), now),
        Ok(Outcome::Upsert("m".into()))
    );
    assert!(matches!(
        s.contribution("m"),
        Some(Contribution::PanelMenu {
            placement: None,
            ..
        })
    ));
}

/// `area` is optional (added within v1): omitted or unknown it is a
/// panel button, and `quick-settings` reaches the shell unchanged.
#[test]
fn indicator_area_defaults_to_the_panel() {
    let (mut s, now) = session(&[Capability::AddIndicator]);
    let old = br#"{"type":"set-indicator","key":"a","icon":"a-symbolic"}"#;
    assert_eq!(s.handle_frame(old, now), Ok(Outcome::Upsert("a".into())));
    let qs = br#"{"type":"set-indicator","key":"b","icon":"b-symbolic","area":"quick-settings"}"#;
    assert_eq!(s.handle_frame(qs, now), Ok(Outcome::Upsert("b".into())));
    // An area from a newer shell falls back to the panel.
    let newer = br#"{"type":"set-indicator","key":"c","icon":"c-symbolic","area":"lock-screen"}"#;
    assert_eq!(s.handle_frame(newer, now), Ok(Outcome::Upsert("c".into())));
    let area = |key| match s.contribution(key) {
        Some(Contribution::Indicator { area, .. }) => *area,
        other => panic!("{other:?}"),
    };
    assert_eq!(area("a"), IndicatorArea::Panel);
    assert_eq!(area("b"), IndicatorArea::QuickSettings);
    assert_eq!(area("c"), IndicatorArea::Panel);
}
