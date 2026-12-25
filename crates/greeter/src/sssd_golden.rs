//! Every `authSelection` request SSSD and tuna-idbroker send (the golden
//! files of tuna-os/tuna-auth, `tests/fixtures/authselection/README.md`)
//! through the greeter's conversations and prompt machine: what the prompt
//! shows, and that its reply is the one the sender accepts.

use serde_json::{json, Value};
use tuna_auth_prompt::{Ask, AuthMachine, Effect, View};

use crate::conversation::{AuthPolicy, Conversations, Role, SWITCHABLE_SERVICE};
use crate::gdm::{Call, Signal};
use crate::{to_machine, Left};

macro_rules! golden {
    ($name:literal) => {
        include_str!(concat!("../tests/fixtures/authselection/", $name, ".json"))
    };
}

/// The made-up answers of the golden replies.
const PIN: &str = "placeholder-pin";

/// The login prompt without its widgets, as `Greeter::drive` runs it.
struct Prompt {
    host: Conversations,
    machine: AuthMachine,
    web_timers: Vec<u64>,
}

impl Prompt {
    /// The prompt for a user whose switchable service sent `request`.
    fn new(request: &str) -> Self {
        let mut prompt = Self {
            host: Conversations::new(AuthPolicy::default()),
            machine: AuthMachine::new(1.0),
            web_timers: Vec::new(),
        };
        prompt.host.set_user(Some("alice".into()));
        prompt.machine.show_prompt(&prompt.host, false);
        prompt.settle();
        prompt.expect_begin();
        prompt.request(request);
        prompt
    }

    fn settle(&mut self) {
        loop {
            let inputs = self.host.take_inputs();
            if inputs.is_empty() {
                break;
            }
            for input in inputs {
                if let Left::Timer { token, .. } = to_machine(&mut self.machine, &self.host, input)
                {
                    self.web_timers.push(token);
                }
            }
        }
    }

    fn signal(&mut self, signal: &Signal) {
        for input in self.host.on_signal(signal) {
            to_machine(&mut self.machine, &self.host, input);
        }
        self.settle();
    }

    fn request(&mut self, json: &str) {
        self.signal(&Signal::JsonRequest {
            service: SWITCHABLE_SERVICE.into(),
            protocol: "auth-mechanisms".into(),
            version: 1,
            json: json.into(),
        });
    }

    #[track_caller]
    fn expect_begin(&self) {
        assert_eq!(
            self.host.take_calls(),
            [Call::BeginVerificationForUser {
                service: SWITCHABLE_SERVICE.into(),
                user: "alice".into(),
            }]
        );
    }

    fn select(&mut self, role: Role) {
        let (list, _) = self.host.mechanisms();
        let mechanism = list.iter().find(|m| m.role == role).unwrap();
        self.host.select(mechanism);
        self.settle();
    }

    fn submit(&mut self, text: &str) {
        self.machine.submit(&self.host, text.into());
        self.settle();
    }

    fn choose(&mut self, key: &str) {
        self.machine.choose(&self.host, key.into());
        self.settle();
    }

    /// The one call since, SSSD's reply.
    #[track_caller]
    fn reply(&self) -> Value {
        let calls = self.host.take_calls();
        let [Call::JsonReply { service, json }] = calls.as_slice() else {
            panic!("{calls:?}")
        };
        assert_eq!(service, SWITCHABLE_SERVICE);
        serde_json::from_str(json).unwrap()
    }

    fn view(&self) -> View {
        self.machine.view()
    }

    #[track_caller]
    fn shows_entry(&self, hint: &str) {
        let view = self.view();
        assert_eq!((view.hint.as_str(), view.ask), (hint, None));
        assert!(view.secret && view.sensitive && view.entry);
    }

    #[track_caller]
    fn shows_instruction(&self, text: &str) {
        assert_eq!(
            self.view().ask,
            Some(Ask::Choices {
                prompt: text.into(),
                choices: Vec::new(),
            })
        );
    }

    /// PAM denies the answer, and the user reads its message.
    fn denied(&mut self) {
        let service = || SWITCHABLE_SERVICE.to_owned();
        self.signal(&Signal::Problem {
            service: service(),
            text: "Sorry, that didn’t work.".into(),
        });
        self.signal(&Signal::VerificationFailed { service: service() });
        self.signal(&Signal::ConversationStopped { service: service() });
        for effect in self.machine.take_effects() {
            if let Effect::Timer { token, .. } = effect {
                self.machine.timeout(&self.host, token);
                self.settle();
            }
        }
    }
}

fn parsed(json: &str) -> Value {
    serde_json::from_str(json).unwrap()
}

#[test]
fn golden_passwords_are_asked_and_answered() {
    for (request, reply, password) in [
        (
            golden!("sssd_ad_password"),
            golden!("reply_sssd_ad_password"),
            "placeholder-password",
        ),
        (
            golden!("tuna_password"),
            golden!("reply_tuna_password"),
            "ThePassword",
        ),
    ] {
        let mut prompt = Prompt::new(request);
        prompt.shows_entry("Password");
        prompt.submit(password);
        assert_eq!(prompt.reply(), parsed(reply));
    }
}

#[test]
fn golden_smartcards_ask_the_pin_and_name_the_certificate() {
    for (request, reply) in [
        (
            golden!("sssd_ad_smartcard"),
            golden!("reply_sssd_ad_smartcard"),
        ),
        (
            golden!("sssd_ipa_smartcard"),
            golden!("reply_sssd_ipa_smartcard"),
        ),
    ] {
        let mut prompt = Prompt::new(request);
        prompt.shows_entry("PIN");
        prompt.submit(PIN);
        assert_eq!(prompt.reply(), parsed(reply));
    }
}

#[test]
fn golden_passkeys_ask_the_pin_then_the_touch_and_echo_the_challenge() {
    for (request, reply, pin) in [
        (
            golden!("sssd_ad_passkey"),
            golden!("reply_sssd_ad_passkey"),
            PIN,
        ),
        (
            golden!("sssd_ipa_passkey"),
            golden!("reply_sssd_ipa_passkey"),
            PIN,
        ),
        (
            golden!("tuna_passkey"),
            golden!("reply_tuna_passkey"),
            "ThePIN",
        ),
    ] {
        let mut prompt = Prompt::new(request);
        prompt.shows_entry("Security key PIN");
        prompt.submit(pin);
        assert_eq!(prompt.reply(), parsed(reply));
        prompt.shows_instruction("Touch security key");
    }
}

#[test]
fn golden_web_logins_show_the_dialog_and_done_replies() {
    for (request, reply, url, code) in [
        (
            golden!("sssd_ipa_eidp"),
            golden!("reply_sssd_ipa_eidp"),
            "https://idp.tunatest.lan/device",
            "WDJB-MJHT",
        ),
        (
            golden!("tuna_eidp"),
            golden!("reply_tuna_eidp"),
            "https://idp.example.com/device",
            "1234-5678",
        ),
    ] {
        let mut prompt = Prompt::new(request);
        assert_eq!(
            prompt.view().ask,
            Some(Ask::Button {
                label: "Log In".into()
            })
        );
        prompt.choose("");
        assert_eq!(
            prompt.view().ask,
            Some(Ask::WebLogin {
                message: "Log in online with another device".into(),
                url: url.into(),
                code: Some(code.into()),
            })
        );
        assert!(prompt.host.take_calls().is_empty(), "Done is not pressed");
        prompt.choose("");
        assert!(prompt.view().loading);
        assert_eq!(prompt.reply(), parsed(reply));
    }
}

/// `timeout` passed with the password selected: choosing the web login
/// (`needsRefresh`) asks the broker for a new code instead of the old one.
#[test]
fn an_expired_golden_web_login_is_requested_again() {
    let mut prompt = Prompt::new(golden!("tuna_eidp"));
    prompt.select(Role::Password);
    prompt.shows_entry("Password");
    let token = prompt.web_timers[0];
    prompt.host.timeout(token);
    prompt.settle();
    prompt.shows_entry("Password");
    assert!(prompt.host.take_calls().is_empty(), "nothing restarts yet");
    prompt.select(Role::WebLogin);
    assert_eq!(prompt.host.take_calls(), [Call::Cancel]);
    prompt.signal(&Signal::ConversationStopped {
        service: SWITCHABLE_SERVICE.into(),
    });
    prompt.expect_begin();
    prompt.request(&golden!("tuna_eidp").replace("1234-5678", "8765-4321"));
    prompt.choose("");
    assert!(matches!(
        prompt.view().ask,
        Some(Ask::WebLogin { code: Some(code), .. }) if code == "8765-4321"
    ));
}

/// A wrong PIN: SSSD is asked again and the same mechanism comes back.
#[test]
fn a_denied_switchable_answer_begins_the_service_again() {
    let mut prompt = Prompt::new(golden!("sssd_ad_smartcard"));
    prompt.select(Role::Password);
    prompt.submit("wrong");
    prompt.reply();
    prompt.denied();
    prompt.expect_begin();
    prompt.request(golden!("sssd_ad_smartcard"));
    prompt.shows_entry("Password");
    assert_eq!(
        prompt.host.mechanisms().1.unwrap().role,
        Role::Password,
        "the mechanism is kept, not SSSD's priority"
    );
}

/// The golden smartcard request as SSSD 2.13.3 sends it for a reader with
/// its own PIN pad (`usesKeypad`, `pamsrv_json.c`).
fn keypad() -> Value {
    let mut request = parsed(golden!("sssd_ad_smartcard"));
    let cert = &mut request["authSelection"]["mechanisms"]["smartcard"]["certificates"][0];
    cert["pinPrompt"] = json!("Use external keypad to enter PIN");
    cert["usesKeypad"] = json!(true);
    request
}

fn keypad_reply() -> Value {
    let mut reply = parsed(golden!("reply_sssd_ad_smartcard"));
    let answer = &mut reply["authSelection"]["smartcard"];
    answer["pin"] = json!("");
    answer["usesKeypad"] = json!(true);
    reply
}

#[test]
fn a_keypad_readers_pin_is_left_to_the_reader() {
    let mut prompt = Prompt::new(&keypad().to_string());
    prompt.shows_instruction("Use external keypad to enter PIN");
    assert_eq!(prompt.reply(), keypad_reply());
    // Its only prompt would answer itself again: Back resets hard.
    assert!(prompt.machine.cancel(&prompt.host));
}

#[test]
fn a_keypad_certificate_among_several_is_chosen_first() {
    let mut request = keypad();
    let certs = request["authSelection"]["mechanisms"]["smartcard"]["certificates"]
        .as_array_mut()
        .unwrap();
    let mut other = certs[0].clone();
    other["keyId"] = json!("02");
    other["pinPrompt"] = json!("PIN");
    other.as_object_mut().unwrap().remove("usesKeypad");
    certs.push(other);
    let mut prompt = Prompt::new(&request.to_string());
    assert!(prompt.host.take_calls().is_empty(), "no certificate yet");
    prompt.choose("01");
    prompt.shows_instruction("Use external keypad to enter PIN");
    assert_eq!(prompt.reply(), keypad_reply());
    // Back asks SSSD again, for the list.
    assert!(!prompt.machine.cancel(&prompt.host));
    prompt.settle();
    assert_eq!(prompt.host.take_calls(), [Call::Cancel]);
}
