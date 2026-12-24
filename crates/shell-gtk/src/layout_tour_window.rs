//! The Scrolling tour's card (#2015): a small layer surface at the screen's
//! start edge with the current step, how to do it, and a Skip button. The
//! user starts it from Quick Settings' Window Layout menu and tries each step
//! on their own windows, so it covers little of the screen, reserves none of
//! it, and takes the keyboard only when pressed. `layout_tour` decides what
//! it shows and when it goes; it exists only during a tour.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::layout_mode;
use crate::layout_tour::{Event, Guide, Swipes};
use crate::shortcuts_overlay::{entries, Watched};

/// The card's heading, and the surface's accessible name.
const TITLE: &str = "Scrolling Tour";
/// Until the tour brings its own windows to practise on.
const OWN_WINDOWS: &str = "This tour uses your own open windows.";
/// The Skip button's accessible name.
const SKIP_NAME: &str = "Skip the Scrolling Tour";
const WIDTH: i32 = 300;
/// Between the card and the screen's edge.
const MARGIN: i32 = 12;

/// What is on screen during a tour.
struct Card {
    window: gtk::Window,
    body: gtk::Box,
    step: gtk::Label,
    prompt: gtk::Label,
    /// What the prompts name: the shortcuts overlay's keys, and the strip's
    /// swipes.
    shortcuts: Watched,
    strip: Option<gio::Settings>,
}

pub struct LayoutTourWindow {
    app: gtk::Application,
    /// `None` when an older schema without the layout setting is installed.
    guide: Option<Guide>,
    card: RefCell<Option<Card>>,
}

impl LayoutTourWindow {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let settings = layout_mode::settings();
        let ui = Rc::new(Self {
            app: app.clone(),
            guide: settings.clone().map(Guide::new),
            card: RefCell::default(),
        });
        if let Some(settings) = settings {
            let weak = Rc::downgrade(&ui);
            settings.connect_changed(Some(layout_mode::KEY), move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.with_guide(Guide::layout_changed);
                }
            });
        }
        ui
    }

    /// Start the tour, or start the one on screen over.
    pub fn start(self: &Rc<Self>) {
        self.with_guide(Guide::start);
    }

    /// Take what the compositor reports, in order.
    pub fn handle(self: &Rc<Self>, events: Vec<Event>) {
        for event in events {
            self.with_guide(|guide| {
                guide.handle(event);
            });
        }
    }

    pub fn set_locked(self: &Rc<Self>, locked: bool) {
        self.with_guide(|guide| guide.set_locked(locked));
    }

    /// Change the tour, then show what it is at.
    fn with_guide(self: &Rc<Self>, change: impl FnOnce(&Guide)) {
        let Some(guide) = self.guide.as_ref() else {
            return;
        };
        let before = guide.step();
        change(guide);
        let now = guide.step();
        if now.is_none() {
            let card = self.card.take();
            if let Some(card) = card {
                card.window.destroy();
            }
        } else if self.card.borrow().is_none() {
            let card = self.build();
            self.card.replace(Some(card));
            self.refresh();
        } else if now != before {
            self.refresh();
        }
    }

    /// Show the current step with the keys and swipes set now, and say it
    /// when it reads differently.
    fn refresh(&self) {
        let card = self.card.borrow();
        let (Some(card), Some(guide)) = (card.as_ref(), self.guide.as_ref()) else {
            return;
        };
        let shortcuts = entries(&card.shortcuts.read());
        let swipes = Swipes::read(card.strip.as_ref());
        let (Some((step, total)), Some(prompt)) = (guide.step(), guide.prompt(&shortcuts, swipes))
        else {
            return;
        };
        let step = format!("Step {step} of {total}");
        if card.step.text() == step && card.prompt.text() == prompt {
            return;
        }
        card.step.set_label(&step);
        card.prompt.set_label(&prompt);
        // A layer surface keeps its last size unless asked for another.
        let (width, _, _, _) = card.body.measure(gtk::Orientation::Horizontal, -1);
        let (_, height, _, _) = card.body.measure(gtk::Orientation::Vertical, width);
        card.window.set_default_size(width, height);
        card.window.present();
        crate::accessibility::announce(&card.window, &format!("{step}. {prompt}"));
    }

    fn build(self: &Rc<Self>) -> Card {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.set_title(Some(TITLE));
        window.update_property(&[gtk::accessible::Property::Label(TITLE)]);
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

        let label = |text: &str, class: &str| {
            let label = gtk::Label::new(Some(text));
            label.add_css_class(class);
            label.set_wrap(true);
            label.set_xalign(0.0);
            // Wrap in the card's width, whatever the text.
            label.set_max_width_chars(1);
            label.set_hexpand(true);
            label
        };
        let heading = label(TITLE, "layout-tour-title");
        let step = label("", "layout-tour-note");
        let prompt = label("", "layout-tour-prompt");
        let note = label(OWN_WINDOWS, "layout-tour-note");
        // As a child: a button's own label would be its accessible name.
        let skip = gtk::Button::builder()
            .child(&gtk::Label::new(Some("Skip")))
            .build();
        skip.set_halign(gtk::Align::End);
        skip.update_property(&[gtk::accessible::Property::Label(SKIP_NAME)]);
        let weak = Rc::downgrade(self);
        skip.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.with_guide(Guide::skip);
            }
        });
        let body = gtk::Box::new(gtk::Orientation::Vertical, 9);
        body.add_css_class("layout-tour");
        body.set_size_request(WIDTH, -1);
        for child in [&heading, &step, &prompt, &note] {
            body.append(child);
        }
        body.append(&skip);
        window.set_child(Some(&body));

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
            window,
            body,
            step,
            prompt,
            shortcuts,
            strip,
        }
    }
}
