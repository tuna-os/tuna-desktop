//! The KMS cursor plane (#1045 step 1, #1931, ADR 0015), behind
//! `TUNA_HW_CURSOR=1`.
//!
//! With the plane the display engine blends the pointer over the scanout:
//! a pointer move is one ioctl, not a repaint and a page flip. The plane is
//! driven with the legacy cursor ioctls on a clone of the DRM fd, beside
//! Smithay's atomic primary-plane state, so that the input thread can move
//! the plane too while the main loop stalls ([`super::cursor_thread`]).
//!
//! All decisions stay here, on the main loop: whether the plane shows the
//! pointer, its image, and what a refusal means. A plane that shows the
//! pointer for good is *armed* for the thread, which only moves it. Every
//! way off the screen disarms it first.
//!
//! The plane shows only a still theme image at its own pixel size on an
//! upright output of any scale ([`placement`]); everything else keeps the
//! composited cursor (`crate::cursor::draw`). The render loop decides per output and
//! frame ([`CursorPlane::present`]) and leaves the pointer sprite out of a
//! frame whose pointer the plane shows. Going back to the composited cursor,
//! the plane stays up until the frame with the sprite is on screen, so the
//! pointer is doubled for at most a frame and never lost. A plane the kernel
//! refuses to hide is moved off the CRTC instead.

use std::ffi::OsStr;
use std::io;

use smithay::backend::allocator::gbm::{GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::Fourcc;
use smithay::backend::drm::{DrmDevice, DrmDeviceFd};
use smithay::reexports::drm::control::{crtc, Device as ControlDevice};
use smithay::reexports::gbm::BufferObject;
use smithay::utils::{Logical, Physical, Point, Rectangle};

use super::cursor_thread::{MovePlane, SharedPlane, SharedPointer, Show};
use crate::cursor::{CursorImage, PlaneImage};

/// Set to `1` to show the pointer on the cursor plane where it can be.
pub const ENV: &str = "TUNA_HW_CURSOR";

/// Whether [`ENV`]'s value turns the plane on: only exactly `1`.
pub fn enabled(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

/// Why an output's pointer is composited instead of on the plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    /// No frame has lit the CRTC in its current mode yet.
    CrtcUnlit,
    /// The pointer is on another output.
    OffOutput,
    Locked,
    /// A tablet tool's own cursor stands in for the pointer.
    TabletTool,
    /// Hidden, or a client's cursor surface.
    NoThemeImage,
    Animated,
    /// Shake to find enlarges the pointer.
    Enlarged,
    Magnifier,
    Hdr,
    /// The renderer tints the cursor (Night Light without a CRTC ramp).
    Tinted,
    OutputScale,
    Transform,
    Mirrored,
    /// The theme has no image of the drawn size; the plane cannot scale.
    ImageScaled,
    TooLarge,
    /// The kernel refused a plane call on this output.
    Refused,
}

impl Fallback {
    /// Its name in the state file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CrtcUnlit => "crtc-unlit",
            Self::OffOutput => "off-output",
            Self::Locked => "locked",
            Self::TabletTool => "tablet-tool",
            Self::NoThemeImage => "no-theme-image",
            Self::Animated => "animated",
            Self::Enlarged => "enlarged",
            Self::Magnifier => "magnifier",
            Self::Hdr => "hdr",
            Self::Tinted => "tinted",
            Self::OutputScale => "output-scale",
            Self::Transform => "transform",
            Self::Mirrored => "mirrored",
            Self::ImageScaled => "image-scaled",
            Self::TooLarge => "too-large",
            Self::Refused => "refused",
        }
    }
}

/// One output's frame, as far as the pointer's placement depends on it.
pub struct Candidate<'a> {
    /// The output, in the global logical space.
    pub output: Rectangle<i32, Logical>,
    pub crtc_lit: bool,
    pub over_output: bool,
    pub locked: bool,
    pub tablet_tool: bool,
    /// The theme image at the output's scale; `None` when hidden or a client
    /// surface.
    pub image: Option<PlaneImage<'a>>,
    /// Shake to find's magnification, 1 at rest.
    pub magnification: f64,
    pub magnifier: bool,
    pub hdr: bool,
    pub tinted: bool,
    pub scale: f64,
    /// DisplayConfig transform, 0 for none.
    pub transform: u32,
    /// A mirror clone, or the leader of one.
    pub mirrored: bool,
}

/// The image to put on a plane of `size` pixels, or why the pointer stays
/// composited.
pub fn placement<'a>(c: &Candidate<'a>, size: (u32, u32)) -> Result<&'a CursorImage, Fallback> {
    let blocked = [
        (!c.crtc_lit, Fallback::CrtcUnlit),
        (!c.over_output, Fallback::OffOutput),
        (c.locked, Fallback::Locked),
        (c.tablet_tool, Fallback::TabletTool),
        (c.magnification != 1.0, Fallback::Enlarged),
        (c.magnifier, Fallback::Magnifier),
        (c.hdr, Fallback::Hdr),
        (c.tinted, Fallback::Tinted),
        (
            !(c.scale.is_finite() && c.scale > 0.0),
            Fallback::OutputScale,
        ),
        (c.transform != 0, Fallback::Transform),
        (c.mirrored, Fallback::Mirrored),
    ];
    if let Some((_, reason)) = blocked.into_iter().find(|(blocked, _)| *blocked) {
        return Err(reason);
    }
    let theme = c.image.ok_or(Fallback::NoThemeImage)?;
    if theme.frames != 1 {
        return Err(Fallback::Animated);
    }
    if !theme.unscaled {
        return Err(Fallback::ImageScaled);
    }
    if theme.image.width > size.0 || theme.image.height > size.1 {
        return Err(Fallback::TooLarge);
    }
    Ok(theme.image)
}

/// Where the image's top-left goes on the CRTC, rounded as the composited
/// element is.
pub(super) fn origin(pointer: Point<f64, Physical>, hotspot: (f64, f64)) -> (i32, i32) {
    let at: Point<f64, Physical> = (pointer.x - hotspot.0, pointer.y - hotspot.1).into();
    let at = at.to_i32_round::<i32>();
    (at.x, at.y)
}

/// `image` at the top left of a transparent buffer of `height` rows of
/// `stride` bytes. `None` when it does not fit.
fn padded(image: &CursorImage, stride: usize, height: usize) -> Option<Vec<u8>> {
    let row = image.width as usize * 4;
    let rows = image.height as usize;
    if row == 0 || row > stride || rows > height || image.pixels.len() != row * rows {
        return None;
    }
    let mut out = vec![0; stride * height];
    for (to, from) in out
        .chunks_exact_mut(stride)
        .zip(image.pixels.chunks_exact(row))
    {
        to[..row].copy_from_slice(from);
    }
    Some(out)
}

/// The kernel's side of one CRTC's cursor.
pub trait Kms {
    type Buffer;
    /// The plane's buffer size.
    fn size(&self) -> (u32, u32);
    fn upload(&self, image: &CursorImage) -> io::Result<Self::Buffer>;
    /// Show `buffer`, or nothing.
    fn set(&self, buffer: Option<&Self::Buffer>, hotspot: (i32, i32)) -> io::Result<()>;
    /// What moves the cursor, for both threads.
    fn mover(&self) -> Box<dyn MovePlane>;
}

/// The legacy cursor ioctls on one CRTC. They hold nothing of GBM, so a
/// clone may cross threads.
#[derive(Clone)]
struct LegacyIoctls {
    fd: DrmDeviceFd,
    crtc: crtc::Handle,
}

// The drm crate deprecates the legacy cursor calls; ADR 0015 chooses them.
#[allow(deprecated)]
impl LegacyIoctls {
    fn set(&self, buffer: Option<&BufferObject<()>>, hotspot: (i32, i32)) -> io::Result<()> {
        // Virtual GPUs place the host's pointer by the hotspot; a driver
        // without cursor_set2 still takes the plain call.
        match self.fd.set_cursor2(self.crtc, buffer, hotspot) {
            Ok(()) => Ok(()),
            Err(_) => self.fd.set_cursor(self.crtc, buffer),
        }
    }

    fn place(&self, position: (i32, i32)) -> io::Result<()> {
        self.fd.move_cursor(self.crtc, position)
    }
}

impl MovePlane for LegacyIoctls {
    fn move_to(&self, position: (i32, i32)) -> io::Result<()> {
        self.place(position)
    }
}

/// The cursor through [`LegacyIoctls`]. The kernel maps them to the CRTC's
/// cursor plane and holds its own reference on the framebuffer it shows.
pub struct LegacyCursor {
    ioctls: LegacyIoctls,
    gbm: GbmDevice<DrmDeviceFd>,
    size: (u32, u32),
}

impl Kms for LegacyCursor {
    type Buffer = BufferObject<()>;

    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn upload(&self, image: &CursorImage) -> io::Result<Self::Buffer> {
        let mut buffer = self.gbm.create_buffer_object::<()>(
            self.size.0,
            self.size.1,
            Fourcc::Argb8888,
            GbmBufferFlags::CURSOR | GbmBufferFlags::WRITE,
        )?;
        let pixels = padded(image, buffer.stride() as usize, self.size.1 as usize)
            .ok_or(io::ErrorKind::InvalidInput)?;
        buffer.write(&pixels)?;
        Ok(buffer)
    }

    fn set(&self, buffer: Option<&Self::Buffer>, hotspot: (i32, i32)) -> io::Result<()> {
        self.ioctls.set(buffer, hotspot)
    }

    fn mover(&self) -> Box<dyn MovePlane> {
        Box::new(self.ioctls.clone())
    }
}

/// One output's cursor plane.
pub struct CursorPlane<K: Kms = LegacyCursor> {
    name: String,
    kms: K,
    /// Where the plane is, shared with the input thread.
    shared: SharedPlane,
    /// The uploaded image and its buffer, kept while the kernel shows it.
    image: Option<(CursorImage, K::Buffer)>,
    /// The plane shows the pointer.
    visible: bool,
    /// The kernel refused to hide the plane, so it may still have an image:
    /// parked off the CRTC, and hidden as soon as the kernel lets us.
    stuck: bool,
    /// Visible only until the composited cursor is on screen.
    retiring: bool,
    refused: bool,
    fallback: Option<Fallback>,
}

impl CursorPlane {
    /// The cursor of `crtc`, when [`ENV`] asks for it, showing `pointer`.
    pub fn from_env(
        name: &str,
        drm: &DrmDevice,
        gbm: &GbmDevice<DrmDeviceFd>,
        crtc: crtc::Handle,
        pointer: &SharedPointer,
    ) -> Option<Self> {
        if !enabled(std::env::var_os(ENV).as_deref()) {
            return None;
        }
        let size = drm.cursor_size();
        Some(Self::new(
            name,
            LegacyCursor {
                ioctls: LegacyIoctls {
                    fd: drm.device_fd().clone(),
                    crtc,
                },
                gbm: gbm.clone(),
                size: (size.w, size.h),
            },
            pointer,
        ))
    }
}

impl<K: Kms> CursorPlane<K> {
    fn new(name: &str, kms: K, pointer: &SharedPointer) -> Self {
        Self {
            name: name.to_owned(),
            shared: pointer.attach(kms.mover()),
            kms,
            image: None,
            visible: false,
            stuck: false,
            retiring: false,
            refused: false,
            fallback: None,
        }
    }

    /// Decide this frame's pointer on the output: true when the plane shows
    /// it, so the frame must leave the sprite out. `pointer` is the main
    /// loop's, `sprite_drawn` whether a composited sprite would touch the
    /// output.
    pub fn present(
        &mut self,
        candidate: &Candidate<'_>,
        pointer: Point<f64, Logical>,
        sprite_drawn: bool,
    ) -> bool {
        self.settle();
        let placed = if self.refused {
            Err(Fallback::Refused)
        } else {
            placement(candidate, self.kms.size())
        };
        let reason = match placed {
            Ok(image) => match self.show(image, pointer, candidate.output, candidate.scale) {
                Ok(()) => {
                    self.fallback = None;
                    self.retiring = false;
                    return true;
                }
                Err(error) => {
                    self.failed("show", &error);
                    Fallback::Refused
                }
            },
            Err(reason) => reason,
        };
        self.fallback = Some(reason);
        if self.visible && sprite_drawn {
            self.retiring = true;
            self.shared.disarm();
        } else {
            self.hide();
        }
        false
    }

    fn show(
        &mut self,
        image: &CursorImage,
        pointer: Point<f64, Logical>,
        output: Rectangle<i32, Logical>,
        scale: f64,
    ) -> io::Result<()> {
        let new_image = self.image.as_ref().is_none_or(|(shown, _)| shown != image);
        let uploaded = new_image.then(|| self.kms.upload(image)).transpose()?;
        let buffer = match &uploaded {
            Some(buffer) => buffer,
            None => &self.image.as_ref().expect("the shown image").1,
        };
        let show = Show {
            pointer,
            output,
            scale,
            hotspot: image.hotspot,
            anew: !self.visible,
        };
        // It moves first: the kernel keeps the position while nothing shows,
        // so the plane never appears where it was last.
        self.shared.show(show, || {
            if self.visible && !new_image {
                return Ok(());
            }
            let hotspot = (image.hotspot.0 as i32, image.hotspot.1 as i32);
            self.kms.set(Some(buffer), hotspot)
        })?;
        self.visible = true;
        // Only now may the buffer the kernel showed before go.
        if let Some(buffer) = uploaded {
            self.image = Some((image.clone(), buffer));
        }
        Ok(())
    }

    /// Take over a move the input thread failed at, as if it had been ours.
    fn settle(&mut self) {
        if let Some(error) = self.shared.take_error() {
            self.failed("move", &error);
            self.hide();
        }
    }

    /// Take the plane away, or try again to when that was refused before.
    /// Either way it no longer counts as showing the pointer: the composited
    /// cursor has it from here.
    fn hide(&mut self) {
        self.retiring = false;
        self.shared.disarm();
        if !self.visible && !self.stuck {
            return;
        }
        self.visible = false;
        match self.kms.set(None, (0, 0)) {
            Ok(()) => self.stuck = false,
            Err(error) => {
                self.failed("hide", &error);
                if error.kind() != io::ErrorKind::PermissionDenied {
                    self.stuck = true;
                    // Out of sight at least, not a second pointer. Refused
                    // too, all that is left is the next frame's retry.
                    let (w, h) = self.kms.size();
                    let _ = self.shared.park((-(w as i32), -(h as i32)));
                }
            }
        }
    }

    /// A plane call failed. Losing the device to another VT is no refusal:
    /// the plane is not ours until [`reclaim`](Self::reclaim).
    fn failed(&mut self, call: &str, error: &io::Error) {
        if error.kind() == io::ErrorKind::PermissionDenied {
            self.visible = false;
            return;
        }
        if !self.refused {
            eprintln!(
                "tuna-compositor: drm: {}: cursor plane {call}: {error}; drawing the cursor",
                self.name
            );
        }
        self.refused = true;
        self.fallback = Some(Fallback::Refused);
    }

    /// The main loop's pointer moved, to `pointer` on this output or
    /// (`None`) off it. The plane goes there and on by the motion the input
    /// thread is ahead.
    pub fn track(&mut self, pointer: Option<Point<f64, Logical>>) {
        self.settle();
        let Some(pointer) = pointer else {
            if self.visible {
                self.hide();
            }
            return;
        };
        if let Err(error) = self.shared.track(pointer) {
            self.failed("move", &error);
            self.hide();
        }
    }

    /// The scanout shows the last frame [`present`](Self::present) decided:
    /// it flipped, or it equals the one already on screen.
    pub fn scanned_out(&mut self) {
        if self.retiring {
            self.hide();
        }
    }

    /// Hide the plane and forget the image: the CRTC is about to be switched
    /// off, change mode or leave the session.
    pub fn reset(&mut self) {
        self.settle();
        self.hide();
        self.image = None;
    }

    /// The session has the device back: whatever another VT's owner left on
    /// the plane goes.
    pub fn reclaim(&mut self) {
        self.settle();
        self.visible = true;
        self.reset();
    }

    /// For the state file. `redacted` (locked) leaves the position out.
    pub fn snapshot(&self, redacted: bool) -> serde_json::Value {
        let position = self.shared.position().filter(|_| self.visible && !redacted);
        serde_json::json!({
            "connector": self.name,
            "in_use": self.visible,
            "position": position.map(|(x, y)| [x, y]),
            "fallback": self.fallback.map(Fallback::as_str),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drm::input_event::{DeviceId, InputRecord, RecordDevice, SourceEvent};
    use std::sync::{Arc, Mutex, MutexGuard};

    #[derive(Debug, Clone, PartialEq)]
    enum Call {
        Upload,
        Show((i32, i32)),
        Hide,
        Move((i32, i32)),
    }

    #[derive(Default)]
    struct Log {
        calls: Vec<Call>,
        error: Option<io::ErrorKind>,
        refused: Vec<Call>,
    }

    /// A kernel double: records the calls it takes, and refuses the next one
    /// or every one of a kind on demand.
    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<Log>>);

    impl Fake {
        fn log(&self) -> MutexGuard<'_, Log> {
            self.0.lock().unwrap()
        }
        fn take(&self) -> Vec<Call> {
            std::mem::take(&mut self.log().calls)
        }
        fn refuse_next(&self, kind: io::ErrorKind) {
            self.log().error = Some(kind);
        }
        fn refuse_always(&self, calls: &[Call]) {
            self.log().refused = calls.to_vec();
        }
        fn call(&self, call: Call) -> io::Result<()> {
            let mut log = self.log();
            if log.refused.contains(&call) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            match log.error.take() {
                Some(kind) => Err(kind.into()),
                None => {
                    log.calls.push(call);
                    Ok(())
                }
            }
        }
    }

    impl Kms for Fake {
        type Buffer = ();
        fn size(&self) -> (u32, u32) {
            (64, 64)
        }
        fn upload(&self, _: &CursorImage) -> io::Result<()> {
            self.call(Call::Upload)
        }
        fn set(&self, buffer: Option<&()>, hotspot: (i32, i32)) -> io::Result<()> {
            self.call(match buffer {
                Some(()) => Call::Show(hotspot),
                None => Call::Hide,
            })
        }
        fn mover(&self) -> Box<dyn MovePlane> {
            Box::new(self.clone())
        }
    }

    impl MovePlane for Fake {
        fn move_to(&self, position: (i32, i32)) -> io::Result<()> {
            self.call(Call::Move(position))
        }
    }

    const OUTPUT: (i32, i32) = (800, 600);

    /// The pointer at (100, 50) on one output.
    fn pointer() -> SharedPointer {
        SharedPointer::new(
            (100.0, 50.0).into(),
            vec![Rectangle::from_size(OUTPUT.into())],
        )
    }

    fn image(width: u32, height: u32, fill: u8) -> CursorImage {
        CursorImage {
            nominal: 24,
            width,
            height,
            hotspot: (4.0, 3.0),
            pixels: vec![fill; (width * height * 4) as usize],
        }
    }

    fn candidate(image: &CursorImage) -> Candidate<'_> {
        Candidate {
            output: Rectangle::from_size(OUTPUT.into()),
            crtc_lit: true,
            over_output: true,
            locked: false,
            tablet_tool: false,
            image: Some(PlaneImage {
                image,
                frames: 1,
                unscaled: true,
            }),
            magnification: 1.0,
            magnifier: false,
            hdr: false,
            tinted: false,
            scale: 1.0,
            transform: 0,
            mirrored: false,
        }
    }

    fn shown() -> (Fake, CursorPlane<Fake>, CursorImage) {
        let (kms, plane, arrow, _) = shared();
        (kms, plane, arrow)
    }

    /// [`shown`], with what the input thread has.
    fn shared() -> (Fake, CursorPlane<Fake>, CursorImage, SharedPointer) {
        let kms = Fake::default();
        let pointer = pointer();
        let mut plane = CursorPlane::new("Virtual-1", kms.clone(), &pointer);
        let arrow = image(24, 24, 1);
        assert!(plane.present(&candidate(&arrow), (100.0, 50.0).into(), true));
        assert_eq!(
            kms.take(),
            [Call::Upload, Call::Move((96, 47)), Call::Show((4, 3))]
        );
        (kms, plane, arrow, pointer)
    }

    fn device() -> RecordDevice {
        RecordDevice {
            id: DeviceId(0),
            touch: false,
        }
    }

    fn relative(x: f64, y: f64) -> SourceEvent {
        SourceEvent::Input(InputRecord::RelativeMotion {
            device: device(),
            delta: (x, y).into(),
            delta_unaccel: (x, y).into(),
            time: 0,
        })
    }

    fn absolute() -> SourceEvent {
        SourceEvent::Input(InputRecord::AbsoluteMotion {
            device: device(),
            norm: (0.5, 0.5),
            time: 0,
        })
    }

    /// The main loop's side of one relative motion, as the DRM backend does it.
    fn main_takes(pointer: &SharedPointer, at: &mut Point<f64, Logical>, x: f64, y: f64) {
        pointer.take_motion();
        *at = crate::drm::clamp_to_outputs(
            *at + Point::from((x, y)),
            &[Rectangle::from_size(OUTPUT.into())],
        );
        pointer.resync(*at);
    }

    #[test]
    fn cursor_plane_follows_the_input_thread_while_the_main_loop_does_nothing() {
        let (kms, _plane, _, pointer) = shared();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                // One move for a batch, however many motions it has.
                pointer.follow(&[relative(3.0, 0.0), relative(4.0, 5.0)]);
                pointer.follow(&[relative(-1.0, 0.0)]);
                // Less than a pixel is no move.
                pointer.follow(&[relative(0.1, 0.0)]);
            });
        });
        assert_eq!(kms.take(), [Call::Move((103, 52)), Call::Move((102, 52))]);
    }

    #[test]
    fn cursor_plane_is_not_pulled_back_by_a_main_loop_that_is_behind() {
        let (kms, mut plane, arrow, pointer) = shared();
        pointer.follow(&[relative(10.0, 0.0), relative(0.0, 10.0), relative(5.5, 5.5)]);
        assert_eq!(kms.take(), [Call::Move((112, 63))]);
        // Neither a pointer move, a frame nor a new image rewinds it.
        plane.track(Some((100.0, 50.0).into()));
        assert!(plane.present(&candidate(&arrow), (100.0, 50.0).into(), true));
        assert_eq!(kms.take(), []);
        let hand = image(24, 24, 2);
        assert!(plane.present(&candidate(&hand), (100.0, 50.0).into(), true));
        assert_eq!(kms.take(), [Call::Upload, Call::Show((4, 3))]);
        let mut at = (100.0, 50.0).into();
        for (x, y) in [(10.0, 0.0), (0.0, 10.0), (5.5, 5.5)] {
            // Not between taking an entry and acting on it either.
            pointer.take_motion();
            pointer.follow(&[relative(0.0, 0.0)]);
            at += Point::from((x, y));
            pointer.resync(at);
            plane.track(Some(at));
            assert_eq!(kms.take(), [], "nothing is counted twice");
        }
        for _ in 0..3 {
            pointer.take_motion();
        }
        assert_eq!(at, (115.5, 65.5).into());
        assert_eq!(pointer.position(), at, "both sides agree exactly");
        // A main loop that decides otherwise (a warp) wins, queue or not.
        pointer.follow(&[relative(1.0, 1.0)]);
        plane.track(Some((200.0, 100.0).into()));
        assert_eq!(kms.take().last(), Some(&Call::Move((197, 98))));
    }

    #[test]
    fn cursor_plane_clamps_queued_motion_at_an_edge_as_the_main_loop_does() {
        let (kms, mut plane, _, pointer) = shared();
        let deltas = [(-150.0, 0.0), (30.0, -80.25), (-10.5, 7.0)];
        pointer.follow(&deltas.map(|(x, y)| relative(x, y)));
        let ahead = pointer.position();
        assert_eq!(ahead, (19.5, 7.0).into(), "each motion clamped by itself");
        assert_eq!(kms.take(), [Call::Move((16, 4))]);
        let mut at = (100.0, 50.0).into();
        for (x, y) in deltas {
            main_takes(&pointer, &mut at, x, y);
            plane.track(Some(at));
        }
        assert_eq!(at, ahead);
        assert_eq!(kms.take(), []);
    }

    #[test]
    fn cursor_plane_is_the_main_loops_alone_while_the_pointer_is_constrained() {
        let (kms, mut plane, _, pointer) = shared();
        pointer.follow(&[relative(10.0, 0.0)]);
        assert_eq!(kms.take(), [Call::Move((106, 47))]);
        pointer.set_constrained(true);
        pointer.follow(&[relative(20.0, 0.0), relative(1.0, 0.0)]);
        assert_eq!(kms.take(), []);
        // The main loop holds the pointer, and takes what it is sent.
        plane.track(Some((100.0, 50.0).into()));
        assert_eq!(kms.take(), [Call::Move((96, 47))]);
        pointer.take_motion();
        pointer.take_motion();
        assert_eq!(pointer.position(), (100.0, 50.0).into());
        // Released with one motion still under way: that one counts, once.
        pointer.set_constrained(false);
        assert_eq!(pointer.position(), (101.0, 50.0).into());
        let mut at = (100.0, 50.0).into();
        main_takes(&pointer, &mut at, 1.0, 0.0);
        assert_eq!(pointer.position(), at);
        pointer.follow(&[relative(2.0, 0.0)]);
        main_takes(&pointer, &mut at, 2.0, 0.0);
        assert_eq!(pointer.position(), (103.0, 50.0).into());
    }

    #[test]
    fn cursor_plane_waits_for_the_main_loop_at_an_absolute_motion() {
        let (kms, mut plane, _, pointer) = shared();
        pointer.follow(&[relative(10.0, 0.0), absolute(), relative(1.0, 2.0)]);
        pointer.follow(&[relative(1.0, 0.0)]);
        assert_eq!(kms.take(), [Call::Move((106, 47))]);
        let mut at = (100.0, 50.0).into();
        main_takes(&pointer, &mut at, 10.0, 0.0);
        // The entry is gone, the position it led to not known yet.
        pointer.take_motion();
        pointer.follow(&[relative(1.0, 0.0)]);
        assert_eq!(kms.take(), []);
        pointer.resync((400.0, 300.0).into());
        plane.track(Some((400.0, 300.0).into()));
        assert_eq!(kms.take(), [Call::Move((399, 299))], "and on from there");
    }

    #[test]
    fn cursor_plane_that_is_leaving_or_gone_is_never_moved_by_the_input_thread() {
        type Leave = fn(&mut CursorPlane<Fake>, &CursorImage);
        let ways: [(&str, Leave); 5] = [
            ("the sprite takes over", |plane, arrow| {
                let mut c = candidate(arrow);
                c.magnification = 2.0;
                assert!(!plane.present(&c, (100.0, 50.0).into(), true));
            }),
            ("hidden", |plane, arrow| {
                let mut c = candidate(arrow);
                c.image = None;
                assert!(!plane.present(&c, (100.0, 50.0).into(), false));
            }),
            ("off the output", |plane, _| plane.track(None)),
            ("the CRTC goes off", |plane, _| plane.reset()),
            ("back from another VT", |plane, _| plane.reclaim()),
        ];
        for (way, leave) in ways {
            let (kms, mut plane, arrow, pointer) = shared();
            leave(&mut plane, &arrow);
            kms.take();
            pointer.follow(&[relative(10.0, 0.0)]);
            assert_eq!(kms.take(), [], "{way}");
            // Shown again, it is where the thread has the pointer by now.
            plane.scanned_out();
            assert!(plane.present(&candidate(&arrow), (100.0, 50.0).into(), true));
            assert!(kms.take().contains(&Call::Move((106, 47))), "{way}");
            pointer.follow(&[relative(1.0, 0.0)]);
            assert_eq!(kms.take(), [Call::Move((107, 47))], "{way}");
        }
        let (kms, plane, _, pointer) = shared();
        drop(plane);
        pointer.follow(&[relative(10.0, 0.0)]);
        assert_eq!(kms.take(), [], "unplugged");
    }

    #[test]
    fn cursor_plane_move_the_input_thread_is_refused_falls_back_for_good() {
        let (kms, mut plane, arrow, pointer) = shared();
        kms.refuse_next(io::ErrorKind::InvalidInput);
        pointer.follow(&[relative(10.0, 0.0)]);
        pointer.follow(&[relative(10.0, 0.0)]);
        assert_eq!(kms.take(), [], "the thread stops, the main loop decides");
        plane.track(Some((100.0, 50.0).into()));
        assert_eq!(kms.take(), [Call::Hide]);
        assert!(!plane.present(&candidate(&arrow), (100.0, 50.0).into(), true));
        assert_eq!(plane.snapshot(false)["fallback"], "refused");
        // A frame may come first.
        let (kms, mut plane, arrow, pointer) = shared();
        kms.refuse_next(io::ErrorKind::InvalidInput);
        pointer.follow(&[relative(10.0, 0.0)]);
        assert!(!plane.present(&candidate(&arrow), (100.0, 50.0).into(), true));
        assert_eq!(kms.take(), [Call::Hide]);
    }

    #[test]
    fn cursor_plane_move_after_the_vt_is_lost_is_no_refusal() {
        let (kms, mut plane, arrow, pointer) = shared();
        kms.refuse_next(io::ErrorKind::PermissionDenied);
        pointer.follow(&[relative(10.0, 0.0)]);
        plane.reset();
        assert_eq!(kms.take(), [], "the plane is another VT's");
        plane.reclaim();
        assert!(plane.present(&candidate(&arrow), (110.0, 50.0).into(), true));
        assert_eq!(plane.snapshot(false)["in_use"], true);
    }

    #[test]
    fn cursor_plane_holds_at_the_edge_when_the_pointer_leaves_its_output() {
        let kms = Fake::default();
        let left = Rectangle::from_size(OUTPUT.into());
        let right = Rectangle::new((800, 0).into(), OUTPUT.into());
        let pointer = SharedPointer::new((850.0, 50.0).into(), vec![left, right]);
        let mut plane = CursorPlane::new("Virtual-2", kms.clone(), &pointer);
        let arrow = image(24, 24, 1);
        let mut c = candidate(&arrow);
        c.output = right;
        assert!(plane.present(&c, (850.0, 50.0).into(), true));
        assert!(kms.take().contains(&Call::Move((46, 47))));
        pointer.follow(&[relative(-100.0, 10.0)]);
        assert_eq!(pointer.position(), (750.0, 60.0).into());
        assert_eq!(kms.take(), [Call::Move((-4, 57))], "at x = 0, still shown");
        // The main loop catches up and moves the pointer over.
        pointer.take_motion();
        pointer.resync((750.0, 60.0).into());
        plane.track(None);
        assert_eq!(kms.take(), [Call::Hide]);
    }

    #[test]
    fn cursor_plane_is_placed_in_physical_pixels_at_every_output_scale() {
        // Where it appears at (10, 20) on the output, where the input
        // thread's 100,50 logical px take it, and where the right and
        // bottom edges hold it. The hotspot is (4, 3) image pixels.
        for (scale, shown, moved, edge) in [
            (2.0, (16, 37), (216, 137), (1594, 1195)),
            (1.5, (11, 27), (161, 102), (1195, 896)),
            (1.25, (9, 22), (134, 85), (995, 746)),
        ] {
            let kms = Fake::default();
            let output = Rectangle::new((800, 100).into(), OUTPUT.into());
            let pointer = SharedPointer::new((810.0, 120.0).into(), vec![output]);
            let mut plane = CursorPlane::new("Virtual-1", kms.clone(), &pointer);
            let arrow = image(24, 24, 1);
            let mut c = candidate(&arrow);
            c.output = output;
            c.scale = scale;
            assert!(plane.present(&c, (810.0, 120.0).into(), true), "{scale}");
            assert_eq!(
                kms.take(),
                [Call::Upload, Call::Move(shown), Call::Show((4, 3))],
                "{scale}"
            );
            pointer.follow(&[relative(100.0, 50.0)]);
            assert_eq!(kms.take(), [Call::Move(moved)], "{scale}: the thread");
            plane.track(Some((810.0, 120.0).into()));
            assert_eq!(kms.take(), [], "{scale}: the main loop is behind");
            pointer.follow(&[relative(5000.0, 5000.0)]);
            assert_eq!(kms.take(), [Call::Move(edge)], "{scale}: the edges");
        }
    }

    #[test]
    fn cursor_plane_is_placed_anew_when_the_output_scale_changes() {
        let (kms, mut plane, arrow, pointer) = shared();
        let mut c = candidate(&arrow);
        c.scale = 2.0;
        c.output = Rectangle::from_size((400, 300).into());
        assert!(plane.present(&c, (100.0, 50.0).into(), true));
        assert_eq!(kms.take(), [Call::Move((196, 97))]);
        pointer.follow(&[relative(1.0, 1.0)]);
        assert_eq!(kms.take(), [Call::Move((198, 99))]);
    }

    #[test]
    fn cursor_plane_is_off_unless_the_flag_is_exactly_one() {
        assert!(enabled(Some(OsStr::new("1"))));
        for value in [None, Some(""), Some("0"), Some("true"), Some("11")] {
            assert!(!enabled(value.map(OsStr::new)), "{value:?}");
        }
    }

    #[test]
    fn cursor_plane_takes_only_a_still_unscaled_theme_image_on_a_plain_output() {
        type Change = fn(&mut Candidate<'_>);
        let arrow = image(24, 24, 1);
        assert_eq!(placement(&candidate(&arrow), (64, 64)), Ok(&arrow));
        let cases: [(Change, Fallback); 17] = [
            (|c| c.crtc_lit = false, Fallback::CrtcUnlit),
            (|c| c.over_output = false, Fallback::OffOutput),
            (|c| c.locked = true, Fallback::Locked),
            (|c| c.tablet_tool = true, Fallback::TabletTool),
            (|c| c.image = None, Fallback::NoThemeImage),
            (|c| c.image.as_mut().unwrap().frames = 2, Fallback::Animated),
            (|c| c.magnification = 1.5, Fallback::Enlarged),
            (|c| c.magnifier = true, Fallback::Magnifier),
            (|c| c.hdr = true, Fallback::Hdr),
            (|c| c.tinted = true, Fallback::Tinted),
            (|c| c.scale = 0.0, Fallback::OutputScale),
            (|c| c.scale = -1.0, Fallback::OutputScale),
            (|c| c.scale = f64::NAN, Fallback::OutputScale),
            (|c| c.scale = f64::INFINITY, Fallback::OutputScale),
            (|c| c.transform = 1, Fallback::Transform),
            (|c| c.mirrored = true, Fallback::Mirrored),
            (
                |c| c.image.as_mut().unwrap().unscaled = false,
                Fallback::ImageScaled,
            ),
        ];
        for (change, expected) in cases {
            let mut c = candidate(&arrow);
            change(&mut c);
            assert_eq!(placement(&c, (64, 64)), Err(expected));
        }
        for scale in [1.25, 1.5, 2.0] {
            let mut c = candidate(&arrow);
            c.scale = scale;
            assert_eq!(placement(&c, (64, 64)), Ok(&arrow), "{scale}");
            c.image.as_mut().unwrap().unscaled = false;
            assert_eq!(placement(&c, (64, 64)), Err(Fallback::ImageScaled));
        }
        let exact = image(64, 64, 1);
        assert_eq!(placement(&candidate(&exact), (64, 64)), Ok(&exact));
        for big in [image(65, 10, 1), image(10, 65, 1)] {
            assert_eq!(
                placement(&candidate(&big), (64, 64)),
                Err(Fallback::TooLarge)
            );
        }
    }

    #[test]
    fn cursor_plane_image_is_padded_with_transparency_to_the_stride() {
        let two = image(2, 2, 9);
        let mut want = vec![0; 12 * 3];
        want[..8].fill(9);
        want[12..20].fill(9);
        assert_eq!(padded(&two, 12, 3), Some(want));
        assert_eq!(padded(&two, 4, 3), None, "wider than a row");
        assert_eq!(padded(&two, 12, 1), None, "taller than the buffer");
        let mut short = two.clone();
        short.pixels.pop();
        assert_eq!(padded(&short, 12, 3), None, "truncated pixels");
    }

    #[test]
    fn cursor_plane_moves_without_upload_and_only_on_a_new_position() {
        let (kms, mut plane, arrow) = shown();
        plane.track(Some((110.4, 50.0).into()));
        plane.track(Some((110.4, 50.0).into()));
        plane.track(Some((0.0, 0.0).into()));
        assert_eq!(kms.take(), [Call::Move((106, 47)), Call::Move((-4, -3))]);
        // The next render with the same image adds nothing.
        assert!(plane.present(&candidate(&arrow), (0.0, 0.0).into(), true));
        assert_eq!(kms.take(), []);
        // A new image is uploaded and shown once.
        let hand = image(24, 24, 2);
        assert!(plane.present(&candidate(&hand), (0.0, 0.0).into(), true));
        assert_eq!(kms.take(), [Call::Upload, Call::Show((4, 3))]);
    }

    #[test]
    fn cursor_plane_hides_when_the_pointer_leaves_and_returns_without_upload() {
        let (kms, mut plane, arrow) = shown();
        plane.track(None);
        plane.track(None);
        assert_eq!(kms.take(), [Call::Hide]);
        // A hidden plane is not moved; the next render shows it again.
        plane.track(Some((10.0, 10.0).into()));
        assert_eq!(kms.take(), []);
        assert!(plane.present(&candidate(&arrow), (10.0, 10.0).into(), true));
        assert_eq!(kms.take(), [Call::Move((6, 7)), Call::Show((4, 3))]);
    }

    #[test]
    fn cursor_plane_stays_until_the_composited_cursor_is_on_screen() {
        let (kms, mut plane, arrow) = shown();
        let mut c = candidate(&arrow);
        c.magnification = 2.0;
        assert!(!plane.present(&c, (100.0, 50.0).into(), true));
        assert_eq!(kms.take(), [], "no gap before the sprite is scanned out");
        plane.track(Some((120.0, 50.0).into()));
        assert_eq!(kms.take(), [], "the sprite owns the pointer now");
        plane.scanned_out();
        plane.scanned_out();
        assert_eq!(kms.take(), [Call::Hide], "never doubled for longer");
        // Back to the plane before the flip: it simply stays.
        assert!(plane.present(&candidate(&arrow), (100.0, 50.0).into(), true));
        kms.take();
        assert!(!plane.present(&c, (100.0, 50.0).into(), true));
        assert!(plane.present(&candidate(&arrow), (100.0, 50.0).into(), true));
        plane.scanned_out();
        assert_eq!(kms.take(), []);
    }

    #[test]
    fn cursor_plane_goes_at_once_when_no_sprite_replaces_it() {
        let (kms, mut plane, arrow) = shown();
        let mut c = candidate(&arrow);
        c.image = None;
        assert!(!plane.present(&c, (100.0, 50.0).into(), false));
        assert_eq!(kms.take(), [Call::Hide]);
    }

    #[test]
    fn cursor_plane_refusal_falls_back_to_the_composited_cursor_for_good() {
        // Refused while appearing.
        let kms = Fake::default();
        let mut plane = CursorPlane::new("Virtual-1", kms.clone(), &pointer());
        let arrow = image(24, 24, 1);
        kms.refuse_next(io::ErrorKind::InvalidInput);
        assert!(!plane.present(&candidate(&arrow), (1.0, 1.0).into(), true));
        assert!(!plane.present(&candidate(&arrow), (1.0, 1.0).into(), true));
        assert_eq!(kms.take(), []);
        assert_eq!(plane.snapshot(false)["fallback"], "refused");
        // Refused while moving: the plane goes, the next frame has the sprite.
        let (kms, mut plane, arrow) = shown();
        kms.refuse_next(io::ErrorKind::InvalidInput);
        plane.track(Some((5.0, 5.0).into()));
        assert_eq!(kms.take(), [Call::Hide]);
        assert!(!plane.present(&candidate(&arrow), (5.0, 5.0).into(), true));
        assert_eq!(kms.take(), []);
    }

    /// Off every CRTC: the fake plane is 64x64.
    const PARKED: Call = Call::Move((-64, -64));

    #[test]
    fn cursor_plane_that_cannot_be_hidden_is_parked_and_never_doubles_the_sprite() {
        type Leave = fn(&mut CursorPlane<Fake>, &Fake, &CursorImage);
        let ways: [(&str, Leave); 5] = [
            ("the sprite's frame is on screen", |plane, kms, arrow| {
                let mut c = candidate(arrow);
                c.magnification = 2.0;
                assert!(!plane.present(&c, (100.0, 50.0).into(), true));
                assert_eq!(kms.take(), []);
                plane.scanned_out();
            }),
            ("no sprite replaces it", |plane, _, arrow| {
                let mut c = candidate(arrow);
                c.image = None;
                assert!(!plane.present(&c, (100.0, 50.0).into(), false));
            }),
            ("the pointer left", |plane, _, _| plane.track(None)),
            ("a move was refused", |plane, kms, _| {
                kms.refuse_next(io::ErrorKind::InvalidInput);
                plane.track(Some((5.0, 5.0).into()));
            }),
            ("the CRTC goes off", |plane, _, _| plane.reset()),
        ];
        for (way, leave) in ways {
            let (kms, mut plane, arrow) = shown();
            kms.refuse_always(&[Call::Hide]);
            leave(&mut plane, &kms, &arrow);
            assert_eq!(kms.take(), [PARKED], "{way}");
            let state = plane.snapshot(false);
            assert_eq!(state["in_use"], false, "{way}");
            assert!(state["position"].is_null(), "{way}");
            // The sprite has the pointer from here on; the plane stays away.
            plane.track(Some((20.0, 20.0).into()));
            assert!(!plane.present(&candidate(&arrow), (20.0, 20.0).into(), true));
            plane.scanned_out();
            assert!(
                kms.take().iter().all(|call| *call == PARKED),
                "{way}: the plane came back"
            );
            // Each frame tries again to hide it, until the kernel does.
            kms.refuse_always(&[]);
            assert!(!plane.present(&candidate(&arrow), (20.0, 20.0).into(), true));
            assert!(!plane.present(&candidate(&arrow), (20.0, 20.0).into(), true));
            assert_eq!(kms.take(), [Call::Hide], "{way}");
            assert_eq!(plane.snapshot(false)["fallback"], "refused", "{way}");
        }
    }

    #[test]
    fn cursor_plane_that_can_be_neither_hidden_nor_parked_is_retried() {
        let (kms, mut plane, arrow) = shown();
        kms.refuse_always(&[Call::Hide, PARKED]);
        plane.track(None);
        assert!(!plane.present(&candidate(&arrow), (20.0, 20.0).into(), true));
        assert_eq!(kms.take(), []);
        assert_eq!(plane.snapshot(false)["in_use"], false);
        // Parking alone works again, then hiding does.
        kms.refuse_always(&[Call::Hide]);
        assert!(!plane.present(&candidate(&arrow), (20.0, 20.0).into(), true));
        assert_eq!(kms.take(), [PARKED]);
        kms.refuse_always(&[]);
        plane.reset();
        plane.reset();
        assert_eq!(kms.take(), [Call::Hide]);
    }

    #[test]
    fn cursor_plane_another_vt_left_is_parked_when_it_cannot_be_hidden() {
        let (kms, mut plane, arrow) = shown();
        kms.refuse_next(io::ErrorKind::PermissionDenied);
        plane.reset();
        kms.refuse_always(&[Call::Hide]);
        plane.reclaim();
        assert_eq!(kms.take(), [PARKED]);
        kms.refuse_always(&[]);
        assert!(!plane.present(&candidate(&arrow), (1.0, 1.0).into(), true));
        assert_eq!(kms.take(), [Call::Hide]);
    }

    #[test]
    fn cursor_plane_survives_losing_the_device_to_another_vt() {
        let (kms, mut plane, arrow) = shown();
        // libseat has revoked the device before the pause is reported.
        kms.refuse_next(io::ErrorKind::PermissionDenied);
        plane.reset();
        assert_eq!(kms.take(), []);
        plane.reclaim();
        assert_eq!(kms.take(), [Call::Hide], "the other VT's cursor goes");
        assert!(plane.present(&candidate(&arrow), (100.0, 50.0).into(), true));
        assert_eq!(
            kms.take(),
            [Call::Upload, Call::Move((96, 47)), Call::Show((4, 3))]
        );
    }

    #[test]
    fn cursor_plane_reset_hides_and_uploads_again() {
        let (kms, mut plane, arrow) = shown();
        plane.reset();
        plane.reset();
        assert_eq!(kms.take(), [Call::Hide]);
        assert!(plane.present(&candidate(&arrow), (100.0, 50.0).into(), true));
        assert_eq!(kms.take().first(), Some(&Call::Upload));
    }

    #[test]
    fn cursor_plane_snapshot_reports_use_and_position_but_not_while_locked() {
        let (_, mut plane, arrow) = shown();
        let state = plane.snapshot(false);
        assert_eq!(state["connector"], "Virtual-1");
        assert_eq!(state["in_use"], true);
        assert_eq!(state["position"], serde_json::json!([96, 47]));
        assert!(state["fallback"].is_null());
        assert!(plane.snapshot(true)["position"].is_null());
        let mut c = candidate(&arrow);
        c.locked = true;
        assert!(!plane.present(&c, (100.0, 50.0).into(), false));
        let state = plane.snapshot(true);
        assert_eq!(state["in_use"], false);
        assert_eq!(state["fallback"], "locked");
    }
}
