//! The window: one column that is rebuilt for each [`Screen`].
//!
//! On every screen the button that has the focus, and that Enter activates, is
//! the one that allows nothing. Escape on the consent prompt refuses, and
//! closing the window only closes it, which ends what the service holds.
//! View only cannot be pressed until the prompt has been drawn for
//! [`ALLOW_DELAY`]. The second prompt, for control, keeps all of this, and
//! while control is on a line says so, above the button that stops it.
//!
//! The helper's screens are here too: the hosts that wait, with a warning on a
//! contested one and none chosen until the person chooses, the code they type,
//! and the picture of the host's screen. Only the person's own press connects.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use async_channel::Sender;
use gtk4::prelude::*;
use gtk4::{accessible, gdk, gio, glib};
use libadwaita as adw;

use crate::decoder::Picture;
use crate::model::{Code, Helper, Host, Press, Screen, CLOSED};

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

/// Connect needs a host the person chose and a code.
fn refresh(chosen: &RefCell<Option<String>>, entry: &gtk4::Entry, connect: &gtk4::Button) {
    connect.set_sensitive(chosen.borrow().is_some() && !entry.text().is_empty());
}

/// The widgets of the screen that lists hosts, kept while the list changes so
/// that what the person has typed and chosen stays. Signal handlers hold only
/// weak references to them, so that a replaced screen can be freed.
struct Browse {
    note: Option<&'static str>,
    list: gtk4::Box,
    entry: gtk4::Entry,
    connect: gtk4::Button,
    chosen: Rc<RefCell<Option<String>>>,
}

impl Browse {
    /// Connect needs a host the person chose and a code.
    fn update(&self) {
        refresh(&self.chosen, &self.entry, &self.connect);
    }

    /// Lists `hosts`. None is chosen but the one the person chose, if it is
    /// still listed.
    fn fill(&self, hosts: &[Host]) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let current = self.chosen.borrow().clone();
        if current
            .as_ref()
            .is_some_and(|id| !hosts.iter().any(|host| &host.id == id))
        {
            *self.chosen.borrow_mut() = None;
        }
        if hosts.is_empty() {
            self.list.append(&status(
                "Hosts status",
                "No computer is asking for help yet.",
            ));
        }
        let mut first: Option<gtk4::CheckButton> = None;
        for host in hosts {
            let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            let choice = gtk4::CheckButton::builder()
                .label(host.label.as_str())
                .use_underline(false)
                .name("Host")
                .build();
            choice.update_property(&[accessible::Property::Label(&host.label)]);
            expose_toggle_action(&choice);
            choice.set_group(first.as_ref());
            let id = host.id.clone();
            let chosen = self.chosen.clone();
            let (entry, connect) = (self.entry.downgrade(), self.connect.downgrade());
            choice.connect_toggled(move |choice| {
                if choice.is_active() {
                    *chosen.borrow_mut() = Some(id.clone());
                    if let (Some(entry), Some(connect)) = (entry.upgrade(), connect.upgrade()) {
                        refresh(&chosen, &entry, &connect);
                    }
                }
            });
            choice.set_active(current.as_deref() == Some(host.id.as_str()));
            row.append(&choice);
            if host.contested {
                let warning = status(
                    "Contested warning",
                    "Warning: more than one computer announces this invitation. \
                     One of them may be pretending. Choose it only if you are sure.",
                );
                warning.add_css_class("warning");
                row.append(&warning);
            }
            first.get_or_insert(choice);
            self.list.append(&row);
        }
        self.update();
    }
}

/// GTK's AT-SPI bridge gives a GtkCheckButton no Action, so assistive
/// technology could read a host but not choose it. A widget-local action
/// group is exported for any widget; its one action clicks the button.
fn expose_toggle_action(button: &gtk4::CheckButton) {
    let toggle = gio::SimpleAction::new("toggle", None);
    let weak = button.downgrade();
    toggle.connect_activate(move |_, _| {
        if let Some(button) = weak.upgrade() {
            button.activate();
        }
    });
    let actions = gio::SimpleActionGroup::new();
    actions.add_action(&toggle);
    button.insert_action_group("property", Some(&actions));
}

#[derive(Clone)]
pub struct View {
    pub window: gtk4::Window,
    column: gtk4::Box,
    presses: Sender<Press>,
    picture: gtk4::Picture,
    browse: Rc<RefCell<Option<Browse>>>,
    shown: Rc<RefCell<Option<Screen>>>,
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
        let picture = gtk4::Picture::builder()
            .content_fit(gtk4::ContentFit::Contain)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .name("Remote screen")
            .build();
        picture.set_size_request(480, 270);
        picture.update_property(&[
            accessible::Property::Label("Remote screen"),
            accessible::Property::Description("No picture yet."),
        ]);
        Self {
            window,
            column,
            presses,
            picture,
            browse: Rc::default(),
            shown: Rc::default(),
        }
    }

    /// Shows `picture`, the host's screen, or nothing. Nothing is kept: the
    /// texture is made from the bytes in memory and replaced by the next.
    pub fn paint(&self, picture: Option<Picture>) {
        let texture = picture.and_then(|picture| {
            let width = i32::try_from(picture.width).ok()?;
            let height = i32::try_from(picture.height).ok()?;
            let bytes = glib::Bytes::from_owned(picture.data);
            Some(gdk::MemoryTexture::new(
                width,
                height,
                gdk::MemoryFormat::R8g8b8a8,
                &bytes,
                picture.stride,
            ))
        });
        self.picture.set_paintable(
            texture
                .as_ref()
                .map(|texture| texture.upcast_ref::<gdk::Paintable>()),
        );
        // What assistive technology can tell of the picture: whether there is one.
        let description = texture.as_ref().map_or_else(
            || "No picture yet.".to_owned(),
            |texture| format!("{} by {} pixels.", texture.width(), texture.height()),
        );
        self.picture
            .update_property(&[accessible::Property::Description(&description)]);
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
            let _ = presses.try_send(press.clone());
        });
        self.column.append(&button);
        button
    }

    /// The screen of hosts: the list, a code to type and Connect.
    fn browsing(&self, hosts: &[Host], note: Option<&'static str>) {
        self.say("Choose the computer that asked for help, then type its code.");
        if let Some(note) = note {
            self.say(note);
        }
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        list.set_widget_name("Hosts");
        self.column.append(&list);
        let entry = gtk4::Entry::builder()
            .name("Code")
            .placeholder_text("Code")
            .halign(gtk4::Align::Center)
            .build();
        entry.update_property(&[accessible::Property::Label("Code")]);
        self.column.append(&entry);
        let connect = gtk4::Button::builder()
            .label("Connect")
            .name("Connect")
            .halign(gtk4::Align::Center)
            .sensitive(false)
            .build();
        connect.update_property(&[accessible::Property::Label("Connect")]);
        let chosen = Rc::new(RefCell::new(None));
        let browse = Browse {
            note,
            list,
            entry: entry.clone(),
            connect: connect.clone(),
            chosen: chosen.clone(),
        };
        let (changed, changed_connect) = (browse.chosen.clone(), connect.downgrade());
        entry.connect_changed(move |entry| {
            if let Some(connect) = changed_connect.upgrade() {
                refresh(&changed, entry, &connect);
            }
        });
        let (presses, entry_of) = (self.presses.clone(), entry.downgrade());
        connect.connect_clicked(move |_| {
            let Some(entry_of) = entry_of.upgrade() else {
                return;
            };
            let id = chosen.borrow().clone();
            let code = entry_of.text();
            if let Some(id) = id.filter(|_| !code.is_empty()) {
                let _ = presses.try_send(Press::Connect {
                    id,
                    code: Code::new(code.to_string()),
                });
            }
            entry_of.set_text("");
        });
        let press = connect.downgrade();
        entry.connect_activate(move |_| {
            if let Some(press) = press.upgrade().filter(|press| press.is_sensitive()) {
                press.emit_clicked();
            }
        });
        self.column.append(&connect);
        browse.fill(hosts);
        *self.browse.borrow_mut() = Some(browse);
    }

    fn say(&self, text: &str) {
        self.column.append(&status("Assist status", text));
    }

    /// The line that stays while the helper has control.
    fn control_line(&self, helper: &Helper) {
        let line = status("Control status", "The helper can control this computer");
        line.add_css_class("title-4");
        line.add_css_class("warning");
        self.column.append(&line);
        self.helper(helper);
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
        if let Screen::Browsing { hosts, note } = screen {
            // The list changes under the person's hands: only it is redrawn.
            let browse = self.browse.borrow();
            if let Some(browse) = browse.as_ref().filter(|browse| browse.note == *note) {
                browse.fill(hosts);
                return;
            }
        }
        if !matches!(screen, Screen::Browsing { .. }) {
            *self.browse.borrow_mut() = None;
        }
        if !matches!(screen, Screen::Viewing(_)) {
            self.paint(None);
        }
        self.window.set_default_widget(None::<&gtk4::Widget>);
        while let Some(child) = self.column.first_child() {
            self.column.remove(&child);
        }
        let safe = match screen {
            Screen::Start => {
                self.say("Ask someone on your local network for help, or help someone who asks.");
                let safe = self.button("Invite a helper", Press::Invite);
                self.button("Help someone", Press::Help);
                Some(safe)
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
            Screen::ControlPrompt(helper) => {
                self.say("This person asks to control your computer:");
                self.helper(helper);
                self.say(
                    "They will be able to type and click as you. \
                     The system then asks you once more.",
                );
                hold_back(&self.button("Allow control", Press::AllowControl));
                Some(self.button("Refuse", Press::Refuse))
            }
            Screen::AllowingControl(helper) => {
                self.say("Waiting for the system to allow control…");
                self.helper(helper);
                Some(self.button("End", Press::End))
            }
            Screen::Controlled(helper) => {
                self.control_line(helper);
                let safe = self.button("Stop control", Press::StopControl);
                self.button("End", Press::End);
                Some(safe)
            }
            Screen::StoppingControl(helper) => {
                self.control_line(helper);
                self.say("Stopping control…");
                Some(self.button("End", Press::End))
            }
            Screen::Ending => {
                self.say("Ending…");
                None
            }
            Screen::Searching => {
                self.say("Looking for computers that ask for help…");
                None
            }
            Screen::Browsing { hosts, note } => {
                self.browsing(hosts, *note);
                Some(self.button("Cancel", Press::Cancel))
            }
            Screen::Pairing => {
                self.say("Connecting…");
                Some(self.button("Cancel", Press::Cancel))
            }
            Screen::Viewing(helper) => {
                self.say("You are watching the screen of:");
                self.helper(helper);
                self.column.append(&self.picture);
                Some(self.button("End", Press::End))
            }
            Screen::Leaving(_) => {
                self.say("Stopping…");
                None
            }
            Screen::Over(why) => {
                self.say(why);
                let safe = self.button("Invite a helper", Press::Invite);
                self.button("Help someone", Press::Help);
                Some(safe)
            }
            Screen::Closed => {
                self.say(CLOSED);
                None
            }
        };
        *self.shown.borrow_mut() = Some(screen.clone());
        if let Some(button) = safe {
            button.set_receives_default(true);
            self.window.set_default_widget(Some(&button));
            button.grab_focus();
        }
    }
}
