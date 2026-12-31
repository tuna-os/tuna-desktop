//! The share confirmation, the link offer and the warning of ADR 0020 as
//! layer-shell windows; `service.rs` serves them and decides when they show.
//!
//! The confirming button ignores `clicked`, which assistive technology can
//! emit: only a pointer, touch or key press that began after the delay counts,
//! dated by the event's own time and not by when the shell got to it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_host::share_prompt::{ConfirmDelay, DialogContent, Line, CANCEL, DIALOG_TIMEOUT};

#[path = "../../shell-common/src/share_prompter/service.rs"]
mod service;

use service::{Dialog, OnAnswer, Prompter, Surface, CLOSE};

const CARD_WIDTH: i32 = 480;
/// Kept free above and below the card.
const SCREEN_MARGIN: i32 = 48;

/// Now, on the clock of [`Instant`] and on that of input events.
type Now = (Instant, u32);

/// An event's time is in milliseconds of `CLOCK_MONOTONIC`, cut to 32 bits:
/// the compositor's DRM backend passes libinput's stamp on, and GLib reads the
/// same clock.
fn now() -> Now {
    (Instant::now(), (glib::monotonic_time() / 1000) as u32)
}

/// When an event stamped `time` happened. `None`, which confirms nothing, if
/// it has no time or one that is not in the last [`DIALOG_TIMEOUT`], as from
/// the future or another clock.
fn dated(time: u32, (now, now_ms): Now) -> Option<Instant> {
    let age = Duration::from_millis(now_ms.wrapping_sub(time).into());
    if time == gdk::CURRENT_TIME || age > DIALOG_TIMEOUT {
        return None;
    }
    now.checked_sub(age)
}

/// Since when a press on the confirming button has been down, and whether it
/// counts.
#[derive(Default)]
struct Press {
    delay: RefCell<ConfirmDelay>,
    /// The press that is down, and when it began if that is known.
    began: Cell<Option<Option<Instant>>>,
}

impl Press {
    fn shown(&self, shown_with_focus: bool, now: Instant) {
        self.delay
            .borrow_mut()
            .set_shown_with_focus(shown_with_focus, now);
        if !shown_with_focus {
            self.began.set(None);
        }
    }

    /// A press, or its repeat, which does not move when it began.
    fn begin(&self, at: Option<Instant>) {
        if self.began.get().is_none() {
            self.began.set(Some(at));
        }
    }

    /// Whether ending the press confirms.
    fn end(&self, on_button: bool) -> bool {
        self.began
            .take()
            .flatten()
            .is_some_and(|began| on_button && self.delay.borrow().accepts(began))
    }
}

/// Where a dialog's input gets its times, and the screen it must fit.
struct Clock {
    now: Box<dyn Fn() -> Now>,
    /// The time of the key event being handled.
    key_time: Box<dyn Fn(&gtk::EventControllerKey) -> u32>,
    /// The height of the smallest monitor now.
    screen: Box<dyn Fn() -> Option<i32>>,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            now: Box::new(now),
            key_time: Box::new(|keys| keys.current_event_time()),
            screen: Box::new(smallest_monitor_height),
        }
    }
}

/// The input of the confirming button.
struct Confirming {
    press: Press,
    clock: Clock,
    on_answer: OnAnswer,
    window: glib::WeakRef<gtk::Window>,
    card: glib::WeakRef<gtk::Box>,
    button: glib::WeakRef<gtk::Button>,
}

impl Confirming {
    /// A pointer or touch event on the button. `position` is the event's, on
    /// the window's surface.
    fn pointer(
        &self,
        kind: gdk::EventType,
        primary: bool,
        time: u32,
        position: Option<(f64, f64)>,
    ) {
        match kind {
            gdk::EventType::ButtonPress | gdk::EventType::TouchBegin if primary => {
                self.press.begin(dated(time, (self.clock.now)()));
            }
            gdk::EventType::ButtonRelease | gdk::EventType::TouchEnd if primary => {
                let (Some(window), Some(button)) = (self.window.upgrade(), self.button.upgrade())
                else {
                    return;
                };
                self.end(over(position, &button, &window));
            }
            gdk::EventType::TouchCancel | gdk::EventType::GrabBroken => {
                self.press.end(false);
            }
            _ => {}
        }
    }

    /// Ends the press, and confirms if it counts and the card still fits:
    /// the screen may have shrunk since it was built.
    fn end(&self, on_button: bool) {
        let whole = || {
            let card = self.card.upgrade();
            (self.clock.screen)()
                .zip(card)
                .is_some_and(|(height, card)| fits(&card, height))
        };
        if self.press.end(on_button) && whole() {
            (self.on_answer)(true);
        }
    }

    fn focused(&self) -> bool {
        self.button.upgrade().is_some_and(|b| b.has_focus())
    }

    /// Return and Space on the focused button. Returns whether it was one.
    fn key_pressed(&self, key: gdk::Key, time: u32) -> bool {
        let ours = activates(key) && self.focused();
        if ours {
            self.press.begin(dated(time, (self.clock.now)()));
        }
        ours
    }

    fn key_released(&self, key: gdk::Key) {
        if activates(key) {
            self.end(self.focused());
        }
    }
}

fn activates(key: gdk::Key) -> bool {
    [
        gdk::Key::Return,
        gdk::Key::KP_Enter,
        gdk::Key::ISO_Enter,
        gdk::Key::space,
    ]
    .contains(&key)
}

/// The dialog's widgets.
struct Card {
    root: gtk::Box,
    /// `Cancel`, or `Close` on the offer and a warning.
    cancel: gtk::Button,
    /// Not in the card of a warning, whose content names no second button.
    confirm: gtk::Button,
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(class);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_max_width_chars(1);
    label.set_hexpand(true);
    label.set_xalign(0.0);
    label
}

fn card(content: &DialogContent, dismiss: &str) -> Card {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 18);
    root.set_property("accessible-role", gtk::AccessibleRole::AlertDialog);
    root.update_property(&[gtk::accessible::Property::Label(content.title)]);
    root.add_css_class("modal-dialog");
    root.set_halign(gtk::Align::Center);
    root.set_valign(gtk::Align::Center);
    root.set_size_request(CARD_WIDTH, -1);
    root.append(&label(content.title, "message-dialog-title"));
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 6);
    for line in &content.lines {
        match line {
            Line::Field(name, value) => {
                let field = gtk::Box::new(gtk::Orientation::Vertical, 0);
                field.append(&label(name, "share-prompt-field"));
                field.append(&label(value, "message-dialog-description"));
                lines.append(&field);
            }
            Line::Text(text) => lines.append(&label(text, "message-dialog-description")),
        }
    }
    root.append(&lines);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    buttons.add_css_class("modal-dialog-button-box");
    buttons.set_homogeneous(true);
    let cancel = gtk::Button::with_label(dismiss);
    let confirm = gtk::Button::with_label(content.confirm);
    for button in [&cancel, &confirm] {
        button.add_css_class("modal-dialog-button");
    }
    buttons.append(&cancel);
    if !content.confirm.is_empty() {
        buttons.append(&confirm);
    }
    root.append(&buttons);
    Card {
        root,
        cancel,
        confirm,
    }
}

/// The height of the smallest monitor, as the compositor may pick any.
fn smallest_monitor_height() -> Option<i32> {
    let monitors = gdk::Display::default()?.monitors();
    (0..monitors.n_items())
        .filter_map(|i| monitors.item(i).and_downcast::<gdk::Monitor>())
        .map(|monitor| monitor.geometry().height())
        .min()
}

struct LayerDialogs {
    app: gtk::Application,
}

struct LayerDialog {
    window: gtk::Window,
    fade: crate::transient::ModalFade,
    cancel: gtk::Button,
}

impl LayerDialog {
    fn new(window: gtk::Window, card: &Card) -> Self {
        window.set_child(Some(&card.root));
        Self {
            fade: crate::transient::ModalFade::new(&window),
            cancel: card.cancel.clone(),
            window,
        }
    }
}

impl Dialog for LayerDialog {
    fn present(&self) {
        self.fade.present();
        self.cancel.grab_focus();
    }

    fn on_shown(&self, shown: Box<dyn FnOnce()>) {
        let shown = Rc::new(Cell::new(Some(shown)));
        self.window.connect_map(move |window| {
            let Some(clock) = window.frame_clock() else {
                return;
            };
            let shown = shown.clone();
            clock.connect_after_paint(move |_| {
                if let Some(shown) = shown.take() {
                    shown();
                }
            });
            window.queue_draw();
        });
    }
}

impl Drop for LayerDialog {
    fn drop(&mut self) {
        self.window.destroy();
    }
}

/// Whether `position`, on the window's surface, is on `button`.
fn over(position: Option<(f64, f64)>, button: &gtk::Button, window: &gtk::Window) -> bool {
    let (Some((x, y)), Some(bounds)) = (position, button.compute_bounds(window)) else {
        return false;
    };
    let (dx, dy) = window.surface_transform();
    bounds.contains_point(&gtk::graphene::Point::new((x - dx) as f32, (y - dy) as f32))
}

/// Hooks `card`'s buttons and `window`'s keys and focus to `on_answer`.
fn connect(window: &gtk::Window, card: &Card, on_answer: OnAnswer, clock: Clock) {
    let confirming = Rc::new(Confirming {
        press: Press::default(),
        clock,
        on_answer: on_answer.clone(),
        window: window.downgrade(),
        card: card.root.downgrade(),
        button: card.confirm.downgrade(),
    });
    let sync: Rc<dyn Fn(&gtk::Window)> = {
        let confirming = confirming.clone();
        Rc::new(move |w: &gtk::Window| {
            let shown = w.is_mapped() && w.is_active();
            confirming.press.shown(shown, (confirming.clock.now)().0);
        })
    };
    window.connect_is_active_notify({
        let sync = sync.clone();
        move |w| sync(w)
    });
    window.connect_map({
        let sync = sync.clone();
        move |w| sync(w)
    });
    window.connect_unmap(move |w| sync(w));

    let answer = on_answer.clone();
    card.cancel.connect_clicked(move |_| answer(false));

    let pointer = gtk::EventControllerLegacy::new();
    pointer.set_propagation_phase(gtk::PropagationPhase::Capture);
    pointer.connect_event({
        let confirming = confirming.clone();
        move |_, event| {
            let primary = event
                .downcast_ref::<gdk::ButtonEvent>()
                .is_none_or(|e| e.button() == gdk::BUTTON_PRIMARY);
            confirming.pointer(event.event_type(), primary, event.time(), event.position());
            glib::Propagation::Proceed
        }
    });
    card.confirm.add_controller(pointer);

    let answer = on_answer.clone();
    window.connect_close_request(move |_| {
        answer(false);
        glib::Propagation::Stop
    });

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let confirming = confirming.clone();
        move |keys, key, _, _| {
            if key == gdk::Key::Escape {
                on_answer(false);
                return glib::Propagation::Stop;
            }
            if confirming.key_pressed(key, (confirming.clock.key_time)(keys)) {
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    });
    keys.connect_key_released(move |_, key, _, _| confirming.key_released(key));
    window.add_controller(keys);
}

/// Hooks the buttons of the offer or a warning, and `window`'s closing and
/// Escape, to `on_answer`.
fn connect_notice(window: &gtk::Window, card: &Card, on_answer: OnAnswer) {
    let answer = on_answer.clone();
    card.cancel.connect_clicked(move |_| answer(false));
    let answer = on_answer.clone();
    card.confirm.connect_clicked(move |_| answer(true));
    let answer = on_answer.clone();
    window.connect_close_request(move |_| {
        answer(false);
        glib::Propagation::Stop
    });
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            on_answer(false);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys);
}

fn copy(text: &str) {
    if let Some(display) = gdk::Display::default() {
        display.clipboard().set_text(text);
    }
}

/// Whether `card` is shown in full on a screen of `screen_height`: nothing may
/// be cut off or scroll out of view.
fn fits(card: &gtk::Box, screen_height: i32) -> bool {
    card.measure(gtk::Orientation::Vertical, CARD_WIDTH).1 <= screen_height - SCREEN_MARGIN
}

impl LayerDialogs {
    /// The window of `content`'s card, not yet on screen. `None` if it does
    /// not fit.
    fn layer(&self, content: &DialogContent, dismiss: &str) -> Option<(LayerDialog, Card)> {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.set_title(Some(content.title));
        window.add_css_class("tuna-end-session");
        window.add_css_class("tuna-share-prompt");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::SHARE_PROMPT_NAMESPACE));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        let card = card(content, dismiss);
        let dialog = LayerDialog::new(window, &card);
        if !fits(&card.root, smallest_monitor_height()?) {
            return None;
        }
        Some((dialog, card))
    }
}

impl Surface for LayerDialogs {
    fn prepare(&self, content: &DialogContent, on_answer: OnAnswer) -> Option<Box<dyn Dialog>> {
        let (dialog, card) = self.layer(content, CANCEL)?;
        connect(&dialog.window, &card, on_answer, Clock::default());
        Some(Box::new(dialog))
    }

    fn prepare_notice(
        &self,
        content: &DialogContent,
        on_answer: OnAnswer,
    ) -> Option<Box<dyn Dialog>> {
        let (dialog, card) = self.layer(content, CLOSE)?;
        connect_notice(&dialog.window, &card, on_answer);
        Some(Box::new(dialog))
    }

    fn copy(&self, text: &str) {
        copy(text);
    }
}

pub fn start(app: &gtk::Application) -> Rc<Prompter> {
    service::start(Box::new(LayerDialogs { app: app.clone() }))
}

#[cfg(test)]
mod tests {
    use super::service::tests::*;
    use super::service::{values, Reply};
    use super::*;
    use gtk4::gio;
    use tuna_shell_host::share_prompt::{Request, CONFIRM_DELAY};

    mod a11y;

    #[test]
    fn share_prompter_press_counts_only_if_it_began_after_the_delay() {
        let start = Instant::now();
        let after = start + CONFIRM_DELAY;
        let press = Press::default();
        press.shown(true, start);
        press.begin(Some(start + Duration::from_millis(500)));
        press.begin(Some(after));
        assert!(!press.end(true), "began too early, though repeated later");
        assert!(!press.end(true), "no press at all");
        press.begin(Some(after));
        assert!(!press.end(false), "released elsewhere");
        press.begin(Some(after));
        press.shown(false, after);
        press.shown(true, after);
        assert!(!press.end(true), "focus was lost");
        press.begin(None);
        press.begin(Some(after + CONFIRM_DELAY));
        assert!(!press.end(true), "it is not known when it began");
        press.begin(Some(after + CONFIRM_DELAY));
        assert!(press.end(true));
    }

    #[test]
    fn share_prompter_dates_a_press_by_its_event() {
        let now = Instant::now() + DIALOG_TIMEOUT * 2;
        let ago = |ms| now.checked_sub(Duration::from_millis(ms));
        assert_eq!(dated(5000, (now, 5000)), ago(0));
        assert_eq!(dated(5000, (now, 6600)), ago(1600), "handled late");
        assert_eq!(dated(u32::MAX - 99, (now, 100)), ago(200), "32 bits wrap");
        assert_eq!(dated(0, (now, 100)), None, "no time");
        assert_eq!(dated(101, (now, 100)), None, "from the future");
        assert_eq!(dated(1, (now, 1_000_000)), None, "another clock");

        // Pressed 200 ms after focus, handled after a 1.6 s stall.
        let press = Press::default();
        press.shown(true, ago(1600).unwrap());
        press.begin(dated(8600, (now, 10_000)));
        assert!(!press.end(true), "began before the delay ended");
    }

    fn texts(widget: &gtk::Widget, into: &mut Vec<String>) {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            assert!(!label.uses_markup());
            assert_eq!(label.ellipsize(), gtk::pango::EllipsizeMode::None);
            into.push(label.text().to_string());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            texts(&widget, into);
            child = widget.next_sibling();
        }
    }

    fn shows_the_content() {
        let content = content();
        let card = card(&content, CANCEL);
        let mut shown = Vec::new();
        texts(card.root.upcast_ref(), &mut shown);
        assert_eq!(shown.first().map(String::as_str), Some(content.title));
        for line in &content.lines {
            match line {
                Line::Field(name, value) => {
                    assert!(shown.iter().any(|t| t == name), "{name}");
                    assert!(shown.contains(value), "{value}");
                }
                Line::Text(text) => assert!(shown.iter().any(|t| t == text), "{text}"),
            }
        }
        assert_eq!(card.cancel.label().as_deref(), Some(CANCEL));
        assert_eq!(card.confirm.label().as_deref(), Some(content.confirm));
        assert!(card.confirm.action_name().is_none());
    }

    fn offers_and_warns() {
        let [offered, warning] = notices();
        for (content, buttons) in [(&offered, 2), (&warning, 1)] {
            let card = card(content, CLOSE);
            let mut shown = Vec::new();
            texts(card.root.upcast_ref(), &mut shown);
            assert_eq!(shown.first().map(String::as_str), Some(content.title));
            assert!(shown.iter().any(|t| t == "plan.odt"));
            assert!(!shown.iter().any(|t| t.contains(URL)));
            assert!(fits(&card.root, 768));
            let row = card.cancel.parent().unwrap();
            assert_eq!(row.observe_children().n_items(), buttons);
            let dialog = LayerDialog::new(gtk::Window::new(), &card);
            let answers = Rc::new(RefCell::new(Vec::new()));
            let into = answers.clone();
            connect_notice(
                &dialog.window,
                &card,
                Rc::new(move |yes| into.borrow_mut().push(yes)),
            );
            let drawn = Rc::new(Cell::new(0));
            let count = drawn.clone();
            dialog.on_shown(Box::new(move || count.set(count.get() + 1)));
            assert_eq!(drawn.get(), 0, "not before it is presented");
            dialog.present();
            wait_until("the notice is drawn", || drawn.get() == 1);
            assert_eq!(
                GtkWindowExt::focus(&dialog.window),
                Some(card.cancel.clone().upcast())
            );
            card.cancel.emit_clicked();
            dialog.window.close();
            let keys = dialog.window.observe_controllers();
            let keys = (0..keys.n_items())
                .filter_map(|i| keys.item(i).and_downcast::<gtk::EventControllerKey>())
                .find(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
                .expect("the notice's keys");
            use gtk::glib::translate::IntoGlib;
            assert!(keys.emit_by_name::<bool>(
                "key-pressed",
                &[
                    &gdk::Key::Escape.into_glib(),
                    &0u32,
                    &gdk::ModifierType::empty()
                ],
            ));
            assert_eq!(answers.take(), [false, false, false]);
            if buttons == 2 {
                card.confirm.emit_clicked();
                assert_eq!(answers.take(), [true]);
            }
        }
    }

    fn copies_to_the_clipboard() {
        copy(URL);
        let clipboard = gdk::Display::default().unwrap().clipboard();
        let read = Rc::new(RefCell::new(None));
        let into = read.clone();
        clipboard.read_text_async(gio::Cancellable::NONE, move |text| {
            *into.borrow_mut() = Some(text);
        });
        wait_until("the clipboard is read", || read.borrow().is_some());
        let text = read.take().unwrap().unwrap();
        assert_eq!(text.as_deref(), Some(URL));
    }

    fn refuses_what_does_not_fit() {
        let card_for = |id: &str| {
            let fields = glib::VariantDict::new(None);
            for (key, value) in [
                ("operation", "share"),
                ("recipient-kind", "person"),
                ("recipient-name", "Ada"),
                ("recipient-id", id),
                ("file-name", "plan.odt"),
                ("path", "work/plan.odt"),
                ("drive", "Nextcloud"),
                ("host", "cloud.example"),
                ("new-access", "view"),
            ] {
                fields.insert(key, value);
            }
            let params = glib::Variant::tuple_from_iter([fields.end()]);
            let content = Request::parse(&values(&params).unwrap()).unwrap().content();
            card(&content, CANCEL).root
        };
        let ordinary = card_for("ada");
        assert!(fits(&ordinary, 768));
        assert!(!fits(&card_for(&"w".repeat(1024)), 768), "a very long id");
        let height = ordinary.measure(gtk::Orientation::Vertical, CARD_WIDTH).1;
        assert!(fits(&ordinary, height + SCREEN_MARGIN));
        assert!(!fits(&ordinary, height + SCREEN_MARGIN - 1), "the margin");
    }

    /// Long names that still fit leave every line and both buttons on
    /// screen, none cut off.
    fn shows_long_names_in_full() {
        let long = |word: &str| format!("{word} ").repeat(20).trim_end().to_owned();
        let fields = glib::VariantDict::new(None);
        for key in [
            "file-name",
            "path",
            "drive",
            "recipient-name",
            "creator-name",
        ] {
            fields.insert(key, long("Quarterly"));
        }
        for (key, value) in [
            ("operation", "change".to_owned()),
            ("recipient-kind", "group".to_owned()),
            ("recipient-id", "g".repeat(100)),
            ("creator-id", "c".repeat(100)),
            ("host", "cloud.example".to_owned()),
            ("access", "view".to_owned()),
            ("new-access", "edit".to_owned()),
        ] {
            fields.insert(key, value);
        }
        fields.insert("can-share-on", true);
        let params = glib::Variant::tuple_from_iter([fields.end()]);
        let content = Request::parse(&values(&params).unwrap()).unwrap().content();
        let card = card(&content, CANCEL);
        // As tall a screen as the card needs, so that this does not depend
        // on the fonts of the machine.
        let height = card.root.measure(gtk::Orientation::Vertical, CARD_WIDTH).1;
        assert!(fits(&card.root, height + SCREEN_MARGIN));
        let window = gtk::Window::new();
        window.set_default_size(CARD_WIDTH, height);
        window.set_child(Some(&card.root));
        window.present();
        wait_until("the card is laid out", || card.confirm.height() > 0);
        assert_eq!(card.root.width(), CARD_WIDTH, "long ids wrap");
        let mut widgets = vec![
            card.cancel.clone().upcast::<gtk::Widget>(),
            card.confirm.clone().upcast(),
        ];
        labels(card.root.upcast_ref(), &mut widgets);
        assert!(widgets.len() > content.lines.len());
        for widget in &widgets {
            let bounds = widget.compute_bounds(&card.root).unwrap();
            assert!(bounds.height() > 0.0, "{widget:?}");
            assert!(bounds.x() >= 0.0 && bounds.y() >= 0.0, "{bounds:?}");
            assert!(bounds.x() + bounds.width() <= card.root.width() as f32);
            assert!(bounds.y() + bounds.height() <= card.root.height() as f32);
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                assert!(!label.layout().is_ellipsized(), "{}", label.text());
                let needed = label.layout().pixel_size().1;
                assert!(label.height() >= needed, "{} is cut off", label.text());
            }
        }
        window.destroy();
    }

    fn labels(widget: &gtk::Widget, into: &mut Vec<gtk::Widget>) {
        if widget.is::<gtk::Label>() {
            into.push(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            labels(&widget, into);
            child = widget.next_sibling();
        }
    }

    fn focuses_cancel() {
        let content = content();
        let card = card(&content, CANCEL);
        let dialog = LayerDialog::new(gtk::Window::new(), &card);
        // GTK would pick the first button by itself.
        GtkWindowExt::set_focus(&dialog.window, Some(&card.confirm));
        dialog.present();
        assert_eq!(
            GtkWindowExt::focus(&dialog.window),
            Some(card.cancel.clone().upcast())
        );
    }

    const NONE: [bool; 0] = [];

    /// A dialog's widgets, connected as on screen, with a clock and event
    /// times that the test sets.
    struct Connected {
        window: gtk::Window,
        card: Card,
        answers: Rc<RefCell<Vec<bool>>>,
        /// Milliseconds since the test began.
        ms: Rc<Cell<u64>>,
        key_time: Rc<Cell<u32>>,
        screen: Rc<Cell<i32>>,
    }

    /// The event clock at the test's start: it wraps during the test.
    const EVENT_START: u32 = u32::MAX - 500;

    fn stamp(ms: u64) -> u32 {
        EVENT_START.wrapping_add(u32::try_from(ms).unwrap())
    }

    impl Connected {
        fn new() -> Self {
            let content = content();
            let card = card(&content, CANCEL);
            let window = gtk::Window::new();
            window.set_child(Some(&card.root));
            let answers = Rc::new(RefCell::new(Vec::new()));
            let ms = Rc::new(Cell::new(0));
            let key_time = Rc::new(Cell::new(0));
            let start = Instant::now();
            let screen = Rc::new(Cell::new(768));
            let clock = Clock {
                screen: Box::new({
                    let screen = screen.clone();
                    move || Some(screen.get())
                }),
                now: Box::new({
                    let ms = ms.clone();
                    move || (start + Duration::from_millis(ms.get()), stamp(ms.get()))
                }),
                key_time: Box::new({
                    let key_time = key_time.clone();
                    move |_| key_time.get()
                }),
            };
            let into = answers.clone();
            let on_answer: OnAnswer = Rc::new(move |yes| into.borrow_mut().push(yes));
            connect(&window, &card, on_answer, clock);
            Self {
                window,
                card,
                answers,
                ms,
                key_time,
                screen,
            }
        }

        fn keys(&self) -> gtk::EventControllerKey {
            let all = self.window.observe_controllers();
            (0..all.n_items())
                .filter_map(|i| all.item(i).and_downcast::<gtk::EventControllerKey>())
                .find(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
                .expect("the dialog's keys")
        }

        fn key_down(&self, key: gdk::Key, at: u64) -> bool {
            use gtk::glib::translate::IntoGlib;
            self.key_time.set(stamp(at));
            self.keys().emit_by_name::<bool>(
                "key-pressed",
                &[&key.into_glib(), &0u32, &gdk::ModifierType::empty()],
            )
        }

        fn key_up(&self, key: gdk::Key) {
            use gtk::glib::translate::IntoGlib;
            self.keys().emit_by_name::<()>(
                "key-released",
                &[&key.into_glib(), &0u32, &gdk::ModifierType::empty()],
            );
        }

        /// Return pressed at `at` and handled at `handled`: the answers.
        fn typed(&self, at: u64, handled: u64) -> Vec<bool> {
            self.ms.set(handled);
            self.key_down(gdk::Key::Return, at);
            self.key_up(gdk::Key::Return);
            self.answers.take()
        }

        /// Presents the window at `at` with the confirming button focused.
        fn show(&self, at: u64) {
            self.ms.set(at);
            self.window.present();
            wait_until("the window is active", || self.window.is_active());
            assert!(self.card.confirm.grab_focus());
        }
    }

    impl Drop for Connected {
        fn drop(&mut self) {
            self.window.destroy();
        }
    }

    fn only_cancels_without_a_press() {
        let dialog = Connected::new();
        dialog.card.confirm.emit_clicked();
        dialog.card.confirm.activate();
        assert!(dialog.answers.borrow().is_empty(), "only a press confirms");
        dialog.card.cancel.emit_clicked();
        dialog.show(0);
        assert!(dialog.key_down(gdk::Key::Escape, 0), "handled");
        dialog.window.close();
        assert_eq!(*dialog.answers.borrow(), [false, false, false]);
    }

    fn takes_a_key_press_only_after_the_delay() {
        let dialog = Connected::new();
        assert_eq!(dialog.typed(5000, 5000), NONE, "not on screen");
        dialog.show(10_000);
        assert_eq!(dialog.typed(10_999, 10_999), NONE, "within the delay");
        assert_eq!(dialog.typed(10_200, 11_800), NONE, "handled after a stall");
        assert_eq!(dialog.typed(11_900, 11_800), NONE, "an implausible time");
        assert_eq!(dialog.typed(11_000, 11_800), [true]);
        for key in [gdk::Key::KP_Enter, gdk::Key::ISO_Enter, gdk::Key::space] {
            assert!(dialog.key_down(key, 11_800));
            dialog.key_up(key);
            assert_eq!(dialog.answers.take(), [true]);
        }
        // A repeat does not move the start of a press.
        dialog.ms.set(10_500);
        dialog.key_down(gdk::Key::Return, 10_500);
        dialog.ms.set(11_800);
        dialog.key_down(gdk::Key::Return, 11_800);
        dialog.key_up(gdk::Key::Return);
        assert_eq!(dialog.answers.take(), NONE, "held since before");
        // Released after the focus moved to Cancel.
        dialog.key_down(gdk::Key::Return, 11_800);
        assert!(dialog.card.cancel.grab_focus());
        dialog.key_up(gdk::Key::Return);
        assert!(!dialog.key_down(gdk::Key::Return, 11_800), "Cancel's own");
        assert_eq!(dialog.answers.take(), NONE);

        // The screen shrank under the dialog: its card is no longer whole.
        dialog.screen.set(200);
        assert!(dialog.card.confirm.grab_focus());
        assert_eq!(dialog.typed(11_800, 11_800), NONE, "does not fit");
        dialog.screen.set(768);
        assert_eq!(dialog.typed(11_800, 11_800), [true]);

        // Focus to another window, the dialog still on screen.
        let other = gtk::Window::new();
        other.present();
        wait_until("the focus moves", || !dialog.window.is_active());
        assert_eq!(dialog.typed(12_000, 12_000), NONE, "unfocused");
        other.destroy();
        dialog.show(15_000);
        assert_eq!(dialog.typed(15_999, 15_999), NONE, "starts again");
        assert_eq!(dialog.typed(16_000, 16_000), [true]);

        // Losing the window starts the delay again.
        dialog.window.set_visible(false);
        wait_until("the window is unmapped", || !dialog.window.is_mapped());
        assert_eq!(dialog.typed(17_000, 17_000), NONE, "hidden");
        dialog.show(20_000);
        assert_eq!(dialog.typed(20_999, 20_999), NONE, "starts again");
        assert_eq!(dialog.typed(21_000, 21_000), [true]);
    }

    fn takes_a_pointer_press_only_on_the_button_after_the_delay() {
        use gdk::EventType::{ButtonPress, ButtonRelease, GrabBroken, TouchBegin};
        use gdk::EventType::{TouchCancel, TouchEnd};
        let dialog = Connected::new();
        dialog.show(0);
        let button = &dialog.card.confirm;
        wait_until("the button is laid out", || button.width() > 0);
        let bounds = button.compute_bounds(&dialog.window).unwrap();
        let (dx, dy) = dialog.window.surface_transform();
        let (x, y) = (
            f64::from(bounds.x() + bounds.width() / 2.0) + dx,
            f64::from(bounds.y() + bounds.height() / 2.0) + dy,
        );
        let (on, off) = (Some((x, y)), Some((x, y + 1000.0)));
        // The controller only takes these arguments off a real event.
        let screen = dialog.screen.clone();
        let confirming = Confirming {
            press: Press::default(),
            clock: Clock {
                now: Box::new(|| (Instant::now(), stamp(5000))),
                key_time: Box::new(|_| 0),
                screen: Box::new({
                    let screen = screen.clone();
                    move || Some(screen.get())
                }),
            },
            on_answer: Rc::new({
                let answers = dialog.answers.clone();
                move |yes| answers.borrow_mut().push(yes)
            }),
            window: dialog.window.downgrade(),
            card: dialog.card.root.downgrade(),
            button: button.downgrade(),
        };
        confirming.press.shown(
            true,
            Instant::now().checked_sub(Duration::from_secs(3)).unwrap(),
        );
        let click = |down, up, primary, time, position| {
            confirming.pointer(down, primary, time, on);
            confirming.pointer(up, primary, stamp(5000), position);
            dialog.answers.take()
        };
        let now = stamp(5000);
        assert_eq!(click(ButtonPress, ButtonRelease, true, now, on), [true]);
        assert_eq!(click(TouchBegin, TouchEnd, true, now, on), [true]);
        assert_eq!(click(ButtonPress, ButtonRelease, true, now, off), NONE);
        assert_eq!(click(ButtonPress, ButtonRelease, true, now, None), NONE);
        assert_eq!(click(ButtonPress, ButtonRelease, false, now, on), NONE);
        assert_eq!(click(ButtonPress, ButtonRelease, true, 0, on), NONE);
        // Within the delay, though handled long after it.
        assert_eq!(
            click(ButtonPress, ButtonRelease, true, stamp(2500), on),
            NONE
        );
        screen.set(200);
        assert_eq!(click(ButtonPress, ButtonRelease, true, now, on), NONE);
        assert_eq!(click(TouchBegin, TouchEnd, true, now, on), NONE);
        screen.set(768);
        assert_eq!(click(ButtonPress, ButtonRelease, true, now, on), [true]);
        for broken in [TouchCancel, GrabBroken] {
            confirming.pointer(TouchBegin, true, now, on);
            confirming.pointer(broken, true, now, on);
            confirming.pointer(TouchEnd, true, now, on);
            assert_eq!(dialog.answers.take(), NONE, "{broken:?}");
        }
    }

    // One test: GTK may only be used from the thread that initialized it.
    // gtk::init() takes the default main context for good, so ci.yml runs
    // this alone under xvfb with `TUNA_REQUIRE_SHARE_PROMPT=1`; anywhere
    // else it skips.
    #[test]
    fn share_prompter_dialog_on_real_widgets() {
        if std::env::var("TUNA_REQUIRE_SHARE_PROMPT").as_deref() != Ok("1") {
            eprintln!(
                "skipping share_prompter_dialog_on_real_widgets: needs TUNA_REQUIRE_SHARE_PROMPT=1"
            );
            return;
        }
        gtk::init().expect("actual GTK display required");
        shows_the_content();
        refuses_what_does_not_fit();
        shows_long_names_in_full();
        focuses_cancel();
        only_cancels_without_a_press();
        takes_a_key_press_only_after_the_delay();
        takes_a_pointer_press_only_on_the_button_after_the_delay();
        times_out_by_itself();
        offers_and_warns();
        copies_to_the_clipboard();
        println!("SHARE-PROMPT-DIALOG ran");
    }
}
