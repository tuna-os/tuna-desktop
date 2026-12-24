//! Direct scanout of a fullscreen client buffer (#1045 step 2), behind
//! `TUNA_DIRECT_SCANOUT=1`.
//!
//! When the only thing an output shows is one opaque client buffer of the
//! mode's own size, the primary plane can read that buffer itself: no GLES
//! pass and no copy. [`plan`] decides that from the frame's signature, the
//! kernel's atomic test decides whether the plane takes the buffer, and
//! everything else is composited as before. The commit goes through the
//! output's `GbmBufferedSurface`, so page flips, presentation feedback and
//! frame callbacks are those of any other frame. The client gets its buffer
//! back only after another one replaced it on the plane. A surface may ask
//! for an async flip instead ([`super::async_flip`]).
//!
//! A composited pointer is part of the frame, so an output with one is
//! composited: direct scanout needs a hidden pointer, one on another output
//! or one on the cursor plane ([`super::cursor_plane`]).

use std::ffi::OsStr;

use smithay::backend::allocator::{Buffer as _, Format, Modifier};
use smithay::backend::drm::gbm::{framebuffer_from_dmabuf, GbmFramebuffer};
use smithay::backend::renderer::{
    element::{Element, Id, RenderElement, UnderlyingStorage},
    gles::GlesRenderer,
    utils::Buffer,
};
use smithay::utils::Rectangle;

use super::async_flip::Flip;
use crate::native_repaint::FrameSignature;
use crate::scaled_surface::ScaledSurface;

/// Set to `1` to scan out fullscreen client buffers where possible.
pub const ENV: &str = "TUNA_DIRECT_SCANOUT";

/// Why an output's frame is composited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    /// No frame has lit the CRTC in its current configuration yet.
    CrtcUnlit,
    Locked,
    Magnifier,
    /// The frame blends in FP16 and is encoded for a BT.2100 monitor.
    Hdr,
    /// The renderer tints the frame (Night Light without a CRTC ramp,
    /// colour filters, the screen-time grayscale).
    Tinted,
    /// The shield fades the frame to black.
    Blanking,
    Transform,
    /// More than one surface shows, or the one that does is not opaque,
    /// upright and exactly as large as the output.
    NotFullscreen,
    /// The surface's colours are converted for the output.
    ColorManaged,
    /// Dimmed, clipped or shared memory: no whole client dmabuf.
    NoDmabuf,
    /// The buffer is cropped, scaled, upside down, YUV or of an unnamed
    /// layout.
    Buffer,
    /// The kernel does not scan out this kind of buffer here.
    Refused,
}

/// What rules direct scanout out besides the frame's own elements.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Conditions {
    pub crtc_lit: bool,
    pub magnifier: bool,
    pub hdr: bool,
    pub tinted: bool,
}

/// Whether the topmost element of `signature`'s pass `scene` is all the
/// output shows and may replace the frame.
pub(crate) fn plan(
    c: Conditions,
    signature: &FrameSignature,
    scene: usize,
) -> Result<(), Fallback> {
    let blocked = [
        (!c.crtc_lit, Fallback::CrtcUnlit),
        (signature.locked, Fallback::Locked),
        (c.magnifier, Fallback::Magnifier),
        (c.hdr, Fallback::Hdr),
        (c.tinted, Fallback::Tinted),
        (signature.blank_alpha > 0.0, Fallback::Blanking),
        (signature.transform != 0, Fallback::Transform),
        (!signature.shows_only_top_of(scene), Fallback::NotFullscreen),
    ];
    match blocked.into_iter().find(|(blocked, _)| *blocked) {
        Some((_, reason)) => Err(reason),
        None => Ok(()),
    }
}

/// Whether a dmabuf of `size` and `format`, of which `source` is shown, can
/// stand in for a frame of `output` pixels.
fn fits(
    size: (i32, i32),
    format: Format,
    y_inverted: bool,
    source: Rectangle<f64, smithay::utils::Buffer>,
    output: (i32, i32),
) -> bool {
    size == output
        && source == Rectangle::from_size((f64::from(size.0), f64::from(size.1)).into())
        && !y_inverted
        // Without a modifier the layout is the driver's guess, and the
        // plane would show garbage where it guesses differently.
        && format.modifier != Modifier::Invalid
        && !crate::color_management::is_ycbcr(format.code)
}

/// A client's buffer as a framebuffer the plane accepted.
pub(crate) struct ClientFrame {
    pub fb: GbmFramebuffer,
    /// Released to the client when dropped.
    pub buffer: Buffer,
    pub format: Format,
    /// The element, and so the surface, it is of.
    pub element: Id,
    /// Its place in the scene's elements.
    pub index: usize,
}

/// The scene a frame would draw.
pub(crate) struct SceneView<'a> {
    pub signature: &'a FrameSignature,
    /// Which of the signature's passes `elements` are.
    pub pass: usize,
    /// Front to back.
    pub elements: &'a [ScaledSurface],
    pub scale: f64,
    pub colors: &'a crate::color_render::ColorFrame,
}

/// One output's direct scanout.
pub struct DirectScanout {
    name: String,
    /// The last queued frame was a client's buffer.
    active: bool,
    frames: u64,
    /// Of those, the ones flipped async (#2660).
    async_frames: u64,
    /// Async flips the kernel refused, shown by a normal flip instead.
    async_refused: u64,
    fallback: Option<Fallback>,
    /// Kinds of buffer refused since the last frame that had no candidate:
    /// composited without asking for every frame again.
    refused: Vec<Format>,
}

impl DirectScanout {
    pub(crate) fn from_env(name: &str) -> Option<Self> {
        enabled(std::env::var_os(ENV).as_deref()).then(|| Self::new(name))
    }

    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            active: false,
            frames: 0,
            async_frames: 0,
            async_refused: 0,
            fallback: None,
            refused: Vec::new(),
        }
    }

    /// The client buffer that can replace this frame, tested against
    /// `surface`; `None` composites it.
    pub(crate) fn frame(
        &mut self,
        surface: &super::ScanoutSurface,
        gbm: &smithay::backend::allocator::gbm::GbmDevice<smithay::backend::drm::DrmDeviceFd>,
        renderer: &mut GlesRenderer,
        conditions: Conditions,
        scene: SceneView<'_>,
    ) -> Option<ClientFrame> {
        let frame = plan(conditions, scene.signature, scene.pass)
            .and_then(|()| self.import(surface, gbm, renderer, scene));
        self.decided(frame.as_ref().err().copied());
        frame.ok()
    }

    /// Record why the frame is composited, if it is.
    fn decided(&mut self, fallback: Option<Fallback>) {
        self.fallback = fallback;
        // Another window, or the same one later, gets a new attempt. An
        // unlit CRTC says nothing of the scene: a refused commit leaves one.
        if !matches!(
            fallback,
            None | Some(Fallback::Refused | Fallback::CrtcUnlit)
        ) {
            self.refused.clear();
        }
    }

    fn import(
        &mut self,
        surface: &super::ScanoutSurface,
        gbm: &smithay::backend::allocator::gbm::GbmDevice<smithay::backend::drm::DrmDeviceFd>,
        renderer: &mut GlesRenderer,
        scene: SceneView<'_>,
    ) -> Result<ClientFrame, Fallback> {
        let output = scene.signature.size;
        let frame = Rectangle::from_size(output.into());
        let (index, element) = scene
            .elements
            .iter()
            .enumerate()
            .find(|(_, e)| e.geometry(scene.scale.into()).overlaps(frame))
            .ok_or(Fallback::NotFullscreen)?;
        if scene.colors.manages(element.id()) {
            return Err(Fallback::ColorManaged);
        }
        if element.brightness() != 1.0 {
            return Err(Fallback::NoDmabuf);
        }
        let Some(UnderlyingStorage::Wayland(buffer)) = element.underlying_storage(renderer) else {
            return Err(Fallback::NoDmabuf);
        };
        let dmabuf =
            smithay::wayland::dmabuf::get_dmabuf(buffer).map_err(|_| Fallback::NoDmabuf)?;
        let (size, format) = (dmabuf.size(), dmabuf.format());
        if !fits(
            (size.w, size.h),
            format,
            dmabuf.y_inverted(),
            element.src(),
            output,
        ) {
            return Err(Fallback::Buffer);
        }
        if self.refused.contains(&format) {
            return Err(Fallback::Refused);
        }
        // The surface is opaque, so an alpha channel is ignored.
        let tested =
            framebuffer_from_dmabuf(surface.surface().device_fd(), gbm, dmabuf, true, false)
                .map_err(|error| error.to_string())
                .and_then(|fb| {
                    surface
                        .test_framebuffer(&fb)
                        .map_err(|error| error.to_string())?;
                    Ok(fb)
                });
        match tested {
            Ok(fb) => Ok(ClientFrame {
                fb,
                buffer: buffer.clone(),
                format,
                element: element.id().clone(),
                index,
            }),
            Err(error) => {
                self.refuse(format, &error);
                Err(Fallback::Refused)
            }
        }
    }

    /// The kernel turned a buffer of `format` down.
    pub(crate) fn refuse(&mut self, format: Format, error: &str) {
        eprintln!(
            "tuna-compositor: drm: {}: direct scanout of {format:?}: {error}; compositing",
            self.name
        );
        self.refused.push(format);
        self.fallback = Some(Fallback::Refused);
    }

    /// A frame was queued: a client's buffer, or a composited one.
    pub(crate) fn queued(&mut self, direct: bool) {
        self.active = direct;
        self.frames += u64::from(direct);
    }

    /// How a queued client buffer was `wanted` on screen, and the flip that
    /// was `used`.
    pub(crate) fn flipped(&mut self, wanted: Flip, used: Flip) {
        match (wanted, used) {
            (_, Flip::Async) => self.async_frames += 1,
            (Flip::Async, Flip::Vsync) => self.async_refused += 1,
            (Flip::Vsync, Flip::Vsync) => {}
        }
    }

    /// The plane shows a client's buffer, so the swapchain's buffers and
    /// their damage history miss what is on screen.
    pub(crate) fn active(&self) -> bool {
        self.active
    }

    pub(crate) fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "output": self.name,
            "in_use": self.active,
            "frames": self.frames,
            "async_frames": self.async_frames,
            "async_refused": self.async_refused,
            "fallback": self.fallback.map(|reason| format!("{reason:?}")),
        })
    }
}

/// Whether [`ENV`]'s value turns direct scanout on: only exactly `1`.
fn enabled(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_repaint::Tracked;
    use smithay::backend::allocator::Fourcc;
    use smithay::backend::renderer::element::{solid::SolidColorRenderElement, Id, Kind};
    use smithay::backend::renderer::Color32F;

    const LIT: Conditions = Conditions {
        crtc_lit: true,
        magnifier: false,
        hdr: false,
        tinted: false,
    };
    const SIZE: (i32, i32) = (1280, 800);

    fn element(x: i32, w: i32, alpha: f32) -> SolidColorRenderElement {
        SolidColorRenderElement::new(
            Id::new(),
            Rectangle::new((x, 0).into(), (w, SIZE.1).into()),
            0usize,
            Color32F::new(alpha, 0.0, 0.0, alpha),
            Kind::Unspecified,
        )
    }

    /// A frame of a wallpaper pass, a scene pass (front to back) and a pass
    /// over both.
    fn frame(
        scene: &[SolidColorRenderElement],
        over: &[SolidColorRenderElement],
    ) -> FrameSignature {
        let wallpaper = [element(0, SIZE.0, 1.0)];
        let passes = [
            Tracked::pass(&wallpaper, 1.0),
            Tracked::pass(scene, 1.0),
            Tracked::pass(over, 1.0),
        ];
        FrameSignature {
            effects: Vec::new(),
            size: SIZE,
            location: (0, 0),
            scale: 1.0,
            transform: 0,
            locked: false,
            background: Color32F::BLACK,
            blank_alpha: 0.0,
            accent: [0.0; 3],
            decor: Vec::new(),
            under_tile: 0,
            dimmed: Vec::new(),
            groups: FrameSignature::groups(&passes, Rectangle::from_size(SIZE.into())),
        }
    }

    #[test]
    fn direct_scanout_is_off_unless_the_flag_is_exactly_one() {
        assert!(enabled(Some(OsStr::new("1"))));
        for value in [None, Some(""), Some("0"), Some("true")] {
            assert!(!enabled(value.map(OsStr::new)), "{value:?}");
        }
    }

    #[test]
    fn direct_scanout_takes_one_opaque_element_covering_the_output() {
        let full = || element(0, SIZE.0, 1.0);
        assert_eq!(plan(LIT, &frame(&[full()], &[]), 1), Ok(()));
        // What lies under it, or on another output, does not show.
        let under = [full(), element(0, 300, 1.0)];
        assert_eq!(plan(LIT, &frame(&under, &[]), 1), Ok(()));
        let elsewhere = [element(SIZE.0, 300, 1.0), full()];
        let beside = element(SIZE.0, 24, 1.0);
        assert_eq!(plan(LIT, &frame(&elsewhere, &[beside]), 1), Ok(()));

        let composited = [
            frame(&[], &[]),
            frame(&[element(0, SIZE.0 - 1, 1.0)], &[]),
            frame(&[element(1, SIZE.0, 1.0)], &[]),
            frame(&[element(0, SIZE.0, 0.5)], &[]),
            // A popup or notification in front.
            frame(&[element(0, 300, 1.0), full()], &[]),
            // A composited pointer over everything.
            frame(&[full()], &[element(600, 24, 0.5)]),
        ];
        for (case, frame) in composited.iter().enumerate() {
            assert_eq!(plan(LIT, frame, 1), Err(Fallback::NotFullscreen), "{case}");
        }
        let mut dimmed = frame(&[full()], &[]);
        dimmed.dimmed = vec![(Id::new(), 0.5f32.to_bits())];
        assert_eq!(plan(LIT, &dimmed, 1), Err(Fallback::NotFullscreen));
    }

    #[test]
    fn direct_scanout_leaves_what_only_the_renderer_can_do_to_it() {
        let plain = frame(&[element(0, SIZE.0, 1.0)], &[]);
        let conditions = [
            (
                Conditions {
                    crtc_lit: false,
                    ..LIT
                },
                Fallback::CrtcUnlit,
            ),
            (
                Conditions {
                    magnifier: true,
                    ..LIT
                },
                Fallback::Magnifier,
            ),
            (Conditions { hdr: true, ..LIT }, Fallback::Hdr),
            (
                Conditions {
                    tinted: true,
                    ..LIT
                },
                Fallback::Tinted,
            ),
        ];
        for (conditions, reason) in conditions {
            assert_eq!(plan(conditions, &plain, 1), Err(reason));
        }
        let mut locked = plain.clone();
        locked.locked = true;
        assert_eq!(plan(LIT, &locked, 1), Err(Fallback::Locked));
        let mut blanking = plain.clone();
        blanking.blank_alpha = 0.1;
        assert_eq!(plan(LIT, &blanking, 1), Err(Fallback::Blanking));
        let mut rotated = plain;
        rotated.transform = 2;
        assert_eq!(plan(LIT, &rotated, 1), Err(Fallback::Transform));
    }

    #[test]
    fn direct_scanout_takes_only_a_whole_unscaled_buffer_of_a_known_layout() {
        let linear = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::Linear,
        };
        let whole = Rectangle::from_size((1280.0, 800.0).into());
        assert!(fits(SIZE, linear, false, whole, SIZE));
        assert!(!fits(SIZE, linear, true, whole, SIZE), "upside down");
        let twice = Rectangle::from_size((2560.0, 1600.0).into());
        assert!(!fits((2560, 1600), linear, false, twice, SIZE), "scaled");
        let cropped = Rectangle::from_size((640.0, 800.0).into());
        assert!(!fits(SIZE, linear, false, cropped, SIZE), "cropped");
        let implicit = Format {
            modifier: Modifier::Invalid,
            ..linear
        };
        assert!(!fits(SIZE, implicit, false, whole, SIZE), "implicit layout");
        let yuv = Format {
            code: Fourcc::Nv12,
            ..linear
        };
        assert!(!fits(SIZE, yuv, false, whole, SIZE), "YUV");
    }

    #[test]
    fn direct_scanout_asks_a_refusing_kernel_again_only_for_a_new_scene() {
        let format = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::Linear,
        };
        let mut direct = DirectScanout::new("Virtual-1");
        direct.refuse(format, "EINVAL");
        // A refused commit leaves the CRTC unlit for a frame.
        for reason in [Some(Fallback::Refused), Some(Fallback::CrtcUnlit), None] {
            direct.decided(reason);
            assert_eq!(direct.refused, [format], "{reason:?}");
        }
        direct.decided(Some(Fallback::NotFullscreen));
        assert!(direct.refused.is_empty());
    }

    #[test]
    fn direct_scanout_counts_client_frames_and_reports_the_last_queued() {
        let mut direct = DirectScanout::new("Virtual-1");
        direct.queued(true);
        direct.queued(true);
        assert!(direct.active());
        assert_eq!(direct.snapshot()["frames"], 2);
        direct.flipped(Flip::Async, Flip::Async);
        direct.flipped(Flip::Async, Flip::Vsync);
        direct.flipped(Flip::Async, Flip::Async);
        direct.flipped(Flip::Vsync, Flip::Vsync);
        direct.decided(Some(Fallback::NotFullscreen));
        direct.queued(false);
        assert_eq!(
            direct.snapshot(),
            serde_json::json!({
                "output": "Virtual-1", "in_use": false, "frames": 2,
                "async_frames": 2, "async_refused": 1, "fallback": "NotFullscreen",
            })
        );
    }
}
