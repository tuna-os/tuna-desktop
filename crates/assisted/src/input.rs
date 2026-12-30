//! Control of a session (ADR 0030, delivery step 1): the state of the control
//! messages, and the input stream, which only a host that has granted control
//! accepts. A host's input goes to an [`InputSink`], which the service makes
//! the EIS sender of its control grant.
//!
//! The input stream is one unidirectional stream, from the helper. Each
//! message is a two-byte big-endian length of at most [`MAX_INPUT_LEN`], then a
//! tag and its fields:
//!
//! | Message | Tag | Fields |
//! |---|---|---|
//! | key | 1 | evdev code (u16), 1 for press or 0 for release |
//! | button | 2 | evdev code (u16), 1 for press or 0 for release |
//! | motion | 3 | x and y (u16 each), fractions of the one shared monitor |
//! | scroll | 4 | dx and dy (i8 each), steps |

use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream, VarInt};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::session::{Cause, SessionEnd, SessionEvent};
use crate::wire::RunError;

/// The longest input message, its length prefix not counted.
pub const MAX_INPUT_LEN: usize = 16;
/// Input messages admitted in a window of [`INPUT_WINDOW`]. The excess is
/// dropped.
pub const MAX_INPUT_PER_SECOND: usize = 200;
/// The "second" of that limit.
const INPUT_WINDOW: Duration = Duration::from_secs(1);
/// Keys held down at once. A press over this is dropped.
pub const MAX_HELD_KEYS: usize = 64;
/// An overrun that lasts this long ends control.
pub const OVERRUN_LIMIT: Duration = Duration::from_secs(2);
/// The largest step of a scroll message, in either direction.
const MAX_SCROLL: i8 = 16;

pub(crate) const CONTROL_REQUEST: u8 = 6;
pub(crate) const CONTROL_STOP: u8 = 7;
pub(crate) const CONTROL_GRANTED: u8 = 8;
pub(crate) const CONTROL_REFUSED: u8 = 9;
pub(crate) const CONTROL_ENDED: u8 = 10;

const KEY: u8 = 1;
const BUTTON: u8 = 2;
const MOTION: u8 = 3;
const SCROLL: u8 = 4;

/// The code the host stops the input stream with when control ends.
const STOPPED: u32 = 1;

/// One input message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMessage {
    Key {
        code: u16,
        pressed: bool,
    },
    Button {
        code: u16,
        pressed: bool,
    },
    /// A position as fractions of the shared monitor, in 1/65535ths.
    Motion {
        x: u16,
        y: u16,
    },
    Scroll {
        dx: i8,
        dy: i8,
    },
}

impl InputMessage {
    /// The message's bytes, without its length prefix.
    pub fn encode(&self) -> Vec<u8> {
        match *self {
            Self::Key { code, pressed } => encode_press(KEY, code, pressed),
            Self::Button { code, pressed } => encode_press(BUTTON, code, pressed),
            Self::Motion { x, y } => [&[MOTION][..], &x.to_be_bytes(), &y.to_be_bytes()].concat(),
            Self::Scroll { dx, dy } => vec![SCROLL, dx.to_be_bytes()[0], dy.to_be_bytes()[0]],
        }
    }

    /// `None` for an unknown tag, a wrong length or a press state that is
    /// neither 0 nor 1.
    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        let pressed = |state: u8| match state {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        };
        match *bytes {
            [KEY, a, b, state] => Some(Self::Key {
                code: u16::from_be_bytes([a, b]),
                pressed: pressed(state)?,
            }),
            [BUTTON, a, b, state] => Some(Self::Button {
                code: u16::from_be_bytes([a, b]),
                pressed: pressed(state)?,
            }),
            [MOTION, a, b, c, d] => Some(Self::Motion {
                x: u16::from_be_bytes([a, b]),
                y: u16::from_be_bytes([c, d]),
            }),
            [SCROLL, dx, dy] => Some(Self::Scroll {
                dx: i8::from_be_bytes([dx]),
                dy: i8::from_be_bytes([dy]),
            }),
            _ => None,
        }
    }
}

fn encode_press(tag: u8, code: u16, pressed: bool) -> Vec<u8> {
    let code = code.to_be_bytes();
    vec![tag, code[0], code[1], u8::from(pressed)]
}

/// Whether `code` is a key the host passes: the keys of a keyboard, and none of
/// the power keys (power, sleep, wake, suspend) or the media keys.
pub fn key_allowed(code: u16) -> bool {
    matches!(
        code,
        1..=83 | 86..=88 | 96..=100 | 102..=111 | 119 | 125..=127 | 183..=194
    )
}

/// Whether `code` is a pointer button the host passes: the left, right and
/// middle buttons, and the side and extra ones.
pub fn button_allowed(code: u16) -> bool {
    matches!(code, 0x110..=0x114)
}

/// Where a host's input goes. The calls are made while control is on and,
/// for the releases, as it ends. They must not block.
pub trait InputSink: Send {
    fn key(&mut self, code: u16, pressed: bool);
    fn button(&mut self, code: u16, pressed: bool);
    fn motion(&mut self, x: u16, y: u16);
    fn scroll(&mut self, dx: i8, dy: i8);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Off,
    /// The helper has asked and no answer has been given.
    Waiting,
    On,
}

struct Inner {
    state: State,
    sink: Option<Box<dyn InputSink>>,
    keys: BTreeSet<u16>,
    buttons: BTreeSet<u16>,
    /// The host's limit on unidirectional streams: one more at each grant.
    limit: u32,
    /// Whether this grant's one input stream has been accepted.
    stream_taken: bool,
}

/// The control state of one session, shared by the side's `Session` and its
/// task. The host's is the one that decides; the helper's follows it.
pub(crate) struct Control {
    inner: Mutex<Inner>,
    /// Counts every change to or from `On`, so a stream of an earlier grant can
    /// tell that its control is over.
    epoch: watch::Sender<u64>,
    notices: mpsc::UnboundedSender<u8>,
    connection: Connection,
    dropped: AtomicU64,
}

impl fmt::Debug for Control {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Control").finish_non_exhaustive()
    }
}

impl Control {
    pub(crate) fn new(connection: Connection, notices: mpsc::UnboundedSender<u8>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                state: State::Off,
                sink: None,
                keys: BTreeSet::new(),
                buttons: BTreeSet::new(),
                limit: 0,
                stream_taken: false,
            }),
            epoch: watch::channel(0).0,
            notices,
            connection,
            dropped: AtomicU64::new(0),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Replaces the sink; what the old one holds is released to it first.
    pub(crate) fn set_sink(&self, sink: Box<dyn InputSink>) {
        let mut inner = self.lock();
        Self::release(&mut inner);
        inner.sink = Some(sink);
    }

    /// Releases what is held to the sink, and drops it.
    pub(crate) fn clear_sink(&self) {
        let mut inner = self.lock();
        Self::release(&mut inner);
        inner.sink = None;
    }

    /// Messages dropped for a code outside the tables, a press over the held
    /// limit, the rate, or a release of nothing held.
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub(crate) fn is_on(&self) -> bool {
        self.lock().state == State::On
    }

    /// Moves to `state`, which is a change to or from `On` or not.
    fn change(&self, inner: &mut Inner, state: State) {
        if (inner.state == State::On) != (state == State::On) {
            self.epoch.send_modify(|epoch| *epoch += 1);
        }
        inner.state = state;
    }

    /// Lets go of what is held, and says nothing else.
    fn release(inner: &mut Inner) {
        let keys = std::mem::take(&mut inner.keys);
        let buttons = std::mem::take(&mut inner.buttons);
        if let Some(sink) = inner.sink.as_mut() {
            for code in buttons {
                sink.button(code, false);
            }
            for code in keys {
                sink.key(code, false);
            }
        }
    }

    /// Ends control, if it is on: releases what is held, and moves to `Off`.
    /// False, and nothing changes, if it was not on.
    fn end_locked(&self, inner: &mut Inner) -> bool {
        if inner.state != State::On {
            return false;
        }
        Self::release(inner);
        self.change(inner, State::Off);
        true
    }

    /// The end of the session: releases what is held, whatever the state.
    pub(crate) fn shutdown(&self) {
        let mut inner = self.lock();
        Self::release(&mut inner);
        self.change(&mut inner, State::Off);
    }

    // The host's side.

    /// The helper's `control-request`. False if one is waiting or control is
    /// on.
    pub(crate) fn requested(&self) -> bool {
        let mut inner = self.lock();
        if inner.state != State::Off {
            return false;
        }
        self.change(&mut inner, State::Waiting);
        true
    }

    /// The helper's `control-stop`. True if it ended control, which has told
    /// the helper. Ignored when control is not on: it can cross
    /// `control-ended`.
    pub(crate) fn stopped(&self) -> bool {
        let mut inner = self.lock();
        if !self.end_locked(&mut inner) {
            return false;
        }
        let _ = self.notices.send(CONTROL_ENDED);
        true
    }

    /// The host says `control-granted`: raises the limit on streams by one.
    pub(crate) fn grant(&self) -> bool {
        let mut inner = self.lock();
        if inner.state != State::Waiting {
            return false;
        }
        inner.limit += 1;
        inner.stream_taken = false;
        self.connection
            .set_max_concurrent_uni_streams(VarInt::from_u32(inner.limit));
        self.change(&mut inner, State::On);
        self.notices.send(CONTROL_GRANTED).is_ok()
    }

    /// The host says `control-refused`.
    pub(crate) fn refuse(&self) -> bool {
        let mut inner = self.lock();
        if inner.state != State::Waiting {
            return false;
        }
        self.change(&mut inner, State::Off);
        self.notices.send(CONTROL_REFUSED).is_ok()
    }

    /// The host says `control-ended`.
    pub(crate) fn end(&self) -> bool {
        let mut inner = self.lock();
        if !self.end_locked(&mut inner) {
            return false;
        }
        self.notices.send(CONTROL_ENDED).is_ok()
    }

    /// An input overrun that lasted too long: ends control, and says so to
    /// both sides.
    fn overran(&self, report: &mpsc::UnboundedSender<SessionEvent>) {
        let mut inner = self.lock();
        if self.end_locked(&mut inner) {
            let _ = self.notices.send(CONTROL_ENDED);
            let _ = report.send(SessionEvent::ControlOverrun);
        }
    }

    /// The helper's input stream arrives. `Some` is the host's view of this
    /// grant's changes if it may be read; `None` ends the session: control is
    /// off, or this grant's stream was already taken.
    fn accept_stream(&self) -> Option<watch::Receiver<u64>> {
        let mut inner = self.lock();
        if inner.state != State::On || inner.stream_taken {
            return None;
        }
        inner.stream_taken = true;
        Some(self.epoch.subscribe())
    }

    /// Passes one message to the sink, if control is on. What the tables, the
    /// held limit or the state do not admit is dropped.
    pub(crate) fn apply(&self, message: InputMessage) {
        let mut inner = self.lock();
        if inner.state != State::On {
            // In flight at the end: discarded, and not an error.
            return;
        }
        let inner = &mut *inner;
        let admitted = match message {
            InputMessage::Key { code, pressed } => {
                let fits = key_allowed(code)
                    && if pressed {
                        inner.keys.contains(&code) || inner.keys.len() < MAX_HELD_KEYS
                    } else {
                        inner.keys.contains(&code)
                    };
                if fits {
                    if pressed {
                        inner.keys.insert(code);
                    } else {
                        inner.keys.remove(&code);
                    }
                }
                fits
            }
            InputMessage::Button { code, pressed } => {
                let fits = button_allowed(code) && (pressed || inner.buttons.contains(&code));
                if fits {
                    if pressed {
                        inner.buttons.insert(code);
                    } else {
                        inner.buttons.remove(&code);
                    }
                }
                fits
            }
            InputMessage::Motion { .. } => true,
            InputMessage::Scroll { dx, dy } => {
                dx.unsigned_abs() <= MAX_SCROLL.unsigned_abs()
                    && dy.unsigned_abs() <= MAX_SCROLL.unsigned_abs()
            }
        };
        if !admitted {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let Some(sink) = inner.sink.as_mut() else {
            return;
        };
        match message {
            InputMessage::Key { code, pressed } => sink.key(code, pressed),
            InputMessage::Button { code, pressed } => sink.button(code, pressed),
            InputMessage::Motion { x, y } => sink.motion(x, y),
            InputMessage::Scroll { dx, dy } => sink.scroll(dx, dy),
        }
    }

    // The helper's side.

    /// The helper asks. False if it has asked and not been answered, or
    /// control is on.
    pub(crate) fn ask(&self) -> bool {
        let mut inner = self.lock();
        if inner.state != State::Off {
            return false;
        }
        self.change(&mut inner, State::Waiting);
        self.notices.send(CONTROL_REQUEST).is_ok()
    }

    /// The helper stops control. False if it is not on.
    pub(crate) fn stop(&self) -> bool {
        self.is_on() && self.notices.send(CONTROL_STOP).is_ok()
    }

    /// The host's `control-granted`. False, a protocol error, if none was
    /// asked for.
    pub(crate) fn granted(&self) -> bool {
        let mut inner = self.lock();
        if inner.state != State::Waiting {
            return false;
        }
        self.change(&mut inner, State::On);
        true
    }

    /// The host's `control-refused`. False if none was asked for.
    pub(crate) fn refused(&self) -> bool {
        let mut inner = self.lock();
        if inner.state != State::Waiting {
            return false;
        }
        self.change(&mut inner, State::Off);
        true
    }

    /// The host's `control-ended`. False if control was not on.
    pub(crate) fn ended(&self) -> bool {
        let mut inner = self.lock();
        self.end_locked(&mut inner)
    }
}

/// The messages of the rate bound, and the overrun that ends control.
struct Limiter {
    recent: VecDeque<Instant>,
    /// When the current overrun began, and when it last dropped a message.
    overrun: Option<(Instant, Instant)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Admit {
    Yes,
    Dropped,
    /// The overrun has lasted [`OVERRUN_LIMIT`].
    Over,
}

impl Limiter {
    fn new() -> Self {
        Self {
            recent: VecDeque::with_capacity(MAX_INPUT_PER_SECOND),
            overrun: None,
        }
    }

    fn admit(&mut self, now: Instant) -> Admit {
        if let Some((_, last)) = self.overrun {
            if now - last >= INPUT_WINDOW {
                self.overrun = None;
            }
        }
        while self
            .recent
            .front()
            .is_some_and(|first| now - *first >= INPUT_WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.len() < MAX_INPUT_PER_SECOND {
            self.recent.push_back(now);
            return Admit::Yes;
        }
        let (began, _) = *self.overrun.get_or_insert((now, now));
        self.overrun = Some((began, now));
        if now - began >= OVERRUN_LIMIT {
            Admit::Over
        } else {
            Admit::Dropped
        }
    }
}

/// How the reading of one input stream ended.
enum Read {
    /// The session ends.
    Session(SessionEnd),
    /// Control ended, or the stream did.
    Done,
}

/// Accepts the host's one input stream of each grant and reads it, until the
/// session ends. It returns only for a protocol error: a stream or a message
/// the host does not accept. The helper has none to accept.
pub(crate) async fn host(
    connection: &Connection,
    control: &Control,
    report: &mpsc::UnboundedSender<SessionEvent>,
) -> SessionEnd {
    loop {
        let Ok(mut recv) = connection.accept_uni().await else {
            // The connection closed: another branch says why.
            return std::future::pending().await;
        };
        let Some(mut epoch) = control.accept_stream() else {
            return SessionEnd::Here(Cause::Protocol);
        };
        match read(connection, control, report, &mut recv, &mut epoch).await {
            Read::Session(end) => return end,
            Read::Done => {}
        }
    }
}

async fn read(
    connection: &Connection,
    control: &Control,
    report: &mpsc::UnboundedSender<SessionEvent>,
    recv: &mut RecvStream,
    epoch: &mut watch::Receiver<u64>,
) -> Read {
    let mut limiter = Limiter::new();
    let stopped = async {
        let _ = epoch.changed().await;
    };
    tokio::pin!(stopped);
    loop {
        let message = tokio::select! {
            biased;
            () = &mut stopped => {
                let _ = recv.stop(VarInt::from_u32(STOPPED));
                return Read::Done;
            }
            // A second stream beside this one is not allowed.
            _ = connection.accept_uni() => return Read::Session(SessionEnd::Here(Cause::Protocol)),
            message = message(recv) => message,
        };
        let message = match message {
            Ok(Some(message)) => message,
            // The stream finished or broke: nothing more to hold.
            Ok(None) => {
                control.release_held();
                return Read::Done;
            }
            Err(end) => return Read::Session(end),
        };
        match limiter.admit(Instant::now()) {
            Admit::Yes => control.apply(message),
            Admit::Dropped => {
                control.dropped.fetch_add(1, Ordering::Relaxed);
            }
            Admit::Over => {
                control.overran(report);
                let _ = recv.stop(VarInt::from_u32(STOPPED));
                return Read::Done;
            }
        }
    }
}

/// One message. `Ok(None)` if the stream ended before it. An over-long or
/// malformed one is refused from its length or its fields.
async fn message(recv: &mut RecvStream) -> Result<Option<InputMessage>, SessionEnd> {
    let mut length = [0; 2];
    if recv.read_exact(&mut length).await.is_err() {
        return Ok(None);
    }
    let length = usize::from(u16::from_be_bytes(length));
    if length > MAX_INPUT_LEN {
        return Err(SessionEnd::Here(Cause::Protocol));
    }
    let mut bytes = [0; MAX_INPUT_LEN];
    if recv.read_exact(&mut bytes[..length]).await.is_err() {
        return Ok(None);
    }
    InputMessage::decode(&bytes[..length])
        .map(Some)
        .ok_or(SessionEnd::Here(Cause::Protocol))
}

impl Control {
    /// Lets go of what is held while control stays on, as when the stream ends.
    fn release_held(&self) {
        Self::release(&mut self.lock());
    }
}

/// The helper's end of the input stream.
#[derive(Debug)]
pub struct InputSender {
    send: SendStream,
}

impl InputSender {
    pub(crate) fn new(send: SendStream) -> Self {
        Self { send }
    }

    /// Sends one message. It fails once the host has ended control, or the
    /// session is over.
    pub async fn send(&mut self, message: InputMessage) -> Result<(), RunError> {
        let bytes = message.encode();
        let frame = [&(bytes.len() as u16).to_be_bytes()[..], &bytes].concat();
        self.send
            .write_all(&frame)
            .await
            .map_err(RunError::connection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limiter_prunes_the_one_second_window_and_resets_overrun() {
        let start = Instant::now();
        let mut limiter = Limiter::new();

        // 200 admitted at t = 0; the 201st is dropped.
        for _ in 0..MAX_INPUT_PER_SECOND {
            assert_eq!(limiter.admit(start), Admit::Yes);
        }
        assert_eq!(limiter.admit(start), Admit::Dropped);

        // At t = 1s (INPUT_WINDOW), the window has emptied and 200 more are admitted.
        let at_window = start + INPUT_WINDOW;
        for _ in 0..MAX_INPUT_PER_SECOND {
            assert_eq!(limiter.admit(at_window), Admit::Yes);
        }
        assert_eq!(limiter.admit(at_window), Admit::Dropped);

        // A burst of drops, a pause over 1 s, and another burst more than 2 s
        // after the first drop returns Dropped and not Over.
        let after_pause = at_window + OVERRUN_LIMIT + Duration::from_millis(100);
        for _ in 0..MAX_INPUT_PER_SECOND {
            assert_eq!(limiter.admit(after_pause), Admit::Yes);
        }
        assert_eq!(limiter.admit(after_pause), Admit::Dropped);

        // Continuous drops for 2 s (starting cleanly after another pause) return Over.
        let mut limiter = Limiter::new();
        let base = Instant::now();
        let mut first_drop = None;
        let mut saw_over = false;
        // 25 messages every 50 ms = 500 messages/s.
        for step in 0..60u32 {
            let now = base + Duration::from_millis(50) * step;
            for _ in 0..25 {
                match limiter.admit(now) {
                    Admit::Yes => {}
                    Admit::Dropped => {
                        first_drop.get_or_insert(now);
                    }
                    Admit::Over => {
                        let began = first_drop.expect("drops before Over");
                        assert!(now - began >= OVERRUN_LIMIT);
                        saw_over = true;
                        break;
                    }
                }
            }
            if saw_over {
                break;
            }
        }
        assert!(saw_over, "continuous drops for 2 s should return Over");
    }
}
