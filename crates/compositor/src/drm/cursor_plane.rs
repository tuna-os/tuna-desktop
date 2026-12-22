//! The KMS cursor plane (#1045 step 1, #1931, ADR 0015), behind
//! `TUNA_HW_CURSOR=1`.
//!
//! With the plane the display engine blends the pointer over the scanout:
//! a pointer move is one ioctl, not a repaint and a page flip. The plane is
//! driven with the legacy cursor ioctls on a clone of the DRM fd, beside
//! Smithay's atomic primary-plane state, so that a cursor thread can issue
//! the same calls later.
//!
//! The plane shows only a still theme image at its own size on an upright
//! output at scale 1 ([`placement`]); everything else keeps the composited
//! cursor (`crate::cursor::draw`). The render loop decides per output and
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
use smithay::utils::{Physical, Point};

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
    pub crtc_lit: bool,
    pub over_output: bool,
    pub locked: bool,
    pub tablet_tool: bool,
    /// The theme image at scale 1; `None` when hidden or a client surface.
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
        (c.scale != 1.0, Fallback::OutputScale),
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
fn origin(pointer: Point<f64, Physical>, hotspot: (f64, f64)) -> (i32, i32) {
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
    fn move_to(&self, position: (i32, i32)) -> io::Result<()>;
}

/// The legacy cursor ioctls. The kernel maps them to the CRTC's cursor
/// plane and holds its own reference on the framebuffer it shows.
pub struct LegacyCursor {
    fd: DrmDeviceFd,
    gbm: GbmDevice<DrmDeviceFd>,
    crtc: crtc::Handle,
    size: (u32, u32),
}

// The drm crate deprecates the legacy cursor calls; ADR 0015 chooses them.
#[allow(deprecated)]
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
        // Virtual GPUs place the host's pointer by the hotspot; a driver
        // without cursor_set2 still takes the plain call.
        match self.fd.set_cursor2(self.crtc, buffer, hotspot) {
            Ok(()) => Ok(()),
            Err(_) => self.fd.set_cursor(self.crtc, buffer),
        }
    }

    fn move_to(&self, position: (i32, i32)) -> io::Result<()> {
        self.fd.move_cursor(self.crtc, position)
    }
}

/// One output's cursor plane.
pub struct CursorPlane<K: Kms = LegacyCursor> {
    name: String,
    kms: K,
    /// The uploaded image and its buffer, kept while the kernel shows it.
    image: Option<(CursorImage, K::Buffer)>,
    /// The plane shows the pointer.
    visible: bool,
    /// The kernel refused to hide the plane, so it may still have an image:
    /// parked off the CRTC, and hidden as soon as the kernel lets us.
    stuck: bool,
    /// Visible only until the composited cursor is on screen.
    retiring: bool,
    /// Last committed top-left on the CRTC.
    position: Option<(i32, i32)>,
    refused: bool,
    fallback: Option<Fallback>,
}

impl CursorPlane {
    /// The cursor of `crtc`, when [`ENV`] asks for it.
    pub fn from_env(
        name: &str,
        drm: &DrmDevice,
        gbm: &GbmDevice<DrmDeviceFd>,
        crtc: crtc::Handle,
    ) -> Option<Self> {
        if !enabled(std::env::var_os(ENV).as_deref()) {
            return None;
        }
        let size = drm.cursor_size();
        Some(Self::new(
            name,
            LegacyCursor {
                fd: drm.device_fd().clone(),
                gbm: gbm.clone(),
                crtc,
                size: (size.w, size.h),
            },
        ))
    }
}

impl<K: Kms> CursorPlane<K> {
    fn new(name: &str, kms: K) -> Self {
        Self {
            name: name.to_owned(),
            kms,
            image: None,
            visible: false,
            stuck: false,
            retiring: false,
            position: None,
            refused: false,
            fallback: None,
        }
    }

    /// Decide this frame's pointer on the output: true when the plane shows
    /// it, so the frame must leave the sprite out. `pointer` is relative to
    /// the output, `sprite_drawn` whether a composited sprite would touch it.
    pub fn present(
        &mut self,
        candidate: &Candidate<'_>,
        pointer: Point<f64, Physical>,
        sprite_drawn: bool,
    ) -> bool {
        let placed = if self.refused {
            Err(Fallback::Refused)
        } else {
            placement(candidate, self.kms.size())
        };
        let reason = match placed {
            Ok(image) => match self.show(image, pointer) {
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
        } else {
            self.hide();
        }
        false
    }

    fn show(&mut self, image: &CursorImage, pointer: Point<f64, Physical>) -> io::Result<()> {
        let new_image = self.image.as_ref().is_none_or(|(shown, _)| shown != image);
        let uploaded = new_image.then(|| self.kms.upload(image)).transpose()?;
        // Move first: the kernel keeps the position while nothing shows, so
        // the plane never appears where it was last.
        let position = origin(pointer, image.hotspot);
        if !self.visible || self.position != Some(position) {
            self.kms.move_to(position)?;
            self.position = Some(position);
        }
        if !self.visible || new_image {
            let buffer = match &uploaded {
                Some(buffer) => buffer,
                None => &self.image.as_ref().expect("the shown image").1,
            };
            let hotspot = (image.hotspot.0 as i32, image.hotspot.1 as i32);
            self.kms.set(Some(buffer), hotspot)?;
            self.visible = true;
        }
        // Only now may the buffer the kernel showed before go.
        if let Some(buffer) = uploaded {
            self.image = Some((image.clone(), buffer));
        }
        Ok(())
    }

    /// Take the plane away, or try again to when that was refused before.
    /// Either way it no longer counts as showing the pointer: the composited
    /// cursor has it from here.
    fn hide(&mut self) {
        self.retiring = false;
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
                    let _ = self.kms.move_to((-(w as i32), -(h as i32)));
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

    /// The pointer moved, to `pointer` on this output or (`None`) off it.
    pub fn track(&mut self, pointer: Option<Point<f64, Physical>>) {
        if !self.visible {
            return;
        }
        let Some(pointer) = pointer else {
            self.hide();
            return;
        };
        let Some((image, _)) = self.image.as_ref().filter(|_| !self.retiring) else {
            return;
        };
        let position = origin(pointer, image.hotspot);
        if self.position == Some(position) {
            return;
        }
        match self.kms.move_to(position) {
            Ok(()) => self.position = Some(position),
            Err(error) => {
                self.failed("move", &error);
                self.hide();
            }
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
        self.hide();
        self.image = None;
        self.position = None;
    }

    /// The session has the device back: whatever another VT's owner left on
    /// the plane goes.
    pub fn reclaim(&mut self) {
        self.visible = true;
        self.reset();
    }

    /// For the state file. `redacted` (locked) leaves the position out.
    pub fn snapshot(&self, redacted: bool) -> serde_json::Value {
        let position = self.position.filter(|_| self.visible && !redacted);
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
    use std::cell::RefCell;
    use std::rc::Rc;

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
    struct Fake(Rc<RefCell<Log>>);

    impl Fake {
        fn take(&self) -> Vec<Call> {
            std::mem::take(&mut self.0.borrow_mut().calls)
        }
        fn refuse_next(&self, kind: io::ErrorKind) {
            self.0.borrow_mut().error = Some(kind);
        }
        fn refuse_always(&self, calls: &[Call]) {
            self.0.borrow_mut().refused = calls.to_vec();
        }
        fn call(&self, call: Call) -> io::Result<()> {
            let mut log = self.0.borrow_mut();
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
        fn move_to(&self, position: (i32, i32)) -> io::Result<()> {
            self.call(Call::Move(position))
        }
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
        let kms = Fake::default();
        let mut plane = CursorPlane::new("Virtual-1", kms.clone());
        let arrow = image(24, 24, 1);
        assert!(plane.present(&candidate(&arrow), (100.0, 50.0).into(), true));
        assert_eq!(
            kms.take(),
            [Call::Upload, Call::Move((96, 47)), Call::Show((4, 3))]
        );
        (kms, plane, arrow)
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
        let cases: [(Change, Fallback); 15] = [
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
            (|c| c.scale = 1.25, Fallback::OutputScale),
            (|c| c.scale = 2.0, Fallback::OutputScale),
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
        let mut plane = CursorPlane::new("Virtual-1", kms.clone());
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
