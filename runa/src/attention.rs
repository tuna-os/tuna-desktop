//! Windows that ask for attention, as the GTK shell's `window_attention.rs` wants to know them: it
//! says that they are ready.

use tuna_shell_host::apps::AppEntry;

use crate::session::Session;
use crate::window_attention::{Source, WindowView};
use crate::words::ptr;

pub fn windows(s: &Session) -> Vec<WindowView> {
    let all = s.windows.iter().map(|w| WindowView {
        id: w.id,
        title: w.title.clone(),
        app_id: w.app.clone(),
        focused: w.focused,
    });
    all.collect()
}

/// The app a window belongs to, by its desktop entry or what it calls itself.
pub fn source(entries: &[AppEntry], app: Option<&str>) -> Source {
    let entry = app.and_then(|id| entries.iter().find(|e| e.app_id == id));
    let name = entry.map(|e| e.name.as_str()).filter(|n| !n.is_empty());
    let name = name.or(app.filter(|id| !id.is_empty()));
    let icon = entry.and_then(|e| e.icon.clone());
    Source {
        name: name.map_or_else(|| ptr("program", "Unknown"), str::to_owned),
        icon: icon.unwrap_or_else(|| "application-x-executable".into()),
        desktop_id: entry.map(|e| e.app_id.clone()).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use tuna_shell_host::notifications::NotificationCenter;

    use super::*;
    use crate::launcher::tests::entry;
    use crate::notify::NotifyUi;
    use crate::tests::session;
    use crate::window_attention::WindowAttention;

    #[test]
    fn a_window_is_ready_until_it_is_looked_at() {
        let _one = crate::test_dispatch_guard();
        let context = glib::MainContext::default();
        let _owner = context.acquire().unwrap();
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let notify = NotifyUi::new(center.clone(), || {});
        let activated = Rc::<RefCell<Vec<u64>>>::default();
        let attention = WindowAttention::new(notify.clone(), {
            let activated = activated.clone();
            Rc::new(move |id| activated.borrow_mut().push(id))
        });
        let entries = [entry("editor", "Text Editor")];
        let mut s = session();
        let sync = |s: &Session| attention.sync(&windows(s), &|app| source(&entries, app));
        let said = || {
            let center = center.lock().unwrap();
            let all = center.history().iter();
            let all = all.map(|n| (n.id, n.summary().to_owned(), n.body().to_owned()));
            all.collect::<Vec<_>>()
        };
        // The first window has the focus.
        attention.update(1, true, false);
        attention.update(2, true, false);
        sync(&s);
        let all = said();
        let [(id, title, body)] = all.as_slice() else {
            panic!("one notification, not {}", all.len());
        };
        assert_eq!(
            (title.as_str(), body.as_str()),
            ("Text Editor", "“Two” is ready")
        );
        notify.chosen(*id, "default");
        while context.iteration(false) {}
        assert_eq!(*activated.borrow(), [2]);
        assert!(said().is_empty());

        // Going to the window does as well.
        attention.update(2, false, false);
        attention.update(2, true, false);
        sync(&s);
        assert_eq!(said().len(), 1);
        s.windows[0].focused = false;
        s.windows[1].focused = true;
        sync(&s);
        assert!(said().is_empty());
    }

    #[test]
    fn a_window_without_an_entry_is_called_what_it_says() {
        let source = |app| source(&[], app);
        assert_eq!(source(Some("xterm")).name, "xterm");
        assert_eq!(source(None).name, "Unknown");
        assert_eq!(source(Some("xterm")).desktop_id, "");
    }
}
