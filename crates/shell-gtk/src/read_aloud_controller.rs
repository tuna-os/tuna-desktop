use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};
use tuna_read_aloud::command::Command;
use tuna_read_aloud::reading::State;

use crate::gtk;
use gtk::prelude::*;

const HIDE_AFTER: Duration = Duration::from_millis(1500);
const BOTTOM_MARGIN: i32 = 59;
const MAX_SENTENCE_CHARS: i32 = 60;

pub struct Controller {
    window: gtk::Window,
    sentence: gtk::Label,
    pause: gtk::Button,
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
    pub fn new(app: &gtk::Application) -> Rc<Controller> {
        let send: Rc<dyn Fn(Command)> = Rc::new(tuna_read_aloud::client::send);
        let window = gtk::Window::new();
        window.set_application(Some(app));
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
            icon_button("media-playback-pause-symbolic", "Pause", move || {
                send(Command::TogglePause)
            })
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

        Rc::new(Controller {
            window,
            sentence,
            pause,
            hide: Rc::default(),
        })
    }

    /// Follows tuna-read-aloud's readings for as long as the shell runs.
    pub fn start(app: &gtk::Application) {
        let controller = Controller::new(app);
        let subscription = tuna_read_aloud::client::watch(move |state, sentence, show| {
            controller.update(state, sentence, show)
        });
        std::mem::forget(subscription);
    }

    pub fn update(&self, state: State, sentence: &str, show_sentence: bool) {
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
        self.pause
            .update_property(&[gtk::accessible::Property::Label(label)]);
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
