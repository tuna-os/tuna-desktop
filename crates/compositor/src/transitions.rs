//! GNOME 51's desktop-level transitions, drawn at render time: the lock
//! curtain (`screenShield.js`), the hot-corner ripples (`ripples.js`),
//! the startup reveal (`layout.js` `_startupAnimation`) and the
//! monitor-change transition (`layout.js` `ScreenTransition`).
//!
//! Each effect is a pure function of the time since it started, sampled
//! once per frame, and is dropped the moment it ends: an idle desktop
//! holds no effect, so the native backend's frame signature is unchanged
//! and nothing repaints. The wallpaper crossfade lives with the
//! wallpaper (`crate::wallpaper`), which owns both textures; the
//! screenshot flash is `crate::screenshot_flash`.
//!
//! The curtain never decides what may show: content stays hidden for as
//! long as the session is locked ([`crate::lock::content_visible`]).
//! While locking, the curtain only moves the lock surface and its
//! background over the plain lock clear; after authentication it lifts
//! a copy of the lock background off the session. A manual lock's
//! short-lightbox fade to black ([`ManualFade`]) likewise darkens only
//! the landed lock screen.

use std::time::Duration;

use tuna_shell_control::motion::{MotionLevel, MotionPolicy};

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::{Id, Kind};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::Color32F;
use smithay::utils::{Logical, Physical, Point, Rectangle, Size, Transform};

use crate::cursor::{ripple_ring, ripples_end_ms, RIPPLES};
use crate::runtime::View;

/// Clutter's `EASE_OUT_QUAD` over `t` in 0..1.
pub fn ease_out_quad(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t)
}

fn ms(since: Duration) -> f64 {
    since.as_secs_f64() * 1000.0
}

/// GNOME's lowering of the lock screen (`Overview.ANIMATION_TIME`).
pub const CURTAIN_LOWER_MS: f64 = 250.0;
/// GNOME's lift after authentication (`screenShield.js`
/// `_continueDeactivate`, `Overview.ANIMATION_TIME`), from wherever the
/// curtain is. It replaces the `CURTAIN_SLIDE_TIME` ease that
/// `_hideLockScreen` starts just before.
pub const CURTAIN_LIFT_MS: f64 = 250.0;
/// How long a lock waits for the shell's lock surface before lowering
/// the bare background instead.
pub const CURTAIN_WAIT_MS: f64 = 500.0;

/// One eased leg of the curtain: `raised` goes `from` -> `to`.
#[derive(Debug, Clone, Copy)]
struct Leg {
    from: f64,
    to: f64,
    start: Duration,
    duration: f64,
    level: MotionLevel,
}

impl Leg {
    fn at(&self, now: Duration) -> f64 {
        if self.duration <= 0.0 {
            return self.to;
        }
        let p = ease_out_quad(ms(now.saturating_sub(self.start)) / self.duration);
        self.from + (self.to - self.from) * p
    }
    fn done(&self, now: Duration) -> bool {
        ms(now.saturating_sub(self.start)) >= self.duration
    }
}

/// Where the curtain is drawn this frame: raised by `lift` of the output
/// height (0 covers the screen) at opacity `alpha`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurtainFrame {
    pub lift: f64,
    pub alpha: f32,
}

impl CurtainFrame {
    /// The lift in physical pixels on an output `height` pixels tall.
    pub fn lift_px(&self, height: i32) -> i32 {
        (self.lift * f64::from(height)).round() as i32
    }
}

/// GNOME's lock curtain. `raised` is 1 when it is off the top of the
/// screen and 0 when it covers it. Locking waits for the lock surface
/// (at most [`CURTAIN_WAIT_MS`]) and lowers it over 250 ms; unlocking
/// lifts it over 250 ms, also from part way down; locking again during a
/// lift settles it back down over 250 ms from where it is.
#[derive(Debug, Clone)]
pub struct Curtain {
    locked: bool,
    waiting: Option<Duration>,
    leg: Option<Leg>,
    raised: f64,
}

impl Default for Curtain {
    fn default() -> Self {
        Self {
            locked: false,
            waiting: None,
            leg: None,
            raised: 1.0,
        }
    }
}

impl Curtain {
    /// Follow the lock flag. `surface_ready` says the lock surface has
    /// mapped. Returns whether a slide began this frame.
    pub fn observe(
        &mut self,
        locked: bool,
        surface_ready: bool,
        now: Duration,
        policy: MotionPolicy,
    ) -> bool {
        self.raised = self.value(now);
        if self.leg.is_some_and(|leg| leg.done(now)) {
            self.leg = None;
        }
        let mut began = false;
        if locked && !self.locked {
            if self.raised >= 1.0 {
                self.waiting = Some(now);
            } else {
                // Caught mid-lift: settle back down from here.
                self.leg = Some(self.leg_to(0.0, CURTAIN_LOWER_MS, now, policy));
                began = true;
            }
        } else if !locked && self.locked {
            self.waiting = None;
            // Never lowered: nothing to lift.
            began = self.raised < 1.0;
            let duration = if began { CURTAIN_LIFT_MS } else { 0.0 };
            self.leg = Some(self.leg_to(1.0, duration, now, policy));
        }
        self.locked = locked;
        if let Some(since) = self.waiting {
            if surface_ready || ms(now.saturating_sub(since)) >= CURTAIN_WAIT_MS {
                self.waiting = None;
                self.leg = Some(self.leg_to(0.0, CURTAIN_LOWER_MS, now, policy));
                began = true;
            }
        }
        began
    }

    /// A leg on GNOME's `adjustAnimationTime`: zero with animations
    /// off, stretched by the slow-down factor otherwise.
    fn leg_to(&self, to: f64, duration: f64, now: Duration, policy: MotionPolicy) -> Leg {
        Leg {
            from: self.raised,
            to,
            start: now,
            duration: policy.adjust_ms(duration),
            level: policy.level,
        }
    }

    fn value(&self, now: Duration) -> f64 {
        self.leg.map_or(self.raised, |leg| leg.at(now))
    }

    /// Whether a slide is under way at `now`.
    pub fn moving(&self, now: Duration) -> bool {
        self.leg
            .is_some_and(|leg| !leg.done(now) && leg.duration > 0.0)
    }

    /// Whether the lock screen is shown at `now`: the session is locked
    /// and the curtain has landed over the screen (`screenShield.js`
    /// `_lockScreenShown`, the lowering's `onComplete`). Never while it
    /// waits for the lock surface or is still lowering.
    pub fn shown(&self, now: Duration) -> bool {
        self.locked && self.waiting.is_none() && !self.moving(now) && self.value(now) <= 0.0
    }

    /// The curtain at `now`, or `None` when it is fully lifted off an
    /// unlocked session (nothing to draw).
    pub fn frame(&self, now: Duration) -> Option<CurtainFrame> {
        let raised = self.value(now);
        if !self.locked && raised >= 1.0 {
            return None;
        }
        let fade = self
            .leg
            .is_some_and(|leg| leg.level == MotionLevel::FadeOnly);
        Some(if fade {
            CurtainFrame {
                lift: 0.0,
                alpha: (1.0 - raised) as f32,
            }
        } else {
            CurtainFrame {
                lift: raised,
                alpha: 1.0,
            }
        })
    }
}

/// `screenShield.js` `MANUAL_FADE_TIME`: after a manual lock's curtain
/// lands, the shield takes a beat of this long (a GLib timeout, never
/// adjusted), then fades its short lightbox to black over this long
/// (an ease, adjusted).
pub const MANUAL_FADE_MS: f64 = 300.0;

/// Where a manual lock's short lightbox is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Shade {
    /// No manual lock, or its curtain has not landed yet.
    #[default]
    Idle,
    /// The curtain landed at this time: `_lockScreenShown`'s beat.
    Beat(Duration),
    /// `_activateFade(this._shortLightbox, MANUAL_FADE_TIME)`.
    Fading { start: Duration, duration: f64 },
    /// Faded to black: `_onShortLightbox` set the shield active.
    Lit,
    /// User activity lit it off (`_onUserBecameActive`).
    Off,
}

/// The short lightbox of a manual lock (`screenShield.js` `lock(true)`):
/// once the curtain has landed, a 300 ms beat, then a 300 ms ease-out
/// quad fade to black over the lock screen, and only then is the screen
/// saver active (`_onShortLightbox` → `_setActive(true)`), the moment
/// gnome-settings-daemon blanks the screen.
///
/// The session is locked from the start, as always: like GNOME's, the
/// lightbox darkens only the landed lock screen, and the lock is never
/// delayed for it. User activity once the fade has begun lights it off
/// at once without taking the event (GNOME's lightbox takes pointer
/// input); an interrupted fade never reports the shield active, as in
/// GNOME.
#[derive(Debug, Clone, Copy, Default)]
pub struct ManualFade {
    /// This lock was asked for by the user.
    armed: bool,
    shade: Shade,
    /// `_setActive(true)` happened during this lock.
    active: bool,
    stats: Counter,
}

impl ManualFade {
    /// The current lock is a manual one (the shell's Lock command).
    pub fn arm(&mut self) {
        self.armed = true;
    }

    /// Follow the lock once per frame: `shown` says the curtain has
    /// landed over the locked session. Returns whether a fade began.
    pub fn advance(
        &mut self,
        locked: bool,
        shown: bool,
        now: Duration,
        policy: MotionPolicy,
    ) -> bool {
        if !locked {
            self.armed = false;
            self.shade = Shade::Idle;
            self.active = false;
            return false;
        }
        if !self.armed {
            return false;
        }
        let mut began = false;
        if self.shade == Shade::Idle && shown {
            self.shade = Shade::Beat(now);
        }
        if let Shade::Beat(landed) = self.shade {
            let start = landed + Duration::from_secs_f64(MANUAL_FADE_MS / 1000.0);
            if now >= start {
                self.shade = Shade::Fading {
                    start,
                    duration: policy.adjust_ms(MANUAL_FADE_MS),
                };
                self.stats.started += 1;
                began = true;
            }
        }
        if let Shade::Fading { start, duration } = self.shade {
            if ms(now.saturating_sub(start)) >= duration {
                self.shade = Shade::Lit;
                self.active = true;
            }
        }
        began
    }

    /// The lightbox's opacity at `now`.
    pub fn alpha(&self, now: Duration) -> f32 {
        match self.shade {
            Shade::Fading { start, duration } if duration > 0.0 => {
                ease_out_quad(ms(now.saturating_sub(start)) / duration) as f32
            }
            Shade::Fading { .. } | Shade::Lit => 1.0,
            _ => 0.0,
        }
    }

    /// Whether the screen saver is active as far as this lock goes:
    /// any lock that is not manual, or a manual one whose fade ended.
    pub fn active(&self) -> bool {
        !self.armed || self.active
    }

    /// User activity (`_onUserBecameActive`): the watch exists only once
    /// the fade has begun; it lights the lightbox off at once.
    pub fn user_active(&mut self) {
        if matches!(self.shade, Shade::Fading { .. } | Shade::Lit) {
            self.shade = Shade::Off;
        }
    }

    /// The idle shield went black over the locked session
    /// (`_onStatusChanged(IDLE)` → `_onLongLightbox`): the shield is
    /// active from now on, even if input stopped this lock's short
    /// lightbox. Without it an interrupted manual lock stayed inactive
    /// until unlock, so nothing listening for `ActiveChanged(true)`
    /// (gnome-settings-daemon's blank, password managers) ever heard it.
    pub fn idle_shield_lit(&mut self) {
        if self.armed {
            self.active = true;
        }
    }

    /// `_wakeUpScreen` (resume, a lock-screen notification): only an
    /// active shield wakes.
    pub fn wake_up_screen(&mut self) {
        if self.armed && self.active {
            self.user_active();
        }
    }

    /// Whether frames are needed: the beat's deadline or the fade.
    pub fn running(&self) -> bool {
        matches!(self.shade, Shade::Beat(_) | Shade::Fading { .. })
    }

    fn phase(&self) -> &'static str {
        match self.shade {
            Shade::Idle if self.armed => "landing",
            Shade::Idle => "none",
            Shade::Beat(_) => "beat",
            Shade::Fading { .. } => "fading",
            Shade::Lit => "lit",
            Shade::Off => "off",
        }
    }
}

/// `.ripple-box`: 50px plus its 2px border. The rings' timing is
/// `ripples.js`'s, shared with locate-pointer (`crate::cursor::RIPPLES`).
pub const RIPPLE_SIZE: i32 = 52;

/// `.ripple-box` as premultiplied ARGB8888: white at 20% in a quarter
/// disc whose corner sits at the top-left (`mirrored`: top-right), with
/// its 2px glow. `size` square.
pub fn ripple_pixels(size: u32, mirrored: bool) -> Vec<u8> {
    let r = f64::from(size);
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let cx = if mirrored { size - 1 - x } else { x };
            let d = (f64::from(cx) + 0.5).hypot(f64::from(y) + 0.5);
            // Solid to the radius less the glow, then the glow fades out.
            let coverage = ((r - d) / 2.0).clamp(0.0, 1.0);
            let a = (0.2 * coverage * 255.0).round() as u8;
            let i = ((y * size + x) * 4) as usize;
            out[i..i + 4].copy_from_slice(&[a, a, a, a]);
        }
    }
    out
}

/// The hot corner the pointer at `pos` pressed: the top-left of the
/// monitor under it, or its top-right in a right-to-left locale (then
/// `true`, the ripples mirrored).
pub fn hot_corner(
    outputs: &[(Rectangle<i32, Logical>, bool)],
    pos: Point<f64, Logical>,
    right_to_left: bool,
) -> Option<(Point<i32, Logical>, bool)> {
    let inside = |r: &Rectangle<i32, Logical>| {
        pos.x >= f64::from(r.loc.x)
            && pos.y >= f64::from(r.loc.y)
            && pos.x <= f64::from(r.loc.x + r.size.w)
            && pos.y <= f64::from(r.loc.y + r.size.h)
    };
    let (rect, _) = outputs
        .iter()
        .find(|(r, _)| inside(r))
        .or_else(|| outputs.iter().find(|(_, primary)| *primary))?;
    let x = if right_to_left {
        rect.loc.x + rect.size.w
    } else {
        rect.loc.x
    };
    Some(((x, rect.loc.y).into(), right_to_left))
}

/// `layout.js` `STARTUP_ANIMATION_TIME`.
pub const STARTUP_MS: f64 = 500.0;
/// The longest the startup cover waits for the shell's first surface.
pub const STARTUP_HOLD_MS: f64 = 3000.0;
/// `ScreenTransition`: the old picture holds 250 ms, then fades 500 ms.
pub const SCREEN_DELAY_MS: f64 = 250.0;
pub const SCREEN_FADE_MS: f64 = 500.0;

/// Opacity of the cover `elapsed_ms` after the shell was ready.
pub fn startup_alpha(elapsed_ms: f64) -> Option<f32> {
    (elapsed_ms < STARTUP_MS).then(|| (1.0 - ease_out_quad(elapsed_ms / STARTUP_MS)) as f32)
}

/// Opacity of the old screen's picture `elapsed_ms` after the change.
pub fn screen_alpha(elapsed_ms: f64) -> Option<f32> {
    let fade = elapsed_ms - SCREEN_DELAY_MS;
    (fade < SCREEN_FADE_MS).then(|| (1.0 - ease_out_quad(fade / SCREEN_FADE_MS)) as f32)
}

/// What one family did, for the proofs: transitions begun, frames drawn
/// part way through one, whether one is running, and its current value
/// (the curtain's lift, an overlay's opacity), sampled on the animation
/// clock so a proof can check exact delays.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Counter {
    pub started: u64,
    pub animated_frames: u64,
    pub active: bool,
    pub value: Option<f64>,
}

impl Counter {
    fn sample(&mut self, active: bool, value: Option<f64>) {
        self.active = active;
        self.value = value;
        if active {
            self.animated_frames += 1;
        }
    }
    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "started": self.started,
            "animated_frames": self.animated_frames,
            "active": self.active,
            "value": self.value,
        })
    }
}

/// The old screen's picture per output (`None`: the nested window).
struct Snapshot {
    output: Option<String>,
    buffer: MemoryRenderBuffer,
    /// The picture's size: the old mode's, whatever the output is now.
    size: Size<f64, Logical>,
}

/// Effects drawn over one output, above the scene and below the idle
/// shield. Textures are physical-sized; both lists are topmost first.
#[derive(Debug, Default)]
pub struct Overlay {
    pub textures: Vec<MemoryRenderBufferRenderElement<GlesRenderer>>,
    pub solids: Vec<SolidColorRenderElement>,
}

/// Every desktop-level transition and its clock.
pub struct Transitions {
    policy: MotionPolicy,
    now: Duration,
    born: Duration,
    curtain: Curtain,
    manual_fade: ManualFade,
    ripples: Option<(Point<i32, Logical>, bool, Duration)>,
    revealed: Option<Duration>,
    /// The startup cover was skipped (see [`Transitions::skip_startup`]).
    startup_skipped: bool,
    screen: Option<(Vec<Snapshot>, Duration)>,
    ripple_textures: [Option<MemoryRenderBuffer>; 2],
    cover: Id,
    stats: [Counter; 4],
}

const CURTAIN: usize = 0;
const RIPPLE: usize = 1;
const STARTUP: usize = 2;
const SCREEN: usize = 3;

impl std::fmt::Debug for Transitions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transitions")
            .field("policy", &self.policy)
            .field("curtain", &self.curtain)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl Transitions {
    pub fn new(now: Duration) -> Self {
        Self {
            policy: MotionPolicy::default(),
            now,
            born: now,
            curtain: Curtain::default(),
            manual_fade: ManualFade::default(),
            ripples: None,
            revealed: None,
            startup_skipped: false,
            screen: None,
            ripple_textures: [None, None],
            cover: Id::new(),
            stats: [Counter::default(); 4],
        }
    }

    /// Apply GNOME's motion policy. What it no longer allows ends.
    pub fn set_policy(&mut self, policy: MotionPolicy) {
        self.policy = policy;
        if !policy.allows_fades() {
            self.screen = None;
        }
        if !policy.allows_motion() {
            self.ripples = None;
        }
    }

    /// Milliseconds since `since` on the effects' own timeline: the
    /// slow-down factor stretches every delay and duration alike.
    fn elapsed(&self, since: Duration) -> f64 {
        ms(self.now.saturating_sub(since)) / self.policy.slowdown()
    }

    /// Advance to `now`, once per frame, before building any output's
    /// overlay. Finished effects are dropped here so an idle desktop
    /// carries none.
    pub fn advance(&mut self, now: Duration, locked: bool, lock_ready: bool, shell_ready: bool) {
        self.now = now;
        if self.curtain.observe(locked, lock_ready, now, self.policy) {
            self.stats[CURTAIN].started += 1;
        }
        let moving = self.curtain.moving(now);
        let lift = self.curtain.frame(now).map(|c| c.lift);
        self.stats[CURTAIN].sample(moving, lift);
        let shown = self.curtain.shown(now);
        self.manual_fade.advance(locked, shown, now, self.policy);
        let fading = matches!(self.manual_fade.shade, Shade::Fading { .. });
        let alpha =
            (self.manual_fade.armed && locked).then(|| f64::from(self.manual_fade.alpha(now)));
        self.manual_fade.stats.sample(fading, alpha);
        if self.revealed.is_none()
            && (shell_ready || locked || ms(now.saturating_sub(self.born)) >= STARTUP_HOLD_MS)
        {
            self.revealed = Some(now);
            self.stats[STARTUP].started += 1;
        }
        let cover = self.startup_cover();
        let startup = cover.is_some_and(|a| a < 1.0 && a > 0.0);
        self.stats[STARTUP].sample(startup, cover.map(f64::from));
        // Ripples are chrome: never over a lock.
        if locked
            || self
                .ripples
                .is_some_and(|(_, _, at)| self.elapsed(at) >= ripples_end_ms())
        {
            self.ripples = None;
        }
        let ring = self
            .ripples
            .and_then(|(_, _, at)| ripple_ring(0, self.elapsed(at)))
            .map(|(_, opacity)| opacity);
        self.stats[RIPPLE].sample(self.ripples.is_some(), ring);
        // The old screen is session content: never over a lock.
        if locked
            || self
                .screen
                .as_ref()
                .is_some_and(|(_, at)| screen_alpha(self.elapsed(*at)).is_none())
        {
            self.screen = None;
        }
        let screen = self
            .screen
            .as_ref()
            .and_then(|(_, at)| screen_alpha(self.elapsed(*at)))
            .map(f64::from);
        self.stats[SCREEN].sample(self.screen.is_some(), screen);
    }

    /// The lock curtain this frame (see [`Curtain::frame`]).
    pub fn curtain(&self) -> Option<CurtainFrame> {
        self.curtain.frame(self.now)
    }

    /// Whether the screen saver is active this frame: the curtain has
    /// landed ([`Curtain::shown`]) and, for a manual lock, its short
    /// lightbox has faded to black ([`ManualFade::active`]).
    pub fn lock_shown(&self) -> bool {
        self.curtain.shown(self.now) && self.manual_fade.active()
    }

    /// The current lock was asked for by the user: it gets GNOME's
    /// manual-lock beat and short-lightbox fade once its curtain lands.
    pub fn lock_manually(&mut self) {
        self.manual_fade.arm();
    }

    /// The manual lock's black lightbox opacity this frame, drawn over
    /// the whole output with the idle shield.
    pub fn manual_fade_alpha(&self) -> f32 {
        self.manual_fade.alpha(self.now)
    }

    /// User input: lights a manual lock's lightbox off.
    pub fn user_active(&mut self) {
        self.manual_fade.user_active();
    }

    /// `_wakeUpScreen`: lights an active manual lock's lightbox off.
    pub fn wake_up_screen(&mut self) {
        self.manual_fade.wake_up_screen();
    }

    /// The idle shield is fully black over the locked session: the
    /// screen saver is active even after an interrupted manual fade.
    pub fn idle_shield_lit(&mut self) {
        self.manual_fade.idle_shield_lit();
    }

    /// Whether an effect still needs frames (as of the last
    /// [`advance`](Self::advance)): a slide, its wait for the lock
    /// surface, the startup cover, ripples or the old screen. The frame
    /// after one ends draws without it.
    pub fn running(&self) -> bool {
        self.curtain.waiting.is_some()
            || self.curtain.leg.is_some()
            || self.manual_fade.running()
            || self.startup_cover().is_some()
            || self.ripples.is_some()
            || self.screen.is_some()
    }

    /// Ripple out of the hot corner at `corner` (global logical);
    /// `mirrored` for a right-to-left top-right corner. GNOME plays
    /// them only while the overview animates; they are motion, so never
    /// under reduced motion or with animations off.
    pub fn ripple(&mut self, corner: Point<i32, Logical>, mirrored: bool) {
        if self.policy.allows_motion() {
            self.ripples = Some((corner, mirrored, self.now));
            self.stats[RIPPLE].started += 1;
        }
    }

    /// Whether a monitor change should capture the old screen first.
    pub fn wants_screen_snapshot(&self) -> bool {
        self.policy.allows_fades()
    }

    /// The monitors changed: fade out the old screen, one XRGB8888
    /// picture per output, over the new layout.
    pub fn screen_changed(&mut self, pictures: Vec<(Option<String>, i32, i32, Vec<u8>)>) {
        if pictures.is_empty() || !self.policy.allows_fades() {
            return;
        }
        let snapshots = pictures
            .into_iter()
            .map(|(output, w, h, pixels)| Snapshot {
                output,
                buffer: MemoryRenderBuffer::from_slice(
                    &pixels,
                    Fourcc::Xrgb8888,
                    (w, h),
                    1,
                    Transform::Normal,
                    None,
                ),
                size: (f64::from(w), f64::from(h)).into(),
            })
            .collect();
        self.screen = Some((snapshots, self.now));
        self.stats[SCREEN].started += 1;
    }

    /// Drop the startup cover before it is revealed: a frozen proof
    /// clock would hold it black, as nothing would move it.
    pub fn skip_startup(&mut self) {
        if self.revealed.is_none() {
            self.revealed = Some(self.now);
            self.startup_skipped = true;
        }
    }

    fn startup_cover(&self) -> Option<f32> {
        if self.startup_skipped {
            return None;
        }
        match self.revealed {
            None => Some(1.0),
            Some(_) if !self.policy.allows_fades() => None,
            Some(at) => startup_alpha(self.elapsed(at)),
        }
    }

    /// The overlay for one output of `size` physical pixels seen through
    /// `view` (`output`: its connector, `None` nested).
    #[allow(clippy::too_many_arguments)]
    pub fn overlay(
        &mut self,
        renderer: &mut GlesRenderer,
        wallpaper: &mut crate::wallpaper::Wallpaper,
        view: View,
        size: Size<i32, Physical>,
        geometry: tuna_wallpaper::background::Geometry,
        output: Option<&str>,
        locked: bool,
        lock_blur: Option<(f32, f32)>,
    ) -> Overlay {
        let mut overlay = Overlay::default();
        let whole = Rectangle::from_size(size);
        if let Some(alpha) = self.startup_cover() {
            overlay.solids.push(solid(
                &self.cover,
                whole,
                Color32F::new(0.0, 0.0, 0.0, alpha),
            ));
        }
        if let Some((snapshots, at)) = self.screen.as_ref().filter(|_| !locked) {
            let alpha = screen_alpha(self.elapsed(*at));
            if let (Some(alpha), Some(snapshot)) = (
                alpha,
                snapshots.iter().find(|s| s.output.as_deref() == output),
            ) {
                // The whole old picture over the output's new size, as
                // GNOME's ScreenTransition is bound to the stage's: left
                // to itself Smithay takes a source rectangle of the drawn
                // size and would crop or clamp a picture of another mode.
                overlay.textures.extend(
                    MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        Point::<f64, Physical>::from((0.0, 0.0)),
                        &snapshot.buffer,
                        Some(alpha),
                        Some(Rectangle::from_size(snapshot.size)),
                        Some((size.w, size.h).into()),
                        Kind::Unspecified,
                    )
                    .ok(),
                );
            }
        }
        if let Some((corner, mirrored, at)) = self.ripples {
            let texture = self.ripple_textures[usize::from(mirrored)]
                .get_or_insert_with(|| {
                    MemoryRenderBuffer::from_slice(
                        &ripple_pixels(RIPPLE_SIZE as u32, mirrored),
                        Fourcc::Argb8888,
                        (RIPPLE_SIZE, RIPPLE_SIZE),
                        1,
                        Transform::Normal,
                        None,
                    )
                })
                .clone();
            let origin = view.physical(f64::from(corner.x), f64::from(corner.y));
            // The whole box scaled, as GNOME scales the actor: left to
            // itself Smithay would draw the top-left `side` pixels of
            // the full-size box unscaled.
            let whole =
                Rectangle::from_size((f64::from(RIPPLE_SIZE), f64::from(RIPPLE_SIZE)).into());
            // Later rings draw above earlier ones: topmost first.
            for ring in (0..RIPPLES.len()).rev() {
                let Some((scale, opacity)) = ripple_ring(ring, self.elapsed(at)) else {
                    continue;
                };
                let side = (f64::from(RIPPLE_SIZE) * scale * view.scale).round() as i32;
                if side <= 0 || opacity <= 0.0 {
                    continue;
                }
                let x = if mirrored { origin.x - side } else { origin.x };
                overlay.textures.extend(
                    MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        Point::<f64, Physical>::from((f64::from(x), f64::from(origin.y))),
                        &texture,
                        Some(opacity as f32),
                        Some(whole),
                        Some((side, side).into()),
                        Kind::Unspecified,
                    )
                    .ok(),
                );
            }
        }
        // After authentication: the lock background lifting off the
        // session (while locked the curtain moves the lock layer itself).
        if let Some(curtain) = self.curtain().filter(|_| !locked) {
            overlay.textures.extend(wallpaper.lock_element(
                renderer,
                (size.w, size.h),
                geometry,
                lock_blur,
                curtain.lift_px(size.h),
                curtain.alpha,
            ));
        }
        overlay
    }

    /// Per-family counters for the compositor state document.
    pub fn diagnostics(&self) -> serde_json::Value {
        let mut curtain = self.stats[CURTAIN].json();
        curtain["alpha"] = serde_json::json!(self.curtain().map(|c| c.alpha));
        let mut manual_fade = self.manual_fade.stats.json();
        manual_fade["phase"] = serde_json::json!(self.manual_fade.phase());
        serde_json::json!({
            "lock_curtain": curtain,
            "manual_fade": manual_fade,
            "hot_corner_ripples": self.stats[RIPPLE].json(),
            "startup": self.stats[STARTUP].json(),
            "monitor_change": self.stats[SCREEN].json(),
        })
    }
}

/// A translucent solid whose commit tracks its colour, so the damage
/// tracker repaints it as it fades.
fn solid(id: &Id, rect: Rectangle<i32, Physical>, color: Color32F) -> SolidColorRenderElement {
    let commit = (color.a() * 1000.0).round() as usize;
    SolidColorRenderElement::new(id.clone(), rect, commit, color, Kind::Unspecified)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(level: MotionLevel) -> MotionPolicy {
        MotionPolicy::new(level, 1.0)
    }

    fn at(start: Duration, ms: u64) -> Duration {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn curves_match_clutter() {
        assert_eq!(ease_out_quad(0.5), 0.75);
        assert_eq!(ease_out_quad(2.0), 1.0);
    }

    #[test]
    fn locking_waits_for_the_surface_then_lowers_over_250_ms() {
        let t = Duration::ZERO;
        let mut curtain = Curtain::default();
        assert!(
            curtain.frame(t).is_none(),
            "unlocked and lifted: no curtain"
        );
        assert!(!curtain.observe(true, false, t, policy(MotionLevel::Full)));
        assert_eq!(
            curtain.frame(t).unwrap().lift,
            1.0,
            "held up for the surface"
        );
        assert!(curtain.observe(true, true, at(t, 40), policy(MotionLevel::Full)));
        let mid = curtain.frame(at(t, 165)).unwrap();
        assert!((mid.lift - 0.25).abs() < 1e-9, "ease-out-quad half way");
        assert!(curtain.moving(at(t, 165)));
        assert!(!curtain.observe(true, true, at(t, 290), policy(MotionLevel::Full)));
        assert_eq!(curtain.frame(at(t, 290)).unwrap().lift, 0.0);
        assert!(!curtain.moving(at(t, 290)));
    }

    /// The shell reports the screen saver active, and gnome-settings-daemon
    /// blanks the screen, only from here (#1050 guppy lock frame: a blank
    /// right after locking froze the curtain on its first frame, the clock
    /// off screen).
    #[test]
    fn the_lock_screen_is_shown_only_once_the_curtain_lands() {
        let t = Duration::ZERO;
        let mut fx = Transitions::new(t);
        fx.set_policy(policy(MotionLevel::Full));
        fx.advance(t, false, false, true);
        assert!(!fx.lock_shown(), "unlocked");
        fx.advance(at(t, 10), true, false, true);
        assert!(!fx.lock_shown(), "waiting for the lock surface");
        fx.advance(at(t, 20), true, true, true);
        fx.advance(at(t, 27), true, true, true);
        let first = fx.curtain().unwrap().lift;
        assert!(first > 0.9, "the first frame is still almost off: {first}");
        assert!(!fx.lock_shown(), "the first frame of the lowering");
        fx.advance(at(t, 145), true, true, true);
        assert!(!fx.lock_shown(), "half way down");
        fx.advance(at(t, 270), true, true, true);
        assert_eq!(fx.curtain().unwrap().lift, 0.0);
        assert!(fx.lock_shown(), "landed");
        fx.advance(at(t, 400), true, true, true);
        assert!(fx.lock_shown(), "stays shown while locked");
        fx.advance(at(t, 1000), false, true, true);
        assert!(!fx.lock_shown(), "unlocking hides it at once");
        // Locked again mid-lift: shown once it has settled back down.
        fx.advance(at(t, 1100), true, true, true);
        assert!(!fx.lock_shown(), "settling back down");
        fx.advance(at(t, 1350), true, true, true);
        assert!(fx.lock_shown());

        // A missing lock surface: shown once the bare background lands.
        let mut fx = Transitions::new(t);
        fx.set_policy(policy(MotionLevel::Full));
        fx.advance(t, true, false, true);
        fx.advance(at(t, 500), true, false, true);
        assert!(!fx.lock_shown());
        fx.advance(at(t, 750), true, false, true);
        assert!(fx.lock_shown());

        // With animations off at once; under reduced motion after the fade.
        let mut fx = Transitions::new(t);
        fx.set_policy(policy(MotionLevel::Off));
        fx.advance(t, true, true, true);
        assert!(fx.lock_shown(), "animations off: no lowering to wait for");
        let mut fx = Transitions::new(t);
        fx.set_policy(policy(MotionLevel::FadeOnly));
        fx.advance(t, true, true, true);
        fx.advance(at(t, 125), true, true, true);
        assert!(!fx.lock_shown(), "mid fade");
        fx.advance(at(t, 250), true, true, true);
        assert!(fx.lock_shown());
    }

    /// screenShield.js `_lockScreenShown` for `lock(true)`: the curtain
    /// lands, a 300 ms beat, the short lightbox eases to black over
    /// MANUAL_FADE_TIME, and only then is the screen saver active.
    #[test]
    fn a_manual_lock_beats_then_fades_to_black_before_going_active() {
        let t = Duration::ZERO;
        let mut fx = Transitions::new(t);
        fx.set_policy(policy(MotionLevel::Full));
        fx.advance(t, false, false, true);
        fx.lock_manually();
        fx.advance(t, true, true, true);
        assert_eq!(fx.manual_fade.phase(), "landing");
        fx.advance(at(t, 250), true, true, true);
        assert_eq!(fx.curtain().unwrap().lift, 0.0, "landed");
        assert_eq!(fx.manual_fade.phase(), "beat");
        assert!(!fx.lock_shown(), "not active during the beat");
        assert!(fx.running(), "the beat needs its deadline");
        fx.advance(at(t, 549), true, true, true);
        assert_eq!(fx.manual_fade_alpha(), 0.0, "still the beat");
        fx.advance(at(t, 550), true, true, true);
        assert_eq!(fx.manual_fade.phase(), "fading");
        assert_eq!(fx.manual_fade_alpha(), 0.0);
        assert_eq!(fx.manual_fade.stats.started, 1);
        fx.advance(at(t, 700), true, true, true);
        assert!(
            (fx.manual_fade_alpha() - 0.75).abs() < 1e-6,
            "ease-out quad half way"
        );
        assert!(!fx.lock_shown(), "not active mid fade");
        fx.advance(at(t, 850), true, true, true);
        assert_eq!(fx.manual_fade.phase(), "lit");
        assert_eq!(fx.manual_fade_alpha(), 1.0);
        assert!(fx.lock_shown(), "active once black");
        assert!(!fx.running(), "a lit lightbox needs no frames");
        let doc = fx.diagnostics();
        assert_eq!(doc["manual_fade"]["phase"], "lit");
        assert_eq!(doc["manual_fade"]["value"], 1.0);
        // Activity lights it off at once; the shield stays active.
        fx.user_active();
        fx.advance(at(t, 900), true, true, true);
        assert_eq!(fx.manual_fade_alpha(), 0.0);
        assert!(fx.lock_shown());
        // Unlocking ends it; the next lock is not manual unless asked.
        fx.advance(at(t, 2000), false, true, true);
        assert_eq!(
            fx.diagnostics()["manual_fade"]["value"],
            serde_json::Value::Null
        );
        fx.advance(at(t, 3000), true, true, true);
        fx.advance(at(t, 3250), true, true, true);
        assert!(
            fx.lock_shown(),
            "idle and logind locks are active as they land"
        );
        assert_eq!(fx.manual_fade.phase(), "none");
        assert_eq!(fx.manual_fade_alpha(), 0.0);
    }

    #[test]
    fn input_during_the_beat_is_ignored_and_during_the_fade_cancels_active() {
        let t = Duration::ZERO;
        let mut fx = Transitions::new(t);
        fx.set_policy(policy(MotionLevel::Full));
        fx.lock_manually();
        fx.advance(t, true, true, true);
        fx.advance(at(t, 250), true, true, true);
        // No user-active watch before `_activateFade`.
        fx.user_active();
        fx.advance(at(t, 400), true, true, true);
        assert_eq!(fx.manual_fade.phase(), "beat");
        fx.advance(at(t, 700), true, true, true);
        fx.user_active();
        fx.advance(at(t, 701), true, true, true);
        assert_eq!(fx.manual_fade_alpha(), 0.0, "lit off at once");
        fx.advance(at(t, 2000), true, true, true);
        assert!(
            !fx.lock_shown(),
            "an interrupted fade never sets the shield active"
        );
        // `_wakeUpScreen` wakes only an active shield.
        let mut fade = ManualFade::default();
        fade.arm();
        let full = policy(MotionLevel::Full);
        fade.advance(true, true, t, full);
        fade.advance(true, true, at(t, 300), full);
        fade.wake_up_screen();
        assert_eq!(fade.phase(), "fading", "not active yet: no wake");
        fade.advance(true, true, at(t, 600), full);
        fade.wake_up_screen();
        assert_eq!(fade.phase(), "off");
    }

    /// GNOME's `_onStatusChanged(IDLE)` activates a lock whose short
    /// lightbox was lit off: an interrupted manual fade must not leave the
    /// screen saver inactive for the rest of the lock.
    #[test]
    fn an_interrupted_manual_fade_goes_active_once_the_idle_shield_is_black() {
        let t = Duration::ZERO;
        let mut fx = Transitions::new(t);
        fx.set_policy(policy(MotionLevel::Full));
        fx.lock_manually();
        fx.advance(t, true, true, true);
        fx.advance(at(t, 250), true, true, true);
        fx.advance(at(t, 700), true, true, true);
        fx.user_active();
        fx.advance(at(t, 701), true, true, true);
        fx.advance(at(t, 60_000), true, true, true);
        assert!(!fx.lock_shown(), "interrupted: not active yet");
        fx.idle_shield_lit();
        fx.advance(at(t, 60_001), true, true, true);
        assert!(fx.lock_shown(), "the idle shield activates it");
        // Unlocking still clears it for the next lock.
        fx.advance(at(t, 61_000), false, true, true);
        fx.lock_manually();
        fx.advance(at(t, 62_000), true, true, true);
        fx.advance(at(t, 62_250), true, true, true);
        assert!(!fx.lock_shown(), "the next manual lock beats again");
    }

    #[test]
    fn the_beat_is_never_adjusted_and_the_fade_follows_the_motion_policy() {
        let t = Duration::ZERO;
        // Animations off: the curtain lands at once, the beat still
        // waits 300 ms, then the lightbox is black at once.
        let mut fx = Transitions::new(t);
        fx.set_policy(policy(MotionLevel::Off));
        fx.lock_manually();
        fx.advance(t, true, true, true);
        assert_eq!(fx.manual_fade.phase(), "beat");
        fx.advance(at(t, 299), true, true, true);
        assert!(!fx.lock_shown());
        fx.advance(at(t, 300), true, true, true);
        assert_eq!(fx.manual_fade_alpha(), 1.0);
        assert!(fx.lock_shown());
        // Reduced Motion keeps the fade; the slow-down stretches it but
        // not the beat.
        let mut fade = ManualFade::default();
        fade.arm();
        let reduced = policy(MotionLevel::FadeOnly);
        fade.advance(true, true, t, reduced);
        fade.advance(true, true, at(t, 450), reduced);
        assert!((fade.alpha(at(t, 450)) - 0.75).abs() < 1e-6);
        let mut fade = ManualFade::default();
        fade.arm();
        let slow = MotionPolicy::new(MotionLevel::Full, 2.0);
        fade.advance(true, true, t, slow);
        assert!(
            fade.advance(true, true, at(t, 300), slow),
            "the beat is 300 ms"
        );
        fade.advance(true, true, at(t, 600), slow);
        assert!((fade.alpha(at(t, 600)) - 0.75).abs() < 1e-6, "600 ms fade");
        assert!(!fade.active());
        fade.advance(true, true, at(t, 900), slow);
        assert!(fade.active());
    }

    #[test]
    fn a_missing_lock_surface_lowers_the_bare_background_after_the_wait() {
        let t = Duration::ZERO;
        let mut curtain = Curtain::default();
        curtain.observe(true, false, t, policy(MotionLevel::Full));
        assert!(!curtain.observe(true, false, at(t, 499), policy(MotionLevel::Full)));
        assert!(curtain.observe(true, false, at(t, 500), policy(MotionLevel::Full)));
    }

    #[test]
    fn unlocking_lifts_over_250_ms_and_relocking_settles_back() {
        let t = Duration::ZERO;
        let mut curtain = Curtain::default();
        curtain.observe(true, true, t, policy(MotionLevel::Full));
        curtain.observe(true, true, at(t, 250), policy(MotionLevel::Full));
        // A full lift: 250 ms.
        assert!(curtain.observe(false, true, at(t, 1000), policy(MotionLevel::Full)));
        assert!((curtain.frame(at(t, 1125)).unwrap().lift - 0.75).abs() < 1e-9);
        curtain.observe(false, false, at(t, 1250), policy(MotionLevel::Full));
        assert!(
            curtain.frame(at(t, 1250)).is_none(),
            "lifted off: nothing drawn"
        );
        // Unlocked part way down: the lift still takes 250 ms.
        let mut curtain = Curtain::default();
        curtain.observe(true, true, t, policy(MotionLevel::Full));
        let raised = curtain.frame(at(t, 73)).unwrap().lift;
        curtain.observe(false, true, at(t, 73), policy(MotionLevel::Full));
        let leg = curtain.leg.unwrap();
        assert_eq!(leg.duration, CURTAIN_LIFT_MS);
        assert!((leg.from - raised).abs() < 1e-9);
        // Locked again mid-lift: back down over 250 ms from where it is.
        let here = curtain.frame(at(t, 100)).unwrap().lift;
        assert!(curtain.observe(true, true, at(t, 100), policy(MotionLevel::Full)));
        assert!((curtain.frame(at(t, 100)).unwrap().lift - here).abs() < 1e-9);
        curtain.observe(true, true, at(t, 350), policy(MotionLevel::Full));
        assert_eq!(curtain.frame(at(t, 350)).unwrap().lift, 0.0);
    }

    #[test]
    fn unlocking_before_the_curtain_lowers_starts_no_lift() {
        let t = Duration::ZERO;
        let mut curtain = Curtain::default();
        curtain.observe(true, false, t, policy(MotionLevel::Full));
        assert!(!curtain.observe(false, false, at(t, 10), policy(MotionLevel::Full)));
        assert!(!curtain.moving(at(t, 10)));
        assert!(curtain.frame(at(t, 10)).is_none());
    }

    #[test]
    fn the_curtain_is_instant_with_animations_off_and_fades_under_reduced_motion() {
        let t = Duration::ZERO;
        let mut curtain = Curtain::default();
        curtain.observe(true, true, t, policy(MotionLevel::Off));
        assert_eq!(curtain.frame(t).unwrap().lift, 0.0);
        assert!(!curtain.moving(t));
        curtain.observe(false, true, at(t, 1), policy(MotionLevel::Off));
        assert!(curtain.frame(at(t, 1)).is_none());

        let mut curtain = Curtain::default();
        curtain.observe(true, true, t, policy(MotionLevel::FadeOnly));
        let mid = curtain.frame(at(t, 125)).unwrap();
        assert_eq!(mid.lift, 0.0, "reduced motion never slides");
        assert!((mid.alpha - 0.75).abs() < 1e-6);
    }

    #[test]
    fn ripple_box_is_a_translucent_quarter_disc() {
        let px = ripple_pixels(52, false);
        let alpha = |x: u32, y: u32| px[((y * 52 + x) * 4 + 3) as usize];
        assert_eq!(alpha(0, 0), 51, "20% white at the corner");
        assert_eq!(alpha(51, 51), 0, "outside the curve");
        let mirrored = ripple_pixels(52, true);
        assert_eq!(mirrored[(51 * 4 + 3) as usize], 51);
    }

    /// Headless GL harness: surfaceless EGL, or `None` when this
    /// machine has no EGL (the test skips instead of failing).
    #[cfg(feature = "drm")]
    fn headless_renderer() -> Option<GlesRenderer> {
        use smithay::backend::egl::native::EGLSurfacelessDisplay;
        use smithay::backend::egl::{EGLContext, EGLDisplay};
        let display = unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }.ok()?;
        let context = EGLContext::new(&display).ok()?;
        unsafe { GlesRenderer::new(context) }.ok()
    }

    /// The effects' textures over a `size` output at the origin, at
    /// scale 1.
    #[cfg(feature = "drm")]
    fn textures(
        fx: &mut Transitions,
        renderer: &mut GlesRenderer,
        size: (i32, i32),
    ) -> Vec<MemoryRenderBufferRenderElement<GlesRenderer>> {
        let view = View {
            offset: (0, 0),
            scale: 1.0,
        };
        let geometry = tuna_wallpaper::background::Geometry {
            physical: [size.0 as u32, size.1 as u32],
            origin: [0, 0],
            desktop: [0, 0, size.0, size.1],
            scale_bits: 1.0f64.to_bits(),
        };
        let mut wallpaper = crate::wallpaper::Wallpaper::new();
        fx.overlay(
            renderer,
            &mut wallpaper,
            view,
            size.into(),
            geometry,
            None,
            false,
            None,
        )
        .textures
    }

    /// GNOME scales the ripple actor: a ring is the whole box drawn at
    /// the ring's size, not the box's top-left corner unscaled (#1106).
    #[cfg(feature = "drm")]
    #[test]
    fn ripples_draw_the_whole_box_at_each_rings_scale() {
        use smithay::backend::renderer::element::Element;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("ripple GL test skipped: no surfaceless EGL");
            return;
        };
        let t = Duration::ZERO;
        let whole = Rectangle::from_size((f64::from(RIPPLE_SIZE), f64::from(RIPPLE_SIZE)).into());
        for mirrored in [false, true] {
            let mut fx = Transitions::new(t);
            fx.advance(t, false, false, true);
            fx.ripple((200, 0).into(), mirrored);
            fx.advance(at(t, 415), false, false, true);
            let rings = textures(&mut fx, &mut renderer, (400, 300));
            // Topmost first: the last ring, still small, down to the
            // first, grown past the box.
            let sides: Vec<i32> = (0..RIPPLES.len())
                .rev()
                .map(|ring| {
                    let (scale, _) = ripple_ring(ring, 415.0).unwrap();
                    (f64::from(RIPPLE_SIZE) * scale).round() as i32
                })
                .collect();
            assert_eq!(sides, [7, 39, 62]);
            assert_eq!(rings.len(), sides.len());
            for (ring, side) in rings.iter().zip(sides) {
                assert_eq!(ring.src(), whole, "a {side}px ring samples the whole box");
                let x = if mirrored { 200 - side } else { 200 };
                assert_eq!(
                    ring.geometry(1.0.into()),
                    Rectangle::new((x, 0).into(), (side, side).into())
                );
            }
        }
    }

    /// GNOME's ScreenTransition is bound to the stage: the old picture
    /// covers the output's new size whole, not cropped to it or clamped
    /// at its edge (#1106).
    #[cfg(feature = "drm")]
    #[test]
    fn a_monitor_change_fades_the_whole_old_picture_over_the_new_size() {
        use smithay::backend::renderer::element::Element;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("monitor change GL test skipped: no surfaceless EGL");
            return;
        };
        let t = Duration::ZERO;
        let mut fx = Transitions::new(t);
        fx.advance(t, false, false, true);
        fx.screen_changed(vec![(None, 4, 2, vec![0; 32])]);
        fx.advance(at(t, 100), false, false, true);
        // The same mode, a larger one and a smaller one.
        for size in [(4, 2), (8, 6), (2, 1)] {
            let old = textures(&mut fx, &mut renderer, size);
            assert_eq!(old.len(), 1);
            assert_eq!(old[0].src(), Rectangle::from_size((4.0, 2.0).into()));
            assert_eq!(
                old[0].geometry(1.0.into()),
                Rectangle::from_size(size.into())
            );
        }
    }

    /// GNOME 51's own hot-corner ripples, sampled by
    /// `tests/gnome-reference/desktop-motion.js`, against the rings
    /// `overlay` draws on the effects' own timeline.
    #[test]
    fn hot_corner_ripples_match_the_gnome_51_capture() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/desktop-motion-reference.json"
        ))
        .unwrap();
        let family = &reference["families"]["ripples"];
        let transitions = family["transitions"].as_array().unwrap();
        let samples = family["samples"].as_array().unwrap();
        assert_eq!(transitions.len(), 3 * RIPPLES.len());
        assert_eq!(samples.len(), 11);
        for (ring, (delay, duration, _, _, final_scale)) in RIPPLES.into_iter().enumerate() {
            let actor = format!("ring{}", ring + 1);
            let own: Vec<_> = transitions.iter().filter(|t| t["actor"] == actor).collect();
            assert_eq!(own.len(), 3, "{actor}: opacity, scale-x and scale-y");
            for transition in own {
                assert_eq!(transition["delay_ms"].as_f64(), Some(delay), "{actor}");
                assert_eq!(
                    transition["duration_ms"].as_f64(),
                    Some(duration),
                    "{actor}"
                );
            }

            let start = Duration::from_secs(5);
            let mut fx = Transitions::new(start);
            fx.advance(start, false, false, true);
            fx.ripple((0, 0).into(), false);
            for sample in samples {
                let t = sample["t_ms"].as_u64().unwrap();
                fx.advance(at(start, t), false, false, true);
                // A finished ring is not drawn; GNOME leaves its actor at
                // the final scale, invisible.
                let (scale, opacity) = fx
                    .ripples
                    .and_then(|(_, _, since)| ripple_ring(ring, fx.elapsed(since)))
                    .unwrap_or((final_scale, 0.0));
                let gnome = sample[&actor]["opacity"].as_f64().unwrap() / 255.0;
                // GNOME truncates opacity to 8 bits.
                assert!(
                    (opacity - gnome).abs() < 1.0 / 255.0 + 1e-4,
                    "{actor} opacity at {t} ms: {opacity}, GNOME {gnome}"
                );
                for axis in 0..2 {
                    let gnome = sample[&actor]["scale"][axis].as_f64().unwrap();
                    // The reference keeps five decimals.
                    assert!(
                        (scale - gnome).abs() <= 1e-5,
                        "{actor} scale at {t} ms: {scale}, GNOME {gnome}"
                    );
                }
            }
        }
    }

    #[test]
    fn ripples_start_at_the_pressed_monitors_corner() {
        let outputs = [
            (Rectangle::new((0, 0).into(), (1280, 800).into()), true),
            (Rectangle::new((1280, 0).into(), (1920, 1080).into()), false),
        ];
        let corner = |x, y, rtl| hot_corner(&outputs, Point::from((x, y)), rtl);
        assert_eq!(corner(0.0, 0.0, false), Some(((0, 0).into(), false)));
        assert_eq!(corner(1290.0, 0.0, false), Some(((1280, 0).into(), false)));
        assert_eq!(corner(3199.0, 0.0, true), Some(((3200, 0).into(), true)));
        assert_eq!(hot_corner(&[], Point::from((0.0, 0.0)), false), None);
    }

    /// The GNOME 51 lock curtain and screen transition recorded by
    /// `tests/gnome-reference/shield-motion.js`.
    fn shield_reference(family: &str) -> serde_json::Value {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/shield-motion-reference.json"
        ))
        .unwrap();
        reference["families"][family].clone()
    }

    /// The family's one transition: its (duration, delay), ease-out quad.
    fn shield_timing(family: &serde_json::Value, property: &str) -> (f64, f64) {
        let transitions = family["transitions"].as_array().unwrap();
        assert_eq!(transitions.len(), 1);
        let transition = &transitions[0];
        assert_eq!(transition["property"], property);
        assert_eq!(transition["mode"], "EASE_OUT_QUAD");
        (
            transition["duration_ms"].as_f64().unwrap(),
            transition["delay_ms"].as_f64().unwrap(),
        )
    }

    /// The curtain `fx` draws at every time GNOME was sampled, counted
    /// from `start`, against GNOME's translation and opacity.
    fn assert_curtain_drawn_as(
        fx: &mut Transitions,
        family: &serde_json::Value,
        start: Duration,
        locked: bool,
    ) {
        for sample in family["samples"].as_array().unwrap() {
            let t = sample["t_ms"].as_u64().unwrap();
            fx.advance(at(start, t), locked, true, true);
            let curtain = &sample["curtain"];
            let height = curtain["size"][1].as_f64().unwrap();
            // A lifted curtain is not drawn; GNOME leaves its actor a
            // whole screen up.
            let drawn = fx.curtain().unwrap_or(CurtainFrame {
                lift: 1.0,
                alpha: 1.0,
            });
            let gnome = curtain["translation"][1].as_f64().unwrap();
            // The reference keeps five decimals.
            assert!(
                (-drawn.lift * height - gnome).abs() <= 1e-4,
                "translation at {t} ms: {}, GNOME {gnome}",
                -drawn.lift * height
            );
            assert!((f64::from(drawn.lift_px(height as i32)) + gnome).abs() <= 0.5);
            let gnome = curtain["opacity"].as_f64().unwrap() / 255.0;
            assert!(
                (f64::from(drawn.alpha) - gnome).abs() < 1.0 / 255.0 + 1e-4,
                "opacity at {t} ms: {}, GNOME {gnome}",
                drawn.alpha
            );
        }
    }

    #[test]
    fn the_curtain_lowers_as_in_the_gnome_51_capture() {
        let family = shield_reference("curtain-lower");
        assert_eq!(
            shield_timing(&family, "translation-y"),
            (CURTAIN_LOWER_MS, 0.0)
        );
        let start = Duration::from_secs(5);
        let mut fx = Transitions::new(start);
        fx.advance(start, false, false, true);
        fx.advance(start, true, true, true);
        assert_curtain_drawn_as(&mut fx, &family, start, true);
    }

    #[test]
    fn the_curtain_lifts_as_in_the_gnome_51_capture() {
        let family = shield_reference("curtain-lift");
        assert_eq!(
            shield_timing(&family, "translation-y"),
            (CURTAIN_LIFT_MS, 0.0)
        );
        let mut fx = Transitions::new(Duration::ZERO);
        fx.advance(Duration::ZERO, true, true, true);
        let start = Duration::from_secs(5);
        fx.advance(start, true, true, true);
        fx.advance(start, false, true, true);
        assert_curtain_drawn_as(&mut fx, &family, start, false);
    }

    #[test]
    fn a_monitor_change_fades_as_in_the_gnome_51_capture() {
        let family = shield_reference("screen-transition");
        assert_eq!(
            shield_timing(&family, "opacity"),
            (SCREEN_FADE_MS, SCREEN_DELAY_MS)
        );
        let start = Duration::from_secs(5);
        let mut fx = Transitions::new(start);
        fx.advance(start, false, false, true);
        fx.screen_changed(vec![(None, 1, 1, vec![0; 4])]);
        for sample in family["samples"].as_array().unwrap() {
            let t = sample["t_ms"].as_u64().unwrap();
            fx.advance(at(start, t), false, false, true);
            // A finished fade is not drawn.
            let alpha = fx.stats[SCREEN].value.unwrap_or(0.0);
            let gnome = sample["screen"]["opacity"].as_f64().unwrap() / 255.0;
            // GNOME truncates opacity to 8 bits.
            assert!(
                (alpha - gnome).abs() < 1.0 / 255.0 + 1e-4,
                "opacity at {t} ms: {alpha}, GNOME {gnome}"
            );
        }
        assert!(fx.screen.is_none(), "the old picture is dropped");
    }

    #[test]
    fn startup_and_monitor_change_fade_on_gnome_timing() {
        assert_eq!(startup_alpha(0.0), Some(1.0));
        assert_eq!(startup_alpha(250.0), Some(0.25));
        assert_eq!(startup_alpha(500.0), None);
        assert_eq!(screen_alpha(200.0), Some(1.0), "held for the delay");
        assert_eq!(screen_alpha(500.0), Some(0.25));
        assert_eq!(screen_alpha(750.0), None);
    }

    #[test]
    fn effects_end_and_animations_off_starts_none() {
        let t = Duration::ZERO;
        let mut fx = Transitions::new(t);
        fx.advance(t, false, false, true);
        fx.ripple((0, 0).into(), false);
        fx.advance(at(t, 100), false, false, true);
        assert!(fx.stats[RIPPLE].active);
        assert!(fx.running());
        fx.advance(at(t, 2000), false, false, true);
        assert!(fx.ripples.is_none(), "idle holds no effect");
        assert!(fx.startup_cover().is_none());
        assert!(!fx.running(), "an idle desktop needs no frames");
        fx.set_policy(policy(MotionLevel::Off));
        fx.ripple((0, 0).into(), false);
        assert!(!fx.wants_screen_snapshot());
        assert!(fx.ripples.is_none());
        assert_eq!(fx.stats[RIPPLE].started, 1);
    }

    #[test]
    fn reduced_motion_keeps_fades_and_the_slowdown_stretches_them() {
        let t = Duration::ZERO;
        let mut fx = Transitions::new(t);
        fx.set_policy(policy(MotionLevel::FadeOnly));
        fx.advance(t, false, false, true);
        fx.screen_changed(vec![(None, 2, 2, vec![0; 16])]);
        fx.ripple((0, 0).into(), false);
        assert!(fx.screen.is_some(), "the monitor change is a fade");
        assert!(fx.ripples.is_none(), "ripples are motion");
        let mut fx = Transitions::new(t);
        fx.set_policy(MotionPolicy::new(MotionLevel::Full, 2.0));
        fx.advance(t, false, false, true);
        fx.screen_changed(vec![(None, 2, 2, vec![0; 16])]);
        fx.advance(at(t, 1499), false, false, true);
        assert!(fx.screen.is_some(), "750 ms at factor 2 lasts 1500 ms");
        fx.advance(at(t, 1500), false, false, true);
        assert!(fx.screen.is_none());
        let mut curtain = Curtain::default();
        curtain.observe(true, true, t, MotionPolicy::new(MotionLevel::Full, 2.0));
        assert!((curtain.leg.unwrap().duration - 500.0).abs() < 1e-9);
    }

    #[test]
    fn startup_holds_until_the_shell_is_ready_or_the_cap() {
        let t = Duration::ZERO;
        let mut fx = Transitions::new(t);
        fx.advance(at(t, 1000), false, false, false);
        assert_eq!(fx.startup_cover(), Some(1.0));
        fx.advance(at(t, 1200), false, false, true);
        assert_eq!(fx.startup_cover(), Some(1.0));
        fx.advance(at(t, 1450), false, false, true);
        assert_eq!(fx.startup_cover(), Some(0.25));
        let mut fx = Transitions::new(t);
        fx.advance(at(t, 3000), false, false, false);
        assert_eq!(fx.stats[STARTUP].started, 1, "never black for good");
        let mut fx = Transitions::new(t);
        fx.set_policy(policy(MotionLevel::Off));
        fx.advance(at(t, 10), false, false, true);
        assert!(fx.startup_cover().is_none(), "instant with animations off");
        let mut fx = Transitions::new(t);
        fx.skip_startup();
        fx.advance(at(t, 10), false, false, false);
        assert!(fx.startup_cover().is_none(), "a frozen clock skips it");
        assert_eq!(fx.stats[STARTUP].started, 0);
        assert!(!fx.running());
    }

    #[test]
    fn the_old_screen_and_ripples_never_show_over_a_lock() {
        let t = Duration::ZERO;
        let mut fx = Transitions::new(t);
        fx.advance(t, false, false, true);
        fx.screen_changed(vec![(None, 2, 2, vec![0; 16])]);
        fx.ripple((0, 0).into(), false);
        assert!(fx.screen.is_some() && fx.ripples.is_some());
        fx.advance(at(t, 100), true, false, true);
        assert!(fx.screen.is_none() && fx.ripples.is_none());
    }
}
