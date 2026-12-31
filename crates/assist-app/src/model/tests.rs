use super::*;

const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
const FAILED_ERROR: &str = "org.tunaos.Assist1.Error.Failed";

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

fn host(id: &str, label: &str, contested: bool) -> Host {
    Host {
        id: id.into(),
        label: label.into(),
        contested,
    }
}

fn pipe() -> OwnedFd {
    std::fs::File::open("/dev/null").unwrap().into()
}

fn helper_ended(reason: &str) -> Signal {
    Signal::SessionEnded {
        side: "helper".into(),
        reason: reason.into(),
    }
}

fn connect(id: &str, code: &str) -> Press {
    Press::Connect {
        id: id.into(),
        code: Code::new(code.into()),
    }
}

/// Browsing, with a pipe and two hosts, one of them contested.
fn browsing() -> Model {
    let mut model = Model::default();
    assert_eq!(model.press(Press::Help), Some(Call::StartBrowsing));
    assert_eq!(*model.screen(), Screen::Searching);
    assert_eq!(
        model.replied(Call::StartBrowsing, Reply::Done),
        Some(Call::OpenFrames)
    );
    assert_eq!(
        model.replied(Call::OpenFrames, Reply::Frames(pipe())),
        Some(Call::ListHosts)
    );
    let hosts = vec![
        host("aa", "amber-otter", false),
        host("bb", "calm-heron", true),
    ];
    assert_eq!(model.replied(Call::ListHosts, Reply::Hosts(hosts)), None);
    model
}

fn paired() -> Model {
    let mut model = browsing();
    let call = model.press(connect("aa", "ABCDE-FGHJK"));
    assert!(matches!(call, Some(Call::Pair { .. })));
    assert_eq!(*model.screen(), Screen::Pairing);
    let reply = Reply::Paired {
        peer_key: KEY.into(),
        user_id: "@sam:example.org".into(),
    };
    assert_eq!(model.replied(call.unwrap(), reply), None);
    model
}

#[test]
fn the_helper_opens_the_pipe_before_listing_and_never_picks_a_host() {
    let model = browsing();
    let Screen::Browsing { hosts, note } = model.screen() else {
        panic!("{:?}", model.screen());
    };
    assert_eq!(hosts.len(), 2);
    assert!(hosts[1].contested && !hosts[0].contested);
    assert_eq!(*note, None);
    // Nothing is pressed for the person: no call is waiting.
    let mut model = model;
    assert_eq!(model.press(connect("zz", "ABCDE-FGHJK")), None);
    assert_eq!(model.press(connect("aa", "")), None);
    assert!(matches!(model.screen(), Screen::Browsing { .. }));
}

#[test]
fn hosts_changed_updates_the_list_and_a_pair_uses_the_chosen_host_and_code() {
    let mut model = browsing();
    let hosts = vec![host("cc", "quiet-fox", false)];
    assert_eq!(model.signalled(Signal::HostsChanged(hosts.clone())), None);
    assert_eq!(*model.screen(), Screen::Browsing { hosts, note: None });
    // The host that went away cannot be paired with.
    assert_eq!(model.press(connect("aa", "ABCDE-FGHJK")), None);
    let call = model.press(connect("cc", "ABCDE-FGHJK"));
    assert_eq!(
        call,
        Some(Call::Pair {
            id: "cc".into(),
            code: Code::new("ABCDE-FGHJK".into())
        })
    );
}

#[test]
fn the_code_stays_out_of_debug_output_in_every_helper_type() {
    let press = connect("aa", "ABCDE-FGHJK");
    let call = Call::Pair {
        id: "aa".into(),
        code: Code::new("ABCDE-FGHJK".into()),
    };
    let mut model = browsing();
    model.press(press.clone());
    let shown = format!("{press:?} {call:?} {model:?} {:?}", model.screen());
    assert!(
        !shown.contains("ABCDE") && !shown.contains("FGHJK"),
        "{shown}"
    );
}

#[test]
fn a_pairing_gives_the_host_and_its_pipe_once_and_a_failed_one_keeps_both() {
    let mut model = paired();
    assert_eq!(
        *model.screen(),
        Screen::Viewing(Helper::Verified("@sam:example.org".into()), Control::Unseen)
    );
    assert!(model.take_frames().is_some());
    assert!(model.take_frames().is_none());

    let mut model = browsing();
    let call = model.press(connect("aa", "ABCDE-FGHJK")).unwrap();
    let failed = Reply::Error("org.tunaos.Assist1.Error.InvalidCode".into());
    assert_eq!(model.replied(call, failed), None);
    let Screen::Browsing { hosts, note } = model.screen().clone() else {
        panic!("{:?}", model.screen());
    };
    assert_eq!((hosts.len(), note), (2, Some(BAD_CODE)));
    // The pipe is reused by the next pairing.
    assert!(matches!(
        model.press(connect("aa", "ABCDE-FGHJK")),
        Some(Call::Pair { .. })
    ));
}

#[test]
fn a_session_that_ended_before_pair_returned_is_never_viewed() {
    let mut model = browsing();
    let call = model.press(connect("aa", "ABCDE-FGHJK")).unwrap();
    assert_eq!(model.signalled(helper_ended("ended-by-peer")), None);
    let reply = Reply::Paired {
        peer_key: KEY.into(),
        user_id: String::new(),
    };
    assert_eq!(model.replied(call, reply), Some(Call::StopBrowsing));
    assert_eq!(*model.screen(), Screen::Leaving(ending("ended-by-peer")));
    assert!(model.take_frames().is_none());
    assert_eq!(model.replied(Call::StopBrowsing, Reply::Done), None);
    assert_eq!(*model.screen(), Screen::Over(ending("ended-by-peer")));
}

#[test]
fn a_session_that_ends_while_viewed_stops_the_search_and_says_why() {
    let mut model = paired();
    model.take_frames();
    assert_eq!(
        model.signalled(helper_ended("lost")),
        Some(Call::StopBrowsing)
    );
    assert_eq!(*model.screen(), Screen::Leaving(ending("lost")));
    assert_eq!(model.replied(Call::StopBrowsing, Reply::Done), None);
    assert_eq!(*model.screen(), Screen::Over(ending("lost")));
    // The host's side of an earlier invitation says nothing to the helper.
    let mut model = paired();
    assert_eq!(model.signalled(ended("lost")), None);
    assert!(matches!(model.screen(), Screen::Viewing(..)));
}

#[test]
fn end_calls_end_and_then_stops_the_search() {
    let mut model = paired();
    assert_eq!(model.press(Press::End), Some(Call::End));
    assert_eq!(
        model.replied(Call::End, Reply::Done),
        Some(Call::StopBrowsing)
    );
    assert!(matches!(model.screen(), Screen::Leaving(_)));
    model.replied(Call::StopBrowsing, Reply::Done);
    assert_eq!(*model.screen(), Screen::Over(ending("ended")));
}

#[test]
fn cancel_while_browsing_or_pairing_stops_the_search_and_drops_the_pipe() {
    let mut model = browsing();
    assert_eq!(model.press(Press::Cancel), Some(Call::StopBrowsing));
    model.replied(Call::StopBrowsing, Reply::Done);
    assert_eq!(*model.screen(), Screen::Over(STOPPED));
    // A new search needs a new pipe.
    assert_eq!(model.press(Press::Help), Some(Call::StartBrowsing));

    let mut model = browsing();
    let call = model.press(connect("aa", "ABCDE-FGHJK")).unwrap();
    assert_eq!(model.press(Press::Cancel), Some(Call::StopBrowsing));
    // `Pair` returns after the search was stopped: nothing is viewed.
    let reply = Reply::Paired {
        peer_key: KEY.into(),
        user_id: String::new(),
    };
    assert_eq!(model.replied(call, reply), None);
    assert!(matches!(model.screen(), Screen::Leaving(_)));
    assert!(model.take_frames().is_none());
}

#[test]
fn the_decoder_ending_or_the_service_leaving_ends_the_view() {
    let mut model = paired();
    assert_eq!(model.viewer_ended(true), Some(Call::StopBrowsing));
    assert_eq!(*model.screen(), Screen::Leaving(VIDEO_FAILED));
    assert_eq!(model.viewer_ended(false), None);

    let mut model = paired();
    model.lost();
    assert_eq!(*model.screen(), Screen::Over(LOST));
    assert!(model.take_frames().is_none());
}

#[test]
fn each_failure_to_start_looking_is_said_and_a_failed_pipe_stops_the_search() {
    let mut model = Model::default();
    model.press(Press::Help);
    let busy = Reply::Error("org.tunaos.Assist1.Error.Busy".into());
    assert_eq!(model.replied(Call::StartBrowsing, busy), None);
    assert_eq!(*model.screen(), Screen::Over(BUSY));

    let mut model = Model::default();
    model.press(Press::Help);
    model.replied(Call::StartBrowsing, Reply::Done);
    let failed = Reply::Error("org.tunaos.Assist1.Error.Failed".into());
    assert_eq!(
        model.replied(Call::OpenFrames, failed),
        Some(Call::StopBrowsing)
    );
    model.replied(Call::StopBrowsing, Reply::Done);
    assert_eq!(*model.screen(), Screen::Over(FAILED));
}

#[test]
fn the_reason_of_a_session_that_ended_after_its_pipe_is_said() {
    let mut model = paired();
    assert_eq!(model.viewer_ended(false), Some(Call::StopBrowsing));
    assert_eq!(model.signalled(helper_ended("ended-by-peer")), None);
    assert_eq!(*model.screen(), Screen::Leaving(ending("ended-by-peer")));
    assert_eq!(model.replied(Call::StopBrowsing, Reply::Done), None);
    assert_eq!(*model.screen(), Screen::Over(ending("ended-by-peer")));
}

#[test]
fn an_early_end_of_a_lost_search_does_not_end_the_next_one() {
    let mut model = browsing();
    model.press(connect("aa", "ABCDE-FGHJK")).unwrap();
    assert_eq!(model.signalled(helper_ended("lost")), None);
    model.lost();
    assert_eq!(model.press(Press::Help), Some(Call::StartBrowsing));
    model.replied(Call::StartBrowsing, Reply::Done);
    model.replied(Call::OpenFrames, Reply::Frames(pipe()));
    model.replied(Call::ListHosts, Reply::Hosts(vec![host("aa", "x", false)]));
    let call = model.press(connect("aa", "ABCDE-FGHJK")).unwrap();
    let reply = Reply::Paired {
        peer_key: KEY.into(),
        user_id: String::new(),
    };
    assert_eq!(model.replied(call, reply), None);
    assert!(matches!(model.screen(), Screen::Viewing(..)));
}

fn control(state: &str) -> Signal {
    Signal::ControlChanged {
        side: "host".into(),
        state: state.into(),
    }
}

/// A host that allowed viewing.
fn viewed() -> Model {
    let mut model = prompted("@sam:example.org");
    model.press(Press::ViewOnly);
    model.replied(Call::Allow, Reply::Done);
    model
}

fn sam() -> Helper {
    Helper::Verified("@sam:example.org".into())
}

/// A host whose helper has control.
fn controlled() -> Model {
    let mut model = viewed();
    model.signalled(control("requested"));
    model.press(Press::AllowControl);
    model.signalled(control("granted"));
    model
}

#[test]
fn only_the_allow_control_press_answers_yes() {
    let mut model = viewed();
    assert_eq!(model.press(Press::AllowControl), None);
    assert_eq!(model.signalled(control("requested")), None);
    assert_eq!(*model.screen(), Screen::ControlPrompt(sam()));
    // Nothing but the press: not a repeated request, a grant or a stray reply.
    for state in ["requested", "granted"] {
        assert_eq!(model.signalled(control(state)), None);
    }
    assert_eq!(model.replied(Call::AnswerControl(true), Reply::Done), None);
    assert_eq!(model.press(Press::ViewOnly), None);
    assert_eq!(*model.screen(), Screen::ControlPrompt(sam()));

    assert_eq!(
        model.press(Press::AllowControl),
        Some(Call::AnswerControl(true))
    );
    assert_eq!(model.press(Press::AllowControl), None);
    model.replied(Call::AnswerControl(true), Reply::Done);
    // The press is not the grant: the portal still asks.
    assert_eq!(*model.screen(), Screen::AllowingControl(sam()));
    model.signalled(control("granted"));
    assert_eq!(*model.screen(), Screen::Controlled(sam()));
}

#[test]
fn refusing_control_keeps_the_view() {
    let mut model = viewed();
    model.signalled(control("requested"));
    assert_eq!(model.press(Press::Refuse), Some(Call::AnswerControl(false)));
    assert_eq!(*model.screen(), Screen::Session(sam()));
    model.signalled(control("refused"));
    model.replied(Call::AnswerControl(false), Reply::Done);
    assert_eq!(*model.screen(), Screen::Session(sam()));
}

#[test]
fn stop_control_keeps_the_line_until_it_has_stopped_and_keeps_the_view() {
    for stopped_by_signal in [true, false] {
        let mut model = controlled();
        assert_eq!(model.press(Press::StopControl), Some(Call::StopControl));
        assert_eq!(*model.screen(), Screen::StoppingControl(sam()));
        assert_eq!(model.press(Press::StopControl), None);
        if stopped_by_signal {
            model.signalled(control("ended"));
        } else {
            model.replied(Call::StopControl, Reply::Done);
        }
        assert_eq!(*model.screen(), Screen::Session(sam()));
    }
}

#[test]
fn a_refusal_a_timeout_or_an_end_of_control_clears_the_prompt_and_the_line() {
    let asked = || {
        let mut model = viewed();
        model.signalled(control("requested"));
        model
    };
    let allowing = || {
        let mut model = asked();
        model.press(Press::AllowControl);
        model
    };
    let stopping = || {
        let mut model = controlled();
        model.press(Press::StopControl);
        model
    };
    for mut model in [asked(), allowing(), controlled(), stopping()] {
        for state in ["refused", "ended"] {
            model.signalled(control(state));
            assert_eq!(*model.screen(), Screen::Session(sam()));
        }
    }
}

#[test]
fn a_session_that_ends_clears_control() {
    for steps in 0..4 {
        let mut model = viewed();
        model.signalled(control("requested"));
        if steps > 0 {
            model.press(Press::AllowControl);
        }
        if steps > 1 {
            model.signalled(control("granted"));
        }
        if steps > 2 {
            model.press(Press::StopControl);
        }
        model.signalled(ended("lost"));
        assert_eq!(*model.screen(), Screen::Over(ending("lost")));
    }
    let mut model = controlled();
    model.lost();
    assert_eq!(*model.screen(), Screen::Over(LOST));
}

#[test]
fn end_is_offered_while_control_is_allowed_on_or_stopping() {
    let mut allowing = viewed();
    allowing.signalled(control("requested"));
    allowing.press(Press::AllowControl);
    let mut stopping = controlled();
    stopping.press(Press::StopControl);
    for mut model in [allowing, controlled(), stopping] {
        assert_eq!(model.press(Press::End), Some(Call::End));
        assert_eq!(*model.screen(), Screen::Ending);
        // What was on its way brings nothing back.
        for state in ["requested", "granted", "ended"] {
            model.signalled(control(state));
        }
        model.replied(Call::StopControl, Reply::Done);
        assert_eq!(*model.screen(), Screen::Ending);
    }
}

#[test]
fn a_late_control_signal_or_reply_brings_nothing_back() {
    let mut over = controlled();
    over.signalled(ended("ended"));
    let mut next = controlled();
    next.signalled(ended("ended"));
    next.press(Press::Invite);
    for mut model in [Model::default(), over, next, waiting(), prompted("")] {
        let before = model.screen().clone();
        for state in ["requested", "granted", "refused", "ended"] {
            assert_eq!(model.signalled(control(state)), None);
        }
        let failed = Reply::Error(FAILED_ERROR.into());
        assert_eq!(model.replied(Call::AnswerControl(true), failed), None);
        assert_eq!(model.replied(Call::StopControl, Reply::Done), None);
        assert_eq!(*model.screen(), before);
    }
    // The helper side's states are not the host's.
    let mut model = viewed();
    model.signalled(Signal::ControlChanged {
        side: "helper".into(),
        state: "requested".into(),
    });
    assert_eq!(*model.screen(), Screen::Session(sam()));
}

#[test]
fn a_control_call_that_fails_leaves_no_doubt() {
    // `Failed`: the service says there was nothing to do.
    let mut allow = viewed();
    allow.signalled(control("requested"));
    allow.press(Press::AllowControl);
    let failed = Reply::Error(FAILED_ERROR.into());
    assert_eq!(allow.replied(Call::AnswerControl(true), failed), None);
    assert_eq!(*allow.screen(), Screen::Session(sam()));

    let mut stop = controlled();
    stop.press(Press::StopControl);
    let failed = Reply::Error(FAILED_ERROR.into());
    assert_eq!(stop.replied(Call::StopControl, failed), None);
    assert_eq!(*stop.screen(), Screen::Session(sam()));

    // Anything else: what the service did is not known, so the session ends.
    let unknown = || Reply::Error("org.freedesktop.DBus.Error.NoReply".into());
    let mut allow = viewed();
    allow.signalled(control("requested"));
    allow.press(Press::AllowControl);
    assert_eq!(
        allow.replied(Call::AnswerControl(true), unknown()),
        Some(Call::End)
    );
    let mut stop = controlled();
    stop.press(Press::StopControl);
    assert_eq!(stop.replied(Call::StopControl, unknown()), Some(Call::End));
    assert_eq!(*stop.screen(), Screen::Ending);
}

fn helped(state: &str) -> Signal {
    Signal::ControlChanged {
        side: "helper".into(),
        state: state.into(),
    }
}

fn control_is(model: &Model) -> Control {
    match model.screen() {
        Screen::Viewing(_, control) => *control,
        screen => panic!("not viewing: {screen:?}"),
    }
}

/// A helper who sees a picture.
fn seeing() -> Model {
    let mut model = paired();
    model.pictured();
    model
}

fn requested() -> Model {
    let mut model = seeing();
    assert_eq!(
        model.press(Press::RequestControl),
        Some(Call::RequestControl)
    );
    model
}

fn opening() -> Model {
    let mut model = requested();
    assert_eq!(model.signalled(helped("granted")), Some(Call::OpenInput));
    model
}

fn steering() -> Model {
    let mut model = opening();
    model.replied(Call::OpenInput, Reply::Input(pipe()));
    model
}

fn stopping() -> Model {
    let mut model = steering();
    assert_eq!(model.press(Press::StopControl), Some(Call::StopControl));
    model
}

#[test]
fn only_the_request_press_asks_for_control_and_not_before_a_picture() {
    let mut model = paired();
    assert_eq!(control_is(&model), Control::Unseen);
    assert_eq!(model.press(Press::RequestControl), None);
    // A grant nobody asked for opens nothing.
    assert_eq!(model.signalled(helped("granted")), None);
    model.pictured();
    assert_eq!(control_is(&model), Control::Off(None));
    assert_eq!(model.signalled(helped("granted")), None);
    assert_eq!(
        model.press(Press::RequestControl),
        Some(Call::RequestControl)
    );
    assert_eq!(control_is(&model), Control::Requested);
    assert_eq!(model.press(Press::RequestControl), None);
    // Another picture changes nothing.
    model.pictured();
    assert_eq!(control_is(&model), Control::Requested);
}

#[test]
fn a_grant_opens_the_input_and_control_is_on_when_its_pipe_arrives() {
    let mut model = requested();
    assert_eq!(model.replied(Call::RequestControl, Reply::Done), None);
    assert_eq!(model.signalled(control("granted")), None, "the host's side");
    assert_eq!(model.signalled(helped("granted")), Some(Call::OpenInput));
    assert_eq!(control_is(&model), Control::Opening);
    assert!(model.take_input().is_none());
    assert_eq!(model.signalled(helped("granted")), None);
    model.replied(Call::OpenInput, Reply::Input(pipe()));
    assert_eq!(control_is(&model), Control::On);
    assert!(model.take_input().is_some());
    assert!(model.take_input().is_none());
}

#[test]
fn a_refusal_and_an_end_return_to_the_view_and_control_can_be_asked_again() {
    let mut model = requested();
    assert_eq!(model.signalled(helped("refused")), None);
    assert_eq!(control_is(&model), Control::Off(Some(CONTROL_REFUSED)));
    assert!(model.press(Press::RequestControl).is_some());

    for mut model in [opening(), steering()] {
        assert_eq!(model.signalled(helped("ended")), None);
        assert_eq!(control_is(&model), Control::Off(Some(CONTROL_ENDED)));
        assert!(model.take_input().is_none());
        assert!(model.press(Press::RequestControl).is_some());
    }
}

#[test]
fn stopping_lasts_until_the_service_says_ended() {
    let mut model = stopping();
    assert_eq!(control_is(&model), Control::Stopping);
    assert!(model.take_input().is_none());
    assert_eq!(model.replied(Call::StopControl, Reply::Done), None);
    assert_eq!(control_is(&model), Control::Stopping);
    assert_eq!(model.press(Press::RequestControl), None);
    assert_eq!(model.signalled(helped("ended")), None);
    assert_eq!(control_is(&model), Control::Off(None));
    assert!(model.press(Press::RequestControl).is_some());
}

#[test]
fn a_control_call_of_the_helpers_that_fails_leaves_no_doubt() {
    let mut model = requested();
    let failed = || Reply::Error(FAILED_ERROR.into());
    model.replied(Call::RequestControl, failed());
    assert_eq!(control_is(&model), Control::Off(Some(CONTROL_UNASKED)));

    let mut model = opening();
    assert_eq!(
        model.replied(Call::OpenInput, failed()),
        Some(Call::StopControl)
    );
    assert_eq!(control_is(&model), Control::Stopping);

    let mut model = stopping();
    assert_eq!(model.replied(Call::StopControl, failed()), None);
    assert_eq!(control_is(&model), Control::Off(None));

    let mut model = stopping();
    let lost = Reply::Error("org.freedesktop.DBus.Error.NoReply".into());
    assert_eq!(model.replied(Call::StopControl, lost), Some(Call::End));
    assert_eq!(*model.screen(), Screen::Ending);
}

#[test]
fn a_late_reply_or_signal_brings_no_control_back() {
    // The grant ended before its pipe arrived: the pipe is dropped.
    let mut model = opening();
    model.signalled(helped("ended"));
    model.replied(Call::OpenInput, Reply::Input(pipe()));
    assert_eq!(control_is(&model), Control::Off(Some(CONTROL_ENDED)));
    assert!(model.take_input().is_none());

    for end in [
        |model: &mut Model| drop(model.press(Press::End)),
        |model: &mut Model| drop(model.signalled(helper_ended("lost"))),
        |model: &mut Model| model.lost(),
    ] {
        let mut model = opening();
        end(&mut model);
        let screen = model.screen().clone();
        model.replied(Call::OpenInput, Reply::Input(pipe()));
        assert_eq!(model.signalled(helped("granted")), None);
        model.pictured();
        assert_eq!(*model.screen(), screen);
        assert!(model.take_input().is_none());
    }
}
