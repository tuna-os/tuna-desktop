use super::*;

const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

fn state(state: &str, user_id: &str) -> Signal {
    let peer_key = if state == "paired" { KEY } else { "" };
    Signal::StateChanged {
        state: state.into(),
        peer_key: peer_key.into(),
        user_id: user_id.into(),
    }
}

fn ended(reason: &str) -> Signal {
    Signal::SessionEnded {
        side: "host".into(),
        reason: reason.into(),
    }
}

fn waiting() -> Model {
    let mut model = Model::default();
    assert_eq!(model.press(Press::Invite), Some(Call::StartInvitation));
    let reply = Reply::Invitation {
        code: Zeroizing::new("ABCDE-FGHJK".into()),
        label: "amber-otter".into(),
    };
    assert_eq!(model.replied(Call::StartInvitation, reply), None);
    model
}

fn prompted(user_id: &str) -> Model {
    let mut model = waiting();
    assert_eq!(model.signalled(state("paired", user_id)), None);
    model
}

#[test]
fn a_verified_helper_is_shown_by_matrix_id_and_another_by_the_whole_key() {
    let verified = Helper::Verified("@sam:example.org".into());
    assert_eq!(
        *prompted("@sam:example.org").screen(),
        Screen::Prompt(verified)
    );
    let key = "0011 2233 4455 6677 8899 aabb ccdd eeff 0011 2233 4455 6677 8899 aabb ccdd eeff";
    assert_eq!(
        *prompted("").screen(),
        Screen::Prompt(Helper::Key(key.into()))
    );
}

#[test]
fn a_matrix_id_that_could_read_as_another_is_shown_as_the_key_without_the_mark() {
    for id in [
        // Bidirectional overrides and isolates reorder what is read.
        "@\u{202e}gro.elpmaxe:mas@\u{202c}:evil.org\u{202e}",
        "@sam:\u{2066}example.org\u{2069}",
        // Nothing to see.
        "@sam\u{200b}:example.org",
        "@sam:exam\u{ad}ple.org",
        // A Cyrillic letter that looks like a Latin one.
        "@s\u{430}m:example.org",
    ] {
        let screen = prompted(id).screen().clone();
        assert!(
            matches!(screen, Screen::Prompt(Helper::Key(_))),
            "{id:?}: {screen:?}"
        );
    }
    // Every printable ASCII character stays.
    let id = "@a.b_c=d-e/f+g!~:matrix.example.org:8448";
    assert_eq!(
        *prompted(id).screen(),
        Screen::Prompt(Helper::Verified(id.into()))
    );
}

#[test]
fn no_prompt_is_shown_before_paired_is_reported() {
    let mut model = waiting();
    for press in [Press::ViewOnly, Press::Refuse, Press::End, Press::Invite] {
        assert_eq!(model.press(press), None);
    }
    model.signalled(state("waiting", ""));
    assert!(matches!(model.screen(), Screen::Waiting { .. }));
}

#[test]
fn only_the_view_only_press_asks_for_allow() {
    let mut model = prompted("");
    // Nothing but a press: not a repeated report, not a stray reply.
    assert_eq!(model.signalled(state("paired", "@eve:example.org")), None);
    assert_eq!(model.replied(Call::Allow, Reply::Done), None);
    assert!(matches!(model.screen(), Screen::Prompt(Helper::Key(_))));
    assert_eq!(model.press(Press::ViewOnly), Some(Call::Allow));
    assert_eq!(model.press(Press::ViewOnly), None);
    model.replied(Call::Allow, Reply::Done);
    assert!(matches!(model.screen(), Screen::Session(_)));
    assert_eq!(model.press(Press::End), Some(Call::End));
    model.signalled(ended("ended"));
    assert_eq!(*model.screen(), Screen::Over(ending("ended")));
}

#[test]
fn refuse_and_cancel_ask_for_their_methods() {
    let mut model = prompted("");
    assert_eq!(model.press(Press::Refuse), Some(Call::Refuse));
    model.replied(Call::Refuse, Reply::Done);
    assert_eq!(*model.screen(), Screen::Over(REFUSED));

    let mut model = waiting();
    assert_eq!(model.press(Press::Cancel), Some(Call::CancelInvitation));
    model.signalled(state("cancelled", ""));
    model.replied(Call::CancelInvitation, Reply::Done);
    assert_eq!(*model.screen(), Screen::Over(CANCELLED));
}

#[test]
fn a_pairing_that_beat_cancel_is_refused_and_never_prompts() {
    let mut model = waiting();
    model.press(Press::Cancel);
    model.replied(Call::CancelInvitation, Reply::Done);
    assert_eq!(
        model.signalled(state("paired", "@sam:example.org")),
        Some(Call::Refuse)
    );
    assert_eq!(*model.screen(), Screen::Refusing);
}

#[test]
fn a_late_reply_or_signal_brings_no_prompt_or_session_back() {
    let mut model = prompted("");
    model.press(Press::ViewOnly);
    model.signalled(ended("ended-by-peer"));
    let over = Screen::Over(ending("ended-by-peer"));
    model.replied(Call::Allow, Reply::Done);
    model.signalled(state("paired", ""));
    assert_eq!(*model.screen(), over);
    // Nor on the way to the next invitation.
    model.press(Press::Invite);
    model.signalled(state("paired", ""));
    model.signalled(ended("lost"));
    assert_eq!(*model.screen(), Screen::Inviting);
}

#[test]
fn each_failure_to_invite_is_said_in_plain_words() {
    for (name, message) in [
        ("org.tunaos.Assist1.Error.NoAccount", NO_ACCOUNT),
        ("org.tunaos.Assist1.Error.NoNetwork", NO_NETWORK),
        ("org.tunaos.Assist1.Error.Busy", BUSY),
        ("org.tunaos.Assist1.Error.Failed", FAILED),
        ("org.freedesktop.DBus.Error.ServiceUnknown", UNAVAILABLE),
    ] {
        let mut model = Model::default();
        model.press(Press::Invite);
        model.replied(Call::StartInvitation, Reply::Error(name.into()));
        assert_eq!(*model.screen(), Screen::Over(message), "{name}");
        assert_eq!(model.press(Press::Invite), Some(Call::StartInvitation));
    }
}

#[test]
fn an_invitation_that_ends_says_why() {
    for (name, message) in [
        ("expired", EXPIRED),
        ("too-many-attempts", TOO_MANY),
        ("failed", FAILED),
    ] {
        let mut model = waiting();
        model.signalled(state(name, ""));
        assert_eq!(*model.screen(), Screen::Over(message), "{name}");
    }
}

#[test]
fn every_session_end_reason_has_its_own_words() {
    let reasons = [
        "ended",
        "refused",
        "no-answer",
        "ended-by-peer",
        "silence",
        "lifetime",
        "protocol",
        "flood",
        "lost",
        "off-subnet",
        "locked",
        "no-lock-state",
        "portal",
        "no-video",
        "video",
    ];
    let mut said: Vec<&str> = reasons.iter().map(|reason| ending(reason)).collect();
    said.sort_unstable();
    said.dedup();
    assert_eq!(said.len(), reasons.len());
    assert!(!said.contains(&ending("something new")));
}

#[test]
fn a_failed_allow_ends_the_session_and_a_lost_service_is_said() {
    let mut model = prompted("");
    model.press(Press::ViewOnly);
    let failed = Reply::Error("org.tunaos.Assist1.Error.Failed".into());
    assert_eq!(model.replied(Call::Allow, failed), Some(Call::End));
    assert_eq!(*model.screen(), Screen::Ending);

    let mut model = prompted("");
    model.lost();
    assert_eq!(*model.screen(), Screen::Over(LOST));
}

#[test]
fn the_code_is_not_in_debug_output() {
    let model = waiting();
    let shown = format!("{model:?} {:?}", model.screen());
    assert!(
        !shown.contains("ABCDE") && !shown.contains("FGHJK"),
        "{shown}"
    );
}
