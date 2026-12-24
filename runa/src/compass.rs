//! The windows for Compass and other launchers that the user allows them
//! (`org.tunaos.compass.Shell.Windows`). Who may call is [`compass_windows`]'s; this does what an
//! allowed one asks for.

use gio::prelude::*;
use tuna_shell_host::control::ControlClient;

use crate::client_grants::{self, WINDOWS};
use crate::compass_windows::{Backend, Window, Workspace, from_model};

type Use<'a> = &'a mut dyn FnMut(&mut ControlClient);

pub struct Windows {
    /// Lends the connection to the compositor. False: there is none, or it is in use.
    pub control: Box<dyn Fn(Use<'_>) -> bool>,
    /// Asks the user about an app.
    pub ask: Box<dyn Fn(&str)>,
    pub names: Option<gio::Settings>,
}

/// The names the user gives workspaces.
pub fn names() -> Option<gio::Settings> {
    let names = crate::settings("org.gnome.desktop.wm.preferences");
    names.filter(|s| crate::core::has(s, "workspace-names"))
}

impl Backend for Windows {
    fn locked(&self) -> bool {
        let mut locked = true;
        (self.control)(&mut |c| locked = c.locked());
        locked
    }

    fn snapshot(&self) -> (Vec<Window>, Vec<Workspace>) {
        let names = self.names.as_ref().map(|s| s.strv("workspace-names"));
        let names: Vec<String> = names.into_iter().flatten().map(Into::into).collect();
        let mut all = Default::default();
        (self.control)(&mut |c| all = from_model(c.model(), c.workspace_infos(), &names));
        all
    }

    fn activate_window(&self, id: u32) {
        (self.control)(&mut |c| _ = c.activate_window(id.into()));
    }

    fn close_window(&self, id: u32) {
        (self.control)(&mut |c| {
            if c.model().windows().iter().any(|w| w.id == u64::from(id)) {
                let _ = c.close_window(id.into());
            }
        });
    }

    fn activate_workspace(&self, index: usize) {
        (self.control)(&mut |c| {
            if let Some(id) = c.model().workspaces().get(index).copied() {
                let _ = c.focus_workspace(id);
            }
        });
    }

    fn grants(&self) -> (Vec<String>, Vec<String>) {
        client_grants::read_clients(client_grants::settings(WINDOWS).as_ref(), WINDOWS)
    }

    fn ask(&self, app_id: &str) {
        (self.ask)(app_id);
    }

    /// The core takes every question away when the session is locked.
    fn dismiss_prompt(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_the_compositor_it_is_as_locked() {
        let windows = Windows {
            control: Box::new(|_| false),
            ask: Box::new(|_| {}),
            names: None,
        };
        assert!(windows.locked());
        assert_eq!(windows.snapshot(), (Vec::new(), Vec::new()));
    }
}
