//! Keyboard input sources, input methods and when the on-screen keyboard shows, on the session
//! thread. The rules are the GTK shell's ([`input_source_policy`], [`tuna_osk`]); here they meet
//! the settings, IBus and the compositor.
//!
//! Nothing in here borrows the core. What the compositor is to do waits in an outbox until
//! [`Input::follow`] is called, which every change asks for.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gio::prelude::*;
use tuna_ibus::ibus_properties::Token;
use tuna_osk::layout::hints;
use tuna_osk::model::Presence;
use tuna_osk::rules::{
    A11Y_APPLICATIONS_SCHEMA, PASSWORD_HINTS, SHOW_KEYBOARD, gesture_allowed, keyboard_enabled,
};
use tuna_osk::xkb::XkbNames;
use tuna_shell_control::gsettings::settings;
use tuna_shell_control::{MODE_LOCK_SCREEN, MODE_POPUP, OskGesturePhase, OskInput};
use tuna_shell_host::control::{ControlClient, Handled};

use crate::core::has;
use crate::engine_menu::EngineRows;
use crate::ibus::{Candidates, Ibus};
use crate::input_source_policy::{
    self as policy, Activation, Holder, Manager, NO_MODS_TIMEOUT, POPUP_DELAY, PanelEntry, Source,
};
use crate::session::Session;
use crate::suggestions::{self, Completion};

/// The layout viewer that "Show Keyboard Layout" opens.
const VIEWER: &str = "org.gnome.Tecla.desktop";
/// `zwp_text_input_v3`'s purpose of a password field.
const PASSWORD: u32 = 8;
/// How long after the switcher has the keyboard its modifiers are known.
const MODIFIERS_KNOWN: Duration = Duration::from_millis(30);

/// What the surfaces draw of all this.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputState {
    /// In the order of the settings. There is nothing to choose from below two.
    pub sources: Vec<PanelEntry>,
    pub switcher: Option<Switcher>,
    pub candidates: Option<Candidates>,
    /// What the input method in use offers.
    pub engine: EngineRows,
    pub keyboard: Board,
}

impl InputState {
    /// The short name of the source in use, or how it writes now, where there is something to
    /// choose.
    pub fn current(&self) -> Option<&str> {
        if self.sources.len() < 2 && self.engine.is_empty() {
            return None;
        }
        let current = self.sources.iter().find(|s| s.current);
        let short = current.map(|s| s.short.as_str());
        self.engine.mode().or(short)
    }
}

/// Super+Space, while it is up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Switcher {
    /// The name and short name of each source, the one last used first.
    pub items: Vec<(String, String)>,
    pub chosen: usize,
    /// It has the keyboard before it is seen, so that a quick press shows nothing.
    pub shown: bool,
    /// Another one each time it comes up.
    pub number: u32,
}

/// What the on-screen keyboard follows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Board {
    pub visible: bool,
    /// The user wants one, or touches the screen: also where this one doesn't come.
    pub wanted: bool,
    /// How far a finger has pulled it up from the edge of the screen.
    pub pulled: Option<f64>,
    /// The layout in use, such as `de` or `us+dvorak`.
    pub group: String,
    /// The purpose and hints of the text field, and how often they were said.
    pub field: (u32, u32, u32),
    /// Whether the next letter is a capital, and how often that was said.
    pub shift: (u32, Option<bool>),
    /// The words over the keys, where there can be any.
    pub words: Option<Vec<String>>,
}

/// What the surfaces ask for.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Uses a source, by its place in the settings.
    Choose(usize),
    ShowLayout,
    /// The switcher has the keyboard.
    Focused(u32),
    /// The modifiers held while it has.
    Held(u32),
    Step(bool),
    Pick,
    Cancel,
    Type(Vec<Typed>),
    HideKeyboard,
    /// A field of a question here was pressed.
    ShowKeyboard,
    /// Picks a candidate, by its place on the page, with a button of the mouse and the modifiers.
    Candidate(u32, u32, u32),
    /// Picks a row of the input method.
    Property(Token),
    /// To the page before, or after.
    Page(bool),
    /// To the candidate before, or after.
    Cursor(bool),
}

impl Request {
    /// What the lock screen's bar and keyboard ask for.
    pub fn may_while_locked(&self) -> bool {
        matches!(self, Self::Choose(_) | Self::Type(_) | Self::HideKeyboard)
    }
}

/// Something typed on the on-screen keyboard. It may be part of a password: it prints as redacted.
#[derive(Clone, PartialEq)]
pub struct Typed(pub OskInput);

impl fmt::Debug for Typed {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Typed(..)")
    }
}

/// The switcher's state.
struct Choosing {
    /// Places in the settings, the one last used first.
    items: Vec<usize>,
    chosen: usize,
    shown: bool,
    /// The modifier that ends it when it is let go.
    mask: u32,
    focused: bool,
    held: u32,
    number: u32,
}

#[derive(Default)]
struct Timer(RefCell<Option<glib::SourceId>>);

impl Timer {
    fn stop(&self) {
        if let Some(id) = self.0.borrow_mut().take() {
            id.remove();
        }
    }
}

/// A named function, for a closure here would be a new type each time round.
fn tick(presence: &mut Presence, now: u64) {
    presence.tick(now);
}

pub struct Input {
    own: Weak<Input>,
    changed: Box<dyn Fn()>,
    manager: RefCell<Manager>,
    names: XkbNames,
    settings: Option<gio::Settings>,
    accessibility: Option<gio::Settings>,
    ibus: Option<Rc<Ibus>>,
    /// The engines IBus was last asked about.
    asked: RefCell<Option<Vec<String>>>,
    /// The connection to the compositor that knows the source in use.
    connection: Cell<Option<u64>>,
    layout: Cell<Option<u32>>,
    typed: RefCell<Vec<OskInput>>,
    choosing: RefCell<Option<Choosing>>,
    /// How many switchers there were.
    number: Cell<u32>,
    delay: Timer,
    no_modifier: Timer,
    known: Timer,
    locked: Cell<bool>,
    /// The text field with the keyboard asks for a password, whoever's it is.
    password: Cell<bool>,
    /// A password is asked for, so there are no input methods.
    private: Cell<bool>,
    /// The sources with the input methods among them, while there are none.
    aside: RefCell<Option<Manager>>,
    presence: RefCell<Presence>,
    /// The question with something to type that is on the screen, by its number.
    asking: Cell<Option<u64>>,
    enabled: Cell<bool>,
    touch: Cell<bool>,
    pulled: Cell<Option<f64>>,
    field: Cell<(u32, u32, u32)>,
    shift: Cell<(u32, Option<bool>)>,
    completion: Completion,
    since: Instant,
    due: Timer,
}

impl Input {
    /// `changed` is to call [`Self::follow`] soon, and not at once.
    pub fn start(changed: impl Fn() + 'static) -> Rc<Self> {
        let mut presence = Presence::new();
        presence.set_enabled(false, 0);
        let input = Rc::new_cyclic(|own: &Weak<Self>| {
            let (engines, popup) = (own.clone(), own.clone());
            Self {
                own: own.clone(),
                changed: Box::new(changed),
                manager: RefCell::default(),
                names: XkbNames::system(),
                settings: settings(policy::SCHEMA),
                accessibility: settings(A11Y_APPLICATIONS_SCHEMA).filter(|s| has(s, SHOW_KEYBOARD)),
                ibus: Ibus::start(
                    move |found| {
                        if let Some(input) = engines.upgrade() {
                            input.engines_changed(found);
                        }
                    },
                    move || {
                        if let Some(input) = popup.upgrade() {
                            (input.changed)();
                        }
                    },
                ),
                asked: RefCell::default(),
                connection: Cell::default(),
                layout: Cell::default(),
                typed: RefCell::default(),
                choosing: RefCell::default(),
                number: Cell::new(0),
                delay: Timer::default(),
                no_modifier: Timer::default(),
                known: Timer::default(),
                locked: Cell::default(),
                password: Cell::default(),
                private: Cell::default(),
                aside: RefCell::default(),
                presence: RefCell::new(presence),
                asking: Cell::default(),
                enabled: Cell::default(),
                touch: Cell::default(),
                pulled: Cell::default(),
                field: Cell::default(),
                shift: Cell::default(),
                completion: Completion::default(),
                since: Instant::now(),
                due: Timer::default(),
            }
        });
        if let Some(s) = &input.accessibility {
            let own = input.own.clone();
            s.connect_changed(Some(SHOW_KEYBOARD), move |_, _| {
                if let Some(input) = own.upgrade() {
                    input.enable();
                }
            });
        }
        input.enable();
        input
    }

    /// Runs `f` after a while, in place of what `timer` was to run.
    fn after(&self, timer: fn(&Self) -> &Timer, wait: Duration, f: fn(&Self)) {
        timer(self).stop();
        let own = self.own.clone();
        let id = glib::timeout_add_local_once(wait, move || {
            if let Some(input) = own.upgrade() {
                timer(&input).0.take();
                f(&input);
            }
        });
        *timer(self).0.borrow_mut() = Some(id);
    }

    // Sources.

    /// The compositor has the settings for the keyboard, new or for the first time.
    pub fn sync(&self) {
        let Some(s) = &self.settings else { return };
        let per_window = has(s, "per-window") && s.boolean("per-window");
        self.manager.borrow_mut().set_per_window(per_window);
        let changed = self.follow_sources();
        let ids = policy::ibus_ids(&policy::source_list(s, "sources"));
        if !changed && ids.is_empty() {
            // The last IBus source went without having been usable.
            self.drive_engine();
        }
        if self.asked.borrow().as_ref() != Some(&ids) {
            self.asked.replace(Some(ids.clone()));
            if let Some(ibus) = &self.ibus {
                ibus.find_engines([ids, vec![suggestions::ENGINE.into()]].concat());
            }
        }
        (self.changed)();
    }

    /// True when there are other sources to choose from than before.
    fn follow_sources(&self) -> bool {
        let Some(s) = &self.settings else {
            return false;
        };
        let saved: Vec<Source> = policy::source_list(s, "mru-sources")
            .into_iter()
            .map(|(kind, id)| Source { kind, id })
            .collect();
        let mut list = policy::source_list(s, "sources");
        let swapped = self.set_aside(&list);
        if self.aside.borrow().is_some() {
            list.retain(|(kind, _)| kind != "ibus");
        }
        let activation = {
            let mut manager = self.manager.borrow_mut();
            // The one from before is in use again, which is news to the others.
            let again = manager.current().filter(|_| swapped);
            let changed = manager.update(&list, &saved);
            changed.or_else(|| again.map(|index| manager.activate(index, false)))
        };
        let Some(activation) = activation else {
            return false;
        };
        self.end();
        self.apply(activation);
        true
    }

    /// While a password is asked for only the keyboard layouts are left, as with GNOME's
    /// `_ibusSetContentType`: an input method would keep and show what is typed. Afterwards
    /// everything is as it was. True when that changed.
    fn set_aside(&self, list: &[(String, String)]) -> bool {
        let wanted = self.private.get() && !policy::ibus_ids(list).is_empty();
        let mut aside = self.aside.borrow_mut();
        match (wanted, aside.is_some()) {
            (true, false) => {
                let mut manager = self.manager.borrow_mut();
                let before = std::mem::take(&mut *manager);
                *manager = without_methods(&before, list);
                *aside = Some(before);
                if let Some(ibus) = &self.ibus {
                    ibus.set_engine(policy::XKB_ENGINE);
                    ibus.hide();
                }
            }
            (false, true) => {
                self.manager.replace(aside.take().unwrap_or_default());
            }
            _ => return false,
        }
        true
    }

    /// Whether a password is asked for.
    fn ask_privately(&self, session: &Session) {
        let prompt = session.prompt.as_ref();
        let asks = prompt.is_some_and(|p| p.fields.iter().any(|f| f.kind.is_secret()));
        let private = session.locked || asks || self.password.get();
        if self.private.replace(private) != private {
            self.follow_sources();
        }
    }

    fn engines_changed(&self, mut engines: Option<policy::Engines>) {
        let ready = engines.is_some();
        // A daemon that came back has its own engine set.
        self.completion.replaced();
        // It is no source, unless the user made it one.
        let words = match &mut engines {
            Some(all) if self.is_source(suggestions::ENGINE) => {
                all.get(suggestions::ENGINE).cloned().flatten()
            }
            Some(all) => all.remove(suggestions::ENGINE).flatten(),
            None => None,
        };
        self.completion.known.set(words.is_some());
        if let Some(manager) = &mut *self.aside.borrow_mut() {
            manager.set_engines(engines);
            // A daemon that came back has its own engine set.
            if let Some(ibus) = self.ibus.as_ref().filter(|_| ready) {
                ibus.set_engine(policy::XKB_ENGINE);
            }
            return;
        }
        self.manager.borrow_mut().set_engines(engines);
        // A daemon that came back has its own engine set, also when that changes no source.
        if !self.follow_sources() && ready {
            self.drive_engine();
        }
        (self.changed)();
    }

    fn drive_engine(&self) {
        let Some(ibus) = &self.ibus else { return };
        let engine = self.manager.borrow_mut().engine_request();
        if let Some(engine) = engine {
            self.completion.replaced();
            ibus.set_engine(&engine);
        }
    }

    fn send_current(&self) {
        let layout = self.manager.borrow().current_layout();
        self.layout.set(layout.and_then(|i| u32::try_from(i).ok()));
    }

    fn apply(&self, activation: Activation) {
        self.send_current();
        self.drive_engine();
        if activation.interactive {
            self.save();
        }
        (self.changed)();
    }

    /// Remembers which sources were used last.
    fn save(&self) {
        if self.aside.borrow().is_some() {
            return;
        }
        let Some(s) = self.settings.as_ref().filter(|s| has(s, "mru-sources")) else {
            return;
        };
        let manager = self.manager.borrow();
        if !manager.complete() {
            return;
        }
        let used = manager.mru().iter();
        let list: Vec<_> = used.map(|s| (s.kind.clone(), s.id.clone())).collect();
        drop(manager);
        if policy::source_list(s, "mru-sources") != list {
            let _ = s.set_value("mru-sources", &list.to_variant());
        }
    }

    fn choose(&self, index: usize) {
        if index < self.manager.borrow().sources().len() {
            let activation = self.manager.borrow_mut().activate(index, true);
            self.apply(activation);
        }
    }

    // The switcher.

    /// The key for the next source, or the one before, was pressed with these modifiers.
    pub fn switch(&self, backward: bool, mods: u32, mode: u32) {
        if self.choosing.borrow().is_some() {
            return self.step(backward);
        }
        if self.manager.borrow().mru().len() < 2 {
            return;
        }
        if mode & (MODE_POPUP | MODE_LOCK_SCREEN) != 0 {
            let locked = mode & MODE_LOCK_SCREEN != 0;
            let activation = self.manager.borrow_mut().next_by_position(locked);
            activation.into_iter().for_each(|a| self.apply(a));
            return;
        }
        let items: Vec<usize> = {
            let manager = self.manager.borrow();
            let used = manager.mru().iter();
            used.filter_map(|s| manager.index_of(s)).collect()
        };
        let mask = policy::primary_modifier(mods);
        let number = self.number.get().wrapping_add(1);
        self.number.set(number);
        *self.choosing.borrow_mut() = Some(Choosing {
            chosen: policy::initial_selection(items.len(), backward),
            items,
            shown: false,
            mask,
            focused: false,
            held: 0,
            number,
        });
        self.after(|i| &i.delay, POPUP_DELAY, Self::show);
        if mask == 0 {
            self.after(|i| &i.no_modifier, NO_MODS_TIMEOUT, Self::pick);
        }
        (self.changed)();
    }

    fn show(&self) {
        if let Some(c) = &mut *self.choosing.borrow_mut() {
            c.shown = true;
        }
        (self.changed)();
    }

    fn step(&self, backward: bool) {
        let mask = match &mut *self.choosing.borrow_mut() {
            Some(c) if !c.items.is_empty() => {
                let len = c.items.len();
                c.chosen = (c.chosen + if backward { len - 1 } else { 1 }) % len;
                c.shown = true;
                c.mask
            }
            _ => return,
        };
        if mask == 0 {
            self.after(|i| &i.no_modifier, NO_MODS_TIMEOUT, Self::pick);
        }
        (self.changed)();
    }

    /// Picks when the modifier has been let go, which may have been before the switcher had the
    /// keyboard.
    fn check(&self) {
        let released = self
            .choosing
            .borrow()
            .as_ref()
            .is_some_and(|c| c.focused && policy::released(c.mask, c.held));
        if released {
            self.pick();
        }
    }

    fn pick(&self) {
        let chosen = self.choosing.borrow().as_ref().map(|c| c.items[c.chosen]);
        self.end();
        chosen.into_iter().for_each(|index| self.choose(index));
    }

    fn end(&self) {
        for timer in [&self.delay, &self.no_modifier, &self.known] {
            timer.stop();
        }
        if self.choosing.borrow_mut().take().is_some() {
            (self.changed)();
        }
    }

    // The on-screen keyboard.

    fn now(&self) -> u64 {
        u64::try_from(self.since.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Reads whether there is to be a keyboard at all.
    fn enable(&self) {
        let wanted = self
            .accessibility
            .as_ref()
            .is_some_and(|s| s.boolean(SHOW_KEYBOARD));
        self.enabled.set(keyboard_enabled(wanted, self.touch.get()));
        self.presence(|p, now| p.set_enabled(self.enabled.get() && !self.locked.get(), now));
    }

    /// Lets something happen to the keyboard, and waits for what is to happen later.
    fn presence(&self, f: impl FnOnce(&mut Presence, u64)) {
        let now = self.now();
        let deadline = {
            let mut presence = self.presence.borrow_mut();
            f(&mut presence, now);
            presence.deadline()
        };
        match deadline {
            Some(at) => {
                let wait = Duration::from_millis(at.saturating_sub(now));
                self.after(|i| &i.due, wait, |i| i.presence(tick));
            }
            None => self.due.stop(),
        }
        (self.changed)();
    }

    /// Brings the keyboard for a question here. Its fields say nothing to the compositor, for Rune
    /// has no text input in a password's, so this stands in for what an app's field would say.
    fn follow_question(&self, session: &Session) {
        let prompt = session.prompt.as_ref().filter(|_| !session.locked);
        let asking = prompt.filter(|p| p.types()).map(|p| p.id);
        if self.asking.replace(asking) == asking {
            return;
        }
        match asking {
            Some(_) => self.open_for_question(),
            None => self.presence(|p, now| p.focus(false, false, 0, now)),
        }
    }

    /// At once, for the question makes room for it: later it would move under the finger.
    fn open_for_question(&self) {
        self.presence(|p, now| {
            // An app that has just lost its field no longer has it hidden.
            p.focus(true, false, 0, now);
            p.open_now(now);
        });
    }

    fn pull(&self, phase: OskGesturePhase) {
        let (enabled, locked) = (self.enabled.get(), self.locked.get());
        let visible = self.presence.borrow().visible();
        match phase {
            OskGesturePhase::Progress { distance } => {
                if gesture_allowed(enabled, locked, visible) {
                    self.pulled.set(Some(distance));
                }
            }
            OskGesturePhase::Activate => {
                self.pulled.set(None);
                if enabled && !locked {
                    self.presence(Presence::open_now);
                }
            }
            OskGesturePhase::Cancel => self.pulled.set(None),
        }
        (self.changed)();
    }

    // Word suggestions.

    fn is_source(&self, engine: &str) -> bool {
        let asked = self.asked.borrow();
        asked.iter().flatten().any(|id| id == engine)
    }

    /// Where the on-screen keyboard would type.
    fn place(&self) -> suggestions::Place {
        let (purpose, hints, _) = self.field.get();
        suggestions::Place {
            visible: self.presence.borrow().visible(),
            secret: self.locked.get() || self.private.get() || self.password.get(),
            purpose,
            hints,
        }
    }

    /// Has words suggested where that may be, with a plain layout in use.
    fn complete(&self) {
        let layout = self.manager.borrow().current_engine().is_none();
        let on = layout && self.place().allows();
        self.completion.follow(on, self.ibus.as_deref());
    }

    // The core.

    /// Takes what the compositor says about input.
    pub fn handle(&self, message: Handled) {
        match message {
            Handled::InputSourceChanged(index) => {
                let index = usize::try_from(index).ok();
                if index.is_some_and(|i| self.manager.borrow_mut().adopt(i)) {
                    self.drive_engine();
                    self.save();
                    (self.changed)();
                }
            }
            Handled::OnScreenKeyboard {
                focus,
                show,
                touch_auto,
            } => {
                if self.touch.replace(touch_auto) != touch_auto {
                    self.enable();
                }
                self.password
                    .set(focus.is_some_and(|f| f.purpose == PASSWORD));
                if let Some(field) = focus {
                    let count = self.field.get().2.wrapping_add(1);
                    self.field.set((field.purpose, field.hints, count));
                }
                if !self.place().allows() {
                    self.completion.follow(false, self.ibus.as_deref());
                }
                // The app a question is over loses its field, which says nothing of the question's.
                if self.asking.get().is_none() {
                    let hints = focus.map_or(0, |f| f.hints);
                    self.presence(|p, now| p.focus(focus.is_some(), show, hints, now));
                }
            }
            Handled::HideInputPanel => {
                if self.asking.get().is_none() {
                    self.presence(Presence::panel_off);
                }
            }
            Handled::OskAutoShift(shift) => {
                self.shift.set((self.shift.get().0.wrapping_add(1), shift));
                (self.changed)();
            }
            Handled::OskGesture(phase) => self.pull(phase),
            _ => {}
        }
    }

    /// Does what a surface asks for.
    pub fn ask(&self, request: Request) {
        match request {
            Request::Choose(index) => self.choose(index),
            Request::ShowLayout => show_layout(),
            Request::Focused(mods) => {
                if let Some(c) = &mut *self.choosing.borrow_mut() {
                    c.focused = true;
                    c.held = mods;
                }
                self.after(|i| &i.known, MODIFIERS_KNOWN, Self::check);
            }
            Request::Held(mods) => {
                let mask = match &mut *self.choosing.borrow_mut() {
                    Some(c) => {
                        c.held = mods;
                        c.mask
                    }
                    None => return,
                };
                if mask == 0 {
                    self.after(|i| &i.no_modifier, NO_MODS_TIMEOUT, Self::pick);
                }
                // What came first may be from before it had the keyboard.
                if self.known.0.borrow().is_none() {
                    self.check();
                }
            }
            Request::Step(backward) => self.step(backward),
            Request::Pick => self.pick(),
            Request::Cancel => self.end(),
            Request::Type(keys) => {
                let locked = self.locked.get();
                let keys = keys.into_iter().map(|k| k.0);
                let keys = keys.filter(|k| !locked || lets_go(k));
                self.typed.borrow_mut().extend(keys);
            }
            Request::HideKeyboard => self.presence(Presence::hide_key),
            Request::ShowKeyboard => {
                if self.asking.get().is_some() {
                    self.open_for_question();
                }
            }
            Request::Candidate(index, button, mods) => {
                self.emit("CandidateClicked", Some((index, button, mods).to_variant()));
            }
            Request::Property(token) => self.ibus.iter().for_each(|i| i.pick(&token)),
            Request::Page(back) => self.emit(if back { "PageUp" } else { "PageDown" }, None),
            Request::Cursor(back) => self.emit(if back { "CursorUp" } else { "CursorDown" }, None),
        }
    }

    fn emit(&self, signal: &str, args: Option<glib::Variant>) {
        let ibus = self.ibus.iter().filter(|_| !self.private.get());
        ibus.for_each(|i| i.emit(signal, args.clone()));
    }

    fn lock(&self, locked: bool) {
        if self.locked.replace(locked) == locked {
            return;
        }
        if locked {
            self.end();
            self.pulled.set(None);
            self.typed.borrow_mut().retain(lets_go);
        }
        self.enable();
        self.ibus.iter().for_each(|i| i.lock(locked));
    }

    /// Follows the session, tells the compositor what waited for it, and says what there is to
    /// draw.
    pub fn follow(&self, session: &Session, control: Option<&mut ControlClient>) -> InputState {
        self.lock(session.locked);
        self.ask_privately(session);
        self.follow_question(session);
        let window = session.windows.iter().find(|w| w.focused);
        let holder = match session.overview {
            true => Some(Holder::Overview),
            false => window.map(|w| Holder::Window(w.id)),
        };
        let activation = self.manager.borrow_mut().focus(holder);
        activation.into_iter().for_each(|a| self.apply(a));
        self.complete();
        if let Some(control) = control {
            let now = Some(control.connection_generation());
            let before = self.connection.replace(now);
            if before.is_some() && before != now {
                self.send_current();
            }
            if let Some(index) = self.layout.take() {
                report(control.set_input_source(index).map(drop));
            }
            let waits = self.completion.holds(self.ibus.as_deref());
            let typed = if waits { Vec::new() } else { self.typed.take() };
            for key in typed {
                report(control.osk_input(key).map(drop));
            }
        }
        self.state()
    }

    fn state(&self) -> InputState {
        let manager = self.manager.borrow();
        let engines: &HashMap<_, _> = manager.engines();
        let current = manager.current();
        let sources = policy::panel_model(manager.sources(), &self.names, engines, current).entries;
        let switcher = self.choosing.borrow().as_ref().map(|c| Switcher {
            items: c
                .items
                .iter()
                .filter_map(|i| sources.get(*i))
                .map(|s| (s.name.clone(), s.short.clone()))
                .collect(),
            chosen: c.chosen,
            shown: c.shown,
            number: c.number,
        });
        let ibus = self.ibus.as_ref().filter(|_| !self.private.get());
        let candidates = ibus.and_then(|i| i.candidates());
        let suggests = self.completion.is_on() || manager.current_engine().is_some();
        let words = (suggests && self.place().allows()).then(|| {
            let page = candidates.as_ref().and_then(|c| c.page.as_ref());
            page.map(|p| p.candidates.clone()).unwrap_or_default()
        });
        InputState {
            sources,
            switcher,
            engine: ibus.map(|i| i.rows()).unwrap_or_default(),
            candidates,
            keyboard: Board {
                visible: self.presence.borrow().visible(),
                wanted: self.enabled.get(),
                pulled: self.pulled.get(),
                group: manager.current_xkb_id(),
                field: match self.asking.get() {
                    Some(_) => (
                        PASSWORD,
                        PASSWORD_HINTS | hints::NO_EMOJI,
                        self.field.get().2,
                    ),
                    None => self.field.get(),
                },
                shift: self.shift.get(),
                words,
            },
        }
    }
}

/// The layouts among the sources, with the one last used in use.
fn without_methods(before: &Manager, list: &[(String, String)]) -> Manager {
    let layouts = list.iter().filter(|(kind, _)| kind != "ibus").cloned();
    let layouts: Vec<_> = layouts.collect();
    let mut manager = Manager::default();
    manager.update(&layouts, before.mru());
    manager
}

/// Ends something, which it may do at any time: a key held on goes on for the lock screen.
fn lets_go(key: &OskInput) -> bool {
    matches!(
        key,
        OskInput::Delete { enabled: false } | OskInput::Keyval { pressed: false, .. }
    )
}

fn report(sent: Result<(), tuna_shell_host::control::ControlError>) {
    if let Err(e) = sent
        && !crate::core::would_block(&e)
    {
        eprintln!("runa-tuna: keyboard input: {e}");
    }
}

/// Opens GNOME's viewer of keyboard layouts, where it is installed.
fn show_layout() {
    let app = gio::AppInfo::all()
        .into_iter()
        .find(|app| app.id().as_deref() == Some(VIEWER));
    if let Some(app) = app {
        let context = tuna_shell_host::apps::application_launch_context();
        if let Err(e) = app.launch(&[], Some(&context)) {
            eprintln!("runa-tuna: the keyboard layout: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(sources: &[(&str, &str)]) -> Vec<String> {
        let own = |(kind, id): &(&str, &str)| (kind.to_string(), id.to_string());
        let list: Vec<_> = sources.iter().map(own).collect();
        let mut before = Manager::default();
        before.update(&list, &[]);
        let manager = without_methods(&before, &list);
        assert!(!manager.sources().iter().any(Source::is_ibus));
        manager.sources().iter().map(|s| s.id.clone()).collect()
    }

    fn asks(id: u64) -> Session {
        let prompt = crate::session::Prompt {
            id,
            fields: vec![Default::default()],
            ..Default::default()
        };
        Session {
            prompt: Some(prompt),
            ..Default::default()
        }
    }

    /// As when a real keyboard is away and the setting is on.
    fn keyboard() -> Rc<Input> {
        let input = Input::start(|| ());
        input.enabled.set(true);
        input.presence.borrow_mut().set_enabled(true, 0);
        input
    }

    /// Whether the keyboard is there once all that was to happen has.
    fn comes(input: &Input) -> bool {
        input.presence(|p, now| _ = p.tick(now + 1000));
        input.presence.borrow().visible()
    }

    /// What the compositor says of the field with the keyboard.
    fn field(there: bool) -> Handled {
        let focus = there.then_some(tuna_shell_control::TextFieldFocus {
            purpose: 0,
            hints: 0,
        });
        Handled::OnScreenKeyboard {
            focus,
            show: there,
            touch_auto: true,
        }
    }

    #[test]
    fn a_question_brings_the_keyboard_and_takes_it_along() {
        // Only one test at a time may use GLib's main context: driving the keyboard arms
        // timers on it, and two such tests starting together panic acquiring it.
        let _one = crate::test_dispatch_guard();
        let input = keyboard();
        assert!(!comes(&input));
        let board = input.follow(&asks(1), None).keyboard;
        assert!(board.visible, "they come together");
        assert_eq!(board.field.0, PASSWORD);
        assert!(comes(&input));
        // The app under the question loses its field.
        input.handle(field(false));
        input.handle(Handled::HideInputPanel);
        assert!(comes(&input));
        // Put away it stays away, until the field is pressed or something else is asked.
        input.ask(Request::HideKeyboard);
        input.follow(&asks(1), None);
        assert!(!comes(&input));
        input.ask(Request::ShowKeyboard);
        assert!(comes(&input));
        input.ask(Request::HideKeyboard);
        input.follow(&asks(2), None);
        assert!(comes(&input));
        input.follow(&Session::default(), None);
        assert!(!comes(&input));
        input.ask(Request::ShowKeyboard);
        assert!(!comes(&input), "there is no question");
    }

    #[test]
    fn an_apps_keyboard_stays_for_a_question() {
        // Only one test at a time may use GLib's main context: driving the keyboard arms
        // timers on it, and two such tests starting together panic acquiring it.
        let _one = crate::test_dispatch_guard();
        let input = keyboard();
        input.handle(field(true));
        assert!(comes(&input));
        // The app loses its field before or after the question is there.
        input.handle(field(false));
        input.follow(&asks(1), None);
        assert!(comes(&input));
    }

    #[test]
    fn no_keyboard_comes_where_nothing_is_typed_or_wanted() {
        // Only one test at a time may use GLib's main context: driving the keyboard arms
        // timers on it, and two such tests starting together panic acquiring it.
        let _one = crate::test_dispatch_guard();
        let input = keyboard();
        let mut nothing = asks(1);
        nothing.prompt.as_mut().unwrap().fields[0].fixed = true;
        input.follow(&nothing, None);
        assert!(!comes(&input));
        // The lock screen has one of its own.
        let locked = Session {
            locked: true,
            ..asks(2)
        };
        input.follow(&locked, None);
        assert!(!comes(&input));
        let input = Input::start(|| ());
        input.follow(&asks(1), None);
        assert!(!comes(&input), "a real keyboard is in use");
    }

    #[test]
    fn a_password_leaves_only_the_layouts() {
        let all = [("xkb", "de"), ("ibus", "libpinyin"), ("xkb", "us")];
        assert_eq!(ids(&all), ["de", "us"]);
        assert_eq!(ids(&[("ibus", "libpinyin")]), ["us"]);
    }
}
