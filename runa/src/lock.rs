//! The lock screen: a clock, and under it the question that unlocks the session. One surface for
//! each monitor, over the wallpaper the compositor blurs.
//!
//! It fails closed. The session stays locked when this program ends, stalls or can't draw, since
//! the lock is the compositor's; only its word makes [`Locker::set`] take the surfaces away.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use adw::shell;
use rune::edit::{Key, KeyEvent};
use rune::*;
use tuna_auth_prompt::Ask;

use crate::guard::{self, Thread};
use crate::logic;
use crate::prompt::PromptUi;
use crate::secret::Entry;
use crate::session::{Answer, Cmd, Cmds, LockView, Session};
use crate::shield;

/// As many monitors as can have a lock screen. Any more stay dark, and locked.
const MONITORS: usize = 8;
const WIDTH: f32 = 440.0;
const TITLE: f32 = 1.818;
/// How far the clock and the question go when they change places.
const AWAY: f32 = 200.0;

/// One monitor's lock screen.
pub struct LockScreen {
    session: Arc<Session>,
    cmds: Cmds,
    /// What is being typed: masked unless the question says otherwise, wiped when it goes, and in
    /// no log or accessibility tree.
    answer: Entry,
    /// A parent's approval of more time, over all of it.
    pub(crate) approval: PromptUi,
}

impl LockScreen {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            approval: PromptUi::new(cmds.clone()),
            cmds,
            answer: Entry::default(),
        }
    }

    /// True when the field is to have the keys.
    pub fn set(&mut self, session: Arc<Session>) -> bool {
        let (old, new) = (&self.session.lock, &session.lock);
        let opened = new.prompt && !old.prompt;
        // What was typed to open the question is the start of the answer.
        if (old.prompt && !new.prompt) || (new.clears != old.clears && !opened) {
            self.answer = Entry::default();
        }
        // Masked until a question says that it needn't be. Nothing goes from one kind of field to
        // the other.
        let secret = new.secret || !new.prompt;
        if self.answer.is_secret() != secret {
            self.answer = match secret {
                true => Entry::default(),
                false => Entry::plain(""),
            };
        }
        let again = opened || !old.open || new.clears != old.clears;
        let focus = new.prompt && new.open && (again || shield::gone(old, new));
        self.session = session;
        if !self.session.reveal {
            self.answer.set_revealed(false);
        }
        shield::follow(self, focus)
    }

    /// What gets the keys then.
    pub fn first(&self) -> String {
        match self.approval.shown {
            true => self.approval.first(),
            false => "answer".into(),
        }
    }

    pub(crate) fn session(&self) -> &Arc<Session> {
        &self.session
    }

    pub(crate) fn send(&self, cmd: Cmd) {
        self.cmds.send(cmd);
    }

    fn view(&self) -> &LockView {
        &self.session.lock
    }

    fn submit(&mut self) {
        if self.view().open && !self.view().limit {
            self.cmds.answer(Answer::Unlock(self.answer.answer()));
        }
    }

    /// Does what a key does that nothing else has taken. `nowhere`: nothing has the keys.
    pub fn key(&mut self, key: &KeyEvent, nowhere: bool) -> bool {
        if let Some(taken) = shield::key(self, key, nowhere) {
            return taken;
        }
        let v = self.view();
        if !v.prompt {
            let typed = typed(key);
            typed.iter().for_each(|t| self.answer.insert(t));
            self.open(typed.is_some());
            return true;
        }
        if key.key == Key::Escape {
            self.cmds.send(Cmd::ClosePrompt);
            return true;
        }
        // Typed before the field had the keys.
        let early = nowhere && v.open && v.ask.is_none();
        match typed(key).filter(|_| early) {
            Some(text) => {
                self.answer.insert(text);
                self.cmds.send(Cmd::PromptTyped(true));
                true
            }
            None => false,
        }
    }

    fn open(&mut self, typing: bool) {
        self.cmds.send(Cmd::ShowPrompt(typing));
    }
}

pub(crate) fn typed(key: &KeyEvent) -> Option<&str> {
    let plain = !key.mods.ctrl && !key.mods.alt && !key.mods.cmd;
    match &key.key {
        Key::Text(text) if plain => Some(text),
        _ => None,
    }
}

/// Any key brings up the question, and one that types starts the answer.
pub fn key(l: &mut LockScreen, key: &KeyEvent, tx: &mut Tx) -> bool {
    let nowhere = tx.focused().is_none();
    let taken = l.key(key, nowhere);
    if taken && l.view().prompt && !shield::up(l) && typed(key).is_some() {
        tx.focus("answer", false);
    }
    taken
}

pub fn view(l: &LockScreen, cx: &mut Cx<LockScreen>) -> El {
    page(l, cx).children(shield::approval(l, cx.window_size()))
}

fn page(l: &LockScreen, cx: &mut Cx<LockScreen>) -> El {
    shell::focus_ring(cx);
    let (width, height) = cx.window_size();
    let v = l.view();
    let (clock_top, question_top) = logic::lock_offsets(height as i32);
    let place = |e: El, top: i32| e.absolute(0.0, top as f32).w(width).items_center();
    let screen = el().size(width, height).label("Lock Screen").role("group");
    let power = adw::icon::symbolic("system-shutdown-symbolic", 16.0, shell::tint(1.0));
    let screen = screen.child(power.absolute(width - 32.0, 8.0));
    if v.prompt {
        let question = place(col().child(question(l)), question_top);
        return screen.child(shell::curtain(question.key("question"), AWAY));
    }
    let time = TextStyle {
        // Digits of one width, so that the clock stays where it is.
        features: "'tnum' 1",
        ..shell::type_scale(6.546, 800.0)
    };
    let clock = col()
        .items_center()
        .child(shell::line(&*v.time, time))
        .child(shell::line(&*v.date, shell::type_scale(TITLE, 400.0)).mt(29.0))
        .child(
            shell::line("Click or press a key", shell::bold())
                .mt(64.0)
                .opacity(if v.hint { 1.0 } else { 0.0 }),
        );
    // Under the clock, which would be left out of the accessibility tree inside a button.
    let anywhere = el()
        .key("anywhere")
        .absolute(0.0, 0.0)
        .size(width, height)
        .role("button")
        .label("Unlock")
        .on_press(|l: &mut LockScreen| l.open(false));
    screen.child(anywhere).child(shell::curtain(
        place(col().child(clock), clock_top).key("lock-clock"),
        -AWAY,
    ))
}

fn question(l: &LockScreen) -> El {
    let v = l.view();
    let name = shell::line(&*v.name, shell::type_scale(TITLE, 400.0));
    if v.limit {
        let name = name.mt(24.0).mb(20.0);
        let who = col().w(WIDTH).items_center().child(shell::avatar(160.0));
        return who.child(name).child(shield::view());
    }
    let back = match v.back {
        true => shell::round_button("back", "Back", "go-previous-symbolic")
            .on_press(|l: &mut LockScreen| l.cmds.send(Cmd::ClosePrompt)),
        false => el().size(40.0, 40.0),
    };
    let middle = match &v.ask {
        None => entry(l),
        Some(ask) => choices(ask),
    };
    let line = row()
        .w_full()
        .px(10.0)
        .min_h(59.0)
        .items_center()
        .child(back)
        .child(middle)
        .child(el().size(40.0, 40.0));
    let line = shell::wiggling(line, v.wiggles);
    let (said, problem) = match &v.message {
        Some((text, problem)) => (text.as_str(), *problem),
        None => ("", false),
    };
    let message = text(said.to_owned())
        .font(shell::body())
        .color(match problem {
            true => shell::tint(1.0),
            false => Color::srgb(0xdedee4),
        })
        .align(Align::Center)
        .wrap()
        .w_full()
        .min_h(40.0)
        .mt(27.0)
        .role("status");
    col()
        .w(WIDTH)
        .items_center()
        .child(shell::avatar(160.0))
        .child(name.mt(24.0).mb(20.0))
        .child(line)
        .child(message)
}

/// Where a password or another answer is typed.
fn entry(l: &LockScreen) -> El {
    let v = l.view();
    let hidden = l.answer.is_hidden();
    let font = match hidden && !l.answer.is_empty() {
        true => shell::dots(),
        false => shell::body(),
    };
    let field = l
        .answer
        .input(font, |l: &mut LockScreen| Some(&mut l.answer))
        .key("answer")
        .label(&*v.question)
        .placeholder(&*v.question, shell::tint(0.7))
        .caret_style(CaretStyle {
            width: 1.0,
            ..Default::default()
        })
        .color(shell::tint(1.0))
        .disabled(!v.open)
        .on_input_change(|l: &mut LockScreen, _| {
            let some = !l.answer.is_empty();
            l.cmds.send(Cmd::PromptTyped(some));
        })
        // The field would only let go of the keys.
        .on_input_key(|l: &mut LockScreen, key, _| {
            let close = key.key == Key::Escape;
            if close {
                l.cmds.send(Cmd::ClosePrompt);
            }
            close
        })
        .on_submit(|l: &mut LockScreen, _| l.submit());
    let submit = shell::quick_flat("submit", "Submit", "go-next-symbolic", 6.0)
        .on_press(|l: &mut LockScreen| l.submit());
    let (icon, label) = match hidden {
        true => ("view-reveal-symbolic", "Show Text"),
        false => ("view-conceal-symbolic", "Hide Text"),
    };
    let eye = shell::quick_flat("eye", label, icon, 0.0).on_press(|l: &mut LockScreen| {
        let on = l.answer.is_hidden();
        l.answer.set_revealed(on && l.session.reveal);
    });
    let eye = (l.answer.is_secret() && l.session.reveal).then(|| eye.ml(8.0).mr(10.0));
    shell::glass_entry(field, eye.into_iter().chain([submit]))
        .grow(1.0)
        .mx(10.0)
}

/// A question answered by picking something.
fn choices(ask: &Ask) -> El {
    let button = |key: &str, label: &str| {
        let answer = key.to_owned();
        shell::modal_button(&format!("choice-{key}"), label)
            .w_full()
            .on_press(move |l: &mut LockScreen| l.cmds.send(Cmd::Choose(answer.clone())))
    };
    let list = col().grow(1.0).gap(6.0);
    match ask {
        Ask::Choices { prompt, choices } => list
            .child(shell::line(prompt, shell::bold()))
            .children(choices.iter().map(|c| button(&c.key, &c.title))),
        Ask::Button { label } => list.child(button("", label)),
        // Only when it was turned on in the settings of the login screen, which this doesn't read.
        Ask::WebLogin { .. } => list,
    }
}

/// Has the surfaces follow the compositor's lock.
pub struct Locker {
    app: AppHandle<()>,
    screens: Vec<OverlayHandle<LockScreen>>,
    cmds: Cmds,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// What the compositor said last.
    locked: bool,
    held: Option<SessionLockHandle>,
    /// The monitor each surface is on.
    on: Vec<Option<DisplayId>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Locker {
    pub fn new(app: &mut App<()>, cmds: &Cmds) -> Self {
        let screen = |_| {
            let spec = OverlaySpec::new("runa-lock", (1280.0, 800.0), view)
                .wayland(WaylandSurface::SessionLock)
                .interactive(true)
                .margin(0.0)
                .options(OverlayOptions {
                    keys: KeyPolicy::Exclusive,
                    ..Default::default()
                })
                .on_key(key);
            app.overlay(spec, LockScreen::new(cmds.clone()))
        };
        let screens: Vec<_> = (0..MONITORS).map(screen).collect();
        let on = vec![None; screens.len()];
        let (first, session) = (screens[0].clone(), cmds.clone());
        guard::watch(move || {
            first.update(|_: &mut LockScreen, _| guard::alive(Thread::Surfaces));
            session.send(Cmd::Alive);
        });
        Self {
            app: app.handle(),
            screens,
            cmds: cmds.clone(),
            state: Arc::new(Mutex::new(State {
                on,
                ..Default::default()
            })),
        }
    }

    /// Follows the session, after every change and whenever monitors come and go.
    pub fn set(&self, s: &Arc<Session>) {
        let mut state = lock(&self.state);
        state.locked = s.locked;
        guard::locked(s.locked);
        if !s.locked {
            // Does nothing before the compositor has confirmed the lock: see `heard`.
            state.held.iter().for_each(SessionLockHandle::unlock);
        } else if state.held.is_none() {
            let (shared, screens, cmds) =
                (self.state.clone(), self.screens.clone(), self.cmds.clone());
            let heard = move |event| heard(&shared, &screens, &cmds, event);
            state.held = Some(self.app.lock_session(heard));
        }
        let held = state.held.is_some();
        drop(state);
        for screen in &self.screens {
            let s = s.clone();
            screen.update(move |l: &mut LockScreen, tx| {
                let turned = l.view().prompt != s.lock.prompt;
                if l.set(s) {
                    tx.focus_when_shown(l.first(), false);
                }
                if turned {
                    tx.animated();
                }
            });
        }
        if held && s.locked {
            let (shared, screens) = (self.state.clone(), self.screens.clone());
            // On the thread that knows the displays.
            self.screens[0].update(move |_: &mut LockScreen, _| cover(&shared, &screens));
        }
    }
}

/// Every monitor gets a surface, and those of monitors that went are free again.
fn cover(state: &Mutex<State>, screens: &[OverlayHandle<LockScreen>]) {
    let mut state = lock(state);
    if !state.locked || state.held.is_none() {
        return;
    }
    let there = displays().into_iter().filter_map(|d| d.id).collect();
    let on = place(&state.on, there);
    for ((old, new), screen) in state.on.iter().zip(&on).zip(screens) {
        match new {
            Some(id) => {
                if old != new {
                    screen.set_display(DisplayTarget::Id(id.clone()));
                }
                // Again for those that are shown: it does nothing then.
                screen.show();
                // A session that is locked has no top bar to wait for.
                if !guard::has_drawn() {
                    screen.after_presented(|_, outcome, _| {
                        if outcome.is_presented() {
                            guard::drawn();
                        }
                    });
                }
            }
            None if old.is_some() => screen.hide(),
            None => {}
        }
    }
    state.on = on;
}

/// Which surface goes on which monitor. Those that have one keep it, as what is being typed there
/// would be gone.
fn place<T: PartialEq>(on: &[Option<T>], there: Vec<T>) -> Vec<Option<T>> {
    let (kept, mut new): (Vec<T>, Vec<T>) = there
        .into_iter()
        .partition(|id| on.iter().flatten().any(|on| on == id));
    let mut kept: Vec<_> = kept.into_iter().map(Some).collect();
    let mut next: Vec<Option<T>> = on
        .iter()
        .map(|on| {
            kept.iter_mut()
                .find(|id| **id == *on && on.is_some())?
                .take()
        })
        .collect();
    for free in next.iter_mut().filter(|on| on.is_none()) {
        *free = (!new.is_empty()).then(|| new.remove(0));
    }
    if !new.is_empty() {
        eprintln!(
            "runa-tuna: too many monitors; {} stay dark while locked",
            new.len()
        );
    }
    next
}

/// What became of the lock.
fn heard(
    state: &Mutex<State>,
    screens: &[OverlayHandle<LockScreen>],
    cmds: &Cmds,
    event: SessionLockEvent,
) {
    let mut state = lock(state);
    match event {
        // Unlocked again before it was confirmed.
        SessionLockEvent::Locked if !state.locked => {
            state.held.iter().for_each(SessionLockHandle::unlock);
        }
        SessionLockEvent::Locked => {}
        // The compositor keeps the session locked and starts the shell again.
        SessionLockEvent::ConnectionLost => {
            eprintln!("runa-tuna: the lock's connection is lost");
        }
        ended => {
            if ended != SessionLockEvent::Unlocked {
                eprintln!("runa-tuna: no lock screen: {ended:?}");
            }
            state.held = None;
            state.on.fill(None);
            screens.iter().for_each(OverlayHandle::hide);
            if state.locked {
                cmds.send(Cmd::LockAgain);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_monitor_is_covered() {
        let on = place(&[None, None, None], vec!["a", "b"]);
        assert_eq!(on, [Some("a"), Some("b"), None]);
        // One went and another came: the one that stays keeps its surface.
        let on = place(&on, vec!["c", "b"]);
        assert_eq!(on, [Some("c"), Some("b"), None]);
        assert_eq!(place(&on, vec![]), [None, None, None]);
        assert_eq!(place(&[None], vec!["a", "b"]), [Some("a")]);
    }
}
