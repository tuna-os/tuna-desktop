//! The card of the scrolling layout's tour: the one offer of it, or what to try next on the user's
//! own windows. When it comes and what it asks for is the GTK shell's [`layout_tour`]. That has
//! tours of the desktop and of Mosaic too, which are not drawn here and so are not offered.

use std::cell::Cell;
use std::rc::Rc;

use adw::shell;
use gio::prelude::*;
use rune::{Cx, El, col, el};
use tuna_shell_control::gsettings::settings;

use crate::layout_mode::{self, Layout};
use crate::layout_tour::{Guide, Reported, Swipes, may_offer};
use crate::popups::Popup;
use crate::session::Cmd;
use crate::shortcuts_overlay::Entry;
use crate::words::tr;

pub const TITLE: &str = "Scrolling Tour";
const OWN_WINDOWS: &str = "This tour uses your own open windows.";
const OFFER: &str = "Would you like a short tour of Scrolling?";
const TAKE: &str = "Start the Scrolling Tour";
const SKIP: &str = "Skip the Scrolling Tour";
/// Between the card and the edge of the screen.
pub const MARGIN: f32 = 12.0;

/// What is on screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Card {
    Offer,
    Step { step: String, prompt: String },
}

impl Card {
    /// What a screen reader says when it comes.
    pub fn words(&self) -> String {
        match self {
            Self::Offer => format!("{TITLE}. {OFFER} {OWN_WINDOWS}"),
            Self::Step { step, prompt } => format!("{step}. {prompt}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    /// Takes the tour, from its start.
    Take,
    /// Doesn't want what is offered.
    Decline,
    /// Ends the one under way.
    Skip,
}

pub struct Tour {
    guide: Guide,
    strip: Option<gio::Settings>,
    /// The first welcome is up, over which nothing is offered.
    welcoming: Cell<bool>,
}

impl Tour {
    /// `changed` runs whenever the card may be another one. `None` with settings that are too old.
    pub fn start(changed: impl Fn() + 'static) -> Option<Rc<Self>> {
        let class = std::env::var("XDG_SESSION_CLASS").ok();
        let strip = settings("org.tuna.shell.strip");
        Some(Self::with(layout_mode::settings()?, strip, class, changed))
    }

    fn with(
        layout: gio::Settings,
        strip: Option<gio::Settings>,
        class: Option<String>,
        changed: impl Fn() + 'static,
    ) -> Rc<Self> {
        let changed = Rc::new(changed);
        let tour = Rc::new(Self {
            guide: Guide::new(layout.clone()),
            strip,
            welcoming: Cell::default(),
        });
        let (weak, again) = (Rc::downgrade(&tour), changed.clone());
        layout.connect_changed(Some(layout_mode::KEY), move |layout, _| {
            if let Some(tour) = weak.upgrade() {
                // One held back stays to be made later.
                let may = layout_mode::scrolling(layout)
                    && may_offer(tour.welcoming.get(), class.as_deref());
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
            Answer::Take => self.guide.start(Layout::Scrolling),
            Answer::Decline => self.guide.decline(),
            Answer::Skip => self.guide.skip(),
        }
    }

    /// The user did something the compositor tells of.
    pub fn did(&self, event: impl Into<Reported>) {
        self.guide.handle(event);
    }

    /// What to show now. `entries` are all the shortcuts, which only a step needs.
    pub fn follow(
        &self,
        locked: bool,
        welcoming: bool,
        entries: impl FnOnce() -> Vec<Entry>,
    ) -> Option<Card> {
        self.welcoming.set(welcoming);
        self.guide.set_locked(locked);
        if self.guide.offering().is_some() {
            return Some(Card::Offer);
        }
        let (step, total) = self.guide.step()?;
        let swipes = Swipes::read(self.strip.as_ref());
        Some(Card::Step {
            step: format!("Step {step} of {total}"),
            prompt: self.guide.prompt(&entries(), swipes)?,
        })
    }
}

/// The surface, which the card is in the middle of: how high that is depends on its words.
pub fn size() -> (f32, f32) {
    (
        shell::TOUR_CARD,
        360.0 * shell::look().text_scale.max(1.0) + 40.0,
    )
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
    let body = shell::tour_card().child(shell::tour_title(TITLE));
    let body = match card {
        Card::Offer => body
            .child(shell::tour_prompt(OFFER))
            .child(shell::tour_note(OWN_WINDOWS).key("windows"))
            .child(shell::tour_buttons([
                button("skip", SKIP, &skip, Answer::Decline),
                button("take", TAKE, "Take the tour", Answer::Take),
            ])),
        Card::Step { step, prompt } => body
            .child(shell::tour_note(step).key("step"))
            .child(shell::tour_prompt(prompt))
            .child(shell::tour_note(OWN_WINDOWS).key("windows"))
            .child(shell::tour_buttons([button(
                "skip",
                SKIP,
                &skip,
                Answer::Skip,
            )])),
    };
    let page = crate::direction::read(col()).w_full().h_full();
    // The pointer is the windows' around the card.
    page.justify_center().child(body.hit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout_tour::Event;
    use crate::session::Session;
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
    fn the_offer_is_taken_or_not() {
        let mut ui = card(Card::Offer);
        fits(&ui);
        assert!(ui.read().contains(OFFER));
        assert_eq!(ui.click("skip"), [Cmd::LayoutTour(Answer::Decline)]);
        assert_eq!(ui.click("take"), [Cmd::LayoutTour(Answer::Take)]);
    }

    #[test]
    fn a_step_says_what_to_try() {
        let mut ui = card(Card::Step {
            step: "Step 6 of 12".into(),
            prompt: "Put two windows in one column: Super+I or Super+Shift+[; or drag one's \
                     title bar to the other's top or bottom edge"
                .into(),
        });
        fits(&ui);
        for words in ["Step 6 of 12", "Super+Shift+[", OWN_WINDOWS, SKIP] {
            assert!(ui.read().contains(words), "{words}");
        }
        assert_eq!(ui.click("skip"), [Cmd::LayoutTour(Answer::Skip)]);
        assert!(ui.runtime.find("take").is_none());
    }

    fn turned_on(class: &str, welcoming: bool, locked: bool) -> (Rc<Tour>, Option<Card>) {
        let fixture = SettingsFixture::new(SCHEMA);
        let settings = fixture.settings("org.tuna.shell.wm");
        let tour = Tour::with(settings.clone(), None, Some(class.into()), || ());
        assert_eq!(tour.follow(locked, welcoming, Vec::new), None);
        let on = settings.set_string(layout_mode::KEY, "scrolling");
        on.expect("a setting that can be changed");
        crate::test_settings::dispatch_until(&glib::MainContext::default(), || {
            layout_mode::scrolling(&settings)
        });
        let card = tour.follow(locked, welcoming, Vec::new);
        (tour, card)
    }

    #[test]
    fn it_is_offered_to_a_user_who_turns_scrolling_on() {
        let _guard = crate::test_dispatch_guard();
        let (tour, card) = turned_on("user", false, false);
        assert_eq!(card, Some(Card::Offer));
        tour.answer(Answer::Take);
        let card = |locked| tour.follow(locked, false, Vec::new);
        let Some(Card::Step { step, prompt }) = card(false) else {
            panic!("no step")
        };
        assert_eq!(step, "Step 1 of 12");
        assert!(prompt.starts_with("Open a window: "), "{prompt}");
        tour.did(Event::ColumnMoved);
        tour.did(Event::WindowOpened);
        let next = card(false).expect("the next step").words();
        assert!(next.starts_with("Step 2 of 12. "), "{next}");
        // The lock ends it for good.
        assert_eq!(card(true), None);
        assert_eq!(card(false), None);
    }

    #[test]
    fn it_isnt_offered_at_the_wrong_time() {
        let _guard = crate::test_dispatch_guard();
        assert_eq!(turned_on("greeter", false, false).1, None);
        assert_eq!(turned_on("user", true, false).1, None);
        assert_eq!(turned_on("user", false, true).1, None);
    }
}
