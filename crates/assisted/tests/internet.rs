//! The internet invitation text and the relay setting (ADR 0037, delivery
//! step 2). Library code: nothing here opens a connection.

use std::io::Write;
use std::sync::{Arc, Mutex};

use iroh::{EndpointId, RelayUrl, SecretKey};
use tuna_assist::InvitationCode;
use tuna_assisted::{
    InternetInvitation, InvalidInvitation, InvalidRelay, RelaySetting, INVITATION_TEXT_LEN,
};

const ID: [u8; 16] = [0xa5; 16];
const CODE: &str = "01ABC-DEFGH";

fn host() -> EndpointId {
    SecretKey::from_bytes(&[7; 32]).public()
}

fn text() -> String {
    let code: InvitationCode = CODE.parse().unwrap();
    InternetInvitation::new(host(), ID, code)
        .encode()
        .to_string()
}

fn refused(text: &str) -> InvalidInvitation {
    text.parse::<InternetInvitation>().expect_err(text)
}

/// `text` with the character at `at` replaced.
fn with(text: &str, at: usize, by: char) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    chars[at] = by;
    chars.into_iter().collect()
}

#[test]
fn an_internet_invitation_round_trips_as_one_pasteable_string() {
    let text = text();
    assert_eq!(text.len(), INVITATION_TEXT_LEN);
    assert_eq!(INVITATION_TEXT_LEN, 89);
    assert!(text
        .chars()
        .all(|c| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(c)));
    for pasted in [text.clone(), text.to_lowercase(), format!(" \t{text}\r\n")] {
        let read: InternetInvitation = pasted.parse().unwrap();
        assert_eq!(read.host(), host());
        assert_eq!(read.id(), ID);
        assert_eq!(read.code().reveal().as_str(), CODE);
    }
}

#[test]
fn a_malformed_internet_invitation_is_refused() {
    use InvalidInvitation::*;
    let text = text();
    let last = text.len() - 1;
    // The first two characters hold the version, 1.
    assert_eq!(&text[..1], "0");
    assert_eq!(refused(&with(&text, 0, 'Z')), Version);
    assert_eq!(refused(&with(&text, 0, '1')), Version);
    for wrong in [
        "",
        "0",
        &text[..last],
        &format!("{text}0"),
        &format!("{text}{text}"),
    ] {
        assert_eq!(refused(wrong), Length, "{wrong}");
    }
    for at in [0, 40, 78] {
        for bad in ['U', 'I', 'L', 'O', '-', ' ', '!', '\u{e9}', '\0'] {
            let wrong = with(&text, at, bad);
            // A space at either end is surrounding whitespace.
            if wrong.trim() == wrong {
                assert_eq!(refused(&wrong), Characters, "{at} {bad:?}");
            }
        }
    }
    // Character 78 ends the 49 bytes: its three spare bits must be zero.
    let spare = if &text[78..79] == "1" { '3' } else { '1' };
    assert_eq!(refused(&with(&text, 78, spare)), Characters);
    for bad in ['U', 'I', 'L', 'O', '-', ' ', '!'] {
        assert_eq!(refused(&with(&text, 80, bad)), Code, "{bad:?}");
    }
}

#[test]
fn an_internet_invitation_with_an_invalid_key_is_refused() {
    // Version 1, then 32 bytes that are no curve point: y = 2.
    let mut bytes = [0u8; 49];
    bytes[0] = 1;
    bytes[1] = 2;
    assert!(EndpointId::from_bytes(bytes[1..33].try_into().unwrap()).is_err());
    let alphabet = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let bit = |at: usize| (at < 392) && bytes[at / 8] & (0x80 >> (at % 8)) != 0;
    let mut text: String = (0..79)
        .map(|c| (0..5).fold(0, |v, b| v << 1 | usize::from(bit(c * 5 + b))))
        .map(|v| char::from(alphabet[v]))
        .collect();
    text.push_str("01ABCDEFGH");
    assert_eq!(refused(&text), InvalidInvitation::Key);
}

#[test]
fn the_code_is_not_in_invitation_debug_output_or_errors() {
    let read: InternetInvitation = text().parse().unwrap();
    let debug = format!("{read:?}");
    assert!(
        !debug.contains("ABC") && !debug.contains("DEFGH"),
        "{debug}"
    );
    let error = refused(&format!("{}U", &text()[..88]));
    let said = format!("{error} {error:?}");
    assert!(
        !said.contains("ABC") && !said.contains(&text()[..8]),
        "{said}"
    );
}

#[test]
fn an_unset_relay_means_lan_only() {
    assert!(RelaySetting::default().is_lan_only());
    assert!(RelaySetting::default().relay().is_none());
    for (url, token) in [("", ""), ("  ", " \n")] {
        assert!(RelaySetting::from_text(url, token).unwrap().is_lan_only());
    }
}

#[test]
fn an_https_relay_is_taken_with_or_without_a_token() {
    for url in [
        "https://relay.example.com",
        " HTTPS://relay.example.com:8443/prefix\n",
        "https://192.0.2.1",
        "https://[2001:db8::1]:443/",
    ] {
        let setting = RelaySetting::from_text(url, "").unwrap();
        assert!(!setting.is_lan_only(), "{url}");
        let relay = setting.relay().unwrap();
        assert_eq!(relay.url().scheme(), "https");
        assert_eq!(relay.token(), None);
    }
    let setting = RelaySetting::from_text("https://relay.example.com", " s3cret \n").unwrap();
    assert_eq!(setting.relay().unwrap().token(), Some("s3cret"));
}

#[test]
fn every_other_relay_url_is_refused() {
    use InvalidRelay::*;
    for (url, why) in [
        ("http://relay.example.com", NotHttps),
        ("ws://relay.example.com", NotHttps),
        ("wss://relay.example.com", NotHttps),
        ("ftp://relay.example.com", NotHttps),
        ("file:///etc/hosts", NotHttps),
        ("http://localhost:3340", NotHttps),
        ("http://127.0.0.1", NotHttps),
        ("relay.example.com:443", NotHttps),
        ("relay.example.com", Malformed),
        ("https://", MissingHost),
        ("https:///relay", MissingHost),
        ("https:relay.example.com", MissingHost),
        ("https://:443", MissingHost),
        ("https://?a=b", MissingHost),
        ("https://\\relay", MissingHost),
        ("https://\t/relay", Malformed),
        ("https://relay example.com", Malformed),
        ("https://relay.example.com:99999", Malformed),
        ("https://user@relay.example.com", Credentials),
        ("https://user:pass@relay.example.com", Credentials),
        ("https://:pass@relay.example.com", Credentials),
        ("https://@relay.example.com", Credentials),
        ("https://:@relay.example.com", Credentials),
        ("https://relay.example.com:0", Malformed),
    ] {
        assert_eq!(RelaySetting::from_text(url, "").err(), Some(why), "{url}");
    }
    assert_eq!(
        RelaySetting::from_text("", "s3cret").err(),
        Some(TokenWithoutRelay)
    );
}

#[test]
fn the_access_token_is_not_in_relay_debug_output_or_errors() {
    let setting =
        RelaySetting::from_text("https://relay.example.com/?token=s3cret", "s3cret").unwrap();
    let debug = format!("{setting:?}");
    assert!(
        debug.contains("relay.example.com") && !debug.contains("s3cret"),
        "{debug}"
    );
    for url in [
        "http://s3cret.example",
        "https://u:s3cret@relay.example.com",
    ] {
        let error = RelaySetting::from_text(url, "s3cret").unwrap_err();
        let said = format!("{error} {error:?}");
        assert!(!said.contains("s3cret"), "{said}");
    }
}

/// What `tracing` is told, as text.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn reading_a_relay_setting_logs_no_secret() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        // No path ends in a slash: iroh logs such a URL whole when it adds one.
        for url in [
            "https://u:s3cret@relay.example.com/prefix",
            "https://relay.example.com/prefix?token=s3cret",
            "https://relay.example.com/s3cret",
            "https://relay.example.com/prefix#s3cret",
        ] {
            let _ = RelaySetting::from_text(url, "s3cret");
        }
        // So that an empty log cannot pass: iroh's own parser is heard.
        let _: RelayUrl = "https://control.example/heard".parse().unwrap();
    });
    let said = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(said.contains("control.example"), "nothing captured: {said}");
    assert!(!said.contains("s3cret"), "{said}");

    // The slash is still added, as iroh would.
    let setting = RelaySetting::from_text("https://relay.example.com/prefix?a=b", "").unwrap();
    assert_eq!(
        setting.relay().unwrap().url().as_str(),
        "https://relay.example.com/prefix/?a=b"
    );
}

#[test]
fn an_access_token_that_could_not_be_sent_is_refused() {
    for token in [
        "abc\ndef",
        "abc\r\ndef",
        "abc def",
        "abc\tdef",
        "abc\0def",
        "abc\u{7f}def",
        "abc\u{e9}def",
        "abc\u{200b}def",
    ] {
        let error = RelaySetting::from_text("https://relay.example.com", token)
            .expect_err(&token.escape_debug().to_string());
        assert_eq!(error, InvalidRelay::Token, "{token:?}");
        let said = format!("{error} {error:?}");
        assert!(!said.contains("abc") && !said.contains("def"), "{said}");
    }
    let all: String = ('!'..='~').collect();
    let setting = RelaySetting::from_text("https://relay.example.com", &all).unwrap();
    assert_eq!(setting.relay().unwrap().token(), Some(all.as_str()));
}
