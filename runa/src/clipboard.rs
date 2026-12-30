//! The clipboard history (`org.tuna.shell.clipboard`), on the session thread.
//!
//! The compositor keeps the history, and decides what goes in it, for how long, and what is
//! secret; the settings tell it the limits. A secret copy arrives here without any text. Its text
//! comes only when the user asks to see it, and goes straight to the open menu ([`Shown`]): the
//! session never has it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gio::prelude::*;
use rune::Pixels;
use tuna_shell_agents::clipboard_consent;
use tuna_shell_control::{ClipItem, ClipboardHistoryAction, Secret};
use tuna_shell_host::control::ControlClient;

use crate::clipboard_rules::{self as rules, should_flash, wire_settings};
use crate::session::Same;

pub use crate::clipboard_rules::{accelerators, settings};

/// How long the button in the top bar is lit after a copy.
pub const FLASH: Duration = Duration::from_millis(rules::FLASH_MS as u64);
/// How long after the last letter a change is kept.
pub const TYPED: Duration = Duration::from_millis(rules::EDIT_DEBOUNCE_MS);

/// One copy, with the small picture of an image.
#[derive(Clone, Debug)]
pub struct Copy {
    pub item: ClipItem,
    pub picture: Option<Pixels>,
}

impl Copy {
    fn new(mut item: ClipItem) -> Self {
        let picture = item.thumbnail.take().map(|t| {
            let size = (t.width.into(), t.height.into());
            // Drawn far smaller than it comes.
            crate::app_icons::with_mips(Pixels::from_rgba(size.0, size.1, t.rgba))
        });
        Self { item, picture }
    }
}

/// What the surfaces draw of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    pub enabled: bool,
    pub now: Option<Same<Copy>>,
    pub history: Vec<Same<Copy>>,
    /// Something was just copied.
    pub lit: bool,
    pub shown: Shown,
}

impl Clip {
    pub fn has(&self, id: u64) -> bool {
        self.history.iter().any(|c| c.item.id == id)
    }
}

type Texts = Vec<(u64, Secret)>;

/// Texts the user asked to see, on their way to the menu that takes them. Prints without them.
#[derive(Clone, Debug, Default)]
pub struct Shown {
    count: u32,
    texts: Arc<Mutex<Texts>>,
}

impl PartialEq for Shown {
    fn eq(&self, other: &Self) -> bool {
        self.count == other.count
    }
}

impl Shown {
    fn put(&mut self, id: u64, text: Secret) {
        self.count = self.count.wrapping_add(1);
        self.lock().push((id, text));
    }

    /// Takes them out. Who has no use for them drops them.
    pub fn take(&self) -> Texts {
        std::mem::take(&mut *self.lock())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Texts> {
        self.texts.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What the menu asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Do(ClipboardHistoryAction),
    /// The text of an entry is being changed to this.
    Type(u64, Secret),
    /// It isn't any more.
    Leave,
}

type Lists = (Vec<String>, Vec<String>);

/// What the compositor was told, each with the connection it was told over.
#[derive(Default)]
struct Told {
    limits: Option<(u64, (bool, u32, u32, u32))>,
    clients: Option<(u64, Lists)>,
}

#[derive(Default)]
pub struct Clipboard {
    settings: Option<gio::Settings>,
    grants: Option<gio::Settings>,
    told: Told,
    /// As it was last sent, to tell a new copy from one that has only aged.
    current: Option<ClipItem>,
    editing: bool,
    typed: Option<(u64, Secret)>,
    pub view: Clip,
    pub flash_timer: Option<glib::SourceId>,
    pub type_timer: Option<glib::SourceId>,
}

impl Clipboard {
    /// `changed` runs when a setting or a permission has changed.
    pub fn new(changed: impl Fn() + Clone + 'static) -> Self {
        let new = Self {
            settings: settings(),
            grants: clipboard_consent::settings(),
            ..Self::default()
        };
        for s in [&new.settings, &new.grants].into_iter().flatten() {
            let changed = changed.clone();
            s.connect_changed(None, move |_, _| changed());
        }
        new
    }

    /// Tells the compositor the limits and who may use the history, when that has changed.
    pub fn follow(&mut self, control: Option<&mut ControlClient>) {
        let limits = wire_settings(self.settings.as_ref());
        self.view.enabled = limits.0;
        self.view.lit &= limits.0;
        let Some(control) = control else {
            return;
        };
        let to = control.connection_generation();
        if self.told.limits != Some((to, limits)) {
            let (enabled, items, age, secret_age) = limits;
            let sent = control.set_clipboard_history(enabled, items, age, secret_age);
            if sent.is_ok() {
                self.told.limits = Some((to, limits));
            }
        }
        let clients = clipboard_consent::read_clients(self.grants.as_ref());
        if self.told.clients.as_ref() != Some(&(to, clients.clone())) {
            let (allowed, denied) = clients.clone();
            if control
                .set_clipboard_history_clients(allowed, denied)
                .is_ok()
            {
                self.told.clients = Some((to, clients));
            }
        }
    }

    /// Takes what the compositor has now. True: the button lights up for a while.
    pub fn update(&mut self, now: Option<ClipItem>, items: Vec<ClipItem>, still: bool) -> bool {
        let old = std::mem::replace(&mut self.current, now.clone());
        let enabled = self.view.enabled;
        let new = should_flash(old.as_ref(), now.as_ref(), enabled, self.editing);
        self.view.now = now.map(|item| Same::new(Copy::new(item)));
        self.view.history = items.into_iter().map(|i| Same::new(Copy::new(i))).collect();
        self.view.lit |= new && !still;
        new && !still
    }

    pub fn reveal(&mut self, id: u64, text: Secret) {
        self.view.shown.put(id, text);
    }

    /// What is locked shows nothing.
    pub fn lock(&mut self) {
        self.view.shown.take();
        self.view.lit = false;
    }

    /// Does what the menu asks. True: there is something to [`Self::keep`] in a while.
    pub fn ask(&mut self, request: Request, control: &mut ControlClient) -> bool {
        match request {
            Request::Type(id, text) => {
                self.typed = Some((id, text));
                return true;
            }
            Request::Leave => {
                self.keep(control);
                self.editing = false;
            }
            Request::Do(action) => {
                self.keep(control);
                self.editing |= matches!(action, ClipboardHistoryAction::PrepareEdit { .. });
                let _ = control.clipboard_history(action);
            }
        }
        false
    }

    /// Keeps what was typed.
    pub fn keep(&mut self, control: &mut ControlClient) {
        if let Some((id, text)) = self.typed.take() {
            let text = text.into_text();
            let _ = control.clipboard_history(ClipboardHistoryAction::Edit { id, text });
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use tuna_shell_control::{ClipKind, ClipThumbnail};

    pub fn item(id: u64, kind: ClipKind, preview: &str) -> ClipItem {
        ClipItem {
            id,
            kind,
            preview: preview.into(),
            copied_at: 100 + id as i64,
            thumbnail: None,
        }
    }

    fn on() -> Clipboard {
        let mut c = Clipboard::default();
        c.view.enabled = true;
        c
    }

    #[test]
    fn a_new_copy_lights_the_button_and_an_old_one_does_not() {
        let mut c = on();
        let a = item(1, ClipKind::Text, "alpha");
        assert!(c.update(Some(a.clone()), vec![a.clone()], false));
        assert!(c.view.lit);
        c.view.lit = false;
        assert!(!c.update(Some(a.clone()), vec![a.clone()], false));
        let aged = ClipItem { id: 0, ..a };
        assert!(!c.update(Some(aged), Vec::new(), false));
        let b = item(2, ClipKind::Text, "beta");
        assert!(!c.update(Some(b), Vec::new(), true), "nothing moves");
        assert!(!c.view.lit);
        c.editing = true;
        let own = item(3, ClipKind::Text, "beta, changed");
        assert!(!c.update(Some(own), Vec::new(), false), "the user's own");
    }

    #[test]
    fn a_secret_has_no_text_in_the_session() {
        let mut c = on();
        let secret = item(4, ClipKind::Sensitive, "");
        c.update(Some(secret.clone()), vec![secret], false);
        let before = c.view.clone();
        c.reveal(4, Secret("hunter2".into()));
        assert_ne!(before, c.view, "the menu hears of it");
        assert!(!format!("{:?}", c.view).contains("hunter2"));
        // Every copy of the session has the same one, and it is gone once it was taken.
        let taken = before.shown.take();
        assert_eq!(taken, [(4, Secret("hunter2".into()))]);
        assert!(c.view.shown.take().is_empty());
        c.reveal(4, Secret("hunter2".into()));
        c.lock();
        assert!(before.shown.take().is_empty());
        let typed = Request::Type(4, Secret("hunter2".into()));
        assert!(!format!("{typed:?}").contains("hunter2"));
    }

    #[test]
    fn pictures_come_with_their_copy() {
        let mut c = on();
        let mut picture = item(5, ClipKind::Image, "");
        picture.thumbnail = ClipThumbnail::new(1, 1, vec![1, 2, 3, 255]);
        c.update(None, vec![picture, item(6, ClipKind::Text, "a")], false);
        let has: Vec<bool> = c.view.history.iter().map(|c| c.picture.is_some()).collect();
        assert_eq!(has, [true, false]);
        assert!(c.view.has(5) && !c.view.has(7));
    }

    #[test]
    fn without_the_setting_there_is_no_history_and_no_key() {
        let mut c = Clipboard::default();
        c.follow(None);
        assert!(!c.view.enabled);
        assert!(accelerators(None).is_empty());
        let a = item(1, ClipKind::Text, "alpha");
        assert!(!c.update(Some(a), Vec::new(), false));
    }
}
