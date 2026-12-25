//! The hands-on tour of a window layout (#2015): what it asks for, step by
//! step, and whether it was offered yet. It draws nothing and touches no
//! window. Its owner (`layout_tour_window`) feeds a [`Guide`] what the
//! compositor reports and shows [`Guide::step`] and [`Guide::prompt`].
//!
//! Only Scrolling has steps so far; Mosaic has its offer key alone. The user
//! starts the Scrolling tour from the Window Layout menu, or takes it from the
//! one offer made when they first turn Scrolling on.

use std::cell::{Cell, RefCell};

use gio::prelude::*;
use tuna_shell_control::{features, Feature, FeatureBody};

use crate::layout_mode::{self, Layout};
use crate::shortcuts_overlay::{key_caps, Category, Entry};

/// The value of an offer key before the tour was offered.
const NOT_OFFERED: &str = "not-offered";
/// Offered, and not answered (yet).
const OFFERED: &str = "offered";

/// The user's answer to the offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// "Take the tour".
    Tour,
    /// "Skip".
    Skip,
}

impl Answer {
    fn nick(self) -> &'static str {
        match self {
            Self::Tour => "tour",
            Self::Skip => "skip",
        }
    }
}

/// `layout`'s offer key in `org.tuna.shell.wm`; Windowed has no tour.
fn offer_key(layout: Layout) -> Option<&'static str> {
    match layout {
        Layout::Windowed => None,
        Layout::Mosaic => Some("mosaic-tour-offer"),
        Layout::Scrolling => Some("scrolling-tour-offer"),
    }
}

/// [`offer_key`], when the installed schema has it.
fn installed_key(settings: &gio::Settings, layout: Layout) -> Option<&'static str> {
    offer_key(layout).filter(|key| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(key))
    })
}

/// Whether to offer `layout`'s tour now that the user turned it on: true
/// once per layout. The offer is remembered before it is shown, so one left
/// unanswered does not come back; one that cannot be remembered is not made.
pub fn take_offer(settings: &gio::Settings, layout: Layout) -> bool {
    installed_key(settings, layout).is_some_and(|key| {
        settings.string(key) == NOT_OFFERED && settings.set_string(key, OFFERED).is_ok()
    })
}

/// Remember the user's answer to `layout`'s offer.
pub fn remember_answer(settings: &gio::Settings, layout: Layout, answer: Answer) {
    if let Some(key) = installed_key(settings, layout) {
        if let Err(error) = settings.set_string(key, answer.nick()) {
            eprintln!("{}: saving {key} failed: {error}", crate::NAME);
        }
    }
}

/// Whether an offer may show at all: not over the welcome dialog, and only in
/// a user's session (`XDG_SESSION_CLASS`, where unset means a user's).
pub fn may_offer(welcome_up: bool, session_class: Option<&str>) -> bool {
    !welcome_up && session_class.is_none_or(|class| class.starts_with("user"))
}

/// Something the compositor reports the user did, as the named feature
/// `layout_event` in `Handled::Feature`. `LayoutLeft` is what the last step
/// asks for, and it ends the tour at any other.
pub use tuna_shell_control::features::layout_event::LayoutEvent as Event;

/// The event in a named feature's frame; `None` for another feature, and for
/// a body that cannot be decoded, which is logged.
pub fn event(name: &str, body: &FeatureBody) -> Option<Event> {
    if name != Event::NAME {
        return None;
    }
    features::decode(body)
        .inspect_err(|error| eprintln!("{}: {name} not understood: {error}", crate::NAME))
        .ok()
}

/// Scroll mode's touchpad swipes, as `org.tuna.shell.strip` sets them. The
/// shortcuts overlay lists GNOME's, which differ: in scroll mode three
/// fingers move the strip and switch workspaces up and down. "Up" is with
/// natural scrolling, the touchpad's default, as it is in the overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Swipes {
    /// The fingers that slide the view sideways, if any do.
    strip: Option<u32>,
    /// The fingers that switch workspaces up and down, if any do.
    workspace: Option<u32>,
}

impl Swipes {
    /// Read them from the `org.tuna.shell.strip` settings; a key an older
    /// schema lacks has its default, as in the compositor.
    pub fn read(strip: Option<&gio::Settings>) -> Self {
        let nick = |key: &str| {
            strip
                .filter(|settings| {
                    settings
                        .settings_schema()
                        .is_some_and(|schema| schema.has_key(key))
                })
                .map(|settings| settings.string(key))
        };
        if nick("touchpad-swipe").as_deref() == Some("gnome") {
            return Self {
                strip: None,
                workspace: None,
            };
        }
        let fingers = |key| match nick(key).as_deref() {
            Some("four") => Some(4),
            Some("disabled") => None,
            _ => Some(3),
        };
        Self {
            strip: fingers("strip-swipe-fingers"),
            workspace: fingers("workspace-swipe-fingers"),
        }
    }

    /// The swipe that makes `event` happen, if one does. A swipe scroll mode
    /// does not take is GNOME's: sideways for workspaces, up for the overview.
    fn hint(self, event: Event) -> Option<String> {
        let (way, fingers) = match event {
            Event::ViewMoved => ("sideways", self.strip?),
            Event::WorkspaceSwitched => match self.workspace {
                Some(fingers) => ("up or down", fingers),
                None => ("sideways", gnome_fingers(self.strip)),
            },
            Event::OverviewOpened => ("up", gnome_fingers(self.workspace)),
            _ => return None,
        };
        let fingers = if fingers == 3 { "three" } else { "four" };
        Some(format!("swipe {way} with {fingers} fingers"))
    }
}

/// The fewest fingers whose swipe is GNOME's when scroll mode has `taken`.
fn gnome_fingers(taken: Option<u32>) -> u32 {
    if taken == Some(3) {
        4
    } else {
        3
    }
}

/// One thing to try.
#[derive(Debug)]
struct Step {
    /// What to do, without the keys.
    ask: &'static str,
    /// The keyboard shortcuts overlay's rows that do it.
    rows: &'static [&'static str],
    /// How to do it with a pointer alone.
    pointer: &'static str,
    /// What the compositor reports once it is done.
    done: Event,
}

const SCROLLING: [Step; 12] = [
    Step {
        ask: "Open a window",
        rows: &["Open a new window of the app"],
        pointer: "click an app in the overview",
        done: Event::WindowOpened,
    },
    Step {
        ask: "Focus the column to the left or right",
        rows: &[
            "Focus the column on the left",
            "Focus the column on the right",
        ],
        pointer: "click a window in it",
        done: Event::ColumnFocused,
    },
    Step {
        ask: "Move the column left or right",
        rows: &["Move the column left", "Move the column right"],
        pointer: "drag its window's title bar to another gap between columns",
        done: Event::ColumnMoved,
    },
    Step {
        ask: "Step the column through its widths",
        rows: &["Cycle the column width"],
        pointer: "double-click its window's left or right edge",
        done: Event::ColumnWidthCycled,
    },
    Step {
        ask: "Make the column a little wider or narrower",
        rows: &["Grow the column", "Shrink the column"],
        pointer: "drag its window's left or right edge",
        done: Event::ColumnWidthAdjusted,
    },
    Step {
        ask: "Put two windows in one column",
        rows: &[
            "Take the next column's top window into this column",
            "Move the window into or out of the column on the left",
        ],
        pointer: "drag one's title bar to the other's top or bottom edge",
        done: Event::WindowJoinedColumn,
    },
    Step {
        ask: "Take a window out of the column",
        rows: &["Move the column's bottom window out"],
        pointer: "drag its title bar to a gap between columns",
        done: Event::WindowLeftColumn,
    },
    Step {
        ask: "Slide the view along the strip",
        rows: &[
            "Slide the view left without moving focus",
            "Slide the view right without moving focus",
        ],
        pointer: "drag a window's title bar to the left or right edge of the screen",
        done: Event::ViewMoved,
    },
    Step {
        ask: "Switch to another workspace",
        rows: &[
            "Move to workspace on the left",
            "Move to workspace on the right",
        ],
        pointer: "click one in the overview",
        done: Event::WorkspaceSwitched,
    },
    Step {
        ask: "Move the window to another workspace",
        rows: &[
            "Move window one workspace to the left",
            "Move window one workspace to the right",
        ],
        pointer: "drag it there in the overview",
        done: Event::WindowMovedToWorkspace,
    },
    Step {
        ask: "Open the overview",
        rows: &["Show the overview"],
        pointer: "click Activities in the top bar",
        done: Event::OverviewOpened,
    },
    Step {
        ask: "Turn Scrolling off",
        rows: &["Switch between floating and scroll mode"],
        pointer: "choose another layout in Quick Settings, Window Layout",
        done: Event::LayoutLeft,
    },
];

/// A tour under way.
#[derive(Debug)]
pub struct Tour {
    /// The steps left, the current one first.
    left: &'static [Step],
}

impl Tour {
    /// `layout`'s tour from its first step; `None` when it has none.
    pub fn new(layout: Layout) -> Option<Self> {
        match layout {
            Layout::Scrolling => Some(Self { left: &SCROLLING }),
            Layout::Windowed | Layout::Mosaic => None,
        }
    }

    /// Take a compositor event: true when the tour went on to its next step
    /// or ended. It goes on when the event is what the current step waits
    /// for. Leaving the layout ends it at any step: the rest cannot be done.
    pub fn handle(&mut self, event: Event) -> bool {
        match self.left.split_first() {
            Some((step, rest)) if step.done == event => {
                self.left = rest;
                true
            }
            Some(_) if event == Event::LayoutLeft => {
                self.left = &[];
                true
            }
            _ => false,
        }
    }

    /// The current step's number, from 1, and how many there are.
    pub fn step(&self) -> (usize, usize) {
        let total = SCROLLING.len();
        ((total - self.left.len() + 1).min(total), total)
    }

    /// Whether the tour is over: every step done, or the layout left.
    pub fn finished(&self) -> bool {
        self.left.is_empty()
    }

    /// What to show for the current step: the keys that do it in the
    /// overlay's `entries`, the swipe in `swipes` and the way with a pointer
    /// (read the first two again when a setting changes). A row nothing is
    /// bound to is left out. `None` once the tour is over.
    pub fn prompt(&self, entries: &[Entry], swipes: Swipes) -> Option<String> {
        let step = self.left.first()?;
        let chords: Vec<String> = step
            .rows
            .iter()
            .filter_map(|row| chord(entries, row))
            .collect();
        let ways: Vec<String> = [
            (!chords.is_empty()).then(|| chords.join(" or ")),
            swipes.hint(step.done),
            Some(step.pointer.to_owned()),
        ]
        .into_iter()
        .flatten()
        .collect();
        Some(format!("{}: {}", step.ask, ways.join("; or ")))
    }
}

/// A [`Tour`] under way.
struct Running {
    tour: Tour,
    /// The layout to go back to, when the tour turned its own on.
    before: Option<Layout>,
}

/// Runs the Scrolling tour and its offer: at most one of the two, with the
/// layout on, in an unlocked session. It changes the layout, so it borrows
/// nothing of its own while the setting's handlers run.
pub struct Guide {
    settings: gio::Settings,
    running: RefCell<Option<Running>>,
    locked: Cell<bool>,
    /// The layout when last looked at, to tell a switch from a rewrite.
    last: Cell<Layout>,
    /// Whether the offer waits for its answer.
    offering: Cell<bool>,
}

impl Guide {
    /// `settings` are [`layout_mode::settings`].
    pub fn new(settings: gio::Settings) -> Self {
        let last = Cell::new(layout_mode::current(&settings));
        Self {
            settings,
            running: RefCell::default(),
            locked: Cell::default(),
            last,
            offering: Cell::default(),
        }
    }

    /// Start the tour from its first step, also when one is under way, and
    /// turn Scrolling on for it. It answers an offer that is up.
    pub fn start(&self) {
        if self.locked.get() {
            return;
        }
        if self.offering.replace(false) {
            remember_answer(&self.settings, Layout::Scrolling, Answer::Tour);
        }
        let now = layout_mode::current(&self.settings);
        let restarted = self.running.take();
        let before = if now == Layout::Scrolling {
            restarted.and_then(|running| running.before)
        } else {
            Some(now)
        };
        // Not the user's switch, so nothing to offer, whether the setting's
        // handlers run now or later.
        self.last.set(Layout::Scrolling);
        layout_mode::set(&self.settings, Layout::Scrolling);
        self.last.set(layout_mode::current(&self.settings));
        if layout_mode::scrolling(&self.settings) {
            let running = Tour::new(Layout::Scrolling).map(|tour| Running { tour, before });
            self.running.replace(running);
        }
    }

    /// Take a compositor event: true when the tour went on or ended.
    pub fn handle(&self, event: Event) -> bool {
        let mut running = self.running.borrow_mut();
        let Some(tour) = running.as_mut().map(|running| &mut running.tour) else {
            return false;
        };
        let moved = tour.handle(event);
        if tour.finished() {
            *running = None;
        }
        moved
    }

    /// End the tour, and turn Scrolling off again if the tour turned it on.
    pub fn skip(&self) {
        let before = self.running.take().and_then(|running| running.before);
        if let Some(before) = before.filter(|_| layout_mode::scrolling(&self.settings)) {
            layout_mode::set(&self.settings, before);
        }
    }

    /// The layout setting changed. The tour and the offer are over once it is
    /// not Scrolling, whose steps cannot be done then. A switch to Scrolling
    /// makes the offer, unless a tour runs, the session is locked or
    /// `may_offer` says no; an offer held back stays to be made later.
    pub fn layout_changed(&self, may_offer: bool) {
        let now = layout_mode::current(&self.settings);
        let was = self.last.replace(now);
        if now != Layout::Scrolling {
            self.running.take();
            self.offering.set(false);
        } else if was != now
            && may_offer
            && !self.locked.get()
            && self.running.borrow().is_none()
            && take_offer(&self.settings, now)
        {
            self.offering.set(true);
        }
    }

    /// Whether the offer is to be shown.
    pub fn offering(&self) -> bool {
        self.offering.get()
    }

    /// The offer's Skip: remember it, and leave Scrolling on.
    pub fn decline(&self) {
        if self.offering.replace(false) {
            remember_answer(&self.settings, Layout::Scrolling, Answer::Skip);
        }
    }

    /// The session locked, which ends the tour as [`Self::skip`] does and
    /// closes the offer unanswered, or unlocked. None starts while it is
    /// locked.
    pub fn set_locked(&self, locked: bool) {
        self.locked.set(locked);
        if locked {
            self.offering.set(false);
            self.skip();
        }
    }

    /// [`Tour::step`] of the tour under way.
    pub fn step(&self) -> Option<(usize, usize)> {
        Some(self.running.borrow().as_ref()?.tour.step())
    }

    /// [`Tour::prompt`] of the tour under way.
    pub fn prompt(&self, entries: &[Entry], swipes: Swipes) -> Option<String> {
        self.running.borrow().as_ref()?.tour.prompt(entries, swipes)
    }
}

/// The first chord bound to the overlay's row `title`, as its key caps. The
/// user names custom shortcuts, so one of those is never the row.
fn chord(entries: &[Entry], title: &str) -> Option<String> {
    entries
        .iter()
        .find(|entry| entry.category != Category::Custom && entry.title == title)?
        .accels
        .iter()
        .find_map(|accel| key_caps(accel))
        .map(|caps| caps.join("+"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::{self, Action, Binding, Target};
    use crate::shortcuts_overlay::{entries, tests::strip_keys, Sources};
    use crate::test_settings::SettingsFixture;

    /// GNOME 51's default bindings, and the strip's.
    fn defaults() -> Sources {
        Sources {
            bindings: keybindings::bindings(None, None, None, None, false, &[]),
            overlay_key: Some("Super_L".into()),
            strip: strip_keys(|_| ()),
            ..Sources::default()
        }
    }

    /// The shipped swipes.
    fn swipes() -> Swipes {
        Swipes::read(None)
    }

    /// The prompt's part with the keys, without the pointer's.
    fn keys(prompt: Option<String>) -> String {
        prompt.unwrap().split("; or ").next().unwrap().to_owned()
    }

    /// Scrolling's tour at the step that waits for `event`.
    fn tour_at(event: Event) -> Tour {
        let mut tour = Tour::new(Layout::Scrolling).unwrap();
        while tour.left[0].done != event {
            assert!(tour.handle(tour.left[0].done));
        }
        tour
    }

    #[test]
    fn a_step_advances_only_on_its_own_event() {
        let events = [
            Event::WindowOpened,
            Event::ColumnFocused,
            Event::ColumnMoved,
            Event::ColumnWidthCycled,
            Event::ColumnWidthAdjusted,
            Event::WindowJoinedColumn,
            Event::WindowLeftColumn,
            Event::ViewMoved,
            Event::WorkspaceSwitched,
            Event::WindowMovedToWorkspace,
            Event::OverviewOpened,
            Event::LayoutLeft,
        ];
        let all = entries(&defaults());
        let mut tour = Tour::new(Layout::Scrolling).unwrap();
        for expected in events {
            let prompt = tour.prompt(&all, swipes());
            // Leaving the layout ends the tour instead, at any step.
            for other in events
                .into_iter()
                .filter(|event| ![expected, Event::LayoutLeft].contains(event))
            {
                assert!(!tour.handle(other), "{other:?} at {expected:?}");
                assert_eq!(tour.prompt(&all, swipes()), prompt);
            }
            assert!(!tour.finished());
            assert!(tour.handle(expected));
            assert_ne!(tour.prompt(&all, swipes()), prompt);
        }
        assert!(tour.finished());
        assert_eq!(tour.prompt(&all, swipes()), None);
        assert!(!tour.handle(Event::LayoutLeft));
    }

    #[test]
    fn leaving_the_layout_ends_the_tour_at_any_step() {
        for step in &SCROLLING {
            let mut tour = tour_at(step.done);
            assert!(tour.handle(Event::LayoutLeft), "{:?}", step.done);
            assert!(tour.finished(), "{:?}", step.done);
            assert_eq!(tour.prompt(&entries(&defaults()), swipes()), None);
            assert!(!tour.handle(step.done));
        }
    }

    /// A guide over fresh settings with `layout` on.
    fn guide(fixture: &SettingsFixture, layout: Layout) -> Guide {
        let settings = fixture.settings("org.tuna.shell.wm");
        layout_mode::set(&settings, layout);
        Guide::new(settings)
    }

    fn wm_fixture() -> SettingsFixture {
        SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ))
    }

    #[test]
    fn starting_the_tour_turns_scrolling_on_and_skip_restores_the_layout() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for before in [Layout::Windowed, Layout::Mosaic, Layout::Scrolling] {
            let guide = guide(&fixture, before);
            let layout = || layout_mode::current(&guide.settings);
            assert_eq!(guide.step(), None);
            guide.start();
            assert_eq!(layout(), Layout::Scrolling, "from {before:?}");
            assert_eq!(guide.step(), Some((1, 12)));
            assert!(guide.handle(Event::WindowOpened));
            assert_eq!(guide.step(), Some((2, 12)));
            // Scrolling stays on when the tour found it on.
            guide.skip();
            assert_eq!(layout(), before);
            assert_eq!(guide.step(), None);
            assert_eq!(guide.prompt(&[], swipes()), None);
            // With no tour an event goes nowhere, and Skip changes nothing.
            assert!(!guide.handle(Event::WindowOpened));
            layout_mode::set(&guide.settings, Layout::Scrolling);
            guide.skip();
            assert_eq!(layout(), Layout::Scrolling);
        }
    }

    #[test]
    fn leaving_scrolling_ends_the_tour_and_keeps_the_layout_chosen() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for chosen in [Layout::Windowed, Layout::Mosaic] {
            // The compositor's report and the setting come in either order.
            for reported_first in [true, false] {
                let guide = guide(&fixture, Layout::Windowed);
                guide.start();
                guide.layout_changed(true);
                assert!(guide.step().is_some(), "Scrolling is still on");
                if reported_first {
                    assert!(guide.handle(Event::LayoutLeft));
                    assert_eq!(guide.step(), None);
                }
                layout_mode::set(&guide.settings, chosen);
                guide.layout_changed(true);
                assert_eq!(guide.step(), None);
                assert!(!guide.handle(Event::LayoutLeft));
                guide.skip();
                assert_eq!(layout_mode::current(&guide.settings), chosen);
            }
        }
    }

    #[test]
    fn a_wrong_event_leaves_the_guide_at_its_step() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        guide.start();
        assert!(!guide.handle(Event::ColumnMoved));
        assert_eq!(guide.step(), Some((1, 12)));
        // The last step's own event ends it.
        for step in &SCROLLING {
            assert!(guide.step().is_some());
            assert!(guide.handle(step.done));
        }
        assert_eq!(guide.step(), None);
    }

    #[test]
    fn restarting_the_tour_goes_to_its_first_step_and_keeps_the_way_back() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Mosaic);
        guide.start();
        assert!(guide.handle(Event::WindowOpened));
        guide.start();
        assert_eq!(guide.step(), Some((1, 12)));
        // Scrolling was the first start's doing, not the user's.
        guide.skip();
        assert_eq!(layout_mode::current(&guide.settings), Layout::Mosaic);
    }

    #[test]
    fn a_lock_ends_the_tour_and_none_starts_behind_it() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        guide.start();
        guide.set_locked(true);
        assert_eq!(guide.step(), None);
        guide.start();
        assert_eq!(guide.step(), None);
        assert_eq!(layout_mode::current(&guide.settings), Layout::Windowed);
        guide.set_locked(false);
        assert_eq!(guide.step(), None, "an unlock brings no tour back");
        guide.start();
        assert_eq!(guide.step(), Some((1, 12)));
    }

    /// Switch `guide`'s layout as the user does, then tell it.
    fn switch(guide: &Guide, layout: Layout, may_offer: bool) {
        layout_mode::set(&guide.settings, layout);
        guide.layout_changed(may_offer);
    }

    fn offer_value(guide: &Guide) -> String {
        guide.settings.string("scrolling-tour-offer").into()
    }

    /// A guide over settings where no tour was offered, with `layout` on.
    fn unoffered(fixture: &SettingsFixture, layout: Layout) -> Guide {
        let guide = guide(fixture, layout);
        guide.settings.reset("scrolling-tour-offer");
        guide
    }

    #[test]
    fn turning_scrolling_on_offers_the_tour_once() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for before in [Layout::Windowed, Layout::Mosaic] {
            let guide = unoffered(&fixture, before);
            switch(&guide, Layout::Scrolling, true);
            assert!(guide.offering(), "from {before:?}");
            assert_eq!(offer_value(&guide), "offered");
            assert_eq!(guide.step(), None, "no tour until it is taken");
            // The same value written again changes nothing.
            guide.layout_changed(true);
            assert!(guide.offering());
            switch(&guide, before, true);
            switch(&guide, Layout::Scrolling, true);
            assert!(!guide.offering(), "offered once");
        }
    }

    #[test]
    fn both_answers_to_the_offer_are_remembered() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = unoffered(&fixture, Layout::Windowed);
        switch(&guide, Layout::Scrolling, true);
        guide.decline();
        assert!(!guide.offering());
        assert_eq!(offer_value(&guide), "skip");
        assert_eq!(layout_mode::current(&guide.settings), Layout::Scrolling);
        assert_eq!(guide.step(), None);

        // "Take the tour", and the menu item while the offer is up.
        let guide = unoffered(&fixture, Layout::Windowed);
        switch(&guide, Layout::Scrolling, true);
        guide.start();
        assert!(!guide.offering());
        assert_eq!(offer_value(&guide), "tour");
        assert_eq!(guide.step(), Some((1, 12)));
        // The user chose Scrolling before the tour: it stays on.
        guide.skip();
        assert_eq!(layout_mode::current(&guide.settings), Layout::Scrolling);
        switch(&guide, Layout::Windowed, true);
        switch(&guide, Layout::Scrolling, true);
        assert!(!guide.offering());

        let guide = unoffered(&fixture, Layout::Windowed);
        switch(&guide, Layout::Scrolling, true);
        guide.start();
        guide.set_locked(true);
        assert_eq!(layout_mode::current(&guide.settings), Layout::Scrolling);
    }

    #[test]
    fn a_suppressed_offer_is_kept_for_later() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let kept = |guide: &Guide, case: &str| {
            assert!(!guide.offering(), "{case}");
            assert_eq!(offer_value(guide), "not-offered", "{case}");
        };
        // On already when the shell starts.
        let guide = unoffered(&fixture, Layout::Scrolling);
        guide.layout_changed(true);
        kept(&guide, "startup");
        // The tour turned it on, whether the setting's handler runs after.
        let guide = unoffered(&fixture, Layout::Windowed);
        guide.start();
        guide.layout_changed(true);
        kept(&guide, "the tour's own switch");
        // A tour is running.
        guide.last.set(Layout::Windowed);
        guide.layout_changed(true);
        kept(&guide, "tour running");
        // Locked.
        let guide = unoffered(&fixture, Layout::Windowed);
        guide.set_locked(true);
        switch(&guide, Layout::Scrolling, true);
        kept(&guide, "locked");
        guide.set_locked(false);
        guide.layout_changed(true);
        kept(&guide, "an unlock is no switch");
        // The welcome dialog, or a session that is not a user's.
        let guide = unoffered(&fixture, Layout::Windowed);
        switch(&guide, Layout::Scrolling, false);
        kept(&guide, "may not offer");
        // The next switch offers it.
        switch(&guide, Layout::Windowed, true);
        switch(&guide, Layout::Scrolling, true);
        assert!(guide.offering());
    }

    #[test]
    fn only_a_user_session_without_the_welcome_dialog_may_offer() {
        assert!(may_offer(false, None));
        assert!(may_offer(false, Some("user")));
        assert!(may_offer(false, Some("user-early")));
        assert!(!may_offer(false, Some("greeter")));
        assert!(!may_offer(false, Some("lock-screen")));
        assert!(!may_offer(true, Some("user")));
    }

    #[test]
    fn a_lock_or_leaving_scrolling_closes_the_offer_without_an_answer() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = unoffered(&fixture, Layout::Windowed);
        switch(&guide, Layout::Scrolling, true);
        guide.set_locked(true);
        assert!(!guide.offering());
        guide.set_locked(false);
        assert!(!guide.offering(), "an unlock brings no offer back");
        assert_eq!(offer_value(&guide), "offered");
        assert_eq!(layout_mode::current(&guide.settings), Layout::Scrolling);

        for chosen in [Layout::Windowed, Layout::Mosaic] {
            let guide = unoffered(&fixture, Layout::Windowed);
            switch(&guide, Layout::Scrolling, true);
            switch(&guide, chosen, true);
            assert!(!guide.offering(), "{chosen:?}");
            assert_eq!(offer_value(&guide), "offered");
            guide.decline();
            assert_eq!(offer_value(&guide), "offered", "no card, no answer");
        }
    }

    #[test]
    fn only_a_whole_layout_event_is_taken_from_a_feature() {
        let body = features::encode(&Event::ColumnMoved).unwrap();
        assert_eq!(event("layout_event", &body), Some(Event::ColumnMoved));
        assert_eq!(event("another_feature", &body), None);
        for malformed in [vec![], vec![255], vec![0, 0]] {
            assert_eq!(event("layout_event", &FeatureBody::new(malformed)), None);
        }
    }

    #[test]
    fn only_scrolling_has_steps_so_far() {
        assert!(Tour::new(Layout::Windowed).is_none());
        assert!(Tour::new(Layout::Mosaic).is_none());
    }

    #[test]
    fn every_row_a_step_names_is_bound_by_default() {
        let all = entries(&defaults());
        for row in SCROLLING.iter().flat_map(|step| step.rows) {
            assert!(chord(&all, row).is_some(), "{row}");
        }
        let prompt = |event| keys(tour_at(event).prompt(&all, swipes()));
        assert_eq!(
            prompt(Event::ColumnMoved),
            "Move the column left or right: Super+Shift+← or Super+Shift+→"
        );
        assert_eq!(
            prompt(Event::WindowLeftColumn),
            "Take a window out of the column: Super+O"
        );
        assert_eq!(prompt(Event::OverviewOpened), "Open the overview: Super");
    }

    #[test]
    fn a_prompt_follows_the_current_binding() {
        let tour = tour_at(Event::WorkspaceSwitched);
        let bound = |target, accelerator: &str| Binding {
            action: Action::Workspace(target),
            accelerator: accelerator.into(),
            modes: tuna_shell_control::MODE_NORMAL,
            flags: 0,
        };
        let mut sources = Sources {
            bindings: vec![
                bound(Target::Left, "<Super>F7"),
                bound(Target::Right, "<Super>F8"),
            ],
            // A custom shortcut's name does not make it the action.
            custom: vec![(
                "Move to workspace on the left".into(),
                "<Super>F1".into(),
                "true".into(),
            )],
            ..Sources::default()
        };
        let prompt = |sources: &Sources| keys(tour.prompt(&entries(sources), swipes()));
        assert_eq!(
            prompt(&sources),
            "Switch to another workspace: Super+F7 or Super+F8"
        );
        sources.bindings[1].accelerator = "<Control>F9".into();
        assert_eq!(
            prompt(&sources),
            "Switch to another workspace: Super+F7 or Ctrl+F9"
        );
        sources.bindings.remove(0);
        assert_eq!(prompt(&sources), "Switch to another workspace: Ctrl+F9");
        sources.bindings.clear();
        assert_eq!(
            tour.prompt(&entries(&sources), swipes()).unwrap(),
            "Switch to another workspace: swipe up or down with three fingers; \
             or click one in the overview"
        );
    }

    #[test]
    fn a_strip_prompt_follows_the_strip_keybindings() {
        let tour = tour_at(Event::ColumnWidthAdjusted);
        let prompt = |strip| {
            let sources = Sources {
                strip,
                ..Sources::default()
            };
            keys(tour.prompt(&entries(&sources), swipes()))
        };
        assert_eq!(
            prompt(strip_keys(|_| ())),
            "Make the column a little wider or narrower: Super+= or Super+-"
        );
        let rebound = strip_keys(|settings| {
            settings
                .set_strv("increase-column-width", ["<Super>F7"])
                .unwrap();
            settings.set_strv("decrease-column-width", [""; 0]).unwrap();
        });
        assert_eq!(
            prompt(rebound),
            "Make the column a little wider or narrower: Super+F7"
        );
    }

    #[test]
    fn every_step_can_be_done_without_the_keyboard() {
        let all = entries(&defaults());
        for step in &SCROLLING {
            let prompt = tour_at(step.done).prompt(&all, swipes()).unwrap();
            assert!(!step.pointer.is_empty());
            assert!(
                prompt.ends_with(&format!("; or {}", step.pointer)),
                "{prompt}"
            );
        }
        let prompt = |event| tour_at(event).prompt(&all, swipes()).unwrap();
        assert_eq!(
            prompt(Event::ViewMoved),
            "Slide the view along the strip: Super+[ or Super+]; \
             or swipe sideways with three fingers; \
             or drag a window's title bar to the left or right edge of the screen"
        );
        assert_eq!(
            prompt(Event::OverviewOpened),
            "Open the overview: Super; or swipe up with four fingers; \
             or click Activities in the top bar"
        );
        assert!(prompt(Event::LayoutLeft).contains(crate::layout_mode::TITLE));
    }

    #[test]
    fn a_prompt_names_the_swipe_the_strip_settings_give() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let settings = fixture.settings("org.tuna.shell.strip");
        assert_eq!(Swipes::read(Some(&settings)), swipes());
        let (three, four) = ("three", "four");
        let off = "disabled";
        for (mode, strip, workspace, view, switch, overview) in [
            (
                "niri",
                three,
                three,
                Some(three),
                "up or down with three",
                four,
            ),
            (
                "niri",
                four,
                three,
                Some(four),
                "up or down with three",
                four,
            ),
            (
                "niri",
                three,
                four,
                Some(three),
                "up or down with four",
                three,
            ),
            ("niri", three, off, Some(three), "sideways with four", three),
            ("niri", four, off, Some(four), "sideways with three", three),
            ("niri", off, off, None, "sideways with three", three),
            ("gnome", four, four, None, "sideways with three", three),
        ] {
            settings.set_string("touchpad-swipe", mode).unwrap();
            settings.set_string("strip-swipe-fingers", strip).unwrap();
            settings
                .set_string("workspace-swipe-fingers", workspace)
                .unwrap();
            let swipe = |event| {
                let prompt = tour_at(event).prompt(&[], Swipes::read(Some(&settings)));
                let prompt = prompt.unwrap();
                let swipe = prompt.split_once("swipe ")?.1;
                Some(swipe.split_once(" fingers")?.0.to_owned())
            };
            let case = (mode, strip, workspace);
            assert_eq!(
                swipe(Event::ViewMoved),
                view.map(|n| format!("sideways with {n}")),
                "{case:?}"
            );
            assert_eq!(
                swipe(Event::WorkspaceSwitched).as_deref(),
                Some(switch),
                "{case:?}"
            );
            assert_eq!(
                swipe(Event::OverviewOpened),
                Some(format!("up with {overview}")),
                "{case:?}"
            );
            // The other steps have no swipe.
            assert_eq!(swipe(Event::ColumnMoved), None);
        }
    }

    #[test]
    fn each_layout_offers_its_tour_once_and_keeps_the_answer() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let settings = fixture.settings("org.tuna.shell.wm");
        assert!(!take_offer(&settings, Layout::Windowed));
        for (layout, key, answer, kept) in [
            (
                Layout::Scrolling,
                "scrolling-tour-offer",
                Answer::Tour,
                "tour",
            ),
            (Layout::Mosaic, "mosaic-tour-offer", Answer::Skip, "skip"),
        ] {
            assert_eq!(settings.string(key), "not-offered");
            assert!(take_offer(&settings, layout));
            // Left unanswered, it does not come back.
            assert_eq!(settings.string(key), "offered");
            assert!(!take_offer(&settings, layout));
            remember_answer(&settings, layout, answer);
            // A new login reads the same answer.
            let login = fixture.settings("org.tuna.shell.wm");
            assert_eq!(login.string(key), kept);
            assert!(!take_offer(&login, layout));
        }
    }

    #[test]
    fn an_older_schema_without_the_keys_offers_nothing() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(
            "<schemalist><schema id='org.tuna.shell.wm' path='/org/tuna/shell/wm/'>\
             <key name='corner-tiling' type='b'><default>false</default></key>\
             </schema></schemalist>",
        );
        let settings = fixture.settings("org.tuna.shell.wm");
        assert!(!take_offer(&settings, Layout::Scrolling));
        // Nor does one without the swipe keys abort.
        assert_eq!(Swipes::read(Some(&settings)), swipes());
        remember_answer(&settings, Layout::Scrolling, Answer::Skip);
    }
}
