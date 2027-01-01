//! The share confirmation, the link offer and the warning of ADR 0020. The GTK shell's
//! [`share_service`](crate::share_service) serves them and decides when they show; this draws them
//! and judges what presses the confirming button.
//!
//! That button has nothing for assistive technology to press: only a pointer, a finger or a key
//! does. The press has to begin after the delay, and Rune doesn't tell when an event happened, only
//! that it came. So the button stays shut for longer: once the delay has passed, the compositor is
//! asked for an answer [`ROUNDS`] times, each time after the last ([`Judge`]). Whatever it had sent
//! before has then been handled, however long this thread stood still.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use adw::shell;
use rune::*;
use tuna_shell_host::share_prompt::{CANCEL, CONFIRM_DELAY, ConfirmDelay, DialogContent, Line};

use crate::direction;
use crate::session::{Cmd, Cmds, Same, Session};
use crate::share_service::{self, CLOSE, OnAnswer, Prompter};

/// The card's width as in the GTK shell, without its padding.
const WIDTH: f32 = 432.0;
/// Kept free around the card, both sides together.
const MARGIN: f32 = 48.0;

/// How often the compositor has to answer. Everything it sent before the first answer has been read
/// by then, is taken from its queue by the second, and is done by the third.
const ROUNDS: u32 = 3;
/// Added to the delay: a tap on a touchpad is only told of once the finger is up again.
const TAP: Duration = Duration::from_millis(250);

/// A dialog, an offer or a warning.
#[derive(Debug, PartialEq)]
pub struct Card {
    id: u64,
    content: DialogContent,
    /// It asks for a confirmation, for which the delay counts.
    asks: bool,
}

impl Card {
    fn dismiss(&self) -> &'static str {
        if self.asks { CANCEL } else { CLOSE }
    }
}

// On the session's thread.

/// What is on the screen, for [`share_service`].
#[derive(Clone, Default)]
pub struct Board(Rc<Inner>);

#[derive(Default)]
struct Inner {
    last: Cell<u64>,
    open: RefCell<Option<Open>>,
    copied: RefCell<Option<Same<String>>>,
    fonts: RefCell<String>,
    /// The width and the height of the smallest monitor.
    room: Cell<Option<(f32, f32)>>,
    changed: RefCell<Option<Box<dyn Fn()>>>,
}

struct Open {
    card: Arc<Card>,
    on_answer: OnAnswer,
    on_shown: Option<Box<dyn FnOnce()>>,
}

struct Prepared {
    board: Board,
    card: Arc<Card>,
    on_answer: OnAnswer,
    on_shown: Cell<Option<Box<dyn FnOnce()>>>,
}

impl Board {
    /// Serves the prompter. `changed` is called when there is something else to draw.
    pub fn start(&self, changed: impl Fn() + 'static) -> Rc<Prompter> {
        self.0.changed.replace(Some(Box::new(changed)));
        share_service::start(Box::new(self.clone()))
    }

    /// The monitors' sizes and the fonts that the cards are for.
    pub fn follow(&self, monitors: impl IntoIterator<Item = (f32, f32)>, fonts: &str) {
        self.0.room.set(smallest(monitors));
        if *self.0.fonts.borrow() != fonts {
            self.0.fonts.replace(fonts.to_owned());
        }
    }

    pub fn card(&self) -> Option<Arc<Card>> {
        self.0.open.borrow().as_ref().map(|o| o.card.clone())
    }

    /// The link last copied, another one each time.
    pub fn copied(&self) -> Option<Same<String>> {
        self.0.copied.borrow().clone()
    }

    /// A button of the card `id`. One that is gone answers nothing.
    pub fn answer(&self, id: u64, yes: bool) {
        let open = self.0.open.borrow();
        let on_answer = open.as_ref().filter(|o| o.card.id == id);
        let on_answer = on_answer.map(|o| o.on_answer.clone());
        drop(open);
        if let Some(on_answer) = on_answer {
            on_answer(yes);
        }
    }

    /// The card `id` is on the screen.
    pub fn shown(&self, id: u64) {
        let on_shown = match self.0.open.borrow_mut().as_mut() {
            Some(open) if open.card.id == id => open.on_shown.take(),
            _ => None,
        };
        // It may close the card.
        if let Some(on_shown) = on_shown {
            on_shown();
        }
    }

    fn changed(&self) {
        if let Some(changed) = &*self.0.changed.borrow() {
            changed();
        }
    }

    fn prepare(
        &self,
        content: &DialogContent,
        asks: bool,
        on_answer: OnAnswer,
    ) -> Option<Box<dyn share_service::Dialog>> {
        let id = self.0.last.get() + 1;
        self.0.last.set(id);
        let content = content.clone();
        let card = Arc::new(Card { id, content, asks });
        fits(size(&card, &self.0.fonts.borrow())?, self.0.room.get()?).then(|| {
            Box::new(Prepared {
                board: self.clone(),
                card,
                on_answer,
                on_shown: Cell::default(),
            }) as Box<dyn share_service::Dialog>
        })
    }
}

impl share_service::Surface for Board {
    fn prepare(
        &self,
        content: &DialogContent,
        on_answer: OnAnswer,
    ) -> Option<Box<dyn share_service::Dialog>> {
        self.prepare(content, true, on_answer)
    }

    fn prepare_notice(
        &self,
        content: &DialogContent,
        on_answer: OnAnswer,
    ) -> Option<Box<dyn share_service::Dialog>> {
        self.prepare(content, false, on_answer)
    }

    fn copy(&self, text: &str) {
        self.0.copied.replace(Some(Same::new(text.to_owned())));
        self.changed();
    }
}

impl share_service::Dialog for Prepared {
    fn present(&self) {
        self.board.0.open.replace(Some(Open {
            card: self.card.clone(),
            on_answer: self.on_answer.clone(),
            on_shown: self.on_shown.take(),
        }));
        self.board.changed();
    }

    fn on_shown(&self, shown: Box<dyn FnOnce()>) {
        self.on_shown.set(Some(shown));
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        let ours = |o: &mut Open| o.card.id == self.card.id;
        let gone = self.board.0.open.borrow_mut().take_if(ours);
        if gone.is_some() {
            self.board.changed();
        }
    }
}

/// The least width and the least height, as the card can come up on any monitor.
fn smallest(monitors: impl IntoIterator<Item = (f32, f32)>) -> Option<(f32, f32)> {
    let least = |a: (f32, f32), b: (f32, f32)| (a.0.min(b.0), a.1.min(b.1));
    monitors.into_iter().reduce(least)
}

/// Whether a card of this size is shown in full: nothing may be cut off or scroll out of view.
fn fits(card: (f32, f32), room: (f32, f32)) -> bool {
    card.0 <= room.0 - MARGIN && card.1 <= room.1 - MARGIN
}

/// How big the card is when nothing is in its way.
fn size(card: &Arc<Card>, fonts: &str) -> Option<(f32, f32)> {
    let look = |card: &Arc<Card>, _: &mut Cx<Arc<Card>>| col().items_center().child(plain(card));
    let mut rt = Runtime::new(
        card.clone(),
        look,
        (10_000.0, 100_000.0),
        Env::new(true, 1.0),
    );
    if !fonts.is_empty() {
        rt.set_font_families(fonts, adw::FONTS.1);
    }
    rt.frame(0.0);
    let ([_, _, width, height], _) = rt.presented("dialog")?;
    Some((width, height))
}

// On the drawing thread.

/// The press that is down on the confirming button.
#[derive(Clone, Copy, PartialEq)]
struct Press {
    /// The key it is, if it is one.
    key: Option<PhysicalKeyCode>,
    /// It came after the button had opened.
    counts: bool,
}

/// Whether presses on the confirming button count.
#[derive(Default)]
struct Judge {
    delay: ConfirmDelay,
    /// Since when the card has been on the screen with the keyboard, as `delay` has it.
    since: Option<Instant>,
    /// Tells the answers to an earlier stay on the screen apart.
    stay: u64,
    asked: bool,
    answers: u32,
    press: Option<Press>,
}

impl Judge {
    /// The card is on the screen with the keyboard, or isn't.
    fn there(&mut self, there: bool, now: Instant) {
        if there != self.since.is_some() {
            self.again(there, now);
        }
    }

    /// The delay begins again.
    fn again(&mut self, there: bool, now: Instant) {
        self.delay.set_shown_with_focus(false, now);
        self.delay.set_shown_with_focus(there, now);
        *self = Self {
            delay: std::mem::take(&mut self.delay),
            since: there.then_some(now),
            stay: self.stay + 1,
            ..Self::default()
        };
    }

    /// How long until the compositor is to be asked, if it is.
    fn due(&self, now: Instant) -> Option<Duration> {
        let since = self.since.filter(|_| !self.asked && !self.open())?;
        let passed = now.checked_sub(TAP).is_some_and(|t| self.delay.accepts(t));
        Some(match passed {
            true => Duration::ZERO,
            false => (since + CONFIRM_DELAY + TAP).saturating_duration_since(now),
        })
    }

    /// The compositor is asked now. What it answers belongs to this stay.
    fn ask(&mut self) -> u64 {
        self.asked = true;
        self.stay
    }

    fn answered(&mut self, stay: u64) {
        if stay == self.stay && self.asked {
            self.asked = false;
            self.answers += 1;
        }
    }

    fn open(&self) -> bool {
        self.answers >= ROUNDS
    }

    /// A press, or the repeat of a key, which doesn't move when it began.
    fn begin(&mut self, key: Option<PhysicalKeyCode>, repeat: bool) {
        let counts = self.open() && !repeat;
        self.press.get_or_insert(Press { key, counts });
    }

    /// Whether the end of the press confirms.
    fn end(&mut self, on_button: bool) -> bool {
        self.press.take().is_some_and(|p| p.counts) && on_button && self.open()
    }
}

/// What the surface draws.
pub struct ShareUi {
    cmds: Cmds,
    pub shown: bool,
    card: Option<Arc<Card>>,
    /// The card is to be there. One that goes is drawn until it is gone.
    wanted: bool,
    screen: (f32, f32),
    own: Option<OverlayHandle<Self>>,
    /// Its frame with the card is on the screen.
    drawn: bool,
    focused: bool,
    judge: Judge,
    /// The card, as it is laid out.
    size: Option<(f32, f32)>,
    monitors: fn() -> Vec<(f32, f32)>,
}

fn monitors() -> Vec<(f32, f32)> {
    let size = |d: &Display| {
        let [_, _, width, height] = d.native_bounds();
        (width as f32, height as f32)
    };
    displays().iter().map(size).collect()
}

impl ShareUi {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            cmds,
            shown: false,
            card: None,
            wanted: false,
            screen: Default::default(),
            own: None,
            drawn: false,
            focused: false,
            judge: Judge::default(),
            size: None,
            monitors,
        }
    }

    pub fn own(&mut self, own: OverlayHandle<Self>) {
        self.own = Some(own);
    }

    /// Another card, or another size of its surface.
    pub fn set(&mut self, s: &Session, tx: &mut Tx) {
        self.screen = s.screen;
        let id = |card: &Option<Arc<Card>>| card.as_ref().map(|c| c.id);
        let wanted = std::mem::replace(&mut self.wanted, s.share.is_some());
        if !self.wanted {
            // Nothing on it counts any more.
            self.drawn = false;
            return self.follow(tx);
        }
        if wanted && id(&s.share) == id(&self.card) {
            return;
        }
        self.card = s.share.clone();
        self.drawn = false;
        self.judge.again(false, Instant::now());
        tx.focus_when_shown("cancel", true);
        self.watch();
    }

    /// Hears of the first frame with the card.
    fn watch(&self) {
        let (Some(own), Some(card)) = (&self.own, &self.card) else {
            return;
        };
        // Its first frame has nothing in it.
        let (id, shown) = (card.id, self.shown);
        own.after_presented(move |ui, outcome, tx| {
            if ui.card.as_ref().is_none_or(|c| c.id != id) {
                return;
            }
            match outcome.is_presented() && shown {
                true => ui.appeared(tx),
                false => ui.watch(),
            }
        });
    }

    fn appeared(&mut self, tx: &mut Tx) {
        self.drawn = true;
        if let Some(card) = &self.card {
            self.cmds.send(Cmd::ShareShown(card.id));
        }
        self.follow(tx);
    }

    pub fn focus(&mut self, on: bool, tx: &mut Tx) {
        self.focused = on;
        self.follow(tx);
    }

    fn follow(&mut self, tx: &mut Tx) {
        let there = self.shown && self.drawn && self.focused;
        self.judge.there(there, Instant::now());
        self.ask(tx);
    }

    /// The monitors or the place of the card are others.
    pub fn moved(&mut self, tx: &mut Tx) {
        let there = self.shown && self.drawn && self.focused;
        self.judge.again(there, Instant::now());
        self.ask(tx);
    }

    /// Asks the compositor when it is time, which it answers once it has drawn another frame.
    fn ask(&mut self, tx: &mut Tx) {
        if self.card.as_ref().is_none_or(|c| !c.asks) {
            return;
        }
        let Some(left) = self.judge.due(Instant::now()) else {
            return;
        };
        if !left.is_zero() {
            return tx.wake_after(left);
        }
        let stay = self.judge.ask();
        if let Some(own) = &self.own {
            own.after_presented(move |ui, outcome, tx| ui.heard(stay, outcome.is_presented(), tx));
        }
    }

    fn heard(&mut self, stay: u64, presented: bool, tx: &mut Tx) {
        if presented {
            self.judge.answered(stay);
        } else if stay == self.judge.stay {
            // Its surface went.
            return self.moved(tx);
        }
        self.ask(tx);
    }

    fn answer(&self, yes: bool) {
        if let Some(card) = &self.card {
            self.cmds.send(Cmd::ShareAnswer(card.id, yes));
        }
    }

    /// The end of a press. It confirms if it counts and the card is still whole: a monitor may
    /// have become smaller.
    fn end(&mut self, on_button: bool) {
        let whole = self.size.zip(smallest((self.monitors)()));
        let whole = whole.is_some_and(|(card, room)| fits(card, room));
        if self.judge.end(on_button) && whole {
            self.answer(true);
        }
    }

    fn drag(&mut self, drag: &Drag) {
        let on = (0.0..drag.w).contains(&drag.x) && (0.0..drag.h).contains(&drag.y);
        match drag.phase {
            Phase::Down => self.judge.begin(None, false),
            Phase::Move => {}
            Phase::Up => self.end(on && !drag.cancelled()),
        }
    }

    /// A key while the confirming button is focused. True if it is one that presses it.
    fn key(&mut self, input: &PhysicalInput) -> bool {
        match input {
            PhysicalInput::Key {
                key,
                pressed: true,
                repeat,
                ..
            } if presses(*key) => self.judge.begin(Some(*key), *repeat),
            PhysicalInput::Key {
                key,
                pressed: false,
                ..
            } if presses(*key) => {
                let same = self.judge.press.is_some_and(|p| p.key == Some(*key));
                self.end(same);
            }
            PhysicalInput::FocusLost => {
                self.judge.press = None;
                return false;
            }
            _ => return false,
        }
        true
    }
}

fn presses(key: PhysicalKeyCode) -> bool {
    use PhysicalKeyCode::*;
    matches!(key, Enter | NumpadEnter | Space)
}

/// Once the delay has passed.
pub fn poll(ui: &mut ShareUi, _: f64, tx: &mut Tx) -> bool {
    ui.ask(tx);
    false
}

/// The card with buttons that do nothing yet.
fn plain(card: &Card) -> El {
    card_of(card, |cancel, confirm| (cancel, confirm))
}

fn card_of(card: &Card, hook: impl FnOnce(El, El) -> (El, El)) -> El {
    let content = &card.content;
    // A name breaks anywhere rather than be cut off, and is shown as it is.
    let words = |content: &str, style| {
        let words = text(content.to_owned()).font(style).color(shell::tint(1.0));
        words.w_full().wrap_anywhere()
    };
    let line = |line: &Line| match line {
        Line::Text(text) => words(text, shell::body()),
        Line::Field(name, value) => col()
            .w_full()
            .child(words(name, shell::small(400.0)).opacity(0.7))
            .child(words(value, shell::body())),
    };
    let lines = col().w_full().mt(18.0).gap(6.0);
    let button = |key, label: &str| shell::modal_button(key, label).focus_ring_always();
    let (cancel, confirm) = hook(
        button("cancel", card.dismiss()),
        button("confirm", content.confirm),
    );
    let confirm = (!content.confirm.is_empty()).then_some(confirm);
    direction::read(shell::modal_card(content.title, WIDTH))
        .pt(24.0)
        .child(words(content.title, shell::large(800.0)))
        .child(lines.children(content.lines.iter().map(line)))
        .child(shell::modal_buttons(
            [Some(cancel), confirm].into_iter().flatten(),
        ))
}

pub fn view(ui: &ShareUi, cx: &mut Cx<ShareUi>) -> El {
    shell::focus_ring(cx);
    let Some(card) = ui.card.as_ref().filter(|_| ui.shown) else {
        return el();
    };
    let (w, h) = ui.screen;
    let asks = card.asks;
    let card = card_of(card, |cancel, confirm| {
        let cancel = cancel.on_press(|ui: &mut ShareUi| ui.answer(false));
        let confirm = match asks {
            false => confirm.on_press(|ui: &mut ShareUi| ui.answer(true)),
            true => confirm
                .on_drag(|ui: &mut ShareUi, drag, _| ui.drag(drag))
                .touch_drags_at_once()
                .on_physical_input(|ui: &mut ShareUi, input, _| ui.key(input)),
        };
        (cancel, confirm)
    });
    let card = card
        .modal(false, |ui: &mut ShareUi| ui.answer(false))
        .on_layout_tx(|ui: &mut ShareUi, [_, _, width, height], tx| {
            ui.size = Some((width, height));
            ui.moved(tx);
        });
    crate::dialogs::over((w, h), shell::modal_shade(w, h), card)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::share_service::tests::{content, notices, times_out_by_itself, wait_until};
    use crate::share_service::{Surface as _, values};
    use crate::tests::Surface;
    use tuna_shell_host::share_prompt::Request;

    const LONG_AGO: Duration = Duration::from_secs(3);
    const NO: [Cmd; 1] = [Cmd::ShareAnswer(1, false)];
    const YES: [Cmd; 1] = [Cmd::ShareAnswer(1, true)];

    fn at(ms: u64) -> Instant {
        thread_local!(static START: Instant = Instant::now());
        START.with(|s| *s) + Duration::from_millis(ms)
    }

    /// It has been on the screen for long, and the compositor was asked and has answered.
    fn opened() -> Judge {
        let mut judge = Judge::default();
        judge.there(true, at(0));
        for _ in 0..ROUNDS {
            assert_eq!(judge.due(at(2000)), Some(Duration::ZERO));
            let stay = judge.ask();
            assert_eq!(judge.due(at(2000)), None, "one question at a time");
            judge.answered(stay);
        }
        assert!(judge.open());
        judge
    }

    fn typed(judge: &mut Judge, repeat: bool) -> bool {
        judge.begin(Some(PhysicalKeyCode::Enter), repeat);
        judge.end(true)
    }

    #[test]
    fn the_compositor_is_asked_once_the_delay_has_passed() {
        let mut judge = Judge::default();
        assert_eq!(judge.due(at(5000)), None, "it isn't on the screen");
        judge.there(true, at(0));
        let left = judge.due(at(1000)).unwrap();
        assert_eq!(left, TAP, "a tap that began before is told of later");
        assert_eq!(judge.due(at(1250)), Some(Duration::ZERO));
        let stay = judge.ask();
        assert!(!typed(&mut judge, false), "it has not answered");
        judge.answered(stay);
        judge.answered(stay);
        assert_eq!(judge.answers, 1, "each question has one answer");
        assert!(typed(&mut opened(), false));
    }

    #[test]
    fn a_press_counts_only_if_it_began_when_the_button_was_open() {
        let mut judge = Judge::default();
        judge.there(true, at(0));
        judge.begin(None, false);
        for _ in 0..ROUNDS {
            let stay = judge.ask();
            judge.answered(stay);
        }
        judge.begin(None, false);
        assert!(!judge.end(true), "it began before, though it came again");
        assert!(!judge.end(true), "nothing is pressed");
        assert!(!typed(&mut judge, true), "held since before");
        judge.begin(None, false);
        assert!(!judge.end(false), "let go elsewhere");
        judge.begin(None, false);
        assert!(judge.end(true));
    }

    #[test]
    fn whatever_breaks_the_stay_starts_the_delay_again() {
        for lost in [true, false] {
            let mut judge = opened();
            judge.begin(None, false);
            match lost {
                true => {
                    judge.there(false, at(2000));
                    judge.there(true, at(2000));
                }
                false => judge.again(true, at(2000)),
            }
            assert!(!judge.end(true), "the press goes with it");
            assert!(!typed(&mut judge, false));
            assert!(!judge.due(at(3200)).unwrap().is_zero());
            // An answer that was on its way belongs to the stay before.
            let old = opened();
            judge.ask();
            judge.answered(old.stay);
            assert_eq!(judge.answers, 0);
        }
        let mut judge = opened();
        judge.there(true, at(2000));
        assert!(judge.open(), "it only says so again");
    }

    /// What the compositor sends.
    #[derive(Clone, Copy)]
    enum Sent {
        Press,
        Answer(u64),
    }

    /// Rune's way from the socket to the handlers, with any thread reading the socket at any time:
    /// input and answers have queues of their own, and input waits for the next frame, whose commit
    /// the compositor answers.
    #[derive(Default)]
    struct Way {
        judge: Judge,
        socket: VecDeque<Sent>,
        input: VecDeque<Sent>,
        answers: VecDeque<u64>,
        waiting: VecDeque<Sent>,
        wants_answer: Option<u64>,
        /// How many answers there had been when the press was handled.
        pressed: Option<u32>,
    }

    impl Way {
        fn read(&mut self) {
            for sent in self.socket.drain(..) {
                match sent {
                    Sent::Press => self.input.push_back(sent),
                    Sent::Answer(stay) => self.answers.push_back(stay),
                }
            }
        }

        fn ask(&mut self) {
            if self.judge.due(at(2000)) == Some(Duration::ZERO) {
                self.wants_answer = Some(self.judge.ask());
            }
        }

        /// One turn. `read` is before which step the socket is read, if at all, and `first` whether
        /// answers go first.
        fn turn(&mut self, read: usize, first: bool) {
            for step in 0..4 {
                if step == read {
                    self.read();
                }
                match (step, first) {
                    (0, true) | (1, false) => {
                        for stay in std::mem::take(&mut self.answers) {
                            self.judge.answered(stay);
                        }
                        self.ask();
                    }
                    (0, false) | (1, true) => self.waiting.append(&mut self.input),
                    (2, _) => {
                        for _ in self.waiting.drain(..) {
                            self.pressed = Some(self.judge.answers);
                            self.judge.begin(None, false);
                        }
                        let answer = self.wants_answer.take();
                        self.socket.extend(answer.map(Sent::Answer));
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn what_waited_while_the_thread_stood_still_does_not_count() {
        const TURNS: u32 = 5;
        const WAYS: usize = 10;
        let mut latest = 0;
        for order in 0..WAYS.pow(TURNS) {
            let mut way = Way::default();
            way.judge.there(true, at(0));
            // It was pressed before the delay was over, and nothing has looked since.
            way.socket.push_back(Sent::Press);
            for turn in 0..TURNS {
                let how = order / WAYS.pow(turn) % WAYS;
                way.turn(how / 2, how.is_multiple_of(2));
            }
            latest = latest.max(way.pressed.unwrap_or(0));
            assert!(!way.judge.end(true), "order {order}");
        }
        // One answer less would not do.
        assert_eq!(latest, ROUNDS - 1);
        // One that comes later does count, whenever it is looked at.
        let mut way = Way {
            judge: opened(),
            ..Way::default()
        };
        way.socket.push_back(Sent::Press);
        for _ in 0..3 {
            way.turn(3, true);
        }
        assert!(way.judge.end(true));
    }

    thread_local!(static ROOM: Cell<(f32, f32)> = const { Cell::new((1280.0, 800.0)) });

    fn surface(content: DialogContent, asks: bool) -> Surface<ShareUi> {
        let session = Session {
            screen: (1280.0, 800.0),
            share: Some(Arc::new(Card {
                id: 1,
                content,
                asks,
            })),
            ..Session::default()
        };
        let make = |_, cmds| ShareUi {
            shown: true,
            monitors: || vec![(3000.0, 2000.0), ROOM.get()],
            ..ShareUi::new(cmds)
        };
        let mut surface = Surface::new(make, view, session.screen, Session::default());
        surface.runtime.update(move |ui, tx| ui.set(&session, tx));
        surface.settle();
        surface.runtime.update(|ui, tx| {
            ui.focus(true, tx);
            ui.appeared(tx);
        });
        surface.settle();
        assert_eq!(surface.commands(), [Cmd::ShareShown(1)]);
        surface
    }

    /// As if it had been there for a while, with the compositor's answers.
    fn wait(surface: &mut Surface<ShareUi>) {
        surface.runtime.update(|ui, tx| {
            let there = ui.judge.since.is_some();
            ui.judge.again(there, Instant::now() - LONG_AGO);
            ui.ask(tx);
            for _ in 0..ROUNDS {
                ui.heard(ui.judge.stay, true, tx);
            }
        });
        surface.settle();
    }

    fn key(surface: &mut Surface<ShareUi>, key: PhysicalKeyCode, pressed: bool, repeat: bool) {
        let logical = match key {
            PhysicalKeyCode::Space => Key::Text(" ".into()),
            _ => Key::Enter,
        };
        let input = PhysicalInput::Key {
            key,
            mods: Mods::default(),
            pressed,
            repeat,
            text: None,
            consumed_mods: Mods::default(),
        };
        let event = KeyEvent {
            key: logical,
            mods: Mods::default(),
        };
        surface.runtime.physical_key_input(input, event, None);
        surface.settle();
    }

    fn tap(surface: &mut Surface<ShareUi>, pressed: PhysicalKeyCode) -> Vec<Cmd> {
        key(surface, pressed, true, false);
        key(surface, pressed, false, false);
        surface.commands()
    }

    fn focus(surface: &mut Surface<ShareUi>, key: &'static str) {
        surface.runtime.update(move |_, tx| tx.focus(key, true));
        surface.settle();
    }

    /// The middle of the confirming button.
    fn button(surface: &Surface<ShareUi>) -> (f32, f32) {
        let [x, y, w, h] = surface.drawn("confirm").unwrap();
        (x + w / 2.0, y + h / 2.0)
    }

    const NOTHING: [Cmd; 0] = [];

    #[test]
    fn cancel_has_the_focus_and_is_enter_and_escape() {
        let mut share = surface(content(), true);
        wait(&mut share);
        assert_eq!(share.runtime.presented_focus_key(), Some("cancel"));
        assert_eq!(tap(&mut share, PhysicalKeyCode::Enter), NO);
        assert_eq!(share.press(Key::Escape), NO);
        assert_eq!(share.click("cancel"), NO);
        focus(&mut share, "confirm");
        assert_eq!(share.press(Key::Escape), NO);
    }

    #[test]
    fn a_key_confirms_only_on_the_button_after_the_delay() {
        use PhysicalKeyCode::*;
        let mut share = surface(content(), true);
        focus(&mut share, "confirm");
        assert_eq!(tap(&mut share, Enter), NOTHING, "within the delay");
        key(&mut share, Enter, true, false);
        wait(&mut share);
        key(&mut share, Enter, true, true);
        key(&mut share, Enter, false, false);
        assert_eq!(share.commands(), NOTHING, "held since before");
        for pressed in [Enter, NumpadEnter, Space] {
            assert_eq!(tap(&mut share, pressed), YES, "{pressed:?}");
        }
        assert_eq!(tap(&mut share, KeyA), NOTHING);
        // Another key's release ends no press.
        key(&mut share, Space, true, false);
        key(&mut share, Enter, false, false);
        key(&mut share, Space, false, false);
        assert_eq!(share.commands(), NOTHING);
        // The focus leaves the button under the key, and comes back.
        key(&mut share, Space, true, false);
        focus(&mut share, "cancel");
        focus(&mut share, "confirm");
        key(&mut share, Space, true, true);
        key(&mut share, Space, false, false);
        assert_eq!(share.commands(), NOTHING);
        assert_eq!(tap(&mut share, Space), YES);
    }

    #[test]
    fn a_pointer_confirms_only_on_the_button_after_the_delay() {
        let mut share = surface(content(), true);
        assert_eq!(share.click("confirm"), NOTHING, "within the delay");
        let (x, y) = button(&share);
        share.runtime.pointer_down(x, y);
        share.settle();
        wait(&mut share);
        share.runtime.pointer_up(x, y);
        share.settle();
        assert_eq!(share.commands(), NOTHING, "it began before");
        assert_eq!(share.click("confirm"), YES);
        for (from, to) in [(y, y - 100.0), (y - 100.0, y)] {
            share.runtime.pointer_down(x, from);
            share.runtime.pointer_move(x, to);
            share.runtime.pointer_up(x, to);
            share.settle();
            assert_eq!(
                share.commands(),
                NOTHING,
                "only half of it is on the button"
            );
        }
        share.runtime.pointer_down(x, y);
        share.settle();
        share.runtime.cancel_pointer();
        share.settle();
        assert_eq!(share.commands(), NOTHING, "taken away");
        share.runtime.secondary_down(x, y);
        share.runtime.secondary_up(x, y);
        share.settle();
        assert_eq!(share.commands(), NOTHING, "another button");
        assert_eq!(share.click("confirm"), YES);
    }

    #[test]
    fn a_finger_confirms_as_a_pointer_does() {
        use TouchPhase::*;
        let mut share = surface(content(), true);
        let (x, y) = button(&share);
        let touch = |share: &mut Surface<ShareUi>, last, time| {
            share.runtime.touch(1, Started, x, y, time);
            share.settle();
            share.runtime.touch(1, last, x, y, time + 0.05);
            share.settle();
            share.commands()
        };
        assert_eq!(touch(&mut share, Ended, 1.0), NOTHING);
        wait(&mut share);
        assert_eq!(touch(&mut share, Ended, 5.0), YES);
        assert_eq!(touch(&mut share, Cancelled, 9.0), NOTHING);
    }

    #[test]
    fn losing_the_focus_the_screen_or_the_place_starts_the_delay_again() {
        let mut share = surface(content(), true);
        type Change = fn(&mut ShareUi, &mut Tx);
        let changes: [(&str, Change); 5] = [
            ("the focus goes and comes", |ui, tx| {
                ui.focus(false, tx);
                ui.focus(true, tx);
            }),
            ("the monitors change", ShareUi::moved),
            ("its surface goes", |ui, tx| {
                ui.heard(ui.judge.stay, false, tx)
            }),
            ("another card", |ui, tx| {
                let mut session = Session {
                    screen: ui.screen,
                    ..Session::default()
                };
                ui.set(&session, tx);
                assert!(ui.judge.since.is_none(), "nothing is asked");
                let content = content();
                session.share = Some(Arc::new(Card {
                    id: 1,
                    content,
                    asks: true,
                }));
                ui.set(&session, tx);
                assert!(ui.judge.since.is_none(), "it isn't drawn yet");
                ui.appeared(tx);
            }),
            ("it is hidden", |ui, tx| {
                ui.shown = false;
                ui.focus(true, tx);
                assert!(ui.judge.since.is_none());
                ui.shown = true;
                ui.focus(true, tx);
            }),
        ];
        for (what, change) in changes {
            wait(&mut share);
            assert_eq!(share.click("confirm"), YES, "before {what}");
            share.runtime.update(change);
            share.settle();
            share.commands();
            assert_eq!(share.click("confirm"), NOTHING, "{what}");
        }
        // So does the card's place, which a bigger text moves.
        wait(&mut share);
        shell::set_look(shell::Look {
            text_scale: 1.5,
            ..Default::default()
        });
        share.runtime.update(|_, _| {});
        share.settle();
        assert_eq!(share.click("confirm"), NOTHING);
        shell::set_look(Default::default());
    }

    #[test]
    fn nothing_confirms_on_a_monitor_that_became_too_small() {
        let mut share = surface(content(), true);
        wait(&mut share);
        let (width, height) = share.runtime.state.size.expect("its size is known");
        focus(&mut share, "confirm");
        for (room, answer) in [
            ((width + MARGIN, height + MARGIN), &YES[..]),
            ((width + MARGIN, height + MARGIN - 1.0), &[]),
            ((width + MARGIN - 1.0, height + MARGIN), &[]),
        ] {
            ROOM.set(room);
            assert_eq!(share.click("confirm"), answer, "{room:?}");
            assert_eq!(tap(&mut share, PhysicalKeyCode::Enter), answer);
        }
        ROOM.set((1280.0, 800.0));
        assert_eq!(share.click("confirm"), YES);
    }

    #[test]
    fn assistive_technology_finds_the_button_and_nothing_to_press_on_it() {
        use rune::a11y::Action;
        let mut share = surface(content(), true);
        wait(&mut share);
        let read = share.read();
        assert!(read.contains("Cancel") && read.contains("Share"));
        assert_eq!(
            share.runtime.find_all_by_role("button", "Share").len(),
            1,
            "it is there to be read"
        );
        for action in [Action::Click, Action::Focus, Action::Click] {
            share.runtime.accessibility_action("confirm", action, None);
            share.settle();
            assert_eq!(share.commands(), NOTHING, "{action:?}");
        }
        // It may cancel.
        assert!(
            share
                .runtime
                .accessibility_action("cancel", Action::Click, None)
        );
        share.settle();
        assert_eq!(share.commands(), NO);
    }

    fn request(fields: &[(&str, String)]) -> DialogContent {
        let dict = glib::VariantDict::new(None);
        for (key, value) in fields {
            dict.insert(key, value.as_str());
        }
        dict.insert("can-share-on", true);
        let params = glib::Variant::tuple_from_iter([dict.end()]);
        Request::parse(&values(&params).unwrap()).unwrap().content()
    }

    /// A change of a share, with names and ids of so many words and letters.
    fn change(words: usize, letters: usize) -> DialogContent {
        let long = "Quarterly ".repeat(words).trim_end().to_owned();
        let id = |letter: &str| letter.repeat(letters);
        request(&[
            ("operation", "change".into()),
            ("recipient-kind", "group".into()),
            ("file-name", long.clone()),
            ("path", long.clone()),
            ("drive", long.clone()),
            ("recipient-name", long.clone()),
            ("recipient-id", id("w")),
            ("creator-name", long),
            ("creator-id", id("c")),
            ("host", "cloud.example".into()),
            ("access", "view".into()),
            ("new-access", "edit".into()),
        ])
    }

    /// The text of every line, and that all of it is inside the card.
    fn whole(content: &DialogContent, asks: bool) {
        let card = Card {
            id: 1,
            content: content.clone(),
            asks,
        };
        let look = |card: &Card, _: &mut Cx<Card>| col().items_center().child(plain(card));
        let mut rt = Runtime::new(card, look, (4000.0, 4000.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let all = rt.elements();
        let ([left, top, width, height], _) = rt.presented("dialog").unwrap();
        let mut shown = Vec::new();
        for e in all.iter().filter(|e| e.text.is_some()) {
            let [x, y, w, h] = e.rect;
            assert!(w > 0.0 && h > 0.0, "{e:?}");
            assert!(!e.text_cut, "{e:?}");
            assert!(x >= left && y >= top, "{e:?}");
            assert!(x + w <= left + width && y + h <= top + height, "{e:?}");
            shown.extend(e.text.clone());
            // Its lines have room for all of it.
            let style = e.text_style.as_ref().unwrap();
            let words = (e.text.clone().unwrap(), style.size, style.weight);
            let line = |s: &(String, f32, f32), _: &mut Cx<_>| {
                let words = text(s.0.clone()).font(TextStyle::new(s.1, s.2));
                col().items_start().child(words.nowrap().key("line"))
            };
            let mut one = Runtime::new(words, line, (1e6, 1e3), Env::new(true, 1.0));
            one.frame(0.0);
            let ([_, _, long, high], _) = one.presented("line").unwrap();
            assert!(long <= w * (h / high).round() + 1.0, "{long} {high} {e:?}");
        }
        let has = |text: &str| assert!(shown.iter().any(|t| t == text), "{text} in {shown:?}");
        has(content.title);
        // A warning has only the one button.
        if !content.confirm.is_empty() {
            has(content.confirm);
        }
        has(if asks { CANCEL } else { CLOSE });
        for line in &content.lines {
            match line {
                Line::Text(text) => has(text),
                Line::Field(name, value) => {
                    has(name);
                    has(value);
                }
            }
        }
    }

    #[test]
    fn names_are_shown_in_full_or_nothing_is() {
        // The notices start timers.
        let _one = crate::test_dispatch_guard();
        for scale in [1.0, 1.25, 2.0] {
            shell::set_look(shell::Look {
                text_scale: scale,
                ..Default::default()
            });
            whole(&content(), true);
            whole(&change(20, 100), true);
            whole(&change(1, 2048), true);
            for notice in notices() {
                whole(&notice, false);
            }
        }
        shell::set_look(Default::default());
        let board = Board::default();
        let prepare = |content: &DialogContent| {
            let answer = Rc::new(|_| {});
            let notice = board.prepare_notice(content, answer.clone()).is_some();
            assert_eq!(
                share_service::Surface::prepare(&board, content, answer).is_some(),
                notice
            );
            notice
        };
        assert!(!prepare(&content()), "no monitor is known");
        board.follow([(1920.0, 1080.0), (1366.0, 768.0)], adw::FONTS.0);
        assert!(prepare(&content()));
        assert!(!prepare(&change(1, 2048)), "a very long id");
        let card = Arc::new(Card {
            id: 1,
            content: content(),
            asks: true,
        });
        let (width, height) = size(&card, adw::FONTS.0).unwrap();
        for (less, fit) in [((0.0, 0.0), true), ((1.0, 0.0), false), ((0.0, 1.0), false)] {
            let room = (width + MARGIN - less.0, height + MARGIN - less.1);
            board.follow([(1920.0, 1080.0), room], adw::FONTS.0);
            assert_eq!(prepare(&content()), fit, "{less:?}");
        }
        // What is measured is what is drawn.
        let drawn = surface(content(), true).runtime.state.size.unwrap();
        assert!((drawn.0 - width).abs() < 1.0 && (drawn.1 - height).abs() < 1.0);
    }

    #[test]
    fn the_share_cards_fit_with_large_text() {
        let _one = crate::test_dispatch_guard();
        use crate::tests::large_text::{SCREEN, check_card, grows_checked};
        let [offer, warning] = notices();
        let cards = [
            ("share confirmation", content(), true),
            ("share change", change(3, 40), true),
            ("link offer", offer, false),
            ("share warning", warning, false),
        ];
        for (what, content, asks) in cards {
            let answers: &[&str] = match content.confirm.is_empty() {
                true => &["cancel"],
                false => &["cancel", "confirm"],
            };
            let check = |what: &str, all: &[ElementInfo]| {
                let screen = [0.0, 0.0, SCREEN.0, SCREEN.1];
                check_card(what, all, "dialog", screen, |_| true, answers);
            };
            grows_checked(what, check, || {
                let session = Session {
                    screen: SCREEN,
                    share: Some(Arc::new(Card {
                        id: 1,
                        content: content.clone(),
                        asks,
                    })),
                    ..Session::default()
                };
                let make = |_, cmds| ShareUi {
                    shown: true,
                    ..ShareUi::new(cmds)
                };
                let mut ui = Surface::new(make, view, SCREEN, Session::default());
                ui.runtime.update(move |ui, tx| ui.set(&session, tx));
                ui.settle();
                ui.runtime.elements()
            });
        }
    }

    #[test]
    fn names_are_plain_text() {
        let name = "<b>plan</b> &amp; [x](https://x.example)";
        let mut content = content();
        content.lines.push(Line::Field("File", name.into()));
        whole(&content, true);
    }

    #[test]
    fn the_offer_and_the_warning_have_no_delay() {
        let _one = crate::test_dispatch_guard();
        let [offer, warning] = notices();
        let mut offer = surface(offer, false);
        assert_eq!(offer.runtime.presented_focus_key(), Some("cancel"));
        assert_eq!(offer.click("confirm"), YES);
        assert_eq!(offer.click("cancel"), NO);
        assert_eq!(offer.press(Key::Escape), NO);
        assert!(offer.read().contains(CLOSE) && offer.read().contains("Copy Link"));
        let mut warning = surface(warning, false);
        assert!(warning.drawn("confirm").is_none());
        assert_eq!(warning.press(Key::Enter), NO);
    }

    #[test]
    fn an_answer_is_for_its_own_card() {
        let board = Board::default();
        board.follow([(1280.0, 800.0)], "");
        let told = Rc::new(RefCell::new(Vec::new()));
        let prepare = || {
            let into = told.clone();
            let answer: OnAnswer = Rc::new(move |yes| into.borrow_mut().push(yes));
            share_service::Surface::prepare(&board, &content(), answer).unwrap()
        };
        let first = prepare();
        assert!(board.card().is_none(), "it is only prepared");
        let shown = Rc::new(Cell::new(0));
        first.on_shown(Box::new({
            let shown = shown.clone();
            move || shown.set(shown.get() + 1)
        }));
        first.present();
        let id = board.card().unwrap().id;
        board.shown(id + 1);
        assert_eq!(shown.get(), 0);
        board.shown(id);
        board.shown(id);
        assert_eq!(shown.get(), 1);
        let second = prepare();
        second.present();
        drop(first);
        board.answer(id, true);
        assert!(told.borrow().is_empty(), "it is gone");
        board.answer(board.card().unwrap().id, true);
        assert_eq!(*told.borrow(), [true]);
        drop(second);
        assert!(board.card().is_none());
    }

    #[test]
    fn an_unanswered_dialog_goes_by_itself() {
        let _one = crate::test_dispatch_guard();
        times_out_by_itself();
        wait_until("nothing", || true);
    }
}
