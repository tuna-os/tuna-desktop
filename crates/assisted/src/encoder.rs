//! The VP8 encoder of a session's host (ADR 0028, step 4b-i): a video source,
//! `videoconvert`, `vp8enc` and an app sink that feeds the [`FrameSender`], in
//! process.
//!
//! Nothing here captures the screen: the source is the caller's. The service's
//! is the portal's PipeWire stream (step 4b-ii).
//!
//! The frame's place ([`FrameSender::reserve`]) is taken before a raw frame
//! reaches the encoder, and with none the raw frame is dropped, so a slow link
//! queues nothing. No queue element sits in the pipeline, so one streaming
//! thread carries each frame from the source to the app sink.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gstreamer as gst;
use gstreamer_app as gst_app;

use gst::prelude::*;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{timeout_at, Instant};

use crate::frames::{FrameSender, OwnedFrameSlot, MAX_FRAME_LEN};

/// The widest picture that is encoded.
pub const MAX_SOURCE_WIDTH: i32 = 7680;
/// The tallest.
pub const MAX_SOURCE_HEIGHT: i32 = 4320;

/// How long a source is given to say what it produces.
const START_LIMIT: Duration = Duration::from_secs(10);

/// Why there is no encoder, or why it stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// GStreamer or one of its elements is missing.
    Unavailable(String),
    /// The source is over [`MAX_SOURCE_WIDTH`] by [`MAX_SOURCE_HEIGHT`].
    TooLarge { width: i32, height: i32 },
    /// The source or the pipeline failed, or the source ended.
    Pipeline(String),
    /// The session ended before the encoder had started.
    SessionOver,
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(what) => write!(f, "no video encoder: {what}"),
            Self::TooLarge { width, height } => write!(f, "a {width}x{height} source is too large"),
            Self::Pipeline(what) => write!(f, "the video pipeline failed: {what}"),
            Self::SessionOver => f.write_str("the session is over"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// What the streaming threads tell the async side.
enum Report {
    /// The source's picture is of a size that is encoded.
    Negotiated,
    Failed(EncodeError),
}

/// A running encoder. Dropping it, or the end of its session, sets its
/// pipeline to Null.
#[derive(Debug)]
pub struct Encoder {
    pipeline: gst::Pipeline,
    watcher: Option<JoinHandle<()>>,
    done: watch::Receiver<Option<Result<(), EncodeError>>>,
}

impl Encoder {
    /// Encodes what `source`, an element with a `src` pad of raw video, gives
    /// and sends it through `frames`. It returns once the source's picture
    /// size is known and accepted.
    pub async fn start(source: gst::Element, frames: FrameSender) -> Result<Self, EncodeError> {
        Self::start_limited(source, frames, MAX_FRAME_LEN).await
    }

    /// [`start`](Self::start) with a lower limit on an encoded frame than
    /// [`MAX_FRAME_LEN`], for tests.
    async fn start_limited(
        source: gst::Element,
        frames: FrameSender,
        limit: usize,
    ) -> Result<Self, EncodeError> {
        gst::init().map_err(|error| EncodeError::Unavailable(error.to_string()))?;
        let convert = make(gst::ElementFactory::make("videoconvert"))?;
        // Realtime: no look-ahead, so each frame comes out as it goes in.
        let vp8 = make(
            gst::ElementFactory::make("vp8enc")
                .property("deadline", 1i64)
                .property("lag-in-frames", 0i32)
                .property("cpu-used", 8i32)
                .property("threads", 4i32)
                .property("target-bitrate", 4_000_000i32)
                .property_from_str("end-usage", "cbr"),
        )?;
        let sink = make(
            gst::ElementFactory::make("appsink")
                .property("sync", false)
                .property("async", false),
        )?
        .downcast::<gst_app::AppSink>()
        .map_err(|_| EncodeError::Unavailable("appsink is not an app sink".into()))?;

        let (report, mut reports) = mpsc::unbounded_channel();
        let slot = Arc::new(Mutex::new(None));
        gate(&convert, frames.clone(), slot.clone(), report.clone())?;
        deliver(&sink, &vp8, slot, limit);

        let (finished, done) = watch::channel(None);
        let mut encoder = Self {
            pipeline: gst::Pipeline::new(),
            watcher: None,
            done,
        };
        let elements = [&source, &convert, &vp8, sink.upcast_ref()];
        encoder.pipeline.add_many(elements).map_err(failed)?;
        gst::Element::link_many(elements).map_err(failed)?;
        let bus = encoder
            .pipeline
            .bus()
            .ok_or_else(|| EncodeError::Pipeline("no bus".into()))?;
        bus.set_sync_handler(move |_, message| {
            let why = match message.view() {
                gst::MessageView::Error(error) => error.error().to_string(),
                gst::MessageView::Eos(_) => "the source ended".into(),
                _ => return gst::BusSyncReply::Drop,
            };
            let _ = report.send(Report::Failed(EncodeError::Pipeline(why)));
            gst::BusSyncReply::Drop
        });
        if let Err(error) = encoder.pipeline.set_state(gst::State::Playing) {
            // The element's own account is better, if it gave one.
            while let Ok(report) = reports.try_recv() {
                if let Report::Failed(why) = report {
                    return Err(why);
                }
            }
            return Err(failed(error));
        }

        let deadline = Instant::now() + START_LIMIT;
        tokio::select! {
            () = frames.ended() => return Err(EncodeError::SessionOver),
            report = timeout_at(deadline, reports.recv()) => match report {
                Ok(Some(Report::Negotiated)) => {}
                Ok(Some(Report::Failed(why))) => return Err(why),
                Ok(None) | Err(_) => {
                    return Err(EncodeError::Pipeline("the source gave no picture".into()))
                }
            },
        }

        let pipeline = encoder.pipeline.clone();
        encoder.watcher = Some(tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                () = frames.ended() => Ok(()),
                why = failure(&mut reports) => Err(why),
            };
            let _ = pipeline.set_state(gst::State::Null);
            finished.send_replace(Some(result));
        }));
        Ok(encoder)
    }

    /// Returns once the pipeline is Null: `Ok` because the session ended, else
    /// why it failed.
    pub async fn ended(&mut self) -> Result<(), EncodeError> {
        match self.done.wait_for(Option::is_some).await {
            Ok(result) => result.clone().unwrap_or(Ok(())),
            Err(_) => Err(EncodeError::Pipeline("the encoder was lost".into())),
        }
    }

    /// Stops encoding, as dropping it does.
    pub fn stop(self) {}
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if let Some(watcher) = &self.watcher {
            watcher.abort();
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn make(element: gst::element_factory::ElementBuilder<'_>) -> Result<gst::Element, EncodeError> {
    element
        .build()
        .map_err(|error| EncodeError::Unavailable(error.to_string()))
}

fn failed(error: impl std::fmt::Display) -> EncodeError {
    EncodeError::Pipeline(error.to_string())
}

async fn failure(reports: &mut mpsc::UnboundedReceiver<Report>) -> EncodeError {
    while let Some(report) = reports.recv().await {
        if let Report::Failed(why) = report {
            return why;
        }
    }
    std::future::pending().await
}

/// The frame's place, from before its raw frame is encoded until it is sent.
type Slot = Arc<Mutex<Option<OwnedFrameSlot>>>;

/// Lets a raw frame into `convert` only when its size is accepted and there is
/// a place for it.
fn gate(
    convert: &gst::Element,
    frames: FrameSender,
    slot: Slot,
    report: mpsc::UnboundedSender<Report>,
) -> Result<(), EncodeError> {
    let pad = convert
        .static_pad("sink")
        .ok_or_else(|| EncodeError::Pipeline("videoconvert has no sink pad".into()))?;
    let refused = AtomicBool::new(false);
    let mask = gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM;
    pad.add_probe(mask, move |_, info| {
        match &info.data {
            Some(gst::PadProbeData::Event(event)) => {
                let gst::EventView::Caps(caps) = event.view() else {
                    return gst::PadProbeReturn::Ok;
                };
                let Some(picture) = caps.caps().structure(0) else {
                    return gst::PadProbeReturn::Ok;
                };
                let width = picture.get::<i32>("width").unwrap_or(i32::MAX);
                let height = picture.get::<i32>("height").unwrap_or(i32::MAX);
                let large = width > MAX_SOURCE_WIDTH || height > MAX_SOURCE_HEIGHT;
                refused.store(large, Ordering::Release);
                if large {
                    let why = EncodeError::TooLarge { width, height };
                    let _ = report.send(Report::Failed(why));
                    return gst::PadProbeReturn::Drop;
                }
                let _ = report.send(Report::Negotiated);
            }
            Some(gst::PadProbeData::Buffer(_)) => {
                if refused.load(Ordering::Acquire) {
                    return gst::PadProbeReturn::Drop;
                }
                let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
                // One still held is of a frame that gave nothing to send.
                if slot.is_none() {
                    *slot = frames.reserve_owned();
                }
                if slot.is_none() {
                    return gst::PadProbeReturn::Drop;
                }
            }
            _ => {}
        }
        gst::PadProbeReturn::Ok
    });
    Ok(())
}

/// Sends what `sink` gets. After a frame that cannot be sent, the frames that
/// build on it are not sent either: `vp8` is asked for a keyframe.
fn deliver(sink: &gst_app::AppSink, vp8: &gst::Element, slot: Slot, limit: usize) {
    let vp8 = vp8.downgrade();
    let broken = AtomicBool::new(false);
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                let data = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                let delta = buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
                let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
                if data.len() <= limit && !(delta && broken.load(Ordering::Acquire)) {
                    if let Some(place) = slot.take() {
                        broken.store(false, Ordering::Release);
                        place.send(data.to_vec());
                        return Ok(gst::FlowSuccess::Ok);
                    }
                }
                drop(slot);
                broken.store(true, Ordering::Release);
                if let Some(vp8) = vp8.upgrade() {
                    vp8.send_event(keyframe_request());
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
}

/// GStreamer's "force a key unit" event, as `gstreamer-video` would build it.
fn keyframe_request() -> gst::Event {
    let request = gst::Structure::builder("GstForceKeyUnit")
        .field("running-time", gst::ClockTime::NONE)
        .field("all-headers", true)
        .field("count", 0u32)
        .build();
    gst::event::CustomUpstream::new(request)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use iroh::endpoint::RecvStream;
    use tokio::time::{sleep, timeout};
    use tuna_assist::Role;

    use super::*;
    use crate::session::tests::{linked, Peer};
    use crate::session::{Session, Timing};

    const WAIT: Duration = Duration::from_secs(30);
    /// The test peer sends no `alive`, so silence must not end these sessions.
    const PATIENT: Timing = Timing {
        alive: Duration::from_millis(500),
        silence: Duration::from_secs(120),
        lifetime: Duration::from_secs(300),
    };

    async fn host(window: u32) -> (Session, Peer, FrameSender) {
        gst::init().unwrap();
        let (session, peer) = linked(Role::Host, PATIENT, window).await;
        let sender = session.frame_sender().unwrap();
        (session, peer, sender)
    }

    fn source(description: &str) -> gst::Element {
        gst::parse::bin_from_description(description, true)
            .unwrap()
            .upcast()
    }

    /// A live test picture of this size.
    fn picture(pattern: &str, width: i32, height: i32) -> gst::Element {
        source(&format!(
            "videotestsrc is-live=true pattern={pattern} ! \
             video/x-raw,format=I420,width={width},height={height},framerate=30/1 ! identity"
        ))
    }

    /// Counts the buffers that pass `element`'s pad.
    fn count(element: &gst::Element, pad: &str) -> Arc<AtomicUsize> {
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        element
            .static_pad(pad)
            .unwrap()
            .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                seen.fetch_add(1, Ordering::SeqCst);
                gst::PadProbeReturn::Ok
            });
        count
    }

    fn element(encoder: &Encoder, factory: &str) -> gst::Element {
        encoder
            .pipeline
            .children()
            .into_iter()
            .find(|child| child.factory().is_some_and(|f| f.name() == factory))
            .unwrap()
    }

    fn state(encoder: &Encoder) -> gst::State {
        encoder.pipeline.state(gst::ClockTime::ZERO).1
    }

    async fn frames_stream(peer: &Peer) -> RecvStream {
        timeout(WAIT, peer.connection.accept_uni())
            .await
            .unwrap()
            .unwrap()
    }

    /// The next frame as it is on the wire.
    async fn frame(stream: &mut RecvStream) -> Vec<u8> {
        let mut length = [0; 4];
        timeout(WAIT, stream.read_exact(&mut length))
            .await
            .unwrap()
            .unwrap();
        let mut frame = vec![0; u32::from_be_bytes(length) as usize];
        timeout(WAIT, stream.read_exact(&mut frame))
            .await
            .unwrap()
            .unwrap();
        frame
    }

    /// Whether a VP8 frame is a keyframe: the first bit of its tag.
    fn is_keyframe(frame: &[u8]) -> bool {
        frame[0] & 1 == 0
    }

    struct Decoder {
        pipeline: gst::Pipeline,
        input: gst_app::AppSrc,
        output: gst_app::AppSink,
    }

    impl Decoder {
        fn new() -> Self {
            let pipeline = gst::parse::launch(
                "appsrc name=in caps=video/x-vp8 format=time ! vp8dec ! videoconvert ! \
                 video/x-raw,format=RGB ! appsink name=out sync=false",
            )
            .unwrap()
            .downcast::<gst::Pipeline>()
            .unwrap();
            let input = pipeline.by_name("in").unwrap().downcast().unwrap();
            let output = pipeline.by_name("out").unwrap().downcast().unwrap();
            pipeline.set_state(gst::State::Playing).unwrap();
            Self {
                pipeline,
                input,
                output,
            }
        }

        /// The decoded picture's size, and the colour at each of `points`.
        fn decode(&self, frame: Vec<u8>, points: &[(usize, usize)]) -> (i32, i32, Vec<[u8; 3]>) {
            self.input
                .push_buffer(gst::Buffer::from_slice(frame))
                .unwrap();
            let sample = self
                .output
                .try_pull_sample(gst::ClockTime::from_seconds(10))
                .expect("a decoded picture");
            let size = sample.caps().unwrap().structure(0).unwrap();
            let width = size.get::<i32>("width").unwrap();
            let height = size.get::<i32>("height").unwrap();
            let data = sample.buffer().unwrap().map_readable().unwrap();
            let stride = data.len() / height as usize;
            let colours = points
                .iter()
                .map(|&(x, y)| {
                    let at = y * stride + x * 3;
                    [data[at], data[at + 1], data[at + 2]]
                })
                .collect();
            (width, height, colours)
        }
    }

    impl Drop for Decoder {
        fn drop(&mut self) {
            let _ = self.pipeline.set_state(gst::State::Null);
        }
    }

    /// The middle of the yellow, green, red and blue bars of the SMPTE picture
    /// at 320x240.
    const BARS: [(usize, usize); 4] = [(68, 60), (160, 60), (251, 60), (297, 60)];

    fn assert_bars(decoder: &Decoder, frame: Vec<u8>) {
        let (width, height, colours) = decoder.decode(frame, &BARS);
        assert_eq!((width, height), (320, 240));
        let lit = [
            [true, true, false],
            [false, true, false],
            [true, false, false],
            [false, false, true],
        ];
        for (colour, lit) in colours.iter().zip(lit) {
            for (channel, lit) in colour.iter().zip(lit) {
                assert_eq!(*channel > 100, lit, "{colours:?}");
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_encoded_frame_arrives_and_decodes_to_the_picture() {
        let (_session, peer, sender) = host(1 << 16).await;
        let _encoder = Encoder::start(picture("smpte", 320, 240), sender)
            .await
            .unwrap();
        let mut stream = frames_stream(&peer).await;
        let decoder = Decoder::new();
        for _ in 0..5 {
            assert_bars(&decoder, frame(&mut stream).await);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stalled_receiver_drops_raw_frames_and_the_stream_still_decodes() {
        // It takes 4 KiB and then no more until read.
        let (_session, peer, sender) = host(4096).await;
        // Bars over noise, so that the frames are large.
        let source = picture("smpte", 320, 240);
        let produced = count(&source, "src");
        let encoder = Encoder::start(source, sender).await.unwrap();
        let encoded = count(&element(&encoder, "vp8enc"), "sink");
        let mut stream = frames_stream(&peer).await;

        // The source runs on while nothing is read.
        sleep(Duration::from_secs(3)).await;
        let held = encoded.load(Ordering::SeqCst);
        let made = produced.load(Ordering::SeqCst);
        sleep(Duration::from_secs(1)).await;
        assert!(produced.load(Ordering::SeqCst) > made + 15);
        assert_eq!(encoded.load(Ordering::SeqCst), held, "frames were encoded");

        // Every frame that was encoded arrives, in order, and decodes.
        let decoder = Decoder::new();
        for _ in 0..held + 10 {
            assert_bars(&decoder, frame(&mut stream).await);
        }
        assert!(encoded.load(Ordering::SeqCst) > held);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_frame_over_the_limit_is_not_sent_and_a_keyframe_follows() {
        let (_session, peer, sender) = host(1 << 20).await;
        let input = gst_app::AppSrc::builder()
            .caps(
                &gst::Caps::builder("video/x-raw")
                    .field("format", "GRAY8")
                    .field("width", 320i32)
                    .field("height", 240i32)
                    .field("framerate", gst::Fraction::new(30, 1))
                    .build(),
            )
            .format(gst::Format::Time)
            .is_live(true)
            .build();
        let mut number = 0;
        let mut push = |noise: bool| {
            let mut seed = 1u32;
            let pixels: Vec<u8> = (0..320 * 240)
                .map(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    if noise {
                        (seed >> 16) as u8
                    } else {
                        128
                    }
                })
                .collect();
            let mut buffer = gst::Buffer::from_slice(pixels);
            let timed = buffer.get_mut().unwrap();
            timed.set_pts(gst::ClockTime::from_mseconds(number * 33));
            timed.set_duration(gst::ClockTime::from_mseconds(33));
            number += 1;
            input.push_buffer(buffer).unwrap();
        };
        // Negotiation needs a first buffer.
        push(false);
        let limit = 6000;
        let _encoder = Encoder::start_limited(input.clone().upcast(), sender, limit)
            .await
            .unwrap();
        let mut stream = frames_stream(&peer).await;
        let decoder = Decoder::new();
        let flat = |decoder: &Decoder, frame: Vec<u8>| {
            let (_, _, colours) = decoder.decode(frame, &[(160, 120)]);
            assert!(
                colours[0].iter().all(|c| c.abs_diff(130) < 20),
                "{colours:?}"
            );
        };
        let first = frame(&mut stream).await;
        assert!(is_keyframe(&first));
        flat(&decoder, first);
        push(false);
        let second = frame(&mut stream).await;
        assert!(!is_keyframe(&second));
        flat(&decoder, second);
        // Over the limit: nothing arrives for it.
        push(true);
        sleep(Duration::from_millis(300)).await;
        push(false);
        let next = frame(&mut stream).await;
        assert!(next.len() <= limit);
        assert!(is_keyframe(&next), "it would build on the frame not sent");
        flat(&decoder, next);
    }

    /// Waits for the pipeline to be Null and checks the source has stopped.
    async fn is_stopped(encoder: &mut Encoder, produced: &AtomicUsize) {
        assert_eq!(timeout(WAIT, encoder.ended()).await.unwrap(), Ok(()));
        assert_eq!(state(encoder), gst::State::Null);
        let made = produced.load(Ordering::SeqCst);
        sleep(Duration::from_millis(200)).await;
        assert_eq!(produced.load(Ordering::SeqCst), made);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_session_ending_sets_the_pipeline_to_null_and_no_frame_follows() {
        for ending in ["end", "drop", "peer"] {
            let (session, peer, sender) = host(1 << 16).await;
            let source = picture("smpte", 320, 240);
            let produced = count(&source, "src");
            let mut encoder = Encoder::start(source, sender).await.unwrap();
            let mut stream = frames_stream(&peer).await;
            frame(&mut stream).await;
            assert_eq!(state(&encoder), gst::State::Playing);
            let mut session = Some(session);
            match ending {
                "end" => session.as_ref().unwrap().end(),
                "drop" => session = None,
                _ => peer.connection.close(1u32.into(), b""),
            }
            is_stopped(&mut encoder, &produced).await;
            // What was on the way is cut off: the stream gives nothing more.
            let drained = timeout(WAIT, async {
                let mut buffer = [0; 4096];
                while let Ok(Some(_)) = stream.read(&mut buffer).await {}
            });
            drained
                .await
                .unwrap_or_else(|_| panic!("{ending}: frames go on"));
            drop(session);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stopping_or_dropping_the_encoder_sets_the_pipeline_to_null() {
        for stop in [true, false] {
            let (_session, _peer, sender) = host(1 << 16).await;
            let encoder = Encoder::start(picture("smpte", 64, 64), sender)
                .await
                .unwrap();
            let pipeline = encoder.pipeline.clone();
            if stop {
                encoder.stop();
            } else {
                drop(encoder);
            }
            assert_eq!(pipeline.state(gst::ClockTime::ZERO).1, gst::State::Null);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_source_over_7680_by_4320_is_refused() {
        for (width, height) in [(7682, 64), (64, 4322)] {
            let (_session, _peer, sender) = host(1 << 16).await;
            let error = Encoder::start(picture("black", width, height), sender)
                .await
                .unwrap_err();
            assert_eq!(error, EncodeError::TooLarge { width, height });
        }
        for (width, height) in [(7680, 64), (64, 4320)] {
            let (_session, _peer, sender) = host(1 << 16).await;
            let started = Encoder::start(picture("black", width, height), sender).await;
            assert!(started.is_ok(), "{width}x{height}: {started:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_missing_element_or_a_failing_pipeline_is_an_error() {
        gst::init().unwrap();
        let missing = make(gst::ElementFactory::make("tuna-no-such-element"));
        assert!(matches!(missing, Err(EncodeError::Unavailable(_))));

        let (_session, _peer, sender) = host(1 << 16).await;
        let unreadable = source("filesrc location=/nonexistent/tuna ! identity");
        let error = Encoder::start(unreadable, sender.clone()).await;
        assert!(matches!(error, Err(EncodeError::Pipeline(_))), "{error:?}");

        let breaks = source(
            "videotestsrc is-live=true ! video/x-raw,width=64,height=64 ! \
             identity error-after=5",
        );
        let mut encoder = Encoder::start(breaks, sender).await.unwrap();
        let error = timeout(WAIT, encoder.ended()).await.unwrap();
        assert!(matches!(error, Err(EncodeError::Pipeline(_))), "{error:?}");
        assert_eq!(state(&encoder), gst::State::Null);
    }
}
