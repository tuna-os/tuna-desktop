//! Variable refresh rate for fullscreen windows (#2659), behind `TUNA_VRR=1`.
//!
//! An output refreshes when a frame is ready, instead of at its mode's fixed
//! rate, only while one fullscreen window is all it shows. [`plan`] decides
//! that for every frame drawn, and [`Vrr`] carries it out through the CRTC's
//! `VRR_ENABLED` property, which the frame's own commit sets. A kernel that
//! refuses the change is not asked again until the scene is another one.
//! VRR also goes off with the CRTC, on a mode change and on a VT switch
//! ([`Vrr::reset`]); the next frame decides again. After a VT switch was
//! requested that is the first one once the session is back
//! ([`Vrr::vt_switch_requested`]).
//!
//! A pointer drawn into the frame is something else the output shows, so it
//! rules VRR out; a hidden one or one on the cursor plane
//! ([`super::cursor_plane`]) does not.

use std::ffi::OsStr;
use std::time::{Duration, Instant};

use smithay::backend::drm::VrrSupport;
use smithay::backend::renderer::element::Element;
use smithay::reexports::drm::control::{connector, property, Device as _};
use smithay::utils::{Physical, Rectangle};

use crate::native_repaint::FrameSignature;

/// Set to `1` to use variable refresh rate for fullscreen windows.
pub const ENV: &str = "TUNA_VRR";

/// How long a requested VT switch keeps VRR off without the session pausing.
/// It pauses within milliseconds, or never: the VT may be the one shown.
const VT_SWITCH_WAIT: Duration = Duration::from_secs(2);

/// Why an output refreshes at its fixed rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Off {
    /// The connector or the driver has no VRR.
    Unsupported,
    /// No frame has lit the CRTC in its current configuration yet: it was
    /// off, changes mode or comes back from another VT.
    CrtcUnlit,
    Locked,
    Magnifier,
    /// The shield fades the frame to black.
    Blanking,
    /// Something other than one opaque fullscreen window shows.
    NotFullscreen,
    /// The kernel did not take the property change.
    Refused,
    /// Another VT has the screen.
    VtSwitch,
    ModeChange,
    /// The output is switched off or saves power.
    OutputOff,
}

/// What rules VRR out besides the frame's own elements.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Conditions {
    pub crtc_lit: bool,
    pub magnifier: bool,
}

/// The one window that `elements` (front to back, each owned by the window
/// at its place in `owners`) show in `frame`, opaque over all of it.
pub(crate) fn sole_window<E: Element>(
    elements: &[E],
    owners: &[Option<u64>],
    scale: f64,
    frame: Rectangle<i32, Physical>,
) -> Option<u64> {
    let mut window = None;
    let mut showing = vec![frame];
    for (element, owner) in elements.iter().zip(owners) {
        let geometry = element.geometry(scale.into());
        if geometry.is_empty() || !showing.iter().any(|rect| rect.overlaps(geometry)) {
            continue;
        }
        let owner = (*owner)?;
        if *window.get_or_insert(owner) != owner {
            return None;
        }
        if element.alpha() >= 1.0 {
            let opaque = element.opaque_regions(scale.into());
            showing = Rectangle::subtract_rects_many(
                showing,
                opaque.into_iter().map(|mut rect| {
                    rect.loc += geometry.loc;
                    rect
                }),
            );
        }
        if showing.is_empty() {
            return window;
        }
    }
    None
}

/// The fullscreen window that is all the output shows: `window` of
/// `signature`'s pass `scene`, if nothing is drawn over that pass.
pub(crate) fn plan(
    c: Conditions,
    signature: &FrameSignature,
    scene: usize,
    window: Option<u64>,
) -> Result<u64, Off> {
    if !c.crtc_lit {
        return Err(Off::CrtcUnlit);
    }
    if signature.locked {
        return Err(Off::Locked);
    }
    if c.magnifier {
        return Err(Off::Magnifier);
    }
    if signature.blank_alpha > 0.0 {
        return Err(Off::Blanking);
    }
    window
        .filter(|_| signature.nothing_over(scene))
        .ok_or(Off::NotFullscreen)
}

/// The CRTC's VRR switch.
pub(crate) trait Switch {
    /// Whether the next commit turns VRR on or leaves it on.
    fn vrr(&self) -> bool;
    /// Have the next commit change it, if the kernel would take that.
    fn set_vrr(&self, on: bool) -> Result<(), String>;
    /// Turn it off in the kernel now, without a frame.
    fn write_off(&self) -> Result<(), String>;
}

impl Switch for super::ScanoutSurface {
    fn vrr(&self) -> bool {
        self.vrr_enabled()
    }

    fn set_vrr(&self, on: bool) -> Result<(), String> {
        self.use_vrr(on).map_err(|error| error.to_string())
    }

    fn write_off(&self) -> Result<(), String> {
        let device = self.surface();
        let properties = device
            .get_properties(self.crtc())
            .map_err(|error| error.to_string())?;
        for (handle, _) in properties {
            let info = device
                .get_property(handle)
                .map_err(|error| error.to_string())?;
            if info.name().to_bytes() == b"VRR_ENABLED" {
                let off = property::Value::Boolean(false).into();
                return device
                    .set_property(self.crtc(), handle, off)
                    .map_err(|error| error.to_string());
            }
        }
        Ok(())
    }
}

/// One output's variable refresh rate.
pub struct Vrr {
    name: String,
    support: VrrSupport,
    /// As the last frame decided it.
    enabled: bool,
    off: Option<Off>,
    /// The window VRR was turned on for, until a commit with it succeeds.
    unproven: Option<u64>,
    /// The window the kernel refused VRR for, while it is all that shows.
    refused: Option<u64>,
    /// The last queued frame was committed with VRR on, and the property
    /// was not written off since.
    queued: bool,
    /// A VT switch was requested: VRR stays off until then, or until the
    /// session is back.
    leaving_until: Option<Instant>,
}

impl Vrr {
    pub(crate) fn from_env(
        name: &str,
        surface: &super::ScanoutSurface,
        connector: connector::Handle,
    ) -> Option<Self> {
        enabled(std::env::var_os(ENV).as_deref()).then(|| {
            let support = surface.vrr_supported(connector).unwrap_or_else(|error| {
                eprintln!("tuna-compositor: drm: {name}: reading VRR support: {error}");
                VrrSupport::NotSupported
            });
            Self::new(name, support)
        })
    }

    fn new(name: &str, support: VrrSupport) -> Self {
        Self {
            name: name.to_owned(),
            support,
            enabled: false,
            off: Some(Off::CrtcUnlit),
            unproven: None,
            refused: None,
            queued: false,
            leaving_until: None,
        }
    }

    /// Turn VRR on or off for the frame about to be queued.
    pub(crate) fn frame(&mut self, surface: &impl Switch, plan: Result<u64, Off>) {
        self.frame_at(surface, plan, Instant::now());
    }

    fn frame_at(&mut self, surface: &impl Switch, plan: Result<u64, Off>, now: Instant) {
        // An unlit CRTC says nothing of the scene: a failed commit leaves one.
        if !matches!(plan, Err(Off::CrtcUnlit)) && plan.ok() != self.refused {
            self.refused = None;
        }
        let plan = match plan {
            _ if self.support == VrrSupport::NotSupported => Err(Off::Unsupported),
            _ if self.leaving_until.is_some_and(|until| now < until) => Err(Off::VtSwitch),
            Ok(window) if self.refused == Some(window) => Err(Off::Refused),
            plan => plan,
        };
        match plan {
            Ok(window) if !surface.vrr() => match surface.set_vrr(true) {
                Ok(()) => {
                    self.unproven = Some(window);
                    self.now(surface, None);
                }
                Err(error) => self.refuse(surface, window, &error),
            },
            Ok(_) => self.now(surface, None),
            Err(off) => self.turn_off(surface, off),
        }
    }

    fn turn_off(&mut self, surface: &impl Switch, off: Off) {
        self.unproven = None;
        if surface.vrr() {
            // Still on after a refusal: the next frame asks again.
            if let Err(error) = surface.set_vrr(false) {
                eprintln!("tuna-compositor: drm: {}: VRR off: {error}", self.name);
            }
        }
        self.now(surface, Some(off));
    }

    /// The kernel turned VRR down for `window`.
    fn refuse(&mut self, surface: &impl Switch, window: u64, error: &str) {
        eprintln!("tuna-compositor: drm: {}: VRR refused: {error}", self.name);
        self.refused = Some(window);
        self.turn_off(surface, Off::Refused);
    }

    fn now(&mut self, surface: &impl Switch, off: Option<Off>) {
        self.enabled = surface.vrr();
        self.off = off.filter(|_| !self.enabled);
    }

    /// The frame was queued.
    pub(crate) fn queued(&mut self) {
        self.unproven = None;
        self.queued = self.enabled;
    }

    /// The frame's commit failed: if it was the first with VRR on, go on
    /// without.
    pub(crate) fn commit_failed(&mut self, surface: &impl Switch, error: &str) {
        if let Some(window) = self.unproven {
            self.refuse(surface, window, error);
        }
    }

    /// The CRTC goes off, changes mode or leaves the session.
    /// No frame follows that could carry the change, so the property is
    /// written at once.
    ///
    /// The session may have lost the device already, and the kernel then
    /// refuses everything. VRR is reported off all the same: what the CRTC
    /// does is no longer ours. The surface may still have it pending, which
    /// the next frame clears.
    pub(crate) fn reset(&mut self, surface: Option<&impl Switch>, off: Off) {
        if self.support == VrrSupport::NotSupported {
            return;
        }
        let off = self.reason(off);
        if let Some(surface) = surface {
            let written = self.queued || surface.vrr();
            self.turn_off(surface, off);
            if written {
                match surface.write_off() {
                    Ok(()) => self.queued = false,
                    Err(error) => {
                        eprintln!("tuna-compositor: drm: {}: VRR off: {error}", self.name)
                    }
                }
            }
        } else {
            self.unproven = None;
            self.queued = false;
        }
        self.enabled = false;
        self.off = Some(off);
    }

    /// Why VRR is off without a frame: an output that is off stays reported
    /// so, whatever happens to the session or its mode.
    fn reason(&self, off: Off) -> Off {
        match self.off {
            Some(Off::OutputOff) => Off::OutputOff,
            _ => off,
        }
    }

    /// The session accepted a request to switch VT at `now`. Frames are
    /// still drawn until it pauses, and must not turn VRR on again.
    pub(crate) fn vt_switch_requested(&mut self, now: Instant) {
        self.leaving_until = Some(now + VT_SWITCH_WAIT);
    }

    /// The session is back. Until a frame is drawn VRR is off for `off`.
    pub(crate) fn resumed(&mut self, off: Off) {
        self.leaving_until = None;
        if self.support != VrrSupport::NotSupported {
            self.off = Some(self.reason(off));
        }
    }

    /// The last queued frame's refresh had no fixed length.
    pub(crate) fn varies(&self) -> bool {
        self.queued
    }

    pub(crate) fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "output": self.name,
            "support": match self.support {
                VrrSupport::NotSupported => "unsupported",
                VrrSupport::RequiresModeset => "requires-modeset",
                VrrSupport::Supported => "supported",
            },
            "enabled": self.enabled,
            "off_reason": self.off.map(|reason| format!("{reason:?}")),
        })
    }
}

/// Whether [`ENV`]'s value turns VRR on: only exactly `1`.
fn enabled(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_repaint::Tracked;
    use smithay::backend::renderer::element::{solid::SolidColorRenderElement, Id, Kind};
    use smithay::backend::renderer::Color32F;
    use std::cell::{Cell, RefCell};

    const LIT: Conditions = Conditions {
        crtc_lit: true,
        magnifier: false,
    };
    const SIZE: (i32, i32) = (1280, 800);
    const GAME: u64 = 7;

    fn element(x: i32, w: i32, alpha: f32) -> SolidColorRenderElement {
        SolidColorRenderElement::new(
            Id::new(),
            Rectangle::new((x, 0).into(), (w, SIZE.1).into()),
            0usize,
            Color32F::new(alpha, 0.0, 0.0, alpha),
            Kind::Unspecified,
        )
    }

    /// #3144: an element clipped to nothing shows no window and covers
    /// nothing, so it neither takes VRR from the fullscreen one below nor
    /// counts as drawn over the scene.
    #[test]
    fn a_fully_clipped_element_leaves_vrr_to_the_window_below() {
        let output = Rectangle::from_size(SIZE.into());
        let scene = [element(100, 0, 1.0), element(0, SIZE.0, 1.0)];
        assert_eq!(
            sole_window(&scene, &[Some(9), Some(GAME)], 1.0, output),
            Some(GAME)
        );
        let signature = frame(&[element(100, 0, 1.0)]);
        assert_eq!(plan(LIT, &signature, 0, Some(GAME)), Ok(GAME));
    }

    fn frame(over: &[SolidColorRenderElement]) -> FrameSignature {
        let scene = [element(0, SIZE.0, 1.0)];
        let passes = [Tracked::pass(&scene, 1.0), Tracked::pass(over, 1.0)];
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

    /// A CRTC whose atomic test refuses `refuses`, and which takes no
    /// property write once `lost`.
    #[derive(Default)]
    struct Crtc {
        on: Cell<bool>,
        refuses: Cell<Option<bool>>,
        asked: RefCell<Vec<bool>>,
        written_off: Cell<u32>,
        lost: Cell<bool>,
    }

    impl Switch for Crtc {
        fn vrr(&self) -> bool {
            self.on.get()
        }
        fn set_vrr(&self, on: bool) -> Result<(), String> {
            self.asked.borrow_mut().push(on);
            if self.lost.get() || self.refuses.get() == Some(on) {
                return Err("EINVAL".into());
            }
            self.on.set(on);
            Ok(())
        }
        fn write_off(&self) -> Result<(), String> {
            if self.lost.get() {
                return Err("EACCES".into());
            }
            self.written_off.set(self.written_off.get() + 1);
            Ok(())
        }
    }

    fn state(vrr: &Vrr) -> (bool, Option<Off>) {
        (vrr.enabled, vrr.off)
    }

    #[test]
    fn vrr_is_off_unless_the_flag_is_exactly_one() {
        assert!(enabled(Some(OsStr::new("1"))));
        for value in [None, Some(""), Some("0"), Some("true")] {
            assert!(!enabled(value.map(OsStr::new)), "{value:?}");
        }
    }

    #[test]
    fn vrr_wants_one_window_opaque_over_the_whole_output() {
        let whole = Rectangle::from_size(SIZE.into());
        let sole = |elements: &[_], owners: &[_]| sole_window(elements, owners, 1.0, whole);
        let full = || element(0, SIZE.0, 1.0);
        assert_eq!(sole(&[full()], &[Some(GAME)]), Some(GAME));
        // Its own subsurface in front; other windows hidden or elsewhere.
        assert_eq!(
            sole(
                &[
                    element(SIZE.0, 300, 1.0),
                    element(0, 300, 0.5),
                    full(),
                    full()
                ],
                &[Some(1), Some(GAME), Some(GAME), Some(2)],
            ),
            Some(GAME)
        );
        // Two halves of the same window cover it too.
        let halves = [element(0, 640, 1.0), element(640, 640, 1.0)];
        assert_eq!(sole(&halves, &[Some(GAME), Some(GAME)]), Some(GAME));
        assert_eq!(sole(&halves, &[Some(GAME), Some(2)]), None);
        // A layer (panel, notification) or another window in front.
        for front in [None, Some(2)] {
            let shown = [element(0, 300, 1.0), full()];
            assert_eq!(sole(&shown, &[front, Some(GAME)]), None, "{front:?}");
        }
        assert_eq!(sole(&[full()], &[None]), None, "a wallpaper layer");
        assert_eq!(sole(&[element(0, SIZE.0 - 1, 1.0)], &[Some(GAME)]), None);
        assert_eq!(sole(&[element(0, SIZE.0, 0.5)], &[Some(GAME)]), None);
        assert_eq!(sole(&[], &[]), None);
    }

    #[test]
    fn vrr_names_what_rules_it_out() {
        let plain = frame(&[]);
        assert_eq!(plan(LIT, &plain, 0, Some(GAME)), Ok(GAME));
        assert_eq!(plan(LIT, &plain, 0, None), Err(Off::NotFullscreen));
        let pointer = frame(&[element(600, 24, 0.5)]);
        assert_eq!(
            plan(LIT, &pointer, 0, Some(GAME)),
            Err(Off::NotFullscreen),
            "a pointer drawn over the window"
        );
        let unlit = Conditions {
            crtc_lit: false,
            ..LIT
        };
        assert_eq!(plan(unlit, &plain, 0, Some(GAME)), Err(Off::CrtcUnlit));
        let zoomed = Conditions {
            magnifier: true,
            ..LIT
        };
        assert_eq!(plan(zoomed, &plain, 0, Some(GAME)), Err(Off::Magnifier));
        let mut locked = plain.clone();
        locked.locked = true;
        assert_eq!(plan(LIT, &locked, 0, Some(GAME)), Err(Off::Locked));
        let mut blanking = plain;
        blanking.blank_alpha = 0.1;
        assert_eq!(plan(LIT, &blanking, 0, Some(GAME)), Err(Off::Blanking));
    }

    #[test]
    fn vrr_follows_the_fullscreen_window() {
        for support in [VrrSupport::Supported, VrrSupport::RequiresModeset] {
            let crtc = Crtc::default();
            let mut vrr = Vrr::new("DP-1", support);
            vrr.frame(&crtc, Err(Off::NotFullscreen));
            vrr.queued();
            assert_eq!(state(&vrr), (false, Some(Off::NotFullscreen)));
            assert!(!vrr.varies());
            for _ in 0..3 {
                vrr.frame(&crtc, Ok(GAME));
                vrr.queued();
                assert_eq!(state(&vrr), (true, None));
                assert!(vrr.varies());
            }
            vrr.frame(&crtc, Err(Off::NotFullscreen));
            // The frame on its way was still committed with it.
            assert!(vrr.varies());
            vrr.queued();
            assert!(!vrr.varies());
            assert_eq!(state(&vrr), (false, Some(Off::NotFullscreen)));
            assert_eq!(*crtc.asked.borrow(), [true, false], "only on a change");
        }
    }

    #[test]
    fn vrr_leaves_a_connector_without_support_alone() {
        let crtc = Crtc::default();
        let mut vrr = Vrr::new("Virtual-1", VrrSupport::NotSupported);
        for plan in [Err(Off::NotFullscreen), Ok(GAME)] {
            vrr.frame(&crtc, plan);
            vrr.queued();
            assert_eq!(state(&vrr), (false, Some(Off::Unsupported)));
        }
        vrr.reset(Some(&crtc), Off::VtSwitch);
        assert!(crtc.asked.borrow().is_empty());
        assert_eq!(
            vrr.snapshot(),
            serde_json::json!({
                "output": "Virtual-1", "support": "unsupported",
                "enabled": false, "off_reason": "Unsupported",
            })
        );
    }

    #[test]
    fn vrr_asks_a_refusing_kernel_again_only_for_a_new_scene() {
        let crtc = Crtc::default();
        crtc.refuses.set(Some(true));
        let mut vrr = Vrr::new("DP-1", VrrSupport::Supported);
        for _ in 0..3 {
            vrr.frame(&crtc, Ok(GAME));
            vrr.queued();
            assert_eq!(state(&vrr), (false, Some(Off::Refused)));
            assert!(!vrr.varies());
        }
        assert_eq!(*crtc.asked.borrow(), [true]);
        // Another window, or the same one later, gets a new attempt.
        vrr.frame(&crtc, Ok(GAME + 1));
        assert_eq!(*crtc.asked.borrow(), [true; 2]);
        vrr.frame(&crtc, Err(Off::NotFullscreen));
        crtc.refuses.set(None);
        vrr.frame(&crtc, Ok(GAME));
        assert_eq!(state(&vrr), (true, None));
    }

    #[test]
    fn vrr_goes_off_when_the_first_commit_with_it_fails() {
        let crtc = Crtc::default();
        let mut vrr = Vrr::new("HDMI-A-1", VrrSupport::RequiresModeset);
        vrr.frame(&crtc, Ok(GAME));
        vrr.commit_failed(&crtc, "EINVAL");
        assert_eq!(state(&vrr), (false, Some(Off::Refused)));
        assert!(!crtc.vrr() && !vrr.varies());
        // The failed commit leaves the CRTC unlit for a frame: that is no
        // new scene.
        vrr.frame(&crtc, Err(Off::CrtcUnlit));
        vrr.frame(&crtc, Ok(GAME));
        assert_eq!(state(&vrr), (false, Some(Off::Refused)));

        // Once a commit took it, a failing one has another cause.
        vrr.frame(&crtc, Ok(GAME + 1));
        vrr.queued();
        vrr.commit_failed(&crtc, "EBUSY");
        assert_eq!(state(&vrr), (true, None));
    }

    #[test]
    fn vrr_refused_off_stays_reported_on_until_the_kernel_takes_it() {
        let crtc = Crtc::default();
        let mut vrr = Vrr::new("DP-1", VrrSupport::Supported);
        vrr.frame(&crtc, Ok(GAME));
        vrr.queued();
        crtc.refuses.set(Some(false));
        vrr.frame(&crtc, Err(Off::NotFullscreen));
        vrr.queued();
        assert_eq!(state(&vrr), (true, None));
        assert!(vrr.varies());
        crtc.refuses.set(None);
        vrr.frame(&crtc, Err(Off::NotFullscreen));
        assert_eq!(state(&vrr), (false, Some(Off::NotFullscreen)));
    }

    #[test]
    fn vrr_goes_off_with_the_vt_the_mode_and_the_output() {
        for reason in [Off::VtSwitch, Off::ModeChange, Off::OutputOff] {
            let crtc = Crtc::default();
            let mut vrr = Vrr::new("DP-1", VrrSupport::Supported);
            vrr.frame(&crtc, Ok(GAME));
            vrr.queued();
            vrr.reset(Some(&crtc), reason);
            assert_eq!(state(&vrr), (false, Some(reason)));
            assert!(!crtc.vrr() && !vrr.varies());
            // Off already: the kernel is not written again.
            vrr.reset(Some(&crtc), reason);
            assert_eq!(crtc.written_off.get(), 1);
            // The window is still there afterwards.
            vrr.frame(&crtc, Err(Off::CrtcUnlit));
            vrr.frame(&crtc, Ok(GAME));
            assert_eq!(state(&vrr), (true, None));
            // GPU recovery has no surface left to ask.
            vrr.reset(None::<&Crtc>, reason);
            assert_eq!(state(&vrr), (false, Some(reason)));
        }
    }

    /// An output showing the game with VRR on.
    fn playing(crtc: &Crtc) -> Vrr {
        let mut vrr = Vrr::new("DP-1", VrrSupport::Supported);
        vrr.frame(crtc, Ok(GAME));
        vrr.queued();
        assert_eq!(state(&vrr), (true, None));
        vrr
    }

    #[test]
    fn vrr_stays_off_from_a_vt_switch_request_until_the_session_is_back() {
        let crtc = Crtc::default();
        let mut vrr = playing(&crtc);
        let asked = Instant::now();
        vrr.reset(Some(&crtc), Off::VtSwitch);
        vrr.vt_switch_requested(asked);
        // The game goes on drawing on the lit CRTC until the pause.
        for _ in 0..3 {
            vrr.frame_at(&crtc, Ok(GAME), asked);
            vrr.queued();
            assert_eq!(state(&vrr), (false, Some(Off::VtSwitch)));
            assert!(!crtc.vrr() && !vrr.varies());
        }
        vrr.reset(Some(&crtc), Off::VtSwitch);
        assert_eq!(state(&vrr), (false, Some(Off::VtSwitch)));
        // Back at once: the wait is over with the resume.
        vrr.resumed(Off::CrtcUnlit);
        assert_eq!(state(&vrr), (false, Some(Off::CrtcUnlit)));
        vrr.frame_at(&crtc, Err(Off::CrtcUnlit), asked);
        vrr.frame_at(&crtc, Ok(GAME), asked);
        assert_eq!(state(&vrr), (true, None));
    }

    #[test]
    fn vrr_returns_when_no_pause_follows_a_vt_switch_request() {
        let crtc = Crtc::default();
        let mut vrr = playing(&crtc);
        let asked = Instant::now();
        // The VT already shown: the session never pauses.
        vrr.reset(Some(&crtc), Off::VtSwitch);
        vrr.vt_switch_requested(asked);
        let last = asked + VT_SWITCH_WAIT - Duration::from_millis(1);
        vrr.frame_at(&crtc, Ok(GAME), last);
        assert_eq!(state(&vrr), (false, Some(Off::VtSwitch)));
        vrr.frame_at(&crtc, Ok(GAME), asked + VT_SWITCH_WAIT);
        assert_eq!(state(&vrr), (true, None));
        // A switch the session refused is not waited for at all.
        vrr.queued();
        vrr.reset(Some(&crtc), Off::VtSwitch);
        vrr.frame_at(&crtc, Ok(GAME), asked + VT_SWITCH_WAIT);
        assert_eq!(state(&vrr), (true, None));
    }

    #[test]
    fn vrr_is_reported_off_when_the_device_is_lost_before_the_reset() {
        for reason in [Off::VtSwitch, Off::ModeChange, Off::OutputOff] {
            let crtc = Crtc::default();
            let mut vrr = playing(&crtc);
            crtc.lost.set(true);
            vrr.reset(Some(&crtc), reason);
            assert_eq!(state(&vrr), (false, Some(reason)));
            // The surface would still commit it: the first frame drawn
            // afterwards clears that.
            assert!(crtc.vrr());
            crtc.lost.set(false);
            vrr.resumed(Off::CrtcUnlit);
            vrr.frame(&crtc, Err(Off::CrtcUnlit));
            vrr.queued();
            assert_eq!(state(&vrr), (false, Some(Off::CrtcUnlit)));
            assert!(!crtc.vrr() && !vrr.varies());
        }
    }

    #[test]
    fn vrr_off_refused_at_the_vt_switch_request_is_retried() {
        let crtc = Crtc::default();
        let mut vrr = playing(&crtc);
        crtc.lost.set(true);
        vrr.reset(Some(&crtc), Off::VtSwitch);
        vrr.vt_switch_requested(Instant::now());
        crtc.lost.set(false);
        // A frame that was never queued carries nothing to the kernel.
        vrr.frame(&crtc, Ok(GAME));
        assert_eq!(state(&vrr), (false, Some(Off::VtSwitch)));
        vrr.reset(Some(&crtc), Off::VtSwitch);
        assert_eq!(crtc.written_off.get(), 1);
        assert!(!crtc.vrr() && !vrr.varies());
    }

    #[test]
    fn vrr_keeps_an_output_that_is_off_reported_so_across_a_vt_switch() {
        let crtc = Crtc::default();
        let mut vrr = playing(&crtc);
        vrr.reset(Some(&crtc), Off::OutputOff);
        vrr.reset(Some(&crtc), Off::VtSwitch);
        assert_eq!(state(&vrr), (false, Some(Off::OutputOff)));
        vrr.resumed(Off::CrtcUnlit);
        assert_eq!(state(&vrr), (false, Some(Off::OutputOff)));
        // Lit again.
        vrr.frame(&crtc, Err(Off::CrtcUnlit));
        assert_eq!(state(&vrr), (false, Some(Off::CrtcUnlit)));
        // Power saving that began on the other VT.
        vrr.reset(Some(&crtc), Off::VtSwitch);
        vrr.resumed(Off::OutputOff);
        assert_eq!(state(&vrr), (false, Some(Off::OutputOff)));

        let mut unsupported = Vrr::new("Virtual-1", VrrSupport::NotSupported);
        unsupported.frame(&crtc, Ok(GAME));
        unsupported.resumed(Off::CrtcUnlit);
        assert_eq!(state(&unsupported), (false, Some(Off::Unsupported)));
    }
}
