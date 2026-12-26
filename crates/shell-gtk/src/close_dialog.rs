//! gnome-shell 51's CloseDialog (`js/ui/closeDialog.js`, created by
//! `js/ui/windowManager.js` `_createCloseDialog` for mutter's
//! `meta_window_show_close_dialog`): over a window that stopped answering
//! pings, "“%s” Is Not Responding" with Force Quit (the default button,
//! Enter) and Wait (Escape). The compositor decides when it shows, moves
//! and hides (`crates/compositor/src/unresponsive.rs`; it also re-checks
//! the window every `ALIVE_TIMEOUT` while shown) and gets the answer as
//! `RespondCloseDialog`; the dialog hides as it answers
//! (`meta_close_dialog_response`).
//!
//! gnome-shell parents the dialog to the window actor, so it covers the
//! window, stacks with it and takes key focus with it (`vfunc_focus`).
//! Here it is a layer surface whose namespace names its window
//! ([`tuna_shell_control::close_dialog_namespace`]): the compositor draws
//! and hit-tests it right above that window, not on its layer, and gives
//! it the keyboard while the window has focus. The card scales in from
//! 0.8 over 150 ms with `EASE_OUT_BACK` (style.css `close-dialog-in`),
//! and shows at once with animations off, as every GTK animation does.
//!
//! As it hides (`vfunc_hide`) the shade goes at once, and the card fades
//! and scales out to 0.8 over 150 ms with `EASE_OUT_QUAD`; with reduced
//! motion it only fades, with animations off it goes at once. The answer
//! is sent first thing, and a dialog on its way out takes no input: its
//! surface asks for no keyboard and has an empty input region.
//!
//! Divergences, stated plainly: gnome-shell dims only the window's surface
//! (a -0.3 `BrightnessContrastEffect`); here the layer surface dims the
//! window's frame with 30% black, which is what brightness -0.3 does.
//! One on its way out goes at once if its window does (after Force Quit,
//! say), or if the dialog shows again for that window, where gnome-shell
//! draws both.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_control::CloseDialogResponse;
use tuna_shell_host::control::CloseDialogRequest;

use crate::transient::{animations, ease_out_quad, lerp, Frame, MotionBin, Player};

/// closeDialog.js `_createDialogContent` description.
pub const DESCRIPTION: &str =
    "You may choose to wait a short while for it to continue or force the app to quit entirely";
/// closeDialog.js default button.
pub const FORCE_QUIT: &str = "Force Quit";
/// closeDialog.js Escape button.
pub const WAIT: &str = "Wait";

/// The card's class while shown: style.css scales it in as it is added.
const OPENING_CLASS: &str = "opening";
/// The shade's class while shown: style.css dims the window with it.
const SHADE_CLASS: &str = "close-dialog-shade";

/// closeDialog.js `DIALOG_TRANSITION_TIME`.
const TRANSITION_MS: f64 = 150.0;
/// The card's scale where `vfunc_hide` ends.
const HIDDEN_SCALE: f64 = 0.8;
/// How long after its transition a dialog without frames goes anyway.
const LEAVE_SPARE_MS: f64 = 1000.0;

// The card's layout, with the paddings in style.css. The unit test
// `card_layout_adds_up_to_gnomes` holds both to GNOME's measured dialog
// (tests/gnome-reference/close-dialog-reference.json).

/// Width of the card's content, 28em at GNOME's font size.
const CONTENT_WIDTH: i32 = 411;
/// The card's padding, the margins around its content (style.css).
const CARD_PADDING: i32 = 24;
/// Between the title and the description.
const CONTENT_SPACING: i32 = 18;
/// Between the labels and the buttons, before the button box's padding.
const CARD_SPACING: i32 = 18;
/// Between the two buttons.
const BUTTON_SPACING: i32 = 12;

/// closeDialog.js title, `_('“%s” Is Not Responding').format(name)`.
pub fn title(app_name: &str) -> String {
    format!("“{app_name}” Is Not Responding")
}

/// `Shell.WindowTracker`'s app name for the window
/// (`shell_app_get_name`): its desktop entry's name, else the
/// window-backed app's, which is the window's class (a Wayland app id),
/// else `C_("program", "Unknown")`.
pub fn app_name(entry_name: Option<&str>, app_id: Option<&str>) -> String {
    let named = |name: &&str| !name.is_empty();
    entry_name
        .filter(named)
        .or(app_id.filter(named))
        .unwrap_or("Unknown")
        .to_owned()
}

/// `Dialog.Dialog` key bindings: the default button's Return, KP_Enter
/// and ISO_Enter, and Wait's Escape, whichever button has focus.
pub fn response_for_key(key: gtk::gdk::Key) -> Option<CloseDialogResponse> {
    use gtk::gdk::Key;
    if [Key::Return, Key::KP_Enter, Key::ISO_Enter].contains(&key) {
        Some(CloseDialogResponse::ForceClose)
    } else if key == Key::Escape {
        Some(CloseDialogResponse::Wait)
    } else {
        None
    }
}

/// `vfunc_hide`'s frame `t` (linear) of the way: `EASE_OUT_QUAD` to
/// nothing at [`HIDDEN_SCALE`].
fn leaving_frame(t: f64) -> Frame {
    let e = ease_out_quad(t);
    Frame {
        opacity: 1.0 - e,
        scale: lerp(1.0, HIDDEN_SCALE, e),
        ..Frame::REST
    }
}

/// The shade over the window, and the empty card centered in it, in the
/// bin that moves it as it leaves.
fn shaded_card() -> (gtk::Box, MotionBin, gtk::Box) {
    // The window dimmed as by closeDialog.js FROZEN_WINDOW_BRIGHTNESS.
    let shade = gtk::Box::new(gtk::Orientation::Vertical, 0);
    shade.add_css_class(SHADE_CLASS);
    let card = gtk::Box::new(gtk::Orientation::Vertical, CARD_SPACING);
    card.set_property("accessible-role", gtk::AccessibleRole::AlertDialog);
    card.add_css_class("modal-dialog");
    card.add_css_class("close-dialog");
    // `vfunc_show`'s scale-in, from the first frame on screen.
    card.connect_map(|card| card.add_css_class(OPENING_CLASS));
    let bin = MotionBin::dialog_card(&card);
    bin.set_halign(gtk::Align::Center);
    bin.set_valign(gtk::Align::Center);
    bin.set_vexpand(true);
    shade.append(&bin);
    (shade, bin, card)
}

/// One compositor update for the dialogs, in arrival order.
pub enum Update {
    Show(CloseDialogRequest),
    Hide(u64),
}

/// The shell's answer: Force Quit or Wait for a window.
pub type Answer = Rc<dyn Fn(u64, CloseDialogResponse)>;

/// One shown dialog: a layer surface over its window's frame.
struct Dialog {
    window: gtk::Window,
    shade: gtk::Box,
    bin: MotionBin,
    card: gtk::Box,
    title: gtk::Label,
    force_quit: gtk::Button,
}

/// Every shown close dialog, by window id.
pub struct CloseDialogs {
    app: gtk::Application,
    answer: Answer,
    shown: RefCell<HashMap<u64, Dialog>>,
    /// The dialogs fading out, by window id: they answer nothing.
    leaving: RefCell<HashMap<u64, gtk::Window>>,
    /// The control connection the shown dialogs came from.
    generation: Cell<Option<u64>>,
}

impl CloseDialogs {
    pub fn new(app: &gtk::Application, answer: Answer) -> Rc<Self> {
        Rc::new(Self {
            app: app.clone(),
            answer,
            shown: RefCell::default(),
            leaving: RefCell::default(),
            generation: Cell::new(None),
        })
    }

    /// A new control connection replays the dialogs still shown; the old
    /// connection's go first.
    pub fn sync_connection(&self, generation: Option<u64>) {
        if self.generation.replace(generation) != generation {
            self.hide_all();
        }
    }

    /// Apply the compositor's updates, in order.
    pub fn apply(
        self: &Rc<Self>,
        updates: Vec<Update>,
        name: impl Fn(&CloseDialogRequest) -> String,
    ) {
        for update in updates {
            match update {
                Update::Show(request) => {
                    let app = name(&request);
                    self.show(&request, &app);
                }
                Update::Hide(window) => self.hide(window),
            }
        }
    }

    /// Show the dialog over `request`'s window, or move it there.
    fn show(self: &Rc<Self>, request: &CloseDialogRequest, app_name: &str) {
        // The compositor takes one dialog per window: this one replaces
        // the one still fading out.
        if let Some(old) = self.leaving.borrow_mut().remove(&request.window) {
            old.destroy();
        }
        let mut shown = self.shown.borrow_mut();
        let dialog = shown
            .entry(request.window)
            .or_insert_with(|| self.build(request.window));
        let title = title(app_name);
        dialog.title.set_label(&title);
        dialog.card.update_property(&[
            gtk::accessible::Property::Label(&title),
            gtk::accessible::Property::Description(DESCRIPTION),
        ]);
        let monitor = request
            .connector
            .as_deref()
            .and_then(crate::pad_osd::monitor_for_connector);
        dialog.window.set_monitor(monitor.as_ref());
        dialog.window.set_margin(Edge::Left, request.x);
        dialog.window.set_margin(Edge::Top, request.y);
        dialog.shade.set_size_request(request.width, request.height);
        dialog
            .window
            .set_default_size(request.width, request.height);
        let first = !dialog.window.is_visible();
        dialog.window.present();
        if first {
            // `Dialog.addButton`: the default button holds initial focus.
            dialog.force_quit.grab_focus();
        }
    }

    /// Hide `window`'s dialog without answering. One already leaving goes
    /// on: the compositor echoes the hide of a dialog that answered.
    pub fn hide(self: &Rc<Self>, window: u64) {
        let dialog = self.shown.borrow_mut().remove(&window);
        if let Some(dialog) = dialog {
            self.leave(window, dialog);
        }
    }

    /// Remove every dialog at once, without answering (lock, lost
    /// connection), the ones fading out too.
    pub fn hide_all(&self) {
        let shown: Vec<Dialog> = self.shown.borrow_mut().drain().map(|(_, d)| d).collect();
        let leaving: Vec<gtk::Window> = self.leaving.borrow_mut().drain().map(|(_, w)| w).collect();
        for window in shown.into_iter().map(|d| d.window).chain(leaving) {
            window.destroy();
        }
    }

    /// `meta_close_dialog_response`: hide, then answer.
    fn respond(self: &Rc<Self>, window: u64, response: CloseDialogResponse) {
        let Some(dialog) = self.shown.borrow_mut().remove(&window) else {
            return;
        };
        self.leave(window, dialog);
        (self.answer)(window, response);
    }

    /// `vfunc_hide`, for a dialog no longer in `shown`.
    fn leave(self: &Rc<Self>, id: u64, dialog: Dialog) {
        let Dialog {
            window, shade, bin, ..
        } = dialog;
        if !animations() {
            window.destroy();
            return;
        }
        // `makeInactive`; the compositor gives the keyboard and the
        // pointer back to the window beneath.
        window.set_can_target(false);
        window.set_keyboard_mode(KeyboardMode::None);
        if let Some(surface) = window.surface() {
            surface.set_input_region(Some(&gtk::cairo::Region::create()));
        }
        // `_removeWindowEffect`: only the card fades.
        shade.remove_css_class(SHADE_CLASS);
        self.leaving.borrow_mut().insert(id, window.clone());
        let (weak, leaving) = (Rc::downgrade(self), window.downgrade());
        let gone = move || {
            if let (Some(ui), Some(window)) = (weak.upgrade(), leaving.upgrade()) {
                ui.left(id, &window);
            }
        };
        bin.animate(
            &Player::new("close-dialog"),
            TRANSITION_MS,
            |_, t| leaving_frame(t),
            gone.clone(),
        );
        // A dialog the compositor does not draw (its window went away or
        // is on another workspace) gets no frames to end on.
        let after = crate::motion::current().adjust_ms(TRANSITION_MS) + LEAVE_SPARE_MS;
        glib::timeout_add_local(Duration::from_secs_f64(after / 1000.0), move || {
            if crate::anim_clock::manual() {
                // A proof holds animation time.
                return glib::ControlFlow::Continue;
            }
            gone();
            glib::ControlFlow::Break
        });
    }

    /// `window`, `id`'s dialog on its way out, has faded.
    fn left(&self, id: u64, window: &gtk::Window) {
        let mut leaving = self.leaving.borrow_mut();
        if leaving.get(&id) == Some(window) {
            leaving.remove(&id);
            drop(leaving);
            window.destroy();
        }
    }

    fn build(self: &Rc<Self>, id: u64) -> Dialog {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.set_title(Some("Not Responding"));
        window.add_css_class("tuna-close-dialog");
        window.init_layer_shell();
        window.set_layer(Layer::Top);
        window.set_namespace(Some(&tuna_shell_control::close_dialog_namespace(id)));
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Left, true);
        // Margins count from the output's edge, under the top bar too.
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::OnDemand);
        let (shade, bin, card) = shaded_card();
        let content = gtk::Box::new(gtk::Orientation::Vertical, CONTENT_SPACING);
        content.add_css_class("message-dialog-content");
        content.add_css_class("modal-dialog-content-box");
        // The labels fill this width and wrap in it, whatever the font.
        // GTK counts CSS margins inside a size request.
        content.set_size_request(CONTENT_WIDTH + 2 * CARD_PADDING, -1);
        let title = gtk::Label::new(None);
        title.add_css_class("message-dialog-title");
        title.set_wrap(true);
        title.set_justify(gtk::Justification::Center);
        title.set_max_width_chars(1);
        title.set_hexpand(true);
        content.append(&title);
        let description = gtk::Label::new(Some(DESCRIPTION));
        description.add_css_class("message-dialog-description");
        description.set_wrap(true);
        description.set_justify(gtk::Justification::Center);
        description.set_max_width_chars(1);
        description.set_hexpand(true);
        content.append(&description);
        card.append(&content);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, BUTTON_SPACING);
        buttons.set_homogeneous(true);
        buttons.add_css_class("modal-dialog-button-box");
        let force_quit = gtk::Button::with_label(FORCE_QUIT);
        let wait = gtk::Button::with_label(WAIT);
        for button in [&force_quit, &wait] {
            button.add_css_class("modal-dialog-button");
            button.set_hexpand(true);
            buttons.append(button);
        }
        force_quit.add_css_class("suggested-action");
        card.append(&buttons);
        window.set_child(Some(&shade));
        window.set_default_widget(Some(&force_quit));
        for (button, response) in [
            (&force_quit, CloseDialogResponse::ForceClose),
            (&wait, CloseDialogResponse::Wait),
        ] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.respond(id, response);
                }
            });
        }
        // Dialog.Dialog binds the keys for the whole dialog, so they
        // answer before the focused button sees them.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| match response_for_key(key) {
            Some(response) => {
                if let Some(ui) = weak.upgrade() {
                    ui.respond(id, response);
                }
                glib::Propagation::Stop
            }
            None => glib::Propagation::Proceed,
        });
        window.add_controller(keys);
        // closeDialog.js answers Wait when the shell shuts down.
        let weak = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.respond(id, CloseDialogResponse::Wait);
            }
            glib::Propagation::Stop
        });
        Dialog {
            window,
            shade,
            bin,
            card,
            title,
            force_quit,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn strings_match_gnome_shell_51() {
        assert_eq!(title("Text Editor"), "“Text Editor” Is Not Responding");
        assert_eq!(
            DESCRIPTION,
            "You may choose to wait a short while for it to continue or force the app to quit entirely"
        );
        assert_eq!((FORCE_QUIT, WAIT), ("Force Quit", "Wait"));
    }

    /// The `cubic-bezier` control points of the card's scale-in rule, and
    /// the rest of what it asks for.
    fn scale_in_rule() -> ([f64; 4], String) {
        let css = include_str!("style.css");
        let rule = css
            .split_once(&format!(
                ".tuna-close-dialog .close-dialog.{OPENING_CLASS} {{"
            ))
            .and_then(|(_, rest)| rest.split_once('}'))
            .expect("the scale-in rule")
            .0;
        let (before, rest) = rule.split_once("cubic-bezier(").expect("a curve");
        let points: Vec<f64> = rest
            .split_once(')')
            .unwrap()
            .0
            .split(',')
            .map(|n| n.trim().parse().unwrap())
            .collect();
        (points.try_into().unwrap(), before.trim().to_owned())
    }

    /// closeDialog.js `vfunc_show`: scale 0.8 to 1 over
    /// `DIALOG_TRANSITION_TIME` with Clutter's `EASE_OUT_BACK`
    /// (clutter-easing.c `clutter_ease_out_back`).
    #[test]
    fn the_scale_in_is_clutters_ease_out_back() {
        let ([x1, y1, x2, y2], rest) = scale_in_rule();
        assert_eq!(rest, "animation: close-dialog-in 150ms");
        let bezier = |a: f64, b: f64, t: f64| {
            let u = 1.0 - t;
            3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
        };
        for step in 0..=20 {
            let t = f64::from(step) / 20.0;
            let p = t - 1.0;
            let clutter = p * p * ((1.70158 + 1.0) * p + 1.70158) + 1.0;
            assert!((bezier(x1, x2, t) - t).abs() < 1e-4, "time at {t}");
            assert!((bezier(y1, y2, t) - clutter).abs() < 1e-4, "scale at {t}");
        }
    }

    /// closeDialog.js `vfunc_hide`: opacity 0 and scale 0.8 with Clutter's
    /// `EASE_OUT_QUAD`.
    #[test]
    fn the_dialog_leaves_as_gnomes_does() {
        assert_eq!(TRANSITION_MS, 150.0);
        assert_eq!(leaving_frame(0.0), Frame::REST);
        let half = leaving_frame(0.5);
        assert!((half.opacity - 0.25).abs() < 1e-9, "{half:?}");
        assert!((half.scale - 0.85).abs() < 1e-9, "{half:?}");
        let end = leaving_frame(1.0);
        assert!(
            end.opacity == 0.0 && (end.scale - 0.8).abs() < 1e-9,
            "{end:?}"
        );
        assert_eq!((end.dy, end.extent), (0.0, 1.0));
    }

    /// GTK on the private X display, with the shell's style sheet.
    fn styled_gtk() {
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        gtk::init().expect("actual GTK display required");
        let css = gtk::CssProvider::new();
        css.connect_parsing_error(|_, section, error| {
            panic!("style.css {}: {error}", section.to_str());
        });
        css.load_from_string(include_str!("style.css"));
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().unwrap(),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    fn spin(ms: u64) {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < end {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// GNOME's slow-down factor here: a dialog leaves over 600 ms, which
    /// a slow first repaint does not use up.
    const SLOWDOWN: f64 = 4.0;

    fn animate(enabled: bool, reduced: bool) {
        crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
            enabled, reduced, SLOWDOWN,
        ));
    }

    /// The running dialogs leaving, on GTK's own frames: what the last
    /// one drew, as (opacity, scale), with full and with reduced motion.
    fn check_dialogs_leave() -> [Vec<(f64, f32)>; 2] {
        use gtk::gio::prelude::ApplicationExt;
        let app = gtk::Application::new(None::<&str>, gtk::gio::ApplicationFlags::NON_UNIQUE);
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        let answers = Rc::new(RefCell::new(Vec::new()));
        let sent = answers.clone();
        let ui = CloseDialogs::new(
            &app,
            Rc::new(move |window, response| sent.borrow_mut().push((window, response))),
        );
        let request = CloseDialogRequest {
            window: 7,
            app_id: None,
            connector: None,
            x: 0,
            y: 0,
            width: 640,
            height: 420,
        };
        // Show the dialog and let it settle: its window, and Wait.
        let show = || {
            ui.apply(vec![Update::Show(request.clone())], |_| "Hung".into());
            spin(500);
            // A process's first window sets up its renderer, which can take
            // longer than that: the card is at its size once scaled in.
            let started = std::time::Instant::now();
            loop {
                {
                    let shown = ui.shown.borrow();
                    let Dialog { window, card, .. } = &shown[&7];
                    let drawn = card.compute_bounds(window).unwrap().width();
                    let laid_out = card.compute_bounds(card).unwrap().width();
                    if laid_out > 0.0 && drawn == laid_out {
                        return window.clone();
                    }
                }
                assert!(started.elapsed().as_secs() < 5, "it never settled");
                spin(10);
            }
        };
        // The shown card has the height its wrapped labels need at its
        // width, in the middle of the window, as `shaded_card`'s bin asks.
        let check_layout = |window: &gtk::Window| {
            let shown = ui.shown.borrow();
            let Dialog { bin, card, .. } = &shown[&7];
            let vertical = gtk::Orientation::Vertical;
            let bounds = card.compute_bounds(window).unwrap();
            let (min, natural, ..) = card.measure(vertical, card.width());
            assert_eq!(bounds.height(), natural as f32, "{bounds:?}");
            assert!(natural < request.height * 3 / 4, "{natural} px");
            let center = (bounds.center().x(), bounds.center().y());
            let middle = (window.width() as f32 / 2.0, window.height() as f32 / 2.0);
            assert!(
                (center.0 - middle.0).abs() <= 1.0 && (center.1 - middle.1).abs() <= 1.0,
                "{bounds:?} in {middle:?}"
            );
            // A window shorter than the card makes room for all of it.
            assert_eq!(bin.request_mode(), card.request_mode());
            let (bin_min, bin_natural, ..) = bin.measure(vertical, card.width());
            assert_eq!((bin_min, bin_natural), (min, natural));
        };
        let press_wait = |window: &gtk::Window| {
            let force_quit = window.default_widget().unwrap();
            let wait = force_quit.next_sibling().unwrap();
            wait.downcast::<gtk::Button>().unwrap().emit_clicked();
        };

        let drawn = [false, true].map(|reduced| {
            animate(true, reduced);
            answers.borrow_mut().clear();
            let window = show();
            check_layout(&window);
            let (bin, card) = {
                let shown = ui.shown.borrow();
                (shown[&7].bin.clone(), shown[&7].card.clone())
            };
            let settled = card.compute_bounds(&window).unwrap().width();
            let frames = Rc::new(RefCell::new(Vec::new()));
            let (seen, on) = (frames.clone(), window.clone());
            window.frame_clock().unwrap().connect_after_paint(move |_| {
                if let Some(bounds) = card.compute_bounds(&on) {
                    seen.borrow_mut()
                        .push((bin.opacity(), bounds.width() / settled));
                }
            });
            let pressed = std::time::Instant::now();
            press_wait(&window);
            // Answered at once, while the dialog is still there; it takes
            // no more input and answers nothing more.
            let waited = [(7, CloseDialogResponse::Wait)];
            assert_eq!(*answers.borrow(), waited);
            assert!(window.is_visible(), "it went without fading out");
            assert!(!window.can_target());
            press_wait(&window);
            window.close();
            // The compositor's echo of the answer does not cut it short.
            ui.apply(vec![Update::Hide(7)], |_| String::new());
            assert!(window.is_visible());
            assert_eq!(*answers.borrow(), waited);
            while window.is_visible() {
                assert!(pressed.elapsed().as_secs() < 5, "it never went");
                spin(2);
            }
            let took = pressed.elapsed().as_secs_f64() * 1000.0;
            assert!(took >= TRANSITION_MS * SLOWDOWN, "it went in {took} ms");
            assert!(ui.leaving.borrow().is_empty());
            let drawn = frames.borrow().clone();
            drawn
        });

        // Shown again on its way out: a new dialog, which outlives the old
        // one's timers and answers.
        animate(true, false);
        answers.borrow_mut().clear();
        let old = show();
        ui.apply(vec![Update::Hide(7)], |_| String::new());
        spin(40);
        assert!(old.is_visible());
        let new = show();
        assert!(!old.is_visible() && new != old);
        spin(1300);
        assert!(new.is_visible() && new.can_target());
        assert!(answers.borrow().is_empty());
        press_wait(&new);
        assert_eq!(answers.borrow().len(), 1);

        // Locked: the one leaving goes at once too.
        assert!(new.is_visible());
        ui.hide_all();
        assert!(!new.is_visible() && ui.leaving.borrow().is_empty());

        // Animations off: gone as it answers.
        animate(false, false);
        let window = show();
        press_wait(&window);
        assert_eq!(answers.borrow().len(), 2);
        assert!(!window.is_visible() && ui.leaving.borrow().is_empty());
        drawn
    }

    /// The card as GTK draws it: scaling in with animations on, at its
    /// size at once with them off. The gtk-shell job runs this alone under
    /// private Xvfb with `TUNA_REQUIRE_CLOSE_DIALOG_GTK=1`, as gtk::init()
    /// takes the default main context for good, and requires its pass
    /// marker; anywhere else it skips.
    #[test]
    fn actual_gtk_card_scales_in_unless_animations_are_off() {
        if std::env::var("TUNA_REQUIRE_CLOSE_DIALOG_GTK").as_deref() != Ok("1") {
            eprintln!("skipping actual_gtk_card_scales_in_unless_animations_are_off: needs TUNA_REQUIRE_CLOSE_DIALOG_GTK=1");
            return;
        }
        styled_gtk();
        // Every width the card is drawn at, against its settled one.
        let scales = |animations: bool| -> Vec<f32> {
            animate(animations, false);
            let window = gtk::Window::new();
            window.add_css_class("tuna-close-dialog");
            window.set_default_size(600, 400);
            // A window's first frame sets up its renderer, which can take
            // longer than the animation: have it over before the card maps.
            window.present();
            spin(300);
            let (shade, _, card) = shaded_card();
            card.set_size_request(300, 150);
            let widths = Rc::new(RefCell::new(Vec::new()));
            let seen = widths.clone();
            let drawn = card.clone();
            // What each frame painted, once it is on screen.
            let shown = window.clone();
            window
                .frame_clock()
                .expect("a presented window's clock")
                .connect_after_paint(move |_| {
                    let bounds = drawn.compute_bounds(&shown);
                    if let Some(bounds) = bounds.filter(|_| drawn.width() > 0) {
                        seen.borrow_mut().push(bounds.width());
                    }
                });
            window.set_child(Some(&shade));
            spin(800);
            window.destroy();
            let widths = widths.borrow();
            let settled = *widths.last().expect("a drawn card");
            widths.iter().map(|width| width / settled).collect()
        };
        let on = scales(true);
        assert!(on.iter().any(|scale| *scale < 0.95), "{on:?}");
        assert!(
            on.iter().all(|scale| (0.79..1.03).contains(scale)),
            "{on:?}"
        );
        let off = scales(false);
        assert!(off.iter().all(|scale| *scale == 1.0), "{off:?}");
        println!(
            "CLOSE-DIALOG-SCALE-IN pass the close dialog's card scales in from {:.2} over {} frames, and draws all {} at its size with animations off",
            on.iter().copied().fold(1.0, f32::min),
            on.iter().filter(|scale| **scale != 1.0).count(),
            off.len()
        );
    }

    /// The whole dialog, laid out over its window and leaving
    /// (`vfunc_hide`). Run like the scale-in's test, alone under private
    /// Xvfb.
    #[test]
    fn actual_gtk_card_fades_and_scales_out_unless_animations_are_off() {
        if std::env::var("TUNA_REQUIRE_CLOSE_DIALOG_GTK").as_deref() != Ok("1") {
            eprintln!("skipping actual_gtk_card_fades_and_scales_out_unless_animations_are_off: needs TUNA_REQUIRE_CLOSE_DIALOG_GTK=1");
            return;
        }
        styled_gtk();
        let [full, reduced] = check_dialogs_leave();
        for (name, frames) in [("full", &full), ("reduced", &reduced)] {
            assert!(
                frames
                    .iter()
                    .any(|(opacity, _)| (0.0..0.9).contains(opacity)),
                "{name}: {frames:?}"
            );
            assert!(
                frames.windows(2).all(|pair| pair[1].0 <= pair[0].0),
                "{name}: {frames:?}"
            );
        }
        let faded = |frames: &[(f64, f32)]| frames.iter().filter(|(o, _)| *o < 1.0).count();
        assert!(full.iter().any(|(_, scale)| *scale < 0.95), "{full:?}");
        assert!(
            full.iter().all(|(opacity, scale)| {
                (f64::from(*scale) - (0.8 + 0.2 * opacity)).abs() < 0.01
            }),
            "{full:?}"
        );
        assert!(
            reduced.iter().all(|(_, scale)| (scale - 1.0).abs() < 1e-3),
            "{reduced:?}"
        );
        println!(
            "CLOSE-DIALOG-SCALE-OUT pass the shown dialog's card is as high as its wrapped text needs and centered over the window; an answered dialog fades and scales out to {:.2} over {} frames, only fades over {} with reduced motion, goes at once with animations off or when locked, answers once, and can be shown again meanwhile",
            full.iter().map(|(_, scale)| *scale).fold(1.0, f32::min),
            faded(&full),
            faded(&reduced)
        );
    }

    #[test]
    fn app_name_follows_the_window_tracker() {
        assert_eq!(
            app_name(Some("Text Editor"), Some("org.gnome.TextEditor")),
            "Text Editor"
        );
        assert_eq!(app_name(None, Some("hung-tool")), "hung-tool");
        assert_eq!(app_name(Some(""), Some("hung-tool")), "hung-tool");
        assert_eq!(app_name(None, None), "Unknown");
        assert_eq!(app_name(None, Some("")), "Unknown");
    }

    #[test]
    fn enter_forces_quit_and_escape_waits() {
        for key in [
            gtk::gdk::Key::Return,
            gtk::gdk::Key::KP_Enter,
            gtk::gdk::Key::ISO_Enter,
        ] {
            assert_eq!(response_for_key(key), Some(CloseDialogResponse::ForceClose));
        }
        assert_eq!(
            response_for_key(gtk::gdk::Key::Escape),
            Some(CloseDialogResponse::Wait)
        );
        assert_eq!(response_for_key(gtk::gdk::Key::space), None);
    }

    /// `property` of the style.css rule whose last selector is `selector`.
    pub(crate) fn css(selector: &str, property: &str) -> &'static str {
        let body = include_str!("style.css")
            .split_once(&format!("\n{selector} {{"))
            .unwrap_or_else(|| panic!("no rule for {selector}"))
            .1;
        body[..body.find('}').unwrap()]
            .split(';')
            .find_map(|d| d.trim().strip_prefix(&format!("{property}: ")))
            .unwrap_or_else(|| panic!("{selector} has no {property}"))
    }

    /// A one- or two-value CSS length, in px.
    pub(crate) fn px(selector: &str, property: &str) -> Vec<i64> {
        css(selector, property)
            .split(' ')
            .map(|v| v.trim_end_matches("px").parse().unwrap())
            .collect()
    }

    /// The card's padding, held as its children's margins, then the gaps
    /// over its content and its buttons.
    pub(crate) fn card_spacing_px() -> [i64; 3] {
        let child = ".tuna-close-dialog .modal-dialog > *";
        let padding = px(child, "margin-left")[0];
        assert_eq!(px(child, "margin-right")[0], padding);
        let first = ".tuna-close-dialog .modal-dialog > :first-child";
        assert_eq!(px(first, "margin-top")[0], padding);
        let last = ".tuna-close-dialog .modal-dialog > :last-child";
        assert_eq!(px(last, "margin-bottom")[0], padding);
        let top = px(".tuna-close-dialog .modal-dialog-content-box", "margin-top")[0];
        let leading = ".tuna-close-dialog .modal-dialog > .modal-dialog-content-box:first-child";
        assert_eq!(px(leading, "margin-top")[0], padding + top);
        let button_top = px(".tuna-close-dialog .modal-dialog-button-box", "margin-top")[0];
        [padding, top, button_top]
    }

    #[test]
    fn card_layout_adds_up_to_gnomes() {
        let gnome: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/close-dialog-reference.json"
        ))
        .expect("the reference parses");
        let rect = |v: &serde_json::Value| [0, 1, 2, 3].map(|i| v["rect"][i].as_i64().unwrap());
        let card = rect(&gnome["card"]);
        let title = rect(&gnome["title"]);
        let description = rect(&gnome["description"]);
        let [force_quit, wait] = [0, 1].map(|i| rect(&gnome["buttons"][i]));
        assert_eq!(gnome["buttons"][0]["label"], FORCE_QUIT);
        assert_eq!(gnome["buttons"][1]["label"], WAIT);

        let [content_width, content_spacing, card_spacing, button_spacing] =
            [CONTENT_WIDTH, CONTENT_SPACING, CARD_SPACING, BUTTON_SPACING].map(i64::from);
        let [padding, top, button_top] = card_spacing_px();
        assert_eq!(padding, i64::from(CARD_PADDING));
        let button = ".tuna-close-dialog .modal-dialog-button";
        let button_height = px(button, "min-height")[0] + 2 * px(button, "padding")[0];

        // Across: the padded content, and two equal buttons in it.
        assert_eq!(content_width, title[2]);
        assert_eq!(content_width, description[2]);
        assert_eq!(content_width + 2 * padding, card[2]);
        assert_eq!(padding, title[0] - card[0]);
        assert_eq!(button_spacing, wait[0] - force_quit[0] - force_quit[2]);
        assert_eq!(content_width - button_spacing, force_quit[2] + wait[2]);
        // Down: each gap, then the whole card.
        assert_eq!(padding + top, title[1] - card[1]);
        assert_eq!(content_spacing, description[1] - title[1] - title[3]);
        assert_eq!(
            card_spacing + button_top,
            force_quit[1] - description[1] - description[3]
        );
        assert_eq!([button_height; 2], [force_quit[3], wait[3]]);
        assert_eq!(
            2 * padding
                + top
                + title[3]
                + content_spacing
                + description[3]
                + card_spacing
                + button_top
                + button_height,
            card[3]
        );
    }

    #[test]
    fn focused_force_quit_has_gnomes_default_button_background() {
        // #d7e8fc24 in the reference: 0x24 / 255 is 0.14.
        assert_eq!(
            css(
                ".tuna-close-dialog .modal-dialog-button.suggested-action:focus",
                "background-color"
            ),
            "rgba(215, 232, 252, 0.14)"
        );
    }
}
