//! The envelope that carries named features: bounds, names and what `Debug`
//! shows of a body.

use serde::{Deserialize, Serialize};
use tuna_shell_control::features::{
    self, Feature, FeatureBody, FEATURES, FEATURES_MINOR, MAX_FEATURES, MAX_FEATURE_BODY_LEN,
    MAX_FEATURE_NAME_LEN,
};
use tuna_shell_control::{decode_frame, encode_frame, CommandKind, DecodeError, Message, MINORS};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Fixture {
    percent: u8,
    label: String,
}

impl Feature for Fixture {
    const NAME: &'static str = "test_fixture";

    fn is_valid(&self) -> bool {
        self.percent <= 100
    }
}

/// `body` under `name`, in each direction.
fn both_ways(name: &str, body: &FeatureBody) -> [Message; 2] {
    [
        Message::Feature {
            name: name.to_owned(),
            body: body.clone(),
        },
        Message::Command {
            id: 1,
            kind: CommandKind::Feature {
                name: name.to_owned(),
                body: body.clone(),
            },
        },
    ]
}

fn names(names: Vec<String>) -> Message {
    Message::Features { names }
}

#[test]
fn the_envelope_is_a_listed_minor_and_every_shipped_name_is_valid() {
    assert!(MINORS.contains(&FEATURES_MINOR));
    assert!(FEATURES.is_sorted());
    let ours = Message::Features {
        names: features::ours(),
    };
    assert_eq!(decode_frame(&encode_frame(&ours)), Ok(ours));
}

#[test]
fn the_variants_follow_the_last_ones_and_a_body_is_plain_bytes() {
    let background_menu = Message::BackgroundMenu {
        connector: None,
        x: 0,
        y: 0,
    };
    let after_background_menu = encode_frame(&background_menu)[4] + 1;
    let list = encode_frame(&names(vec!["ab".into()]));
    assert_eq!(&list[4..], &[after_background_menu, 1, 2, b'a', b'b']);

    let strip_action = encode_frame(&Message::Command {
        id: 1,
        kind: CommandKind::StripAction {
            action: tuna_shell_control::StripAction::FocusColumnLeft,
        },
    });
    let [message, command] = both_ways("ab", &FeatureBody::new(vec![7, 200]));
    // Name and body, each behind its length: bytes, not varints.
    let payload = [2, b'a', b'b', 2, 7, 200];
    let message = encode_frame(&message);
    assert_eq!(message[4], after_background_menu + 1);
    assert_eq!(&message[5..], &payload);
    let command = encode_frame(&command);
    assert_eq!(command[6], strip_action[6] + 1);
    assert_eq!(&command[command.len() - payload.len()..], &payload);
}

#[test]
fn a_payload_round_trips_and_both_ends_validate_it() {
    let value = Fixture {
        percent: 40,
        label: "x".into(),
    };
    let body = features::encode(&value).unwrap();
    for message in both_ways(Fixture::NAME, &body) {
        assert_eq!(decode_frame(&encode_frame(&message)), Ok(message));
    }
    assert_eq!(features::decode::<Fixture>(&body), Ok(value.clone()));

    let invalid = Fixture {
        percent: 101,
        ..value
    };
    assert!(features::encode(&invalid).is_err());
    let raw = FeatureBody::new(vec![101, 1, b'x']);
    assert!(features::decode::<Fixture>(&raw).is_err());
    // Neither a short body nor bytes after the payload are accepted.
    let bytes = body.as_bytes();
    let short = FeatureBody::new(bytes[..bytes.len() - 1].to_vec());
    assert!(features::decode::<Fixture>(&short).is_err());
    let long = FeatureBody::new([bytes, &[0]].concat());
    assert!(features::decode::<Fixture>(&long).is_err());
}

#[test]
fn encoding_refuses_a_body_the_peer_would_refuse() {
    let value = Fixture {
        percent: 0,
        label: "x".repeat(MAX_FEATURE_BODY_LEN),
    };
    assert!(matches!(
        features::encode(&value),
        Err(DecodeError::CollectionTooLong {
            max: MAX_FEATURE_BODY_LEN,
            ..
        })
    ));
}

#[test]
fn the_three_variants_are_bounded_when_decoded() {
    let accepted = |message: &Message| decode_frame(&encode_frame(message)).is_ok();

    assert!(accepted(&names(vec!["a".into(); MAX_FEATURES])));
    assert!(!accepted(&names(vec!["a".into(); MAX_FEATURES + 1])));

    let empty = FeatureBody::new(Vec::new());
    for (name, valid) in [
        ("snake_case_2".to_owned(), true),
        ("a".repeat(MAX_FEATURE_NAME_LEN), true),
        ("a".repeat(MAX_FEATURE_NAME_LEN + 1), false),
        (String::new(), false),
        ("Upper".to_owned(), false),
        ("with-dash".to_owned(), false),
        ("new\nline".to_owned(), false),
        ("é".to_owned(), false),
    ] {
        let [message, command] = both_ways(&name, &empty);
        for message in [names(vec![name.clone()]), message, command] {
            assert_eq!(accepted(&message), valid, "{message:?}");
        }
    }

    for (len, valid) in [
        (MAX_FEATURE_BODY_LEN, true),
        (MAX_FEATURE_BODY_LEN + 1, false),
    ] {
        for message in both_ways("a", &FeatureBody::new(vec![0; len])) {
            assert_eq!(accepted(&message), valid, "{message:?}");
        }
    }
}

#[test]
fn debug_shows_the_name_and_length_but_never_the_body() {
    for message in both_ways("test_fixture", &FeatureBody::new(b"hunter2".to_vec())) {
        let text = format!("{message:?}");
        assert!(text.contains("test_fixture"), "{text}");
        assert!(text.contains("7 bytes"), "{text}");
        // Neither as text nor as the numbers of a byte list.
        assert!(!text.contains("hunter2") && !text.contains("104"), "{text}");
    }
}
