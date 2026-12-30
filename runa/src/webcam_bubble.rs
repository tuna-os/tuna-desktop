//! The round webcam picture shown while the screen is recorded, so that a recording carries its
//! maker. It is on an overlay layer surface of its own, so it stays above windows and on every
//! workspace, and can be dragged.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use adw::shell;
use gio::prelude::*;
use rune::*;

use crate::webcam_camera::{self as camera, FRAME, SIZE};

pub const NAMESPACE: &str = "tuna-webcam";

/// What the session tells [`Bubble`] about the recording's webcam bubble.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionWebcam {
    pub id: u32,
    pub device: String,
    pub area: (i32, i32, i32, i32),
    pub monitor_name: Option<String>,
    pub monitor_origin: (i32, i32),
    pub monitor_size: (i32, i32),
}

/// GNOME's privacy switch for cameras.
pub fn camera_disabled() -> bool {
    const SCHEMA: &str = "org.gnome.desktop.privacy";
    const KEY: &str = "disable-camera";
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(SCHEMA, true))
        .is_some_and(|schema| schema.has_key(KEY))
        && gio::Settings::new(SCHEMA).boolean(KEY)
}

struct CameraStream {
    child: Child,
    running: Arc<AtomicBool>,
}

impl Drop for CameraStream {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl CameraStream {
    fn spawn(device: &str, pixels: Pixels, handle: Option<OverlayHandle<Bubble>>) -> Option<Self> {
        let mut child = Command::new("gst-launch-1.0")
            .args(camera::pipeline(device))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| eprintln!("runa-tuna: the webcam did not start: {e}"))
            .ok()?;
        let mut output = child.stdout.take()?;
        let running = Arc::new(AtomicBool::new(true));
        let active = running.clone();
        std::thread::spawn(move || {
            let bytes = FRAME * FRAME * 4;
            let mut frame = vec![0; bytes];
            while active.load(Ordering::Relaxed) && output.read_exact(&mut frame).is_ok() {
                let mut recycled = pixels.replace(FRAME as u32, FRAME as u32, frame);
                if let Some(handle) = &handle {
                    handle.update(|_, _| {});
                }
                recycled.resize(bytes, 0);
                frame = recycled;
            }
        });
        Some(Self { child, running })
    }
}

pub struct Bubble {
    id: u32,
    shown: bool,
    at: (i32, i32),
    from: Option<(i32, i32)>,
    monitor_size: (i32, i32),
    pixels: Pixels,
    handle: Option<OverlayHandle<Self>>,
    stream: Option<CameraStream>,
}

impl Bubble {
    pub fn new() -> Self {
        Self {
            id: 0,
            shown: false,
            at: (0, 0),
            from: None,
            monitor_size: (SIZE, SIZE),
            pixels: Pixels::from_rgba(1, 1, vec![0, 0, 0, 255]),
            handle: None,
            stream: None,
        }
    }

    pub fn bind(&mut self, handle: OverlayHandle<Self>) {
        self.handle = Some(handle);
    }

    pub fn set(&mut self, next: Option<&SessionWebcam>) {
        let Some(next) = next else {
            self.stop();
            return;
        };
        if self.shown && self.id == next.id {
            self.monitor_size = next.monitor_size;
            return;
        }
        self.stop();
        self.id = next.id;
        self.shown = true;
        self.at = camera::corner(next.area, next.monitor_origin);
        self.monitor_size = next.monitor_size;
        if !next.device.is_empty() {
            self.stream =
                CameraStream::spawn(&next.device, self.pixels.clone(), self.handle.clone());
        }
    }

    fn stop(&mut self) {
        self.shown = false;
        self.id = 0;
        self.from = None;
        self.stream = None;
        let _ = self.pixels.replace(1, 1, vec![0, 0, 0, 255]);
    }

    pub fn drag_step(&mut self, phase: Phase, by: (f64, f64)) {
        match phase {
            Phase::Down => self.from = Some(self.at),
            Phase::Move | Phase::Up => {
                if let Some(from) = self.from {
                    self.at = camera::dragged(from, by, self.monitor_size);
                }
                if phase == Phase::Up {
                    self.from = None;
                }
            }
        }
    }

    fn dragged(&mut self, d: &Drag) {
        self.drag_step(d.phase, (f64::from(d.dx), f64::from(d.dy)));
    }
}

pub fn view(b: &Bubble, _: &mut Cx<Bubble>) -> El {
    if !b.shown {
        return el();
    }
    let side = SIZE as f32;
    let bubble = el()
        .key("webcam-bubble")
        .role("img")
        .label("Webcam")
        .absolute(b.at.0 as f32, b.at.1 as f32)
        .size(side, side)
        .radius(side / 2.0)
        .fill(Color::BLACK)
        .border(1.0, shell::tint(0.2))
        .box_shadow(Shadow {
            y: 4.0,
            blur: 16.0,
            color: Color::BLACK.alpha(0.35),
            ..Shadow::default()
        })
        .pixels(&b.pixels)
        .hit()
        .cursor(Cursor::Move)
        .on_drag(|b: &mut Bubble, d, _| b.dragged(d));
    el().size(b.monitor_size.0 as f32, b.monitor_size.1 as f32)
        .child(bubble)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_webcam(id: u32) -> SessionWebcam {
        SessionWebcam {
            id,
            device: String::new(),
            area: (0, 0, 1280, 800),
            monitor_name: Some("eDP-1".into()),
            monitor_origin: (0, 0),
            monitor_size: (1280, 800),
        }
    }

    #[test]
    fn bubble_places_at_corner_drags_and_stops() {
        let mut bubble = Bubble::new();
        bubble.set(Some(&sample_webcam(1)));
        assert!(bubble.shown);
        assert_eq!(bubble.at, (1280 - SIZE - 24, 800 - SIZE - 24));
        bubble.drag_step(Phase::Down, (0.0, 0.0));
        bubble.drag_step(Phase::Move, (-100.0, -50.0));
        assert_eq!(bubble.at, (1280 - SIZE - 124, 800 - SIZE - 74));
        bubble.drag_step(Phase::Up, (-5000.0, 5000.0));
        assert_eq!(bubble.at, (0, 800 - SIZE));
        bubble.set(None);
        assert!(!bubble.shown);
    }
}
