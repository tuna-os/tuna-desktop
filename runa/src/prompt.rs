//! The dialog for [`crate::prompts`]: a question with something to type.
//!
//! What is typed is only here, masked, until it is moved out as the [`Answer`] with the question's
//! number. It is in no [`Session`], [`Cmd`], log or accessibility tree, and is wiped when the
//! question changes.

use std::sync::Arc;

use adw::shell;
use rune::edit::{Key, KeyEvent};
use rune::*;

use crate::secret::Entry;
use crate::session::{Answer, Cmd, Cmds, FieldKind, Prompt, PromptField, Session};

/// Inside the card.
const WIDTH: f32 = 363.0;
/// With a check box, whose label is long.
const WIDE: f32 = 434.0;
const FIELD: f32 = 293.0;

pub struct PromptUi {
    session: Arc<Session>,
    cmds: Cmds,
    pub shown: bool,
    /// The question on the screen. It stays while the dialog goes away.
    prompt: Prompt,
    edits: Vec<Entry>,
    check: bool,
    /// It was answered, and nothing has come of it yet.
    sent: bool,
}

fn edit(field: &PromptField) -> Entry {
    match &field.kind {
        FieldKind::Secret { .. } => Entry::default(),
        FieldKind::Plain { text } => Entry::plain(text),
    }
}

impl PromptUi {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            shown: false,
            prompt: Prompt::default(),
            edits: Vec::new(),
            check: false,
            sent: false,
        }
    }

    /// Follows the session. True when the keys are to go to the first field, or the button.
    pub fn set(&mut self, session: Arc<Session>) -> bool {
        self.session = session;
        let Some(new) = self.session.prompt.clone() else {
            // The question is over, or something more urgent is before it.
            return false;
        };
        let old = std::mem::replace(&mut self.prompt, new);
        let new = &self.prompt;
        let other = old.id != new.id;
        self.sent &= old == *new;
        if other || old.clears != new.clears {
            self.edits = new.fields.iter().map(edit).collect();
        }
        if other {
            self.check = new.check.as_ref().is_some_and(|(_, on)| *on);
        }
        let wrong = old.wiggles != new.wiggles;
        let focus = new.open && (other || !old.open || wrong || old.clears != new.clears);
        if !self.session.reveal {
            self.edits.iter_mut().for_each(|e| e.set_revealed(false));
        }
        focus
    }

    /// Forgets what was typed: nothing of it outlives the question or the lock.
    pub fn wipe(&mut self) {
        self.edits = self.prompt.fields.iter().map(edit).collect();
        self.sent = false;
    }

    #[cfg(test)]
    pub fn asked(&self) -> &Prompt {
        &self.prompt
    }

    /// Where the keys go first.
    pub fn first(&self) -> String {
        match self.prompt.fields.iter().position(|f| !f.fixed) {
            Some(i) => format!("field-{i}"),
            None => "ok".into(),
        }
    }

    fn ready(&self) -> bool {
        let p = &self.prompt;
        let mut fields = p.fields.iter().zip(&self.edits);
        p.open && (p.retry || fields.all(|(f, e)| e.expose(|text| f.takes(text))))
    }

    fn submit(&mut self) {
        // The secrets went with the answer: pressing Enter twice must not send empty ones after it.
        let gone = || self.edits.iter().all(|e| !e.is_secret() || e.is_empty());
        if !self.ready() || self.sent && gone() {
            return;
        }
        self.sent = true;
        self.cmds.answer(Answer::Prompt {
            id: self.prompt.id,
            values: self.edits.iter_mut().map(Entry::answer).collect(),
            check: self.check,
        });
    }

    fn refuse(&self) {
        self.cmds.send(Cmd::Refuse(self.prompt.id));
    }

    /// Enter goes on to the next field, and answers in the last one.
    fn enter(&mut self, at: usize, tx: &mut Tx) {
        let rest = self.prompt.fields.iter().enumerate().skip(at + 1);
        match rest.into_iter().find(|(_, f)| !f.fixed) {
            Some((next, _)) => tx.focus(format!("field-{next}"), true),
            None => self.submit(),
        }
    }
}

fn field(p: &PromptUi, i: usize, f: &PromptField) -> El {
    let Some(edit) = p.edits.get(i) else {
        return el();
    };
    let hidden = edit.is_hidden();
    let font = match hidden && !edit.is_empty() {
        true => shell::dots(),
        false => shell::body(),
    };
    let input = edit
        .input(font, move |p: &mut PromptUi| p.edits.get_mut(i))
        .key(format!("field-{i}"))
        .label(&*f.label)
        .placeholder(&*f.label, shell::tint(0.55))
        .caret_style(CaretStyle {
            width: 1.0,
            ..Default::default()
        })
        .grow(1.0)
        .color(shell::tint(0.98))
        .disabled(!p.prompt.open || f.fixed)
        // The field would only let go of the keys.
        .on_input_key(|p: &mut PromptUi, key, _| {
            let close = key.key == Key::Escape;
            if close {
                p.refuse();
            }
            close
        })
        .on_submit(move |p: &mut PromptUi, tx| p.enter(i, tx));
    let (icon, label) = match hidden {
        true => ("view-reveal-symbolic", "Show Text"),
        false => ("view-conceal-symbolic", "Hide Text"),
    };
    let eye = || {
        shell::quick_flat(&format!("eye-{i}"), label, icon, 0.0).on_press(
            move |p: &mut PromptUi| {
                let allowed = p.session.reveal;
                if let Some(e) = p.edits.get_mut(i) {
                    e.set_revealed(allowed && e.is_hidden());
                }
            },
        )
    };
    let eye = (edit.is_secret() && p.session.reveal).then(eye);
    shell::modal_entry()
        .w(FIELD)
        .child(input)
        .children(eye.map(|e| e.opacity(0.7)))
}

pub fn view(p: &PromptUi, cx: &mut Cx<PromptUi>) -> El {
    shell::focus_ring(cx);
    if !p.shown {
        return el();
    }
    let q = &p.prompt;
    let width = if q.check.is_some() { WIDE } else { WIDTH };
    let mut card = shell::modal_card(&q.title, width).description(q.body.clone());
    if !q.title.is_empty() {
        card = card.child(shell::modal_title(&q.title));
    }
    if !q.body.is_empty() {
        card = card.child(shell::modal_text(&q.body, shell::body()).px(0.0));
    }
    if let Some((name, administrator)) = &q.user {
        card = card.child(shell::modal_user(name, *administrator));
    }
    if !q.fields.is_empty() {
        let fields = col().w_full().mt(18.0).gap(6.0).items_center();
        let fields = fields.children(q.fields.iter().enumerate().map(|(i, f)| field(p, i, f)));
        card = card.child(shell::wiggling(fields, q.wiggles));
    }
    let notes = [(&q.error, true), (&q.info, false)];
    for (note, problem) in notes {
        if let Some(note) = note {
            card = card.child(
                col()
                    .w_full()
                    .mt(18.0)
                    .child(shell::modal_note(note, problem)),
            );
        }
    }
    if let Some((label, _)) = &q.check {
        let check = shell::modal_check("check", label, p.check)
            .on_press(|p: &mut PromptUi| p.check = !p.check);
        card = card.child(row().w_full().mt(13.0).justify_center().child(check));
    }
    let cancel = shell::modal_button("cancel", &q.cancel).on_press(|p: &mut PromptUi| p.refuse());
    let ok = shell::modal_button_if(p.ready(), "ok", &q.ok).on_press(|p: &mut PromptUi| p.submit());
    let card = card
        .child(shell::modal_buttons([cancel, ok]))
        .modal(false, |p: &mut PromptUi| p.refuse());
    let (w, h) = p.session.screen;
    crate::dialogs::over((w, h), shell::modal_shade(w, h), card)
}

/// Escape says no, wherever the keys are.
pub fn key(p: &mut PromptUi, key: &KeyEvent, _: &mut Tx) -> bool {
    let close = key.key == Key::Escape;
    if close {
        p.refuse();
    }
    close
}
