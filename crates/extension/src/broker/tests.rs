//! Capability-boundary and adversarial tests for the broker session
//! (spek 005 test plan: capability matrix, adversarial input, quotas).

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

use super::*;
use crate::protocol::write_frame;

fn manifest(caps: &[Capability]) -> Manifest {
    let caps: Vec<String> = caps.iter().map(|c| format!("\"{c}\"")).collect();
    let rules = if caps.iter().any(|c| c.contains("supersede")) {
        "\n[[supersedes-tray-item]]\nid = \"tailscale\"\n"
    } else {
        ""
    };
    let prefix = if caps.iter().any(|c| c.contains("add-search-provider")) {
        "search-prefix = \"ts \"\n"
    } else {
        ""
    };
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
        tone: Default::default(),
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
        tone: Default::default(),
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
                tone: Default::default(),
            },
            Capability::AddPanelMenu,
        ),
        (toggle("t"), Capability::AddQuickSettingsToggle),
        (
            decoration("d", "quick-settings-power", "accent", None),
            Capability::DecorateShell,
        ),
        (
            Request::Notify {
                title: "Hi".into(),
                body: String::new(),
                icon: String::new(),
                id: String::new(),
                actions: Vec::new(),
            },
            Capability::SendNotification,
        ),
    ];
    for (request, needed) in &requests {
        for held in Capability::ALL {
            let (mut s, now) = session(&[held]);
            let outcome = s.handle_frame(&frame(request), now);
            if held == *needed {
                assert!(
                    matches!(outcome, Ok(Outcome::Upsert(_) | Outcome::Notify { .. })),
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
    assert!(matches!(
        s.handle_frame(&hello(), now),
        Ok(Outcome::Welcome(_))
    ));
    assert!(s.supersedes_tray());
    s.revoke(Capability::SupersedeTrayItems);
    assert!(!s.supersedes_tray(), "revoked");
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
    let outcome = s.handle_frame(br#"{"type":"set-search-provider","key":"x"}"#, now);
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
            tone: Default::default(),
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
            tone: Default::default(),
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
        tone: Default::default(),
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
        tone: Default::default(),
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
        id: String::new(),
        actions: Vec::new(),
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

fn notify_with(id: &str, actions: &[(&str, &str)]) -> Request {
    Request::Notify {
        title: "Received a file".into(),
        body: String::new(),
        icon: String::new(),
        id: id.into(),
        actions: actions
            .iter()
            .map(|(id, label)| NotifyAction {
                id: (*id).into(),
                label: (*label).into(),
            })
            .collect(),
    }
}

#[test]
fn notification_actions_are_reported_only_as_sent() {
    let (mut s, now) = session(&[Capability::SendNotification]);
    let sent = frame(&notify_with(
        "taildrop",
        &[("open", "Open"), ("show", "Show in Files")],
    ));
    assert!(matches!(
        s.handle_frame(&sent, now),
        Ok(Outcome::Notify { .. })
    ));
    assert_eq!(
        s.notification_action("taildrop", "open"),
        Some(Event::NotificationAction {
            id: "taildrop".into(),
            action: "open".into()
        })
    );
    assert_eq!(s.notification_action("taildrop", "delete"), None);
    assert_eq!(s.notification_action("other", "open"), None);
    // A resend replaces the set; the old action is no longer reported.
    let again = frame(&notify_with("taildrop", &[("show", "Show in Files")]));
    assert!(matches!(
        s.handle_frame(&again, now),
        Ok(Outcome::Notify { .. })
    ));
    assert_eq!(s.notification_action("taildrop", "open"), None);
    assert!(s.notification_action("taildrop", "show").is_some());
}

#[test]
fn bad_notification_actions_are_refused() {
    let (mut s, now) = session(&[Capability::SendNotification]);
    let cases = [
        notify_with("n", &[("a", "A"), ("b", "B"), ("c", "C"), ("d", "D")]),
        notify_with("", &[("a", "A")]),
        notify_with("bad id", &[("a", "A")]),
        notify_with("n", &[("bad id", "A")]),
        notify_with("n", &[("", "A")]),
        notify_with("n", &[("a", "")]),
        notify_with("n", &[("a", "line\nbreak")]),
        notify_with("n", &[("a", "A"), ("a", "B")]),
    ];
    for (i, case) in cases.iter().enumerate() {
        let later = now + Duration::from_secs(10 * (i as u64 + 1));
        assert!(is_denied(&s.handle_frame(&frame(case), later)), "case {i}");
    }
    assert_eq!(s.notification_action("n", "a"), None);
}

#[test]
fn notification_keys_are_bounded() {
    let (mut s, now) = session(&[Capability::SendNotification]);
    for i in 0..=MAX_NOTIFY_KEYS {
        let later = now + Duration::from_secs(10 * (i as u64 + 1));
        let sent = frame(&notify_with(&format!("n{i}"), &[("a", "A")]));
        assert!(matches!(
            s.handle_frame(&sent, later),
            Ok(Outcome::Notify { .. })
        ));
    }
    assert_eq!(s.notification_action("n0", "a"), None, "oldest forgotten");
    assert!(s
        .notification_action(&format!("n{MAX_NOTIFY_KEYS}"), "a")
        .is_some());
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
fn an_extension_left_alone_is_pinged_rarely() {
    let (mut s, now) = session(&[Capability::ReadSystemStatus]);
    let at = |beat: u64| now + Duration::from_secs(beat * HEARTBEAT_SECONDS);
    let answer = |s: &mut Session, beat| {
        let Some(ping) = s.heartbeat(at(beat)).unwrap() else {
            return false;
        };
        s.sent(&ping);
        let Event::Ping { serial } = ping else {
            panic!()
        };
        let pong = frame(&Request::Pong { serial });
        s.handle_frame(&pong, at(beat)).unwrap();
        true
    };
    assert!(answer(&mut s, 1), "it just said hello");
    let idle = IDLE_HEARTBEAT_SECONDS / HEARTBEAT_SECONDS;
    assert!((2..=idle).all(|beat| !answer(&mut s, beat)));
    assert!(answer(&mut s, idle + 1));
    assert!(!answer(&mut s, idle + 2));

    // Used again, by either side: asked at the next beat.
    s.sent(&Event::Activate {
        key: "t".into(),
        active: true,
    });
    assert!(answer(&mut s, idle + 3));
    let subscribe = frame(&Request::Subscribe {
        topic: "uptime".into(),
    });
    s.handle_frame(&subscribe, at(idle + 3)).unwrap();
    assert!(matches!(s.heartbeat(at(idle + 4)), Ok(Some(_))));
    // A hang shows at the next beat, however idle it is.
    assert_eq!(s.heartbeat(at(idle + 5)), Err(Fault::MissedHeartbeat));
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
        tone: Default::default(),
    };
    s.handle_frame(&frame(&r), now).unwrap();
    assert!(s.menu_item("t", "go", None).is_some());
    assert!(s.menu_item("t", "off", None).is_none(), "insensitive");
    assert!(s.menu_item("t", "", None).is_none(), "header");
    assert!(s.menu_item("t", "nope", None).is_none());
    assert!(s.menu_item("other", "go", None).is_none());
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
        tone: Default::default(),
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
        tone: Default::default(),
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

// --- Decorations -----------------------------------------------------------

fn decoration(key: &str, anchor: &str, tone: &str, badge: Option<serde_json::Value>) -> Request {
    Request::SetDecoration {
        key: key.into(),
        anchor: anchor.into(),
        tone: tone.into(),
        badge,
    }
}

#[test]
fn decorations_need_their_own_capability_and_hold_tone_and_badge() {
    let r = decoration(
        "d",
        "quick-settings-power",
        "warning",
        Some(serde_json::json!(12)),
    );
    let (mut s, now) = session(&[Capability::AddIndicator]);
    assert_eq!(
        s.handle_frame(&frame(&r), now),
        Err(Fault::Undeclared(Capability::DecorateShell))
    );
    let (mut s, now) = session(&[Capability::DecorateShell]);
    assert_eq!(
        s.handle_frame(&frame(&r), now),
        Ok(Outcome::Upsert("d".into()))
    );
    assert_eq!(
        s.contribution("d"),
        Some(&Contribution::Decoration {
            anchor: crate::decoration::Anchor::QuickSettingsPower,
            tone: crate::decoration::Tone::Warning,
            badge: Some(crate::decoration::Badge::Count(12)),
        })
    );
    // Revoking removes it at once.
    assert_eq!(s.revoke(Capability::DecorateShell), vec!["d".to_string()]);
}

#[test]
fn decorations_outside_the_allowlist_are_refused_not_fatal() {
    let (mut s, now) = session(&[Capability::DecorateShell]);
    let cases = [
        decoration("d", "clock", "accent", None),
        decoration("d", "lock-screen", "accent", None),
        decoration("d", "quick-settings-power", "red", None),
        decoration(
            "d",
            "quick-settings-power",
            "accent",
            Some(serde_json::json!(100)),
        ),
        decoration(
            "d",
            "quick-settings-power",
            "accent",
            Some(serde_json::json!(0)),
        ),
        decoration(
            "d",
            "quick-settings-power",
            "accent",
            Some(serde_json::json!("lots")),
        ),
        decoration("bad key!", "quick-settings-power", "accent", None),
    ];
    for r in cases {
        assert!(is_denied(&s.handle_frame(&frame(&r), now)), "{r:?}");
    }
    assert!(s.contributions().is_empty());
    // A dot is fine.
    let ok = decoration(
        "d",
        "quick-settings-power",
        "error",
        Some(serde_json::json!("dot")),
    );
    assert_eq!(
        s.handle_frame(&frame(&ok), now),
        Ok(Outcome::Upsert("d".into()))
    );
}

#[test]
fn one_decoration_per_anchor_within_a_session() {
    let (mut s, now) = session(&[Capability::DecorateShell]);
    let first = decoration("a", "quick-settings-power", "accent", None);
    assert_eq!(
        s.handle_frame(&frame(&first), now),
        Ok(Outcome::Upsert("a".into()))
    );
    let second = decoration("b", "quick-settings-power", "error", None);
    assert!(is_denied(&s.handle_frame(&frame(&second), now)));
    // Resending the same key updates in place.
    let update = decoration("a", "quick-settings-power", "error", None);
    assert_eq!(
        s.handle_frame(&frame(&update), now),
        Ok(Outcome::Upsert("a".into()))
    );
    // Removing frees the anchor.
    s.handle_frame(&frame(&Request::Remove { key: "a".into() }), now)
        .unwrap();
    assert_eq!(
        s.handle_frame(&frame(&second), now),
        Ok(Outcome::Upsert("b".into()))
    );
}

/// A menu's rows as JSON, as an extension in any language sends them.
fn menu_json(rows: &str) -> Vec<u8> {
    format!(r#"{{"type":"set-panel-menu","key":"m","icon":"a-symbolic","items":{rows}}}"#)
        .into_bytes()
}

#[test]
fn subtitles_switches_and_progress_are_drawn_and_only_the_switch_reports() {
    let (mut s, now) = session(&[Capability::AddPanelMenu]);
    let rows = r#"[
        {"id":"sw","label":"Share","subtitle":"3 devices","kind":"switch","checked":true},
        {"id":"half","label":"Copying","kind":"progress","fraction":0.5},
        {"id":"busy","label":"Waiting","kind":"progress"}]"#;
    assert_eq!(
        s.handle_frame(&menu_json(rows), now),
        Ok(Outcome::Upsert("m".into()))
    );
    let json = serde_json::to_value(s.contribution("m").unwrap()).unwrap();
    let items = &json["PanelMenu"]["items"];
    assert_eq!(items[0]["kind"], "switch");
    assert_eq!(items[0]["subtitle"], "3 devices");
    assert_eq!(items[1]["kind"], "progress");
    assert_eq!(items[1]["fraction"], 0.5);
    assert!(items[2].get("fraction").is_none(), "indeterminate");
    assert_eq!(
        s.menu_item("m", "sw", None),
        Some(Event::MenuItem {
            key: "m".into(),
            item: "sw".into(),
            value: None,
        })
    );
    assert_eq!(s.menu_item("m", "half", None), None);
    assert_eq!(s.menu_item("m", "busy", None), None);
}

#[test]
fn subtitle_and_fraction_bounds_refuse_the_menu_and_keep_the_extension() {
    let (mut s, now) = session(&[Capability::AddPanelMenu]);
    let long = "x".repeat(MAX_TEXT + 1);
    for bad in [
        format!(r#"[{{"id":"a","label":"A","subtitle":"{long}"}}]"#),
        r#"[{"id":"a","label":"A","subtitle":"two\nlines"}]"#.to_owned(),
        r#"[{"id":"p","kind":"progress","fraction":1.01}]"#.to_owned(),
        r#"[{"id":"p","kind":"progress","fraction":-0.01}]"#.to_owned(),
        r#"[{"id":"","kind":"progress","fraction":0.5}]"#.to_owned(),
    ] {
        assert!(is_denied(&s.handle_frame(&menu_json(&bad), now)), "{bad}");
    }
    let edge = "x".repeat(MAX_TEXT);
    let good = format!(
        r#"[{{"id":"a","label":"A","subtitle":"{edge}"}},
            {{"id":"p","kind":"progress","fraction":0}},
            {{"id":"q","kind":"progress","fraction":1}}]"#
    );
    assert_eq!(
        s.handle_frame(&menu_json(&good), now),
        Ok(Outcome::Upsert("m".into()))
    );
}

#[test]
fn a_row_kind_from_a_newer_api_is_an_action_row() {
    let (mut s, now) = session(&[Capability::AddPanelMenu]);
    let rows = r#"[{"id":"new","label":"Colour","kind":"colour-wheel","hue":3}]"#;
    assert_eq!(
        s.handle_frame(&menu_json(rows), now),
        Ok(Outcome::Upsert("m".into()))
    );
    let row = s.row("m", "new").expect("the row reports");
    assert_eq!(
        (row.label.as_str(), row.kind),
        ("Colour", MenuItemKind::Action)
    );
}

#[test]
fn welcome_names_every_feature() {
    let now = Instant::now();
    let mut s = Session::new(&manifest(&[]), &BTreeSet::new(), now);
    let Ok(Outcome::Welcome(event)) = s.handle_frame(&hello(), now) else {
        panic!("no welcome");
    };
    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["features"], serde_json::json!(FEATURES));
    for feature in [
        "notification-actions",
        "menu-item-kinds",
        "system-status",
        "search-provider",
        "tone",
    ] {
        assert!(FEATURES.contains(&feature), "{feature}");
    }
}

#[test]
fn a_contributions_tone_reaches_the_shell_and_updates_in_place() {
    let (mut s, now) = session(&[Capability::AddIndicator, Capability::AddQuickSettingsToggle]);
    for request in [indicator("i"), toggle("t")] {
        for tone in [IconTone::Warning, IconTone::Error, IconTone::Normal] {
            let sent = request.clone().with_tone(tone);
            let Ok(Outcome::Upsert(key)) = s.handle_frame(&frame(&sent), now) else {
                panic!("{tone:?} refused");
            };
            match s.contribution(&key) {
                Some(
                    Contribution::Indicator { tone: drawn, .. }
                    | Contribution::Toggle { tone: drawn, .. },
                ) => assert_eq!(*drawn, tone),
                other => panic!("{other:?}"),
            }
        }
    }
    assert_eq!(s.contributions().len(), 2);
}

// --- System status --------------------------------------------------------

const STATUS_CAP: &str = "read-system-status";

/// A welcomed session whose manifest declares `declared`, with `revoked`
/// taken back.
fn status_session(declared: &[&str], revoked: &[&str]) -> (Session, Instant) {
    let caps: Vec<String> = declared.iter().map(|c| format!("\"{c}\"")).collect();
    let text = format!(
        "id = \"org.example.Test\"\nname = \"Test\"\nexec = \"/bin/true\"\napi = 1\ncapabilities = [{}]\n",
        caps.join(", ")
    );
    let manifest = Manifest::parse(&text, Path::new("/x/org.example.Test.toml"), true)
        .expect("the manifest is valid");
    let revoked = revoked.iter().map(|c| c.parse().unwrap()).collect();
    let now = Instant::now();
    let mut s = Session::new(&manifest, &revoked, now);
    s.handle_frame(&hello(), now).unwrap();
    (s, now)
}

fn topic_request(kind: &str, topic: &str) -> Vec<u8> {
    frame(&serde_json::json!({"type": kind, "topic": topic}))
}

#[test]
fn subscribing_needs_read_system_status() {
    for kind in ["subscribe", "unsubscribe"] {
        let (mut s, now) = status_session(&[STATUS_CAP], &[STATUS_CAP]);
        assert_eq!(
            s.handle_frame(&topic_request(kind, "restart-pending"), now),
            Ok(deny(kind, "`read-system-status` was revoked"))
        );
        // Never declared: a protocol violation, as for any capability.
        let (mut s, now) = status_session(&["add-indicator"], &[]);
        let fault = s
            .handle_frame(&topic_request(kind, "restart-pending"), now)
            .expect_err("an undeclared capability closes the connection");
        assert_eq!(
            fault.to_string(),
            "used `read-system-status`, which its manifest does not declare"
        );
    }
}

#[test]
fn unknown_topics_are_denied_so_extensions_can_probe() {
    let (mut s, now) = status_session(&[STATUS_CAP], &[]);
    for topic in ["", "battery", "Uptime", "restart-pending "] {
        for kind in ["subscribe", "unsubscribe"] {
            assert_eq!(
                s.handle_frame(&topic_request(kind, topic), now),
                Ok(deny(kind, "unknown topic")),
                "{kind} {topic:?}"
            );
        }
    }
    let known = s.handle_frame(&topic_request("subscribe", "uptime"), now);
    assert!(!is_denied(&known), "{known:?}");
}

#[test]
fn a_subscription_reports_until_it_ends_or_is_revoked() {
    let readings = Readings {
        restart: None,
        uptime: Some(crate::system_status::Uptime { seconds: 7 }),
    };
    let status = Event::Status {
        topic: "uptime".into(),
        value: serde_json::json!({"seconds": 7}),
    };
    let (mut s, now) = status_session(&[STATUS_CAP], &[]);
    assert!(s.status_due(&readings, now).is_empty(), "not subscribed");
    let subscribe = topic_request("subscribe", "uptime");
    assert_eq!(s.handle_frame(&subscribe, now), Ok(Outcome::Subscribed));
    assert_eq!(s.topics().collect::<Vec<_>>(), [Topic::Uptime]);
    assert_eq!(s.status_due(&readings, now), [status]);
    assert!(s.status_due(&readings, now).is_empty(), "sent once");
    assert_eq!(
        s.handle_frame(&topic_request("unsubscribe", "uptime"), now),
        Ok(Outcome::Nothing)
    );
    assert_eq!(s.topics().count(), 0);
    s.handle_frame(&subscribe, now).unwrap();
    s.revoke(Capability::ReadSystemStatus);
    assert!(s.status_due(&readings, now).is_empty(), "revoked");
    assert!(is_denied(&s.handle_frame(&subscribe, now)));
}

// --- Search ---------------------------------------------------------------

fn row(id: &str) -> SearchResult {
    SearchResult {
        id: id.into(),
        label: "Open files".into(),
        subtitle: "laptop".into(),
        icon: "folder-remote-symbolic".into(),
    }
}

fn answer(serial: u64, results: Vec<SearchResult>) -> Vec<u8> {
    frame(&Request::SearchResults { serial, results })
}

#[test]
fn search_terms_are_sent_only_after_the_declared_prefix() {
    let (mut s, _) = session(&[Capability::AddSearchProvider]);
    // Everything typed on the way to the prefix, beside it, or elsewhere.
    for query in [
        "",
        "t",
        "ts",
        "ts ",
        "ts   ",
        "tsk",
        "tslap",
        " ts lap",
        "my ts lap",
        "password",
        "é",
        "tsé",
        "ts\u{a0}lap",
    ] {
        assert_eq!(s.search(query), None, "{query:?}");
    }
    let search = |serial, terms: &[&str]| {
        Some(Event::Search {
            serial,
            terms: terms.iter().map(|t| t.to_string()).collect(),
        })
    };
    // Only the words after it, and never the prefix.
    assert_eq!(s.search("ts l"), search(1, &["l"]));
    assert_eq!(s.search("TS  Lap  Top "), search(2, &["lap", "top"]));
    let long = format!("ts {}", "x".repeat(MAX_TEXT));
    assert_eq!(s.search(&long), None, "a paste is not a search");
}

#[test]
fn search_needs_the_grant_and_hello() {
    let manifest = manifest(&[Capability::AddSearchProvider]);
    let now = Instant::now();
    let mut s = Session::new(&manifest, &BTreeSet::new(), now);
    assert_eq!(s.search("ts lap"), None, "before hello");
    let revoked = BTreeSet::from([Capability::AddSearchProvider]);
    let mut s = Session::new(&manifest, &revoked, now);
    s.handle_frame(&hello(), now).unwrap();
    assert_eq!(s.search("ts lap"), None, "revoked");
    assert_eq!(
        s.handle_frame(&answer(1, vec![row("a")]), now),
        Ok(deny("search-results", "`add-search-provider` was revoked"))
    );
    let (mut s, now) = session(&[Capability::AddIndicator]);
    assert_eq!(s.search("ts lap"), None, "not declared");
    assert_eq!(
        s.handle_frame(&answer(1, vec![]), now),
        Err(Fault::Undeclared(Capability::AddSearchProvider))
    );
}

#[test]
fn only_the_first_answer_to_the_newest_search_is_shown_and_activated() {
    let (mut s, now) = session(&[Capability::AddSearchProvider]);
    let first = answer(1, vec![row("a")]);
    assert_eq!(s.handle_frame(&first, now), Ok(Outcome::Nothing), "unasked");
    s.search("ts l").unwrap();
    s.search("ts la").unwrap();
    assert_eq!(s.handle_frame(&first, now), Ok(Outcome::Nothing), "stale");
    assert_eq!(s.activate_result("a"), None);
    assert_eq!(
        s.handle_frame(&answer(2, vec![row("b")]), now),
        Ok(Outcome::SearchResults(vec![row("b")]))
    );
    // A row never changes under the pointer.
    assert_eq!(
        s.handle_frame(&answer(2, vec![row("c")]), now),
        Ok(Outcome::Nothing)
    );
    assert_eq!(
        s.activate_result("b"),
        Some(Event::ActivateResult { id: "b".into() })
    );
    assert_eq!(s.activate_result("c"), None, "never shown");
    // The search ends when the text changes, and when the grant goes.
    assert_eq!(s.search("ts"), None);
    assert_eq!(s.activate_result("b"), None);
    s.search("ts lap").unwrap();
    s.handle_frame(&answer(3, vec![row("b")]), now).unwrap();
    s.revoke(Capability::AddSearchProvider);
    assert_eq!(s.activate_result("b"), None);
    assert_eq!(s.search("ts lap"), None);
}

#[test]
fn search_results_are_bounded_and_checked() {
    let (mut s, now) = session(&[Capability::AddSearchProvider]);
    s.search("ts lap").unwrap();
    let rows = |n: usize| (0..n).map(|i| row(&i.to_string())).collect::<Vec<_>>();
    let edit = |change: fn(&mut SearchResult)| {
        let mut r = row("a");
        change(&mut r);
        vec![r]
    };
    for bad in [
        rows(MAX_SEARCH_RESULTS + 1),
        vec![row("a"), row("a")],
        edit(|r| r.id.clear()),
        edit(|r| r.label = " ".into()),
        edit(|r| r.label = "x".repeat(MAX_TEXT + 1)),
        edit(|r| r.subtitle = "two\nlines".into()),
        edit(|r| r.icon = "/etc/passwd".into()),
    ] {
        let outcome = s.handle_frame(&answer(1, bad.clone()), now);
        assert!(is_denied(&outcome), "{bad:?}: {outcome:?}");
    }
    // A refused answer can still be corrected.
    let full = rows(MAX_SEARCH_RESULTS);
    assert_eq!(
        s.handle_frame(&answer(1, full.clone()), now),
        Ok(Outcome::SearchResults(full))
    );
}

fn secret(text: &str) -> Vec<u8> {
    frame(&Request::CopySecret {
        text: SecretText(text.into()),
    })
}

#[test]
fn a_secret_is_copied_once_for_each_choice_the_user_makes() {
    let (mut s, now) = session(&[Capability::AddSearchProvider, Capability::SetClipboard]);
    let copied = || Ok(Outcome::CopySecret(SecretText("hunter2".into())));
    assert!(
        is_denied(&s.handle_frame(&secret("hunter2"), now)),
        "unasked"
    );
    s.search("ts bank").unwrap();
    s.handle_frame(&answer(1, vec![row("a")]), now).unwrap();
    assert!(
        is_denied(&s.handle_frame(&secret("hunter2"), now)),
        "only shown"
    );

    s.activate_result("never-shown");
    assert!(is_denied(&s.handle_frame(&secret("hunter2"), now)));
    s.activate_result("a").unwrap();
    assert_eq!(s.handle_frame(&secret("hunter2"), now), copied());
    assert!(
        is_denied(&s.handle_frame(&secret("hunter2"), now)),
        "a second"
    );

    s.activate_result("a").unwrap();
    let late = Instant::now() + Duration::from_secs(CHOICE_SECONDS + 1);
    assert!(is_denied(&s.handle_frame(&secret("hunter2"), late)), "late");

    s.activate_result("a").unwrap();
    for bad in ["", "a\0b", &"x".repeat(MAX_SECRET + 1)] {
        assert!(is_denied(&s.handle_frame(&secret(bad), now)));
    }
    s.revoke(Capability::SetClipboard);
    assert!(
        is_denied(&s.handle_frame(&secret("hunter2"), now)),
        "revoked"
    );
}

#[test]
fn a_secret_never_reaches_a_log_and_needs_its_capability() {
    let outcome = Outcome::CopySecret(SecretText("hunter2".into()));
    assert!(!format!("{outcome:?}").contains("hunter2"));
    let (mut s, now) = session(&[Capability::AddSearchProvider]);
    assert_eq!(
        s.handle_frame(&secret("hunter2"), now),
        Err(Fault::Undeclared(Capability::SetClipboard))
    );
}
