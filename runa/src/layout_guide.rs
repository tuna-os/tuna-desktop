//! The card of the layouts' tours: the one offer of a tour, what to try next, or that the tour is
//! complete. When it comes, what it asks for and what it says is the GTK shell's [`layout_tour`];
//! the windows to practise on are in [`crate::practice`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::shell;
use gio::prelude::*;
use rune::{Cx, El, col, el};
use tuna_shell_control::gsettings::settings;
use tuna_shell_host::model::ShellModel;

use crate::layout_mode::{self, Layout};
use crate::layout_tour::{
    Completion, Desktop, DesktopWindow, Guide, PRACTICE_PREFIX, PRACTICE_TITLES, Reported, Request,
    SKIP_PART, Swipes, card_title, may_offer, part_name, progress, windows_note, words,
};
use crate::popups::Popup;
use crate::practice::{Practice, Sheet};
use crate::session::Cmd;
use crate::shortcuts_overlay::Entry;
use crate::words::tr;

/// Between the card and the edge of the screen.
pub const MARGIN: f32 = 12.0;

/// What is on screen. `note` says which windows the tour uses.
#[derive(Clone, Debug, PartialEq)]
pub enum Card {
    Offer {
        layout: Layout,
        /// The whole tour's part, if it offers one of those.
        part: Option<(usize, usize)>,
        note: &'static str,
    },
    Step {
        layout: Layout,
        /// The whole tour's part, if it is that one.
        part: Option<(usize, usize)>,
        step: String,
        prompt: String,
        note: &'static str,
    },
    /// The last step of a tour is done.
    Done(Completion),
}

impl Card {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Offer { layout, .. } => words(*layout).title,
            Self::Step { layout, part, .. } => card_title(*layout, *part),
            Self::Done(done) => done.title(),
        }
    }

    fn note(&self) -> &'static str {
        match self {
            Self::Offer { note, .. } | Self::Step { note, .. } => note,
            Self::Done(_) => "",
        }
    }

    /// What a screen reader says when it comes after `before`.
    pub fn words(&self, before: Option<&Card>) -> String {
        let (title, note) = (self.title(), self.note());
        match self {
            Self::Done(done) => format!("{title}. {}", done.message()),
            Self::Offer { layout, part, .. } => {
                let part = part.map_or(String::new(), |part| {
                    format!("{}. ", part_name(*layout, part))
                });
                format!("{title}. {part}{} {note}", words(*layout).offer)
            }
            Self::Step { step, prompt, .. } => {
                let said = before.is_some_and(|b| matches!(b, Self::Step { .. }))
                    && before.is_some_and(|b| (b.title(), b.note()) == (title, note));
                match said {
                    true => format!("{step}. {prompt}"),
                    false => format!("{title}. {step}. {prompt}. {note}"),
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    /// Takes this layout's tour, from its start. Windowed's is the whole one.
    Take(Layout),
    /// Doesn't want what is offered.
    Decline,
    /// Ends the one under way.
    Skip,
    /// Offers the whole tour's next part.
    NextPart,
    /// Closes the card of a finished tour.
    Dismiss,
}

/// Sends a workspace or a window to the compositor to focus. Says the command's number.
type Focus = Box<dyn Fn(Request) -> Option<u64>>;

pub struct Tour {
    guide: Guide,
    strip: Option<gio::Settings>,
    /// The first welcome is up, over which nothing is offered.
    welcoming: Cell<bool>,
    practice: Rc<RefCell<Practice>>,
    /// What was heard since the windows were last looked at.
    events: RefCell<Vec<Reported>>,
    results: RefCell<Vec<(u64, bool)>>,
}

impl Tour {
    /// `changed` runs whenever the card may be another one. `None` with settings that are too old.
    pub fn start(
        focus: impl Fn(Request) -> Option<u64> + 'static,
        changed: impl Fn() + 'static,
    ) -> Option<Rc<Self>> {
        let class = std::env::var("XDG_SESSION_CLASS").ok();
        let strip = settings("org.tuna.shell.strip");
        let layout = layout_mode::settings()?;
        Some(Self::with(layout, strip, class, Box::new(focus), changed))
    }

    fn with(
        layout: gio::Settings,
        strip: Option<gio::Settings>,
        class: Option<String>,
        focus: Focus,
        changed: impl Fn() + 'static,
    ) -> Rc<Self> {
        let changed = Rc::new(changed);
        let practice = Rc::new(RefCell::new(Practice::default()));
        let guide = Guide::new(layout.clone());
        let (windows, chosen) = (practice.clone(), layout.clone());
        guide.set_host(move |request| {
            let mosaic = || layout_mode::current(&chosen) == Layout::Mosaic;
            match request {
                Request::Focus(_) | Request::Activate(_) => return focus(request),
                Request::Open => {
                    let mut windows = windows.borrow_mut();
                    PRACTICE_TITLES
                        .iter()
                        .for_each(|t| windows.open((*t).into(), mosaic()));
                }
                Request::OpenAnother => {
                    let mut windows = windows.borrow_mut();
                    let number = windows.all().len() + 1;
                    windows.open(format!("{PRACTICE_PREFIX}{number}"), mosaic());
                }
                Request::Close => windows.borrow_mut().close(),
            }
            None
        });
        let tour = Rc::new(Self {
            guide,
            strip,
            welcoming: Cell::default(),
            practice,
            events: RefCell::default(),
            results: RefCell::default(),
        });
        let (weak, again) = (Rc::downgrade(&tour), changed.clone());
        layout.connect_changed(Some(layout_mode::KEY), move |_, _| {
            if let Some(tour) = weak.upgrade() {
                // One held back stays to be made later.
                let may = may_offer(tour.welcoming.get(), class.as_deref());
                tour.guide.layout_changed(may);
                again();
            }
        });
        // A key is heard of only once it was read.
        layout_mode::current(&layout);
        if let Some(strip) = &tour.strip {
            strip.connect_changed(None, move |_, _| changed());
        }
        tour
    }

    pub fn answer(&self, answer: Answer) {
        match answer {
            Answer::Take(layout) => self.guide.start(layout),
            Answer::Decline => self.guide.decline(),
            Answer::Skip => self.guide.skip(),
            Answer::NextPart => self.guide.next_part(),
            Answer::Dismiss => self.guide.dismiss(),
        }
    }

    /// The user did something, which the tour hears of with the windows as they are then.
    pub fn did(&self, event: impl Into<Reported>) {
        self.events.borrow_mut().push(event.into());
    }

    /// The compositor answered a command.
    pub fn result(&self, id: u64, applied: bool) {
        self.results.borrow_mut().push((id, applied));
    }

    /// Goes on with what happened, in the GTK shell's order. It may ask the compositor for
    /// something.
    pub fn follow(&self, desktop: Option<Desktop>, locked: bool, welcoming: bool) {
        self.welcoming.set(welcoming);
        if let Some(desktop) = desktop {
            self.guide.observe(desktop);
        }
        self.guide.set_locked(locked);
        for event in self.events.take() {
            self.guide.handle(event);
        }
        for (id, applied) in self.results.take() {
            self.guide.command_result(id, applied);
        }
    }

    /// Opens a practice window for the "new window" key; false when that is the focused app's.
    pub fn new_window(&self) -> bool {
        self.guide.new_window()
    }

    pub fn running(&self) -> bool {
        self.guide.tour_layout().is_some()
    }

    /// Whether Mosaic's tour runs, which needs the scrolling layout's "new window" key.
    pub fn needs_window_key(&self) -> bool {
        self.guide.tour_layout() == Some(Layout::Mosaic)
    }

    /// The practice windows that are to be open.
    pub fn windows(&self) -> Vec<Sheet> {
        self.practice.borrow().all().to_vec()
    }

    /// What to show now. `entries` are all the shortcuts, which only a step needs.
    pub fn card(&self, entries: impl FnOnce() -> Vec<Entry>) -> Option<Card> {
        if let Some(layout) = self.guide.offering() {
            let note = windows_note(&self.guide, layout);
            let part = self.guide.offered_part();
            return Some(Card::Offer { layout, part, note });
        }
        let Some(layout) = self.guide.tour_layout() else {
            return self.guide.completion().map(Card::Done);
        };
        let part = self.guide.part();
        let swipes = Swipes::read(self.strip.as_ref());
        Some(Card::Step {
            layout,
            part,
            step: progress(layout, part, self.guide.step()?),
            prompt: self.guide.prompt(&entries(), swipes)?,
            note: windows_note(&self.guide, layout),
        })
    }
}

/// The compositor's workspaces and windows. `apps` is whether the overview shows the app grid.
pub fn desktop(model: &ShellModel, apps: bool) -> Desktop {
    let windows = model.windows().iter().map(|w| DesktopWindow {
        id: w.id,
        workspace: w.workspace,
        focused: w.active,
        everywhere: w.on_all_workspaces,
        title: w.title.clone(),
    });
    Desktop {
        overview: model.is_overview_open(),
        apps,
        active: model.active_workspace(),
        workspaces: model.workspaces().to_vec(),
        windows: windows.collect(),
    }
}

/// Whether the card is on screen. An offer waits while the overview is open, where it would lie
/// over the windows and the app grid's icons (#3885). A step stays, as some are done there.
pub fn shown(card: Option<&Card>, overview: bool) -> bool {
    card.is_some_and(|card| !(overview && matches!(card, Card::Offer { .. })))
}

/// The surface, which the card is in the middle of: how high that is depends on its words.
/// It is odd, as the card is with ordinary text, or the card would begin at half a point.
pub fn size() -> (f32, f32) {
    (
        shell::TOUR_CARD,
        (260.0 * shell::look().text_scale.max(1.0)).ceil() * 2.0 + 41.0,
    )
}

/// A card's buttons, on more rows where large text leaves one too narrow for them.
fn buttons_of(buttons: impl IntoIterator<Item = El>) -> El {
    shell::tour_buttons(buttons).flex_wrap()
}

pub fn view(p: &Popup, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let Some(card) = &p.session.layout_tour else {
        return el();
    };
    let button = |key, label, words, answer| {
        shell::tour_button(key, label, words)
            .on_press(move |p: &mut Popup| p.cmds.send(Cmd::LayoutTour(answer)))
    };
    let skip = tr("Skip");
    let body = shell::tour_card().child(shell::tour_title(card.title()));
    let done = tr("Done");
    let note = shell::tour_note(card.note()).key("windows");
    let body = match card {
        Card::Done(finished) => body
            .child(shell::tour_prompt(&finished.message()))
            .child(buttons_of([button("done", &done, &done, Answer::Dismiss)])),
        Card::Offer { layout, part, .. } => {
            let says = words(*layout);
            let take = button("take", says.take, "Take the tour", Answer::Take(*layout));
            let body = match part {
                Some(part) => body.child(shell::tour_note(&part_name(*layout, *part)).key("step")),
                None => body,
            };
            let body = body.child(shell::tour_prompt(says.offer)).child(note);
            match *part {
                // Three buttons are too wide for one row.
                Some((part, parts)) => {
                    let end = words(Layout::Windowed).skip;
                    let end = button("skip", end, end, Answer::Skip);
                    let next = button("next", SKIP_PART, SKIP_PART, Answer::Decline);
                    let others = [Some(end), (part < parts).then_some(next)];
                    body.child(buttons_of(others.into_iter().flatten()))
                        .child(buttons_of([take]).key("taking"))
                }
                None => body.child(buttons_of([
                    button("skip", says.skip, &skip, Answer::Decline),
                    take,
                ])),
            }
        }
        Card::Step {
            layout,
            part,
            step,
            prompt,
            ..
        } => {
            let buttons = match part {
                Some((part, parts)) => {
                    let end = words(Layout::Windowed).skip;
                    let end = button("skip", end, end, Answer::Skip);
                    let next = button("next", SKIP_PART, SKIP_PART, Answer::NextPart);
                    [Some(end), (part < parts).then_some(next)]
                }
                None => {
                    let says = words(*layout);
                    [Some(button("skip", says.skip, &skip, Answer::Skip)), None]
                }
            };
            body.child(shell::tour_note(step).key("step"))
                .child(shell::tour_prompt(prompt))
                .child(note)
                .child(buttons_of(buttons.into_iter().flatten()))
        }
    };
    let page = crate::direction::read(col()).w_full().h_full();
    // The pointer is the windows' around the card.
    page.justify_center().child(body.hit())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::layout_tour::{DesktopEvent, Event, MosaicEvent};
    use crate::session::Session;
    use crate::shortcuts_overlay::{Sources, entries};
    use crate::test_settings::SettingsFixture;
    use crate::tests::Surface;

    const SCHEMA: &str = include_str!("../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");

    fn card(card: Card) -> Surface<Popup> {
        let session = Session {
            layout_tour: Some(card),
            ..Default::default()
        };
        let make = |session, cmds| Popup {
            session,
            cmds,
            shown: true,
            alt: false,
        };
        Surface::new(make, view, size(), session)
    }

    fn fits(ui: &Surface<Popup>) {
        let all = ui.runtime.elements();
        let card = all.iter().find(|e| e.key.as_deref() == Some("tour"));
        let [x, y, w, h] = card.expect("the card").rect;
        assert_eq!((x, w), (0.0, shell::TOUR_CARD));
        assert!(y >= 0.0 && y + h <= size().1, "{y} and {h}");
        assert!((y + h / 2.0 - size().1 / 2.0).abs() < 1.0, "{y} and {h}");
    }

    #[test]
    fn mosaics_practice_windows_are_too_large_to_fit_many() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(SCHEMA);
        let min_sizes = |layout| {
            let settings = fixture.settings("org.tuna.shell.wm");
            let tour = Tour::with(settings, None, None, Box::new(|_| None), || ());
            let empty = Desktop {
                active: 1,
                workspaces: vec![1],
                ..Desktop::default()
            };
            tour.follow(Some(empty), false, false);
            tour.answer(Answer::Take(layout));
            tour.windows()
                .iter()
                .map(|w| w.min_size)
                .collect::<Vec<_>>()
        };
        assert_eq!(min_sizes(Layout::Scrolling), [(360.0, 294.0); 2]);
        assert_eq!(min_sizes(Layout::Mosaic), [(480.0, 360.0); 2]);
    }

    #[test]
    fn the_offer_is_taken_or_not() {
        for layout in [Layout::Scrolling, Layout::Mosaic] {
            let says = words(layout);
            let mut ui = card(Card::Offer {
                layout,
                part: None,
                note: says.practice_windows,
            });
            fits(&ui);
            for part in [says.title, says.offer, says.practice_windows, says.take] {
                assert!(ui.read().contains(part), "{part}");
            }
            assert_eq!(ui.click("skip"), [Cmd::LayoutTour(Answer::Decline)]);
            assert_eq!(ui.click("take"), [Cmd::LayoutTour(Answer::Take(layout))]);
        }
    }

    #[test]
    fn a_parts_offer_says_which_it_is_and_skips_it_or_ends_the_tour() {
        for (layout, part) in [(Layout::Scrolling, 2), (Layout::Mosaic, 3)] {
            let says = words(layout);
            let offer = Card::Offer {
                layout,
                part: Some((part, 3)),
                note: says.practice_windows,
            };
            let named = format!("Part {part} of 3: {}", layout.label());
            assert!(offer.words(None).contains(&named), "{named}");
            let mut ui = card(offer);
            fits(&ui);
            for text in [named.as_str(), says.offer, "End Tour", says.take] {
                assert!(ui.read().contains(text), "{text}");
            }
            let all = ui.runtime.elements();
            for key in ["skip", "next", "take"] {
                if let Some(button) = all.iter().find(|e| e.key.as_deref() == Some(key)) {
                    let [x, _, w, _] = button.rect;
                    assert!(x >= 0.0 && x + w <= shell::TOUR_CARD, "{key}: {x} and {w}");
                }
            }
            assert_eq!(ui.click("skip"), [Cmd::LayoutTour(Answer::Skip)]);
            assert_eq!(ui.click("take"), [Cmd::LayoutTour(Answer::Take(layout))]);
            match part {
                3 => assert!(ui.runtime.find("next").is_none()),
                _ => assert_eq!(ui.click("next"), [Cmd::LayoutTour(Answer::Decline)]),
            }
        }
    }

    fn step(layout: Layout, part: Option<(usize, usize)>, prompt: &str) -> Card {
        Card::Step {
            layout,
            part,
            step: progress(layout, part, (2, 5)),
            prompt: prompt.into(),
            note: words(layout).own_windows,
        }
    }

    #[test]
    fn a_step_says_what_to_try() {
        let mut ui = card(step(
            Layout::Scrolling,
            None,
            "Put two windows in one column: Super+I or Super+Shift+[; or drag one's title bar to \
             the other's top or bottom edge",
        ));
        fits(&ui);
        let says = words(Layout::Scrolling);
        for part in ["Step 2 of 5", "Super+Shift+[", says.own_windows, says.skip] {
            assert!(ui.read().contains(part), "{part}");
        }
        assert_eq!(ui.click("skip"), [Cmd::LayoutTour(Answer::Skip)]);
        assert!(ui.runtime.find("take").is_none());
        assert!(ui.runtime.find("next").is_none());
    }

    #[test]
    fn a_part_of_the_whole_tour_can_be_skipped_but_not_the_last() {
        let mut ui = card(step(Layout::Windowed, Some((1, 3)), "Show all your apps"));
        fits(&ui);
        for part in ["Tuna Tour", "Part 1 of 3: Desktop, step 2 of 5", "End Tour"] {
            assert!(ui.read().contains(part), "{part}");
        }
        assert_eq!(ui.click("next"), [Cmd::LayoutTour(Answer::NextPart)]);
        assert_eq!(ui.click("skip"), [Cmd::LayoutTour(Answer::Skip)]);
        let last = card(step(Layout::Mosaic, Some((3, 3)), "Close a window"));
        assert!(last.runtime.find("next").is_none());
    }

    #[test]
    fn an_offer_waits_while_the_overview_is_open() {
        let offer = Card::Offer {
            layout: Layout::Scrolling,
            part: None,
            note: "",
        };
        let step = Card::Step {
            layout: Layout::Scrolling,
            part: None,
            step: String::new(),
            prompt: String::new(),
            note: "",
        };
        assert!(shown(Some(&offer), false));
        assert!(!shown(Some(&offer), true));
        assert!(shown(Some(&step), true), "some steps are done there");
        assert!(!shown(None, false));
    }

    /// The first step, and a new note, are said with the tour's name.
    #[test]
    fn a_screen_reader_hears_the_name_of_the_tour_once() {
        let first = step(Layout::Mosaic, None, "Close a window");
        let note = words(Layout::Mosaic).own_windows;
        let named = format!("Mosaic Tour. Step 2 of 5. Close a window. {note}");
        assert_eq!(first.words(None), named);
        assert_eq!(first.words(Some(&first)), "Step 2 of 5. Close a window");
        let offer = Card::Offer {
            layout: Layout::Mosaic,
            part: None,
            note,
        };
        assert_eq!(first.words(Some(&offer)), named);
    }

    fn windows(all: &[(u64, u32, &str)], active: u32) -> Desktop {
        let windows = all.iter().map(|(id, workspace, title)| DesktopWindow {
            id: *id,
            workspace: *workspace,
            focused: false,
            everywhere: false,
            title: (*title).into(),
        });
        Desktop {
            active,
            workspaces: vec![0, 1],
            windows: windows.collect(),
            overview: false,
            apps: false,
        }
    }

    type Asked = Rc<RefCell<Vec<Request>>>;

    /// A tour with `layout` turned on by the user.
    fn turned_on(layout: &str, class: &str, welcoming: bool, locked: bool) -> (Rc<Tour>, Asked) {
        let (tour, asked, _) = turned_on_with(layout, class, welcoming, locked);
        (tour, asked)
    }

    /// [`turned_on`], with the settings to switch the layout again.
    fn turned_on_with(
        layout: &str,
        class: &str,
        welcoming: bool,
        locked: bool,
    ) -> (Rc<Tour>, Asked, gio::Settings) {
        let fixture = SettingsFixture::new(SCHEMA);
        let settings = fixture.settings("org.tuna.shell.wm");
        let asked = Asked::default();
        let focus = {
            let asked = asked.clone();
            Box::new(move |request| {
                asked.borrow_mut().push(request);
                Some(7)
            })
        };
        let tour = Tour::with(settings.clone(), None, Some(class.into()), focus, || ());
        let user = windows(&[(1, 0, "Text Editor")], 0);
        tour.follow(Some(user), locked, welcoming);
        assert_eq!(tour.card(Vec::new), None);
        let on = settings.set_string(layout_mode::KEY, layout);
        on.expect("a setting that can be changed");
        crate::test_settings::dispatch_until(&glib::MainContext::default(), || {
            layout_mode::current(&settings) != Layout::Windowed
        });
        tour.follow(None, locked, welcoming);
        (tour, asked, settings)
    }

    fn says(tour: &Tour) -> String {
        tour.card(Vec::new).expect("a card").words(None)
    }

    #[test]
    fn it_is_offered_to_a_user_who_turns_a_layout_on_and_practises_on_its_own_windows() {
        let _guard = crate::test_dispatch_guard();
        let (tour, asked) = turned_on("scrolling", "user", false, false);
        assert!(matches!(
            tour.card(Vec::new),
            Some(Card::Offer { layout: Layout::Scrolling, part: None, note })
                if note == words(Layout::Scrolling).practice_windows
        ));
        tour.answer(Answer::Take(Layout::Scrolling));
        assert_eq!(asked.take(), [Request::Focus(1)]);
        assert!(says(&tour).contains("Step 1 of 12. Open a window: "));
        // The empty workspace is there, then the windows, then all that was said of them.
        let user = (1, 0, "Text Editor");
        tour.follow(Some(windows(&[user], 1)), false, false);
        let titles: Vec<_> = tour.windows().into_iter().map(|w| w.title).collect();
        assert_eq!(titles, PRACTICE_TITLES);
        let own = [user, (2, 1, titles[0].as_str()), (3, 1, titles[1].as_str())];
        tour.did(Event::WindowOpened);
        tour.follow(Some(windows(&own, 1)), false, false);
        assert_eq!(asked.take(), [Request::Focus(1)]);
        assert!(!tour.new_window(), "they are still on their way");
        tour.result(7, true);
        tour.follow(None, false, false);
        assert!(says(&tour).contains("Step 1 of 12"));
        assert!(tour.new_window());
        assert_eq!(tour.windows()[2].title, "Practice Window 3");
        // The lock ends it for good, and takes the windows away.
        tour.follow(None, true, false);
        assert_eq!((tour.card(Vec::new), tour.windows()), (None, vec![]));
        tour.answer(Answer::Take(Layout::Scrolling));
        tour.follow(None, false, false);
        assert_eq!(tour.card(Vec::new), None);
        assert_eq!(asked.take(), [Request::Focus(0)], "and goes back after");
    }

    #[test]
    fn turning_mosaic_on_offers_its_own() {
        let _guard = crate::test_dispatch_guard();
        let (tour, _) = turned_on("mosaic", "user", false, false);
        assert!(says(&tour).starts_with("Mosaic Tour. Would you like"));
        assert!(!tour.needs_window_key());
        tour.answer(Answer::Take(Layout::Mosaic));
        assert!(tour.needs_window_key());
        assert!(says(&tour).contains("Step 1 of 5. Open a window and watch"));
        tour.answer(Answer::Skip);
        assert_eq!(tour.card(Vec::new), None);
    }

    #[test]
    fn the_whole_tour_begins_with_the_desktop() {
        let _guard = crate::test_dispatch_guard();
        let (tour, _) = turned_on("mosaic", "user", false, false);
        tour.answer(Answer::Take(Layout::Windowed));
        assert!(says(&tour).starts_with("Tuna Tour. Part 1 of 3: Desktop, step 1 of 4. "));
        let mut open = windows(&[], 0);
        open.overview = true;
        tour.follow(Some(open.clone()), false, false);
        open.apps = true;
        tour.follow(Some(open), false, false);
        tour.did(DesktopEvent::QuickSettingsClosed);
        tour.did(DesktopEvent::CalendarClosed);
        tour.follow(None, false, false);
        assert!(says(&tour).contains("step 4 of 4"));
        tour.did(DesktopEvent::QuickSettingsClosed);
        tour.follow(None, false, false);
        assert!(says(&tour).contains("Part 2 of 3: Scrolling. Would you like a short tour"));
        tour.answer(Answer::Take(Layout::Scrolling));
        assert!(says(&tour).contains("Part 2 of 3: Scrolling, step 1 of 12"));
        tour.answer(Answer::NextPart);
        assert!(says(&tour).contains("Would you like a short tour of Mosaic?"));
        tour.answer(Answer::Take(Layout::Mosaic));
        assert!(says(&tour).contains("Part 3 of 3: Mosaic, step 1 of 5"));
        tour.answer(Answer::NextPart);
        assert_eq!(tour.card(Vec::new), None);
    }

    /// A tour of Mosaic taken to its end, and the card that says so. The caller holds the test
    /// dispatch guard.
    pub(crate) fn finished() -> (Rc<Tour>, Card) {
        let (tour, _, settings) = turned_on_with("mosaic", "user", false, false);
        tour.answer(Answer::Take(Layout::Mosaic));
        // Nothing counts until the practice windows are up.
        let user = (1, 0, "Text Editor");
        tour.follow(Some(windows(&[user], 1)), false, false);
        let [first, second] = PRACTICE_TITLES;
        let mut open = vec![user, (2, 1, first), (3, 1, second)];
        tour.follow(Some(windows(&open, 1)), false, false);
        tour.result(7, true);
        open.push((4, 1, "Terminal"));
        tour.follow(Some(windows(&open, 1)), false, false);
        for event in [
            MosaicEvent::WindowOpened,
            MosaicEvent::WindowClosed,
            MosaicEvent::WindowOverflowed,
            MosaicEvent::WindowDropped,
        ] {
            assert!(tour.guide.handle(event), "{event:?}");
        }
        assert_eq!(tour.guide.step(), Some((5, 5)));
        // The last step's keys switch to Scrolling.
        let left = settings.set_string(layout_mode::KEY, "scrolling");
        left.expect("a setting that can be changed");
        crate::test_settings::dispatch_until(&glib::MainContext::default(), || {
            tour.guide.completion().is_some()
        });
        let shown = tour.card(Vec::new).expect("a card");
        (tour, shown)
    }

    #[test]
    fn the_last_step_leaves_a_card_that_says_so_until_done() {
        let _guard = crate::test_dispatch_guard();
        let (tour, shown) = finished();
        // The user had Mosaic on already.
        assert_eq!(
            shown.words(None),
            "Mosaic Tour. Tour complete. Mosaic is on."
        );
        let mut ui = card(shown);
        fits(&ui);
        assert!(ui.read().contains("Tour complete. Mosaic is on."));
        assert_eq!(ui.click("done"), [Cmd::LayoutTour(Answer::Dismiss)]);
        tour.answer(Answer::Dismiss);
        assert_eq!(tour.card(Vec::new), None);
    }

    /// With every way there is, also at the longest one.
    #[test]
    fn every_step_fits_on_the_card() {
        let _guard = crate::test_dispatch_guard();
        let all = || {
            let bindings = crate::keybindings::bindings(None, None, None, None, false, &[]);
            entries(&Sources {
                bindings,
                ..Default::default()
            })
        };
        let (tour, _) = turned_on("mosaic", "user", false, false);
        tour.answer(Answer::Take(Layout::Mosaic));
        // Without practice windows every event is the user's.
        for event in [
            MosaicEvent::WindowOpened,
            MosaicEvent::WindowClosed,
            MosaicEvent::WindowOverflowed,
            MosaicEvent::WindowDropped,
        ] {
            fits(&card(tour.card(all).expect("a step")));
            tour.guide.handle(event);
        }
    }

    #[test]
    fn it_isnt_offered_at_the_wrong_time() {
        let _guard = crate::test_dispatch_guard();
        let offered = |class, welcoming, locked| {
            let (tour, _) = turned_on("scrolling", class, welcoming, locked);
            tour.card(Vec::new).is_some()
        };
        assert!(offered("user", false, false));
        assert!(!offered("greeter", false, false));
        assert!(!offered("user", true, false));
        assert!(!offered("user", false, true));
    }
}
