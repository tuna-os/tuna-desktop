//! The frame stream of a session (ADR 0028, step 4a): the one unidirectional
//! stream, from the host to the helper. Each frame is a four-byte big-endian
//! length, then that many bytes of one encoded frame.
//!
//! Nothing in this module captures or encodes: a frame is whatever bytes the host's
//! user, such as an [`Encoder`](crate::Encoder), gives a [`FrameSender`].

use std::future::pending;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use tokio::sync::{mpsc, watch};

use crate::session::{Cause, SessionEnd};

/// The longest frame.
pub const MAX_FRAME_LEN: usize = 4 * 1024 * 1024;

/// The most a host leaves unacknowledged on its connection, so that a slow
/// link holds up its frame source and does not fill QUIC's buffer with frames.
pub(crate) const SEND_WINDOW: u64 = 64 * 1024;

/// Where the host's frames go. At most one frame waits behind the one being
/// sent.
#[derive(Debug, Clone)]
pub struct FrameSender {
    pub(crate) queue: mpsc::Sender<Vec<u8>>,
    pub(crate) stopped: watch::Receiver<bool>,
    pub(crate) connection: Connection,
}

impl FrameSender {
    /// The place of the next frame, or `None` while one already waits or once
    /// the session is over. Take it before encoding: with none, drop the raw
    /// frame.
    pub fn reserve(&self) -> Option<FrameSlot<'_>> {
        if over(&self.stopped, &self.connection) {
            return None;
        }
        self.queue.try_reserve().ok().map(FrameSlot)
    }

    /// [`reserve`](Self::reserve), as a place that can be kept while the
    /// encoder works on its frame.
    pub(crate) fn reserve_owned(&self) -> Option<OwnedFrameSlot> {
        if over(&self.stopped, &self.connection) {
            return None;
        }
        self.queue
            .clone()
            .try_reserve_owned()
            .ok()
            .map(OwnedFrameSlot)
    }

    /// Returns once the session is over.
    pub(crate) async fn ended(&self) {
        let mut stopped = self.stopped.clone();
        tokio::select! {
            _ = stopped.wait_for(|stop| *stop) => {}
            _ = self.connection.closed() => {}
        }
    }
}

/// The one waiting place, borrowing nothing.
#[derive(Debug)]
pub(crate) struct OwnedFrameSlot(mpsc::OwnedPermit<Vec<u8>>);

impl OwnedFrameSlot {
    /// Queues `frame`, which the caller has held to [`MAX_FRAME_LEN`].
    pub(crate) fn send(self, frame: Vec<u8>) {
        self.0.send(frame);
    }
}

/// The one waiting place.
#[derive(Debug)]
pub struct FrameSlot<'a>(mpsc::Permit<'a, Vec<u8>>);

impl FrameSlot<'_> {
    /// Queues `frame`. False, and nothing is queued, if it is over
    /// [`MAX_FRAME_LEN`].
    pub fn send(self, frame: Vec<u8>) -> bool {
        let fits = frame.len() <= MAX_FRAME_LEN;
        if fits {
            self.0.send(frame);
        }
        fits
    }
}

/// The helper's end of the frames. Not reading holds up the host.
#[derive(Debug)]
pub struct FrameReceiver {
    pub(crate) queue: mpsc::Receiver<Vec<u8>>,
    pub(crate) stopped: watch::Receiver<bool>,
    pub(crate) connection: Connection,
}

impl FrameReceiver {
    /// The next frame, or `None` once the session is over. A frame that
    /// arrived before the end and was not yet taken is not given out after it.
    pub async fn next(&mut self) -> Option<Vec<u8>> {
        let frame = tokio::select! {
            biased;
            // Also if the `Session` is gone.
            _ = self.stopped.wait_for(|stop| *stop) => None,
            _ = self.connection.closed() => None,
            frame = self.queue.recv() => frame,
        };
        frame.filter(|_| !over(&self.stopped, &self.connection))
    }
}

/// Whether this side has stopped the session or its connection is closed.
fn over(stopped: &watch::Receiver<bool>, connection: &Connection) -> bool {
    *stopped.borrow() || stopped.has_changed().is_err() || connection.close_reason().is_some()
}

/// A side's end of the frame stream, run by its session.
pub(crate) enum Frames {
    /// The host's. The stream is opened for the first frame.
    Out {
        queued: mpsc::Receiver<Vec<u8>>,
        stream: Option<SendStream>,
    },
    /// The helper's.
    In(mpsc::Sender<Vec<u8>>),
}

impl Frames {
    /// Sends or receives frames until the session ends. It returns only for a
    /// frame that ends it: a broken stream is left to the connection and the
    /// control messages to explain.
    pub(crate) async fn run(&mut self, connection: &Connection) -> SessionEnd {
        match self {
            Self::Out { queued, stream } => write(connection, queued, stream).await,
            Self::In(frames) => {
                if let Ok(mut recv) = connection.accept_uni().await {
                    if let Some(end) = read(&mut recv, frames).await {
                        return end;
                    }
                }
            }
        }
        pending().await
    }

    /// Discards what has not been sent. Dropping the stream would finish it,
    /// which drains it.
    pub(crate) fn reset(&mut self, code: u32) {
        if let Self::Out {
            stream: Some(stream),
            ..
        } = self
        {
            let _ = stream.reset(code.into());
        }
    }
}

async fn write(
    connection: &Connection,
    queued: &mut mpsc::Receiver<Vec<u8>>,
    stream: &mut Option<SendStream>,
) {
    while let Some(frame) = queued.recv().await {
        if stream.is_none() {
            // Waits until the helper allows the stream.
            let Ok(opened) = connection.open_uni().await else {
                return;
            };
            *stream = Some(opened);
        }
        let Some(send) = stream else { return };
        // `FrameSlot::send` admits no frame whose length does not fit.
        let length = (frame.len() as u32).to_be_bytes();
        if send.write_all(&length).await.is_err() || send.write_all(&frame).await.is_err() {
            return;
        }
    }
}

/// Reads frames until the stream breaks, or one is over-long: that one is
/// refused from its length alone, before anything is allocated for it.
async fn read(recv: &mut RecvStream, frames: &mpsc::Sender<Vec<u8>>) -> Option<SessionEnd> {
    loop {
        let mut length = [0; 4];
        recv.read_exact(&mut length).await.ok()?;
        let length = usize::try_from(u32::from_be_bytes(length)).unwrap_or(usize::MAX);
        if length > MAX_FRAME_LEN {
            return Some(SessionEnd::Here(Cause::Protocol));
        }
        let mut frame = vec![0; length];
        recv.read_exact(&mut frame).await.ok()?;
        frames.send(frame).await.ok()?;
    }
}
