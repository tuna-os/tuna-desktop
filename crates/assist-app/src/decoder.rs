//! The helper's VP8 decoder (ADR 0028, step 6b): the frames of the pipe that
//! `OpenFrames` gives, checked and decoded to RGBA pictures. Nothing calls it
//! yet: the viewer is step 6c.
//!
//! Every byte is the other side's and hostile. A thread reads one frame at a
//! time and checks its length and its VP8 frame header (RFC 6386, section 9.1)
//! before `vp8dec` sees it. At most one frame waits to be decoded and one
//! picture waits to be taken, so neither a fast sender nor a slow viewer grows
//! memory. Nothing is written to disk and no frame content is logged.

use std::io::{ErrorKind, Read};
use std::sync::{Arc, OnceLock};

use gstreamer as gst;
use gstreamer_app as gst_app;

use gst::prelude::*;

/// The longest frame. Mirrors `tuna_assisted::MAX_FRAME_LEN`: the app links
/// neither that crate nor iroh.
pub const MAX_FRAME_LEN: usize = 4 * 1024 * 1024;
/// The widest picture. Mirrors `tuna_assisted::MAX_SOURCE_WIDTH`.
pub const MAX_WIDTH: u32 = 7680;
/// The tallest. Mirrors `tuna_assisted::MAX_SOURCE_HEIGHT`.
pub const MAX_HEIGHT: u32 = 4320;

/// One decoded picture: rows from the top, four bytes a pixel in the order
/// red, green, blue, alpha (`gdk::MemoryFormat::R8g8b8a8`), `stride` bytes a
/// row, and `data` exactly `stride * height` bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Not the pixels: they are someone's screen.
        write!(f, "Picture({}x{})", self.width, self.height)
    }
}

/// Why there is no decoder, or why it stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// GStreamer or one of its elements is missing.
    Unavailable(String),
    /// A frame of no bytes, or of more than [`MAX_FRAME_LEN`].
    Length(u32),
    /// A frame whose header is cut short or is not VP8's.
    Header,
    /// A keyframe of no size, or over [`MAX_WIDTH`] by [`MAX_HEIGHT`].
    Size { width: u32, height: u32 },
    /// A frame that builds on others, before any keyframe.
    NoKeyframe,
    /// Reading the pipe failed.
    Read(ErrorKind),
    /// The pipeline failed.
    Pipeline(String),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(what) => write!(f, "no video decoder: {what}"),
            Self::Length(length) => write!(f, "a frame of {length} bytes is refused"),
            Self::Header => f.write_str("a frame has no VP8 header"),
            Self::Size { width, height } => write!(f, "a {width}x{height} picture is refused"),
            Self::NoKeyframe => f.write_str("the video does not start with a keyframe"),
            Self::Read(kind) => write!(f, "the video could not be read: {kind}"),
            Self::Pipeline(what) => write!(f, "the video pipeline failed: {what}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// How it ended, told once, and where the pictures go.
#[derive(Debug)]
struct Shared {
    /// Holds one picture: a newer one takes its place.
    pictures: async_channel::Sender<Picture>,
    outcome: OnceLock<Result<(), DecodeError>>,
}

impl Shared {
    /// Records the first way it ended and closes the pictures.
    fn finish(&self, result: Result<(), DecodeError>) {
        let _ = self.outcome.set(result);
        self.pictures.close();
    }
}

/// A running decoder. A refused frame or a pipeline error ends it for good,
/// and so does the end of the pipe; each sets its pipeline to Null, as
/// dropping it does.
#[derive(Debug)]
pub struct Decoder {
    pipeline: gst::Pipeline,
    pictures: async_channel::Receiver<Picture>,
    shared: Arc<Shared>,
}

impl Decoder {
    /// Decodes `frames`, each a four-byte big-endian length and then one VP8
    /// frame, on a thread of its own. It does not wait for a byte of them.
    ///
    /// A read cannot be interrupted: after the decoder is dropped or has
    /// refused a frame, the thread lets go of `frames` when the read under way
    /// returns. The service closes the pipe at every end of a session.
    pub fn start(frames: impl Read + Send + 'static) -> Result<Self, DecodeError> {
        gst::init().map_err(|error| DecodeError::Unavailable(error.to_string()))?;
        // One frame waits at most, and until then a push blocks.
        let source = gst_app::AppSrc::builder()
            .caps(&gst::Caps::builder("video/x-vp8").build())
            .format(gst::Format::Time)
            .max_bytes(1)
            .block(true)
            .build();
        // The first frame it cannot decode is an error.
        let vp8 = make(
            gst::ElementFactory::make("vp8dec")
                .name("dec")
                .property("max-errors", 0i32),
        )?;
        let convert = make(gst::ElementFactory::make("videoconvert"))?;
        let sink = gst_app::AppSink::builder()
            .caps(
                &gst::Caps::builder("video/x-raw")
                    .field("format", "RGBA")
                    .build(),
            )
            .sync(false)
            .async_(false)
            .build();

        let (sender, pictures) = async_channel::bounded(1);
        let shared = Arc::new(Shared {
            pictures: sender,
            outcome: OnceLock::new(),
        });
        deliver(&sink, shared.clone());

        let decoder = Self {
            pipeline: gst::Pipeline::new(),
            pictures,
            shared,
        };
        let elements = [source.upcast_ref(), &vp8, &convert, sink.upcast_ref()];
        decoder.pipeline.add_many(elements).map_err(failed)?;
        gst::Element::link_many(elements).map_err(failed)?;
        watch(&decoder.pipeline, decoder.shared.clone())?;
        decoder
            .pipeline
            .set_state(gst::State::Playing)
            .map_err(failed)?;

        let pipeline = decoder.pipeline.clone();
        let shared = decoder.shared.clone();
        std::thread::Builder::new()
            .name("assist-decode".into())
            .spawn(move || match feed(frames, &source) {
                // The pipeline says when the last picture is out.
                Ok(()) => {
                    let _ = source.end_of_stream();
                }
                Err(error) => {
                    shared.finish(Err(error));
                    let _ = pipeline.set_state(gst::State::Null);
                }
            })
            .map_err(failed)?;
        Ok(decoder)
    }

    /// The decoded pictures. Only the newest one waits to be taken. It closes
    /// when the decoder ends, and may then still hold the last picture.
    pub fn pictures(&self) -> async_channel::Receiver<Picture> {
        self.pictures.clone()
    }

    /// `None` while it runs, then `Ok` if the pipe ended, else why it stopped.
    pub fn outcome(&self) -> Option<Result<(), DecodeError>> {
        self.shared.outcome.get().cloned()
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.shared.finish(Ok(()));
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn make(element: gst::element_factory::ElementBuilder<'_>) -> Result<gst::Element, DecodeError> {
    element
        .build()
        .map_err(|error| DecodeError::Unavailable(error.to_string()))
}

fn failed(error: impl std::fmt::Display) -> DecodeError {
    DecodeError::Pipeline(error.to_string())
}

/// Checks each frame of `frames` and gives it to `source`, until the pipe
/// ends, also inside a frame, or the pipeline no longer takes one.
fn feed(mut frames: impl Read, source: &gst_app::AppSrc) -> Result<(), DecodeError> {
    let mut started = false;
    loop {
        let mut length = [0; 4];
        if !fill(&mut frames, &mut length)? {
            return Ok(());
        }
        let length = u32::from_be_bytes(length);
        if length == 0 || length as usize > MAX_FRAME_LEN {
            return Err(DecodeError::Length(length));
        }
        let mut frame = vec![0; length as usize];
        if !fill(&mut frames, &mut frame)? {
            return Ok(());
        }
        let keyframe = check(&frame)?;
        if !keyframe && !started {
            return Err(DecodeError::NoKeyframe);
        }
        started = true;
        source
            .push_buffer(gst::Buffer::from_mut_slice(frame))
            .map_err(failed)?;
    }
}

/// Fills `buffer`; `false` if the pipe ended first.
fn fill(frames: &mut impl Read, buffer: &mut [u8]) -> Result<bool, DecodeError> {
    match frames.read_exact(buffer) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(DecodeError::Read(error.kind())),
    }
}

/// Checks the header of a VP8 frame (RFC 6386, section 9.1) and says whether
/// it is a keyframe. Every keyframe states its size anew, so each is checked.
fn check(frame: &[u8]) -> Result<bool, DecodeError> {
    let [a, b, c, rest @ ..] = frame else {
        return Err(DecodeError::Header);
    };
    let tag = u32::from_le_bytes([*a, *b, *c, 0]);
    let keyframe = tag & 1 == 0;
    let version = (tag >> 1) & 7;
    let first_partition = (tag >> 5) as usize;
    let partitions = if keyframe {
        // The start code, then 14 bits each of width and height, each under
        // two bits of scale that do not change what is decoded.
        let [0x9d, 0x01, 0x2a, w0, w1, h0, h1, partitions @ ..] = rest else {
            return Err(DecodeError::Header);
        };
        let width = u32::from(u16::from_le_bytes([*w0, *w1]) & 0x3fff);
        let height = u32::from(u16::from_le_bytes([*h0, *h1]) & 0x3fff);
        if width == 0 || height == 0 || width > MAX_WIDTH || height > MAX_HEIGHT {
            return Err(DecodeError::Size { width, height });
        }
        partitions
    } else {
        rest
    };
    if version > 3 || first_partition > partitions.len() {
        return Err(DecodeError::Header);
    }
    Ok(keyframe)
}

/// Puts what `sink` gets in the one place for a picture. It never waits.
fn deliver(sink: &gst_app::AppSink, shared: Arc<Shared>) {
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let picture = picture(&sample).ok_or(gst::FlowError::Error)?;
                // It fails only once the decoder has ended.
                let _ = shared.pictures.force_send(picture);
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
}

/// The picture of `sample`, if its size is accepted and its bytes are exactly
/// that many rows of RGBA.
fn picture(sample: &gst::Sample) -> Option<Picture> {
    let caps = sample.caps()?.structure(0)?;
    let width = u32::try_from(caps.get::<i32>("width").ok()?).ok()?;
    let height = u32::try_from(caps.get::<i32>("height").ok()?).ok()?;
    if width == 0 || height == 0 || width > MAX_WIDTH || height > MAX_HEIGHT {
        return None;
    }
    let data = sample.buffer()?.map_readable().ok()?;
    let stride = width as usize * 4;
    (data.len() == stride * height as usize).then(|| Picture {
        width,
        height,
        stride,
        data: data.to_vec(),
    })
}

/// Ends the decoder on a pipeline error, and once the last picture is out.
fn watch(pipeline: &gst::Pipeline, shared: Arc<Shared>) -> Result<(), DecodeError> {
    let bus = pipeline
        .bus()
        .ok_or_else(|| DecodeError::Pipeline("no bus".into()))?;
    let pipeline = pipeline.downgrade();
    bus.set_sync_handler(move |_, message| {
        let result = match message.view() {
            gst::MessageView::Error(error) => Err(DecodeError::Pipeline(error.error().to_string())),
            gst::MessageView::Eos(_) => Ok(()),
            _ => return gst::BusSyncReply::Drop,
        };
        shared.finish(result);
        // This may be a streaming thread, which cannot stop its own pipeline.
        if let Some(pipeline) = pipeline.upgrade() {
            pipeline.call_async(|pipeline| {
                let _ = pipeline.set_state(gst::State::Null);
            });
        }
        gst::BusSyncReply::Drop
    });
    Ok(())
}

#[cfg(test)]
mod tests;
