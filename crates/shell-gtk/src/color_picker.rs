//! GNOME 51's colour picker for apps (screenshot.js `PickPixel`, asked for
//! with `PickColor`): the pointer becomes the `color-pick` icon showing the
//! colour under it, a click picks that colour and Escape cancels.
//!
//! GNOME samples the live stage. Here the shell cannot read the screen, so
//! the compositor pictures every output when the picker opens
//! (`ScreenshotOutputs`, as for the screenshot UI), an overlay shows each
//! picture undimmed, and the colour comes from the picture's own pixels.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::screenshot_screens::{parse_outputs, ShotOutput, OUTPUTS_REPLY};
use crate::screenshot_ui::ScreenshotUi;

/// Red, green and blue, each 0 to 1.
pub type Color = (f64, f64, f64);

/// Told the picked colour, or `None` when nothing was picked.
pub type Done = Box<dyn FnOnce(Option<Color>)>;

/// The coloured disc of `color-pick.svg`: centre x, centre y and radius, in
/// parts of the icon's width.
const SWATCH: (f64, f64, f64) = (0.5007, 0.4396, 0.3408);
/// The icon's height, in parts of its width.
const ICON_ASPECT: f64 = 0.9493;

/// The pixel of a picture of `size` pixels under the point `at` of an
/// overlay `logical` large showing it, kept inside the picture.
fn pixel_at(at: (f64, f64), logical: (f64, f64), size: (usize, usize)) -> (usize, usize) {
    let along = |at: f64, logical: f64, size: usize| {
        // A cast to usize takes what is below zero, or NaN, to zero.
        ((at * size as f64 / logical) as usize).min(size.saturating_sub(1))
    };
    (
        along(at.0, logical.0, size.0),
        along(at.1, logical.1, size.1),
    )
}

/// A frozen output's own pixels.
struct Picture {
    size: (usize, usize),
    /// GDK's default download format: native-endian ARGB words.
    pixels: Vec<u8>,
}

impl Picture {
    fn new(texture: &gdk::Texture) -> Self {
        let size = (texture.width() as usize, texture.height() as usize);
        let mut pixels = vec![0; size.0 * size.1 * 4];
        texture.download(&mut pixels, size.0 * 4);
        Self { size, pixels }
    }

    /// The colour at the point `at` of an overlay `logical` large.
    fn color_at(&self, at: (f64, f64), logical: (f64, f64)) -> Option<Color> {
        let (x, y) = pixel_at(at, logical, self.size);
        let start = (y * self.size.0 + x) * 4;
        let argb = u32::from_ne_bytes(self.pixels.get(start..start + 4)?.try_into().ok()?);
        let channel = |shift: u32| f64::from((argb >> shift) & 0xff) / 255.0;
        Some((channel(16), channel(8), channel(0)))
    }
}

/// `output`'s picture without the pointer. Both its files are deleted,
/// whether or not they could be read.
fn read(output: &ShotOutput) -> Option<gdk::Texture> {
    let texture = gdk::Texture::from_filename(&output.path).ok();
    for path in std::iter::once(&output.path).chain(&output.pointer_path) {
        let _ = std::fs::remove_file(path);
    }
    texture
}

/// The one pick that may run, and who waits for it. The picker and the
/// screenshot UI freeze the screen into the same files, so neither starts
/// while the other holds them.
struct Turn {
    waiting: RefCell<Option<Done>>,
    /// The compositor is picturing the screen for a pick, perhaps for one
    /// already cancelled.
    freezing: Cell<bool>,
    /// Bumped by every pick, so that a freeze for an earlier one is dropped.
    epoch: Cell<u64>,
    /// Waiting or freezing: what the screenshot UI looks at.
    busy: Rc<Cell<bool>>,
}

impl Turn {
    fn new(busy: Rc<Cell<bool>>) -> Self {
        Self {
            waiting: RefCell::new(None),
            freezing: Cell::new(false),
            epoch: Cell::new(0),
            busy,
        }
    }

    fn sync(&self) {
        self.busy
            .set(self.freezing.get() || self.waiting.borrow().is_some());
    }

    /// Start a pick and its freeze: its epoch. `None`, and `done` told so
    /// at once, while another pick or the screenshot UI is running.
    fn begin(&self, screenshot_ui: bool, done: Done) -> Option<u64> {
        if screenshot_ui || self.busy.get() {
            done(None);
            return None;
        }
        *self.waiting.borrow_mut() = Some(done);
        self.freezing.set(true);
        self.epoch.set(self.epoch.get() + 1);
        self.sync();
        Some(self.epoch.get())
    }

    /// The freeze for pick `epoch` is over and its files are gone. Whether
    /// that pick still waits for it.
    fn frozen(&self, epoch: u64) -> bool {
        self.freezing.set(false);
        self.sync();
        self.epoch.get() == epoch && self.waiting.borrow().is_some()
    }

    /// Whoever waits, who then waits no more.
    fn end(&self) -> Option<Done> {
        let done = self.waiting.borrow_mut().take();
        self.sync();
        done
    }
}

pub struct ColorPicker {
    app: gtk::Application,
    screenshot_ui: Rc<ScreenshotUi>,
    turn: Turn,
    /// One overlay per frozen output.
    windows: RefCell<Vec<gtk::Window>>,
}

impl ColorPicker {
    pub fn new(app: &gtk::Application, screenshot_ui: &Rc<ScreenshotUi>) -> Rc<Self> {
        Rc::new(Self {
            app: app.clone(),
            screenshot_ui: screenshot_ui.clone(),
            turn: Turn::new(screenshot_ui.picking()),
            windows: RefCell::new(Vec::new()),
        })
    }

    /// Let the user pick a colour and tell `done`, exactly once.
    pub fn pick(self: &Rc<Self>, done: Done) {
        let Some(epoch) = self.turn.begin(self.screenshot_ui.is_active(), done) else {
            return;
        };
        let picker = self.clone();
        gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |conn| {
            let conn = match conn {
                Ok(conn) => conn,
                Err(e) => return picker.show(epoch, Err(e)),
            };
            let directory = glib::user_runtime_dir().join("tuna-screenshot-outputs");
            conn.call(
                Some("org.gnome.Shell.Screenshot"),
                "/org/gnome/Shell/Screenshot",
                "org.tuna.Screenshot",
                "ScreenshotOutputs",
                Some(&(directory.to_string_lossy().as_ref(),).to_variant()),
                glib::VariantTy::new(OUTPUTS_REPLY).ok(),
                gio::DBusCallFlags::NONE,
                10_000,
                gio::Cancellable::NONE,
                move |reply| picker.show(epoch, reply),
            );
        });
    }

    /// A lock ends the pick, and with it the screen frozen before the lock.
    pub fn sync_lock(&self, locked: Option<bool>) {
        if locked == Some(true) {
            self.finish(None);
        }
    }

    /// Take the overlays down and answer the pick, if one is waiting.
    fn finish(&self, color: Option<Color>) {
        // First of all: destroying an overlay comes back here.
        let done = self.turn.end();
        let windows = self.windows.take();
        for window in windows {
            window.destroy();
        }
        if let Some(done) = done {
            done(color);
        }
    }

    /// The freeze for pick `epoch` is over: show it, unless that pick is.
    fn show(self: &Rc<Self>, epoch: u64, reply: Result<glib::Variant, glib::Error>) {
        let outputs = reply
            .map(|reply| parse_outputs(&reply))
            .unwrap_or_else(|e| {
                eprintln!("tuna-shell-gtk: color picker could not freeze the screen: {e}");
                Vec::new()
            });
        let textures: Vec<_> = outputs.iter().map(read).collect();
        if !self.turn.frozen(epoch) {
            return;
        }
        let monitors: Vec<gdk::Monitor> = gdk::Display::default()
            .map(|display| {
                let monitors = display.monitors();
                monitors.iter().filter_map(Result::ok).collect()
            })
            .unwrap_or_default();
        let primary = outputs.iter().position(|o| o.primary).unwrap_or(0);
        let mut windows = Vec::new();
        for (index, (output, texture)) in outputs.iter().zip(textures).enumerate() {
            let monitor = monitors
                .iter()
                .find(|m| m.connector().as_deref() == Some(output.name.as_str()));
            // As the screenshot UI: only the primary goes without a monitor.
            let (Some(texture), true) = (texture, index == primary || monitor.is_some()) else {
                continue;
            };
            windows.push(self.overlay(&texture, monitor, index == primary));
        }
        // Without the primary's overlay nothing would take Escape.
        if !windows
            .iter()
            .any(|w| w.keyboard_mode() == KeyboardMode::Exclusive)
        {
            eprintln!("tuna-shell-gtk: color picker has no picture of the primary screen");
            for window in windows {
                window.destroy();
            }
            self.finish(None);
            return;
        }
        *self.windows.borrow_mut() = windows.clone();
        for window in windows {
            window.present();
        }
    }

    /// The overlay showing one output's picture `texture` on `monitor`.
    fn overlay(
        self: &Rc<Self>,
        texture: &gdk::Texture,
        monitor: Option<&gdk::Monitor>,
        primary: bool,
    ) -> gtk::Window {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.add_css_class("tuna-screenshot-ui");
        window.set_title(Some("Pick a color"));
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::SCREENSHOT_NAMESPACE));
        window.set_monitor(monitor);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(if primary {
            KeyboardMode::Exclusive
        } else {
            KeyboardMode::None
        });
        window.set_child(Some(&self.canvas(texture)));

        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(picker) = weak.upgrade() {
                    picker.finish(None);
                }
            }
            glib::Propagation::Stop
        });
        window.add_controller(keys);
        // Closed from outside (its output went away).
        let weak = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            if let Some(picker) = weak.upgrade() {
                picker.finish(None);
            }
            glib::Propagation::Stop
        });
        // Destroyed from outside: that window is already on its way out.
        let weak = Rc::downgrade(self);
        window.connect_unrealize(move |window| {
            if let Some(picker) = weak.upgrade() {
                let ours = {
                    let mut windows = picker.windows.borrow_mut();
                    let count = windows.len();
                    windows.retain(|w| w != window);
                    windows.len() < count
                };
                if ours {
                    picker.finish(None);
                }
            }
        });
        window
    }

    /// `texture` filling an overlay, with the icon in place of the pointer.
    fn canvas(self: &Rc<Self>, texture: &gdk::Texture) -> gtk::Overlay {
        let picture = Rc::new(Picture::new(texture));
        let view = gtk::Picture::for_paintable(texture);
        view.set_content_fit(gtk::ContentFit::Fill);
        view.set_can_shrink(true);
        view.set_hexpand(true);
        view.set_vexpand(true);
        view.update_property(&[gtk::accessible::Property::Label("Pick a color")]);

        let color = Rc::new(Cell::new((0.0, 0.0, 0.0)));
        let size = gtk::Settings::default()
            .map(|settings| settings.gtk_cursor_theme_size())
            .filter(|size| *size > 0)
            .unwrap_or(24);
        let icon = gtk::Image::from_icon_name("color-pick");
        icon.set_pixel_size(size);
        let swatch = gtk::DrawingArea::new();
        {
            let color = color.clone();
            swatch.set_draw_func(move |_, cr, w, h| {
                let (w, h) = (f64::from(w), f64::from(h));
                let (x, y, radius) = SWATCH;
                // The icon is centred in its square.
                let top = (h - w * ICON_ASPECT) / 2.0;
                let (r, g, b) = color.get();
                cr.set_source_rgb(r, g, b);
                cr.arc(x * w, top + y * w, radius * w, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
            });
        }
        let cursor = gtk::Overlay::new();
        cursor.set_child(Some(&icon));
        cursor.add_overlay(&swatch);
        cursor.set_visible(false);
        let fixed = gtk::Fixed::new();
        fixed.put(&cursor, 0.0, 0.0);
        fixed.set_can_target(false);

        let canvas = gtk::Overlay::new();
        canvas.set_child(Some(&view));
        canvas.add_overlay(&fixed);
        canvas.set_overflow(gtk::Overflow::Hidden);
        canvas.set_cursor_from_name(Some("none"));

        let sample = {
            let view = view.clone();
            Rc::new(move |x: f64, y: f64| {
                let logical = (f64::from(view.width()), f64::from(view.height()));
                picture.color_at((x, y), logical)
            })
        };
        let motion = gtk::EventControllerMotion::new();
        let follow = {
            let (cursor, fixed, sample) = (cursor.clone(), fixed.clone(), sample.clone());
            move |x: f64, y: f64| {
                if let Some(under) = sample(x, y) {
                    color.set(under);
                }
                // The icon's tip is its top left corner, as GNOME places it.
                fixed.move_(&cursor, x, y);
                cursor.set_visible(true);
                swatch.queue_draw();
            }
        };
        let entered = follow.clone();
        motion.connect_enter(move |_, x, y| entered(x, y));
        motion.connect_motion(move |_, x, y| follow(x, y));
        motion.connect_leave(move |_| cursor.set_visible(false));
        canvas.add_controller(motion);

        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_PRIMARY);
        // On release, so that the app below never sees half a click.
        let weak = Rc::downgrade(self);
        click.connect_released(move |_, _, x, y| {
            if let Some(picker) = weak.upgrade() {
                picker.finish(sample(x, y));
            }
        });
        canvas.add_controller(click);
        canvas
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_finds_the_pictures_own_pixel_at_any_scale() {
        // Scale 1: the pixel the point is in.
        let one = |x, y| pixel_at((x, y), (1280.0, 800.0), (1280, 800));
        assert_eq!(one(0.0, 0.0), (0, 0));
        assert_eq!(one(300.0, 200.9), (300, 200));
        assert_eq!(one(1279.99, 799.99), (1279, 799));
        // Scale 2.
        let two = |x, y| pixel_at((x, y), (1280.0, 800.0), (2560, 1600));
        assert_eq!(two(300.0, 200.0), (600, 400));
        assert_eq!(two(300.5, 200.49), (601, 400));
        assert_eq!(two(1279.5, 799.5), (2559, 1599));
        // 1.25, where a logical size is rounded.
        let fractional = |x, y| pixel_at((x, y), (1093.0, 614.0), (1366, 768));
        assert_eq!(fractional(0.5, 0.9), (0, 1));
        assert_eq!(fractional(546.5, 307.0), (683, 384));
        assert_eq!(fractional(1092.99, 613.99), (1365, 767));
        // The far edge itself, and anything outside, is clamped.
        for (x, y, pixel) in [
            (1280.0, 800.0, (1279, 799)),
            (5000.0, -3.0, (1279, 0)),
            (-0.1, 5000.0, (0, 799)),
        ] {
            assert_eq!(one(x, y), pixel);
        }
        // Not laid out yet: a pixel all the same.
        assert_eq!(pixel_at((0.0, 0.0), (0.0, 0.0), (4, 4)), (0, 0));
    }

    /// Two pixels wide, as the compositor writes them: gamma 2.2 and its
    /// primaries noted in the file must not change the values.
    const TAGGED_PNG: &[u8] =
        include_bytes!("../../shell-common/tests/fixtures/color-picker-tagged.png");

    #[test]
    fn the_color_is_the_pictures_untouched_pixel() {
        let texture = gdk::Texture::from_bytes(&glib::Bytes::from_static(TAGGED_PNG)).unwrap();
        let picture = Picture::new(&texture);
        let at = |x| picture.color_at((x, 0.5), (2.0, 1.0)).unwrap();
        let of = |r: u8, g: u8, b: u8| {
            let channel = |c| f64::from(c) / 255.0;
            (channel(r), channel(g), channel(b))
        };
        assert_eq!(at(0.5), of(53, 132, 228));
        assert_eq!(at(1.5), of(255, 1, 0));
    }

    #[test]
    fn a_freeze_leaves_no_file_behind() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, content: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            path.to_string_lossy().into_owned()
        };
        for (content, readable) in [(TAGGED_PNG, true), (b"not a picture".as_slice(), false)] {
            let output = ShotOutput {
                name: "A".into(),
                rect: crate::screenshot_ui::initial_selection(1280.0, 800.0),
                scale: 1.0,
                primary: true,
                path: file("output-0.png", content),
                pointer_path: Some(file("output-0-pointer.png", content)),
            };
            assert_eq!(read(&output).is_some(), readable);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    type Answers = Rc<RefCell<Vec<(u32, Option<Color>)>>>;

    fn asker() -> (Answers, impl Fn(u32) -> Done) {
        let answers = Answers::default();
        let told = answers.clone();
        let ask = move |id| -> Done {
            let told = told.clone();
            Box::new(move |color| told.borrow_mut().push((id, color)))
        };
        (answers, ask)
    }

    #[test]
    fn a_pick_runs_alone_and_every_request_is_answered_once() {
        let busy = Rc::new(Cell::new(false));
        let turn = Turn::new(busy.clone());
        let (answers, ask) = asker();
        // The screenshot UI has the pictures.
        assert_eq!(turn.begin(true, ask(1)), None);
        assert_eq!(answers.take(), [(1, None)]);
        assert!(!busy.get());

        let epoch = turn.begin(false, ask(2)).unwrap();
        assert!(busy.get(), "the screenshot UI must stay closed");
        // A second pick, while the first freezes and while it is shown.
        assert_eq!(turn.begin(false, ask(3)), None);
        assert!(turn.frozen(epoch));
        assert_eq!(turn.begin(false, ask(4)), None);
        assert_eq!(answers.take(), [(3, None), (4, None)]);
        let color = Some((0.0, 0.5, 1.0));
        turn.end().unwrap()(color);
        assert!(turn.end().is_none(), "answered twice");
        assert_eq!(answers.take(), [(2, color)]);
        assert!(!busy.get());
    }

    #[test]
    fn a_pick_cancelled_while_freezing_shows_nothing_and_keeps_its_files_to_itself() {
        let busy = Rc::new(Cell::new(false));
        let turn = Turn::new(busy.clone());
        let (answers, ask) = asker();
        let epoch = turn.begin(false, ask(1)).unwrap();
        turn.end().unwrap()(None);
        assert_eq!(answers.take(), [(1, None)]);
        // Its pictures are still being written.
        assert!(busy.get());
        assert_eq!(turn.begin(false, ask(2)), None);
        assert_eq!(answers.take(), [(2, None)]);
        assert!(!turn.frozen(epoch), "a late freeze was shown");
        assert!(!busy.get());
        let next = turn.begin(false, ask(3)).unwrap();
        assert_ne!(next, epoch);
        assert!(turn.frozen(next));
    }
}
