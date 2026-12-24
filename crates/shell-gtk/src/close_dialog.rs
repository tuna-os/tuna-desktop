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
//! It hides as `vfunc_hide` does: the window's dimming goes at once, and
//! the card fades out and scales to 0.8 over 150 ms with `EASE_OUT_QUAD`
//! (style.css `closing`), taking no input. The lock removes it at once.
//!
//! Divergences, stated plainly: gnome-shell dims only the window's surface
//! (a -0.3 `BrightnessContrastEffect`); here the layer surface dims the
//! window's frame with 30% black, which is what brightness -0.3 does.
//! After Force Quit the dialog goes with its killed window, whose close
//! effect does not draw it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_control::{CloseDialogResponse, MotionPolicy};
use tuna_shell_host::control::CloseDialogRequest;

/// closeDialog.js `_createDialogContent` description.
pub const DESCRIPTION: &str =
    "You may choose to wait a short while for it to continue or force the app to quit entirely";
/// closeDialog.js default button.
pub const FORCE_QUIT: &str = "Force Quit";
/// closeDialog.js Escape button.
pub const WAIT: &str = "Wait";

/// The card's class while shown: style.css scales it in as it is added.
const OPENING_CLASS: &str = "opening";

/// The shade's class while it dims the window.
const SHADE_CLASS: &str = "close-dialog-shade";
/// The card's class while it hides: style.css fades and scales it out.
const CLOSING_CLASS: &str = "closing";
/// closeDialog.js `DIALOG_TRANSITION_TIME`, as in style.css.
const DIALOG_TRANSITION_TIME: Duration = Duration::from_millis(150);

/// How long a hiding dialog stays for its animation; `None`: it goes at
/// once, as GTK runs no animation without full motion (motion.rs).
fn hide_time(motion: MotionPolicy) -> Option<Duration> {
    motion.allows_motion().then_some(DIALOG_TRANSITION_TIME)
}

// The card's layout, with the paddings in style.css. The unit test
// `card_layout_adds_up_to_gnomes` holds both to GNOME's measured dialog
// (tests/gnome-reference/close-dialog-reference.json).

/// Width of the card's content, 28em at GNOME's font size.
const CONTENT_WIDTH: i32 = 411;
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

/// The shade over the window, and the empty card centered in it.
fn shaded_card() -> (gtk::Box, gtk::Box) {
    // The window dimmed as by closeDialog.js FROZEN_WINDOW_BRIGHTNESS.
    let shade = gtk::Box::new(gtk::Orientation::Vertical, 0);
    shade.add_css_class(SHADE_CLASS);
    let card = gtk::Box::new(gtk::Orientation::Vertical, CARD_SPACING);
    card.set_property("accessible-role", gtk::AccessibleRole::AlertDialog);
    card.add_css_class("modal-dialog");
    card.add_css_class("close-dialog");
    card.set_halign(gtk::Align::Center);
    card.set_valign(gtk::Align::Center);
    card.set_vexpand(true);
    // `vfunc_show`'s scale-in, from the first frame on screen.
    card.connect_map(|card| card.add_css_class(OPENING_CLASS));
    shade.append(&card);
    (shade, card)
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
    card: gtk::Box,
    title: gtk::Label,
    force_quit: gtk::Button,
}

/// Every shown close dialog, by window id.
pub struct CloseDialogs {
    app: gtk::Application,
    answer: Answer,
    shown: RefCell<HashMap<u64, Dialog>>,
    /// The windows of dialogs still animating out, by window id.
    hiding: RefCell<HashMap<u64, gtk::Window>>,
    /// The control connection the shown dialogs came from.
    generation: Cell<Option<u64>>,
}

impl CloseDialogs {
    pub fn new(app: &gtk::Application, answer: Answer) -> Rc<Self> {
        Rc::new(Self {
            app: app.clone(),
            answer,
            shown: RefCell::default(),
            hiding: RefCell::default(),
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
        // One layer surface per window: a new dialog replaces a hiding one.
        self.remove_hiding(request.window);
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

    /// Hide `window`'s dialog without answering.
    pub fn hide(self: &Rc<Self>, window: u64) {
        let dialog = self.shown.borrow_mut().remove(&window);
        if let Some(dialog) = dialog {
            self.animate_out(window, dialog);
        }
    }

    /// Remove every dialog at once, without answering (lock, lost
    /// connection).
    pub fn hide_all(&self) {
        let shown = self.shown.take().into_values().map(|d| d.window);
        for window in shown.chain(self.hiding.take().into_values()) {
            window.destroy();
        }
    }

    /// `meta_close_dialog_response`: hide, then answer. Only a shown
    /// dialog answers, so a hiding one never does again.
    fn respond(self: &Rc<Self>, window: u64, response: CloseDialogResponse) {
        let Some(dialog) = self.shown.borrow_mut().remove(&window) else {
            return;
        };
        self.animate_out(window, dialog);
        (self.answer)(window, response);
    }

    /// `vfunc_hide`: undim the window, make the dialog inactive and ease
    /// its card out, then destroy it. The compositor gives a hiding dialog
    /// no input either (`windows/alive.rs`).
    fn animate_out(self: &Rc<Self>, id: u64, dialog: Dialog) {
        let Some(time) = hide_time(crate::motion::current()) else {
            dialog.window.destroy();
            return;
        };
        dialog.shade.remove_css_class(SHADE_CLASS);
        dialog.shade.set_can_target(false);
        // GTK starts the transition from the card's current look, so one
        // still scaling in turns back from there.
        dialog.card.remove_css_class(OPENING_CLASS);
        dialog.card.add_css_class(CLOSING_CLASS);
        self.hiding.borrow_mut().insert(id, dialog.window.clone());
        // A timer, not the frame clock: a surface that is not drawn, as in
        // the overview, gets no frames.
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(time, move || {
            if let Some(ui) = weak.upgrade() {
                // Not a later dialog of the same window.
                let ours = ui.hiding.borrow().get(&id) == Some(&dialog.window);
                if ours {
                    ui.remove_hiding(id);
                }
            }
        });
    }

    /// Destroy `window`'s hiding dialog now.
    fn remove_hiding(&self, window: u64) {
        let hiding = self.hiding.borrow_mut().remove(&window);
        if let Some(hiding) = hiding {
            hiding.destroy();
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
        let (shade, card) = shaded_card();
        let content = gtk::Box::new(gtk::Orientation::Vertical, CONTENT_SPACING);
        content.add_css_class("message-dialog-content");
        content.add_css_class("modal-dialog-content-box");
        // The labels fill this width and wrap in it, whatever the font.
        content.set_size_request(CONTENT_WIDTH, -1);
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

    /// One coordinate of a CSS `cubic-bezier` with control points `a`, `b`.
    fn bezier(a: f64, b: f64, t: f64) -> f64 {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    }

    /// closeDialog.js `vfunc_show`: scale 0.8 to 1 over
    /// `DIALOG_TRANSITION_TIME` with Clutter's `EASE_OUT_BACK`
    /// (clutter-easing.c `clutter_ease_out_back`).
    #[test]
    fn the_scale_in_is_clutters_ease_out_back() {
        let ([x1, y1, x2, y2], rest) = scale_in_rule();
        assert_eq!(rest, "animation: close-dialog-in 150ms");
        for step in 0..=20 {
            let t = f64::from(step) / 20.0;
            let p = t - 1.0;
            let clutter = p * p * ((1.70158 + 1.0) * p + 1.70158) + 1.0;
            assert!((bezier(x1, x2, t) - t).abs() < 1e-4, "time at {t}");
            assert!((bezier(y1, y2, t) - clutter).abs() < 1e-4, "scale at {t}");
        }
    }

    /// closeDialog.js `vfunc_hide`: opacity to 0 and scale to 0.8 over
    /// `DIALOG_TRANSITION_TIME` with Clutter's `EASE_OUT_QUAD`.
    #[test]
    fn the_hide_is_gnomes_fade_and_scale_out() {
        let closing = format!(".tuna-close-dialog .close-dialog.{CLOSING_CLASS}");
        assert_eq!(css(&closing, "opacity"), "0");
        assert_eq!(css(&closing, "transform"), "scale(0.8)");
        assert_eq!(css(&closing, "transition-property"), "opacity, transform");
        let ms = DIALOG_TRANSITION_TIME.as_millis();
        assert_eq!(css(&closing, "transition-duration"), format!("{ms}ms"));
        assert_eq!(ms, 150);
        let curve: Vec<f64> = css(&closing, "transition-timing-function")
            .trim_start_matches("cubic-bezier(")
            .trim_end_matches(')')
            .split(',')
            .map(|n| n.trim().parse().unwrap())
            .collect();
        for step in 0..=20 {
            let t = f64::from(step) / 20.0;
            assert!((bezier(curve[0], curve[2], t) - t).abs() < 1e-4);
            let clutter = crate::transient::ease_out_quad(t);
            let eased = bezier(curve[1], curve[3], t);
            assert!((eased - clutter).abs() < 1e-4, "at {t}");
        }
    }

    /// With animations off, or only fades, the dialog hides at once, as
    /// its card shows at once.
    #[test]
    fn the_hide_is_at_once_with_animations_off() {
        let policy = |on, reduced| MotionPolicy::from_gnome(on, reduced, 1.0);
        assert_eq!(hide_time(policy(true, false)), Some(DIALOG_TRANSITION_TIME));
        assert_eq!(hide_time(policy(false, false)), None);
        assert_eq!(hide_time(policy(true, true)), None);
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

    /// Run the main loop for `ms`.
    fn spin(ms: u64) {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < end {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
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
            crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
                animations, false, 1.0,
            ));
            let window = gtk::Window::new();
            window.add_css_class("tuna-close-dialog");
            window.set_default_size(600, 400);
            // A window's first frame sets up its renderer, which can take
            // longer than the animation: have it over before the card maps.
            window.present();
            spin(300);
            let (shade, card) = shaded_card();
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

    /// The opacity GTK draws `card` with, from its render node.
    fn drawn_opacity(card: &gtk::Box) -> f32 {
        use gtk::gsk;
        let snapshot = gtk::Snapshot::new();
        let shade = card.parent().expect("a card in its shade");
        shade.snapshot_child(card, &snapshot);
        let mut node = snapshot.to_node().expect("a drawn card");
        loop {
            node = if let Some(node) = node.downcast_ref::<gsk::OpacityNode>() {
                return node.opacity();
            } else if let Some(node) = node.downcast_ref::<gsk::TransformNode>() {
                node.child()
            } else {
                return 1.0;
            };
        }
    }

    /// The whole dialog as it hides (`vfunc_hide`), on the real widgets:
    /// it fades and scales out with animations on, goes at once with them
    /// off or when the session locks, and answers once. Run like the
    /// scale-in's test, alone under private Xvfb.
    #[test]
    fn actual_gtk_card_fades_and_scales_out_unless_animations_are_off() {
        if std::env::var("TUNA_REQUIRE_CLOSE_DIALOG_GTK").as_deref() != Ok("1") {
            eprintln!("skipping actual_gtk_card_fades_and_scales_out_unless_animations_are_off: needs TUNA_REQUIRE_CLOSE_DIALOG_GTK=1");
            return;
        }
        styled_gtk();
        let app = gtk::Application::new(None::<&str>, gtk::gio::ApplicationFlags::NON_UNIQUE);
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        let answers = Rc::new(RefCell::new(Vec::new()));
        let heard = answers.clone();
        let dialogs = CloseDialogs::new(
            &app,
            Rc::new(move |window, response| heard.borrow_mut().push((window, response))),
        );
        let animate = |on| {
            crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(on, false, 1.0));
        };
        let show = || {
            let request = CloseDialogRequest {
                window: 7,
                app_id: None,
                connector: None,
                x: 0,
                y: 0,
                width: 600,
                height: 400,
            };
            dialogs.apply(vec![Update::Show(request)], |_| "Hung".to_owned());
            spin(600);
            let shown = dialogs.shown.borrow();
            let dialog = &shown[&7];
            (
                dialog.window.clone(),
                dialog.shade.clone(),
                dialog.card.clone(),
                dialog.force_quit.clone(),
            )
        };

        // One hide: each frame's scale and opacity, and how long it took.
        let measure = || {
            let (window, shade, card, force_quit) = show();
            let settled = card.compute_bounds(&window).unwrap().width();
            assert_eq!(drawn_opacity(&card), 1.0);
            let frames = Rc::new(RefCell::new(Vec::new()));
            let gone = Rc::new(Cell::new(None));
            let (seen, shown, drawn) = (frames.clone(), window.clone(), card.clone());
            window
                .frame_clock()
                .expect("a presented window's clock")
                .connect_after_paint(move |_| {
                    if let Some(bounds) = drawn.compute_bounds(&shown) {
                        let scale = bounds.width() / settled;
                        seen.borrow_mut().push((scale, drawn_opacity(&drawn)));
                    }
                });
            let went = gone.clone();
            window.connect_unmap(move |_| went.set(Some(std::time::Instant::now())));
            let start = std::time::Instant::now();
            force_quit.emit_clicked();
            // Hiding, it takes no input and gives no second answer.
            assert!(window.is_visible(), "the dialog went without its animation");
            assert!(!shade.can_target());
            assert!(!shade.has_css_class("close-dialog-shade"), "still dimmed");
            force_quit.emit_clicked();
            window.close();
            while gone.get().is_none() && start.elapsed().as_secs() < 5 {
                spin(5);
            }
            assert_eq!(answers.take(), [(7, CloseDialogResponse::ForceClose)]);
            let took = gone.get().expect("the dialog never went") - start;
            assert!(took.as_millis() >= 150, "{took:?}");
            (frames.take(), took)
        };

        animate(true);
        // A software renderer may draw no late frame of a hide, so take
        // the first of a few that has one; every frame must be right.
        let mut best = None;
        for _ in 0..5 {
            let (frames, took) = measure();
            for (scale, opacity) in &frames {
                // Both ease alike, from 1 to 0.8 and to 0.
                assert!((scale - (0.8 + 0.2 * opacity)).abs() < 0.01, "{frames:?}");
            }
            assert!(
                frames.windows(2).all(|pair| pair[1].1 <= pair[0].1),
                "{frames:?}"
            );
            if let Some(last) = frames.last().filter(|frame| frame.1 < 0.5) {
                best = Some((*last, frames.len(), took));
                break;
            }
        }
        let (last, drawn, took) = best.expect("no frame past half of the hide in five");

        // The lock takes a dialog that is still hiding, and so does its
        // window's next one.
        let hide = || dialogs.apply(vec![Update::Hide(7)], |_| String::new());
        let (window, ..) = show();
        hide();
        spin(30);
        assert!(window.is_visible());
        dialogs.hide_all();
        assert!(!window.is_visible(), "the lock left a hiding dialog");
        let (window, ..) = show();
        hide();
        let (next, ..) = show();
        assert!(!window.is_visible() && next.is_visible());

        animate(false);
        hide();
        assert!(!next.is_visible(), "animated with animations off");
        assert!(answers.borrow().is_empty(), "hiding answered");
        println!(
            "CLOSE-DIALOG-SCALE-OUT pass the close dialog's card fades to {:.2} and scales to {:.2} over {} frames and goes after {} ms, answering once; it goes at once for the lock and with animations off",
            last.1,
            last.0,
            drawn,
            took.as_millis()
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
        let padding = px(".tuna-close-dialog .modal-dialog", "padding")[0];
        let top = px(
            ".tuna-close-dialog .modal-dialog-content-box",
            "padding-top",
        )[0];
        let button_top = px(".tuna-close-dialog .modal-dialog-button-box", "padding-top")[0];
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
