//! The dialog for [`crate::prompts`]: a question with something to type.
//!
//! What is typed is only here, masked, until it is moved out as the [`Answer`] with the question's
//! number. It is in no [`Session`], [`Cmd`], log or accessibility tree, and is wiped when the
//! question changes.
//!
//! [`crate::shield`] shows the same dialog on the lock screen, so it is drawn for any surface that
//! has a [`PromptUi`].

use std::sync::Arc;

use adw::icon::symbolic;
use adw::shell;
use rune::edit::{Key, KeyEvent};
use rune::*;

use crate::direction;
use crate::input::Request;
use crate::keyboard;
use crate::mount_rules::BAD_PIM;
use crate::notices::Icon;
use crate::secret::Entry;
use crate::session::{Answer, Cmd, Cmds, FieldKind, Needs, Prompt, PromptField, Session};
use crate::words::{tr, trs};

/// Inside the card.
const WIDTH: f32 = 363.0;
/// With a check box, whose label is long.
const WIDE: f32 = 434.0;
const FIELD: f32 = 293.0;
/// The colour of an administrator's name in [`shell::modal_user`].
const ADMINISTRATOR: u32 = 0xcd9309;
/// The icons of the apps a question is about.
const APP: f32 = 48.0;

pub struct PromptUi {
    session: Arc<Session>,
    cmds: Cmds,
    pub shown: bool,
    /// The question on the screen. It stays while the dialog goes away.
    prompt: Prompt,
    edits: Vec<Entry>,
    check: bool,
    options: Vec<bool>,
    /// The PIM was no number.
    bad_pim: bool,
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
            options: Vec::new(),
            bad_pim: false,
            sent: false,
        }
    }

    /// Follows the session. True when the keys are to go to the first field, or the button.
    pub fn set(&mut self, session: Arc<Session>) -> bool {
        let asked = session.prompt.clone();
        self.ask(session, asked)
    }

    /// The same with another question than the session's own.
    pub fn ask(&mut self, session: Arc<Session>, asked: Option<Prompt>) -> bool {
        self.session = session;
        let Some(new) = asked else {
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
        self.bad_pim &= old == *new;
        if other {
            self.options = vec![false; new.options.len()];
            self.check = new.check.as_ref().is_some_and(|(_, on)| *on);
        }
        let wrong = old.wiggles != new.wiggles;
        let changed = !old.open || wrong || old.clears != new.clears || old.choices != new.choices;
        let focus = new.open && (other || changed);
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
        let types = |f: &PromptField| !f.fixed && f.needs != Needs::Pim;
        match self.prompt.fields.iter().position(types) {
            Some(i) => format!("field-{i}"),
            None => match self.prompt.choices.first() {
                Some((choice, _)) => format!("choice-{choice}"),
                None => "ok".into(),
            },
        }
    }

    /// How much of the screen the on-screen keyboard takes.
    fn keys(&self) -> f32 {
        let s = &self.session;
        match s.input.keyboard.visible {
            true => keyboard::height(s.screen),
            false => 0.0,
        }
    }

    /// There is nothing to type here with the last option checked.
    fn elsewhere(&self) -> Option<&(String, Option<String>)> {
        let last = self.options.last() == Some(&true);
        self.prompt.instead.as_ref().filter(|_| last)
    }

    fn ready(&self) -> bool {
        let p = &self.prompt;
        let mut fields = p.fields.iter().zip(&self.edits);
        // The PIM says what is wrong with it.
        let good =
            |(f, e): (&PromptField, &Entry)| f.needs == Needs::Pim || e.expose(|t| f.takes(t));
        p.open && !p.choosing && self.elsewhere().is_none() && (p.retry || fields.all(good))
    }

    /// Changes what is typed in the first field that can be typed in: the lock screen's own
    /// keyboard has no other way to it.
    pub fn edit(&mut self, how: impl FnOnce(&mut Entry)) {
        if !self.prompt.open || self.elsewhere().is_some() {
            return;
        }
        let mut fields = self.prompt.fields.iter().zip(&mut self.edits);
        if let Some((_, edit)) = fields.find(|(f, _)| !f.fixed) {
            how(edit);
        }
    }

    pub fn submit(&mut self) {
        // The secrets went with the answer: pressing Enter twice must not send empty ones after it.
        let gone = || self.edits.iter().all(|e| !e.is_secret() || e.is_empty());
        if !self.ready() || self.sent && gone() {
            return;
        }
        let fields = self.prompt.fields.iter().zip(&mut self.edits);
        let mut pims = fields.filter(|(f, _)| f.needs == Needs::Pim);
        let bad = pims.find(|(f, e)| !e.expose(|text| f.takes(text)));
        self.bad_pim = bad.is_some();
        if let Some((_, pim)) = bad {
            *pim = Entry::default();
            return;
        }
        self.sent = true;
        self.cmds.answer(Answer::Prompt {
            id: self.prompt.id,
            values: self.edits.iter_mut().map(Entry::answer).collect(),
            check: self.check,
            options: self.options.clone(),
        });
    }

    pub fn refuse(&self) {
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

impl AsMut<PromptUi> for PromptUi {
    fn as_mut(&mut self) -> &mut PromptUi {
        self
    }
}

/// A surface with the question on it.
pub trait Asks: AsMut<PromptUi> + 'static {
    /// Brings its on-screen keyboard back: a field was pressed.
    fn show_keys(&mut self);
}

impl Asks for PromptUi {
    fn show_keys(&mut self) {
        self.cmds.send(Cmd::Input(Request::ShowKeyboard));
    }
}

fn field<S: Asks>(p: &PromptUi, i: usize, f: &PromptField) -> El {
    let Some(edit) = p.edits.get(i) else {
        return el();
    };
    let hidden = edit.is_hidden();
    let font = match hidden && !edit.is_empty() {
        true => shell::dots(),
        false => shell::body(),
    };
    let input = edit
        .input(font, move |s: &mut S| s.as_mut().edits.get_mut(i))
        .key(format!("field-{i}"))
        .label(&*f.label)
        .placeholder(&*f.label, shell::tint(0.55))
        .caret_style(CaretStyle {
            width: 1.0,
            ..Default::default()
        })
        .grow(1.0)
        .color(shell::tint(0.98))
        .disabled(!p.prompt.open || f.fixed || p.elsewhere().is_some())
        // It brings the on-screen keyboard back, and is pressed as ever.
        .on_input_press(|s: &mut S, _, _| {
            s.show_keys();
            false
        })
        // The field would only let go of the keys.
        .on_input_key(|s: &mut S, key, _| {
            let close = key.key == Key::Escape;
            if close {
                s.as_mut().refuse();
            }
            close
        })
        .on_submit(move |s: &mut S, tx| s.as_mut().enter(i, tx));
    let (icon, label) = match hidden {
        true => ("view-reveal-symbolic", trs("Show Text")),
        false => ("view-conceal-symbolic", trs("Hide Text")),
    };
    let eye = || {
        shell::quick_flat(&format!("eye-{i}"), label, icon, 0.0).on_press(move |s: &mut S| {
            let p = s.as_mut();
            let allowed = p.session.reveal;
            if let Some(e) = p.edits.get_mut(i) {
                e.set_revealed(allowed && e.is_hidden());
            }
        })
    };
    let eye = (edit.is_secret() && p.session.reveal).then(eye);
    shell::modal_entry()
        .w(FIELD)
        // What is typed may end at the button.
        .gap(6.0)
        .child(input)
        .children(eye.map(|e| e.opacity(0.7)))
}

/// The apps a question is about.
fn apps(p: &PromptUi) -> El {
    let rows = p.prompt.apps.iter().map(|(id, name)| {
        let app = p.session.app(id);
        let icon = match p.session.icon(app) {
            Some(icon) => el().size(APP, APP).pixels(icon),
            None => symbolic("application-x-executable-symbolic", APP, shell::tint(1.0)),
        };
        let name = shell::line(name, shell::bold());
        row()
            .w_full()
            .gap(12.0)
            .items_center()
            .child(icon)
            .child(name)
    });
    let list = col().w_full().mt(18.0).gap(6.0).children(rows);
    shell::scrolling(list.max_h(200.0), "apps", 0.0)
}

/// [`shell::modal_user`] with the account's picture in place of the symbol.
fn user(name: &str, administrator: bool, picture: &Pixels) -> El {
    let color = match administrator {
        true => Color::srgb(ADMINISTRATOR),
        false => shell::tint(1.0),
    };
    let name = shell::line(name, shell::type_scale(1.182, 400.0)).color(color);
    col()
        .w_full()
        .mt(18.0)
        .mb(6.0)
        .gap(8.0)
        .items_center()
        .child(shell::avatar_of(Some(picture), 96.0))
        .child(name)
}

pub fn view(p: &PromptUi, cx: &mut Cx<PromptUi>) -> El {
    shell::focus_ring(cx);
    if !p.shown {
        return el();
    }
    dialog::<PromptUi>(p, p.session.screen, p.keys())
}

/// The question over a surface of this size, above an on-screen keyboard this high.
/// [`shell::modal_text`] across the card, which also breaks a word that is longer than a line: a
/// Matrix ID or a network's name has no space to break at.
fn body(content: &str) -> El {
    let words = text(content.to_owned()).font(shell::body());
    let words = words.color(shell::tint(1.0)).align(Align::Center);
    col()
        .w_full()
        .mt(18.0)
        .child(words.w_full().wrap_anywhere())
}

pub fn dialog<S: Asks>(p: &PromptUi, (w, h): (f32, f32), keys: f32) -> El {
    let q = &p.prompt;
    let wide = q.check.is_some() || !q.options.is_empty();
    let width = if wide { WIDE } else { WIDTH };
    let mut card = direction::read(shell::modal_card(&q.title, width)).description(q.body.clone());
    if !q.title.is_empty() {
        card = card.child(shell::modal_title(&q.title));
    }
    if !q.body.is_empty() {
        card = card.child(body(&q.body));
    }
    if let Some((name, administrator)) = &q.user {
        card = card.child(match &q.picture {
            Icon::Picture(picture) => user(name, *administrator, picture),
            _ => shell::modal_user(name, *administrator),
        });
    }
    if !q.apps.is_empty() {
        card = card.child(apps(p));
    }
    if !q.options.is_empty() {
        let options = q.options.iter().enumerate().map(|(i, label)| {
            let on = p.options.get(i) == Some(&true);
            shell::modal_check(&format!("option-{i}"), label, on).on_press(move |s: &mut S| {
                let mut options = s.as_mut().options.iter_mut();
                options.nth(i).into_iter().for_each(|on| *on = !*on);
            })
        });
        card = card.child(col().w_full().mt(18.0).gap(12.0).children(options));
    }
    if let Some((text, _)) = p.elsewhere() {
        card = card.child(shell::modal_text(text, shell::body()).px(0.0));
    }
    if !q.fields.is_empty() {
        let fields = col().w_full().mt(18.0).gap(6.0).items_center();
        let all = q.fields.iter().enumerate();
        let fields = fields.children(all.map(|(i, f)| field::<S>(p, i, f)));
        card = card.child(shell::wiggling(fields, q.wiggles));
    }
    let bad_pim = p.bad_pim.then(|| tr(BAD_PIM));
    let notes = [
        (bad_pim.as_ref().or(q.error.as_ref()), true),
        (q.info.as_ref(), false),
    ];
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
    if let Some((label, _)) = q.check.as_ref().filter(|_| p.elsewhere().is_none()) {
        let check = shell::modal_check("check", label, p.check).on_press(|s: &mut S| {
            let p = s.as_mut();
            p.check = !p.check;
        });
        card = card.child(row().w_full().mt(13.0).justify_center().child(check));
    }
    let refuse = |s: &mut S| s.as_mut().refuse();
    let cancel = || shell::modal_button("cancel", &q.cancel).on_press(refuse);
    let buttons = match (q.choosing, p.elsewhere()) {
        (true, _) => {
            let button = |(choice, label): &(i32, String)| {
                let (id, choice) = (q.id, *choice);
                shell::modal_button(&format!("choice-{choice}"), label)
                    .focus_ring_always()
                    .on_press(move |s: &mut S| s.as_mut().cmds.send(Cmd::Pick(id, choice)))
            };
            q.choices.iter().map(button).collect()
        }
        (false, Some((_, None))) => vec![cancel()],
        (false, Some((_, Some(there)))) => {
            let id = q.id;
            let there = shell::modal_button("instead", there)
                .on_press(move |s: &mut S| s.as_mut().cmds.send(Cmd::Instead(id)));
            vec![cancel(), there]
        }
        (false, None) => {
            let ok = shell::modal_button_if(p.ready(), "ok", &q.ok);
            vec![cancel(), ok.on_press(|s: &mut S| s.as_mut().submit())]
        }
    };
    let card = card
        .child(shell::modal_buttons(buttons))
        .modal(false, refuse);
    crate::dialogs::over_keys((w, h), keys, shell::modal_shade(w, h), card)
}

/// Escape says no, wherever the keys are.
pub fn key(p: &mut PromptUi, key: &KeyEvent, _: &mut Tx) -> bool {
    let close = key.key == Key::Escape;
    if close {
        p.refuse();
    }
    close
}
