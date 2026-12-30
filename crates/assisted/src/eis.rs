//! The EIS sender of a granted control (ADR 0030, delivery step 3): the
//! helper's admitted messages ([`crate::input`]) are written to the socket the
//! RemoteDesktop portal's `ConnectToEIS` gave.
//!
//! The RemoteDesktop session has no linked stream, so the compositor does not
//! keep the pointer on the shared monitor: this does. An absolute position is
//! sent only into the EIS region that has the position and size of the
//! ScreenCast stream. The regions start at the layout's origin and the
//! stream's position does not, so the origin is read from
//! `org.gnome.Mutter.DisplayConfig` each time a device appears. With no
//! stream geometry, no origin or no such region, no motion is sent.

use std::collections::{BTreeSet, HashMap};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use reis::event::{Device, DeviceCapability, EiEvent, Region};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{timeout, Instant};
use zbus::{Connection, OwnedVariant};

use crate::input::InputSink;

const DISPLAY_CONFIG: &str = "org.gnome.Mutter.DisplayConfig";
const DISPLAY_CONFIG_PATH: &str = "/org/gnome/Mutter/DisplayConfig";

/// How long the handshake, and then a device to type on, are each given.
const READY: Duration = Duration::from_secs(5);
/// How long the layout is given to be read.
const LAYOUT_READ: Duration = Duration::from_secs(2);
/// A scroll step, in the units of `ei_scroll.scroll_discrete`.
const SCROLL_STEP: i32 = 120;

/// The shared monitor as the ScreenCast stream describes it, in the logical
/// coordinates of the layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Monitor {
    pub(crate) position: (i32, i32),
    pub(crate) size: (i32, i32),
}

/// The region of the shared monitor, where `origin` is the layout position the
/// regions count from. `None` unless a region has exactly its position and
/// size.
fn shared_region(regions: &[Region], monitor: Monitor, origin: (i32, i32)) -> Option<&Region> {
    let x = u32::try_from(monitor.position.0.checked_sub(origin.0)?).ok()?;
    let y = u32::try_from(monitor.position.1.checked_sub(origin.1)?).ok()?;
    let width = u32::try_from(monitor.size.0).ok().filter(|w| *w > 0)?;
    let height = u32::try_from(monitor.size.1).ok().filter(|h| *h > 0)?;
    regions
        .iter()
        .find(|region| (region.x, region.y, region.width, region.height) == (x, y, width, height))
}

/// The position in `region` of the fractions `x` and `y`, kept on its pixels:
/// a region does not include its far edges.
fn point(region: &Region, x: u16, y: u16) -> (f32, f32) {
    let along = |start: u32, length: u32, fraction: u16| {
        let offset = f64::from(fraction) / f64::from(u16::MAX) * f64::from(length);
        (f64::from(start) + offset.min(f64::from(length.saturating_sub(1)))) as f32
    };
    (
        along(region.x, region.width, x),
        along(region.y, region.height, y),
    )
}

/// The smallest logical monitor position, which the EIS regions count from.
async fn layout_origin(bus: &Connection) -> Option<(i32, i32)> {
    type Spec = (String, String, String, String);
    type Properties = HashMap<String, OwnedVariant>;
    type Mode = (String, i32, i32, f64, f64, Vec<f64>, Properties);
    type Monitors = Vec<(Spec, Vec<Mode>, Properties)>;
    type Logical = Vec<(i32, i32, f64, u32, bool, Vec<Spec>, Properties)>;
    let call = bus.call_method(
        Some(DISPLAY_CONFIG),
        DISPLAY_CONFIG_PATH,
        Some(DISPLAY_CONFIG),
        "GetCurrentState",
        &(),
    );
    let reply = timeout(LAYOUT_READ, call).await.ok()?.ok()?;
    let (_, _, logical, _): (u32, Monitors, Logical, Properties) =
        reply.body().deserialize().ok()?;
    let x = logical.iter().map(|monitor| monitor.0).min()?;
    let y = logical.iter().map(|monitor| monitor.1).min()?;
    Some((x, y))
}

struct State {
    connection: reis::event::Connection,
    /// The resumed devices, each with the origin read when it appeared.
    devices: Vec<(Device, Option<(i32, i32)>)>,
    /// What was pressed here and not yet released.
    keys: BTreeSet<u16>,
    buttons: BTreeSet<u16>,
}

impl State {
    /// Sends one request of `interface` on the first device that has it, in a
    /// frame of its own.
    fn emit<T: reis::ei::Interface>(&self, send: impl FnOnce(&T)) {
        let found = self
            .devices
            .iter()
            .find_map(|(device, _)| Some((device, device.interface::<T>()?)));
        if let Some((device, interface)) = found {
            send(&interface);
            self.frame(device);
        }
    }

    fn frame(&self, device: &Device) {
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        let micros = now.tv_sec as u64 * 1_000_000 + now.tv_nsec as u64 / 1000;
        device.device().frame(self.connection.serial(), micros);
        // It does not block. A socket that is gone ends the event loop.
        let _ = self.connection.flush();
    }
}

/// The session's sink: it writes while the sender lives, and nothing after.
struct Sink {
    state: Arc<Mutex<Option<State>>>,
    monitor: Option<Monitor>,
}

fn lock(state: &Mutex<Option<State>>) -> MutexGuard<'_, Option<State>> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl State {
    fn key(&mut self, code: u16, pressed: bool) {
        let state = if pressed {
            self.keys.insert(code);
            reis::ei::keyboard::KeyState::Press
        } else {
            self.keys.remove(&code);
            reis::ei::keyboard::KeyState::Released
        };
        self.emit::<reis::ei::Keyboard>(|keyboard| keyboard.key(code.into(), state));
    }

    fn button(&mut self, code: u16, pressed: bool) {
        let state = if pressed {
            self.buttons.insert(code);
            reis::ei::button::ButtonState::Press
        } else {
            self.buttons.remove(&code);
            reis::ei::button::ButtonState::Released
        };
        self.emit::<reis::ei::Button>(|button| button.button(code.into(), state));
    }

    /// Lets go of what is still held: the portal or the compositor may end
    /// control before the session's own release gets here.
    fn release(&mut self) {
        for code in std::mem::take(&mut self.buttons) {
            self.button(code, false);
        }
        for code in std::mem::take(&mut self.keys) {
            self.key(code, false);
        }
    }
}

impl InputSink for Sink {
    fn key(&mut self, code: u16, pressed: bool) {
        if let Some(sender) = lock(&self.state).as_mut() {
            sender.key(code, pressed);
        }
    }

    fn button(&mut self, code: u16, pressed: bool) {
        if let Some(sender) = lock(&self.state).as_mut() {
            sender.button(code, pressed);
        }
    }

    fn motion(&mut self, x: u16, y: u16) {
        let (Some(monitor), sender) = (self.monitor, lock(&self.state)) else {
            return;
        };
        let Some(sender) = sender.as_ref() else {
            return;
        };
        let target = sender.devices.iter().find_map(|(device, origin)| {
            let pointer = device.interface::<reis::ei::PointerAbsolute>()?;
            let region = shared_region(device.regions(), monitor, (*origin)?)?;
            Some((device, pointer, point(region, x, y)))
        });
        if let Some((device, pointer, (x, y))) = target {
            pointer.motion_absolute(x, y);
            sender.frame(device);
        }
    }

    fn scroll(&mut self, dx: i8, dy: i8) {
        if let Some(sender) = lock(&self.state).as_ref() {
            sender.emit::<reis::ei::Scroll>(|scroll| {
                scroll.scroll_discrete(i32::from(dx) * SCROLL_STEP, i32::from(dy) * SCROLL_STEP);
            });
        }
    }
}

/// Releases what is held, empties the sender's state and shuts the socket however [`run`] is left, so
/// that the sink writes no more and the reader thread ends.
struct Closing {
    state: Arc<Mutex<Option<State>>>,
    socket: UnixStream,
}

impl Drop for Closing {
    fn drop(&mut self) {
        if let Some(mut sender) = lock(&self.state).take() {
            sender.release();
        }
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

/// What the reader thread passes on.
enum Read {
    Connected(reis::event::Connection),
    Event(EiEvent),
}

/// Reads the connection until it ends. `reis`'s event converter cannot move
/// between threads, so it has one of its own.
fn reader(socket: UnixStream) -> Option<mpsc::UnboundedReceiver<Read>> {
    let context = reis::ei::Context::new(socket).ok()?;
    let (read, reads) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("tuna-assisted-eis".into())
        .spawn(move || {
            let sender = reis::ei::handshake::ContextType::Sender;
            let Ok((connection, events)) = context.handshake_blocking("tuna-assisted", sender)
            else {
                return;
            };
            if read.send(Read::Connected(connection)).is_err() {
                return;
            }
            for event in events {
                let Ok(event) = event else { return };
                if read.send(Read::Event(event)).is_err() {
                    return;
                }
            }
        })
        .ok()?;
    Some(reads)
}

/// Speaks EIS on `socket` as a sender. `granted` is given the sink once there
/// is a device to type and click on. It returns when the connection is lost,
/// or when no such device came in time.
pub(crate) async fn run(
    socket: UnixStream,
    bus: &Connection,
    monitor: Option<Monitor>,
    granted: oneshot::Sender<Box<dyn InputSink>>,
) -> Option<()> {
    let kept = socket.try_clone().ok()?;
    let state = Arc::new(Mutex::new(None));
    let _closing = Closing {
        state: Arc::clone(&state),
        socket: kept,
    };
    let mut reads = reader(socket)?;
    let Some(Read::Connected(connection)) = timeout(READY, reads.recv()).await.ok()? else {
        return None;
    };
    *lock(&state) = Some(State {
        connection: connection.clone(),
        devices: Vec::new(),
        keys: BTreeSet::new(),
        buttons: BTreeSet::new(),
    });
    let mut granted = Some(granted);
    let due = Instant::now() + READY;
    let mut sequence = 0;
    loop {
        let event = tokio::select! {
            read = reads.recv() => match read? {
                Read::Event(event) => event,
                Read::Connected(_) => continue,
            },
            () = tokio::time::sleep_until(due), if granted.is_some() => return None,
        };
        match event {
            EiEvent::SeatAdded(added) => added.seat.bind_capabilities(
                DeviceCapability::Keyboard
                    | DeviceCapability::Pointer
                    | DeviceCapability::PointerAbsolute
                    | DeviceCapability::Button
                    | DeviceCapability::Scroll,
            ),
            EiEvent::DeviceResumed(resumed) => {
                let device = resumed.device;
                let origin = layout_origin(bus).await;
                sequence += 1;
                device
                    .device()
                    .start_emulating(connection.serial(), sequence);
                let usable = device.has_capability(DeviceCapability::Keyboard)
                    && device.has_capability(DeviceCapability::Button);
                if let Some(sender) = lock(&state).as_mut() {
                    sender.devices.retain(|(known, _)| *known != device);
                    sender.devices.push((device, origin));
                }
                connection.flush().ok()?;
                if usable {
                    if let Some(granted) = granted.take() {
                        let state = Arc::clone(&state);
                        let _ = granted.send(Box::new(Sink { state, monitor }));
                    }
                }
            }
            EiEvent::DevicePaused(paused) => {
                if let Some(sender) = lock(&state).as_mut() {
                    sender.devices.retain(|(known, _)| *known != paused.device);
                }
            }
            EiEvent::DeviceRemoved(removed) => {
                if let Some(sender) = lock(&state).as_mut() {
                    sender.devices.retain(|(known, _)| *known != removed.device);
                }
            }
            EiEvent::Disconnected(_) => return None,
            _ => {}
        }
        connection.flush().ok()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{button_allowed, key_allowed};

    fn region(x: u32, y: u32, width: u32, height: u32) -> Region {
        Region {
            x,
            y,
            width,
            height,
            scale: 1.0,
            mapping_id: None,
        }
    }

    fn monitor(x: i32, y: i32) -> Monitor {
        Monitor {
            position: (x, y),
            size: (1920, 1080),
        }
    }

    #[test]
    fn only_the_region_with_the_streams_position_and_size_is_the_shared_one() {
        let regions = [region(0, 0, 1920, 1080), region(1920, 0, 1920, 1080)];
        let found = shared_region(&regions, monitor(1920, 0), (0, 0));
        assert_eq!(found.map(|r| r.x), Some(regions[1].x));
        // No match: nothing is guessed.
        assert!(shared_region(&regions, monitor(1000, 0), (0, 0)).is_none());
        assert!(shared_region(&regions, monitor(-1920, 0), (0, 0)).is_none());
        assert!(shared_region(&[], monitor(0, 0), (0, 0)).is_none());
        let sized = Monitor {
            position: (0, 0),
            size: (1280, 800),
        };
        assert!(shared_region(&regions, sized, (0, 0)).is_none());
    }

    #[test]
    fn the_layouts_origin_is_taken_off_the_streams_position() {
        // The layout starts at 1920: the stream at 1920 is the first region,
        // not the second, which a plain comparison would give.
        let regions = [region(0, 0, 1920, 1080), region(1920, 0, 1920, 1080)];
        let found = shared_region(&regions, monitor(1920, 0), (1920, 0));
        assert_eq!(found.map(|r| r.x), Some(regions[0].x));
        let found = shared_region(&regions, monitor(0, 0), (-1920, 0));
        assert_eq!(found.map(|r| r.x), Some(regions[1].x));
    }

    #[test]
    fn fractions_map_into_the_region_and_stay_on_its_pixels() {
        let second = region(1920, 100, 1280, 800);
        assert_eq!(point(&second, 0, 0), (1920.0, 100.0));
        assert_eq!(point(&second, u16::MAX, u16::MAX), (3199.0, 899.0));
        let (x, y) = point(&second, 32768, 16384);
        assert!(
            (x - 2560.0).abs() < 0.1 && (y - 300.0).abs() < 0.1,
            "{x} {y}"
        );
    }

    #[test]
    fn the_table_passes_no_power_or_media_key() {
        // Power, sleep, wake, suspend, mute, volume and play.
        for code in [116, 142, 143, 205, 113, 114, 115, 164] {
            assert!(!key_allowed(code), "{code}");
        }
        // A, Enter, left Ctrl, Delete, F1.
        for code in [30, 28, 29, 111, 59] {
            assert!(key_allowed(code), "{code}");
        }
        assert!(button_allowed(0x110) && !button_allowed(0x115));
    }
}
