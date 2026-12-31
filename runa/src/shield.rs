//! What a parent has to do with the lock screen: the shield in the place of the question once the
//! time they allow is up, and their approval of more, which polkit asks for over all of it.
//!
//! Neither unlocks anything. The compositor refuses to while the limit is reached, whatever this
//! shows, and the approval only answers polkit. The shield takes no text and no Enter, so that a
//! password typed blindly goes nowhere: Ignore has to be pressed.

use adw::shell;
use rune::edit::{Key, KeyEvent};
use rune::*;

use crate::lock::{LockScreen, typed};
use crate::lock_keys;
use crate::prompt::{self, Asks, PromptUi};
use crate::session::{Cmd, LockView};
use crate::words::tr;

/// The question comes back, or gets its keys back.
pub fn gone(old: &LockView, new: &LockView) -> bool {
    let over = |v: &LockView| v.limit || v.approval.is_some();
    over(old) && !over(new)
}

/// Something of this is in the place of the question, or over it.
pub fn up(l: &LockScreen) -> bool {
    l.session().lock.limit || l.approval.shown
}

/// Follows what the lock screen just got. `focus`: the field of the question is to have the keys.
/// Returns whether something is to have them, which [`LockScreen::first`] names.
pub fn follow(l: &mut LockScreen, focus: bool) -> bool {
    let session = l.session().clone();
    let asked = session.lock.approval.clone().filter(|_| session.locked);
    let limit = session.lock.limit;
    let came = asked.is_some() && !l.approval.shown;
    l.approval.shown = asked.is_some();
    let asks = l.approval.ask(session, asked);
    if !l.approval.shown {
        l.approval.wipe();
        return focus && !limit;
    }
    came || asks
}

/// Does what a key does here, before the question has it. `None`: nothing of this is there.
pub fn key(l: &mut LockScreen, key: &KeyEvent, nowhere: bool) -> Option<bool> {
    if l.approval.shown {
        let close = key.key == Key::Escape;
        if close {
            l.approval.refuse();
        }
        return Some(close);
    }
    let v = &l.session().lock;
    if !v.limit {
        return None;
    }
    if !v.prompt {
        l.send(Cmd::ShowPrompt(false));
        return Some(true);
    }
    if key.key == Key::Escape {
        l.send(Cmd::ClosePrompt);
        return Some(true);
    }
    Some(nowhere && (typed(key).is_some() || key.key == Key::Enter))
}

/// In the place of the question, under the user's name.
pub fn view() -> El {
    let title = tr("Screen Time Limit Reached");
    let text = tr("Daily limit for screen time on this device has been reached. Resume tomorrow.");
    let ignore = shell::modal_button("more-time", &tr("Ignore"))
        .on_press(|l: &mut LockScreen| l.send(Cmd::MoreTime));
    col()
        .key("shield")
        .role("group")
        .label(title.clone())
        .description(text.clone())
        .w_full()
        .items_center()
        .child(shell::modal_title(&title))
        .child(shell::modal_text(&text, shell::body()))
        .child(row().mt(18.0).child(ignore))
}

impl AsMut<PromptUi> for LockScreen {
    fn as_mut(&mut self) -> &mut PromptUi {
        &mut self.approval
    }
}

impl Asks for LockScreen {
    fn show_keys(&mut self) {
        self.keys.show();
    }
}

/// polkit's question, over a screen of this size.
pub fn approval(l: &LockScreen, size: (f32, f32)) -> Option<El> {
    let shown = l.approval.shown;
    shown.then(|| prompt::dialog::<LockScreen>(&l.approval, size, lock_keys::height(l, size)))
}
