//! The round webcam picture shown while the screen is recorded, so that a
//! recording carries its maker. It is on a layer surface of the shell's own,
//! so it stays above windows and on every workspace, and can be dragged. The
//! surface covers the monitor and takes input only where the bubble is: moving
//! a surface under the pointer would move what the drag is measured against.
//!
//! GStreamer reads the camera through `gst-launch-1.0`, as the recorder does,
//! and hands the frames over a pipe.

use std::cell::Cell;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4::{cairo, gdk, gio, glib};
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

/// One `(device, name)` for each camera of `(device, name, index)` nodes,
/// plugged in ones first. A camera's other nodes have higher indexes, or
/// repeat its name, as an infrared sensor does.
fn distinct(mut nodes: Vec<(String, String, u32)>) -> Vec<(String, String)> {
    nodes.retain(|node| node.2 == 0);
    nodes.sort_by_key(|(path, name, _)| (name.contains("Integrated"), path.len(), path.clone()));
    let mut cameras: Vec<(String, String)> = Vec::new();
    for (path, name, _) in nodes {
        // Sysfs repeats the name, cut short, after a colon.
        let name = name.trim().split(':').next().unwrap_or_default().to_owned();
        if !cameras.iter().any(|camera| camera.1 == name) {
            cameras.push((path, name));
        }
    }
    cameras
}

/// The cameras plugged in, as `(device, name)`.
pub fn cameras() -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir("/sys/class/video4linux") else {
        return Vec::new();
    };
    distinct(
        entries
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let read = |file: &str| std::fs::read_to_string(entry.path().join(file)).ok();
                let index = read("index")?.trim().parse().ok()?;
                let path = format!("/dev/{}", entry.file_name().to_str()?);
                Some((path, read("name")?, index))
            })
            .collect(),
    )
}

/// The device of the camera called `wanted`, else of the first.
fn device(cameras: &[(String, String)], wanted: &str) -> Option<String> {
    let named = cameras.iter().find(|camera| camera.1 == wanted);
    named
        .or_else(|| cameras.first())
        .map(|camera| camera.0.clone())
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

/// Where a bubble that started at `from` and was dragged by `by` now is,
/// kept within a monitor of size `within`.
fn dragged(from: (i32, i32), by: (f64, f64), within: (i32, i32)) -> (i32, i32) {
    let along = |from: i32, by: f64, within: i32| {
        (from + by.round() as i32).clamp(0, (within - SIZE).max(0))
    };
    (along(from.0, by.0, within.0), along(from.1, by.1, within.1))
}

/// Take input on the bubble alone, and let the rest of the monitor through.
fn claim(window: &gtk::Window, at: (i32, i32)) {
    if let Some(surface) = window.surface() {
        let bubble = cairo::RectangleInt::new(at.0, at.1, SIZE, SIZE);
        surface.set_input_region(Some(&cairo::Region::create_rectangle(&bubble)));
    }
}

/// Show the camera in the bottom right of the recorded `area`. `None` if
/// there is no camera, or privacy settings disable it.
pub fn open(app: &gtk::Application, area: (i32, i32, i32, i32), wanted: &str) -> Option<Bubble> {
    if camera_disabled() {
        return None;
    }
    let mut child = Command::new("gst-launch-1.0")
        .args(pipeline(&device(&cameras(), wanted)?))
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

    let canvas = gtk::Fixed::new();
    let window = gtk::Window::builder()
        .application(app)
        .child(&canvas)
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
    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        window.set_anchor(edge, true);
    }
    let at = Rc::new(Cell::new(corner(area, origin)));
    canvas.put(&circle, f64::from(at.get().0), f64::from(at.get().1));
    // GTK sets its own input region as it lays the surface out; ours follows.
    {
        let at = at.clone();
        window.connect_realize(move |window| {
            let Some(surface) = window.surface() else {
                return;
            };
            claim(window, at.get());
            let (at, weak) = (at.clone(), window.downgrade());
            surface.connect_layout(move |_, _, _| {
                if let Some(window) = weak.upgrade() {
                    claim(&window, at.get());
                }
            });
        });
    }

    // Measured on the canvas, which stays put while the bubble moves.
    let drag = gtk::GestureDrag::new();
    let from = Rc::new(Cell::new(at.get()));
    {
        let (at, from) = (at.clone(), from.clone());
        drag.connect_drag_begin(move |_, _, _| from.set(at.get()));
    }
    {
        let (at, weak, circle) = (at.clone(), window.downgrade(), circle.downgrade());
        drag.connect_drag_update(move |gesture, dx, dy| {
            let (Some(window), Some(circle), Some(canvas)) =
                (weak.upgrade(), circle.upgrade(), gesture.widget())
            else {
                return;
            };
            let to = dragged(from.get(), (dx, dy), (canvas.width(), canvas.height()));
            at.set(to);
            if let Some(canvas) = canvas.downcast_ref::<gtk::Fixed>() {
                canvas.move_(&circle, f64::from(to.0), f64::from(to.1));
            }
            claim(&window, to);
        });
    }
    canvas.add_controller(drag);
    circle.set_cursor_from_name(Some("move"));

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
    fn plugged_in_cameras_come_first_once_each() {
        let node = |path: &str, name: &str, index| (path.to_owned(), name.to_owned(), index);
        let cameras = distinct(vec![
            node("/dev/video0", "Integrated RGB Camera: Integrat", 0),
            node("/dev/video2", "Integrated RGB Camera: Integrat", 0),
            node("/dev/video5", "Insta360 Link 2C: Insta360 Link", 1),
            node("/dev/video4", "Insta360 Link 2C: Insta360 Link", 0),
        ]);
        assert_eq!(
            cameras,
            [
                ("/dev/video4".to_owned(), "Insta360 Link 2C".to_owned()),
                ("/dev/video0".to_owned(), "Integrated RGB Camera".to_owned()),
            ]
        );
        assert_eq!(
            device(&cameras, "Integrated RGB Camera"),
            Some("/dev/video0".into())
        );
        assert_eq!(device(&cameras, "Unplugged"), Some("/dev/video4".into()));
        assert_eq!(device(&[], ""), None);
    }

    #[test]
    fn a_drag_moves_from_where_it_began_and_stays_on_the_monitor() {
        let screen = (1920, 1200);
        assert_eq!(dragged((100, 100), (50.4, -20.0), screen), (150, 80));
        assert_eq!(dragged((100, 100), (-500.0, 5000.0), screen), (0, 960));
    }

    #[test]
    fn the_bubble_sits_in_the_recorded_areas_corner() {
        assert_eq!(corner((0, 0, 1920, 1200), (0, 0)), (1656, 936));
        assert_eq!(corner((1920, 0, 800, 600), (1920, 0)), (536, 336));
        assert_eq!(corner((0, 0, 100, 100), (0, 0)), (0, 0));
    }
}
