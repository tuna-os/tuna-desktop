//! Notifications of the shell itself, for the GTK shell's files that send some: as much of its
//! `notify.rs` as they need.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

use gio::prelude::*;
use tuna_shell_host::apps::{self, AppEntry};
use tuna_shell_host::notifications::{NotificationAction, NotificationCenter, Urgency};

use crate::words::{fill, tr};

pub fn desktop_app(id: &str) -> Option<AppEntry> {
    let files = apps::default_app_dirs();
    let mut files = files.iter().map(|dir| dir.join(format!("{id}.desktop")));
    apps::entry_from_file(&files.find(|path| path.is_file())?)
}

pub fn source_icon(icon: &str) -> Option<gio::Icon> {
    match icon {
        "" => None,
        path if path.starts_with('/') => {
            Some(gio::FileIcon::new(&gio::File::for_path(path)).upcast())
        }
        name => Some(gio::ThemedIcon::new(name).upcast()),
    }
}

type Does = Rc<dyn Fn()>;

/// What the shell has said, and what choosing something there does.
pub struct NotifyUi {
    center: Arc<Mutex<NotificationCenter>>,
    /// May be called while anything is in use.
    changed: Box<dyn Fn()>,
    does: RefCell<HashMap<u64, Vec<(String, Does)>>>,
}

impl NotifyUi {
    pub fn new(center: Arc<Mutex<NotificationCenter>>, changed: impl Fn() + 'static) -> Rc<Self> {
        Rc::new(Self {
            center,
            changed: Box::new(changed),
            does: RefCell::default(),
        })
    }

    fn center(&self) -> MutexGuard<'_, NotificationCenter> {
        self.center.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn post(&self, app: &str, icon: &str, title: &str, body: &str) {
        self.post_with_actions(app, icon, title, body, &[], Urgency::Normal, None);
    }

    /// Drop a confirmation of ours with its banner.
    pub fn transient(&self, id: u64) {
        self.center().set_transient(id);
        (self.changed)();
    }

    /// Says that the app called `name` did not start, and why, as GNOME does.
    pub fn launch_failed(&self, name: &str, why: &std::io::Error) {
        let title = fill("Failed to launch “%s”", &[name]);
        let icon = "emblem-system-symbolic";
        let (app, why) = (tr("System"), why.to_string());
        // The number that Rust adds says nothing to the user.
        let why = why.split(" (os error ").next().unwrap_or_default();
        let id = self.post_with_actions(&app, icon, &title, why, &[], Urgency::Normal, None);
        id.into_iter().for_each(|id| self.transient(id));
    }

    /// `actions`: `(key, label)`. The one called `default` is for a click on all of it.
    #[allow(clippy::too_many_arguments)]
    pub fn post_with_actions(
        &self,
        app: &str,
        icon: &str,
        title: &str,
        body: &str,
        actions: &[(String, String)],
        urgency: Urgency,
        replaces: Option<u64>,
    ) -> Option<u64> {
        let actions = actions.iter().map(|(id, label)| NotificationAction {
            id: id.clone(),
            label: label.clone(),
        });
        let id = {
            let mut center = self.center();
            let id = center.notify(app, title, body, actions.collect(), urgency, replaces);
            center.set_source(id, icon, "");
            id
        };
        (self.changed)();
        Some(id)
    }

    /// Says it for an app, whose own settings decide how it is shown.
    pub fn post_for_app(
        &self,
        desktop_id: &str,
        app: &str,
        icon: &str,
        title: &str,
        body: &str,
    ) -> Option<u64> {
        let default = NotificationAction {
            id: "default".into(),
            label: String::new(),
        };
        let actions = vec![default];
        let id = self
            .center()
            .notify_for_app(desktop_id, app, icon, title, body, actions);
        (self.changed)();
        Some(id)
    }

    /// Whether it is still listed, and nothing of it was chosen.
    pub fn is_live(&self, id: u64) -> bool {
        self.center().history().iter().any(|n| n.id == id)
    }

    /// Changes what one says, without a new banner.
    pub fn retext(&self, id: u64, title: &str, body: &str) {
        self.center().retext(id, title, body);
        (self.changed)();
    }

    pub fn remove_notification(&self, id: u64) {
        self.drop_notification_actions(id);
        self.center().remove(id);
        (self.changed)();
    }

    pub fn on_notification_action(&self, id: u64, action: &str, does: Does) {
        let mut all = self.does.borrow_mut();
        {
            // The user takes notifications away without this hearing of it.
            let center = self.center();
            let there = || center.history().iter().chain(center.hidden());
            all.retain(|id, _| there().any(|n| n.id == *id));
        }
        let of = all.entry(id).or_default();
        of.retain(|(key, _)| key != action);
        of.push((action.to_owned(), does));
    }

    /// Whether choosing `action` of this one would still do something.
    pub fn runs(&self, id: u64, action: &str) -> bool {
        let all = self.does.borrow();
        let of = all.get(&id);
        of.is_some_and(|of| of.iter().any(|(key, _)| key == action))
    }

    pub fn drop_notification_actions(&self, id: u64) {
        self.does.borrow_mut().remove(&id);
    }

    /// The user chose something of a notification. Of the shell's own, that is done soon, and the
    /// notification goes, as in GNOME.
    pub fn chosen(&self, id: u64, action: &str) {
        let does = self.does.borrow().get(&id).and_then(|all| {
            let found = all.iter().find(|(key, _)| key == action);
            found.map(|(_, does)| does.clone())
        });
        if let Some(does) = does {
            self.remove_notification(id);
            glib::idle_add_local_once(move || does());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn an_app_that_did_not_start_is_told_of_until_its_banner_goes() {
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let ui = NotifyUi::new(center.clone(), || {});
        ui.launch_failed(
            "100%s Maps",
            &std::io::Error::from_raw_os_error(libc::ENOENT),
        );
        let id = {
            let center = center.lock().unwrap();
            assert_eq!(center.history().len(), 1);
            let told = &center.history()[0];
            assert_eq!(told.summary(), "Failed to launch “100%s Maps”");
            assert_eq!(told.body(), "No such file or directory");
            told.id
        };
        center.lock().unwrap().dismiss(id).unwrap();
        assert!(!ui.is_live(id));
    }

    #[test]
    fn what_is_chosen_is_done_once_and_its_notification_goes() {
        let _one = crate::test_dispatch_guard();
        let context = glib::MainContext::default();
        let _owner = context.acquire().unwrap();
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let changes = Rc::new(Cell::new(0));
        let ui = NotifyUi::new(center.clone(), {
            let changes = changes.clone();
            move || changes.set(changes.get() + 1)
        });
        let count = |n: &Rc<Cell<u32>>| -> Does {
            let n = n.clone();
            Rc::new(move || n.set(n.get() + 1))
        };
        let (open, eject) = (Rc::default(), Rc::default());
        let post = || {
            let actions = ["default", "eject"].map(|key| (key.to_owned(), key.to_owned()));
            let id = ui.post_with_actions("System", "", "t", "b", &actions, Urgency::Normal, None);
            let id = id.unwrap();
            ui.on_notification_action(id, "default", count(&open));
            ui.on_notification_action(id, "eject", count(&eject));
            id
        };
        let settle = || while context.iteration(false) {};
        let listed = || center.lock().unwrap().history().len();

        let first = post();
        assert_eq!((listed(), changes.get()), (1, 1));
        ui.chosen(first, "nothing");
        assert_eq!(listed(), 1);
        ui.chosen(first, "eject");
        ui.chosen(first, "default");
        settle();
        assert_eq!((open.get(), eject.get(), listed()), (0, 1, 0));

        // One that is posted again in its place does what was said last.
        let replaced = post();
        ui.on_notification_action(replaced, "default", count(&eject));
        assert!(ui.is_live(replaced));
        ui.chosen(replaced, "default");
        settle();
        assert_eq!((open.get(), eject.get(), listed()), (0, 2, 0));
        assert!(!ui.is_live(replaced));

        // One that the user closed isn't kept for good.
        let closed = post();
        center.lock().unwrap().remove(closed);
        let last = post();
        assert_eq!(ui.does.borrow().keys().collect::<Vec<_>>(), [&last]);
        ui.remove_notification(last);
        ui.chosen(last, "default");
        settle();
        assert_eq!((open.get(), listed()), (0, 0));
    }
}
