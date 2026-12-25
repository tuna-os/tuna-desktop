//! A RemoteDesktop session's keymap on the seat (mutter's
//! `meta_backend_set_keymap`), and the way back to the user's.
//!
//! Stricter than mutter, which keeps a session's keymap after the session
//! ends: here it lasts no longer than the session and never reaches the
//! lock screen.

use super::*;
use crate::mutter::remote_keymap::{KeymapChange, KeymapError};
use smithay::input::keyboard::{xkb, Layout};

#[derive(Default)]
pub(super) struct RemoteKeymap {
    /// The override, while a session's keymap is on the seat.
    pub(super) held: Option<Held>,
    /// The latest user keyboard settings, applied or deferred.
    pub(super) user: Option<tuna_shell_control::InputSettings>,
}

pub(super) struct Held {
    session_id: u64,
    /// `lock-keymap`: local settings and layout switching wait.
    pub(super) locked: bool,
    /// The keymap on the seat before, for a session with no settings yet.
    before: String,
    /// The user's layout, restored with their keymap.
    pub(super) layout: u32,
}

impl WindowManager {
    /// The session whose keymap is on the seat.
    pub fn remote_keymap_session(&self) -> Option<u64> {
        self.remote_keymap.held.as_ref().map(|held| held.session_id)
    }

    /// Bumped for every keymap the seat is given.
    pub fn keymap_generation(&self) -> u64 {
        self.keymap_generation
    }

    /// The active layout's name, for `CurrentKeymap`.
    pub fn active_layout_name(&self, state: &mut State) -> Option<String> {
        let keyboard = self.keyboard.clone()?;
        keyboard.with_xkb_state(state, |context| {
            let xkb = context.xkb().lock().ok()?;
            Some(xkb.layout_name(xkb.active_layout()).to_owned())
        })
    }

    /// Session `session_id`'s `SetKeymap` or `SetKeymapLayoutIndex`. An
    /// error leaves the seat as it was.
    pub fn change_remote_keymap(
        &mut self,
        state: &mut State,
        session_id: u64,
        change: KeymapChange,
    ) -> Result<(), KeymapError> {
        let locked_by_other = self
            .remote_keymap
            .held
            .as_ref()
            .is_some_and(|held| held.locked && held.session_id != session_id);
        match change {
            KeymapChange::Reset => {
                if locked_by_other {
                    return Err(KeymapError::LockedByOther);
                }
                self.release_remote_keymap(state, None);
            }
            KeymapChange::Set {
                keymap,
                layout,
                lock,
            } => {
                if locked_by_other {
                    return Err(KeymapError::LockedByOther);
                }
                let (before, user_layout) = match &self.remote_keymap.held {
                    Some(held) => (held.before.clone(), held.layout),
                    None => (
                        seat_keymap(self.keyboard.as_ref(), state).ok_or(KeymapError::Denied)?,
                        self.locked_layout(state).map_or(0, |(locked, _)| locked),
                    ),
                };
                self.replace_keymap(state, keymap, layout)?;
                self.remote_keymap.held = Some(Held {
                    session_id,
                    locked: lock,
                    before,
                    layout: user_layout,
                });
            }
            KeymapChange::Layout(index) => {
                if self.remote_keymap_session() != Some(session_id) {
                    return Err(KeymapError::NotCurrent);
                }
                let layouts = self.locked_layout(state).map_or(0, |(_, layouts)| layouts);
                if index >= layouts {
                    return Err(KeymapError::LayoutRange);
                }
                self.lock_layout(state, index);
            }
        }
        Ok(())
    }

    /// Put the user's configured keymap and layout back if `session`'s (or,
    /// for `None`, any session's) keymap is on the seat. Returns whether
    /// one was.
    pub fn release_remote_keymap(&mut self, state: &mut State, session: Option<u64>) -> bool {
        if session.is_some() && self.remote_keymap_session() != session {
            return false;
        }
        let Some(held) = self.remote_keymap.held.take() else {
            return false;
        };
        let generation = self.keymap_generation;
        if let Some(settings) = self.remote_keymap.user.clone() {
            self.apply_keyboard_settings(state, &settings);
        }
        // No settings, or ones xkb refuses: the keymap from before.
        if generation == self.keymap_generation {
            if let Err(error) = self.replace_keymap(state, held.before, held.layout) {
                eprintln!("tuna-compositor: keymap not restored: {error:?}");
            }
        }
        self.restore_keymap_layout(state, held.layout);
        true
    }

    /// Lock the user's layout after their keymap returned.
    pub(super) fn restore_keymap_layout(&mut self, state: &mut State, layout: u32) {
        let layouts = self.locked_layout(state).map_or(0, |(_, layouts)| layouts);
        let layout = if layout < layouts { layout } else { 0 };
        self.lock_layout(state, layout);
        self.shell_layout = layout;
    }

    fn lock_layout(&mut self, state: &mut State, index: u32) {
        if let Some(keyboard) = self.keyboard.clone() {
            keyboard.with_xkb_state(state, |mut context| context.set_layout(Layout(index)));
        }
    }

    /// `keymap` on the seat at `layout`, Caps Lock and Num Lock kept.
    fn replace_keymap(
        &mut self,
        state: &mut State,
        keymap: String,
        layout: u32,
    ) -> Result<(), KeymapError> {
        let keyboard = self.keyboard.clone().ok_or(KeymapError::Denied)?;
        let locks = keyboard.modifier_state();
        keyboard
            .set_keymap_from_string(state, keymap)
            .map_err(|_| KeymapError::BadKeymap)?;
        keyboard.with_xkb_state(state, |mut context| {
            context.set_layout(Layout(layout));
            context.set_modifier_locked(xkb::MOD_NAME_CAPS, locks.caps_lock);
            context.set_modifier_locked(xkb::MOD_NAME_NUM, locks.num_lock);
        });
        self.keymap_generation = self.keymap_generation.wrapping_add(1);
        Ok(())
    }
}

fn seat_keymap(
    keyboard: Option<&smithay::input::keyboard::KeyboardHandle<State>>,
    state: &mut State,
) -> Option<String> {
    keyboard?.with_xkb_state(state, |context| {
        let xkb = context.xkb().lock().ok()?;
        // SAFETY: stringify under the Xkb mutex; no keymap reference escapes.
        Some(unsafe { xkb.keymap() }.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1))
    })
}
