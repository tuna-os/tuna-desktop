//! The installed apps for the files shared with the GTK shell, which has a `live_apps.rs` that
//! reads them itself. Runa reads them on a thread and puts them in here.

use std::cell::{Ref, RefCell};
use std::rc::Rc;

use tuna_shell_host::apps::{AppEntry, AppProvider};

pub struct LiveApps {
    apps: RefCell<AppProvider>,
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
}

impl LiveApps {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            apps: RefCell::new(AppProvider::new(Vec::new())),
            listeners: RefCell::default(),
        })
    }

    pub fn get(&self) -> Ref<'_, AppProvider> {
        self.apps.borrow()
    }

    /// `blocked` are installed too, but not to be offered.
    pub fn set(&self, apps: Vec<AppEntry>, blocked: Vec<AppEntry>) {
        *self.apps.borrow_mut() = AppProvider::with_unlisted(apps, blocked);
        let listeners = self.listeners.borrow().clone();
        listeners.iter().for_each(|f| f());
    }

    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.listeners.borrow_mut().push(Rc::new(f));
    }
}
