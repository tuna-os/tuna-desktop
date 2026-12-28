use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};

use crate::command::Command;
use crate::reading::State;

const HIDE_AFTER: Duration = Duration::from_millis(1500);
const BOTTOM_MARGIN: i32 = 59;
const MAX_SENTENCE_CHARS: i32 = 60;

const STYLE: &str = "
window.tuna-read-aloud { background: none; font-family: \"Adwaita Sans\", \"Cantarell\", sans-serif; font-size: 11pt; }
window.tuna-read-aloud .osd-window { color: #ffffff; background-color: #2e2e33; border: 1px solid rgba(255, 255, 255, 0.02); border-radius: 999px; padding: 8px 14px; }
window.tuna-read-aloud .osd-label { font-weight: bold; margin: 0 8px; }
window.tuna-read-aloud button { color: #ffffff; background: none; border: none; box-shadow: none; min-width: 32px; min-height: 32px; border-radius: 999px; }
window.tuna-read-aloud button:hover, window.tuna-read-aloud button:focus-visible { background-color: rgba(255, 255, 255, 0.12); }
";

pub struct Controller {
    window: gtk::Window,
    sentence: gtk::Label,
    pause: gtk::Button,
    show_sentence: Cell<bool>,
    hide: Rc<RefCell<Option<glib::SourceId>>>,
}

fn icon_button(icon: &str, label: &str, on_click: impl Fn() + 'static) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(label));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button.connect_clicked(move |_| on_click());
    button
}

impl Controller {
    pub fn new(send: Rc<dyn Fn(Command)>) -> Option<Rc<Controller>> {
        gtk::init().ok()?;
        let provider = gtk::CssProvider::new();
        provider.load_from_string(STYLE);
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default()?,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let window = gtk::Window::new();
        window.add_css_class("tuna-read-aloud");
        window.set_title(Some("Read Aloud"));
        window.set_decorated(false);
        window.set_resizable(false);
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some("tuna-read-aloud"));
        window.set_keyboard_mode(KeyboardMode::OnDemand);
        window.set_anchor(gtk4_layer_shell::Edge::Bottom, true);
        window.set_margin(gtk4_layer_shell::Edge::Bottom, BOTTOM_MARGIN);

        let sentence = gtk::Label::new(None);
        sentence.add_css_class("osd-label");
        sentence.set_ellipsize(gtk::pango::EllipsizeMode::End);
        sentence.set_max_width_chars(MAX_SENTENCE_CHARS);
        sentence.set_width_chars(MAX_SENTENCE_CHARS / 2);

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        row.add_css_class("osd-window");
        let pause = {
            let send = send.clone();
            icon_button("media-playback-pause-symbolic", "Pause", move || send(Command::TogglePause))
        };
        let buttons = [
            icon_button("go-down-symbolic", "Slower", {
                let send = send.clone();
                move || send(Command::Slower)
            }),
            pause.clone(),
            icon_button("media-skip-forward-symbolic", "Skip sentence", {
                let send = send.clone();
                move || send(Command::SkipSentence)
            }),
            icon_button("go-up-symbolic", "Faster", {
                let send = send.clone();
                move || send(Command::Faster)
            }),
            icon_button("media-playback-stop-symbolic", "Stop", {
                let send = send.clone();
                move || send(Command::Stop)
            }),
        ];
        row.append(&sentence);
        for button in &buttons {
            row.append(button);
        }
        window.set_child(Some(&row));

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| match key {
            gtk::gdk::Key::Escape => {
                send(Command::Stop);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        window.add_controller(keys);

        Some(Rc::new(Controller {
            window,
            sentence,
            pause,
            show_sentence: Cell::new(true),
            hide: Rc::default(),
        }))
    }

    pub fn update(&self, state: State, sentence: &str, show_sentence: bool) {
        self.show_sentence.set(show_sentence);
        if let Some(hide) = self.hide.borrow_mut().take() {
            hide.remove();
        }
        if state == State::Idle {
            self.hide_soon();
            return;
        }
        self.sentence.set_visible(show_sentence);
        self.sentence.set_text(sentence);
        let (icon, label) = match state {
            State::Paused => ("media-playback-start-symbolic", "Resume"),
            _ => ("media-playback-pause-symbolic", "Pause"),
        };
        self.pause.set_icon_name(icon);
        self.pause.set_tooltip_text(Some(label));
        self.pause.update_property(&[gtk::accessible::Property::Label(label)]);
        self.window.set_visible(true);
    }

    fn hide_soon(&self) {
        let (window, slot) = (self.window.clone(), self.hide.clone());
        let id = glib::timeout_add_local_once(HIDE_AFTER, move || {
            slot.borrow_mut().take();
            window.set_visible(false);
        });
        *self.hide.borrow_mut() = Some(id);
    }
}
