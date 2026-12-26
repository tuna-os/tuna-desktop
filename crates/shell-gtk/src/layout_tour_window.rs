//! A layout tour's card (#2015): a small layer surface at the screen's
//! start edge, with either the offer of a layout's tour ("Take the tour" or
//! "Skip") or the current step, how to do it, and a Skip button. It covers little of
//! the screen, reserves none of it, and takes the keyboard only when pressed.
//! The user tries each step on two practice windows opened here, or on their
//! own when no workspace is empty. `layout_tour` decides what the card shows,
//! when it goes, and when the practice windows come and go.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::layout_mode::{self, Layout};
use crate::layout_tour::{
    may_offer, Desktop, DesktopEvent, Guide, Reported, Request, Swipes, PRACTICE_PREFIX,
    PRACTICE_TITLES,
};
use crate::shortcuts_overlay::{entries, Watched};

/// What a layout's tour and its offer say.
struct Words {
    /// The heading, which is also the surface's accessible name.
    title: &'static str,
    /// The Skip button's accessible name.
    skip: &'static str,
    /// What the offer asks.
    offer: &'static str,
    /// The accessible name of the offer's "Take the tour" button.
    take: &'static str,
    /// The note with no empty workspace to practise on.
    own_windows: &'static str,
    /// The note otherwise.
    practice_windows: &'static str,
}

const WHOLE_TOUR: &str = "Tuna Tour";
/// Goes on to the whole tour's next part.
const SKIP_PART: &str = "Skip This Part";

/// What the card says of where the tour is: the step, and in the whole tour
/// the part it is in.
fn progress(layout: Layout, part: Option<(usize, usize)>, (step, total): (usize, usize)) -> String {
    let Some((part, parts)) = part else {
        return format!("Step {step} of {total}");
    };
    let name = match layout {
        Layout::Windowed => "Desktop",
        layout => layout.label(),
    };
    format!("Part {part} of {parts}: {name}, step {step} of {total}")
}

fn words(layout: Layout) -> Words {
    match layout {
        Layout::Mosaic => Words {
            title: "Mosaic Tour",
            skip: "Skip the Mosaic Tour",
            offer: "Would you like a short tour of Mosaic?",
            take: "Start the Mosaic Tour",
            own_windows: "The Mosaic tour uses your own open windows.",
            practice_windows: "The Mosaic tour opens two practice windows on an empty workspace.",
        },
        // The whole tour: the welcome dialog makes its offer.
        Layout::Windowed => Words {
            title: WHOLE_TOUR,
            skip: "End Tour",
            offer: "Would you like a tour of Tuna?",
            take: "Start the Tuna Tour",
            own_windows: "Scrolling and Mosaic come next. Skip any part you like.",
            practice_windows: "Scrolling and Mosaic come next. Skip any part you like.",
        },
        Layout::Scrolling => Words {
            title: "Scrolling Tour",
            skip: "Skip the Scrolling Tour",
            offer: "Would you like a short tour of Scrolling?",
            take: "Start the Scrolling Tour",
            own_windows: "This tour uses your own open windows.",
            practice_windows: "This tour opens two practice windows on an empty workspace.",
        },
    }
}

/// What a practice window says.
const PRACTICE_TEXT: &str = "A window to practise on. It closes when the tour ends.";
/// The heading of a tour's card.
fn card_title(layout: Layout, part: Option<(usize, usize)>) -> &'static str {
    if part.is_some() {
        WHOLE_TOUR
    } else {
        words(layout).title
    }
}

const WIDTH: i32 = 300;
/// Between the card and the screen's edge.
const MARGIN: i32 = 12;

/// What is on screen during a tour.
struct Card {
    /// The layout of the tour or offer it shows.
    layout: Layout,
    /// The whole tour's part it shows, if it is that tour's.
    part: Option<(usize, usize)>,
    window: gtk::Window,
    body: gtk::Box,
    /// Which windows the tour uses.
    note: gtk::Label,
    /// `None` on the offer.
    steps: Option<Steps>,
}

/// The parts of a tour's card that follow the tour and the settings.
struct Steps {
    step: gtk::Label,
    prompt: gtk::Label,
    /// What the prompts name: the shortcuts overlay's keys, and the strip's
    /// swipes.
    shortcuts: Watched,
    strip: Option<gio::Settings>,
}

impl Card {
    /// Show the card at the size of what it holds: a layer surface keeps its
    /// last size unless asked for another.
    fn present(&self) {
        let (width, _, _, _) = self.body.measure(gtk::Orientation::Horizontal, -1);
        let (_, height, _, _) = self.body.measure(gtk::Orientation::Vertical, width);
        self.window.set_default_size(width, height);
        self.window.present();
    }
}

/// Which windows `layout`'s tour uses, for its card.
fn windows_note(guide: &Guide, layout: Layout) -> &'static str {
    if guide.uses_practice_windows() {
        words(layout).practice_windows
    } else {
        words(layout).own_windows
    }
}

/// A line of the card.
fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(class);
    label.set_wrap(true);
    label.set_xalign(0.0);
    // Wrap in the card's width, whatever the text.
    label.set_max_width_chars(1);
    label.set_hexpand(true);
    label
}

pub struct LayoutTourWindow {
    app: gtk::Application,
    /// `None` when an older schema without the layout setting is installed.
    guide: Option<Guide>,
    card: RefCell<Option<Card>>,
    /// The tour's practice windows while they are open.
    practice: RefCell<Vec<gtk::Window>>,
    /// Called when a Mosaic tour starts or ends.
    mosaic_changed: RefCell<Option<Rc<dyn Fn()>>>,
    /// Called once, when no tour runs any more.
    ended: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl LayoutTourWindow {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let settings = layout_mode::settings();
        let ui = Rc::new(Self {
            app: app.clone(),
            guide: settings.clone().map(Guide::new),
            card: RefCell::default(),
            practice: RefCell::default(),
            mosaic_changed: RefCell::default(),
            ended: RefCell::default(),
        });
        if let Some(settings) = settings {
            let weak = Rc::downgrade(&ui);
            let session_class = std::env::var("XDG_SESSION_CLASS").ok();
            settings.connect_changed(Some(layout_mode::KEY), move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    let welcome_up = crate::welcome::is_up(&ui.app);
                    let may_offer = may_offer(welcome_up, session_class.as_deref());
                    ui.with_guide(|guide| guide.layout_changed(may_offer));
                }
            });
            // GSettings reports changes to a key read since it was connected.
            layout_mode::current(&settings);
        }
        ui
    }

    /// Connect the compositor: `focus` and `activate` send the workspace and
    /// window commands, and answer with their ids. Without this the tour
    /// runs on the open windows.
    pub fn connect_compositor(
        self: &Rc<Self>,
        focus: impl Fn(u32) -> Option<u64> + 'static,
        activate: impl Fn(u64) -> Option<u64> + 'static,
    ) {
        let Some(guide) = self.guide.as_ref() else {
            return;
        };
        let weak = Rc::downgrade(self);
        guide.set_host(move |request| match request {
            Request::Focus(workspace) => focus(workspace),
            Request::Activate(window) => activate(window),
            Request::Open => {
                if let Some(ui) = weak.upgrade() {
                    for title in PRACTICE_TITLES {
                        ui.open_practice_window(title);
                    }
                }
                None
            }
            Request::OpenAnother => {
                if let Some(ui) = weak.upgrade() {
                    let number = ui.practice.borrow().len() + 1;
                    ui.open_practice_window(&format!("{PRACTICE_PREFIX}{number}"));
                }
                None
            }
            Request::Close => {
                if let Some(ui) = weak.upgrade() {
                    for window in ui.practice.take() {
                        window.destroy();
                    }
                }
                None
            }
        });
    }

    fn open_practice_window(&self, title: &str) {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.set_title(Some(title));
        window.update_property(&[gtk::accessible::Property::Label(title)]);
        window.set_default_size(480, 360);
        let text = gtk::Label::new(Some(PRACTICE_TEXT));
        text.set_wrap(true);
        text.set_margin_start(MARGIN);
        text.set_margin_end(MARGIN);
        window.set_child(Some(&text));
        window.present();
        self.practice.borrow_mut().push(window);
    }

    /// Open a practice window for the user's "new window" shortcut; false
    /// when the tour leaves it to the focused window's app.
    pub fn new_window(&self) -> bool {
        self.guide.as_ref().is_some_and(Guide::new_window)
    }

    /// Take the compositor's workspaces and windows.
    pub fn observe(self: &Rc<Self>, desktop: Desktop) {
        self.with_guide(|guide| guide.observe(desktop));
    }

    /// Take the compositor's answers to commands, after the events sent
    /// before them.
    pub fn command_results(self: &Rc<Self>, results: &[(u64, bool)]) {
        for &(id, applied) in results {
            self.with_guide(|guide| guide.command_result(id, applied));
        }
    }

    /// Whether the tour can run: not with an older schema without the layout
    /// setting.
    pub fn available(&self) -> bool {
        self.guide.is_some()
    }

    /// Start `layout`'s tour, Windowed's being the whole one, or start the one
    /// on screen over.
    pub fn start(self: &Rc<Self>, layout: Layout) {
        self.with_guide(|guide| guide.start(layout));
    }

    /// [`Self::start`], then call `ended` once no tour runs; at once when
    /// none started.
    pub fn start_then(self: &Rc<Self>, layout: Layout, ended: Box<dyn FnOnce()>) {
        self.start(layout);
        if self.guide.as_ref().and_then(Guide::tour_layout).is_some() {
            self.ended.replace(Some(ended));
        } else {
            ended();
        }
    }

    /// Whether the Mosaic tour runs: it needs scroll mode's new-window key.
    pub fn mosaic_tour(&self) -> bool {
        self.guide.as_ref().and_then(Guide::tour_layout) == Some(Layout::Mosaic)
    }

    /// Call `changed` after [`Self::mosaic_tour`] changes.
    pub fn connect_mosaic_tour(&self, changed: impl Fn() + 'static) {
        self.mosaic_changed.replace(Some(Rc::new(changed)));
    }

    /// Tell the tour each time `popover` closes.
    pub fn watch_closed(self: &Rc<Self>, popover: &gtk::Popover, event: DesktopEvent) {
        let weak = Rc::downgrade(self);
        popover.connect_closed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.handle(vec![event.into()]);
            }
        });
    }

    /// Take what the user did, in order.
    pub fn handle(self: &Rc<Self>, events: Vec<Reported>) {
        for event in events {
            self.with_guide(|guide| {
                guide.handle(event);
            });
        }
    }

    pub fn set_locked(self: &Rc<Self>, locked: bool) {
        self.with_guide(|guide| guide.set_locked(locked));
    }

    /// Change the tour or its offer, then show what it is at.
    fn with_guide(self: &Rc<Self>, change: impl FnOnce(&Guide)) {
        let Some(guide) = self.guide.as_ref() else {
            return;
        };
        let state = || {
            (
                guide.offering(),
                guide.step(),
                guide.uses_practice_windows(),
                guide.tour_layout(),
                guide.part(),
            )
        };
        let before = state();
        change(guide);
        let after = state();
        let (offering, step, _, layout, part) = after;
        if (before.3 == Some(Layout::Mosaic)) != (layout == Some(Layout::Mosaic)) {
            if let Some(changed) = self.mosaic_changed.borrow().clone() {
                // Later: the caller may hold the shell it borrows.
                gtk::glib::idle_add_local_once(move || changed());
            }
        }
        if layout.is_none() {
            if let Some(ended) = self.ended.take() {
                // Later, after the way back to the user's workspace is asked.
                gtk::glib::idle_add_local_once(ended);
            }
        }
        // The offer and a tour have a card each: the one there goes when the
        // other, or nothing, is due.
        let stale = self.card.borrow().as_ref().is_some_and(|card| {
            (card.steps.is_none() && offering != Some(card.layout))
                || (card.steps.is_some() && (layout, part) != (Some(card.layout), card.part))
        });
        if stale {
            if let Some(card) = self.card.take() {
                card.window.destroy();
            }
        }
        if self.card.borrow().is_none() {
            if let Some(offered) = offering {
                let card = self.build_offer(offered);
                card.present();
                self.card.replace(Some(card));
                self.announce_offer();
            } else if let Some(layout) = layout.filter(|_| step.is_some()) {
                let card = self.build_tour(layout, part);
                self.card.replace(Some(card));
                self.refresh();
            }
        } else if after != before {
            self.refresh();
        }
    }

    /// Say the offer, with the windows the tour would use now.
    fn announce_offer(&self) {
        let (card, Some(guide)) = (self.card.borrow(), self.guide.as_ref()) else {
            return;
        };
        if let Some(card) = card.as_ref() {
            let note = windows_note(guide, card.layout);
            let Words { title, offer, .. } = words(card.layout);
            let text = format!("{title}. {offer} {note}");
            crate::accessibility::announce(&card.window, &text);
        }
    }

    /// Show the current step with the keys and swipes set now, and say it
    /// when it reads differently.
    fn refresh(&self) {
        let card = self.card.borrow();
        let (Some(card), Some(guide)) = (card.as_ref(), self.guide.as_ref()) else {
            return;
        };
        let note = windows_note(guide, card.layout);
        let noted = card.note.text() != note;
        let Some(steps) = card.steps.as_ref() else {
            if noted {
                card.note.set_label(note);
                card.present();
                self.announce_offer();
            }
            return;
        };
        let shortcuts = entries(&steps.shortcuts.read());
        let swipes = Swipes::read(steps.strip.as_ref());
        let (Some(step), Some(prompt)) = (guide.step(), guide.prompt(&shortcuts, swipes)) else {
            return;
        };
        let step = progress(card.layout, card.part, step);
        let moved = steps.step.text() != step || steps.prompt.text() != prompt;
        if !moved && !noted {
            return;
        }
        steps.step.set_label(&step);
        steps.prompt.set_label(&prompt);
        card.note.set_label(note);
        card.present();
        let mut text = format!("{step}. {prompt}");
        // The first showing says it too, after the tour's name.
        if noted {
            let title = card_title(card.layout, card.part);
            text = format!("{title}. {text}. {note}");
        }
        crate::accessibility::announce(&card.window, &text);
    }

    /// The layer surface both cards are, with their heading.
    fn build(self: &Rc<Self>, title: &str) -> (gtk::Window, gtk::Box) {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.set_title(Some(title));
        window.update_property(&[gtk::accessible::Property::Label(title)]);
        window.add_css_class("tuna-layout-tour");
        window.init_layer_shell();
        // Over the overview too, which some steps are done in. Scroll mode's
        // workspace thumbnails are at its end edge and the dash is at the
        // bottom, so the card is at the start edge.
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::LAYOUT_TOUR_NAMESPACE));
        let edge = if gtk::Widget::default_direction() == gtk::TextDirection::Rtl {
            Edge::Right
        } else {
            Edge::Left
        };
        window.set_anchor(edge, true);
        window.set_margin(edge, MARGIN);
        window.set_exclusive_zone(0);
        // The compositor gives an on-demand surface the keyboard on a press
        // only, never as it maps.
        window.set_keyboard_mode(KeyboardMode::OnDemand);

        let body = gtk::Box::new(gtk::Orientation::Vertical, 9);
        body.add_css_class("layout-tour");
        body.set_size_request(WIDTH, -1);
        body.append(&label(title, "layout-tour-title"));
        window.set_child(Some(&body));
        // Large Text grows the surface, and it keeps that size when the text
        // shrinks again unless asked for another.
        let settings = window.settings();
        let weak = Rc::downgrade(self);
        let resize = settings.connect_gtk_xft_dpi_notify(move |_| {
            let weak = weak.clone();
            // Once the new size has reached the labels.
            gtk::glib::idle_add_local_once(move || {
                if let Some(ui) = weak.upgrade() {
                    if let Some(card) = ui.card.borrow().as_ref() {
                        card.present();
                    }
                }
            });
        });
        let resize = RefCell::new(Some(resize));
        window.connect_destroy(move |_| {
            if let Some(id) = resize.take() {
                settings.disconnect(id);
            }
        });
        (window, body)
    }

    /// A button that does `act` with the guide.
    fn button(
        self: &Rc<Self>,
        text: &str,
        name: &str,
        act: impl Fn(&Guide) + 'static,
    ) -> gtk::Button {
        // As a child: a button's own label would be its accessible name.
        let button = gtk::Button::builder()
            .child(&gtk::Label::new(Some(text)))
            .build();
        button.update_property(&[gtk::accessible::Property::Label(name)]);
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.with_guide(&act);
            }
        });
        button
    }

    fn build_offer(self: &Rc<Self>, layout: Layout) -> Card {
        let words = words(layout);
        let (window, body) = self.build(words.title);
        body.append(&label(words.offer, "layout-tour-prompt"));
        let note = self
            .guide
            .as_ref()
            .map_or(words.own_windows, |guide| windows_note(guide, layout));
        let note = label(note, "layout-tour-note");
        body.append(&note);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.set_halign(gtk::Align::End);
        buttons.append(&self.button("Skip", words.skip, Guide::decline));
        buttons.append(&self.button("Take the tour", words.take, move |guide| {
            guide.start(layout)
        }));
        body.append(&buttons);
        Card {
            layout,
            part: None,
            window,
            body,
            note,
            steps: None,
        }
    }

    fn build_tour(self: &Rc<Self>, layout: Layout, part: Option<(usize, usize)>) -> Card {
        let (window, body) = self.build(card_title(layout, part));
        let step = label("", "layout-tour-note");
        let prompt = label("", "layout-tour-prompt");
        let note = label("", "layout-tour-note");
        for child in [&step, &prompt, &note] {
            body.append(child);
        }
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.set_halign(gtk::Align::End);
        if let Some((part, parts)) = part {
            let end = words(Layout::Windowed).skip;
            buttons.append(&self.button(end, end, Guide::skip));
            if part < parts {
                buttons.append(&self.button(SKIP_PART, SKIP_PART, Guide::next_part));
            }
        } else {
            buttons.append(&self.button("Skip", words(layout).skip, Guide::skip));
        }
        body.append(&buttons);

        // Dropped with the card, and their handlers with them.
        let shortcuts = Watched::new();
        let strip = crate::settings(crate::STRIP_SCHEMA);
        for settings in shortcuts.all().chain(&strip) {
            let weak = Rc::downgrade(self);
            settings.connect_changed(None, move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.refresh();
                }
            });
        }
        Card {
            layout,
            part,
            window,
            body,
            note,
            steps: Some(Steps {
                step,
                prompt,
                shortcuts,
                strip,
            }),
        }
    }
}

#[cfg(test)]
impl LayoutTourWindow {
    /// The offer of `layout`'s tour, as when the layout is first chosen.
    pub fn preview_offer(self: &Rc<Self>, layout: Layout) {
        let card = self.build_offer(layout);
        card.present();
        self.card.replace(Some(card));
    }

    /// The whole tour's card at a step, which the guide would fill in.
    pub fn preview_step(self: &Rc<Self>, part: (usize, usize), step: (usize, usize), prompt: &str) {
        let card = self.build_tour(Layout::Windowed, Some(part));
        if let Some(steps) = &card.steps {
            steps
                .step
                .set_label(&progress(card.layout, card.part, step));
            steps.prompt.set_label(prompt);
        }
        card.note.set_label(words(card.layout).practice_windows);
        card.present();
        self.card.replace(Some(card));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_says_which_part_of_the_whole_tour_it_is_in() {
        assert_eq!(progress(Layout::Mosaic, None, (2, 5)), "Step 2 of 5");
        assert_eq!(
            progress(Layout::Windowed, Some((1, 3)), (1, 4)),
            "Part 1 of 3: Desktop, step 1 of 4"
        );
        assert_eq!(card_title(Layout::Scrolling, Some((2, 3))), "Tuna Tour");
        assert_eq!(card_title(Layout::Scrolling, None), "Scrolling Tour");
    }
}
