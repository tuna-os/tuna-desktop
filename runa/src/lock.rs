//! The lock screen: a clock, and under it the question that unlocks the session. One surface for
//! each monitor, over the wallpaper the compositor blurs. Its other parts are in `lock_bar.rs`,
//! `lock_keys.rs`, `lock_notices.rs`, `lock_options.rs` and `lock_swipe.rs`. Nothing can open over
//! a lock surface, so menus and dialogs are drawn in it, and what isn't shown is not in the tree.
//!
//! It fails closed. The session stays locked when this program ends, stalls or can't draw, since
//! the lock is the compositor's; only its word makes [`Locker::set`] take the surfaces away.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use adw::shell;
use rune::edit::{Key, KeyEvent};
use rune::*;
use tuna_auth_prompt::Ask;

use crate::direction;
use crate::guard::{self, Thread};
use crate::lock_curtain_rules::hint_text;
use crate::lock_keys::Keys;
use crate::lock_swipe::Swiping;
use crate::notices::Icon;
use crate::panel::power_name;
use crate::prompt::PromptUi;
use crate::secret::Entry;
use crate::session::{Answer, Cmd, Cmds, LockView, Session};
use crate::user_switch::{LABEL, OTHER_USER_LABEL};
use crate::words::{ptrs, tr, trs};
use crate::{a11y, lock_bar, lock_keys, lock_notices, lock_options, lock_swipe, logic, shield};

/// As many monitors as can have a lock screen. Any more stay dark, and locked.
const MONITORS: usize = 8;
const WIDTH: f32 = 440.0;
const TITLE: f32 = 1.818;
/// How far the buttons in the corners are from the edges.
pub const EDGE: f32 = 32.0;
/// How far the clock and the question go when they change places.
const AWAY: f32 = 200.0;
/// How high the question is, from the picture to the message.
const QUESTION: f32 = 363.0;

/// The menus, of which one is open at most.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Menu {
    /// Other ways to answer.
    Ways,
    Power,
    Access,
    Input,
}

/// One monitor's lock screen.
pub struct LockScreen {
    session: Arc<Session>,
    pub cmds: Cmds,
    /// What is being typed: masked unless the question says otherwise, wiped when it goes, and in
    /// no log or accessibility tree.
    answer: Entry,
    /// A parent's approval of more time, over all of it.
    pub(crate) approval: PromptUi,
    pub menu: Option<Menu>,
    /// Caps Lock is on.
    caps: bool,
    pub keys: Keys,
    pub swipe: Swiping,
    /// Web login's address.
    qr: Option<(Pixels, f32)>,
    /// Finds it again after a while.
    pub own: Option<OverlayHandle<LockScreen>>,
}

impl LockScreen {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            approval: PromptUi::new(cmds.clone()),
            cmds,
            answer: Entry::default(),
            menu: None,
            caps: false,
            keys: Keys::default(),
            swipe: Swiping::default(),
            qr: None,
            own: None,
        }
    }

    /// The key of what is to have the keys now, if that has changed.
    pub fn set(&mut self, session: Arc<Session>) -> Option<String> {
        let (old, new) = (&self.session.lock, &session.lock);
        let opened = new.prompt && !old.prompt;
        let turned = new.prompt != old.prompt;
        // What was typed to open the question is the start of the answer.
        if (old.prompt && !new.prompt) || (new.clears != old.clears && !opened) {
            self.answer = Entry::default();
        }
        // Masked until a question says that it needn't be. Nothing goes from one kind of field to
        // the other, nor from one way to answer to another.
        let secret = new.secret || !new.prompt;
        if self.answer.is_secret() != secret || (new.way != old.way && !opened) {
            self.answer = match secret {
                true => Entry::default(),
                false => Entry::plain(""),
            };
        }
        if new.ask != old.ask {
            self.qr = lock_options::picture(new.ask.as_ref());
        }
        let ended = old.ending.is_some() && new.ending.is_none();
        let asked = new.ending.is_some() && old.ending.is_none();
        let stepped = !old.open || new.clears != old.clears || new.ask != old.ask;
        let stepped = stepped || shield::gone(old, new);
        let focus = match (&new.ask, new.loading) {
            _ if !new.prompt || new.ending.is_some() => None,
            (Some(Ask::WebLogin { .. }), true) => (!old.loading).then_some("cancel"),
            _ if !new.open || !(opened || stepped || ended) => None,
            (Some(_), _) => Some(lock_options::FIRST),
            (None, _) => Some("answer"),
        };
        let menu = match self.menu {
            Some(Menu::Ways) => lock_options::any(new),
            Some(Menu::Power) => !new.power.is_empty(),
            Some(Menu::Access) => session.access_shown,
            Some(Menu::Input) => session.input.current().is_some(),
            None => false,
        };
        if !menu || turned || asked || new.approval.is_some() || !session.locked {
            self.menu = None;
        }
        if turned {
            self.swipe.turned(new.prompt);
        }
        let asks = session.locked && new.prompt && new.ask.is_none();
        let approves = new.approval.as_ref().filter(|_| session.locked);
        let asks = match approves {
            Some(approval) => approval.types(),
            None => asks && !new.limit,
        };
        // Nothing of the keys goes from the user's question to a parent's, or back.
        let id = |v: &LockView| v.approval.as_ref().map(|p| p.id);
        let opened = opened || id(old) != id(new);
        self.keys.follow(&session.input.keyboard, opened, asks);
        self.session = session;
        if !self.session.reveal {
            self.answer.set_revealed(false);
        }
        // A parent's approval has the keys before all of it.
        let wanted = shield::follow(self, focus.is_some());
        match self.approval.shown {
            true => wanted.then(|| self.approval.first()),
            false => focus
                .filter(|_| wanted && self.menu.is_none())
                .map(str::to_owned),
        }
    }

    pub(crate) fn send(&self, cmd: Cmd) {
        self.cmds.send(cmd);
    }

    pub fn session(&self) -> &Arc<Session> {
        &self.session
    }

    pub fn view(&self) -> &LockView {
        &self.session.lock
    }

    #[cfg(test)]
    pub fn set_caps(&mut self, on: bool) {
        self.caps = on;
    }

    /// Web login's address as a picture, and how big it is.
    pub fn qr(&self) -> Option<(&Pixels, f32)> {
        self.qr.as_ref().map(|(picture, side)| (picture, *side))
    }

    /// Whether there is a field that takes what is typed.
    fn asks(&self) -> bool {
        let v = self.view();
        v.open && v.prompt && v.ask.is_none() && !shield::up(self)
    }

    pub fn submit(&mut self) {
        if self.asks() {
            let question = self.view().clears;
            self.cmds
                .answer(Answer::Unlock(question, self.answer.answer()));
        }
    }

    /// Changes what is typed.
    pub fn edit(&mut self, how: impl FnOnce(&mut Entry)) {
        if self.asks() {
            how(&mut self.answer);
            let some = !self.answer.is_empty();
            self.cmds.send(Cmd::PromptTyped(some));
        }
    }

    pub fn toggle(&mut self, menu: Menu, tx: &mut Tx) {
        if self.menu == Some(menu) {
            return self.close(tx);
        }
        self.menu = Some(menu);
        let first = match menu {
            Menu::Ways => "way-0".to_owned(),
            // Which rows there are differs from computer to computer.
            Menu::Power => {
                let first = self.view().power.first();
                first.map_or_else(String::new, |a| format!("power-{}", power_name(*a)))
            }
            Menu::Access => format!("lock-access-{}", a11y::switch_name(0)),
            Menu::Input => "lock-input-0".to_owned(),
        };
        tx.focus_when_shown(first, true);
    }

    /// Closes the menu, and the question has the keys again.
    pub fn close(&mut self, tx: &mut Tx) {
        self.menu = None;
        match self.view().prompt {
            true => self.focus(tx),
            false => tx.blur(),
        }
    }

    /// Gives the keys to the question.
    fn focus(&self, tx: &mut Tx) {
        let first = self.view().ask.as_ref().map(|_| lock_options::FIRST);
        tx.focus(first.unwrap_or("answer"), false);
    }

    /// Does what a key does that nothing else has taken. `nowhere`: nothing has the keys.
    pub fn key(&mut self, key: &KeyEvent, nowhere: bool) -> bool {
        if self.approval.shown {
            return shield::key(self, key, nowhere).unwrap_or(true);
        }
        let v = self.view();
        if v.ending.is_some() {
            return true;
        }
        if self.menu.is_some() {
            if key.key == Key::Escape {
                self.menu = None;
            }
            return key.key == Key::Escape;
        }
        if let Some(taken) = shield::key(self, key, nowhere) {
            return taken;
        }
        let v = self.view();
        if !v.prompt {
            // They change what others type.
            if matches!(key.key, Key::Modifier { .. } | Key::CapsLock) {
                return false;
            }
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

    pub fn open(&mut self, typing: bool) {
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
    let (nowhere, menu) = (tx.focused().is_none(), l.menu.is_some());
    let taken = l.key(key, nowhere);
    if shield::up(l) && !menu {
        return taken;
    }
    if taken && menu {
        l.close(tx);
    } else if l.view().prompt && l.view().ending.is_none() && !menu && nowhere {
        // A click on something else took the keys from the question.
        if !taken && key.key == Key::Enter {
            l.submit();
        }
        l.keys.typing_elsewhere();
        l.focus(tx);
        return true;
    }
    taken
}

/// Runs every turn of the loop.
pub fn poll(l: &mut LockScreen, _: f64, tx: &mut Tx) -> bool {
    let caps = tx.key_modifier_state().caps_lock();
    std::mem::replace(&mut l.caps, caps) != caps
}

pub fn view(l: &LockScreen, cx: &mut Cx<LockScreen>) -> El {
    let size = cx.window_size();
    let page = page(l, cx).children(shield::approval(l, size));
    // Over a parent's question, which keeps everything else from being used.
    let keys = lock_keys::view(l, size).filter(|_| l.approval.shown);
    page.children(keys.map(|keys| keys.modal_exempt(true)))
}

/// The keyboard under the user's own question.
fn own_keys(l: &LockScreen, size: (f32, f32)) -> Option<El> {
    lock_keys::view(l, size).filter(|_| !l.approval.shown)
}

fn page(l: &LockScreen, cx: &mut Cx<LockScreen>) -> El {
    shell::focus_ring(cx);
    // What a click does leaves the keys with the question.
    cx.keyboard_focus_only();
    let (width, height) = cx.window_size();
    let v = l.view();
    // The keyboard takes its part of the screen.
    let keys = match l.approval.shown {
        true => 0.0,
        false => lock_keys::height(l, (width, height)),
    };
    let bottom = height - keys;
    let (clock_top, question_top) = logic::lock_offsets(bottom as i32);
    // Both pages, the way the GTK shell and GNOME measure them.
    let top = (clock_top - logic::LOCK_CLOCK_MARGIN) as f32;
    let more = lock_options::more(v.ask.as_ref()) * f32::from(u8::from(v.prompt));
    let taken = question_top as f32 - top + (QUESTION + more) * shell::look().text_scale.max(1.0);
    let (up, notices) = lock_notices::room(l, bottom, top, taken);
    let place = |e: El, top: i32| {
        let top = (top as f32 - up).max(0.0);
        e.absolute(0.0, top)
            .w(width)
            .items_center()
            .frame_motion(Anim::INSTANT)
    };
    let pages = l.swipe.pages(v.prompt);
    let clock = pages.clock.map(|(there, motion)| {
        let page = place(col().child(clock(v)), clock_top).key("lock-clock");
        let page = shell::curtain_at(page, there, true, motion);
        shell::curtain(page, -AWAY)
    });
    let question = pages.question.map(|(there, motion)| {
        let room = (bottom - question_top as f32 + up - notices).max(0.0);
        let page = place(col().child(question(l, room)), question_top).key("question");
        let page = shell::curtain_at(page, there, false, motion);
        let page = shell::curtain(page, AWAY);
        match v.prompt {
            true => page,
            // Only a picture until the clock is gone.
            false => page.disabled(true).a11y_hidden(),
        }
    });
    let ground = lock_swipe::ground(l, width, height);
    let corner = v.prompt.then(|| corner(l, width, bottom)).flatten();
    let beside = v.prompt.then(|| lock_options::beside(v, bottom)).flatten();
    let away = l.menu.map(|_| {
        // A click beside a menu only closes it.
        el().key("away")
            .absolute(0.0, 0.0)
            .size(width, height)
            .hit()
            .a11y_hidden()
            .on_press(|l: &mut LockScreen, tx: &mut Tx| l.close(tx))
    });
    let menu = l.menu.and_then(|menu| match menu {
        Menu::Ways => Some(ways(l, width, bottom)),
        menu => lock_bar::menu(l, menu, width, bottom),
    });
    let ending = v.ending.as_ref();
    direction::read(el().size(width, height))
        .child(ground)
        .children(clock)
        .children(question)
        .children(lock_notices::view(l, width, bottom, notices))
        .children(beside)
        .children(corner)
        .children(own_keys(l, (width, height)))
        .child(lock_bar::view(l, width))
        .children(away)
        .children(menu)
        .children(ending.map(|dialog| lock_bar::ending(dialog, width, height)))
}

fn clock(v: &LockView) -> El {
    let time = TextStyle {
        // Digits of one width, so that the clock stays where it is.
        features: "'tnum' 1",
        ..shell::type_scale(6.546, 800.0)
    };
    let words = tr(hint_text(v.hint_text, v.touch));
    let hint = shell::line(&*words, shell::bold())
        .a11y_hidden()
        .opacity(if v.hint { 1.0 } else { 0.0 })
        .opacity_motion(shell::tween(shell::CURTAIN, shell::EASE_OUT_CUBIC));
    col()
        .items_center()
        .child(shell::line(&*v.time, time))
        .child(shell::line(&*v.date, shell::type_scale(TITLE, 400.0)).mt(29.0))
        // Said before it shows.
        .child(row().role("group").label(words).mt(64.0).child(hint))
}

/// The buttons in the corner: the login screen for another user, and other ways to answer.
fn corner(l: &LockScreen, width: f32, bottom: f32) -> Option<El> {
    let v = l.view();
    let other = v.other_user.then(|| {
        shell::lock_button_text("other-user", &tr(OTHER_USER_LABEL), &tr(LABEL))
            .on_press(|l: &mut LockScreen| l.cmds.send(Cmd::OtherUser))
    });
    let ways = lock_options::any(v).then(|| lock_options::button(l));
    (other.is_some() || ways.is_some()).then(|| {
        row()
            .absolute(0.0, bottom - EDGE - shell::LOCK_BUTTON)
            .w(width - EDGE)
            .gap(12.0)
            .justify_end()
            .children(other)
            .children(ways)
    })
}

/// The menu over the button in the corner.
fn ways(l: &LockScreen, width: f32, bottom: f32) -> El {
    let under = EDGE + shell::LOCK_BUTTON + 12.0;
    col()
        .absolute(0.0, 0.0)
        .size(width - EDGE, bottom - under)
        .justify_end()
        .items_end()
        .child(lock_options::menu(l, bottom - under))
}

fn question(l: &LockScreen, room: f32) -> El {
    let v = l.view();
    let name = shell::line(&*v.name, shell::type_scale(TITLE, 400.0));
    let picture = match &v.picture {
        Icon::Picture(picture) => Some(&**picture),
        _ => None,
    };
    let who = shell::avatar_of(picture, 160.0);
    if v.limit {
        let who = col().w(WIDTH).max_h(room).items_center().child(who);
        let who = who.child(name.mt(24.0).mb(20.0)).child(shield::view());
        return shell::scrolling_beside(who, "question", shell::SCROLL_BAR);
    }
    let back = match v.back {
        true => shell::round_button("back", &tr("Back"), "go-previous-symbolic")
            .on_press(|l: &mut LockScreen| l.cmds.send(Cmd::ClosePrompt)),
        false => el().size(40.0, 40.0),
    };
    let middle = match &v.ask {
        None => entry(l),
        Some(ask) => lock_options::step(l, ask),
    };
    // What a step changes is in its place at once.
    let line = row()
        .frame_motion(Anim::INSTANT)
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
    // Only where what is typed can't be seen, and there is a field for it.
    let caps = l.caps && v.ask.is_none() && l.answer.is_hidden();
    let caps =
        caps.then(|| shell::lock_warning(&format!("{}.", tr("Caps lock is on"))).role("status"));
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
        .frame_motion(Anim::INSTANT)
        .role("status");
    let caps = col().w_full().h(27.0).items_center().pt(4.0).children(caps);
    let all = col()
        .frame_motion(Anim::INSTANT)
        .w(WIDTH)
        .max_h(room)
        .items_center()
        .child(who)
        .child(name.mt(24.0).mb(20.0))
        .child(line)
        .child(caps.frame_motion(Anim::INSTANT))
        .child(shell::wiggling(message, v.shakes));
    shell::scrolling_beside(all, "question", shell::SCROLL_BAR)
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
        .on_submit(|l: &mut LockScreen, _| l.submit())
        .on_focus_change(|l: &mut LockScreen, on, _| {
            if on {
                l.keys.come_back();
            }
        });
    let submit = shell::quick_flat("submit", &tr("Submit"), "go-next-symbolic", 6.0)
        .on_press(|l: &mut LockScreen| l.submit());
    let (icon, label) = match hidden {
        true => ("view-reveal-symbolic", trs("Show Text")),
        false => ("view-conceal-symbolic", trs("Hide Text")),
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
                .on_key(key)
                .poll(poll);
            let screen = app.overlay(spec, LockScreen::new(cmds.clone()));
            a11y::name(&screen, ptrs("search-result", "Lock Screen"));
            let own = screen.clone();
            screen.update(move |l: &mut LockScreen, _| l.own = Some(own));
            screen
        };
        let screens: Vec<_> = (0..MONITORS).map(screen).collect();
        let on = vec![None; screens.len()];
        let state = Arc::new(Mutex::new(State {
            on,
            ..Default::default()
        }));
        let (all, session, shared) = (screens.clone(), cmds.clone(), state.clone());
        guard::watch(move || {
            let (screens, state) = (all.clone(), shared.clone());
            all[0].update(move |_: &mut LockScreen, _| {
                if can_draw(&state, &screens) {
                    guard::alive(Thread::Surfaces);
                } else {
                    // Showing it again tries once more.
                    cover(&state, &screens);
                }
            });
            session.send(Cmd::Alive);
        });
        Self {
            app: app.handle(),
            screens,
            cmds: cmds.clone(),
            state,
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
                if let Some(key) = l.set(s) {
                    tx.focus_when_shown(key, false);
                }
                if turned {
                    tx.animated();
                    if !l.view().prompt {
                        // Or whatever is left of the page would take the next key.
                        tx.blur();
                    }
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

/// False while the session is locked and no monitor can show it, as when the graphics card is gone.
/// The lock screen is blank then and takes no keys.
fn can_draw(state: &Mutex<State>, screens: &[OverlayHandle<LockScreen>]) -> bool {
    let state = lock(state);
    let wanted = state.on.iter().zip(screens).filter(|(on, _)| on.is_some());
    let failed = wanted.map(|(_, screen)| screen.availability() == Availability::Unavailable);
    !state.locked || !all_failed(failed)
}

fn all_failed(mut screens: impl Iterator<Item = bool>) -> bool {
    screens
        .next()
        .is_some_and(|first| first && screens.all(|failed| failed))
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
    fn a_lock_screen_that_shows_nowhere_has_failed() {
        let failed = |screens: &[bool]| all_failed(screens.iter().copied());
        assert!(failed(&[true]) && failed(&[true, true]));
        assert!(!failed(&[true, false]) && !failed(&[false, true]));
        // Without a monitor there is nothing to show it on.
        assert!(!failed(&[]));
    }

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
