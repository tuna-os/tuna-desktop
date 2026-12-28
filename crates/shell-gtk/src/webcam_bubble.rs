//! The round webcam picture shown while the screen is recorded, so that a
//! recording carries its maker. It is a layer surface of the shell's own, so
//! it stays above windows and on every workspace, and can be dragged.
//!
//! GStreamer reads the camera through `gst-launch-1.0`, as the recorder does,
//! and hands the frames over a pipe.

use std::cell::{Cell, RefCell};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

/// The bubble's side on screen, in logical pixels.
const SIZE: i32 = 240;
/// The side of the frames read, enough for a scale factor of 2.
const FRAME: usize = 480;
/// The gap to the recorded area's bottom and right edges.
const MARGIN: i32 = 24;

pub struct Bubble {
    window: gtk::Window,
    camera: Child,
    drawing: Rc<Cell<bool>>,
}

impl Drop for Bubble {
    fn drop(&mut self) {
        self.drawing.set(false);
        let _ = self.camera.kill();
        let _ = self.camera.wait();
        self.window.destroy();
    }
}

/// The camera to show of `(device, name, index)` nodes: one plugged in ahead
/// of a built-in one. A camera's other nodes have higher indexes.
fn choose(mut nodes: Vec<(String, String, u32)>) -> Option<String> {
    nodes.retain(|node| node.2 == 0);
    nodes.sort_by_key(|(path, name, _)| (name.contains("Integrated"), path.clone()));
    nodes.into_iter().next().map(|node| node.0)
}

fn camera() -> Option<String> {
    let nodes = std::fs::read_dir("/sys/class/video4linux")
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let read = |file: &str| std::fs::read_to_string(entry.path().join(file)).ok();
            let index = read("index")?.trim().parse().ok()?;
            let path = format!("/dev/{}", entry.file_name().to_str()?);
            Some((path, read("name")?, index))
        })
        .collect();
    choose(nodes)
}

/// GNOME's privacy switch for cameras.
fn camera_disabled() -> bool {
    const SCHEMA: &str = "org.gnome.desktop.privacy";
    const KEY: &str = "disable-camera";
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(SCHEMA, true))
        .is_some_and(|schema| schema.has_key(KEY))
        && gio::Settings::new(SCHEMA).boolean(KEY)
}

fn pipeline(device: &str) -> Vec<String> {
    let device = format!("device={device}");
    let frames =
        format!("video/x-raw,format=RGBA,width={FRAME},height={FRAME},pixel-aspect-ratio=1/1");
    [
        "-q",
        "v4l2src",
        &device,
        "!",
        "decodebin",
        "!",
        "videorate",
        "drop-only=true",
        "!",
        "video/x-raw,framerate=[1/1,30/1]",
        "!",
        "videoconvert",
        "!",
        "aspectratiocrop",
        "aspect-ratio=1/1",
        "!",
        "videoscale",
        "!",
        &frames,
        "!",
        "fdsink",
        "fd=1",
    ]
    .map(str::to_owned)
    .into()
}

/// The top left corner, within its monitor, of a bubble in the bottom right
/// of `area`, both in global logical pixels.
fn corner(area: (i32, i32, i32, i32), monitor: (i32, i32)) -> (i32, i32) {
    let (x, y, width, height) = area;
    (
        (x + width - SIZE - MARGIN - monitor.0).max(0),
        (y + height - SIZE - MARGIN - monitor.1).max(0),
    )
}

/// The monitor `area` starts on, and its origin.
fn monitor_of(area: (i32, i32, i32, i32)) -> Option<(gdk::Monitor, (i32, i32))> {
    let monitors = gdk::Display::default()?.monitors();
    (0..monitors.n_items())
        .filter_map(|i| monitors.item(i).and_downcast::<gdk::Monitor>())
        .find_map(|monitor| {
            let g = monitor.geometry();
            let inside = (g.x()..g.x() + g.width()).contains(&area.0)
                && (g.y()..g.y() + g.height()).contains(&area.1);
            inside.then(|| (monitor, (g.x(), g.y())))
        })
}

/// Show the camera in the bottom right of the recorded `area`. `None` if
/// there is no camera, or privacy settings disable it.
pub fn open(app: &gtk::Application, area: (i32, i32, i32, i32)) -> Option<Bubble> {
    if camera_disabled() {
        return None;
    }
    let mut child = Command::new("gst-launch-1.0")
        .args(pipeline(&camera()?))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| eprintln!("tuna-shell-gtk: the webcam did not start: {e}"))
        .ok()?;
    let mut output = child.stdout.take()?;
    // Only the newest frame is of interest.
    let latest = Arc::new(Mutex::new(None::<Vec<u8>>));
    let written = latest.clone();
    std::thread::spawn(move || {
        let mut frame = vec![0; FRAME * FRAME * 4];
        while output.read_exact(&mut frame).is_ok() {
            if let Ok(mut latest) = written.lock() {
                *latest = Some(frame.clone());
            }
        }
    });

    let picture = gtk::Picture::new();
    picture.set_content_fit(gtk::ContentFit::Cover);
    picture.set_can_shrink(true);
    let circle = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    circle.add_css_class("tuna-webcam-bubble");
    circle.set_overflow(gtk::Overflow::Hidden);
    circle.set_size_request(SIZE, SIZE);
    picture.set_hexpand(true);
    circle.append(&picture);

    let window = gtk::Window::builder()
        .application(app)
        .default_width(SIZE)
        .default_height(SIZE)
        .resizable(false)
        .child(&circle)
        .build();
    window.add_css_class("tuna-webcam");
    window.init_layer_shell();
    window.set_namespace(Some("tuna-webcam"));
    window.set_layer(Layer::Overlay);
    window.set_keyboard_mode(KeyboardMode::None);
    window.set_exclusive_zone(-1);
    let (monitor, origin) = match monitor_of(area) {
        Some((monitor, origin)) => (Some(monitor), origin),
        None => (None, (0, 0)),
    };
    window.set_monitor(monitor.as_ref());
    let at = Rc::new(RefCell::new(corner(area, origin)));
    window.set_anchor(Edge::Left, true);
    window.set_anchor(Edge::Top, true);
    window.set_margin(Edge::Left, at.borrow().0);
    window.set_margin(Edge::Top, at.borrow().1);

    // The surface follows the pointer, so each offset is from where it now is.
    let drag = gtk::GestureDrag::new();
    let weak = window.downgrade();
    drag.connect_drag_update(move |_, dx, dy| {
        let Some(window) = weak.upgrade() else { return };
        let mut at = at.borrow_mut();
        at.0 = (at.0 + dx.round() as i32).max(0);
        at.1 = (at.1 + dy.round() as i32).max(0);
        window.set_margin(Edge::Left, at.0);
        window.set_margin(Edge::Top, at.1);
    });
    window.add_controller(drag);

    let drawing = Rc::new(Cell::new(true));
    let still = drawing.clone();
    glib::timeout_add_local(Duration::from_millis(33), move || {
        if !still.get() {
            return glib::ControlFlow::Break;
        }
        if let Some(frame) = latest.lock().ok().and_then(|mut latest| latest.take()) {
            let texture = gdk::MemoryTexture::new(
                FRAME as i32,
                FRAME as i32,
                gdk::MemoryFormat::R8g8b8a8,
                &glib::Bytes::from_owned(frame),
                FRAME * 4,
            );
            picture.set_paintable(Some(&texture));
        }
        glib::ControlFlow::Continue
    });
    window.present();
    Some(Bubble {
        window,
        camera: child,
        drawing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugged_in_camera_is_preferred_and_other_nodes_skipped() {
        let node = |path: &str, name: &str, index| (path.to_owned(), name.to_owned(), index);
        let nodes = vec![
            node("/dev/video0", "Integrated RGB Camera", 0),
            node("/dev/video5", "Insta360 Link 2C", 1),
            node("/dev/video4", "Insta360 Link 2C", 0),
        ];
        assert_eq!(choose(nodes), Some("/dev/video4".into()));
        let built_in = vec![node("/dev/video0", "Integrated RGB Camera", 0)];
        assert_eq!(choose(built_in), Some("/dev/video0".into()));
        assert_eq!(choose(Vec::new()), None);
    }

    #[test]
    fn the_bubble_sits_in_the_recorded_areas_corner() {
        assert_eq!(corner((0, 0, 1920, 1200), (0, 0)), (1656, 936));
        assert_eq!(corner((1920, 0, 800, 600), (1920, 0)), (536, 336));
        assert_eq!(corner((0, 0, 100, 100), (0, 0)), (0, 0));
    }
}
