//! The compositor's side of the named features (#2662, ADR 0026): who is
//! sent the feature list and a payload, and what a shell's list and feature
//! commands do.

use std::io::{ErrorKind as IoErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tuna_compositor::control::ControlHub;
use tuna_compositor::state::{StateModel, TokenStore};
use tuna_compositor::SEAT_NAME;
use tuna_shell_control::{
    decode_frame, encode_frame, features, CommandKind, CommandStatus, ErrorKind, Feature,
    FeatureBody, Message, ProtocolVersion, CURRENT_VERSION, FEATURES_MINOR,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Level(u8);

impl Feature for Level {
    const NAME: &'static str = "test_level";

    fn is_valid(&self) -> bool {
        self.0 <= 100
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    hub: ControlHub,
    model: StateModel,
}

impl Rig {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let hub = ControlHub::bind(
            dir.path().join("control.sock"),
            std::rc::Rc::new(TokenStore::new()),
            SEAT_NAME,
        )
        .unwrap();
        Self {
            _dir: dir,
            hub,
            model: StateModel::new(),
        }
    }

    fn poll(&mut self) {
        for _ in 0..3 {
            self.hub.poll(&mut self.model);
        }
    }

    /// A shell greeted at `minor`, and the frames of its handshake.
    fn connect(&mut self, minor: u16) -> (UnixStream, Vec<Message>) {
        let mut shell = UnixStream::connect(self.hub.socket_path()).unwrap();
        shell
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        send(&mut shell, &hello(minor));
        self.poll();
        let frames = waiting(&mut shell);
        (shell, frames)
    }

    /// Send `message` and return all the hub sends back.
    fn exchange(&mut self, shell: &mut UnixStream, message: &Message) -> Vec<Message> {
        send(shell, message);
        self.poll();
        waiting(shell)
    }
}

fn hello(minor: u16) -> Message {
    Message::Hello {
        version: ProtocolVersion::new(CURRENT_VERSION.major, minor),
    }
}

fn send(shell: &mut UnixStream, message: &Message) {
    shell.write_all(&encode_frame(message)).unwrap();
}

/// Every whole frame waiting for `shell`, `Features` included.
fn waiting(shell: &mut UnixStream) -> Vec<Message> {
    let mut frames = Vec::new();
    loop {
        let mut frame = vec![0u8; 4];
        shell.set_nonblocking(true).unwrap();
        let first = shell.read(&mut frame[..1]);
        shell.set_nonblocking(false).unwrap();
        match first {
            Ok(1) => {}
            Err(error) if error.kind() == IoErrorKind::WouldBlock => return frames,
            other => panic!("the connection must stay open: {other:?}"),
        }
        shell.read_exact(&mut frame[1..]).unwrap();
        let len = u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize;
        frame.resize(4 + len, 0);
        shell.read_exact(&mut frame[4..]).unwrap();
        frames.push(decode_frame(&frame).unwrap());
    }
}

fn listing(names: &[&str]) -> Message {
    Message::Features {
        names: names.iter().map(|&name| name.to_owned()).collect(),
    }
}

fn level(value: u8) -> Message {
    Message::Feature {
        name: Level::NAME.to_owned(),
        body: features::encode(&Level(value)).unwrap(),
    }
}

fn command(id: u64, name: &str, body: FeatureBody) -> Message {
    Message::Command {
        id,
        kind: CommandKind::Feature {
            name: name.to_owned(),
            body,
        },
    }
}

#[test]
fn the_list_follows_hello_once_and_even_when_empty() {
    let mut rig = Rig::new();
    let (mut shell, frames) = rig.connect(CURRENT_VERSION.minor);
    let ours = Message::Features {
        names: features::ours(),
    };
    assert!(matches!(frames[0], Message::Hello { .. }));
    assert_eq!(frames[1], ours);
    assert!(matches!(frames[2], Message::Snapshot { .. }));
    // A resync greets and sends the state again, but not the list.
    let frames = rig.exchange(&mut shell, &hello(CURRENT_VERSION.minor));
    assert!(matches!(
        frames[..],
        [Message::Hello { .. }, Message::Snapshot { .. }]
    ));
}

/// The compositor's half only: a real shell of an older minor then refuses
/// this compositor's newer one (`feature_tests` in `tuna-shell-host`).
#[test]
fn the_compositor_accepts_a_peer_of_the_previous_minor_and_sends_it_no_features() {
    let mut rig = Rig::new();
    rig.hub.set_feature_state(&Level(1)).unwrap();
    let (mut old, frames) = rig.connect(FEATURES_MINOR - 1);
    assert!(
        matches!(
            frames[..],
            [
                Message::Hello { .. },
                Message::Snapshot { .. },
                Message::Overview { .. }
            ]
        ),
        "{frames:?}"
    );
    rig.hub.set_feature_state(&Level(2)).unwrap();
    rig.hub.send_feature(&Level(3)).unwrap();
    // Even if it sends the frames, which it cannot know.
    rig.hub
        .on_feature::<Level>(|_, _| panic!("an older shell has no feature commands"));
    let body = features::encode(&Level(1)).unwrap();
    for message in [listing(&[Level::NAME]), command(1, Level::NAME, body)] {
        let frames = rig.exchange(&mut old, &message);
        assert!(
            matches!(
                frames[..],
                [Message::Error {
                    kind: ErrorKind::UnknownCommand,
                    ..
                }]
            ),
            "{frames:?}"
        );
    }
    assert_eq!(rig.hub.session_count(), 1);
}

#[test]
fn a_feature_sent_if_supported_says_whether_a_shell_got_it() {
    let mut rig = Rig::new();
    assert_eq!(rig.hub.send_feature_if_supported(&Level(5)), Ok(false));
    let (mut silent, _) = rig.connect(CURRENT_VERSION.minor);
    let (mut capable, _) = rig.connect(CURRENT_VERSION.minor);
    assert_eq!(rig.hub.send_feature_if_supported(&Level(5)), Ok(false));
    assert_eq!(rig.exchange(&mut capable, &listing(&[Level::NAME])), []);
    assert_eq!(rig.hub.send_feature_if_supported(&Level(5)), Ok(true));
    assert_eq!(waiting(&mut capable), [level(5)]);
    assert_eq!(waiting(&mut silent), []);
    assert!(rig.hub.send_feature_if_supported(&Level(101)).is_err());
}

#[test]
fn only_a_shell_that_lists_a_feature_is_sent_it() {
    let mut rig = Rig::new();
    // One that only greets, one that lists others, one that lists it.
    let (mut silent, _) = rig.connect(CURRENT_VERSION.minor);
    let (mut other, _) = rig.connect(CURRENT_VERSION.minor);
    let (mut capable, _) = rig.connect(CURRENT_VERSION.minor);
    assert_eq!(rig.exchange(&mut other, &listing(&["test_other"])), []);
    let listed = listing(&["test_other", Level::NAME]);
    assert_eq!(rig.exchange(&mut capable, &listed), []);

    rig.hub.send_feature(&Level(7)).unwrap();
    rig.hub.set_feature_state(&Level(8)).unwrap();
    assert!(rig.hub.next_poll(&rig.model).is_some(), "a change is owed");
    rig.poll();
    assert_eq!(waiting(&mut capable), [level(7), level(8)]);
    assert_eq!(waiting(&mut silent), []);
    assert_eq!(waiting(&mut other), []);
    // The same state again is quiet.
    rig.hub.set_feature_state(&Level(8)).unwrap();
    assert_eq!(rig.hub.next_poll(&rig.model), None);
    rig.poll();
    assert_eq!(waiting(&mut capable), []);
    // An invalid value goes nowhere.
    assert!(rig.hub.send_feature(&Level(101)).is_err());
    assert!(rig.hub.set_feature_state(&Level(101)).is_err());
    rig.poll();
    assert_eq!(waiting(&mut capable), []);
}

/// What the user did in scroll mode (#2015) is an event: in order, to the
/// shells that list it then, and not again to one that lists it later.
#[test]
fn layout_events_are_sent_once_in_order_to_a_shell_that_lists_them() {
    use features::layout_event::LayoutEvent;
    let mut rig = Rig::new();
    let (mut old, _) = rig.connect(FEATURES_MINOR - 1);
    let (mut silent, _) = rig.connect(CURRENT_VERSION.minor);
    let (mut capable, _) = rig.connect(CURRENT_VERSION.minor);
    let listed = Message::Features {
        names: features::ours(),
    };
    assert_eq!(rig.exchange(&mut capable, &listed), []);
    let done = [
        LayoutEvent::ColumnMoved,
        LayoutEvent::ViewMoved,
        LayoutEvent::ColumnMoved,
    ];
    for event in &done {
        rig.hub.send_feature(event).unwrap();
    }
    rig.poll();
    let sent = done.map(|event| Message::Feature {
        name: "layout_event".to_owned(),
        body: features::encode(&event).unwrap(),
    });
    assert_eq!(waiting(&mut capable), sent);
    rig.poll();
    assert_eq!(waiting(&mut capable), []);
    assert_eq!(waiting(&mut old), []);
    assert_eq!(waiting(&mut silent), []);
    assert_eq!(rig.exchange(&mut silent, &listed), []);
}

/// Blur my Shell's `static-blur` keys (#1946), as the shell sends them.
#[test]
fn the_static_blur_of_a_shell_reaches_the_compositor_as_sent() {
    use features::static_blur::StaticBlur;
    let mut rig = Rig::new();
    let heard = std::rc::Rc::new(std::cell::Cell::new(None));
    let sink = heard.clone();
    rig.hub.on_feature(move |still: StaticBlur, _| {
        sink.set(Some(still));
        CommandStatus::Applied
    });
    let (mut shell, frames) = rig.connect(CURRENT_VERSION.minor);
    let listed = frames.iter().any(|frame| {
        matches!(frame, Message::Features { names } if names.iter().any(|n| n == "static_blur"))
    });
    assert!(listed, "{frames:?}");
    for (id, panel, dash_to_dock) in [(1, true, false), (2, false, true)] {
        let still = StaticBlur {
            panel,
            dash_to_dock,
        };
        let body = features::encode(&still).unwrap();
        let answer = Message::CommandResult {
            id,
            status: CommandStatus::Applied,
        };
        let sent = command(id, "static_blur", body);
        assert_eq!(rig.exchange(&mut shell, &sent), [answer]);
        assert_eq!(heard.take(), Some(still));
    }
}

/// Blur my Shell's refraction sampling (#1946), as the shell sends it,
/// beside the 0.91 styles.
#[test]
fn the_refraction_sampling_of_a_shell_reaches_the_compositor_as_sent() {
    use features::refraction_sampling::{GlassSampling, RefractionSampling};
    let mut rig = Rig::new();
    let heard = std::rc::Rc::new(std::cell::Cell::new(None));
    let sink = heard.clone();
    rig.hub.on_feature(move |sampling: RefractionSampling, _| {
        sink.set(Some(sampling));
        CommandStatus::Applied
    });
    let (mut shell, frames) = rig.connect(CURRENT_VERSION.minor);
    let listed = frames.iter().any(|frame| {
        matches!(frame, Message::Features { names } if names.iter().any(|n| n == "refraction_sampling"))
    });
    assert!(listed, "{frames:?}");
    let sampling = RefractionSampling {
        applications: GlassSampling {
            falloff_milli: 1250,
            rgb_fringing_milli: 130,
            backdrop_zoom_milli: 2000,
        },
        ..RefractionSampling::default()
    };
    let body = features::encode(&sampling).unwrap();
    let answer = Message::CommandResult {
        id: 1,
        status: CommandStatus::Applied,
    };
    let sent = command(1, "refraction_sampling", body);
    assert_eq!(rig.exchange(&mut shell, &sent), [answer]);
    assert_eq!(heard.take(), Some(sampling));
}

/// Blur my Shell's refraction shape (#1946), as the shell sends it.
#[test]
fn the_refraction_shape_of_a_shell_reaches_the_compositor_as_sent() {
    use features::refraction_shape::{GlassShape, RefractionShape};
    let mut rig = Rig::new();
    let heard = std::rc::Rc::new(std::cell::Cell::new(None));
    let sink = heard.clone();
    rig.hub.on_feature(move |shape: RefractionShape, _| {
        sink.set(Some(shape));
        CommandStatus::Applied
    });
    let (mut shell, frames) = rig.connect(CURRENT_VERSION.minor);
    let listed = frames.iter().any(|frame| {
        matches!(frame, Message::Features { names } if names.iter().any(|n| n == "refraction_shape"))
    });
    assert!(listed, "{frames:?}");
    let shape = RefractionShape {
        applications: GlassShape {
            refraction_style_milli: 500,
            reach_milli: 100_000,
            mirrored: true,
            ..GlassShape::NEUTRAL
        },
        ..RefractionShape::default()
    };
    let body = features::encode(&shape).unwrap();
    let answer = Message::CommandResult {
        id: 1,
        status: CommandStatus::Applied,
    };
    let sent = command(1, "refraction_shape", body);
    assert_eq!(rig.exchange(&mut shell, &sent), [answer]);
    assert_eq!(heard.take(), Some(shape));
}

/// Blur my Shell's refraction lighting (#1946), as the shell sends it.
#[test]
fn the_refraction_lighting_of_a_shell_reaches_the_compositor_as_sent() {
    use features::refraction_lighting::{GlassLighting, RefractionLighting};
    let mut rig = Rig::new();
    let heard = std::rc::Rc::new(std::cell::Cell::new(None));
    let sink = heard.clone();
    rig.hub.on_feature(move |lighting: RefractionLighting, _| {
        sink.set(Some(lighting));
        CommandStatus::Applied
    });
    let (mut shell, frames) = rig.connect(CURRENT_VERSION.minor);
    let listed = frames.iter().any(|frame| {
        matches!(frame, Message::Features { names } if names.iter().any(|n| n == "refraction_lighting"))
    });
    assert!(listed, "{frames:?}");
    let lighting = RefractionLighting {
        applications: GlassLighting {
            gloss_milli: 1000,
            fresnel_angle_millideg: -90_000,
            ..GlassLighting::NEUTRAL
        },
        ..RefractionLighting::default()
    };
    let body = features::encode(&lighting).unwrap();
    let answer = Message::CommandResult {
        id: 1,
        status: CommandStatus::Applied,
    };
    let sent = command(1, "refraction_lighting", body);
    assert_eq!(rig.exchange(&mut shell, &sent), [answer]);
    assert_eq!(heard.take(), Some(lighting));
}

/// Blur my Shell's lockscreen effects (#1946), as the shell sends them:
/// a tint, then neutral when the lock blur goes off.
#[test]
fn the_lock_effects_of_a_shell_reach_the_compositor_as_sent() {
    use features::lock_effects::LockEffects;
    let mut rig = Rig::new();
    let heard = std::rc::Rc::new(std::cell::Cell::new(None));
    let sink = heard.clone();
    rig.hub.on_feature(move |effects: LockEffects, _| {
        sink.set(Some(effects));
        CommandStatus::Applied
    });
    let (mut shell, frames) = rig.connect(CURRENT_VERSION.minor);
    let listed = frames.iter().any(|frame| {
        matches!(frame, Message::Features { names } if names.iter().any(|n| n == "lock_effects"))
    });
    assert!(listed, "{frames:?}");
    let tinted = LockEffects {
        color_rgba_milli: [1000, 0, 0, 500],
        blend_mode: 2,
        noise_milli: 100,
        saturation_milli: 1100,
    };
    for (id, effects) in [(1, tinted), (2, LockEffects::NEUTRAL)] {
        let body = features::encode(&effects).unwrap();
        let answer = Message::CommandResult {
            id,
            status: CommandStatus::Applied,
        };
        let sent = command(id, "lock_effects", body);
        assert_eq!(rig.exchange(&mut shell, &sent), [answer]);
        assert_eq!(heard.take(), Some(effects));
    }
}

#[test]
fn a_newcomer_is_sent_held_state_when_its_list_arrives() {
    let mut rig = Rig::new();
    rig.hub.set_feature_state(&Level(40)).unwrap();
    rig.poll();
    let (mut shell, frames) = rig.connect(CURRENT_VERSION.minor);
    assert!(!frames.contains(&level(40)), "not before its list");
    let listed = listing(&[Level::NAME]);
    assert_eq!(rig.exchange(&mut shell, &listed), [level(40)]);

    // The list survives a resync, and not a new connection.
    rig.exchange(&mut shell, &hello(CURRENT_VERSION.minor));
    rig.hub.set_feature_state(&Level(41)).unwrap();
    rig.poll();
    assert_eq!(waiting(&mut shell), [level(41)]);
    drop(shell);
    let (mut again, _) = rig.connect(CURRENT_VERSION.minor);
    rig.hub.set_feature_state(&Level(42)).unwrap();
    rig.hub.send_feature(&Level(43)).unwrap();
    rig.poll();
    assert_eq!(waiting(&mut again), []);
    assert_eq!(rig.exchange(&mut again, &listed), [level(42)]);
}

#[test]
fn feature_commands_reach_their_handler_and_unknown_ones_keep_the_connection() {
    let mut rig = Rig::new();
    let (mut shell, _) = rig.connect(CURRENT_VERSION.minor);
    let body = features::encode(&Level(9)).unwrap();
    // No handler: the typed error, not a closed connection.
    let frames = rig.exchange(&mut shell, &command(1, Level::NAME, body.clone()));
    assert!(
        matches!(
            &frames[..],
            [Message::Error { kind: ErrorKind::UnknownCommand, message }]
                if message.contains(Level::NAME)
        ),
        "{frames:?}"
    );

    let heard = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = heard.clone();
    rig.hub.on_feature::<Level>(move |level, locked| {
        sink.borrow_mut().push((level, locked));
        CommandStatus::Applied
    });
    assert_eq!(
        rig.exchange(&mut shell, &command(2, Level::NAME, body)),
        [Message::CommandResult {
            id: 2,
            status: CommandStatus::Applied
        }]
    );
    assert_eq!(*heard.borrow(), [(Level(9), false)]);
    // Out of range: denied before the handler sees it.
    let bad = FeatureBody::new(vec![101]);
    let frames = rig.exchange(&mut shell, &command(3, Level::NAME, bad));
    assert!(matches!(
        frames[..],
        [Message::CommandResult {
            id: 3,
            status: CommandStatus::Denied { .. }
        }]
    ));
    assert_eq!(heard.borrow().len(), 1);
    // The shell may not send the compositor's own variant.
    let frames = rig.exchange(&mut shell, &level(1));
    assert!(matches!(
        frames[..],
        [Message::Error {
            kind: ErrorKind::UnknownCommand,
            ..
        }]
    ));
    assert_eq!(rig.hub.session_count(), 1);
}
