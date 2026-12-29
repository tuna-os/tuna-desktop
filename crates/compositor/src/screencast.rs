//! PipeWire screen-cast streams (#61), adapted from niri's
//! `src/screencasting/pw_utils.rs` (GPL-3.0-or-later, like Tuna Desktop).
//!
//! Monitor and window streams over shared memory (PipeWire allocates
//! and maps the memfd buffers), full frames at most every
//! [`FRAME_INTERVAL`] while the scene changes and once a second while
//! it does not. SDR BT.709/gamma 2.2 BGRx is always the default.
//! An admitted HDR monitor additionally offers ten-bit BT.2020/PQ.
//! Window/area streams remain SDR, as in Mutter 51. dmabuf zero-copy is
//! not implemented here.
//!
//! Streams recorded with `cursor-mode` metadata carry
//! `SPA_META_Cursor` as mutter 51.0's meta-stream-source.c writes it: id
//! 1 with the pointer's position in frame pixels, or id 0 while there
//! is no pointer information (outside the source or, for a window
//! stream, not over the window, for one), and an RGBA
//! bitmap only when the image or its hotspot changes. A pointer a client
//! hid is id 1 with a transparent bitmap, as mutter's blank cursor is. Every
//! frame is a full one, and a moved pointer counts as a scene change, so it
//! needs no cursor-only buffer of mutter's kind.

use std::cell::RefCell;
use std::os::fd::{AsFd, BorrowedFd};
use std::rc::Rc;
use std::time::{Duration, Instant};

use pipewire::context::ContextRc;
use pipewire::core::CoreRc;
use pipewire::loop_::Timeout;
use pipewire::main_loop::MainLoopRc;
use pipewire::properties::PropertiesBox;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::format_utils::parse_format;
use pipewire::spa::param::video::{VideoFormat, VideoInfoRaw};
use pipewire::spa::param::ParamType;
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{self, ChoiceValue, Pod, Property};
use pipewire::spa::sys::*;
use pipewire::spa::utils::{
    Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Rectangle, SpaTypes,
};
use pipewire::stream::{StreamFlags, StreamListener, StreamRc, StreamState};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};

use crate::cast_gate::{FrameGate, SceneMarks};
use crate::mutter::{CastTarget, OutputSnapshot};

/// Longest gap a client waits between frames, and the shortest we send.
pub const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const BYTES_PER_PIXEL: i32 = 4;

// Stable SPA ABI value from spa/param/video/color.h. Older build headers
// predate this enumerator; mandatory HDR properties prevent an unaware
// consumer from silently treating it as an SDR/default transfer function.
const TRANSFER_SMPTE2084: u32 = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureFormat {
    Sdr,
    Hdr10,
}

impl CaptureFormat {
    pub fn fourcc(self) -> smithay::backend::allocator::Fourcc {
        use smithay::backend::allocator::Fourcc;
        match self {
            Self::Sdr => Fourcc::Xrgb8888,
            Self::Hdr10 => Fourcc::Abgr2101010,
        }
    }

    fn from_negotiated(info: VideoInfoRaw, hdr_available: bool) -> Option<Self> {
        let range = info.color_range();
        let matrix = info.color_matrix();
        if !matches!(
            range,
            SPA_VIDEO_COLOR_RANGE_UNKNOWN | SPA_VIDEO_COLOR_RANGE_0_255
        ) || !matches!(
            matrix,
            SPA_VIDEO_COLOR_MATRIX_UNKNOWN | SPA_VIDEO_COLOR_MATRIX_RGB
        ) {
            return None;
        }
        if info.format() == VideoFormat::BGRx
            && matches!(
                info.color_primaries(),
                SPA_VIDEO_COLOR_PRIMARIES_UNKNOWN | SPA_VIDEO_COLOR_PRIMARIES_BT709
            )
            && matches!(
                info.transfer_function(),
                SPA_VIDEO_TRANSFER_UNKNOWN | SPA_VIDEO_TRANSFER_GAMMA22
            )
        {
            Some(Self::Sdr)
        } else if hdr_available
            && info.format() == VideoFormat::xBGR_210LE
            && info.color_primaries() == SPA_VIDEO_COLOR_PRIMARIES_BT2020
            && info.transfer_function() == TRANSFER_SMPTE2084
        {
            Some(Self::Hdr10)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CaptureFrame {
    pub size: (i32, i32),
    pub format: CaptureFormat,
}

/// Qualified, cached capture targets: FP16 extended-sRGB composition,
/// followed by BT.2020/PQ encoding into the actual ten-bit readback target.
#[cfg(feature = "drm")]
pub(crate) struct HdrCapture {
    pub(crate) scene: crate::color_output::HdrBuffer,
    pub(crate) output: smithay::backend::renderer::gles::GlesTexture,
}

#[cfg(feature = "drm")]
impl HdrCapture {
    pub(crate) fn new(
        renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
        size: smithay::utils::Size<i32, smithay::utils::Physical>,
    ) -> Result<Self, String> {
        use smithay::backend::renderer::{Bind, ExportMem, Frame, Offscreen, Renderer};
        let scene = crate::color_output::HdrBuffer::new(renderer, size)?;
        let mut output = renderer
            .create_buffer(CaptureFormat::Hdr10.fourcc(), (size.w, size.h).into())
            .map_err(|error| error.to_string())?;
        {
            let mut target = renderer
                .bind(&mut output)
                .map_err(|error| error.to_string())?;
            let mut frame = renderer
                .render(&mut target, size, smithay::utils::Transform::Normal)
                .map_err(|error| error.to_string())?;
            scene
                .present(&mut frame)
                .map_err(|error| error.to_string())?;
            frame
                .finish()
                .map_err(|error| error.to_string())?
                .wait()
                .map_err(|_| "HDR capture readback probe was interrupted".to_owned())?;
            // Scanout support alone does not establish ten-bit readback.
            // Exercise the exact boundary before offering HDR to a client.
            let mapping = renderer
                .copy_framebuffer(
                    &target,
                    smithay::utils::Rectangle::from_size((size.w, size.h).into()),
                    CaptureFormat::Hdr10.fourcc(),
                )
                .map_err(|error| error.to_string())?;
            renderer
                .map_texture(&mapping)
                .map_err(|error| error.to_string())?;
        }
        Ok(Self { scene, output })
    }
}

/// A stream's `cursor-mode` (mutter's `MetaStreamCursorMode`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CursorMode {
    #[default]
    Hidden,
    /// The pointer is drawn into the frames.
    Embedded,
    /// The pointer travels beside the frames as `SPA_META_Cursor`.
    Metadata,
}

impl CursorMode {
    pub fn from_request(value: Option<u32>) -> Self {
        match value {
            Some(1) => Self::Embedded,
            Some(2) => Self::Metadata,
            _ => Self::Hidden,
        }
    }
}

/// The largest cursor bitmap a stream offers room for (mutter's
/// `CURSOR_META_SIZE (384, 384)`).
pub const MAX_CURSOR_SIDE: u32 = 384;

/// The `SPA_META_Cursor` bytes a bitmap of `width`x`height` needs.
pub const fn cursor_meta_size(width: u32, height: u32) -> usize {
    std::mem::size_of::<spa_meta_cursor>()
        + std::mem::size_of::<spa_meta_bitmap>()
        + width as usize * height as usize * BYTES_PER_PIXEL as usize
}

/// A pointer image: premultiplied RGBA rows, top-down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorImage {
    pub size: (u32, u32),
    pub rgba: Vec<u8>,
}

impl CursorImage {
    /// The image of a pointer that shows nothing: one transparent pixel,
    /// mutter's blank cursor. Consumers may ignore a bitmap of no size.
    pub fn blank() -> Self {
        Self {
            size: (1, 1),
            rgba: vec![0; BYTES_PER_PIXEL as usize],
        }
    }
}

/// The pointer as one frame's metadata reports it, in frame pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorSample {
    pub position: (i32, i32),
    pub hotspot: (i32, i32),
    pub image: CursorImage,
}

impl CursorSample {
    /// A pointer a client hid, at `position`. Not id 0, which says
    /// nothing and leaves a consumer showing the last image.
    pub fn hidden(position: (i32, i32)) -> Self {
        Self {
            position,
            hotspot: (0, 0),
            image: CursorImage::blank(),
        }
    }
}

/// Where global logical `pointer` is in a frame: the output at `offset`
/// and `scale`, cropped to `source` `(x, y, width, height)` in its
/// physical pixels. The mapping the embedded pointer is drawn with;
/// `None` outside the recorded source.
pub fn frame_position(
    pointer: (f64, f64),
    offset: (i32, i32),
    scale: f64,
    (x, y, width, height): (i32, i32, i32, i32),
) -> Option<(i32, i32)> {
    let fx = (pointer.0 - f64::from(offset.0)) * scale - f64::from(x);
    let fy = (pointer.1 - f64::from(offset.1)) * scale - f64::from(y);
    let inside = fx >= 0.0 && fy >= 0.0 && fx < f64::from(width) && fy < f64::from(height);
    inside.then(|| (fx.round() as i32, fy.round() as i32))
}

/// What the compositor's hit test found at the pointer.
#[derive(Debug, Default, Clone, Copy)]
pub struct PointerHit {
    /// A popup is on top: the window it belongs to, `None` for another
    /// surface's (a panel menu).
    pub popup: Option<Option<u64>>,
    /// Something that is no window is on top: shell chrome, a layer or
    /// unmanaged X11 surface, the overview, an edge preview, a tab or a
    /// close dialog.
    pub covered: bool,
    /// The window under the pointer.
    pub window: Option<u64>,
}

impl PointerHit {
    /// Whether the pointer is in a stream of window `id`, as Mutter's
    /// `meta_window_has_pointer` asks of its hit-tested actor. A window's
    /// popups are in its frames, so they count as the window. A window
    /// left out of captures has no pointer either.
    pub fn in_window_stream(&self, id: u64, excluded: &std::collections::HashSet<u64>) -> bool {
        let on_top = match self.popup {
            Some(owner) => owner,
            None if self.covered => None,
            None => self.window,
        };
        on_top == Some(id) && !excluded.contains(&id)
    }
}

/// Where global logical `pointer` is in a frame of `size` physical pixels
/// showing a window at `scale`, whose surface is on screen as `placement`
/// says and whose window geometry starts at `shadow` in it. `None`
/// outside the frame.
pub fn window_frame_position(
    pointer: (f64, f64),
    placement: crate::popup::SurfacePlacement,
    shadow: (i32, i32),
    scale: f64,
    size: (i32, i32),
) -> Option<(i32, i32)> {
    let local = placement.to_local(pointer.into());
    let local = (local.x - f64::from(shadow.0), local.y - f64::from(shadow.1));
    frame_position(local, (0, 0), scale, (0, 0, size.0, size.1))
}

/// The hotspot and image a stream's consumer was last sent.
#[derive(Default)]
pub struct CursorSent(Option<((i32, i32), CursorImage)>);

impl CursorSent {
    /// Send the image again with the next visible pointer: the consumer
    /// renegotiated and holds none.
    pub fn forget(&mut self) {
        self.0 = None;
    }

    /// [`write`](Self::write) for a buffer whose frame did or did not
    /// fit. One that did not is queued as corrupted, which a consumer
    /// drops whole: it carries no pointer and counts as sending nothing.
    pub fn write_buffer(&mut self, meta: &mut [u8], sample: Option<&CursorSample>, fits: bool) {
        self.write(meta, sample.filter(|_| fits));
    }

    /// Fill one buffer's cursor meta, `meta` being exactly the bytes the
    /// buffer negotiated for it. Buffers are reused, so every one is
    /// written; `None` (no pointer information) is id 0. A bitmap too
    /// large for the meta is cropped to it.
    pub fn write(&mut self, meta: &mut [u8], sample: Option<&CursorSample>) {
        const CURSOR: usize = std::mem::size_of::<spa_meta_cursor>();
        const BITMAP: usize = std::mem::size_of::<spa_meta_bitmap>();
        fn put(meta: &mut [u8], at: usize, value: u32) {
            meta[at..at + 4].copy_from_slice(&value.to_ne_bytes());
        }
        if meta.len() < CURSOR {
            return;
        }
        // id, flags, position, hotspot, bitmap_offset.
        meta[..CURSOR].fill(0);
        let Some(sample) = sample else { return };
        put(meta, 0, 1);
        put(meta, 8, sample.position.0 as u32);
        put(meta, 12, sample.position.1 as u32);
        put(meta, 16, sample.hotspot.0 as u32);
        put(meta, 20, sample.hotspot.1 as u32);
        let unchanged = self
            .0
            .as_ref()
            .is_some_and(|(hotspot, image)| *hotspot == sample.hotspot && *image == sample.image);
        if unchanged || meta.len() < CURSOR + BITMAP {
            return;
        }
        let pixel = BYTES_PER_PIXEL as usize;
        let room = (meta.len() - CURSOR - BITMAP) / pixel;
        let (full_width, full_height) = sample.image.size;
        let width = (full_width.min(MAX_CURSOR_SIDE) as usize).min(room);
        let height =
            (full_height.min(MAX_CURSOR_SIDE) as usize).min(room.checked_div(width).unwrap_or(0));
        // An empty image is an invisible one (offset 0); an image that
        // cannot get a single pixel across is not.
        let empty = full_width == 0 || full_height == 0;
        if !empty && (width == 0 || height == 0) {
            return;
        }
        let row = width * pixel;
        let source_row = full_width as usize * pixel;
        if sample.image.rgba.len() < source_row * full_height as usize {
            return;
        }
        put(meta, 24, CURSOR as u32);
        put(meta, CURSOR, SPA_VIDEO_FORMAT_RGBA);
        put(meta, CURSOR + 4, width as u32);
        put(meta, CURSOR + 8, height as u32);
        put(meta, CURSOR + 12, row as u32);
        put(meta, CURSOR + 16, if empty { 0 } else { BITMAP as u32 });
        if !empty {
            for (to, from) in meta[CURSOR + BITMAP..]
                .chunks_exact_mut(row)
                .zip(sample.image.rgba.chunks_exact(source_row))
                .take(height)
            {
                to.copy_from_slice(&from[..row]);
            }
        }
        self.0 = Some((sample.hotspot, sample.image.clone()));
    }
}

/// The PipeWire connection, its loop driven by the compositor's.
pub struct PipeWire {
    _context: ContextRc,
    core: CoreRc,
}

impl PipeWire {
    /// Connect to the session's PipeWire; `None` when it is not running.
    pub fn new<D: 'static>(event_loop: &LoopHandle<'static, D>) -> Option<Self> {
        pipewire::init();
        let main_loop = MainLoopRc::new(None).ok()?;
        let context = ContextRc::new(&main_loop, None).ok()?;
        let core = context.connect_rc(None).ok()?;
        struct LoopFd(MainLoopRc);
        impl AsFd for LoopFd {
            fn as_fd(&self) -> BorrowedFd<'_> {
                self.0.loop_().fd()
            }
        }
        event_loop
            .insert_source(
                Generic::new(LoopFd(main_loop), Interest::READ, Mode::Level),
                |_, wrapper, _| {
                    wrapper.0.loop_().iterate(Timeout::None);
                    Ok(PostAction::Continue)
                },
            )
            .ok()?;
        Some(Self {
            _context: context,
            core,
        })
    }

    /// Start a stream offering `offer` for one session's stream. The node
    /// id goes to the client once PipeWire assigns it.
    pub fn start_cast(
        &self,
        session_id: u64,
        stream_id: u64,
        target: CastTarget,
        monitor: Option<OutputSnapshot>,
        offer: StreamOffer,
        signal: crate::mutter::CastSignals,
    ) -> Option<Cast> {
        let StreamOffer {
            size: (width, height),
            hdr_available,
            cursor_mode,
        } = offer;
        let cursor_metadata = cursor_mode == CursorMode::Metadata;
        let session_signal = signal.clone();
        let stream = StreamRc::new(
            self.core.clone(),
            "tuna-screen-cast",
            PropertiesBox::from_iter([("node.name", "tuna-screen-cast")]),
        )
        .ok()?;
        let inner = Rc::new(RefCell::new(Inner {
            hdr_available,
            ..Inner::default()
        }));
        let listener = stream
            .add_local_listener_with_user_data(())
            .state_changed({
                let inner = inner.clone();
                move |stream, (), old, new| {
                    eprintln!("tuna-compositor: screen cast {session_id}: {old:?} -> {new:?}");
                    let mut inner = inner.borrow_mut();
                    match new {
                        StreamState::Paused => {
                            if inner.node_id.is_none() {
                                let id = stream.node_id();
                                inner.node_id = Some(id);
                                // PipeWire sets it as it binds the node,
                                // just before this state; mutter's 0
                                // stands for a daemon that sent none.
                                let serial = stream
                                    .properties()
                                    .get("object.serial")
                                    .and_then(|serial| serial.parse().ok())
                                    .unwrap_or(0);
                                signal.stream_added(id, serial);
                            }
                            inner.streaming = false;
                        }
                        StreamState::Streaming => {
                            inner.streaming = true;
                            inner.cursor_stale = true;
                        }
                        StreamState::Error(_) => {
                            inner.streaming = false;
                            inner.failed = true;
                        }
                        StreamState::Unconnected | StreamState::Connecting => {}
                    }
                }
            })
            .param_changed({
                let inner = inner.clone();
                move |stream, (), id, pod| {
                    if ParamType::from_raw(id) != ParamType::Format {
                        return;
                    }
                    let Some(pod) = pod else { return };
                    let Ok((media_type, media_subtype)) = parse_format(pod) else {
                        return;
                    };
                    if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                        return;
                    }
                    let mut format = VideoInfoRaw::new();
                    if format.parse(pod).is_err() {
                        return;
                    }
                    let hdr_available = inner.borrow().hdr_available;
                    let Some(encoding) = CaptureFormat::from_negotiated(format, hdr_available)
                    else {
                        inner.borrow_mut().failed = true;
                        return;
                    };
                    let (w, h) = (format.size().width as i32, format.size().height as i32);
                    let stride = w * BYTES_PER_PIXEL;
                    // Shared memory the size of one frame, plus a header.
                    let buffers = pod::object!(
                        SpaTypes::ObjectParamBuffers,
                        ParamType::Buffers,
                        Property::new(
                            SPA_PARAM_BUFFERS_buffers,
                            pod::Value::Choice(ChoiceValue::Int(Choice(
                                ChoiceFlags::empty(),
                                ChoiceEnum::Range {
                                    default: 4,
                                    min: 2,
                                    max: 8
                                }
                            ))),
                        ),
                        Property::new(SPA_PARAM_BUFFERS_blocks, pod::Value::Int(1)),
                        Property::new(SPA_PARAM_BUFFERS_size, pod::Value::Int(stride * h)),
                        Property::new(SPA_PARAM_BUFFERS_stride, pod::Value::Int(stride)),
                        Property::new(
                            SPA_PARAM_BUFFERS_dataType,
                            pod::Value::Choice(ChoiceValue::Int(Choice(
                                ChoiceFlags::empty(),
                                ChoiceEnum::Flags {
                                    default: 1 << SPA_DATA_MemFd,
                                    flags: vec![1 << SPA_DATA_MemFd],
                                },
                            ))),
                        ),
                    );
                    let header = pod::object!(
                        SpaTypes::ObjectParamMeta,
                        ParamType::Meta,
                        Property::new(
                            SPA_PARAM_META_type,
                            pod::Value::Id(pipewire::spa::utils::Id(SPA_META_Header))
                        ),
                        Property::new(
                            SPA_PARAM_META_size,
                            pod::Value::Int(std::mem::size_of::<spa_meta_header>() as i32)
                        ),
                    );
                    let cursor = pod::object!(
                        SpaTypes::ObjectParamMeta,
                        ParamType::Meta,
                        Property::new(
                            SPA_PARAM_META_type,
                            pod::Value::Id(pipewire::spa::utils::Id(SPA_META_Cursor))
                        ),
                        Property::new(
                            SPA_PARAM_META_size,
                            pod::Value::Int(
                                cursor_meta_size(MAX_CURSOR_SIDE, MAX_CURSOR_SIDE) as i32
                            )
                        ),
                    );
                    let (mut b1, mut b2, mut b3) = (Vec::new(), Vec::new(), Vec::new());
                    let mut params = [
                        make_pod(&mut b1, buffers),
                        make_pod(&mut b2, header),
                        make_pod(&mut b3, cursor),
                    ];
                    let count = if cursor_metadata { 3 } else { 2 };
                    if stream.update_params(&mut params[..count]).is_ok() {
                        let mut inner = inner.borrow_mut();
                        inner.cursor_stale = true;
                        inner.frame = Some(CaptureFrame {
                            size: (w, h),
                            format: encoding,
                        });
                    }
                }
            })
            .register()
            .ok()?;
        let mut buffers = [Vec::new(), Vec::new()];
        let (mut formats, count) =
            format_params(&mut buffers, width as u32, height as u32, hdr_available);
        stream
            .connect(
                Direction::Output,
                None,
                StreamFlags::DRIVER | StreamFlags::MAP_BUFFERS,
                &mut formats[..count],
            )
            .ok()?;
        Some(Cast {
            session_id,
            stream_id,
            target,
            monitor,
            frameless: false,
            offered: (width, height),
            hdr_available,
            signal: session_signal,
            stream,
            _listener: listener,
            inner,
            gate: FrameGate::default(),
            sequence: 0,
            cursor_mode,
            cursor_sent: CursorSent::default(),
        })
    }
}

/// The physical size and HDR capability a new stream first offers.
pub struct StreamOffer {
    pub size: (i32, i32),
    pub hdr_available: bool,
    pub cursor_mode: CursorMode,
}

#[derive(Default)]
struct Inner {
    node_id: Option<u32>,
    streaming: bool,
    failed: bool,
    hdr_available: bool,
    /// Negotiated size and encoding, never inferred from the output.
    frame: Option<CaptureFrame>,
    /// The consumer's buffers are new: send it the cursor image again.
    cursor_stale: bool,
}

/// One running stream.
pub struct Cast {
    pub session_id: u64,
    /// The `ScreenCast.Stream` object this cast serves.
    pub stream_id: u64,
    /// Monitor or window this stream shows.
    pub target: CastTarget,
    /// The monitor a `RecordMonitor` stream was created for.
    pub monitor: Option<OutputSnapshot>,
    /// Its output gave no frame since the last one sent (logged once).
    pub frameless: bool,
    /// Size last offered to the consumer (window casts follow resizes).
    offered: (i32, i32),
    hdr_available: bool,
    /// The stream's D-Bus signals, for ending the session.
    signal: crate::mutter::CastSignals,
    stream: StreamRc,
    _listener: StreamListener<()>,
    inner: Rc<RefCell<Inner>>,
    gate: FrameGate,
    sequence: u64,
    /// The stream's `cursor-mode`.
    pub cursor_mode: CursorMode,
    cursor_sent: CursorSent,
}

impl Cast {
    /// Whether a frame is wanted now: streaming, negotiated, the scene
    /// changed since the last frame (or a keep-alive is due), and at
    /// least [`FRAME_INTERVAL`] since the last one.
    pub fn wants_frame(&mut self, marks: &SceneMarks) -> Option<CaptureFrame> {
        let frame = self.negotiated()?;
        let fresh_buffers = self.inner.borrow().cursor_stale;
        let now = Instant::now();
        let wanted = self.gate.wants(marks, now, fresh_buffers, FRAME_INTERVAL);
        if wanted {
            self.gate.requested(now);
        }
        wanted.then_some(frame)
    }

    fn negotiated(&self) -> Option<CaptureFrame> {
        let inner = self.inner.borrow();
        if !inner.streaming {
            return None;
        }
        inner
            .frame
            .filter(|frame| frame.format != CaptureFormat::Hdr10 || inner.hdr_available)
    }

    /// A frame is owed whatever the scene does: the loop must keep ticking.
    pub fn overdue(&self) -> bool {
        self.negotiated().is_some()
            && self
                .gate
                .overdue(Instant::now(), self.inner.borrow().cursor_stale)
    }

    pub fn next_keepalive(&self) -> Option<Instant> {
        self.negotiated()?;
        self.gate.next_keepalive()
    }

    /// Offer the consumer a new frame size (a cast window resized), the
    /// way niri does: a fresh format; frames keep the old size until the
    /// consumer accepts and new buffers arrive.
    pub fn resize(&mut self, width: i32, height: i32) {
        self.offer(width, height, self.hdr_available);
    }

    pub fn set_hdr_available(&mut self, available: bool) {
        self.offer(self.offered.0, self.offered.1, available);
    }

    fn offer(&mut self, width: i32, height: i32, hdr_available: bool) {
        if (self.offered == (width, height) && self.hdr_available == hdr_available)
            || width <= 0
            || height <= 0
        {
            return;
        }
        self.inner.borrow_mut().hdr_available = hdr_available;
        let mut buffers = [Vec::new(), Vec::new()];
        let (mut formats, count) =
            format_params(&mut buffers, width as u32, height as u32, hdr_available);
        if self.stream.update_params(&mut formats[..count]).is_ok() {
            self.offered = (width, height);
            self.hdr_available = hdr_available;
        }
    }

    /// Tell the consumer its session ended (the cast window closed).
    pub fn close(&self) {
        self.signal.session_closed(self.session_id);
    }

    /// Whether PipeWire reported the stream broken.
    pub fn failed(&self) -> bool {
        self.inner.borrow().failed
    }

    /// Send one frame in the negotiated encoding (four bytes per pixel),
    /// with `cursor` in its metadata where the stream negotiated any.
    pub fn send_frame(
        &mut self,
        width: i32,
        height: i32,
        pixels: &[u8],
        cursor: Option<&CursorSample>,
        marks: &SceneMarks,
    ) {
        if self.write_frame(width, height, pixels, cursor) {
            self.gate.delivered(marks, Instant::now());
        } else {
            self.gate.failed();
        }
    }

    fn write_frame(
        &mut self,
        width: i32,
        height: i32,
        pixels: &[u8],
        cursor: Option<&CursorSample>,
    ) -> bool {
        let stride = (width * BYTES_PER_PIXEL) as usize;
        let size = stride * height as usize;
        if pixels.len() < size {
            return false;
        }
        unsafe {
            let buffer = self.stream.dequeue_raw_buffer();
            if buffer.is_null() {
                return false;
            }
            let spa_buffer = (*buffer).buffer;
            if std::mem::take(&mut self.inner.borrow_mut().cursor_stale) {
                self.cursor_sent.forget();
            }
            let data = &mut *(*spa_buffer).datas;
            let fits = !data.data.is_null() && data.maxsize as usize >= size;
            if (*spa_buffer).n_metas > 0 {
                let metas =
                    std::slice::from_raw_parts((*spa_buffer).metas, (*spa_buffer).n_metas as usize);
                for meta in metas {
                    if meta.type_ == SPA_META_Cursor && !meta.data.is_null() {
                        let bytes = std::slice::from_raw_parts_mut(
                            meta.data.cast::<u8>(),
                            meta.size as usize,
                        );
                        self.cursor_sent.write_buffer(bytes, cursor, fits);
                    }
                }
            }
            if fits {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), data.data as *mut u8, size);
                let chunk = &mut *data.chunk;
                chunk.offset = 0;
                chunk.size = size as u32;
                chunk.stride = stride as i32;
                chunk.flags = SPA_CHUNK_FLAG_NONE as i32;
            } else {
                (*data.chunk).size = 0;
                (*data.chunk).flags = SPA_CHUNK_FLAG_CORRUPTED as i32;
            }
            self.sequence = self.sequence.wrapping_add(1);
            let header = spa_buffer_find_meta_data(
                spa_buffer,
                SPA_META_Header,
                std::mem::size_of::<spa_meta_header>(),
            ) as *mut spa_meta_header;
            if !header.is_null() {
                (*header).flags = 0;
                (*header).seq = self.sequence;
                (*header).pts = -1;
            }
            pipewire::sys::pw_stream_queue_buffer(self.stream.as_raw_ptr(), buffer);
        }
        true
    }
}

impl Running for Cast {
    fn session_id(&self) -> u64 {
        self.session_id
    }
    fn target(&self) -> &CastTarget {
        &self.target
    }
    fn monitor(&self) -> Option<&OutputSnapshot> {
        self.monitor.as_ref()
    }
    fn failed(&self) -> bool {
        Cast::failed(self)
    }
    fn close(self) {
        // meta_stream_stop clears its source before emitting `closed`.
        // Drop PipeWire before queueing the public session signal.
        let signal = self.signal.clone();
        let session_id = self.session_id;
        drop(self);
        signal.session_closed(session_id);
    }
}

/// A running cast as [`end_gone`] sees it.
pub trait Running {
    fn session_id(&self) -> u64;
    fn target(&self) -> &CastTarget;
    /// The monitor a `RecordMonitor` stream was created for.
    fn monitor(&self) -> Option<&OutputSnapshot>;
    /// PipeWire reported the stream broken.
    fn failed(&self) -> bool;
    /// Tear down the stream, then emit the session's `Closed`.
    fn close(self);
}

/// Drop every cast whose source is gone, broken or revoked; dropping
/// one destroys its PipeWire stream. A source that went away ends its
/// session as in Mutter: `meta_stream_stop` emits the stream's
/// `closed`, and meta-screen-cast-session.c `on_stream_closed` closes
/// the session (`Closed` on the bus, its objects unexported once the
/// D-Bus side sees the revoked grant). Sources go away when
/// - a window closed (meta-stream-window.c `on_window_unmanaged`),
/// - a recorded monitor left the layout or its logical rect changed
///   (meta-stream-monitor.c `on_monitors_changed`, see
///   [`monitor_after_change`](crate::mutter::monitor_after_change)).
///
/// Area casts survive a monitors change, as meta-stream-source-area.c
/// `on_monitors_changed` only re-watches the views over the area: with
/// no output under it the stream stays open and gets no frames.
pub fn end_gone<C: Running>(
    casts: &mut Vec<C>,
    grants: &std::collections::HashMap<u64, std::sync::Arc<std::sync::atomic::AtomicBool>>,
    outputs: &[OutputSnapshot],
    window_alive: impl Fn(u64) -> bool,
) {
    use std::sync::atomic::Ordering::SeqCst;
    let ended = casts.extract_if(.., |cast| {
        let gone = match cast.target() {
            CastTarget::Window(id) => !window_alive(*id),
            CastTarget::Monitor(connector) => {
                let gone = match cast.monitor() {
                    Some(recorded) => {
                        crate::mutter::monitor_after_change(recorded, outputs).is_none()
                    }
                    None => !outputs.iter().any(|o| &o.connector == connector),
                };
                if gone {
                    eprintln!(
                        "tuna-compositor: screen cast {}: monitor {connector} changed or is gone; stopping the stream",
                        cast.session_id()
                    );
                }
                gone
            }
            CastTarget::Area(..) => false,
        };
        let grant = grants.get(&cast.session_id());
        if gone || cast.failed() {
            if let Some(grant) = grant {
                grant.store(true, SeqCst);
            }
        }
        gone || cast.failed() || grant.is_none_or(|grant| grant.load(SeqCst))
    });
    for cast in ended {
        cast.close();
    }
}

/// The `(x, y, width, height)` part of a 4-byte-per-pixel frame of
/// `size`, rows top-down; `None` when the area leaves the frame.
pub fn crop(
    pixels: &[u8],
    (frame_w, frame_h): (i32, i32),
    (x, y, w, h): (i32, i32, i32, i32),
) -> Option<Vec<u8>> {
    if x < 0 || y < 0 || w <= 0 || h <= 0 || x + w > frame_w || y + h > frame_h {
        return None;
    }
    let bpp = BYTES_PER_PIXEL as usize;
    let stride = frame_w as usize * bpp;
    if pixels.len() < stride * frame_h as usize {
        return None;
    }
    let row = w as usize * bpp;
    let mut out = Vec::with_capacity(row * h as usize);
    for line in y as usize..(y + h) as usize {
        let start = line * stride + x as usize * bpp;
        out.extend_from_slice(&pixels[start..start + row]);
    }
    Some(out)
}

fn video_format(width: u32, height: u32, encoding: CaptureFormat) -> pod::Object {
    let (format, primaries, transfer, flags) = match encoding {
        CaptureFormat::Sdr => (
            VideoFormat::BGRx,
            SPA_VIDEO_COLOR_PRIMARIES_BT709,
            SPA_VIDEO_TRANSFER_GAMMA22,
            pod::PropertyFlags::empty(),
        ),
        CaptureFormat::Hdr10 => (
            VideoFormat::xBGR_210LE,
            SPA_VIDEO_COLOR_PRIMARIES_BT2020,
            TRANSFER_SMPTE2084,
            pod::PropertyFlags::MANDATORY,
        ),
    };
    pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        pod::property!(FormatProperties::VideoFormat, Id, format),
        // Mutter 51 monitor update_formats only adds HDR for an active
        // BT.2020/PQ output. push_format_object makes its colour state
        // mandatory; SDR consumers cannot silently select HDR bytes.
        Property::new(
            SPA_FORMAT_VIDEO_colorRange,
            pod::Value::Id(pipewire::spa::utils::Id(SPA_VIDEO_COLOR_RANGE_0_255)),
        ),
        Property::new(
            SPA_FORMAT_VIDEO_colorMatrix,
            pod::Value::Id(pipewire::spa::utils::Id(SPA_VIDEO_COLOR_MATRIX_RGB)),
        ),
        Property {
            key: SPA_FORMAT_VIDEO_colorPrimaries,
            value: pod::Value::Id(pipewire::spa::utils::Id(primaries)),
            flags,
        },
        Property {
            key: SPA_FORMAT_VIDEO_transferFunction,
            value: pod::Value::Id(pipewire::spa::utils::Id(transfer)),
            flags,
        },
        pod::property!(
            FormatProperties::VideoSize,
            Rectangle,
            Rectangle { width, height }
        ),
        pod::property!(
            FormatProperties::VideoFramerate,
            Fraction,
            Fraction { num: 0, denom: 1 }
        ),
        pod::property!(
            FormatProperties::VideoMaxFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: 30, denom: 1 },
            Fraction { num: 1, denom: 1 },
            Fraction { num: 30, denom: 1 }
        ),
    )
}

fn format_params(
    buffers: &mut [Vec<u8>; 2],
    width: u32,
    height: u32,
    hdr_available: bool,
) -> ([&Pod; 2], usize) {
    let (sdr, hdr) = buffers.split_at_mut(1);
    let sdr = make_pod(&mut sdr[0], video_format(width, height, CaptureFormat::Sdr));
    if hdr_available {
        let hdr = make_pod(
            &mut hdr[0],
            video_format(width, height, CaptureFormat::Hdr10),
        );
        ([sdr, hdr], 2)
    } else {
        ([sdr, sdr], 1)
    }
}

fn make_pod(buffer: &mut Vec<u8>, object: pod::Object) -> &Pod {
    PodSerializer::serialize(
        std::io::Cursor::new(&mut *buffer),
        &pod::Value::Object(object),
    )
    .expect("pod serializes");
    Pod::from_bytes(buffer).expect("pod parses")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consumer_receives_sdr_rgb_color_encoding_after_resize() {
        // Parse the real serialized EnumFormat POD with the same SPA
        // parser a PipeWire consumer uses, both initially and on resize.
        for (width, height) in [(1920, 1080), (640, 480)] {
            let mut buffer = Vec::new();
            let pod = make_pod(&mut buffer, video_format(width, height, CaptureFormat::Sdr));
            assert_eq!(
                parse_format(pod).unwrap(),
                (MediaType::Video, MediaSubtype::Raw)
            );
            let mut format = VideoInfoRaw::new();
            format.parse(pod).unwrap();
            assert_eq!(format.format(), VideoFormat::BGRx);
            assert_eq!(format.size(), Rectangle { width, height });
            assert_eq!(format.color_range(), SPA_VIDEO_COLOR_RANGE_0_255);
            assert_eq!(format.color_matrix(), SPA_VIDEO_COLOR_MATRIX_RGB);
            assert_eq!(format.color_primaries(), SPA_VIDEO_COLOR_PRIMARIES_BT709);
            assert_eq!(format.transfer_function(), SPA_VIDEO_TRANSFER_GAMMA22);
        }
    }

    #[test]
    fn hdr_offer_is_optional_precise_and_mandatory_to_the_consumer() {
        use pipewire::spa::pod::deserialize::PodDeserializer;
        for available in [false, true] {
            let mut buffers = [Vec::new(), Vec::new()];
            let (formats, count) = format_params(&mut buffers, 1920, 1080, available);
            assert_eq!(count, if available { 2 } else { 1 });
            let mut sdr = VideoInfoRaw::new();
            sdr.parse(formats[0]).unwrap();
            assert_eq!(
                CaptureFormat::from_negotiated(sdr, available),
                Some(CaptureFormat::Sdr)
            );
            if !available {
                continue;
            }
            let mut hdr = VideoInfoRaw::new();
            hdr.parse(formats[1]).unwrap();
            assert_eq!(hdr.format(), VideoFormat::xBGR_210LE);
            assert_eq!(hdr.color_range(), SPA_VIDEO_COLOR_RANGE_0_255);
            assert_eq!(hdr.color_matrix(), SPA_VIDEO_COLOR_MATRIX_RGB);
            assert_eq!(hdr.color_primaries(), SPA_VIDEO_COLOR_PRIMARIES_BT2020);
            assert_eq!(hdr.transfer_function(), TRANSFER_SMPTE2084);
            assert_eq!(
                CaptureFormat::from_negotiated(hdr, true),
                Some(CaptureFormat::Hdr10)
            );
            assert_eq!(CaptureFormat::from_negotiated(hdr, false), None);
            let (_, value) = PodDeserializer::deserialize_any_from(formats[1].as_bytes()).unwrap();
            let pod::Value::Object(object) = value else {
                panic!("expected format object")
            };
            for key in [
                SPA_FORMAT_VIDEO_colorPrimaries,
                SPA_FORMAT_VIDEO_transferFunction,
            ] {
                let property = object
                    .properties
                    .iter()
                    .find(|property| property.key == key)
                    .unwrap();
                assert!(property.flags.contains(pod::PropertyFlags::MANDATORY));
            }
            hdr.set_transfer_function(SPA_VIDEO_TRANSFER_GAMMA22);
            assert_eq!(
                CaptureFormat::from_negotiated(hdr, true),
                None,
                "never label gamma22 bytes PQ"
            );
            sdr.set_transfer_function(TRANSFER_SMPTE2084);
            assert_eq!(
                CaptureFormat::from_negotiated(sdr, true),
                None,
                "never label 8-bit SDR as HDR"
            );
        }
    }

    #[cfg(feature = "drm")]
    #[test]
    fn hdr_capture_readback_keeps_highlights_and_sdr_reference_white() {
        use crate::color_state::{self, ColorState};
        use smithay::backend::egl::native::EGLSurfacelessDisplay;
        use smithay::backend::egl::{EGLContext, EGLDisplay};
        use smithay::backend::renderer::gles::GlesRenderer;
        use smithay::backend::renderer::{Bind, ExportMem, Frame, ImportMem, Renderer};
        let renderer = (|| {
            let display = unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }.ok()?;
            let context = EGLContext::new(&display).ok()?;
            unsafe { GlesRenderer::new(context) }.ok()
        })();
        let Some(mut renderer) = renderer else {
            assert!(
                std::env::var_os("TUNA_REQUIRE_COLOR_GL").is_none(),
                "HDR capture requires EGL"
            );
            eprintln!("HDR capture GL test skipped: no EGL");
            return;
        };
        let mut capture = match HdrCapture::new(&mut renderer, (3, 1).into()) {
            Ok(capture) => capture,
            Err(error) => {
                assert!(
                    std::env::var_os("TUNA_REQUIRE_COLOR_GL").is_none(),
                    "{error}"
                );
                eprintln!("HDR capture GL test skipped: {error}");
                return;
            }
        };
        let pq = ColorState::params(color_state::hdr_output_params());
        let decode = color_state::transform(&pq, &capture.scene.blending).unwrap();
        let code = 192.0 / 255.0;
        let highlight = decode.apply([code, code, code, 1.0]);
        assert!(highlight[0] > 1.0);
        let samples = [highlight, [1.0, 1.0, 1.0, 1.0], [0.1, 0.1, 0.1, 1.0]];
        let source = renderer
            .import_memory(
                &[192, 192, 192, 255],
                smithay::backend::allocator::Fourcc::Abgr8888,
                (1, 1).into(),
                false,
            )
            .unwrap();
        let program = crate::color_render::final_output_program(&mut renderer).unwrap();
        let uniforms = crate::color_render::final_output_uniforms(&decode);
        {
            let mut target = renderer.bind(&mut capture.scene.texture).unwrap();
            let mut frame = renderer
                .render(
                    &mut target,
                    (3, 1).into(),
                    smithay::utils::Transform::Normal,
                )
                .unwrap();
            for (x, color) in samples.iter().enumerate().skip(1) {
                frame
                    .clear(
                        (*color).into(),
                        &[smithay::utils::Rectangle::new(
                            (x as i32, 0).into(),
                            (1, 1).into(),
                        )],
                    )
                    .unwrap();
            }
            let destination = smithay::utils::Rectangle::new((0, 0).into(), (1, 1).into());
            frame
                .render_texture_from_to(
                    &source,
                    smithay::utils::Rectangle::<f64, smithay::utils::Buffer>::from_size(
                        (1.0, 1.0).into(),
                    ),
                    destination,
                    &[destination],
                    &[],
                    smithay::utils::Transform::Normal,
                    1.0,
                    Some(&program),
                    &uniforms,
                )
                .unwrap();
            frame.finish().unwrap().wait().unwrap();
        }
        let mut target = renderer.bind(&mut capture.output).unwrap();
        {
            let mut frame = renderer
                .render(
                    &mut target,
                    (3, 1).into(),
                    smithay::utils::Transform::Normal,
                )
                .unwrap();
            capture.scene.present(&mut frame).unwrap();
            frame.finish().unwrap().wait().unwrap();
        }
        let mapping = renderer
            .copy_framebuffer(
                &target,
                smithay::utils::Rectangle::from_size((3, 1).into()),
                CaptureFormat::Hdr10.fourcc(),
            )
            .unwrap();
        let pixels = renderer.map_texture(&mapping).unwrap();
        let encode = color_state::transform(&capture.scene.blending, &pq).unwrap();
        let mut red = Vec::new();
        for (sample, bytes) in samples.iter().zip(pixels.as_chunks::<4>().0) {
            let word = u32::from_le_bytes(*bytes);
            let actual = [word & 1023, (word >> 10) & 1023, (word >> 20) & 1023];
            let expected = encode.apply(*sample);
            for (actual, expected) in actual.into_iter().zip(expected) {
                assert!((actual as f32 - expected.clamp(0.0, 1.0) * 1023.0).abs() <= 3.0);
            }
            red.push(word & 1023);
        }
        assert_eq!(red.len(), 3);
        assert!(
            red[0] > red[1] + 100,
            "highlights must not clip to SDR white"
        );
    }

    fn sample(position: (i32, i32), side: u32, shade: u8) -> CursorSample {
        CursorSample {
            position,
            hotspot: (3, 4),
            image: CursorImage {
                size: (side, side),
                rgba: vec![shade; (side * side * 4) as usize],
            },
        }
    }

    fn word(meta: &[u8], at: usize) -> i32 {
        i32::from_ne_bytes(meta[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn window_cursor_position_skips_the_shadow_and_follows_the_scale() {
        use crate::popup::SurfacePlacement;
        // The window geometry is at (100, 50), 26x23 into its surface.
        let placement = SurfacePlacement::at((74.0, 27.0).into());
        let at =
            |pointer, scale, size| window_frame_position(pointer, placement, (26, 23), scale, size);
        assert_eq!(at((100.0, 50.0), 1.0, (400, 300)), Some((0, 0)));
        assert_eq!(at((110.0, 70.0), 1.0, (400, 300)), Some((10, 20)));
        assert_eq!(at((110.0, 70.0), 1.5, (600, 450)), Some((15, 30)));
        assert_eq!(at((99.0, 70.0), 1.0, (400, 300)), None);
        assert_eq!(at((500.0, 70.0), 1.0, (400, 300)), None);
    }

    #[test]
    fn window_cursor_position_stays_inside_a_resized_stream() {
        use crate::popup::SurfacePlacement;
        // Frames are cropped or padded to the negotiated size, not scaled.
        let placement = SurfacePlacement::at((0.0, 0.0).into());
        let at = |size| window_frame_position((300.0, 200.0), placement, (0, 0), 1.0, size);
        assert_eq!(at((400, 300)), Some((300, 200)));
        assert_eq!(at((200, 300)), None);
        assert_eq!(at((400, 150)), None);
    }

    #[test]
    fn window_cursor_position_undoes_a_miniature() {
        use crate::popup::SurfacePlacement;
        let placement = SurfacePlacement {
            origin: (100.0, 100.0).into(),
            scale: (0.5, 0.5),
        };
        assert_eq!(
            window_frame_position((150.0, 125.0), placement, (10, 10), 1.0, (400, 300)),
            Some((90, 40))
        );
    }

    #[test]
    fn the_pointer_is_in_a_window_stream_only_on_that_window() {
        let none = std::collections::HashSet::new();
        let over = |window| PointerHit {
            window,
            ..PointerHit::default()
        };
        assert!(over(Some(7)).in_window_stream(7, &none), "inside");
        assert!(!over(None).in_window_stream(7, &none), "outside");
        assert!(!over(Some(8)).in_window_stream(7, &none), "occluded");
        let covered = PointerHit {
            covered: true,
            ..over(Some(7))
        };
        assert!(!covered.in_window_stream(7, &none), "under chrome");
        let own = PointerHit {
            popup: Some(Some(7)),
            ..over(None)
        };
        assert!(own.in_window_stream(7, &none), "its own popup");
        for owner in [Some(8), None] {
            let other = PointerHit {
                popup: Some(owner),
                ..over(Some(7))
            };
            assert!(!other.in_window_stream(7, &none), "under a popup");
        }
        let excluded = std::collections::HashSet::from([7]);
        assert!(!over(Some(7)).in_window_stream(7, &excluded), "excluded");
    }

    #[test]
    fn cursor_mode_has_mutters_three_values() {
        assert_eq!(CursorMode::from_request(None), CursorMode::Hidden);
        assert_eq!(CursorMode::from_request(Some(0)), CursorMode::Hidden);
        assert_eq!(CursorMode::from_request(Some(1)), CursorMode::Embedded);
        assert_eq!(CursorMode::from_request(Some(2)), CursorMode::Metadata);
        assert_eq!(CursorMode::from_request(Some(9)), CursorMode::Hidden);
    }

    #[test]
    fn cursor_position_follows_output_scale_and_area_offset() {
        // A scale-2 output at x=1000, its whole 800x600 frame.
        let whole = (0, 0, 800, 600);
        assert_eq!(
            frame_position((1010.0, 20.25), (1000, 0), 2.0, whole),
            Some((20, 41))
        );
        // An area cropped out of that frame at 100,50.
        assert_eq!(
            frame_position((1060.0, 40.0), (1000, 0), 2.0, (100, 50, 200, 100)),
            Some((20, 30))
        );
    }

    #[test]
    fn cursor_outside_the_recorded_source_has_no_position() {
        let area = (100, 50, 200, 100);
        for pointer in [(49.0, 40.0), (60.0, 24.0), (150.0, 40.0), (60.0, 75.0)] {
            assert_eq!(
                frame_position(pointer, (0, 0), 2.0, area),
                None,
                "{pointer:?}"
            );
        }
        assert_eq!(frame_position((-0.1, 0.0), (0, 0), 1.0, (0, 0, 8, 8)), None);
        assert_eq!(
            frame_position((7.9, 7.9), (0, 0), 1.0, (0, 0, 8, 8)),
            Some((8, 8))
        );
    }

    #[test]
    fn an_invisible_cursor_is_reported_with_id_zero() {
        let mut meta = vec![0xaa; cursor_meta_size(8, 8)];
        let mut sent = CursorSent::default();
        sent.write(&mut meta, None);
        assert_eq!(word(&meta, 0), 0, "id");
        assert_eq!(word(&meta, 24), 0, "no bitmap");
        assert_eq!((word(&meta, 8), word(&meta, 12)), (0, 0), "no position");
    }

    #[test]
    fn cursor_bitmap_is_sent_only_when_it_changes() {
        let mut meta = vec![0; cursor_meta_size(8, 8)];
        let mut sent = CursorSent::default();
        sent.write(&mut meta, Some(&sample((10, 20), 2, 7)));
        assert_eq!(word(&meta, 0), 1);
        assert_eq!((word(&meta, 8), word(&meta, 12)), (10, 20));
        assert_eq!((word(&meta, 16), word(&meta, 20)), (3, 4));
        assert_eq!(word(&meta, 24), 28, "bitmap follows the cursor");
        assert_eq!(word(&meta, 28) as u32, SPA_VIDEO_FORMAT_RGBA);
        assert_eq!((word(&meta, 32), word(&meta, 36)), (2, 2));
        assert_eq!((word(&meta, 40), word(&meta, 44)), (8, 20));
        assert_eq!(&meta[48..64], &[7; 16]);

        // A pointer-only update: the position alone, no bitmap.
        sent.write(&mut meta, Some(&sample((11, 22), 2, 7)));
        assert_eq!((word(&meta, 8), word(&meta, 12)), (11, 22));
        assert_eq!(word(&meta, 24), 0);
        // Leaving and coming back keeps the consumer's image.
        sent.write(&mut meta, None);
        sent.write(&mut meta, Some(&sample((11, 22), 2, 7)));
        assert_eq!(word(&meta, 24), 0);

        sent.write(&mut meta, Some(&sample((11, 22), 2, 9)));
        assert_eq!(word(&meta, 24), 28, "a new image");
        sent.forget();
        sent.write(&mut meta, Some(&sample((11, 22), 2, 9)));
        assert_eq!(word(&meta, 24), 28, "a renegotiated stream");

        // The same pixels about another hotspot: consumers take a
        // hotspot only with a bitmap.
        let mut moved = sample((11, 22), 2, 9);
        moved.hotspot = (1, 1);
        sent.write(&mut meta, Some(&moved));
        assert_eq!(word(&meta, 24), 28, "a new hotspot");
        assert_eq!((word(&meta, 16), word(&meta, 20)), (1, 1));
        sent.write(&mut meta, Some(&moved));
        assert_eq!(word(&meta, 24), 0);
    }

    #[test]
    fn a_hidden_cursor_is_a_valid_one_with_a_transparent_bitmap() {
        let mut meta = vec![0; cursor_meta_size(8, 8)];
        let mut sent = CursorSent::default();
        sent.write(&mut meta, Some(&sample((10, 20), 2, 7)));
        sent.write(&mut meta, Some(&CursorSample::hidden((11, 22))));
        assert_eq!(word(&meta, 0), 1, "id 0 would keep the last image shown");
        assert_eq!((word(&meta, 8), word(&meta, 12)), (11, 22));
        assert_eq!(word(&meta, 24), 28);
        assert_eq!((word(&meta, 32), word(&meta, 36)), (1, 1));
        assert_eq!(&meta[48..52], &[0; 4]);
        // Shown again: the image the hidden one replaced is sent anew.
        sent.write(&mut meta, Some(&sample((10, 20), 2, 7)));
        assert_eq!(word(&meta, 24), 28);
    }

    #[test]
    fn a_buffer_without_its_frame_does_not_count_as_sending_the_image() {
        let mut meta = vec![0; cursor_meta_size(8, 8)];
        let mut sent = CursorSent::default();
        let cursor = sample((10, 20), 2, 7);
        sent.write_buffer(&mut meta, Some(&cursor), false);
        assert_eq!(word(&meta, 0), 0, "a corrupted buffer carries no pointer");
        sent.write_buffer(&mut meta, Some(&cursor), true);
        assert_eq!(word(&meta, 24), 28, "the image the consumer never got");
    }

    #[test]
    fn an_empty_cursor_image_is_an_invisible_bitmap() {
        let mut meta = vec![0; cursor_meta_size(8, 8)];
        CursorSent::default().write(&mut meta, Some(&sample((1, 1), 0, 0)));
        assert_eq!(word(&meta, 24), 28);
        assert_eq!(word(&meta, 28) as u32, SPA_VIDEO_FORMAT_RGBA);
        assert_eq!((word(&meta, 32), word(&meta, 44)), (0, 0));
    }

    #[test]
    fn cursor_bitmap_never_leaves_the_negotiated_meta() {
        // Room for 2x2 pixels, an 8x8 image: cropped, rows kept apart.
        let room = cursor_meta_size(2, 2);
        let mut memory = vec![0x55; room + 64];
        CursorSent::default().write(&mut memory[..room], Some(&sample((1, 1), 8, 7)));
        let (w, h) = (word(&memory, 32), word(&memory, 36));
        assert!(w > 0 && h > 0 && w * h <= 4, "{w}x{h}");
        assert_eq!(word(&memory, 40), w * 4);
        assert!(memory[room..].iter().all(|b| *b == 0x55));
        // No room for a bitmap at all: the position alone.
        for room in [28, 40, 47] {
            let mut meta = vec![0x55; room];
            CursorSent::default().write(&mut meta, Some(&sample((5, 6), 8, 7)));
            assert_eq!((word(&meta, 0), word(&meta, 8), word(&meta, 24)), (1, 5, 0));
        }
        // Not even a cursor struct: untouched.
        let mut meta = vec![0x55; 27];
        CursorSent::default().write(&mut meta, Some(&sample((5, 6), 1, 7)));
        assert!(meta.iter().all(|b| *b == 0x55));
    }

    #[test]
    fn areas_crop_out_of_frames() {
        // A 3x2 frame whose pixels count up.
        let frame: Vec<u8> = (0u8..6).flat_map(|p| [p, p, p, 255]).collect();
        let cropped = crop(&frame, (3, 2), (1, 0, 2, 2)).unwrap();
        let firsts: Vec<u8> = cropped.chunks(4).map(|p| p[0]).collect();
        assert_eq!(firsts, [1, 2, 4, 5]);
        assert!(
            crop(&frame, (3, 2), (2, 0, 2, 1)).is_none(),
            "past the edge"
        );
        assert!(crop(&frame, (3, 2), (0, 0, 0, 1)).is_none(), "empty");
    }
}
