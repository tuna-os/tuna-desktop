//! The runtime's side of GNOME's on-screen keyboard (#349): publish the
//! input-method focus to the shell, and type what the shell's keyboard
//! sends as gnome-shell 51's `KeyboardController` does.

use smithay::input::keyboard::xkb;
use tuna_shell_control::OskInput;

use crate::osk::{keysyms_for, level_modifier, pick_keycode};
use crate::osk_text::{DeleteLoop, DeleteOp, KeyRepeat};

use super::Runtime;

/// One keysym the keyboard holds down: its key and the level modifier
/// pressed around it, both in evdev codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Held {
    keysym: u32,
    key: u32,
    modifier: Option<u32>,
}

/// Keys the on-screen keyboard holds (mutter's per-device button count).
#[derive(Debug, Default)]
pub(super) struct RuntimeOsk {
    held: Vec<Held>,
    /// The delete key held down (`toggleDelete`, #1201).
    delete: DeleteLoop,
    /// The text inputs' focus epoch the delete key last saw.
    delete_focus: u64,
}

/// `Clutter.KEY_BackSpace`.
const KEY_BACKSPACE: u32 = 0xff08;

/// gnome-shell 51 keyboard.js `KEYBOARD_ANIMATION_TIME`.
const KEYBOARD_ANIMATION_TIME_MS: f64 = 150.0;

impl Runtime {
    /// Hand the shell what its keyboard follows: the focused field (none
    /// while locked, so nothing about the session leaks to the lock
    /// screen), a pending input-panel request and touch-mode auto-show.
    pub(super) fn publish_on_screen_keyboard(&mut self) {
        let locked = self.is_locked();
        let (field, panel) = self.state.on_screen_keyboard(locked);
        #[allow(unused_mut)]
        let mut touch_auto = false;
        #[cfg(feature = "drm")]
        if let super::Backend::Drm(drm) = &self.backend {
            touch_auto = drm.touch_mode().auto();
        }
        self.control
            .set_on_screen_keyboard(field, panel, touch_auto);
        let focus = self
            .state
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus());
        // GNOME's Shift decision from the field's surrounding text,
        // never the text itself (#1201); nothing while locked.
        let inputs = &self.state.protocols.text_inputs;
        let shift = if locked {
            None
        } else {
            inputs.auto_shift(focus.as_ref())
        };
        self.control.set_osk_auto_shift(inputs.revision(), shift);
        self.osk_delete_tick(focus.as_ref());
        self.slide_window_for_keyboard(focus.as_ref(), locked);
    }

    /// The held delete key's loop: a new focus stops it, a text update
    /// arms the next deletion, and a due one runs.
    fn osk_delete_tick(
        &mut self,
        focus: Option<&smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
    ) {
        let inputs = &mut self.state.protocols.text_inputs;
        let epoch = inputs.focus_epoch();
        if std::mem::replace(&mut self.osk.delete_focus, epoch) != epoch {
            self.osk.delete.focus_changed();
        }
        let changed = inputs.take_changed();
        let now = std::time::Instant::now();
        let field = self.state.protocols.text_inputs.delete_field(focus);
        let mut ops = Vec::new();
        if changed {
            ops.extend(self.osk.delete.surrounding_changed(now, field));
        }
        ops.extend(self.osk.delete.fire(now, field));
        for op in ops {
            self.osk_delete_op(op);
        }
    }

    /// When the held delete key deletes next.
    pub(super) fn osk_delete_deadline(&self) -> Option<std::time::Instant> {
        self.osk.delete.deadline()
    }

    fn osk_delete_op(&mut self, op: DeleteOp) {
        match op {
            DeleteOp::PressBackspace => self.osk_keyval(KEY_BACKSPACE, true),
            DeleteOp::RepeatBackspace => self.osk_keyval_repeat(KEY_BACKSPACE),
            DeleteOp::ReleaseBackspace => self.osk_keyval(KEY_BACKSPACE, false),
            DeleteOp::DeleteSurrounding { before, after } => {
                let focus = self
                    .state
                    .seat
                    .get_keyboard()
                    .and_then(|k| k.current_focus());
                self.state
                    .protocols
                    .text_inputs
                    .delete_surrounding(focus.as_ref(), before, after);
            }
        }
    }

    /// gnome-shell 51 `Keyboard.setCursorLocation`: the session keyboard
    /// (the mapped `tuna-osk` layer surface, `keyboardBox`) moves the
    /// focused field's window up when the field's cursor would sit under
    /// it, easing over `KEYBOARD_ANIMATION_TIME`.
    fn slide_window_for_keyboard(
        &mut self,
        focus: Option<&smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
        locked: bool,
    ) {
        let keyboard = if locked {
            None
        } else {
            self.session_keyboard_box()
        };
        let cursor = focus.and_then(|surface| {
            let rect = self
                .state
                .protocols
                .text_inputs
                .cursor_rectangle(Some(surface))?;
            self.manager.field_cursor(surface, rect)
        });
        let duration = std::time::Duration::from_secs_f64(
            self.input_settings
                .motion
                .adjust_ms(KEYBOARD_ANIMATION_TIME_MS)
                .max(0.0)
                / 1000.0,
        );
        let now = self.animation_clock.now();
        self.manager.osk_slide(keyboard, cursor, now, duration);
        self.manager.step_osk_slide(now);
    }

    /// The session keyboard's top edge and height while it is up. One on
    /// its way out takes no touches any more: the window goes back beside
    /// it, as `Keyboard._animateHide` starts with `_animateWindow(…, false)`.
    fn session_keyboard_box(&self) -> Option<crate::osk::KeyboardBox> {
        let surface = self
            .state
            .panel_surfaces()
            .into_iter()
            .find(|record| record.namespace == tuna_shell_control::OSK_NAMESPACE)?
            .surface;
        if crate::layer::takes_no_input(&surface) {
            return None;
        }
        let (_, (_, top), _) = crate::layer::layer_layout(&self.state)
            .into_iter()
            .find(|(placed, _, _)| *placed == surface)?;
        let height = self
            .state
            .layer_surfaces()
            .into_iter()
            .find(|layer| layer.wl_surface() == &surface)?
            .current_state()
            .size?
            .h;
        (height > 0).then_some(crate::osk::KeyboardBox { top, height })
    }

    /// Type one action from the shell's keyboard. The hub refuses these
    /// while locked; a lock that lands between command and tick drops it.
    pub(super) fn osk_input(&mut self, input: OskInput) {
        if self.is_locked() {
            return;
        }
        match input {
            OskInput::Keyval { keysym, pressed } => self.osk_keyval(keysym, pressed),
            OskInput::Delete { enabled } => {
                let focus = self
                    .state
                    .seat
                    .get_keyboard()
                    .and_then(|k| k.current_focus());
                let field = self
                    .state
                    .protocols
                    .text_inputs
                    .delete_field(focus.as_ref());
                // The fallback's held BackSpace repeats on the seat's
                // advertised repeat clock, taken from the same input
                // settings the keyboard's repeat info is derived from;
                // no repeat when those settings turn repeat off.
                let settings = &self.input_settings;
                let repeat =
                    (settings.repeat && settings.repeat_interval_ms > 0).then(|| KeyRepeat {
                        delay: std::time::Duration::from_millis(u64::from(
                            settings.repeat_delay_ms,
                        )),
                        interval: std::time::Duration::from_millis(u64::from(
                            settings.repeat_interval_ms,
                        )),
                    });
                let now = std::time::Instant::now();
                if let Some(op) = self.osk.delete.toggle(enabled, now, repeat, field) {
                    self.osk_delete_op(op);
                }
            }
            OskInput::Commit {
                mut text,
                modifiers,
            } => {
                // Modified shortcuts and X11 retain the physical path.
                // Native fields ask the supervised context which source owns
                // text; a persistent keyboard grab is not source identity.
                let focus = self
                    .state
                    .seat
                    .get_keyboard()
                    .and_then(|k| k.current_focus());
                if modifiers.is_empty()
                    && self
                        .state
                        .protocols
                        .text_inputs
                        .focus(focus.as_ref())
                        .is_some()
                {
                    text = match self.state.protocols.osk_ime.send(&self.state, text) {
                        Ok(()) => return,
                        Err(text) => text,
                    };
                    // Without IBus, keep native direct commit. A configured
                    // but unavailable context takes GNOME's raw-key fallback
                    // below, for the current focus only (never queued/replayed).
                    if self.ime.is_none() {
                        self.state
                            .protocols
                            .text_inputs
                            .commit(focus.as_ref(), &text);
                        return;
                    }
                }
                for modifier in &modifiers {
                    self.osk_keyval(*modifier, true);
                }
                for keysym in keysyms_for(&text) {
                    self.osk_keyval(keysym, true);
                    self.osk_keyval(keysym, false);
                }
                for modifier in &modifiers {
                    self.osk_keyval(*modifier, false);
                }
            }
        }
    }

    /// One repeat of a key the keyboard already holds: the key stays
    /// down and its press is delivered again, as the seat's repeat
    /// clock delivers a held physical key to the input method.
    /// `osk_keyval` would refuse it — mutter's button count ignores a
    /// second press — so a repeat goes straight to the held key. A key
    /// that is not held repeats nothing.
    fn osk_keyval_repeat(&mut self, keysym: u32) {
        let Some(held) = self.osk.held.iter().find(|h| h.keysym == keysym) else {
            return;
        };
        let key = held.key;
        let time = self.state.input_time_ms();
        self.manager.keyboard_key(&mut self.state, key, true, time);
    }

    /// mutter's `notify_keyval`: the keysym's key in the current layout,
    /// with Shift or AltGr around it for its level. A keysym the layout
    /// lacks types nothing, as in mutter; repeated presses and stray
    /// releases are ignored like its button count.
    fn osk_keyval(&mut self, keysym: u32, pressed: bool) {
        let time = self.state.input_time_ms();
        if !pressed {
            let Some(index) = self.osk.held.iter().position(|h| h.keysym == keysym) else {
                return;
            };
            let held = self.osk.held.remove(index);
            self.manager
                .keyboard_key(&mut self.state, held.key, false, time);
            if let Some(modifier) = held.modifier {
                self.manager
                    .keyboard_key(&mut self.state, modifier, false, time);
            }
            return;
        }
        if self.osk.held.iter().any(|h| h.keysym == keysym) {
            return;
        }
        let Some(keyboard) = self.state.seat.get_keyboard() else {
            return;
        };
        let picked = keyboard.with_xkb_state(&mut self.state, |context| {
            let xkb = context.xkb().lock().ok()?;
            // SAFETY: keymap and state are borrowed only while the XKB
            // mutex is held; no reference escapes this closure.
            let (keymap, layout) = unsafe {
                (
                    xkb.keymap(),
                    xkb.state().serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE),
                )
            };
            let (key, level) = pick_keycode(keymap, layout, keysym)?;
            let modifier = level_modifier(level)
                .and_then(|modifier| pick_keycode(keymap, layout, modifier))
                .map(|(code, _)| code);
            Some((key, modifier))
        });
        let Some((key, modifier)) = picked else {
            eprintln!(
                "tuna-compositor: osk: no keycode for keysym {keysym:#x} in the current layout"
            );
            return;
        };
        // Smithay codes are XKB (evdev + 8); the manager takes evdev.
        let held = Held {
            keysym,
            key: key.saturating_sub(8),
            modifier: modifier.map(|code| code.saturating_sub(8)),
        };
        if let Some(modifier) = held.modifier {
            self.manager
                .keyboard_key(&mut self.state, modifier, true, time);
        }
        self.manager
            .keyboard_key(&mut self.state, held.key, true, time);
        self.osk.held.push(held);
    }

    /// Lift every key the keyboard holds (the session locked, or the
    /// shell went away mid-press), as mutter disposes its virtual device.
    pub(super) fn release_osk_keys(&mut self) {
        self.osk.delete.reset();
        for keysym in self.osk.held.iter().map(|h| h.keysym).collect::<Vec<_>>() {
            self.osk_keyval(keysym, false);
        }
    }
}
