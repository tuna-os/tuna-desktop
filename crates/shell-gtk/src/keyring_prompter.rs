//! The GTK shell's end of the keyring prompter: the service is
//! `tuna_shell_agents::keyring_prompter`; this shows its prompts in
//! [`crate::keyring_dialog`].

use std::rc::Rc;

use gtk4 as gtk;
use gtk4::gio;

#[cfg(test)]
pub use tuna_shell_agents::keyring_prompter::Props;
pub use tuna_shell_agents::keyring_prompter::{Event, Kind, Prompter, Surface, View};

use crate::keyring_dialog::KeyringDialog;

impl Surface for KeyringDialog {
    fn show(&self, view: &View) {
        KeyringDialog::show(self, view);
    }

    fn close(&self) {
        KeyringDialog::close(self);
    }
}

/// Own `org.gnome.keyring.SystemPrompter` on the session bus and serve it
/// with the shell's dialog. Does nothing when the name already has an
/// owner.
pub fn start(app: &gtk::Application) -> Rc<Prompter> {
    let app = app.clone();
    let me = Prompter::new(Box::new(move |on_event| {
        KeyringDialog::new(&app, on_event) as Rc<dyn Surface>
    }));
    let owner = me.clone();
    gio::bus_get(
        gio::BusType::Session,
        gio::Cancellable::NONE,
        move |conn| match conn {
            Ok(conn) => owner.own(&conn),
            Err(e) => eprintln!("tuna-shell-gtk: keyring prompter: no session bus: {e}"),
        },
    );
    me
}
