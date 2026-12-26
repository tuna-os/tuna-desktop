//! Sticky and Slow Keys switched on or off with the Shift key: the compositor does it, the shell
//! writes it to the settings at once and asks whether that was meant.

use gio::prelude::*;
use rune::*;
use tuna_shell_control::KeyboardAid;
use tuna_shell_control::gsettings::{KEYBOARD_A11Y_SCHEMA, settings};

use crate::dialogs;
use crate::input_aid_rules::{dialog_text, key_of};
use crate::popups::Popup;
use crate::session::{Cmd, Dialog};
use crate::words::{tr, trs};

/// An aid that was switched, and whether it is on now.
pub type Switched = (KeyboardAid, bool);

pub fn save((aid, _): Switched, on: bool) {
    let Some(settings) = settings(KEYBOARD_A11Y_SCHEMA) else {
        return;
    };
    if let Err(e) = settings.set_boolean(key_of(aid), on) {
        eprintln!("runa-tuna: {}: {e}", key_of(aid));
    }
}

/// Asks whether to leave it like that. Escape takes it back, as in GNOME.
pub fn dialog(switched: Switched) -> Dialog {
    let (aid, on) = switched;
    let (title, body, keep, drop) = dialog_text(aid, on);
    let button = |label, on| (trs(label), Cmd::SwitchAid(on));
    Dialog {
        title: tr(title),
        body: tr(body),
        busy: Vec::new(),
        buttons: vec![button(keep, true), button(drop, false)],
        default: usize::from(!on),
        cancel: Cmd::SwitchAid(!on),
    }
}

pub fn view(p: &Popup, cx: &mut Cx<Popup>) -> El {
    dialogs::asking(p, p.session.aid.as_ref(), false, cx)
}

#[cfg(test)]
mod tests {
    use rune::edit::Key;

    use super::*;
    use crate::session::Session;
    use crate::tests::{over_the_screen, session};

    #[test]
    fn it_asks_to_keep_what_the_keys_did() {
        for aid in [KeyboardAid::StickyKeys, KeyboardAid::SlowKeys] {
            for on in [true, false] {
                let s = Session {
                    aid: Some(dialog((aid, on))),
                    ..session()
                };
                let mut asked = over_the_screen(view, s);
                let said = asked.read();
                let (title, body, ..) = dialog_text(aid, on);
                assert!(said.contains(title) && said.contains(body), "{said}");
                assert_eq!(asked.press(Key::Escape), [Cmd::SwitchAid(!on)]);
                assert_eq!(asked.click("answer-0"), [Cmd::SwitchAid(true)]);
                assert_eq!(asked.click("answer-1"), [Cmd::SwitchAid(false)]);
                let button = dialogs::default_button(&dialog((aid, on)));
                asked.runtime.update(|_, tx| tx.focus(&button, true));
                assert_eq!(asked.press(Key::Enter), [Cmd::SwitchAid(on)], "it stays");
            }
        }
    }
}
