//! The window: one column that is rebuilt for each [`Screen`].
//!
//! On every screen the button that has the focus, and that Enter activates, is
//! the one that allows nothing. Escape on the consent prompt refuses, and
//! closing the window only closes it, which ends what the service holds.
//! View only cannot be pressed until the prompt has been drawn for
//! [`ALLOW_DELAY`].

use std::time::Duration;

use async_channel::Sender;
use gtk4::prelude::*;
use gtk4::{accessible, gdk, glib};
use libadwaita as adw;

use crate::model::{Helper, Press, Screen, CLOSED};

/// The helper decides when the prompt appears: a click aimed at what was on
/// the screen before must not allow.
const ALLOW_DELAY: Duration = Duration::from_secs(1);

/// Makes `button` sensitive [`ALLOW_DELAY`] after its first frame.
fn hold_back(button: &gtk4::Button) {
    button.set_sensitive(false);
    // Ticks only while the window is being drawn.
    button.add_tick_callback(|button, _| {
        let button = button.clone();
        glib::timeout_add_local_once(ALLOW_DELAY, move || button.set_sensitive(true));
        glib::ControlFlow::Break
    });
}

/// The widget and the accessible name of a status: stable across screens,
/// with the text as the description.
fn status(name: &str, text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .use_markup(false)
        .wrap(true)
        // A Matrix ID or a key is shown in full.
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .justify(gtk4::Justification::Center)
        .max_width_chars(40)
        .name(name)
        .build();
    // A hyphen at a break would read as part of the ID, key or code.
    let plain_breaks = gtk4::pango::AttrList::new();
    plain_breaks.insert(gtk4::pango::AttrInt::new_insert_hyphens(false));
    label.set_attributes(Some(&plain_breaks));
    label.update_property(&[
        accessible::Property::Label(name),
        accessible::Property::Description(text),
    ]);
    label
}

#[derive(Clone)]
pub struct View {
    pub window: gtk4::Window,
    column: gtk4::Box,
    presses: Sender<Press>,
}

impl View {
    pub fn new(presses: Sender<Press>) -> Self {
        let column = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .valign(gtk4::Align::Center)
            .vexpand(true)
            .build();
        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        content.append(&adw::HeaderBar::new());
        content.append(&column);
        let window = adw::Window::builder()
            .title("Remote Help")
            .default_width(420)
            .default_height(360)
            .content(&content)
            .build()
            .upcast::<gtk4::Window>();
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let escape = presses.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            // Refuse does nothing on any screen but the prompt.
            let _ = escape.try_send(Press::Refuse);
            glib::Propagation::Stop
        });
        window.add_controller(keys);
        Self {
            window,
            column,
            presses,
        }
    }

    fn button(&self, text: &str, press: Press) -> gtk4::Button {
        let button = gtk4::Button::builder()
            .label(text)
            .name(text)
            .halign(gtk4::Align::Center)
            .build();
        button.update_property(&[accessible::Property::Label(text)]);
        let presses = self.presses.clone();
        button.connect_clicked(move |_| {
            // The channel is unbounded; it fails only as the app quits.
            let _ = presses.try_send(press);
        });
        self.column.append(&button);
        button
    }

    fn say(&self, text: &str) {
        self.column.append(&status("Assist status", text));
    }

    fn helper(&self, helper: &Helper) {
        let identity = status("Helper identity", helper.name());
        identity.add_css_class("title-4");
        self.column.append(&identity);
        if matches!(helper, Helper::Verified(_)) {
            let mark = status("Verified mark", "✓ Verified");
            mark.add_css_class("success");
            self.column.append(&mark);
        }
    }

    /// Draws `screen`, and gives the focus and Enter to its safe button.
    pub fn show(&self, screen: &Screen) {
        self.window.set_default_widget(None::<&gtk4::Widget>);
        while let Some(child) = self.column.first_child() {
            self.column.remove(&child);
        }
        let safe = match screen {
            Screen::Start => {
                self.say("Ask someone on your local network for help.");
                Some(self.button("Invite a helper", Press::Invite))
            }
            Screen::Inviting => {
                self.say("Making an invitation…");
                None
            }
            Screen::Waiting { code, label } => {
                self.say("Tell your helper this code. Waiting for them to use it.");
                let code = status("Invitation code", code);
                code.add_css_class("title-1");
                self.column.append(&code);
                self.say("They should choose this computer:");
                self.column.append(&status("Invitation label", label));
                Some(self.button("Cancel", Press::Cancel))
            }
            Screen::Cancelling => {
                self.say("Cancelling…");
                None
            }
            Screen::Prompt(helper) => {
                self.say("This person asks to see your screen:");
                self.helper(helper);
                self.say("They can only watch. The system then asks which screen to share.");
                hold_back(&self.button("View only", Press::ViewOnly));
                Some(self.button("Refuse", Press::Refuse))
            }
            Screen::Allowing(helper) => {
                self.say("Allowing view only…");
                self.helper(helper);
                None
            }
            Screen::Refusing => {
                self.say("Refusing…");
                None
            }
            Screen::Session(helper) => {
                self.say(
                    "You allowed viewing. The screen you pick in the system dialog is sent to:",
                );
                self.helper(helper);
                Some(self.button("End", Press::End))
            }
            Screen::Ending => {
                self.say("Ending…");
                None
            }
            Screen::Over(why) => {
                self.say(why);
                Some(self.button("Invite a helper", Press::Invite))
            }
            Screen::Closed => {
                self.say(CLOSED);
                None
            }
        };
        if let Some(button) = safe {
            button.set_receives_default(true);
            self.window.set_default_widget(Some(&button));
            button.grab_focus();
        }
    }
}
