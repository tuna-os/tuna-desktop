//! The session keyboard of GNOME 51's `KeyboardManager` (gnome-shell
//! 51.0 `js/ui/keyboard.js`, #349): the keyboard that types into other
//! clients through the compositor, shared by `tuna-shell-gtk` and by
//! `tuna-greeter` in GNOME Initial Setup's session (#1503).
//!
//! [`SessionKeyboard`] is enabled by `screen-keyboard-enabled` (which its
//! host follows and hands to [`SessionKeyboard::set_setting`]) or by the
//! compositor's touch-mode auto-show, and opens and closes with the
//! compositor's input-method focus (`Message::OnScreenKeyboard`). It is a
//! layer surface at the bottom of the monitor that never takes the
//! keyboard, so the text field keeps the focus while keys are pressed; it
//! types through the compositor (`OskInput`, `KeyboardController`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_control::{OskGesturePhase, OskInput, TextFieldFocus};

use crate::layout::Purpose;
use crate::model::{Effect, Keyboard, Presence};
use crate::view::{keyboard_height, KeyboardView, Languages, Typing, KEYBOARD_ANIMATION_TIME_MS};

/// `org.gnome.desktop.a11y.applications`, whose [`SHOW_KEYBOARD`] key
/// enables the keyboard (keyboard.js `A11Y_APPLICATIONS_SCHEMA`).
pub const A11Y_APPLICATIONS_SCHEMA: &str = "org.gnome.desktop.a11y.applications";
/// keyboard.js `SHOW_KEYBOARD`.
pub const SHOW_KEYBOARD: &str = "screen-keyboard-enabled";

/// The session keyboard's typing: GNOME's `KeyboardController` through
/// the compositor.
pub fn compositor_input(effect: Effect) -> Vec<OskInput> {
    match effect {
        Effect::Commit { text, modifiers } => vec![OskInput::Commit { text, modifiers }],
        Effect::Keyval(keysym) => vec![
            OskInput::Keyval {
                keysym,
                pressed: true,
            },
            OskInput::Keyval {
                keysym,
                pressed: false,
            },
        ],
        Effect::KeyvalPress(keysym) => vec![OskInput::Keyval {
            keysym,
            pressed: true,
        }],
        Effect::KeyvalRelease(keysym) => vec![OskInput::Keyval {
            keysym,
            pressed: false,
        }],
        Effect::ToggleDelete(enabled) => vec![OskInput::Delete { enabled }],
        Effect::Hide | Effect::LanguageMenu | Effect::ToggleEmoji => Vec::new(),
    }
}

/// `Keyboard.gestureProgress`: how far a bottom-edge drag of `distance`
/// pixels reveals a keyboard `height` pixels tall, `min(delta, height) /
/// height` (never negative).
pub fn gesture_fraction(distance: f64, height: i32) -> f64 {
    if height <= 0 {
        return 0.0;
    }
    let height = f64::from(height);
    distance.clamp(0.0, height) / height
}

/// Whether a bottom-edge drag drives the session keyboard: only while
/// `KeyboardManager._keyboard` exists (enabled, and not under the lock
/// screen) and it is hidden (`_bottomDragGesture.enabled = !visible`).
pub fn gesture_allowed(enabled: bool, locked: bool, visible: bool) -> bool {
    enabled && !locked && !visible
}

/// `KeyboardManager._syncEnabled`: `screen-keyboard-enabled`, or the
/// seat's touch mode while the keyboard shows on touch.
pub fn keyboard_enabled(setting: bool, touch_auto: bool) -> bool {
    setting || touch_auto
}

/// The style of a keyboard partly revealed by the drag: `translation_y`
/// from a full `height` below its resting place, and `opacity`.
fn gesture_css(fraction: f64, height: i32) -> String {
    format!(
        ".tuna-osk-gesture {{ transform: translateY({:.1}px); opacity: {:.3}; }}",
        f64::from(height.max(0)) * (1.0 - fraction),
        fraction
    )
}

/// The keyboard's surface (`Main.layoutManager.keyboardBox`).
struct Surface {
    window: gtk::Window,
    revealer: gtk::Revealer,
    view: KeyboardView,
    presence: RefCell<Presence>,
    timer: RefCell<Option<glib::SourceId>>,
    /// `this.height` after the last `_relayout`.
    height: Cell<i32>,
    /// `_gestureInProgress`.
    gesture: Cell<bool>,
    /// Translates and fades the keyboard while a drag reveals it.
    gesture_style: gtk::CssProvider,
}

impl Surface {
    /// Show the drag's partial reveal, or (`None`) drop it.
    fn set_gesture_style(&self, fraction: Option<f64>) {
        let widget = self.view.widget();
        match fraction {
            Some(fraction) => {
                self.gesture_style
                    .load_from_string(&gesture_css(fraction, self.height.get()));
                widget.add_css_class("tuna-osk-gesture");
            }
            None => widget.remove_css_class("tuna-osk-gesture"),
        }
    }
}

/// `KeyboardManager`'s session keyboard.
pub struct SessionKeyboard {
    setting: Cell<bool>,
    touch_auto: Cell<bool>,
    locked: Cell<bool>,
    group: RefCell<String>,
    languages: Option<Rc<dyn Languages>>,
    send: Rc<dyn Fn(OskInput)>,
    /// Whether the host animates: without animations the revealer never
    /// reports the slide's end, so the surface goes at once.
    animations: Rc<dyn Fn() -> bool>,
    epoch: Instant,
    surface: RefCell<Option<Rc<Surface>>>,
}

impl SessionKeyboard {
    /// `send` types into the focused client through the compositor;
    /// `group` is the current input source's layout and `languages` the
    /// language menu's sources (none hides its key). Nothing is drawn
    /// until the keyboard is first enabled.
    pub fn new(
        group: &str,
        languages: Option<Rc<dyn Languages>>,
        send: Rc<dyn Fn(OskInput)>,
        animations: Rc<dyn Fn() -> bool>,
    ) -> Rc<Self> {
        Rc::new(Self {
            setting: Cell::new(false),
            touch_auto: Cell::new(false),
            locked: Cell::new(false),
            group: RefCell::new(group.to_owned()),
            languages,
            send,
            animations,
            epoch: Instant::now(),
            surface: RefCell::new(None),
        })
    }

    fn now(&self) -> u64 {
        self.epoch
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX)
    }

    /// `_syncEnabled`: `screen-keyboard-enabled` or touch-mode auto-show.
    pub fn enabled(&self) -> bool {
        keyboard_enabled(self.setting.get(), self.touch_auto.get())
    }

    /// Whether the keyboard is showing (or opening).
    pub fn visible(&self) -> bool {
        self.surface
            .borrow()
            .as_ref()
            .is_some_and(|s| s.presence.borrow().visible())
    }

    /// `screen-keyboard-enabled` changed.
    pub fn set_setting(self: &Rc<Self>, on: bool) {
        if self.setting.replace(on) != on {
            self.sync_enabled();
        }
    }

    /// The session locked or unlocked: the session keyboard never shows
    /// over the lock screen.
    pub fn set_locked(self: &Rc<Self>, locked: bool) {
        if self.locked.replace(locked) != locked {
            self.sync_enabled();
        }
    }

    /// `_onGroupChanged`: the current input source's layout.
    pub fn set_group(&self, group: &str) {
        *self.group.borrow_mut() = group.to_owned();
        if let Some(surface) = self.surface.borrow().as_ref() {
            surface.view.set_group(group);
        }
    }

    fn sync_enabled(self: &Rc<Self>) {
        let on = self.enabled() && !self.locked.get();
        if on {
            self.ensure_surface();
        }
        let Some(surface) = self.surface.borrow().clone() else {
            return;
        };
        if !on && surface.gesture.replace(false) {
            surface.set_gesture_style(None);
        }
        let now = self.now();
        surface.presence.borrow_mut().set_enabled(on, now);
        self.surface_changed(&surface);
    }

    /// The compositor's `OnScreenKeyboard`: input-method focus, the
    /// input-panel request and touch-mode auto-show.
    pub fn update(self: &Rc<Self>, focus: Option<TextFieldFocus>, show: bool, touch_auto: bool) {
        if touch_auto != self.touch_auto.get() {
            self.touch_auto.set(touch_auto);
            self.sync_enabled();
        }
        let Some(surface) = self.surface.borrow().clone() else {
            return;
        };
        if let Some(field) = focus {
            surface
                .view
                .set_content(Purpose::from_wire(field.purpose), field.hints);
        }
        let now = self.now();
        surface.presence.borrow_mut().focus(
            focus.is_some(),
            show,
            focus.map_or(0, |f| f.hints),
            now,
        );
        self.surface_changed(&surface);
    }

    /// The compositor's `HideInputPanel`: the focused text input asked to
    /// hide the input panel (input-panel OFF).
    pub fn hide_panel(self: &Rc<Self>) {
        let Some(surface) = self.surface.borrow().clone() else {
            return;
        };
        let now = self.now();
        surface.presence.borrow_mut().panel_off(now);
        self.surface_changed(&surface);
    }

    /// The compositor's `OskAutoShift`: the shift level GNOME's
    /// `_updateLevelFromHints` reads from the field's surrounding text.
    pub fn auto_shift(&self, shift: Option<bool>) {
        if let Some(surface) = self.surface.borrow().as_ref() {
            surface.view.set_auto_shift(shift);
        }
    }

    /// The compositor's `OskGesture`: `KeyboardManager`'s bottom drag
    /// gesture handlers (`gestureProgress`, `gestureActivate`,
    /// `gestureCancel`); nothing while the keyboard is disabled.
    pub fn gesture(self: &Rc<Self>, phase: OskGesturePhase) {
        let Some(surface) = self.surface.borrow().clone() else {
            return;
        };
        let visible = surface.presence.borrow().visible();
        match phase {
            OskGesturePhase::Progress { distance } => {
                if !gesture_allowed(self.enabled(), self.locked.get(), visible) {
                    return;
                }
                if !surface.gesture.replace(true) {
                    // `keyboardBox.show()`: at once, the drag moves it.
                    relayout(&surface);
                    surface.window.set_visible(true);
                    surface.revealer.set_transition_duration(0);
                    surface.revealer.set_reveal_child(true);
                    surface
                        .revealer
                        .set_transition_duration(KEYBOARD_ANIMATION_TIME_MS);
                }
                surface.set_gesture_style(Some(gesture_fraction(distance, surface.height.get())));
            }
            OskGesturePhase::Activate => {
                if !self.enabled() || self.locked.get() {
                    return;
                }
                let dragged = surface.gesture.replace(false);
                surface.set_gesture_style(None);
                // `open(true)`, shown without a focused text field.
                surface.presence.borrow_mut().open_now(self.now());
                if dragged && !visible && surface.revealer.reveals_child() {
                    surface.view.opened();
                }
                self.surface_changed(&surface);
            }
            OskGesturePhase::Cancel => {
                if !surface.gesture.replace(false) {
                    return;
                }
                surface.set_gesture_style(None);
                // `_animateHide`, unless the keyboard opened meanwhile.
                if !visible {
                    surface.revealer.set_reveal_child(false);
                    if !(self.animations)() {
                        surface.window.set_visible(false);
                    }
                }
            }
        }
    }

    fn ensure_surface(self: &Rc<Self>) {
        if self.surface.borrow().is_some() {
            return;
        }
        let group = self.group.borrow().clone();
        let Some(model) = Keyboard::new(&group, Purpose::Normal, 0) else {
            eprintln!("tuna-osk: no on-screen keyboard layout loads");
            return;
        };
        let window = gtk::Window::new();
        window.add_css_class("tuna-osk");
        window.set_title(Some("On-Screen Keyboard"));
        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_layer(Layer::Overlay);
            window.set_namespace(Some(tuna_shell_control::OSK_NAMESPACE));
            window.set_anchor(Edge::Left, true);
            window.set_anchor(Edge::Right, true);
            window.set_anchor(Edge::Bottom, true);
            // Never the keyboard: the text field keeps it (and its input
            // method) while keys are pressed.
            window.set_keyboard_mode(KeyboardMode::None);
        }
        window.set_focusable(false);
        let send = self.send.clone();
        let typing: Typing = Rc::new(move |effect| {
            for input in compositor_input(effect) {
                send(input);
            }
        });
        let weak = Rc::downgrade(self);
        let hide: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(keyboard) = weak.upgrade() {
                keyboard.hide_key();
            }
        });
        let view = KeyboardView::new(model, typing, hide, self.languages.clone());
        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(gtk::RevealerTransitionType::SlideUp);
        revealer.set_transition_duration(KEYBOARD_ANIMATION_TIME_MS);
        revealer.set_valign(gtk::Align::End);
        revealer.set_child(Some(view.widget()));
        window.set_child(Some(&revealer));
        let gesture_style = gtk::CssProvider::new();
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &gesture_style,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }
        let surface = Rc::new(Surface {
            window,
            revealer,
            view,
            presence: RefCell::new(Presence::new()),
            timer: RefCell::new(None),
            height: Cell::new(0),
            gesture: Cell::new(false),
            gesture_style,
        });
        {
            // `_animateHideComplete`: the box goes once the slide ends.
            let weak = Rc::downgrade(&surface);
            surface
                .revealer
                .connect_child_revealed_notify(move |revealer| {
                    if let Some(surface) = weak.upgrade() {
                        if !revealer.reveals_child() && !revealer.is_child_revealed() {
                            surface.window.set_visible(false);
                        }
                    }
                });
        }
        *self.surface.borrow_mut() = Some(surface);
    }

    fn hide_key(self: &Rc<Self>) {
        let Some(surface) = self.surface.borrow().clone() else {
            return;
        };
        let now = self.now();
        surface.presence.borrow_mut().hide_key(now);
        self.surface_changed(&surface);
    }

    /// Apply the keyboard's presence, and arm its next timer.
    fn surface_changed(self: &Rc<Self>, surface: &Rc<Surface>) {
        let visible = surface.presence.borrow().visible();
        if visible && !surface.revealer.reveals_child() {
            relayout(surface);
            surface.view.opened();
            surface.window.set_visible(true);
            surface.revealer.set_reveal_child(true);
        } else if !visible && surface.revealer.reveals_child() && !surface.gesture.get() {
            surface.view.closed();
            surface.revealer.set_reveal_child(false);
            if !(self.animations)() {
                surface.window.set_visible(false);
            }
        }
        if let Some(id) = surface.timer.borrow_mut().take() {
            id.remove();
        }
        let Some(deadline) = surface.presence.borrow().deadline() else {
            return;
        };
        let delay = deadline.saturating_sub(self.now());
        let (weak, keyboard) = (Rc::downgrade(surface), Rc::downgrade(self));
        let id = glib::timeout_add_local_once(std::time::Duration::from_millis(delay), move || {
            let (Some(surface), Some(keyboard)) = (weak.upgrade(), keyboard.upgrade()) else {
                return;
            };
            surface.timer.borrow_mut().take();
            let now = keyboard.now();
            surface.presence.borrow_mut().tick(now);
            keyboard.surface_changed(&surface);
        });
        *surface.timer.borrow_mut() = Some(id);
    }
}

/// `_relayout` on the keyboard's monitor.
fn relayout(surface: &Surface) {
    let monitor = gtk::gdk::Display::default().and_then(|display| {
        display
            .monitors()
            .item(0)
            .and_then(|m| m.downcast::<gtk::gdk::Monitor>().ok())
    });
    let Some(monitor) = monitor else { return };
    let geometry = monitor.geometry();
    let min = surface
        .view
        .widget()
        .measure(gtk::Orientation::Vertical, geometry.width())
        .0;
    let height = keyboard_height(geometry.width(), geometry.height(), min);
    surface.view.widget().set_size_request(-1, height);
    surface.height.set(height);
    surface.window.set_default_size(geometry.width(), height);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{KEYVAL_BACKSPACE, KEYVAL_RETURN};

    #[test]
    fn gesture_reveals_by_clamped_fraction_of_height() {
        assert_eq!(gesture_fraction(0.0, 300), 0.0);
        assert_eq!(gesture_fraction(150.0, 300), 0.5);
        assert_eq!(gesture_fraction(450.0, 300), 1.0);
        assert_eq!(gesture_fraction(-20.0, 300), 0.0);
        assert_eq!(gesture_fraction(80.0, 0), 0.0);
        assert_eq!(
            gesture_css(0.25, 200),
            ".tuna-osk-gesture { transform: translateY(150.0px); opacity: 0.250; }"
        );
    }

    #[test]
    fn gesture_only_drives_an_enabled_hidden_unlocked_keyboard() {
        assert!(gesture_allowed(true, false, false));
        assert!(!gesture_allowed(false, false, false));
        assert!(!gesture_allowed(true, true, false));
        assert!(!gesture_allowed(true, false, true));
    }

    #[test]
    fn the_setting_or_touch_mode_enables_the_keyboard() {
        assert!(!keyboard_enabled(false, false));
        assert!(keyboard_enabled(true, false));
        assert!(keyboard_enabled(false, true));
        assert!(keyboard_enabled(true, true));
        assert_eq!(SHOW_KEYBOARD, "screen-keyboard-enabled");
        assert_eq!(
            A11Y_APPLICATIONS_SCHEMA,
            "org.gnome.desktop.a11y.applications"
        );
    }

    #[test]
    fn effects_become_compositor_input_like_keyboard_controller() {
        assert_eq!(
            compositor_input(Effect::Commit {
                text: "Q".into(),
                modifiers: vec![0xffe3],
            }),
            vec![OskInput::Commit {
                text: "Q".into(),
                modifiers: vec![0xffe3],
            }]
        );
        assert_eq!(
            compositor_input(Effect::Keyval(KEYVAL_RETURN)),
            vec![
                OskInput::Keyval {
                    keysym: KEYVAL_RETURN,
                    pressed: true,
                },
                OskInput::Keyval {
                    keysym: KEYVAL_RETURN,
                    pressed: false,
                },
            ]
        );
        assert_eq!(
            compositor_input(Effect::KeyvalPress(KEYVAL_BACKSPACE)),
            vec![OskInput::Keyval {
                keysym: KEYVAL_BACKSPACE,
                pressed: true,
            }]
        );
        // `toggleDelete` runs in the compositor, next to the text.
        for enabled in [true, false] {
            assert_eq!(
                compositor_input(Effect::ToggleDelete(enabled)),
                vec![OskInput::Delete { enabled }]
            );
        }
        for local in [Effect::Hide, Effect::LanguageMenu, Effect::ToggleEmoji] {
            assert!(compositor_input(local).is_empty());
        }
    }
}
