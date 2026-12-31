//! GNOME 51's screenshot UI (screenshot.js), opened by Print: the screen
//! frozen and dimmed outside the selection, a white-bordered selection
//! with round corner handles, and the panel: Selection / Screen / Window,
//! the photo and video switch, the capture button, the pointer toggle,
//! and the close button. Capturing saves to ~/Pictures/Screenshots, puts
//! the image on the clipboard and says so, as GNOME does.
//!
//! Window shows GNOME's window selectors (`UIWindowSelector`), one per
//! monitor: the active workspace's windows on it, pictured when the UI
//! opened and spread out as the overview spreads them, on the dark system
//! background; the focused one starts selected (with none focused, none
//! does), one selection across all monitors, ringed in the accent color
//! with a check; the arrows move it, between monitors too (with none
//! selected, they select the first), and Capture saves that window alone
//! at full size, or nothing with none selected. The video
//! switch records the selection or the screen instead
//! (`screencast.rs`), with GNOME's recording indicator in the panel and
//! the pointer in the recording if the pointer toggle is on.
//!
//! Screen shows GNOME's per-monitor screen selectors
//! (`_rebuildMonitorBins`, `screenshot_screens.rs`): every output frozen
//! on its own overlay, the others dimmed and the selected one framed in
//! white; the primary starts selected, the arrows move between monitors
//! and Capture saves the selected output alone, in its own pixels.
//!
//! The pointer toggle also puts the pointer, as it was when the UI
//! opened, into the frozen screen and so into Selection and Screen
//! screenshots.
//!
//! Not yet: the pointer in Window pictures or under the magnifier; the
//! area selection stays on the primary monitor.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::screencast::Recorder;
use crate::screenshot_request::{Done, Requests};
pub use crate::screenshot_rules::{
    drag, file_name, hit, initially_selected, parse_windows, Grab, ShotWindow, HANDLE,
    WINDOWS_REPLY,
};
use crate::screenshot_rules::{window_capture, WindowCapture};
use crate::screenshot_screens::{
    layout, neighbour, parse_outputs, recording_area, selected_on_open, window_neighbour,
    ShotOutput, OUTPUTS_REPLY,
};
pub use crate::screenshot_selection::{initial_selection, Rect};
use crate::screenshot_selection::{Direction, SelectionKeys};

/// The panel: 329x168, 4em above the bottom.
const PANEL_W: i32 = 329;
const PANEL_H: i32 = 168;
const PANEL_BOTTOM: i32 = 59;
/// `.screenshot-ui-window-selector-window-border`: 6px, outside the
/// window.
const WINDOW_BORDER: i32 = 6;
/// `.screenshot-ui-window-selector`: `$system_base_color` (dark).
const SELECTOR_BACKGROUND: (f64, f64, f64) = (34.0 / 255.0, 34.0 / 255.0, 38.0 / 255.0);

/// Says a screenshot was taken: (summary, body).
/// Post "Screenshot captured": summary, body, and the saved file (none
/// when the shot stays on the clipboard only), for Gradia's hand-off
/// (`crate::gradia`).
pub type Notify = Rc<dyn Fn(&str, &str, Option<&std::path::Path>)>;

/// Takes the focused window's picture and tells the saved file, or `None`.
/// Dropping the callback says `None` too.
pub type ShootWindow = Rc<dyn Fn(Done)>;

/// GNOME's `UIMode`: what the UI was opened for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UiMode {
    Screenshot,
    Screencast,
    /// `SCREENSHOT_ONLY`: an app waits for a picture, so no recording.
    ScreenshotOnly,
}

impl UiMode {
    fn offers_cast(self, supported: bool) -> bool {
        supported && self != Self::ScreenshotOnly
    }

    /// The mode of an opening in `self` that is then `asked` for again: an
    /// app's request makes it screenshot-only, anything else changes
    /// nothing.
    fn asked_again(self, asked: Self) -> Self {
        if asked == Self::ScreenshotOnly {
            asked
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Selection,
    Screen,
    Window,
}

/// What a key press does in the screenshot UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Binding {
    /// Escape: the grab's ungrab closes the UI.
    Close,
    /// `activate`: Return, Space or Ctrl+C.
    Capture,
    /// `selection` (S), `screen` (C), `window` (W).
    Mode(Mode),
    /// `screencast` (V).
    ToggleCast,
    /// `pointer` (P).
    TogglePointer,
    ToggleMicrophone,
    ToggleWebcam,
    /// `reset` (R).
    Reset,
    /// `move-*` (plain), `resize-selection-*-control/-shift` and
    /// `move-selection-*` with their Ctrl and Shift variants.
    Arrow {
        direction: Direction,
        alt: bool,
        ctrl: bool,
        shift: bool,
    },
    /// An arrow with modifiers no binding takes (Ctrl+Shift, Super):
    /// nothing happens, and the key stays inside the UI's grab.
    Unbound,
}

/// The binding a key press activates, as gnome-shell 51.0's
/// `ScreenshotUI` binding pool (`js/ui/screenshot.js`) matches it:
/// Clutter's `clutter_binding_pool_activate` compares the keyval and the
/// held Shift, Ctrl, Alt, Super and Hyper modifiers exactly, lock
/// modifiers ignored, so Ctrl+C captures while C picks Screen, and an
/// uppercase keyval (Shift or Caps Lock held) or KP_Enter has no binding.
/// Escape closes through the UI's grab whatever is held (`GrabHelper`).
/// Meta is left out of the comparison: GTK can report it for Alt.
fn binding(key: gdk::Key, modifiers: gdk::ModifierType) -> Option<Binding> {
    use gdk::ModifierType as M;
    let held =
        modifiers & (M::SHIFT_MASK | M::CONTROL_MASK | M::ALT_MASK | M::SUPER_MASK | M::HYPER_MASK);
    let plain = held.is_empty();
    let direction = match key {
        gdk::Key::Left => Some(Direction::Left),
        gdk::Key::Right => Some(Direction::Right),
        gdk::Key::Up => Some(Direction::Up),
        gdk::Key::Down => Some(Direction::Down),
        _ => None,
    };
    if let Some(direction) = direction {
        let (alt, ctrl, shift) = (
            held.contains(M::ALT_MASK),
            held.contains(M::CONTROL_MASK),
            held.contains(M::SHIFT_MASK),
        );
        let bound = !held.intersects(M::SUPER_MASK | M::HYPER_MASK) && !(ctrl && shift);
        return Some(if bound {
            Binding::Arrow {
                direction,
                alt,
                ctrl,
                shift,
            }
        } else {
            Binding::Unbound
        });
    }
    Some(match key {
        gdk::Key::Escape => Binding::Close,
        gdk::Key::Return | gdk::Key::space if plain => Binding::Capture,
        gdk::Key::c if held == M::CONTROL_MASK => Binding::Capture,
        gdk::Key::s if plain => Binding::Mode(Mode::Selection),
        gdk::Key::c if plain => Binding::Mode(Mode::Screen),
        gdk::Key::w if plain => Binding::Mode(Mode::Window),
        gdk::Key::v if plain => Binding::ToggleCast,
        gdk::Key::p if plain => Binding::TogglePointer,
        gdk::Key::m if plain => Binding::ToggleMicrophone,
        gdk::Key::b if plain => Binding::ToggleWebcam,
        gdk::Key::r if plain => Binding::Reset,
        _ => return None,
    })
}

/// One window in the selector: its picture and its button, and where
/// its monitor's selector puts it.
struct PickerWindow {
    texture: gdk::Texture,
    button: gtk::ToggleButton,
    focused: bool,
    output: String,
    slot: Rect,
}

/// One monitor as the UI froze it: its output and its picture.
struct Screen {
    output: ShotOutput,
    texture: gdk::Texture,
    /// The same with the pointer in it, on the monitor it was on.
    pointer_texture: Option<gdk::Texture>,
}

impl Screen {
    /// Read `output`'s pictures and delete their files, whether or not
    /// they could be read. `None` without the plain picture.
    fn read(output: ShotOutput) -> Option<Self> {
        let read = |path: &String| {
            let texture = gdk::Texture::from_filename(path).ok();
            let _ = std::fs::remove_file(path);
            texture
        };
        let texture = read(&output.path);
        let pointer_texture = output.pointer_path.as_ref().and_then(read);
        Some(Self {
            texture: texture?,
            pointer_texture,
            output,
        })
    }
}

/// The picture of a frozen screen that is shown and saved: the one with
/// the pointer if Show Pointer is on and the pointer was on that screen.
fn frozen_picture<'a, T>(plain: &'a T, with_pointer: Option<&'a T>, show_pointer: bool) -> &'a T {
    with_pointer.filter(|_| show_pointer).unwrap_or(plain)
}

/// The overlay over a monitor other than the primary: its screen and
/// window selectors (`UIMonitorBin`), never taking the keyboard.
struct ScreenWindow {
    window: gtk::Window,
    area: gtk::DrawingArea,
    /// Holds its window selector's buttons over `area`.
    fixed: gtk::Fixed,
}

pub struct ScreenshotUi {
    window: RefCell<Option<gtk::Window>>,
    app: gtk::Application,
    overlay: gtk::Overlay,
    canvas: gtk::DrawingArea,
    fixed: gtk::Fixed,
    panel: gtk::Box,
    close: gtk::Button,
    types: Vec<(Mode, gtk::ToggleButton)>,
    cast: gtk::ToggleButton,
    capture: gtk::Button,
    pointer: gtk::ToggleButton,
    microphone: gtk::ToggleButton,
    webcam: gtk::ToggleButton,
    /// The webcam picture of the recording in progress.
    bubble: RefCell<Option<crate::webcam_bubble::Bubble>>,
    /// The card choosing the camera and the microphone.
    sources: crate::screencast_sources::Sources,
    /// Where the panel was placed, which the card sits above.
    panel_at: Cell<(i32, i32)>,
    /// Every monitor, frozen on open, in the compositor's order.
    screens: RefCell<Vec<Screen>>,
    /// The screen the main overlay (panel, area and window selectors)
    /// covers: the primary monitor, where GNOME puts the panel.
    primary: Cell<usize>,
    /// The checked screen selector.
    selected_screen: Cell<usize>,
    /// The hovered screen selector (`:hover` dims it less).
    hovered_screen: Cell<Option<usize>>,
    /// The monitors the selectors were built for and the checked one,
    /// kept across openings as GNOME keeps its monitor bins.
    built: RefCell<Vec<(String, Rect)>>,
    selected_name: RefCell<Option<String>>,
    /// The other monitors' overlays.
    screen_windows: RefCell<Vec<ScreenWindow>>,
    /// The window selector's windows, pictured on open.
    windows: RefCell<Vec<PickerWindow>>,
    selection: Cell<Option<Rect>>,
    selection_keys: Cell<Option<SelectionKeys>>,
    mode: Cell<Mode>,
    grab: Cell<Option<(Grab, Rect, f64, f64)>>,
    /// Takes the focused window's screenshot (Window mode, when the
    /// compositor cannot picture every window) and tells the saved file.
    shoot_window: ShootWindow,
    notify: Notify,
    recorder: Rc<Recorder>,
    /// The file being recorded, to copy once it is finished.
    recording: Rc<Cell<Option<std::path::PathBuf>>>,
    move_pointer: Rc<dyn Fn((f64, f64))>,
    /// Who waits for this opening's screenshot (the portal).
    requests: Requests,
    /// The screen is being frozen, to show the UI in this mode; it is not
    /// shown yet.
    opening: Cell<Option<UiMode>>,
    /// Bumped by every close, so a freeze still under way is dropped.
    epoch: Cell<u64>,
    /// Freezes whose pictures are not read yet, those of closed UIs too.
    freezes: Cell<u32>,
    /// A colour pick holds the frozen pictures ([`crate::color_picker`]).
    picking: Rc<Cell<bool>>,
}

/// Put a finished recording on the clipboard as a file, so that it pastes
/// into a chat or a folder. A recording that left nothing is not copied.
fn copy_recording(app: &gtk::Application, path: &std::path::Path) {
    if !std::fs::metadata(path).is_ok_and(|file| file.len() > 0) {
        return;
    }
    let file = gtk::gio::File::for_path(path);
    let files = gdk::FileList::from_array(std::slice::from_ref(&file));
    let gnome = format!("copy\n{}", file.uri());
    let content = gdk::ContentProvider::new_union(&[
        gdk::ContentProvider::for_value(&files.to_value()),
        gdk::ContentProvider::for_bytes(
            "x-special/gnome-copied-files",
            &glib::Bytes::from_owned(gnome.into_bytes()),
        ),
    ]);
    set_clipboard_focused(Some(app), content, |_| {});
}

/// The bytes of the screenshot saved at `path`, which stays where it is.
fn saved_png(path: &std::path::Path) -> std::io::Result<glib::Bytes> {
    std::fs::read(path).map(glib::Bytes::from_owned)
}

/// Offer the saved screenshot's own bytes as `image/png` on the clipboard,
/// as GNOME 51 does for every capture. `then` hears whether it was copied.
pub fn copy_saved_png(path: &std::path::Path, then: impl FnOnce(bool) + 'static) {
    match saved_png(path) {
        Ok(bytes) => {
            let content = gdk::ContentProvider::for_bytes("image/png", &bytes);
            set_clipboard_focused(None, content, then);
        }
        Err(e) => {
            eprintln!("tuna-shell-gtk: the screenshot was not copied: {e}");
            then(false);
        }
    }
}

/// Set the clipboard to `content` and tell `then` whether that worked.
///
/// Wayland takes a selection only from a client that has just had input, and
/// a shortcut the compositor handles (a screenshot key, stopping a recording)
/// gives the shell none. An unseen window takes the keyboard for the moment
/// it takes to set the clipboard.
fn set_clipboard_focused(
    app: Option<&gtk::Application>,
    content: gdk::ContentProvider,
    then: impl FnOnce(bool) + 'static,
) {
    let window = gtk::Window::builder()
        .default_width(1)
        .default_height(1)
        .opacity(0.0)
        .build();
    window.set_application(app);
    window.init_layer_shell();
    window.set_layer(Layer::Overlay);
    window.set_keyboard_mode(KeyboardMode::Exclusive);
    let then = Rc::new(Cell::new(Some(then)));
    let focused = then.clone();
    window.connect_is_active_notify(move |window| {
        if !window.is_active() {
            return;
        }
        let Some(then) = focused.take() else {
            return;
        };
        let set = window.clipboard().set_content(Some(&content));
        if let Err(e) = &set {
            eprintln!("tuna-shell-gtk: the clipboard was not set: {e}");
        }
        window.destroy();
        then(set.is_ok());
    });
    window.present();
    // Never hold the keyboard, were focus not to come.
    let window = window.downgrade();
    glib::timeout_add_local_once(std::time::Duration::from_secs(1), move || {
        if let Some(then) = then.take() {
            eprintln!("tuna-shell-gtk: the clipboard was not set: no keyboard focus");
            if let Some(window) = window.upgrade() {
                window.destroy();
            }
            then(false);
        }
    });
}

fn icon_label_button(icon: &str, label: &str) -> gtk::ToggleButton {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(32);
    column.append(&image);
    let text = gtk::Label::new(Some(label));
    text.add_css_class("screenshot-ui-type-label");
    column.append(&text);
    let button = gtk::ToggleButton::builder().child(&column).build();
    button.add_css_class("screenshot-ui-type-button");
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button
}

impl ScreenshotUi {
    pub fn new(
        app: &gtk::Application,
        shoot_window: ShootWindow,
        notify: Notify,
        recorder: Rc<Recorder>,
        move_pointer: Rc<dyn Fn((f64, f64))>,
    ) -> Rc<Self> {
        let canvas = gtk::DrawingArea::new();
        canvas.set_accessible_role(gtk::AccessibleRole::Img);
        canvas.set_hexpand(true);
        canvas.set_vexpand(true);
        let fixed = gtk::Fixed::new();
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&canvas));
        overlay.add_overlay(&fixed);

        // The panel.
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 12);
        panel.add_css_class("screenshot-ui-panel");
        panel.set_size_request(PANEL_W, PANEL_H);
        let type_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let types = vec![
            (
                Mode::Selection,
                icon_label_button("screenshot-ui-area-symbolic", "Selection"),
            ),
            (
                Mode::Screen,
                icon_label_button("screenshot-ui-display-symbolic", "Screen"),
            ),
            (
                Mode::Window,
                icon_label_button("screenshot-ui-window-symbolic", "Window"),
            ),
        ];
        for (_, b) in &types {
            // GNOME's mode buttons: 89x76 each, 12px apart.
            b.set_size_request(89, 76);
            type_row.append(b);
        }
        panel.append(&type_row);
        let bottom = gtk::CenterBox::new();
        let shot_cast = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        shot_cast.add_css_class("screenshot-ui-shot-cast-container");
        shot_cast.set_valign(gtk::Align::Center);
        let shot = gtk::ToggleButton::builder()
            .child(&gtk::Image::from_icon_name("camera-photo-symbolic"))
            .active(true)
            .build();
        shot.add_css_class("screenshot-ui-shot-cast-button");
        shot.update_property(&[gtk::accessible::Property::Label("Screenshot")]);
        let cast = gtk::ToggleButton::builder()
            .child(&gtk::Image::from_icon_name("camera-web-symbolic"))
            .build();
        cast.add_css_class("screenshot-ui-shot-cast-button");
        cast.update_property(&[gtk::accessible::Property::Label("Record Screen")]);
        // The photo and video switch: one of the two is always on.
        cast.set_group(Some(&shot));
        // GNOME shows the switch only where screencasts work.
        cast.set_sensitive(crate::screencast::supported());
        shot_cast.append(&shot);
        shot_cast.append(&cast);
        bottom.set_start_widget(Some(&shot_cast));
        let capture = gtk::Button::new();
        capture.add_css_class("screenshot-ui-capture-button");
        let circle = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        circle.add_css_class("screenshot-ui-capture-button-circle");
        capture.set_child(Some(&circle));
        capture.set_valign(gtk::Align::Center);
        capture.set_halign(gtk::Align::Center);
        capture.update_property(&[gtk::accessible::Property::Label("Capture")]);
        bottom.set_center_widget(Some(&capture));
        let pointer = gtk::ToggleButton::builder()
            .child(&gtk::Image::from_icon_name(
                "screenshot-ui-show-pointer-symbolic",
            ))
            .build();
        pointer.add_css_class("screenshot-ui-show-pointer-button");
        pointer.set_valign(gtk::Align::Center);
        pointer.update_property(&[gtk::accessible::Property::Label("Show Pointer")]);
        // Only a recording has sound, so only video mode offers it.
        let microphone = gtk::ToggleButton::builder()
            .child(&gtk::Image::from_icon_name(
                "audio-input-microphone-symbolic",
            ))
            .tooltip_text("Record Microphone (M)")
            .visible(false)
            .build();
        microphone.add_css_class("screenshot-ui-show-pointer-button");
        microphone.set_valign(gtk::Align::Center);
        microphone.update_property(&[gtk::accessible::Property::Label("Record Microphone")]);
        let webcam = gtk::ToggleButton::builder()
            .child(&gtk::Image::from_icon_name("camera-web-symbolic"))
            .tooltip_text("Show Webcam (B)")
            .visible(false)
            .build();
        webcam.add_css_class("screenshot-ui-show-pointer-button");
        webcam.set_valign(gtk::Align::Center);
        webcam.update_property(&[gtk::accessible::Property::Label("Show Webcam")]);
        let end = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        end.append(&webcam);
        end.append(&microphone);
        end.append(&pointer);
        bottom.set_end_widget(Some(&end));
        panel.append(&bottom);
        fixed.put(&panel, 0.0, 0.0);
        let sources = crate::screencast_sources::Sources::new(PANEL_W);
        fixed.put(&sources.root, 0.0, 0.0);

        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("screenshot-ui-close-button");
        close.update_property(&[gtk::accessible::Property::Label("Close")]);
        fixed.put(&close, 0.0, 0.0);

        let ui = Rc::new(Self {
            window: RefCell::new(None),
            app: app.clone(),
            overlay: overlay.clone(),
            canvas,
            fixed,
            panel,
            close,
            types,
            cast,
            capture: capture.clone(),
            pointer,
            microphone,
            webcam,
            bubble: RefCell::default(),
            sources,
            panel_at: Cell::default(),
            screens: RefCell::new(Vec::new()),
            primary: Cell::new(0),
            selected_screen: Cell::new(0),
            hovered_screen: Cell::new(None),
            built: RefCell::new(Vec::new()),
            selected_name: RefCell::new(None),
            screen_windows: RefCell::new(Vec::new()),
            windows: RefCell::new(Vec::new()),
            selection: Cell::new(None),
            selection_keys: Cell::new(None),
            mode: Cell::new(Mode::Selection),
            grab: Cell::new(None),
            shoot_window,
            notify,
            recorder,
            recording: Rc::default(),
            move_pointer,
            requests: Requests::default(),
            opening: Cell::new(None),
            epoch: Cell::new(0),
            freezes: Cell::new(0),
            picking: Rc::default(),
        });

        {
            let weak = Rc::downgrade(&ui);
            ui.canvas.set_draw_func(move |_, cr, w, h| {
                if let Some(ui) = weak.upgrade() {
                    ui.draw(cr, f64::from(w), f64::from(h));
                }
            });
        }
        ui.add_screen_controllers(ui.canvas.upcast_ref(), None);
        for (mode, button) in &ui.types {
            let (weak, mode) = (Rc::downgrade(&ui), *mode);
            button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.set_mode(mode);
                }
            });
        }
        // A finished recording goes on the clipboard, however it was stopped.
        {
            let weak = Rc::downgrade(&ui);
            ui.recorder.watch(Rc::new(move |recording| {
                let Some(ui) = weak.upgrade() else { return };
                if !recording {
                    ui.bubble.take();
                    if let Some(path) = ui.recording.take() {
                        copy_recording(&ui.app, &path);
                    }
                }
            }));
        }
        for toggle in [&ui.webcam, &ui.microphone] {
            let weak = Rc::downgrade(&ui);
            toggle.connect_toggled(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.sync_sources();
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            ui.cast.connect_toggled(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.sync_cast();
                }
            });
        }
        {
            // What is shown is what is saved, on every monitor.
            let weak = Rc::downgrade(&ui);
            ui.pointer.connect_toggled(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.queue_draw_screens();
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            capture.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.capture();
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            ui.close.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.close();
                }
            });
        }
        // Drawing, moving and resizing the selection. The gesture sits
        // on the overlay, so presses the panel and window buttons leave
        // unclaimed reach it wherever they land.
        let drag_gesture = gtk::GestureDrag::new();
        {
            let weak = Rc::downgrade(&ui);
            drag_gesture.connect_drag_begin(move |_, x, y| {
                let Some(ui) = weak.upgrade() else { return };
                match ui.mode.get() {
                    Mode::Selection => {}
                    Mode::Screen => {
                        // A press on the primary's screen selector checks it.
                        ui.select_screen(ui.primary.get());
                        return;
                    }
                    Mode::Window => return,
                }
                let sel = ui.selection.get().unwrap_or(Rect {
                    x,
                    y,
                    w: 0.0,
                    h: 0.0,
                });
                ui.grab.set(Some((hit(&sel, x, y), sel, x, y)));
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            drag_gesture.connect_drag_update(move |_, dx, dy| {
                let Some(ui) = weak.upgrade() else { return };
                let Some((grab, start, px, py)) = ui.grab.get() else {
                    return;
                };
                let (w, h) = (f64::from(ui.canvas.width()), f64::from(ui.canvas.height()));
                ui.selection
                    .set(Some(drag(grab, start, (px, py), (dx, dy), (w, h))));
                ui.selection_keys.set(None);
                ui.describe_selection();
                ui.canvas.queue_draw();
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            drag_gesture.connect_drag_end(move |_, _, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.grab.set(None);
                }
            });
        }
        overlay.add_controller(drag_gesture);
        // GNOME's keys ([`binding`]): Escape closes, Enter/Space/Ctrl+C
        // capture, S/C/W pick the mode, V switches between screenshot and
        // screencast, P toggles the pointer. Arrows resize the current
        // edge; Alt moves, Ctrl adjusts by one pixel, Shift reaches the
        // edge, and R resets.
        let keys = gtk::EventControllerKey::new();
        // The mode toggle can own focus and consume Return/Space itself.
        // GNOME's overlay shortcuts precede focused button activation.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let weak = Rc::downgrade(&ui);
            keys.connect_key_pressed(move |_, key, _, modifiers| {
                let Some(ui) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let Some(action) = binding(key, modifiers) else {
                    return glib::Propagation::Proceed;
                };
                match action {
                    Binding::Close => ui.close(),
                    Binding::Capture => ui.capture(),
                    Binding::Mode(Mode::Window) => {
                        if !ui.cast.is_active() {
                            ui.set_mode(Mode::Window);
                        }
                    }
                    Binding::Mode(mode) => ui.set_mode(mode),
                    Binding::ToggleCast => {
                        if ui.cast.is_sensitive() {
                            ui.set_cast(!ui.cast.is_active());
                        }
                    }
                    Binding::TogglePointer => ui.pointer.set_active(!ui.pointer.is_active()),
                    Binding::ToggleMicrophone => {
                        if ui.cast.is_active() {
                            ui.microphone.set_active(!ui.microphone.is_active());
                        }
                    }
                    Binding::ToggleWebcam => {
                        if ui.cast.is_active() {
                            ui.webcam.set_active(!ui.webcam.is_active());
                        }
                    }
                    Binding::Reset => {
                        ui.selection.set(Some(initial_selection(
                            f64::from(ui.canvas.width()),
                            f64::from(ui.canvas.height()),
                        )));
                        // GNOME resetArea preserves the currently selected edge.
                        if let (Some(previous), Some(rect)) =
                            (ui.selection_keys.get(), ui.selection.get())
                        {
                            ui.selection_keys.set(Some(previous.reset_area(rect)));
                        }
                        ui.describe_selection();
                        ui.canvas.queue_draw();
                    }
                    Binding::Arrow {
                        direction,
                        alt,
                        ctrl,
                        shift,
                    } => {
                        if ui.mode.get() == Mode::Selection {
                            let Some(rect) = ui.selection.get() else {
                                return glib::Propagation::Proceed;
                            };
                            let mut selection = ui
                                .selection_keys
                                .get()
                                .unwrap_or_else(|| SelectionKeys::new(rect));
                            let rect = selection.adjust(
                                direction,
                                alt,
                                ctrl,
                                shift,
                                (f64::from(ui.canvas.width()), f64::from(ui.canvas.height())),
                            );
                            ui.selection_keys.set(Some(selection));
                            ui.selection.set(Some(rect));
                            ui.describe_selection();
                            ui.canvas.queue_draw();
                            (ui.move_pointer)(selection.cursor(alt));
                        } else if alt || ctrl || shift {
                            // Only the plain `move-*` bindings move
                            // between selectors.
                        } else if ui.mode.get() == Mode::Screen {
                            // `_moveFocus` on the screen selectors.
                            ui.move_screen(direction);
                        } else if !ui.screen_windows.borrow().is_empty() || ui.none_checked() {
                            ui.move_window(direction);
                        } else {
                            // `_moveFocus` on the window selector.
                            ui.overlay.child_focus(match direction {
                                Direction::Left => gtk::DirectionType::Left,
                                Direction::Right => gtk::DirectionType::Right,
                                Direction::Up => gtk::DirectionType::Up,
                                Direction::Down => gtk::DirectionType::Down,
                            });
                        }
                    }
                    Binding::Unbound => {}
                }
                glib::Propagation::Stop
            });
        }
        ui.overlay.add_controller(keys);
        ui.set_mode(Mode::Selection);
        ui
    }

    fn describe_selection(&self) {
        if let Some(rect) = self.selection.get() {
            self.canvas
                .update_property(&[gtk::accessible::Property::Label(&format!(
                    "Selected area at x {:.0}, y {:.0}, width {:.0}, height {:.0}",
                    rect.x, rect.y, rect.w, rect.h,
                ))]);
        }
    }

    /// The checked screen selector, for screen readers and proofs.
    fn describe_screen(&self) {
        let screens = self.screens.borrow();
        if let Some(screen) = screens.get(self.selected_screen.get()) {
            let r = screen.output.rect;
            self.canvas
                .update_property(&[gtk::accessible::Property::Label(&format!(
                    "Selected screen {} at x {:.0}, y {:.0}, width {:.0}, height {:.0}",
                    screen.output.name, r.x, r.y, r.w, r.h,
                ))]);
        }
    }

    fn set_mode(&self, mode: Mode) {
        self.mode.set(mode);
        for (m, button) in &self.types {
            button.set_active(*m == mode);
        }
        for w in self.windows.borrow().iter() {
            w.button.set_visible(mode == Mode::Window);
        }
        match mode {
            Mode::Screen => self.describe_screen(),
            Mode::Selection => self.describe_selection(),
            Mode::Window => {}
        }
        self.queue_draw_screens();
    }

    /// Redraw every monitor's overlay.
    fn queue_draw_screens(&self) {
        self.canvas.queue_draw();
        for other in self.screen_windows.borrow().iter() {
            other.area.queue_draw();
        }
    }

    /// Check screen selector `index`, unchecking the others
    /// (`notify::checked` in `_rebuildMonitorBins`).
    fn select_screen(&self, index: usize) {
        let Some(name) = self
            .screens
            .borrow()
            .get(index)
            .map(|s| s.output.name.clone())
        else {
            return;
        };
        self.selected_screen.set(index);
        *self.selected_name.borrow_mut() = Some(name);
        if self.mode.get() == Mode::Screen {
            self.describe_screen();
        }
        self.queue_draw_screens();
    }

    /// An arrow in Screen mode: the check moves to the monitor that way
    /// (`_moveFocus`), or stays.
    fn move_screen(&self, direction: Direction) {
        let rects: Vec<Rect> = self
            .screens
            .borrow()
            .iter()
            .map(|s| s.output.rect)
            .collect();
        if let Some(next) = neighbour(&rects, self.selected_screen.get(), direction) {
            self.select_screen(next);
        }
    }

    /// The window selector has windows and none of them is checked.
    fn none_checked(&self) -> bool {
        let windows = self.windows.borrow();
        !windows.is_empty() && !windows.iter().any(|w| w.button.is_active())
    }

    /// An arrow in Window mode with several monitors, or with no window
    /// checked: the check moves to the window that way, on this monitor or
    /// another ([`window_neighbour`]), or to the first. The keyboard stays
    /// with the main overlay.
    fn move_window(&self, direction: Direction) {
        let screens = self.screens.borrow();
        let monitors: Vec<Rect> = screens.iter().map(|s| s.output.rect).collect();
        let target = {
            let windows = self.windows.borrow();
            let slots: Vec<(usize, Rect)> = windows
                .iter()
                .filter_map(|w| {
                    let screen = screens.iter().position(|s| s.output.name == w.output)?;
                    Some((screen, w.slot))
                })
                .collect();
            let to = match windows.iter().position(|w| w.button.is_active()) {
                Some(from) => window_neighbour(&monitors, &slots, from, direction),
                None => (!slots.is_empty()).then_some(0),
            };
            to.map(|to| (windows[to].button.clone(), slots[to].0))
        };
        let Some((button, screen)) = target else {
            return;
        };
        button.set_active(true);
        // Keyboard focus follows only on the main overlay.
        if screen == self.primary.get() {
            button.grab_focus();
        } else {
            self.canvas.grab_focus();
        }
    }

    /// A screen selector's pointer handling on `widget`, the overlay of
    /// screen `index` (`None`: the primary's main overlay, whose drag
    /// gesture takes the press): a click checks it and hovering dims it
    /// less, in Screen mode, as the selector buttons GNOME shows there.
    fn add_screen_controllers(self: &Rc<Self>, widget: &gtk::Widget, index: Option<usize>) {
        if let Some(index) = index {
            let click = gtk::GestureClick::new();
            let weak = Rc::downgrade(self);
            click.connect_pressed(move |_, _, _, _| {
                let Some(ui) = weak.upgrade() else { return };
                if ui.mode.get() == Mode::Screen {
                    ui.select_screen(index);
                }
            });
            widget.add_controller(click);
        }
        let motion = gtk::EventControllerMotion::new();
        {
            let weak = Rc::downgrade(self);
            motion.connect_enter(move |_, _, _| {
                let Some(ui) = weak.upgrade() else { return };
                ui.hovered_screen
                    .set(Some(index.unwrap_or_else(|| ui.primary.get())));
                ui.queue_draw_screens();
            });
        }
        {
            let weak = Rc::downgrade(self);
            motion.connect_leave(move |_| {
                let Some(ui) = weak.upgrade() else { return };
                ui.hovered_screen.set(None);
                ui.queue_draw_screens();
            });
        }
        widget.add_controller(motion);
    }

    /// Switch between screenshot and screencast.
    fn set_cast(&self, cast: bool) {
        if cast {
            self.cast.set_active(true);
        } else if let Some(shot) = self.shot_button() {
            shot.set_active(true);
        }
        self.sync_cast();
    }

    fn shot_button(&self) -> Option<gtk::ToggleButton> {
        self.cast
            .prev_sibling()
            .and_then(|w| w.downcast::<gtk::ToggleButton>().ok())
    }

    /// GNOME's screencast mode (`_onCastButtonToggled`): the frozen
    /// screen gives way to the live one, the capture button turns red,
    /// and Window is off (recording a window is not supported).
    fn sync_cast(&self) {
        let cast = self.cast.is_active();
        self.microphone.set_visible(cast);
        self.webcam.set_visible(cast);
        self.sync_sources();
        if cast {
            self.capture.add_css_class("cast");
            if self.mode.get() == Mode::Window {
                self.set_mode(Mode::Selection);
            }
        } else {
            self.capture.remove_css_class("cast");
        }
        for (m, button) in &self.types {
            if *m == Mode::Window {
                button.set_sensitive(!cast);
            }
        }
        self.queue_draw_screens();
    }

    /// The card for what is turned on, just above the panel.
    fn sync_sources(&self) {
        let cast = self.cast.is_active();
        let webcam = cast && self.webcam.is_active();
        let microphone = cast && self.microphone.is_active();
        let height = self.sources.show(webcam, microphone);
        let (x, y) = self.panel_at.get();
        // Clear of the close button, which overlaps the panel's corner.
        let above = (y - height - 26).max(0);
        self.fixed
            .move_(&self.sources.root, f64::from(x), f64::from(above));
    }

    /// Freeze the screen and show the UI.
    pub fn open(self: &Rc<Self>) {
        self.open_in(UiMode::Screenshot);
    }

    /// `InteractiveScreenshotAsync`: the UI without its video switch.
    /// `done` gets the saved file, or `None` when the UI closes without
    /// one. A UI already open answers this request too, as GNOME's
    /// `screenshot-taken` and `closed` signals reach every invocation.
    pub fn open_for_request(self: &Rc<Self>, done: Done) {
        self.requests.add(done);
        self.open_in(UiMode::ScreenshotOnly);
    }

    /// GNOME closes the UI whenever the session mode changes
    /// (`_sessionUpdated`): the screen frozen before a lock is not there
    /// to capture after it.
    pub fn sync_lock(&self, locked: Option<bool>) {
        if locked == Some(true) && (self.opening.get().is_some() || self.window.borrow().is_some())
        {
            self.close();
        }
    }

    /// GNOME's `show-screen-recording-ui`: the UI in screencast mode, or
    /// the recording stopped when one is running.
    pub fn open_recording(self: &Rc<Self>) {
        if self.recorder.in_progress() {
            self.recorder.stop(|_| {});
            return;
        }
        self.open_in(UiMode::Screencast);
    }

    /// `_syncCastButton`: recording is offered where it works, and never
    /// to an app waiting for a picture.
    fn sync_cast_button(&self, mode: UiMode) {
        self.cast
            .set_sensitive(mode.offers_cast(crate::screencast::supported()));
    }

    /// Set by the colour picker while it runs: this UI then stays closed.
    pub fn picking(&self) -> Rc<Cell<bool>> {
        self.picking.clone()
    }

    /// Whether the UI is open or opening, or its pictures are still being
    /// written: the colour picker, which has them written to the same
    /// files, must wait.
    pub fn is_active(&self) -> bool {
        self.opening.get().is_some() || self.window.borrow().is_some() || self.freezes.get() > 0
    }

    fn open_in(self: &Rc<Self>, mode: UiMode) {
        if self.picking.get() {
            self.requests.take().finish(None);
            return;
        }
        if let Some(opening) = self.opening.get() {
            self.opening.set(Some(opening.asked_again(mode)));
            return;
        }
        if self
            .window
            .borrow()
            .as_ref()
            .is_some_and(|w| w.is_visible())
        {
            // Already open: an app's request only takes the switch away.
            if mode == UiMode::ScreenshotOnly {
                self.set_cast(false);
                self.sync_cast_button(mode);
            }
            return;
        }
        self.opening.set(Some(mode));
        self.epoch.set(self.epoch.get() + 1);
        let epoch = self.epoch.get();
        self.freezes.set(self.freezes.get() + 1);
        let dir = glib::user_runtime_dir();
        let outputs_dir = dir.join("tuna-screenshot-outputs");
        let windows_dir = dir.join("tuna-screenshot-windows");
        let weak = Rc::downgrade(self);
        gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |conn| {
            let Some(ui) = weak.upgrade() else { return };
            let Ok(conn) = conn else {
                ui.freezes.set(ui.freezes.get() - 1);
                ui.abandon(epoch);
                return;
            };
            let conn2 = conn.clone();
            // Every monitor frozen, each in its own pixels, as GNOME's
            // stage screenshot freezes them all.
            conn.call(
                Some("org.gnome.Shell.Screenshot"),
                "/org/gnome/Shell/Screenshot",
                "org.tuna.Screenshot",
                "ScreenshotOutputs",
                Some(&(outputs_dir.to_string_lossy().as_ref(),).to_variant()),
                glib::VariantTy::new(OUTPUTS_REPLY).ok(),
                gio::DBusCallFlags::NONE,
                10_000,
                gio::Cancellable::NONE,
                move |reply| {
                    let Some(ui) = weak.upgrade() else { return };
                    ui.freezes.set(ui.freezes.get() - 1);
                    let outputs = match reply {
                        Ok(reply) => parse_outputs(&reply),
                        Err(e) => {
                            eprintln!(
                                "tuna-shell-gtk: screenshot UI could not freeze the screen: {e}"
                            );
                            ui.abandon(epoch);
                            return;
                        }
                    };
                    let screens: Vec<Screen> =
                        outputs.into_iter().filter_map(Screen::read).collect();
                    if ui.epoch.get() != epoch {
                        // Closed (a lock) while the screen was being frozen.
                        return;
                    }
                    if screens.is_empty() {
                        eprintln!("tuna-shell-gtk: screenshot UI could not freeze the screen");
                        ui.abandon(epoch);
                        return;
                    }
                    *ui.screens.borrow_mut() = screens;
                    // Every window's picture for the window selector, as
                    // GNOME takes them when the UI opens.
                    let weak = Rc::downgrade(&ui);
                    conn2.call(
                        Some("org.gnome.Shell.Screenshot"),
                        "/org/gnome/Shell/Screenshot",
                        "org.tuna.Screenshot",
                        "ScreenshotWindows",
                        Some(&(windows_dir.to_string_lossy().as_ref(),).to_variant()),
                        glib::VariantTy::new(WINDOWS_REPLY).ok(),
                        gio::DBusCallFlags::NONE,
                        10_000,
                        gio::Cancellable::NONE,
                        move |reply| {
                            let Some(ui) = weak.upgrade() else { return };
                            let windows = match reply {
                                Ok(reply) => parse_windows(&reply),
                                Err(e) => {
                                    eprintln!("tuna-shell-gtk: no window selector: {e}");
                                    Vec::new()
                                }
                            };
                            if ui.epoch.get() != epoch {
                                for window in &windows {
                                    let _ = std::fs::remove_file(&window.path);
                                }
                                return;
                            }
                            ui.set_windows(windows);
                            ui.show_opening();
                        },
                    );
                },
            );
        });
    }

    /// The screen is frozen: show the UI in the mode it was last asked for.
    fn show_opening(self: &Rc<Self>) {
        let Some(mode) = self.opening.get() else {
            return;
        };
        self.sync_cast_button(mode);
        self.show(mode == UiMode::Screencast);
        self.opening.set(None);
    }

    /// Opening `epoch` failed before anything was shown.
    fn abandon(&self, epoch: u64) {
        if self.epoch.get() == epoch {
            self.opening.set(None);
            self.requests.take().finish(None);
        }
    }

    /// Build the window selector's buttons (screenshot.js
    /// `UIWindowSelectorWindow`): the picture at its slot's size, the 6px
    /// border around it and the check in the middle. [`Self::place_windows`]
    /// puts them on their monitors.
    fn set_windows(self: &Rc<Self>, shots: Vec<ShotWindow>) {
        self.remove_windows();
        let mut group: Option<gtk::ToggleButton> = None;
        let mut windows = Vec::new();
        for shot in shots {
            let texture = gdk::Texture::from_filename(&shot.path).ok();
            let _ = std::fs::remove_file(&shot.path);
            let Some(texture) = texture else { continue };
            let (w, h) = (
                shot.slot.w.round().max(1.0) as i32,
                shot.slot.h.round().max(1.0) as i32,
            );
            let picture = gtk::DrawingArea::new();
            picture.set_content_width(w);
            picture.set_content_height(h);
            if let Ok(surface) = texture_surface(&texture) {
                let (tw, th) = (f64::from(texture.width()), f64::from(texture.height()));
                picture.set_draw_func(move |_, cr, w, h| {
                    cr.scale(f64::from(w) / tw, f64::from(h) / th);
                    let _ = cr.set_source_surface(&surface, 0.0, 0.0);
                    cr.source().set_filter(gtk::cairo::Filter::Good);
                    let _ = cr.paint();
                });
            }
            let check = gtk::Image::from_icon_name("object-select-symbolic");
            check.add_css_class("screenshot-ui-window-selector-check");
            check.set_halign(gtk::Align::Center);
            check.set_valign(gtk::Align::Center);
            let content = gtk::Overlay::new();
            content.set_child(Some(&picture));
            content.add_overlay(&check);
            let button = gtk::ToggleButton::builder().child(&content).build();
            button.add_css_class("screenshot-ui-window-selector-window");
            let title = if shot.title.is_empty() {
                "Window".to_owned()
            } else {
                shot.title.clone()
            };
            button.update_property(&[gtk::accessible::Property::Label(&title)]);
            button.set_tooltip_text(Some(&title));
            button.set_size_request(w + 2 * WINDOW_BORDER, h + 2 * WINDOW_BORDER);
            match &group {
                Some(first) => button.set_group(Some(first)),
                None => group = Some(button.clone()),
            }
            // Focusing a window selects it, as in GNOME.
            button.connect_has_focus_notify(|b| {
                if b.has_focus() {
                    b.set_active(true);
                }
            });
            button.set_visible(self.mode.get() == Mode::Window);
            windows.push(PickerWindow {
                texture,
                button,
                focused: shot.focused,
                output: shot.output,
                slot: shot.slot,
            });
        }
        *self.windows.borrow_mut() = windows;
    }

    fn remove_windows(&self) {
        for old in self.windows.borrow_mut().drain(..) {
            if let Some(fixed) = old.button.parent().and_downcast::<gtk::Fixed>() {
                fixed.remove(&old.button);
            }
        }
    }

    /// Put each window's button in its monitor's selector and check the
    /// focused one, one check across all monitors. A window whose monitor
    /// has no overlay is left out.
    fn place_windows(&self) {
        {
            let screens = self.screens.borrow();
            let others = self.screen_windows.borrow();
            let primary = self.primary.get();
            self.windows.borrow_mut().retain(|w| {
                let Some(screen) = screens.iter().position(|s| s.output.name == w.output) else {
                    return false;
                };
                let fixed = if screen == primary {
                    Some(&self.fixed)
                } else {
                    // The other overlays, in screen order without the primary.
                    let other = screen - usize::from(screen > primary);
                    others.get(other).map(|o| &o.fixed)
                };
                let Some(fixed) = fixed else { return false };
                fixed.put(
                    &w.button,
                    w.slot.x - f64::from(WINDOW_BORDER),
                    w.slot.y - f64::from(WINDOW_BORDER),
                );
                true
            });
        }
        self.check_focused_window();
        // The panel and the close button stay above the windows.
        self.panel.insert_before(&self.fixed, None::<&gtk::Widget>);
        self.sources
            .root
            .insert_before(&self.fixed, None::<&gtk::Widget>);
        self.close.insert_before(&self.fixed, None::<&gtk::Widget>);
    }

    /// Check the focused window, if one is ([`initially_selected`]).
    fn check_focused_window(&self) {
        let windows = self.windows.borrow();
        let focused: Vec<bool> = windows.iter().map(|w| w.focused).collect();
        if let Some(window) = initially_selected(&focused).and_then(|i| windows.get(i)) {
            window.button.set_active(true);
        }
    }

    fn show(self: &Rc<Self>, cast: bool) {
        let monitors: Vec<gdk::Monitor> = WidgetExt::display(&self.canvas)
            .monitors()
            .iter::<gdk::Monitor>()
            .filter_map(Result::ok)
            .collect();
        let monitor_for = |name: &str| {
            monitors
                .iter()
                .find(|m| m.connector().as_deref() == Some(name))
                .cloned()
        };
        // The main overlay covers the primary, as GNOME's panel sits in
        // its primary monitor bin; another monitor needs a GDK monitor
        // to put its own overlay on.
        let outputs: Vec<ShotOutput> = {
            let mut screens = self.screens.borrow_mut();
            let main = screens.iter().position(|s| s.output.primary).unwrap_or(0);
            let mut index = 0;
            screens.retain(|s| {
                let keep = index == main || monitor_for(&s.output.name).is_some();
                index += 1;
                keep
            });
            screens.iter().map(|s| s.output.clone()).collect()
        };
        let primary = outputs.iter().position(|o| o.primary).unwrap_or(0);
        self.primary.set(primary);
        let selected = {
            let previous = self.selected_name.borrow().clone();
            selected_on_open(&self.built.borrow(), previous.as_deref(), &outputs).unwrap_or(primary)
        };
        self.selected_screen.set(selected);
        *self.selected_name.borrow_mut() = outputs.get(selected).map(|o| o.name.clone());
        *self.built.borrow_mut() = layout(&outputs);
        self.hovered_screen.set(None);
        let monitor = outputs
            .get(primary)
            .map(|o| (o.rect.w.round() as i32, o.rect.h.round() as i32))
            .or_else(|| {
                monitors.first().map(|m| {
                    let g = m.geometry();
                    (g.width(), g.height())
                })
            })
            .unwrap_or((1280, 800));
        if self.selection.get().is_none_or(|r| {
            r.x < 0.0
                || r.y < 0.0
                || r.x + r.w > f64::from(monitor.0)
                || r.y + r.h > f64::from(monitor.1)
        }) {
            self.selection.set(Some(initial_selection(
                f64::from(monitor.0),
                f64::from(monitor.1),
            )));
        }
        self.selection_keys.set(None);
        self.describe_selection();
        let px = (monitor.0 - PANEL_W) / 2;
        let py = monitor.1 - PANEL_BOTTOM - PANEL_H;
        self.fixed.move_(&self.panel, f64::from(px), f64::from(py));
        self.panel_at.set((px, py));
        self.sources.refresh();
        self.sync_sources();
        self.fixed.move_(
            &self.close,
            f64::from(px + PANEL_W - 30),
            f64::from(py - 18),
        );
        let others: Vec<ScreenWindow> = outputs
            .iter()
            .enumerate()
            .filter(|&(index, _)| index != primary)
            .filter_map(|(index, output)| {
                Some(self.new_screen_window(index, output, &monitor_for(&output.name)?))
            })
            .collect();
        *self.screen_windows.borrow_mut() = others;
        self.place_windows();
        self.set_cast(cast);
        self.set_mode(self.mode.get());
        let window = self
            .window
            .borrow()
            .clone()
            .unwrap_or_else(|| self.new_window());
        if let Some(output) = outputs.get(primary) {
            window.set_monitor(monitor_for(&output.name).as_ref());
        }
        *self.window.borrow_mut() = Some(window.clone());
        let others: Vec<gtk::Window> = self
            .screen_windows
            .borrow()
            .iter()
            .map(|o| o.window.clone())
            .collect();
        for other in others {
            other.present();
        }
        // With several monitors the checked window may be on another one,
        // and with no window focused none is checked: no window button here
        // may take the keyboard, and with it the check, as the overlay is
        // mapped.
        let keep_keyboard = !self.screen_windows.borrow().is_empty() || self.none_checked();
        self.canvas.set_focusable(keep_keyboard);
        window.present();
        if keep_keyboard {
            self.canvas.grab_focus();
            self.check_focused_window();
        }
    }

    /// The overlay over a monitor other than the primary: its frozen
    /// picture and its screen selector (`UIMonitorBin`). The main overlay
    /// keeps the keyboard; Escape there closes this one too.
    fn new_screen_window(
        self: &Rc<Self>,
        index: usize,
        output: &ShotOutput,
        monitor: &gdk::Monitor,
    ) -> ScreenWindow {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.add_css_class("tuna-screenshot-ui");
        window.set_title(Some("Screenshot"));
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::SCREENSHOT_NAMESPACE));
        window.set_monitor(Some(monitor));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);
        let area = gtk::DrawingArea::new();
        area.set_accessible_role(gtk::AccessibleRole::Img);
        area.update_property(&[gtk::accessible::Property::Label(&format!(
            "Screen {}",
            output.name
        ))]);
        area.set_hexpand(true);
        area.set_vexpand(true);
        {
            let weak = Rc::downgrade(self);
            area.set_draw_func(move |_, cr, w, h| {
                if let Some(ui) = weak.upgrade() {
                    ui.draw_other(cr, index, f64::from(w), f64::from(h));
                }
            });
        }
        let fixed = gtk::Fixed::new();
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&area));
        overlay.add_overlay(&fixed);
        window.set_child(Some(&overlay));
        // On the overlay: the window selector's `fixed` covers the area.
        self.add_screen_controllers(overlay.upcast_ref(), Some(index));
        // Closed from outside (its output went away): the UI closes, as
        // through Escape.
        let weak = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.close();
            }
            glib::Propagation::Stop
        });
        ScreenWindow {
            window,
            area,
            fixed,
        }
    }

    fn new_window(self: &Rc<Self>) -> gtk::Window {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.add_css_class("tuna-screenshot-ui");
        window.set_title(Some("Screenshot"));
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::SCREENSHOT_NAMESPACE));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);

        window.set_child(Some(&self.overlay));
        // The layer-shell `closed` event becomes an xdg-toplevel close
        // request. Retire that surface through the same path as Escape.
        let weak = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        // GTK's destroy signal waits for the final object reference, while
        // direct GtkWindow.destroy removes its native surface immediately.
        // Retire on unrealize so the held reference cannot keep a dead
        // window in the slot. Finish destruction after signal emission.
        let weak = Rc::downgrade(self);
        window.connect_unrealize(move |window| {
            if let Some(ui) = weak.upgrade() {
                let current = ui
                    .window
                    .borrow()
                    .as_ref()
                    .is_some_and(|current| current == window);
                if current {
                    ui.window.borrow_mut().take();
                    window.set_child(None::<&gtk::Widget>);
                    ui.close();
                    let retired = window.clone();
                    glib::idle_add_local_once(move || retired.destroy());
                }
            }
        });
        window
    }

    fn close(&self) {
        // Remove the retired toplevel before GTK's AT-SPI root can
        // return its unrealized context for a stale child index. Content
        // and shortcuts persist; each opening gets a fresh layer surface.
        let retired = self.window.borrow_mut().take();
        if let Some(window) = retired {
            window.set_child(None::<&gtk::Widget>);
            window.destroy();
        }
        self.remove_windows();
        let others: Vec<ScreenWindow> = self.screen_windows.borrow_mut().drain(..).collect();
        for other in others {
            other.window.destroy();
        }
        self.screens.borrow_mut().clear();
        self.opening.set(None);
        self.epoch.set(self.epoch.get() + 1);
        // GNOME's `closed`: whoever still waits gets no picture.
        self.requests.take().finish(None);
    }

    /// Screen `index` as it was frozen, with the pointer if Show Pointer
    /// is on: what its overlay shows and a screenshot of it saves.
    fn frozen(&self, index: usize) -> Option<gdk::Texture> {
        self.screens.borrow().get(index).map(|s| {
            frozen_picture(
                &s.texture,
                s.pointer_texture.as_ref(),
                self.pointer.is_active(),
            )
            .clone()
        })
    }

    /// Screen `index` frozen, scaled to its overlay's logical size.
    fn paint_frozen(&self, cr: &gtk::cairo::Context, index: usize, w: f64, h: f64) {
        let Some(texture) = self.frozen(index) else {
            return;
        };
        let sx = w / f64::from(texture.width());
        let sy = h / f64::from(texture.height());
        cr.save().ok();
        cr.scale(sx, sy);
        if let Ok(surface) = texture_surface(&texture) {
            let _ = cr.set_source_surface(&surface, 0.0, 0.0);
            let _ = cr.paint();
        }
        cr.restore().ok();
    }

    /// `.screenshot-ui-screen-selector` over screen `index`: the checked
    /// one a 2px white frame, the others dimmed to 50% black (30% while
    /// hovered).
    fn draw_screen_selector(&self, cr: &gtk::cairo::Context, index: usize, w: f64, h: f64) {
        if index == self.selected_screen.get() {
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.set_line_width(2.0);
            cr.rectangle(1.0, 1.0, w - 2.0, h - 2.0);
            let _ = cr.stroke();
        } else {
            let alpha = if self.hovered_screen.get() == Some(index) {
                0.3
            } else {
                0.5
            };
            cr.set_source_rgba(0.0, 0.0, 0.0, alpha);
            let _ = cr.paint();
        }
    }

    /// Another monitor's overlay: its frozen picture under its screen
    /// selector, shaded outside the area selection (which is on the
    /// primary) or covered by the window selector's background.
    fn draw_other(&self, cr: &gtk::cairo::Context, index: usize, w: f64, h: f64) {
        if self.mode.get() == Mode::Window {
            let (r, g, b) = SELECTOR_BACKGROUND;
            cr.set_source_rgb(r, g, b);
            let _ = cr.paint();
            return;
        }
        if !self.cast.is_active() {
            self.paint_frozen(cr, index, w, h);
        }
        match self.mode.get() {
            Mode::Selection => {
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.5);
                let _ = cr.paint();
            }
            Mode::Screen => self.draw_screen_selector(cr, index, w, h),
            Mode::Window => {}
        }
    }

    fn draw(&self, cr: &gtk::cairo::Context, w: f64, h: f64) {
        if self.mode.get() == Mode::Window {
            // The window selector covers the screen.
            let (r, g, b) = SELECTOR_BACKGROUND;
            cr.set_source_rgb(r, g, b);
            let _ = cr.paint();
            return;
        }
        // Screencast mode shows the live screen through the UI.
        if !self.cast.is_active() {
            self.paint_frozen(cr, self.primary.get(), w, h);
        }
        match self.mode.get() {
            Mode::Selection => {
                let Some(sel) = self.selection.get() else {
                    return;
                };
                // Shade outside the selection at 50% (four rectangles).
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.5);
                cr.rectangle(0.0, 0.0, w, sel.y);
                cr.rectangle(0.0, sel.y + sel.h, w, h - sel.y - sel.h);
                cr.rectangle(0.0, sel.y, sel.x, sel.h);
                cr.rectangle(sel.x + sel.w, sel.y, w - sel.x - sel.w, sel.h);
                let _ = cr.fill();
                // The 2px white border, inside the selection.
                cr.set_source_rgb(1.0, 1.0, 1.0);
                cr.set_line_width(2.0);
                cr.rectangle(
                    sel.x + 1.0,
                    sel.y + 1.0,
                    (sel.w - 2.0).max(0.0),
                    (sel.h - 2.0).max(0.0),
                );
                let _ = cr.stroke();
                // The handles: 24px white discs on a soft shadow.
                for (cx, cy) in [
                    (sel.x, sel.y),
                    (sel.x + sel.w, sel.y),
                    (sel.x, sel.y + sel.h),
                    (sel.x + sel.w, sel.y + sel.h),
                ] {
                    cr.set_source_rgba(0.0, 0.0, 0.0, 0.2);
                    cr.arc(cx, cy + 1.0, HANDLE / 2.0 + 2.0, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                    cr.set_source_rgb(1.0, 1.0, 1.0);
                    cr.arc(cx, cy, HANDLE / 2.0, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                }
            }
            Mode::Screen => self.draw_screen_selector(cr, self.primary.get(), w, h),
            Mode::Window => {}
        }
    }

    fn capture(self: &Rc<Self>) {
        let (w, h) = (self.canvas.width().max(1), self.canvas.height().max(1));
        let full = Rect {
            x: 0.0,
            y: 0.0,
            w: f64::from(w),
            h: f64::from(h),
        };
        let rect_of = |index: usize| self.screens.borrow().get(index).map(|s| s.output.rect);
        if self.cast.is_active() {
            let selection = match self.mode.get() {
                Mode::Selection => match self.selection.get() {
                    Some(sel) if sel.w >= 1.0 && sel.h >= 1.0 => Some(sel),
                    _ => return,
                },
                _ => None,
            };
            let primary = rect_of(self.primary.get()).unwrap_or(full);
            let selected = rect_of(self.selected_screen.get()).unwrap_or(primary);
            let area = recording_area(selection, primary, selected);
            let draw_cursor = self.pointer.is_active();
            let microphone = self.microphone.is_active();
            self.recorder
                .set_microphone(microphone.then(|| self.sources.microphone()));
            // Opened first, to be in the recording from its start.
            let bubble = self
                .webcam
                .is_active()
                .then(|| crate::webcam_bubble::open(&self.app, area, &self.sources.camera()))
                .flatten();
            self.bubble.replace(bubble);
            // Close first, so the UI is not recorded.
            self.close();
            let recorder = self.recorder.clone();
            let recording = self.recording.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
                let template = crate::screencast::TEMPLATE;
                recorder.start(
                    area,
                    draw_cursor,
                    template,
                    None,
                    move |result| match result {
                        Ok(path) => recording.set(Some(path)),
                        Err(e) => eprintln!("tuna-shell-gtk: screencast did not start: {e}"),
                    },
                );
            });
            return;
        }
        match self.mode.get() {
            Mode::Window => {
                let (taken, chosen) = {
                    let windows = self.windows.borrow();
                    let checked: Vec<bool> = windows.iter().map(|w| w.button.is_active()).collect();
                    let taken = window_capture(&checked);
                    let chosen = match taken {
                        WindowCapture::Window(i) => windows.get(i).map(|w| w.texture.clone()),
                        WindowCapture::Nothing | WindowCapture::Fallback => None,
                    };
                    (taken, chosen)
                };
                let waiting = self.requests.take();
                self.close();
                match chosen {
                    // The window's own picture, at its full size.
                    Some(texture) => {
                        let (tw, th) = (f64::from(texture.width()), f64::from(texture.height()));
                        let whole = Rect {
                            x: 0.0,
                            y: 0.0,
                            w: tw,
                            h: th,
                        };
                        let shot = save(&texture, whole, tw, th, saves_to_disk());
                        waiting.finish(self.saved(shot));
                    }
                    // No selector (the compositor could not picture the
                    // windows): the focused window, as before.
                    None if taken == WindowCapture::Fallback => {
                        (self.shoot_window)(Box::new(move |file| waiting.finish(file)))
                    }
                    // Windows, but none checked: nothing is saved.
                    None => waiting.finish(None),
                }
            }
            Mode::Screen => {
                // The checked monitor alone, in its own pixels (at its
                // scale), as `_getSelectedGeometry` cuts the stage.
                let Some(texture) = self.frozen(self.selected_screen.get()) else {
                    return;
                };
                let waiting = self.requests.take();
                self.close();
                let (tw, th) = (f64::from(texture.width()), f64::from(texture.height()));
                let whole = Rect {
                    x: 0.0,
                    y: 0.0,
                    w: tw,
                    h: th,
                };
                let shot = save(&texture, whole, tw, th, saves_to_disk());
                waiting.finish(self.saved(shot));
            }
            Mode::Selection => {
                let Some(texture) = self.frozen(self.primary.get()) else {
                    return;
                };
                let crop = match self.selection.get() {
                    Some(sel) if sel.w >= 1.0 && sel.h >= 1.0 => sel,
                    _ => return,
                };
                let waiting = self.requests.take();
                self.close();
                let shot = save(&texture, crop, f64::from(w), f64::from(h), saves_to_disk());
                waiting.finish(self.saved(shot));
            }
        }
    }

    /// Put a captured screenshot on the clipboard and say so. The file it
    /// was saved to, if any.
    fn saved(
        &self,
        result: Option<(gdk::Texture, Option<std::path::PathBuf>)>,
    ) -> Option<std::path::PathBuf> {
        match result {
            Some((cropped, file)) => {
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_texture(&cropped);
                }
                (self.notify)(
                    "Screenshot captured",
                    "You can paste the image from the clipboard.",
                    file.as_deref(),
                );
                file
            }
            None => {
                eprintln!("tuna-shell-gtk: screenshot UI could not save");
                None
            }
        }
    }
}

/// A cairo surface holding `texture`'s pixels.
fn texture_surface(texture: &gdk::Texture) -> Result<gtk::cairo::ImageSurface, gtk::cairo::Error> {
    let (w, h) = (texture.width(), texture.height());
    let mut surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, w, h)?;
    let stride = surface.stride() as usize;
    {
        let mut data = surface
            .data()
            .map_err(|_| gtk::cairo::Error::SurfaceFinished)?;
        texture.download(&mut data, stride);
    }
    surface.mark_dirty();
    Ok(surface)
}

/// Whether captures may land on disk: GNOME 51's `screenshot.js`
/// `_storeScreenshot` re-reads `disable-save-to-disk` on every capture
/// and, while it denies, keeps the shot on the clipboard only.
fn saves_to_disk() -> bool {
    crate::lockdown::read().entry_visibility().save_to_disk
}

/// Crop `texture` (shown at `w` x `h`) to `crop` and return the cropped
/// image, and the file it was saved to where GNOME saves screenshots
/// when `to_disk` (see [`saves_to_disk`]).
fn save(
    texture: &gdk::Texture,
    crop: Rect,
    w: f64,
    h: f64,
    to_disk: bool,
) -> Option<(gdk::Texture, Option<std::path::PathBuf>)> {
    let sx = f64::from(texture.width()) / w;
    let sy = f64::from(texture.height()) / h;
    let (x, y) = ((crop.x * sx).round() as i32, (crop.y * sy).round() as i32);
    let cw = ((crop.w * sx).round() as i32).clamp(1, texture.width() - x);
    let ch = ((crop.h * sy).round() as i32).clamp(1, texture.height() - y);
    let surface = texture_surface(texture).ok()?;
    let mut out = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, cw, ch).ok()?;
    {
        let cr = gtk::cairo::Context::new(&out).ok()?;
        cr.set_source_surface(&surface, -f64::from(x), -f64::from(y))
            .ok()?;
        cr.paint().ok()?;
    }
    out.flush();
    let stride = out.stride() as usize;
    let bytes = glib::Bytes::from(&out.data().ok()?[..]);
    let cropped: gdk::Texture = gdk::MemoryTexture::new(
        cw,
        ch,
        gdk::MemoryFormat::B8g8r8a8Premultiplied,
        &bytes,
        stride,
    )
    .upcast();
    if !to_disk {
        return Some((cropped, None));
    }
    // Where the compositor's screenshots go too: XDG_PICTURES_DIR, the
    // user's Pictures directory, else ~/Pictures.
    let pictures = std::env::var_os("XDG_PICTURES_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| glib::user_special_dir(glib::UserDirectory::Pictures))
        .unwrap_or_else(|| glib::home_dir().join("Pictures"));
    let dir = pictures.join("Screenshots");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(file_name(&crate::wall_clock::now().datetime()));
    cropped.save_to_png(&path).ok()?;
    Some((cropped, Some(path)))
}

/// The screenshot UI in selection mode, for the accessible bounds test.
#[cfg(test)]
pub(crate) fn bounds_preview(app: &gtk::Application) -> (gtk::Window, Rc<ScreenshotUi>) {
    let ui = ScreenshotUi::new(
        app,
        Rc::new(|_| {}),
        Rc::new(|_, _, _| {}),
        Recorder::new(Rc::new(|_, _| {})),
        Rc::new(|_| {}),
    );
    ui.opening.set(Some(UiMode::Screenshot));
    ui.show_opening();
    let window = ui.window.borrow().clone().expect("the UI opened");
    window.set_default_size(1920, 1080);
    (window, ui)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_saved_picture_is_offered_byte_for_byte_and_stays() {
        let path = std::env::temp_dir().join(format!("tuna-saved-png-{}.png", std::process::id()));
        std::fs::write(&path, b"\x89PNG saved bytes").unwrap();
        let bytes = super::saved_png(&path);
        let kept = std::fs::read(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(&bytes.unwrap()[..], b"\x89PNG saved bytes");
        assert_eq!(kept.unwrap(), b"\x89PNG saved bytes");
        assert!(super::saved_png(&path).is_err());
    }

    use super::*;

    #[test]
    fn keys_match_gnome_bindings_exactly() {
        use gdk::ModifierType as M;
        let none = M::empty();
        assert_eq!(
            binding(gdk::Key::c, M::CONTROL_MASK),
            Some(Binding::Capture)
        );
        assert_eq!(
            binding(gdk::Key::c, none),
            Some(Binding::Mode(Mode::Screen))
        );
        assert_eq!(binding(gdk::Key::Return, none), Some(Binding::Capture));
        assert_eq!(binding(gdk::Key::space, none), Some(Binding::Capture));
        assert_eq!(
            binding(gdk::Key::s, none),
            Some(Binding::Mode(Mode::Selection))
        );
        assert_eq!(
            binding(gdk::Key::w, none),
            Some(Binding::Mode(Mode::Window))
        );
        assert_eq!(binding(gdk::Key::v, none), Some(Binding::ToggleCast));
        assert_eq!(binding(gdk::Key::p, none), Some(Binding::TogglePointer));
        assert_eq!(binding(gdk::Key::r, none), Some(Binding::Reset));
        // Lock modifiers do not count.
        assert_eq!(
            binding(gdk::Key::s, M::LOCK_MASK),
            Some(Binding::Mode(Mode::Selection))
        );
        // Bindings take only their own modifiers, and only lowercase
        // keyvals: no binding for these.
        for (key, modifiers) in [
            (gdk::Key::S, M::SHIFT_MASK),
            (gdk::Key::S, M::LOCK_MASK),
            (gdk::Key::s, M::CONTROL_MASK),
            (gdk::Key::r, M::ALT_MASK),
            (gdk::Key::c, M::CONTROL_MASK | M::SHIFT_MASK),
            (gdk::Key::Return, M::SHIFT_MASK),
            (gdk::Key::KP_Enter, none),
            (gdk::Key::a, none),
        ] {
            assert_eq!(binding(key, modifiers), None, "{key:?} {modifiers:?}");
        }
        // Escape closes whatever is held.
        assert_eq!(
            binding(gdk::Key::Escape, M::SHIFT_MASK),
            Some(Binding::Close)
        );
    }

    #[test]
    fn arrows_take_gnomes_modifier_combinations_only() {
        use gdk::ModifierType as M;
        let arrow = |alt, ctrl, shift| {
            Some(Binding::Arrow {
                direction: Direction::Left,
                alt,
                ctrl,
                shift,
            })
        };
        assert_eq!(
            binding(gdk::Key::Left, M::empty()),
            arrow(false, false, false)
        );
        assert_eq!(
            binding(gdk::Key::Left, M::CONTROL_MASK),
            arrow(false, true, false)
        );
        assert_eq!(
            binding(gdk::Key::Left, M::SHIFT_MASK),
            arrow(false, false, true)
        );
        assert_eq!(
            binding(gdk::Key::Left, M::ALT_MASK),
            arrow(true, false, false)
        );
        assert_eq!(
            binding(gdk::Key::Left, M::ALT_MASK | M::CONTROL_MASK),
            arrow(true, true, false)
        );
        assert_eq!(
            binding(gdk::Key::Left, M::ALT_MASK | M::SHIFT_MASK | M::META_MASK),
            arrow(true, false, true)
        );
        for modifiers in [
            M::CONTROL_MASK | M::SHIFT_MASK,
            M::ALT_MASK | M::CONTROL_MASK | M::SHIFT_MASK,
            M::SUPER_MASK,
            M::HYPER_MASK | M::ALT_MASK,
        ] {
            assert_eq!(binding(gdk::Key::Left, modifiers), Some(Binding::Unbound));
        }
        assert_eq!(
            binding(gdk::Key::Down, M::empty()),
            Some(Binding::Arrow {
                direction: Direction::Down,
                alt: false,
                ctrl: false,
                shift: false,
            })
        );
    }

    #[test]
    #[ignore = "requires a supervised GTK test process inside a Wayland layer-shell session"]
    fn external_close_and_destroy_retire_the_screenshot_window() {
        let _control = crate::attach_control().expect("supervised shell control handshake");
        gtk::init().expect("GTK display");
        let app = gtk::Application::builder()
            .application_id("org.tuna.ScreenshotLifecycleTest")
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let notify: Notify = Rc::new(|_, _, _| {});
        let ui = ScreenshotUi::new(
            &app,
            Rc::new(|_| {}),
            notify.clone(),
            Recorder::new(Rc::new(|_, _| {})),
            Rc::new(|_| {}),
        );
        let context = glib::MainContext::default();
        let mapped = |window: &gtk::Window| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !window.is_mapped() && std::time::Instant::now() < deadline {
                context.iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(window.is_mapped(), "screenshot layer must map");
        };
        let answers = Rc::new(RefCell::new(Vec::new()));
        let waiting = answers.clone();
        ui.requests
            .add(Box::new(move |file| waiting.borrow_mut().push(file)));
        ui.show(false);
        let first = ui.window.borrow().clone().unwrap();
        mapped(&first);
        first.close();
        while context.pending() {
            context.iteration(false);
        }
        assert!(
            ui.window.borrow().is_none(),
            "close-request must retire window"
        );
        assert_eq!(*answers.borrow(), [None], "closing answers the request");
        assert!(ui.overlay.parent().is_none());

        ui.show(false);
        let second = ui.window.borrow().clone().unwrap();
        assert_ne!(first, second, "reopen must create a fresh layer window");
        mapped(&second);
        second.destroy();
        assert!(
            ui.window.borrow().is_none(),
            "direct destroy must retire window"
        );
        assert!(ui.overlay.parent().is_none());

        ui.show(false);
        let third = ui.window.borrow().clone().unwrap();
        assert_ne!(second, third);
        mapped(&third);
        ui.close();
        if let Some(path) = std::env::var_os("TUNA_SCREENSHOT_LIFECYCLE_RECEIPT") {
            std::fs::write(
                path,
                "external close, direct destroy and fresh reopen passed\n",
            )
            .unwrap();
        }
    }

    #[test]
    fn an_apps_request_never_offers_recording() {
        assert!(UiMode::Screenshot.offers_cast(true));
        assert!(UiMode::Screencast.offers_cast(true));
        assert!(!UiMode::ScreenshotOnly.offers_cast(true));
        assert!(!UiMode::Screenshot.offers_cast(false));
    }

    #[test]
    fn an_apps_request_makes_an_opening_screenshot_only_for_good() {
        use UiMode::{Screencast, Screenshot, ScreenshotOnly};
        for opening in [Screenshot, Screencast, ScreenshotOnly] {
            assert_eq!(opening.asked_again(ScreenshotOnly), ScreenshotOnly);
            // Print and the recording shortcut change nothing.
            assert_eq!(opening.asked_again(Screenshot), opening);
            assert_eq!(opening.asked_again(Screencast), opening);
        }
    }

    /// An app's request against the real UI, whenever it arrives: no
    /// recording is offered, and it learns of the file the capture saved.
    #[test]
    fn actual_gtk_ui_keeps_an_apps_request() {
        if std::env::var_os("TUNA_REQUIRE_SCREENSHOT_REQUEST").is_none() {
            eprintln!("skipping actual_gtk_ui_keeps_an_apps_request: needs TUNA_REQUIRE_SCREENSHOT_REQUEST=1");
            return;
        }
        gtk::init().expect("GTK display");
        let app = gtk::Application::builder()
            .application_id("org.tuna.ScreenshotRequestTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        // What the focused-window fallback saves: nothing, or this.
        let saves = Rc::new(RefCell::new(None));
        let file = saves.clone();
        let ui = ScreenshotUi::new(
            &app,
            Rc::new(move |done: Done| {
                if let Some(file) = file.borrow().clone() {
                    done(Some(file));
                }
            }),
            Rc::new(|_, _, _| {}),
            Recorder::new(Rc::new(|_, _| {})),
            Rc::new(|_| {}),
        );
        let answers = Rc::new(RefCell::new(Vec::new()));
        let ask = || {
            let answers = answers.clone();
            ui.open_for_request(Box::new(move |file| answers.borrow_mut().push(file)));
        };

        // While Print or the recording shortcut is freezing the screen.
        for opening in [UiMode::Screenshot, UiMode::Screencast] {
            ui.opening.set(Some(opening));
            ask();
            // Pressed again, the shortcut does not bring recording back.
            ui.open_in(UiMode::Screencast);
            assert_eq!(ui.opening.get(), Some(UiMode::ScreenshotOnly));
            ui.show_opening();
            assert!(ui.window.borrow().is_some() && ui.opening.get().is_none());
            assert!(!ui.cast.is_active(), "{opening:?}: opened recording");
            assert!(!ui.cast.is_sensitive(), "{opening:?}: offers recording");
            assert!(answers.borrow().is_empty());
            ui.close();
            assert_eq!(answers.take(), [None]);
        }

        // While the UI is open in recording mode.
        ui.opening.set(Some(UiMode::Screencast));
        ui.show_opening();
        assert!(ui.cast.is_active(), "the shortcut alone still records");
        ask();
        assert!(!ui.cast.is_active() && !ui.cast.is_sensitive());

        // Window mode without window pictures: the focused window's file.
        let saved = std::path::PathBuf::from("/p/window.png");
        *saves.borrow_mut() = Some(saved.clone());
        ui.set_mode(Mode::Window);
        ui.capture();
        assert_eq!(answers.take(), [Some(saved)]);
        assert!(ui.window.borrow().is_none());

        // The same when that picture fails: an answer, not a hang.
        *saves.borrow_mut() = None;
        ui.opening.set(Some(UiMode::Screenshot));
        ask();
        ui.show_opening();
        ui.capture();
        assert_eq!(answers.take(), [None]);

        // A lock while the screen is being frozen; only a lock.
        ui.opening.set(Some(UiMode::Screenshot));
        ask();
        ui.sync_lock(None);
        ui.sync_lock(Some(false));
        assert!(answers.borrow().is_empty());
        ui.sync_lock(Some(true));
        assert_eq!(answers.take(), [None]);
        assert_eq!(ui.opening.get(), None);

        // A colour pick is running: nothing opens, and an app's request is
        // told so at once.
        assert!(!ui.is_active());
        ui.picking().set(true);
        ui.open();
        ask();
        assert_eq!(answers.take(), [None]);
        assert!(!ui.is_active(), "opened over the colour picker");
        ui.picking().set(false);
        // The UI holds the pictures from its opening until it closes.
        ui.opening.set(Some(UiMode::Screenshot));
        assert!(ui.is_active());
        ui.show_opening();
        assert!(ui.is_active());
        ui.close();
        assert!(!ui.is_active());
        println!("SCREENSHOT-REQUEST pass an app's request that arrives while the screenshot UI is opening or recording takes recording away; the focused-window fallback answers it with the saved file, or without one when it fails; a lock while opening answers it with none");
    }

    #[test]
    fn show_pointer_picks_the_picture_with_the_pointer_where_there_is_one() {
        assert_eq!(frozen_picture(&"plain", Some(&"pointer"), true), &"pointer");
        assert_eq!(frozen_picture(&"plain", Some(&"pointer"), false), &"plain");
        // The pointer is on another monitor, or hidden.
        assert_eq!(frozen_picture(&"plain", None, true), &"plain");
        assert_eq!(frozen_picture(&"plain", None, false), &"plain");
    }

    #[test]
    fn frozen_pictures_are_read_once_and_never_left_behind() {
        let dir = std::env::temp_dir().join(format!("tuna-frozen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let picture = |name: &str, good: bool| {
            let path = dir.join(name);
            if good {
                let pixels = glib::Bytes::from_owned(vec![255u8; 3 * 2 * 4]);
                gdk::MemoryTexture::new(3, 2, gdk::MemoryFormat::R8g8b8a8, &pixels, 3 * 4)
                    .save_to_png(&path)
                    .unwrap();
            } else {
                std::fs::write(&path, "not a picture").unwrap();
            }
            path.to_string_lossy().into_owned()
        };
        // (plain readable, pointer readable) -> (a screen, with a pointer)
        for (plain, pointer, screen, with_pointer) in [
            (true, Some(true), true, true),
            (true, Some(false), true, false),
            (true, None, true, false),
            (false, Some(true), false, false),
        ] {
            let read = Screen::read(ShotOutput {
                name: "A".into(),
                rect: initial_selection(1280.0, 800.0),
                scale: 1.0,
                primary: true,
                path: picture("output-0.png", plain),
                pointer_path: pointer.map(|good| picture("output-0-pointer.png", good)),
            });
            assert_eq!(read.is_some(), screen);
            assert_eq!(
                read.is_some_and(|s| s.pointer_texture.is_some()),
                with_pointer
            );
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "left behind");
        }
        std::fs::remove_dir(&dir).unwrap();
    }
}
