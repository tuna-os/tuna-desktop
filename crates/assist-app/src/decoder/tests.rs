use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::*;

const WAIT: Duration = Duration::from_secs(30);

/// `count` frames that `vp8enc` makes of a test picture: a keyframe first.
fn encoded(pattern: &str, width: u32, height: u32, count: u32) -> Vec<Vec<u8>> {
    gst::init().unwrap();
    let pipeline = gst::parse::launch(&format!(
        "videotestsrc num-buffers={count} pattern={pattern} ! \
         video/x-raw,format=I420,width={width},height={height},framerate=30/1 ! \
         vp8enc deadline=1 lag-in-frames=0 cpu-used=8 ! appsink name=out sync=false"
    ))
    .unwrap()
    .downcast::<gst::Pipeline>()
    .unwrap();
    let out: gst_app::AppSink = pipeline.by_name("out").unwrap().downcast().unwrap();
    pipeline.set_state(gst::State::Playing).unwrap();
    let frames: Vec<_> = (0..count)
        .map(|_| {
            let sample = out
                .try_pull_sample(gst::ClockTime::from_seconds(20))
                .expect("an encoded frame");
            let map = sample.buffer().unwrap().map_readable().unwrap();
            map.to_vec()
        })
        .collect();
    pipeline.set_state(gst::State::Null).unwrap();
    frames
}

/// A frame as it is on the pipe.
fn wire(frame: &[u8]) -> Vec<u8> {
    let mut bytes = (frame.len() as u32).to_be_bytes().to_vec();
    bytes.extend_from_slice(frame);
    bytes
}

/// A pipe that the test writes to; dropping the sender is its end.
struct Pipe {
    chunks: mpsc::Receiver<Vec<u8>>,
    left: io::Cursor<Vec<u8>>,
}

impl Read for Pipe {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let read = self.left.read(buffer)?;
            if read > 0 {
                return Ok(read);
            }
            match self.chunks.recv() {
                Ok(chunk) => self.left = io::Cursor::new(chunk),
                Err(_) => return Ok(0),
            }
        }
    }
}

fn pipe() -> (mpsc::Sender<Vec<u8>>, Pipe) {
    let (sender, chunks) = mpsc::channel();
    let left = io::Cursor::new(Vec::new());
    (sender, Pipe { chunks, left })
}

fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "no {what}");
        sleep(Duration::from_millis(5));
    }
}

fn picture(decoder: &Decoder) -> Picture {
    let pictures = decoder.pictures();
    until("picture", || pictures.try_recv().ok())
}

fn outcome(decoder: &Decoder) -> Result<(), DecodeError> {
    until("outcome", || decoder.outcome())
}

fn is_null(decoder: &Decoder) {
    until("Null pipeline", || {
        (decoder.pipeline.state(gst::ClockTime::ZERO).1 == gst::State::Null).then_some(())
    });
}

/// Feeds `bytes`, keeps the pipe open and returns why the decoder stopped. No
/// picture may come of them.
fn refused(bytes: Vec<u8>) -> DecodeError {
    gst::init().unwrap();
    let (sender, frames) = pipe();
    let decoder = Decoder::start(frames).unwrap();
    sender.send(bytes).unwrap();
    let error = outcome(&decoder).unwrap_err();
    is_null(&decoder);
    let pictures = decoder.pictures();
    assert!(pictures.is_closed());
    assert!(pictures.try_recv().is_err(), "a picture was decoded");
    error
}

/// The yellow, green, red and blue bars of the SMPTE picture.
fn assert_bars(picture: &Picture, width: u32, height: u32) {
    assert_eq!((picture.width, picture.height), (width, height));
    assert_eq!(picture.stride, width as usize * 4);
    assert_eq!(picture.data.len(), picture.stride * height as usize);
    let lit = [
        [true, true, false],
        [false, true, false],
        [true, false, false],
        [false, false, true],
    ];
    // The middle of bars 2, 4, 6 and 7 of seven.
    for (bar, lit) in [1, 3, 5, 6].into_iter().zip(lit) {
        let x = (2 * bar + 1) * width as usize / 14;
        let y = height as usize / 4;
        let pixel = &picture.data[y * picture.stride + x * 4..][..4];
        for (channel, lit) in pixel.iter().zip(lit) {
            assert_eq!(*channel > 100, lit, "bar {bar}: {pixel:?}");
        }
        assert_eq!(pixel[3], 255);
    }
}

#[test]
fn good_frames_decode_to_the_picture_through_a_size_change() {
    let (sender, frames) = pipe();
    gst::init().unwrap();
    let decoder = Decoder::start(frames).unwrap();
    for (width, height) in [(320, 240), (643, 363), (320, 240)] {
        for frame in encoded("smpte", width, height, 3) {
            sender.send(wire(&frame)).unwrap();
            assert_bars(&picture(&decoder), width, height);
        }
    }
    assert_eq!(decoder.outcome(), None);
}

#[test]
fn the_largest_width_and_height_are_decoded() {
    let (sender, frames) = pipe();
    gst::init().unwrap();
    let decoder = Decoder::start(frames).unwrap();
    for (width, height) in [(MAX_WIDTH, 64), (64, MAX_HEIGHT)] {
        sender
            .send(wire(&encoded("black", width, height, 1)[0]))
            .unwrap();
        let picture = picture(&decoder);
        assert_eq!((picture.width, picture.height), (width, height));
    }
}

#[test]
fn a_length_of_zero_or_over_the_limit_is_refused_from_the_length_alone() {
    for length in [0, MAX_FRAME_LEN as u32 + 1, u32::MAX] {
        // No frame follows, so only the length can be what is refused.
        let error = refused(length.to_be_bytes().to_vec());
        assert_eq!(error, DecodeError::Length(length));
    }
}

#[test]
fn an_oversize_first_or_later_keyframe_is_refused() {
    for (width, height) in [(MAX_WIDTH + 2, 64), (64, MAX_HEIGHT + 2)] {
        let large = wire(&encoded("black", width, height, 1)[0]);
        let size = DecodeError::Size { width, height };
        assert_eq!(refused(large.clone()), size);

        let (sender, frames) = pipe();
        let decoder = Decoder::start(frames).unwrap();
        sender
            .send(wire(&encoded("smpte", 320, 240, 1)[0]))
            .unwrap();
        assert_bars(&picture(&decoder), 320, 240);
        sender.send(large).unwrap();
        assert_eq!(outcome(&decoder), Err(size));
        is_null(&decoder);
        assert!(decoder.pictures().try_recv().is_err());
    }
}

#[test]
fn a_keyframe_of_zero_width_or_height_is_refused() {
    let good = encoded("black", 320, 240, 1).remove(0);
    for (at, width, height) in [(6, 0, 240), (8, 320, 0)] {
        let mut frame = good.clone();
        frame[at] = 0;
        // The top two bits are the scale, not the size.
        frame[at + 1] = 0xc0;
        assert_eq!(refused(wire(&frame)), DecodeError::Size { width, height });
    }
}

#[test]
fn a_truncated_header_or_garbage_is_refused() {
    let good = encoded("smpte", 320, 240, 1).remove(0);
    // Inside the tag, the start code, the size, and the first partition.
    for length in [1, 2, 3, 6, 9, 11] {
        assert_eq!(refused(wire(&good[..length])), DecodeError::Header);
    }
    let mut no_start_code = good.clone();
    no_start_code[3] ^= 0xff;
    assert_eq!(refused(wire(&no_start_code)), DecodeError::Header);
    let mut unknown_version = good.clone();
    unknown_version[0] |= 0x0e;
    assert_eq!(refused(wire(&unknown_version)), DecodeError::Header);
    // A keyframe tag with no start code after it.
    assert_eq!(refused(wire(&[0x10; 64])), DecodeError::Header);
}

#[test]
fn an_interframe_first_is_refused() {
    let interframe = encoded("smpte", 320, 240, 2).remove(1);
    assert_eq!(refused(wire(&interframe)), DecodeError::NoKeyframe);
}

#[test]
fn a_pipeline_error_ends_the_decoder_for_good() {
    gst::init().unwrap();
    let (sender, frames) = pipe();
    let decoder = Decoder::start(frames).unwrap();
    let element = decoder.pipeline.by_name("dec").unwrap();
    gst::element_error!(element, gst::StreamError::Decode, ("a test"));
    assert!(matches!(outcome(&decoder), Err(DecodeError::Pipeline(_))));
    is_null(&decoder);
    let _ = sender.send(wire(&encoded("smpte", 320, 240, 1)[0]));
    sleep(Duration::from_millis(200));
    assert!(decoder.pictures().try_recv().is_err());
    is_null(&decoder);
}

#[test]
fn the_end_of_the_pipe_is_a_normal_end_also_inside_a_frame() {
    let frame = wire(&encoded("smpte", 320, 240, 1)[0]);
    // Nothing, a cut length, a cut frame.
    for cut in [0, 2, frame.len() - 1] {
        let decoder = Decoder::start(io::Cursor::new(frame[..cut].to_vec())).unwrap();
        assert_eq!(outcome(&decoder), Ok(()), "cut at {cut}");
        is_null(&decoder);
        assert!(decoder.pictures().try_recv().is_err());
    }
    // What was whole is still decoded.
    let bytes = [&frame[..], &frame[..7]].concat();
    let decoder = Decoder::start(io::Cursor::new(bytes)).unwrap();
    assert_eq!(outcome(&decoder), Ok(()));
    is_null(&decoder);
    assert_bars(&picture(&decoder), 320, 240);
    assert!(decoder.pictures().is_closed());
}

#[test]
fn a_consumer_that_does_not_read_holds_one_picture_the_newest() {
    let mut bytes = Vec::new();
    for width in [320, 336, 352, 368] {
        for frame in encoded("smpte", width, 240, 5) {
            bytes.extend(wire(&frame));
        }
    }
    let decoder = Decoder::start(io::Cursor::new(bytes)).unwrap();
    assert_eq!(outcome(&decoder), Ok(()));
    let pictures = decoder.pictures();
    assert_eq!(pictures.capacity(), Some(1));
    assert_eq!(pictures.len(), 1);
    assert_bars(&pictures.try_recv().unwrap(), 368, 240);
    assert!(pictures.try_recv().is_err());
}

/// Gives one keyframe again and again once `open`, and counts them.
struct Endless {
    open: mpsc::Receiver<()>,
    frame: Vec<u8>,
    at: usize,
    given: Arc<AtomicUsize>,
}

impl Read for Endless {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let _ = self.open.recv();
        if self.at == 0 {
            self.given.fetch_add(1, Ordering::SeqCst);
        }
        let read = (&self.frame[self.at..]).read(buffer)?;
        self.at = (self.at + read) % self.frame.len();
        Ok(read)
    }
}

#[test]
fn a_fast_sender_is_held_up_while_a_frame_is_being_decoded() {
    let frame = wire(&encoded("smpte", 320, 240, 1)[0]);
    let (open, gate) = mpsc::channel();
    let given = Arc::new(AtomicUsize::new(0));
    let decoder = Decoder::start(Endless {
        open: gate,
        frame,
        at: 0,
        given: given.clone(),
    })
    .unwrap();
    // A decoder that does not finish its first frame.
    let (release, held) = mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let dec = decoder.pipeline.by_name("dec").unwrap();
    dec.static_pad("sink")
        .unwrap()
        .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            let _ = held.lock().unwrap().recv();
            gst::PadProbeReturn::Ok
        });
    drop(open);
    sleep(Duration::from_secs(1));
    // One being decoded, one waiting, one read and not yet taken.
    let read = given.load(Ordering::SeqCst);
    assert!((1..=3).contains(&read), "{read} frames were read");
    drop(release);
    until("more frames read", || {
        (given.load(Ordering::SeqCst) > read + 5).then_some(())
    });
}

#[test]
fn dropping_the_decoder_sets_the_pipeline_to_null() {
    gst::init().unwrap();
    let (sender, frames) = pipe();
    let decoder = Decoder::start(frames).unwrap();
    let frame = wire(&encoded("smpte", 320, 240, 1)[0]);
    sender.send(frame.clone()).unwrap();
    picture(&decoder);
    let pipeline = decoder.pipeline.clone();
    let pictures = decoder.pictures();
    assert_eq!(pipeline.state(gst::ClockTime::ZERO).1, gst::State::Playing);
    drop(decoder);
    assert_eq!(pipeline.state(gst::ClockTime::ZERO).1, gst::State::Null);
    assert!(pictures.is_closed());
    // The reader gives up the pipe at its next frame.
    let _ = sender.send(frame.clone());
    until("closed pipe", || {
        sender.send(frame.clone()).is_err().then_some(())
    });
}

#[test]
fn a_frame_that_vp8dec_cannot_decode_ends_the_decoder() {
    let good = encoded("smpte", 320, 240, 1).remove(0);
    // Valid headers with a first partition of nothing, of one byte, and with
    // noise for a body.
    let mut empty = good[..10].to_vec();
    empty[..3].copy_from_slice(&[0x10, 0, 0]);
    let mut one = good[..11].to_vec();
    one[..3].copy_from_slice(&[0x30, 0, 0]);
    let mut noise = good.clone();
    noise[10..].fill(0xff);
    for bad in [empty, one, noise] {
        let error = refused(wire(&bad));
        assert!(matches!(error, DecodeError::Pipeline(_)), "{error:?}");
    }
}
