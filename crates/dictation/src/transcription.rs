//! The OpenAI-compatible `POST /v1/audio/transcriptions` request and its
//! answer, as Lemonade, whisper.cpp's server, speaches and OpenAI speak it.

use std::fmt;

/// One transcription request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request<'a> {
    pub model: &'a str,
    /// ISO-639-1 code; empty lets the server detect the language.
    pub language: &'a str,
    /// A WAV file (16 kHz mono s16 from `pw-record`).
    pub audio: &'a [u8],
}

/// A `multipart/form-data` body and its `Content-Type`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Multipart {
    pub content_type: String,
    pub body: Vec<u8>,
}

/// A boundary that does not occur in the audio (RFC 2046 §5.1.1: the body
/// must not contain it). `seed` varies the candidate; any value works.
fn boundary(audio: &[u8], mut seed: u64) -> String {
    loop {
        let candidate = format!("tuna-dictation-{seed:016x}");
        if !contains(audio, candidate.as_bytes()) {
            return candidate;
        }
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Form field values are plain text; a CR or LF would end the part early.
fn field_value(value: &str) -> String {
    value.chars().filter(|c| *c != '\r' && *c != '\n').collect()
}

impl Request<'_> {
    /// The multipart body: `model`, `response_format=json`, `language` when
    /// set, then `file` as `audio.wav`.
    pub fn multipart(&self, seed: u64) -> Multipart {
        let boundary = boundary(self.audio, seed);
        let mut body = Vec::with_capacity(self.audio.len() + 512);
        let mut field = |name: &str, value: &str| {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{}\r\n",
                    field_value(value)
                )
                .as_bytes(),
            );
        };
        field("model", self.model);
        field("response_format", "json");
        if !self.language.trim().is_empty() {
            field("language", self.language.trim());
        }
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; \
                 filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(self.audio);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        Multipart {
            content_type: format!("multipart/form-data; boundary={boundary}"),
            body,
        }
    }
}

/// Why a transcription produced no text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The server answered with an error status (and, if it said, why).
    Status(u16, Option<String>),
    /// The answer was not `{"text": …}`.
    Malformed,
    /// The request did not complete.
    Transport(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Status(status, Some(message)) => {
                write!(f, "the server answered {status}: {message}")
            }
            Failure::Status(status, None) => write!(f, "the server answered {status}"),
            Failure::Malformed => write!(f, "the server's answer had no transcription text"),
            Failure::Transport(error) => write!(f, "could not reach the server: {error}"),
        }
    }
}

/// The longest error message passed on from a server.
const MAX_MESSAGE: usize = 200;

/// The text of an answer: `{"text": "…"}` on success (extra fields, as
/// `verbose_json` adds, are ignored), OpenAI's `{"error": {"message": …}}`
/// or a bare `{"error": "…"}`/`{"detail": "…"}` otherwise.
pub fn parse_response(status: u16, body: &str) -> Result<String, Failure> {
    let json: Option<serde_json::Value> = serde_json::from_str(body).ok();
    if !(200..300).contains(&status) {
        let message = json.as_ref().and_then(|json| {
            let error = json.get("error").or_else(|| json.get("detail"))?;
            error
                .get("message")
                .and_then(|m| m.as_str())
                .or_else(|| error.as_str())
                .map(|m| m.chars().take(MAX_MESSAGE).collect::<String>())
        });
        return Err(Failure::Status(status, message));
    }
    json.as_ref()
        .and_then(|json| json.get("text")?.as_str())
        .map(|text| text.trim().to_owned())
        .ok_or(Failure::Malformed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request<'a>(language: &'a str, audio: &'a [u8]) -> Request<'a> {
        Request {
            model: "whisper-1",
            language,
            audio,
        }
    }

    #[test]
    fn the_multipart_body_carries_model_format_and_the_wav_file() {
        let audio = b"RIFF\0\0\0\0WAVEdata";
        let form = request("", audio).multipart(1);
        let boundary = form
            .content_type
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        let expected = format!(
            "--{b}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nwhisper-1\r\n\
             --{b}\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\njson\r\n\
             --{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\n\
             Content-Type: audio/wav\r\n\r\n",
            b = boundary
        );
        let mut want = expected.into_bytes();
        want.extend_from_slice(audio);
        want.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        assert_eq!(form.body, want);
    }

    #[test]
    fn a_language_is_sent_only_when_set() {
        let with = request(" de ", b"x").multipart(1);
        let text = String::from_utf8_lossy(&with.body);
        assert!(text.contains("name=\"language\"\r\n\r\nde\r\n"), "{text}");
        let without = request("", b"x").multipart(1);
        assert!(!String::from_utf8_lossy(&without.body).contains("language"));
    }

    #[test]
    fn the_boundary_never_occurs_in_the_audio() {
        let clash = b"tuna-dictation-0000000000000001";
        let form = request("", clash).multipart(1);
        let boundary = form
            .content_type
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        assert!(!contains(clash, boundary.as_bytes()));
        // Exactly one closing delimiter, at the end.
        let close = format!("\r\n--{boundary}--\r\n");
        assert!(form.body.ends_with(close.as_bytes()));
    }

    #[test]
    fn field_values_cannot_inject_parts() {
        let form = Request {
            model: "m\r\n--x\r\nContent-Disposition: evil",
            language: "",
            audio: b"",
        }
        .multipart(1);
        let text = String::from_utf8_lossy(&form.body);
        assert!(text.contains("\r\n\r\nm--x"), "{text}");
        assert_eq!(text.matches("Content-Disposition").count(), 4);
    }

    #[test]
    fn openai_json_text_is_the_transcription() {
        assert_eq!(
            parse_response(200, r#"{"text":" Hello, world. "}"#).as_deref(),
            Ok("Hello, world.")
        );
        // verbose_json and server extras are ignored.
        assert_eq!(
            parse_response(
                200,
                r#"{"task":"transcribe","language":"en","duration":1.2,"text":"Hi","segments":[]}"#
            )
            .as_deref(),
            Ok("Hi")
        );
        assert_eq!(parse_response(200, r#"{"text":""}"#).as_deref(), Ok(""));
        assert_eq!(
            parse_response(200, r#"{"text":"日本語"}"#).as_deref(),
            Ok("日本語")
        );
    }

    #[test]
    fn answers_without_text_are_malformed() {
        for body in ["", "Hello", r#"{"result":"x"}"#, r#"{"text":5}"#, "[]"] {
            assert_eq!(parse_response(200, body), Err(Failure::Malformed), "{body}");
        }
    }

    #[test]
    fn error_statuses_carry_the_servers_message() {
        assert_eq!(
            parse_response(
                400,
                r#"{"error":{"message":"model not found","type":"invalid_request_error"}}"#
            ),
            Err(Failure::Status(400, Some("model not found".into())))
        );
        assert_eq!(
            parse_response(500, r#"{"error":"boom"}"#),
            Err(Failure::Status(500, Some("boom".into())))
        );
        assert_eq!(
            parse_response(422, r#"{"detail":"bad file"}"#),
            Err(Failure::Status(422, Some("bad file".into())))
        );
        assert_eq!(
            parse_response(503, "<html>busy</html>"),
            Err(Failure::Status(503, None))
        );
        // A 4xx with a text field is still an error.
        assert!(parse_response(404, r#"{"text":"x"}"#).is_err());
        let long = format!(r#"{{"error":"{}"}}"#, "x".repeat(1000));
        let Err(Failure::Status(_, Some(message))) = parse_response(500, &long) else {
            panic!()
        };
        assert_eq!(message.len(), MAX_MESSAGE);
    }
}
