//! What the helper's viewer sends while control is on (ADR 0030, decision 4),
//! into the pipe of `OpenInput`. No widgets: [`crate::ui`] says what happened
//! on the picture, this says what is written.
//!
//! The bytes are those of `crates/assisted/src/input.rs`: a two-byte big-endian
//! length, then a tag and its fields.
//!
//! The pipe never blocks the caller. A message is far shorter than `PIPE_BUF`,
//! so it is written whole or not at all. Motion that does not fit is replaced by
//! a later one or tried again, and no scroll is written before it; scroll that
//! does not fit is dropped. A key or button that does not fit, a button whose
//! position does not, or a broken pipe, closes the pipe and is [`Broken`]:
//! control is then to be stopped, so that no key stays held on the other
//! computer.
//!
//! The host's person has the same pointer and can move it at any time. So the
//! position is written before every button press, button release and scroll,
//! even when it is the one written last.
//!
//! The order is that of the events. Motion and scroll not yet written go before
//! a key or a button, and a held-back Escape is pressed before a new key, a
//! release, a button or a scroll that comes while it is down.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rustix::fs::{fcntl_getfl, fcntl_setfl, OFlags};

/// Escape held this long leaves the picture, and is not sent.
pub const ESCAPE_HOLD: Duration = Duration::from_secs(1);
/// How often motion and scroll are written: about 60 times a second, so at most
/// about 120 messages with a position before each scroll, under the host's
/// limit of 200.
pub const FLUSH_EVERY: Duration = Duration::from_millis(17);
/// The largest step of a scroll message, in either direction.
const MAX_SCROLL: f64 = 16.0;

/// The pipe could not take a key or a button, or is broken. It is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Broken;

/// One message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    Key { code: u16, pressed: bool },
    Button { code: u16, pressed: bool },
    Motion { x: u16, y: u16 },
    Scroll { dx: i8, dy: i8 },
}

impl Message {
    /// The message with its length, as the pipe carries it.
    pub fn encode(&self) -> Vec<u8> {
        let press = |tag: u8, code: u16, pressed: bool| {
            let [high, low] = code.to_be_bytes();
            vec![tag, high, low, u8::from(pressed)]
        };
        let body = match *self {
            Self::Key { code, pressed } => press(1, code, pressed),
            Self::Button { code, pressed } => press(2, code, pressed),
            Self::Motion { x, y } => [&[3][..], &x.to_be_bytes(), &y.to_be_bytes()].concat(),
            Self::Scroll { dx, dy } => vec![4, dx.to_be_bytes()[0], dy.to_be_bytes()[0]],
        };
        // At most five bytes.
        let mut wire = vec![0, body.len() as u8];
        wire.extend(body);
        wire
    }
}

/// The evdev code of a GDK hardware keycode.
pub fn evdev(keycode: u32) -> Option<u16> {
    u16::try_from(keycode.checked_sub(8)?).ok()
}

/// The evdev code of a GDK button, for the buttons the host passes.
pub fn evdev_button(button: u32) -> Option<u16> {
    match button {
        1 => Some(0x110),
        2 => Some(0x112),
        3 => Some(0x111),
        8 => Some(0x113),
        9 => Some(0x114),
        _ => None,
    }
}

/// Where `at`, in a widget of size `widget`, is on the picture of size `image`
/// that is drawn there with `ContentFit::Contain`: fractions of 65535, clamped
/// to the picture, and whether `at` was on it rather than on a bar beside it.
pub fn position(
    widget: (f64, f64),
    image: (f64, f64),
    at: (f64, f64),
) -> Option<((u16, u16), bool)> {
    if widget.0 <= 0.0 || widget.1 <= 0.0 || image.0 <= 0.0 || image.1 <= 0.0 {
        return None;
    }
    let scale = (widget.0 / image.0).min(widget.1 / image.1);
    let axis = |widget: f64, image: f64, at: f64| {
        let drawn = image * scale;
        let fraction = (at - (widget - drawn) / 2.0) / drawn;
        (
            (fraction.clamp(0.0, 1.0) * f64::from(u16::MAX)).round() as u16,
            (0.0..=1.0).contains(&fraction),
        )
    };
    let (x, on_x) = axis(widget.0, image.0, at.0);
    let (y, on_y) = axis(widget.1, image.1, at.1);
    Some(((x, y), on_x && on_y))
}

#[derive(Debug, Default, Clone, Copy)]
enum Escape {
    #[default]
    Up,
    /// Its press is held back.
    Held { code: u16, hold: u64 },
}

#[derive(Debug, Default)]
struct Inner {
    pipe: Option<File>,
    keys: BTreeSet<u16>,
    buttons: BTreeSet<u16>,
    /// The latest position not yet written.
    motion: Option<(u16, u16)>,
    /// The position written last.
    at: Option<(u16, u16)>,
    /// Scroll steps not yet written.
    scroll: (f64, f64),
    escape: Escape,
    holds: u64,
}

impl Inner {
    /// Writes `message`, and says whether it was: motion and scroll that do
    /// not fit are not. A pipe that cannot be written is closed.
    fn send(&mut self, message: Message) -> Result<bool, Broken> {
        let Some(pipe) = self.pipe.as_mut() else {
            return Ok(false);
        };
        let wire = message.encode();
        match pipe.write(&wire) {
            Ok(written) if written == wire.len() => Ok(true),
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    && matches!(message, Message::Motion { .. } | Message::Scroll { .. }) =>
            {
                Ok(false)
            }
            _ => {
                self.reset();
                Err(Broken)
            }
        }
    }

    fn reset(&mut self) {
        *self = Self {
            holds: self.holds,
            ..Self::default()
        };
    }

    /// Writes the latest position if it is new, or with `place` in any case:
    /// what acts at a position needs it said again, since the host's person
    /// has the same pointer and may have moved it. One that does not fit stays
    /// to be written.
    fn flush_motion(&mut self, place: bool) -> Result<(), Broken> {
        let Some((x, y)) = self.motion.or(self.at.filter(|_| place)) else {
            return Ok(());
        };
        if place || self.at != Some((x, y)) {
            if !self.send(Message::Motion { x, y })? {
                self.motion = Some((x, y));
                return Ok(());
            }
            self.at = Some((x, y));
        }
        self.motion = None;
        Ok(())
    }

    /// Writes the position, then the whole steps of scroll, which are not to
    /// reach the host before the position they were made at. With no scroll to
    /// write and no `place`, only a new position is written.
    fn flush(&mut self, place: bool) -> Result<(), Broken> {
        let (dx, dy) = (self.scroll.0.trunc(), self.scroll.1.trunc());
        let scrolls = dx != 0.0 || dy != 0.0;
        self.flush_motion(place || scrolls)?;
        if self.motion.is_some() || !scrolls {
            return Ok(());
        }
        self.press_escape()?;
        // What is over the limit is dropped, not sent later.
        self.scroll.0 -= dx;
        self.scroll.1 -= dy;
        self.send(Message::Scroll {
            dx: dx.clamp(-MAX_SCROLL, MAX_SCROLL) as i8,
            dy: dy.clamp(-MAX_SCROLL, MAX_SCROLL) as i8,
        })?;
        Ok(())
    }

    /// Something else is to be sent while Escape is held back: its press was
    /// first, so it is sent now, and it can no longer leave the picture.
    fn press_escape(&mut self) -> Result<(), Broken> {
        if let Escape::Held { code, .. } = self.escape {
            self.escape = Escape::Up;
            self.keys.insert(code);
            self.send(Message::Key {
                code,
                pressed: true,
            })?;
        }
        Ok(())
    }

    /// Writes what came before a key or a button: a held-back Escape, then
    /// what is pending, and for a button (`place`) the position. Scroll that
    /// cannot go now is dropped, not sent later.
    fn before_press(&mut self, place: bool) -> Result<(), Broken> {
        self.press_escape()?;
        self.flush(place)?;
        self.scroll = (self.scroll.0.fract(), self.scroll.1.fract());
        Ok(())
    }

    /// A button is not pressed or released without its position: with it
    /// still to be written, the pipe is closed.
    fn placed(&mut self) -> Result<(), Broken> {
        if self.motion.is_some() {
            self.reset();
            return Err(Broken);
        }
        Ok(())
    }

    fn release_all(&mut self) -> Result<(), Broken> {
        self.escape = Escape::Up;
        self.scroll = (0.0, 0.0);
        if !self.buttons.is_empty() {
            self.flush_motion(true)?;
            self.placed()?;
        }
        self.motion = None;
        for code in std::mem::take(&mut self.buttons) {
            self.send(Message::Button {
                code,
                pressed: false,
            })?;
        }
        for code in std::mem::take(&mut self.keys) {
            self.send(Message::Key {
                code,
                pressed: false,
            })?;
        }
        Ok(())
    }
}

/// The input of one grant of control, shared by the client, which has its
/// pipe, and the window, which has the events. With no pipe, nothing is sent.
#[derive(Debug, Clone, Default)]
pub struct Input(Arc<Mutex<Inner>>);

/// Makes writes to `pipe` fail rather than wait.
pub fn nonblocking(pipe: &OwnedFd) -> io::Result<()> {
    fcntl_setfl(pipe, fcntl_getfl(pipe)? | OFlags::NONBLOCK)?;
    Ok(())
}

impl Input {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Takes the pipe of a grant, which [`nonblocking`] has been given.
    pub fn open(&self, pipe: OwnedFd) {
        let mut inner = self.lock();
        inner.reset();
        inner.pipe = Some(File::from(pipe));
    }

    /// Releases what is held, if the pipe still takes it, and closes it.
    pub fn close(&self) {
        let mut inner = self.lock();
        // It is closed either way.
        let _ = inner.release_all();
        inner.reset();
    }

    pub fn is_open(&self) -> bool {
        self.lock().pipe.is_some()
    }

    /// Releases every held key and button, and forgets what was not yet sent.
    pub fn release_all(&self) -> Result<(), Broken> {
        self.lock().release_all()
    }

    /// A key went down. A repeat sends nothing. Escape is held back: the
    /// number returned is to be given to [`Self::escape_held`] after
    /// [`ESCAPE_HOLD`].
    pub fn key_down(&self, code: u16, escape: bool) -> Result<Option<u64>, Broken> {
        let mut inner = self.lock();
        if inner.pipe.is_none() {
            return Ok(None);
        }
        // A repeat, also of an Escape that has been sent.
        if inner.keys.contains(&code)
            || matches!(inner.escape, Escape::Held { code: held, .. } if held == code)
        {
            return Ok(None);
        }
        inner.before_press(false)?;
        if escape {
            inner.holds += 1;
            let hold = inner.holds;
            inner.escape = Escape::Held { code, hold };
            return Ok(Some(hold));
        }
        inner.keys.insert(code);
        inner.send(Message::Key {
            code,
            pressed: true,
        })?;
        Ok(None)
    }

    /// A key went up. A held-back Escape is sent now, down and up. A key whose
    /// press was not sent sends nothing.
    pub fn key_up(&self, code: u16) -> Result<(), Broken> {
        let mut inner = self.lock();
        let tapped = matches!(inner.escape, Escape::Held { code: held, .. } if held == code);
        if !tapped && !inner.keys.contains(&code) {
            return Ok(());
        }
        inner.before_press(false)?;
        inner.keys.remove(&code);
        inner.send(Message::Key {
            code,
            pressed: false,
        })?;
        Ok(())
    }

    /// Escape has been down for [`ESCAPE_HOLD`]. True if it is the same press
    /// and still held: nothing is sent for it, everything held is released,
    /// and the person leaves the picture.
    pub fn escape_held(&self, hold: u64) -> Result<bool, Broken> {
        let mut inner = self.lock();
        if !matches!(inner.escape, Escape::Held { hold: held, .. } if held == hold) {
            return Ok(false);
        }
        inner.release_all()?;
        Ok(true)
    }

    /// Whether a button is held, so that a drag goes on past the picture.
    pub fn dragging(&self) -> bool {
        !self.lock().buttons.is_empty()
    }

    /// The pointer is at `(x, y)`: the latest is written by the next
    /// [`Self::flush`], or before a button.
    pub fn motion(&self, x: u16, y: u16) {
        let mut inner = self.lock();
        if inner.pipe.is_some() {
            inner.motion = Some((x, y));
        }
    }

    /// A GDK button went down or up, after the position.
    pub fn button(&self, button: u32, pressed: bool) -> Result<(), Broken> {
        let mut inner = self.lock();
        let Some(code) = evdev_button(button).filter(|_| inner.pipe.is_some()) else {
            return Ok(());
        };
        if pressed == inner.buttons.contains(&code) {
            return Ok(());
        }
        inner.before_press(true)?;
        inner.placed()?;
        if pressed {
            inner.buttons.insert(code);
        } else {
            inner.buttons.remove(&code);
        }
        inner.send(Message::Button { code, pressed })?;
        Ok(())
    }

    /// Adds `(dx, dy)` steps, which [`Self::flush`] writes once they are whole.
    pub fn scroll(&self, dx: f64, dy: f64) {
        let mut inner = self.lock();
        if inner.pipe.is_some() {
            inner.scroll.0 += dx;
            inner.scroll.1 += dy;
        }
    }

    /// Writes a new position, and the whole steps of scroll after their
    /// position. To be called every [`FLUSH_EVERY`].
    pub fn flush(&self) -> Result<(), Broken> {
        self.lock().flush(false)
    }
}

#[cfg(test)]
mod tests;
