//! GNOME 51's on-screen keyboard manager (gnome-shell 51.0
//! `js/ui/keyboard.js` `KeyboardManager`, #349). The keyboard itself is
//! `tuna-osk`'s, and so is the session keyboard
//! ([`SessionKeyboard`]), which the greeter shares in GNOME Initial
//! Setup's session.
//!
//! [`Osk`] follows `screen-keyboard-enabled` and the compositor's
//! touch-mode auto-show, the current input source (the layout group) and
//! the compositor's input-method focus. The session keyboard is a layer
//! surface that never takes the keyboard, so the text field keeps focus
//! while keys are pressed; it types through the compositor (`OskInput`,
//! `KeyboardController`). On the lock screen each lock window embeds its
//! own [`PromptKeyboard`], opened by the unlock prompt's focus
//! (`_onKeyFocusChanged`), which edits only that prompt: nothing typed
//! there reaches the compositor or the session, and nothing of the
//! session is drawn.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4 as gtk;
use gtk4::gio;
use gtk4::prelude::*;
use tuna_osk::prompt::PromptKeyboard;
use tuna_osk::session::{SessionKeyboard, A11Y_APPLICATIONS_SCHEMA, SHOW_KEYBOARD};
use tuna_osk::view::Languages;
use tuna_shell_control::{OskGesturePhase, OskInput, TextFieldFocus};

use crate::input_sources::InputSources;

/// `KeyboardManager`.
pub struct Osk {
    settings: Option<gio::Settings>,
    sources: Rc<InputSources>,
    session: Rc<SessionKeyboard>,
    locks: RefCell<Vec<Weak<PromptKeyboard>>>,
}

impl Osk {
    /// `send` types into the focused client through the compositor.
    pub fn new(sources: Rc<InputSources>, send: Rc<dyn Fn(OskInput)>) -> Rc<Self> {
        // The extended-key and language popups are FULL BoxPointers
        // (keyboard.js:289,1462): open and close as the panel menus do.
        tuna_osk::view::set_popover_factory(crate::transient::MenuPopover::new_popover);
        let settings = crate::settings(A11Y_APPLICATIONS_SCHEMA).filter(|s| {
            s.settings_schema()
                .is_some_and(|schema| schema.has_key(SHOW_KEYBOARD))
        });
        let languages: Rc<dyn Languages> = sources.clone();
        let session = SessionKeyboard::new(
            &sources.current_id(),
            Some(languages),
            send,
            Rc::new(|| crate::motion::current().animations_enabled()),
        );
        let osk = Rc::new(Self {
            settings,
            sources: sources.clone(),
            session,
            locks: RefCell::new(Vec::new()),
        });
        if let Some(settings) = &osk.settings {
            let weak = Rc::downgrade(&osk);
            settings.connect_changed(Some(SHOW_KEYBOARD), move |settings, key| {
                if let Some(osk) = weak.upgrade() {
                    osk.session.set_setting(settings.boolean(key));
                    osk.sync_locks();
                }
            });
            osk.session.set_setting(settings.boolean(SHOW_KEYBOARD));
        }
        {
            let weak = Rc::downgrade(&osk);
            sources.connect_changed(Rc::new(move || {
                if let Some(osk) = weak.upgrade() {
                    osk.group_changed();
                }
            }));
        }
        osk
    }

    /// `_syncEnabled`: `screen-keyboard-enabled` or touch-mode auto-show.
    pub fn enabled(&self) -> bool {
        self.session.enabled()
    }

    /// The lock screen's keyboards follow the same enablement.
    fn sync_locks(&self) {
        let enabled = self.enabled();
        for lock in self.lock_keyboards() {
            lock.set_enabled(enabled);
        }
    }

    fn lock_keyboards(&self) -> Vec<Rc<PromptKeyboard>> {
        let mut locks = self.locks.borrow_mut();
        locks.retain(|lock| lock.strong_count() > 0);
        locks.iter().filter_map(Weak::upgrade).collect()
    }

    fn group_changed(&self) {
        let group = self.sources.current_id();
        self.session.set_group(&group);
        for lock in self.lock_keyboards() {
            lock.set_group(&group);
        }
    }

    /// The compositor's `OnScreenKeyboard`: input-method focus, the
    /// input-panel request and touch-mode auto-show.
    pub fn update(self: &Rc<Self>, focus: Option<TextFieldFocus>, show: bool, touch_auto: bool) {
        let before = self.enabled();
        self.session.update(focus, show, touch_auto);
        if self.enabled() != before {
            self.sync_locks();
        }
    }

    /// The compositor's `HideInputPanel`: the focused text input asked to
    /// hide the input panel (input-panel OFF).
    pub fn hide_panel(self: &Rc<Self>) {
        self.session.hide_panel();
    }

    /// The compositor's `OskAutoShift`: the shift level GNOME's
    /// `_updateLevelFromHints` reads from the field's surrounding text.
    pub fn auto_shift(self: &Rc<Self>, shift: Option<bool>) {
        self.session.auto_shift(shift);
    }

    /// The session locked or unlocked: the session keyboard never shows
    /// over the lock screen.
    pub fn set_locked(self: &Rc<Self>, locked: bool) {
        self.session.set_locked(locked);
    }

    /// The compositor's `OskGesture`: `KeyboardManager`'s bottom drag
    /// gesture handlers; nothing while the keyboard is disabled.
    pub fn gesture(self: &Rc<Self>, phase: OskGesturePhase) {
        self.session.gesture(phase);
    }

    /// A lock window's keyboard for its unlock prompt: `prompt` yields the
    /// entry currently asking (hidden or visible, authPrompt.js
    /// `updateEntry`), or `None` once the prompt is gone.
    pub fn lock_keyboard(
        self: &Rc<Self>,
        prompt: Rc<dyn Fn() -> Option<gtk::Editable>>,
    ) -> Rc<PromptKeyboard> {
        let languages: Rc<dyn Languages> = self.sources.clone();
        let lock = PromptKeyboard::new(
            &self.sources.current_id(),
            Some(languages),
            prompt,
            self.enabled(),
        );
        self.locks.borrow_mut().push(Rc::downgrade(&lock));
        lock
    }
}
