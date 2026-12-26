//! GNOME 51 window map/destroy effects (windowManager.js, tag 51.0).
//!
//! Import the last shown frame while the surface is alive. Only a destroy
//! effect copies that retained frame into an offscreen texture; destruction
//! never reads protocol state. Steady-state windows incur no offscreen copy.
use crate::animation_settings::{Animation, Curve, Track};
use crate::size_change::{RectF, Snapshot};
use smithay::backend::renderer::{
    element::surface::WaylandSurfaceRenderElement, gles::GlesRenderer,
};
use smithay::utils::{Logical, Rectangle};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;
use tuna_shell_control::motion::MotionPolicy;

type Rect = Rectangle<i32, Logical>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Normal,
    Dialog,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Map,
    Destroy,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub scale: (f64, f64),
    pub alpha: f32,
    pub pivot: (f64, f64),
}

pub fn duration(kind: Kind, policy: MotionPolicy) -> Duration {
    Duration::from_secs_f64(
        policy.adjust_ms(match kind {
            Kind::Normal => 150.0,
            Kind::Dialog => 100.0,
        }) / 1000.0,
    )
}
pub fn frame(kind: Kind, effect: Effect, progress: f64, policy: MotionPolicy) -> Frame {
    if !policy.allows_fades() {
        return Frame {
            scale: (1.0, 1.0),
            alpha: if effect == Effect::Map { 1.0 } else { 0.0 },
            pivot: (0.5, 0.5),
        };
    }
    shape(kind, effect, gnome_ease(kind, effect, progress), policy)
}
/// GNOME's curve for `effect`.
fn gnome_ease(kind: Kind, effect: Effect, progress: f64) -> f64 {
    let p = progress.clamp(0.0, 1.0);
    if kind == Kind::Normal && effect == Effect::Map {
        if p >= 1.0 {
            1.0
        } else if p <= 0.0 {
            0.0
        } else {
            1.0 - 2.0_f64.powf(-10.0 * p)
        }
    } else {
        1.0 - (1.0 - p).powi(2)
    }
}
/// The look of `effect` once it is `ease` of the way: past 1 where a spring
/// overshoots, which grows a scale but never an opacity.
fn shape(kind: Kind, effect: Effect, ease: f64, policy: MotionPolicy) -> Frame {
    let motion = policy.allows_motion();
    // Clutter interpolates the actor's opacity as a byte and truncates it
    // (GNOME 51 draws 94/255 ten milliseconds into a map).
    let opacity = |a: f64| ((255.0 * a.clamp(0.0, 1.0)) as u8) as f32 / 255.0;
    match (kind, effect) {
        (Kind::Normal, Effect::Map) => Frame {
            scale: if motion {
                ((0.01 + 0.99 * ease).max(0.0), (0.05 + 0.95 * ease).max(0.0))
            } else {
                (1.0, 1.0)
            },
            alpha: opacity(ease),
            pivot: (0.5, 1.0),
        },
        (Kind::Normal, Effect::Destroy) => Frame {
            scale: if motion {
                ((1.0 - 0.2 * ease).max(0.0), (1.0 - 0.2 * ease).max(0.0))
            } else {
                (1.0, 1.0)
            },
            alpha: opacity(1.0 - ease),
            pivot: (0.5, 0.5),
        },
        (Kind::Dialog, Effect::Map) => Frame {
            scale: (1.0, if motion { ease.max(0.0) } else { 1.0 }),
            alpha: if motion { opacity(ease) } else { 1.0 },
            pivot: (0.5, 0.5),
        },
        (Kind::Dialog, Effect::Destroy) => Frame {
            scale: (1.0, if motion { (1.0 - ease).max(0.0) } else { 1.0 }),
            alpha: if motion { 1.0 } else { opacity(1.0 - ease) },
            pivot: (0.5, 0.5),
        },
    }
}
/// How a map or destroy effect runs, settled when it starts: a settings
/// change reaches the next one. The motion policy still applies live.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Timing {
    /// GNOME's duration and curve for the window's kind.
    #[default]
    Gnome,
    /// Scroll mode's `window-open-animation` or `window-close-animation`
    /// (#2025).
    Set {
        /// From 0 to 1.
        track: Track,
        /// Seconds Reduced Motion's fade takes in place of a spring.
        fade: f64,
    },
}
impl Timing {
    fn new(animation: Option<Animation>, fade: f64) -> Self {
        animation.map_or(Self::Gnome, |animation| Self::Set {
            track: Track::new(animation, 0.0, 1.0, 0.0),
            fade,
        })
    }
    /// The configured track under `policy`; `None` for GNOME's effect.
    fn track(self, policy: MotionPolicy) -> Option<Track> {
        match self {
            Self::Gnome => None,
            Self::Set {
                track: Track::Spring(_),
                fade,
            } if !policy.allows_motion() => {
                let easing = Animation::Easing {
                    seconds: fade,
                    curve: Curve::EaseOutCubic,
                };
                Some(Track::new(easing, 0.0, 1.0, 0.0))
            }
            Self::Set { track, .. } => Some(track),
        }
    }
    fn duration(self, kind: Kind, policy: MotionPolicy) -> Duration {
        let seconds = match self.track(policy) {
            None => return duration(kind, policy),
            Some(Track::Spring(spring)) => spring.settle_time(),
            Some(Track::Eased { seconds, .. }) => seconds,
        };
        Duration::from_secs_f64(policy.adjust_ms(seconds * 1000.0) / 1000.0)
    }
    fn done(self, kind: Kind, elapsed: Duration, policy: MotionPolicy) -> bool {
        match self.track(policy) {
            None => elapsed >= duration(kind, policy),
            Some(track) => {
                !policy.allows_fades() || track.done_at(elapsed.as_secs_f64() / policy.slowdown())
            }
        }
    }
    fn frame(self, kind: Kind, effect: Effect, elapsed: Duration, policy: MotionPolicy) -> Frame {
        match self.track(policy) {
            Some(track) if !self.done(kind, elapsed, policy) => {
                let ease = track.value_at(elapsed.as_secs_f64() / policy.slowdown());
                shape(kind, effect, ease, policy)
            }
            Some(_) => frame(kind, effect, 1.0, policy),
            None => {
                let d = duration(kind, policy).as_secs_f64();
                let progress = if d > 0.0 {
                    elapsed.as_secs_f64() / d
                } else {
                    1.0
                };
                frame(kind, effect, progress, policy)
            }
        }
    }
    /// Whether the effect is over as it starts (`off`), so none runs.
    fn instant(self, kind: Kind, policy: MotionPolicy) -> bool {
        self.done(kind, Duration::ZERO, policy)
    }
}
pub fn rect(geometry: Rect, frame: Frame) -> RectF {
    rect_f(geometry.to_f64(), frame)
}
fn rect_f(geometry: RectF, frame: Frame) -> RectF {
    let w = geometry.size.w;
    let h = geometry.size.h;
    Rectangle::new(
        (
            geometry.loc.x + w * (1.0 - frame.scale.0) * frame.pivot.0,
            geometry.loc.y + h * (1.0 - frame.scale.1) * frame.pivot.1,
        )
            .into(),
        (w * frame.scale.0, h * frame.scale.1).into(),
    )
}
/// Lifecycle snapshots do not carry workspace transforms. Suppress them during
/// both keyboard slides and gestures rather than leaking content across spaces.
pub fn effects_allowed(overview: bool, gesture: bool, slide: bool, locked: bool) -> bool {
    !overview && !gesture && !slide && !locked
}
fn interrupted_close(mapping: bool, resizing: bool) -> Option<&'static str> {
    if mapping {
        Some("interrupted-map")
    } else if resizing {
        Some("interrupted-size-change")
    } else {
        None
    }
}
// A dead actor retains the presentation actually rendered during restore,
// rather than jumping back to normal geometry before its destroy curve.
fn retained_geometry(normal: Rect, presentation: RectF, transformed: bool) -> RectF {
    if transformed {
        presentation
    } else {
        normal.to_f64()
    }
}
fn live_snapshot_destination(
    geometry: RectF,
    source: smithay::utils::Size<i32, Logical>,
    view: crate::runtime::View,
) -> Rectangle<i32, smithay::utils::Physical> {
    // Smithay RescaleRenderElement first rounds the unscaled surface at the
    // output scale, then rounds its scaled SIZE independently of its origin.
    // Rounding transformed endpoints instead adds a row at fractional origins.
    let size = (
        ((f64::from(source.w) * view.scale).round() * geometry.size.w / f64::from(source.w)).round()
            as i32,
        ((f64::from(source.h) * view.scale).round() * geometry.size.h / f64::from(source.h)).round()
            as i32,
    );
    Rectangle::new(view.physical(geometry.loc.x, geometry.loc.y), size.into())
}

fn hidden_dead_actor(minimizing: bool, was_minimized: bool) -> bool {
    !minimizing && was_minimized
}
fn snapshot_allowed(count: usize, retained: u64, pixels: u64) -> bool {
    count < 32 && retained.saturating_add(pixels) <= 16 * 1024 * 1024
}
fn successors(stack: &[u64], visible: &HashSet<u64>) -> Vec<Option<u64>> {
    let mut result = vec![None; stack.len()];
    let mut next = None;
    for (rank, id) in stack.iter().enumerate().rev() {
        result[rank] = next;
        if visible.contains(id) {
            next = Some(*id);
        }
    }
    result
}
fn retire<T>(items: &mut Vec<T>, expired: impl Fn(&T) -> bool) -> Vec<T> {
    let mut removed = Vec::new();
    let mut active = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        if expired(&item) {
            removed.push(item);
        } else {
            active.push(item);
        }
    }
    *items = active;
    removed
}
struct Cached {
    geometry: Rect,
    presentation: RectF,
    scale: f64,
    kind: Kind,
    parent: Option<u64>,
    resizing: bool,
    restoring: bool,
    /// The rectangle its miniature in Mosaic's stash is drawn in.
    miniature: Option<Rect>,
    /// And above every window: nothing maximized or fullscreen covers it.
    stashed_on_top: bool,
    resize_snapshot: Option<
        smithay::backend::renderer::element::texture::TextureRenderElement<
            smithay::backend::renderer::gles::GlesTexture,
        >,
    >,
    brightness: f32,
    order: usize,
    elements: Vec<
        smithay::backend::renderer::element::utils::RescaleRenderElement<
            WaylandSurfaceRenderElement<GlesRenderer>,
        >,
    >,
    clip: Option<Rect>,
}
#[derive(Clone, Copy)]
struct MinRun {
    start: Duration,
    icon: RectF,
    monitor_sized: bool,
    /// Minimized as a miniature: it leaves from there, as Mosaic forgets
    /// the slot of a minimized window.
    stashed: Option<Stashed>,
}
/// A miniature in Mosaic's stash as last drawn.
#[derive(Clone, Copy)]
struct Stashed {
    /// Where its whole buffer (shadows included) was.
    buffer: RectF,
    /// Above every window.
    on_top: bool,
}
/// How a miniature of Mosaic's stash is drawn this frame: at rest in its
/// slot, or on its way to or from there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Miniature {
    /// Where its whole buffer (shadows included) lies.
    pub buffer: RectF,
    /// What it is cut to: the window without the client's shadow.
    pub clip: Rect,
    pub alpha: f32,
    /// Above every window; else it keeps its place in the stack.
    pub on_top: bool,
}
/// Whether `id` is drawn as a miniature above every window.
pub fn miniature_on_top(manager: &crate::windows::WindowManager, id: u64) -> bool {
    match manager.window_lifecycle().minimizing.get(&id) {
        Some(run) => run.stashed.is_some_and(|stashed| stashed.on_top),
        None => manager.mosaic_drawn_stash(id).is_some() && !manager.mosaic_stash_covered(id),
    }
}
/// The miniature window `id` is drawn as this frame, if it is one. `size`
/// is the buffer's of its `surface`.
pub fn miniature(
    manager: &crate::windows::WindowManager,
    id: u64,
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    size: smithay::utils::Size<i32, Logical>,
) -> Option<Miniature> {
    // The window in its buffer at the size it committed, which its slot is
    // made for: the manager's geometry may still be waiting for an answer.
    let body = Rect::new(
        crate::popup::window_geometry_loc(surface),
        crate::windows::committed_size(surface).unwrap_or(size),
    );
    let life = manager.window_lifecycle();
    let on_top = miniature_on_top(manager, id);
    let moving = |(buffer, alpha): (RectF, f32)| {
        let sx = buffer.size.w / f64::from(size.w.max(1));
        let sy = buffer.size.h / f64::from(size.h.max(1));
        let clip = RectF::new(
            (
                buffer.loc.x + f64::from(body.loc.x) * sx,
                buffer.loc.y + f64::from(body.loc.y) * sy,
            )
                .into(),
            (f64::from(body.size.w) * sx, f64::from(body.size.h) * sy).into(),
        );
        Miniature {
            buffer,
            clip: clip.to_i32_round(),
            alpha,
            on_top,
        }
    };
    if let Some(run) = life.minimizing.get(&id) {
        return life.minimizing_frame(id, run.stashed?.buffer).map(moving);
    }
    let (slot, scale) = manager.mosaic_drawn_stash(id)?;
    let buffer = crate::windows::stash_buffer(slot, scale, body.loc, size);
    let effect = life.restoring_frame(id, buffer).or_else(|| {
        let frame = life.opening_frame(id)?;
        Some((rect_f(buffer, frame), frame.alpha))
    });
    Some(effect.map_or(
        Miniature {
            buffer,
            clip: slot,
            alpha: 1.0,
            on_top,
        },
        moving,
    ))
}
struct Running {
    kind: Kind,
    start: Duration,
    timing: Timing,
}
impl Running {
    fn frame(&self, effect: Effect, now: Duration, policy: MotionPolicy) -> Frame {
        let elapsed = now.saturating_sub(self.start);
        self.timing.frame(self.kind, effect, elapsed, policy)
    }
    fn done(&self, now: Duration, policy: MotionPolicy) -> bool {
        let elapsed = now.saturating_sub(self.start);
        self.timing.done(self.kind, elapsed, policy)
    }
    fn duration(&self, policy: MotionPolicy) -> Duration {
        self.timing.duration(self.kind, policy)
    }
}
pub struct Ghost {
    pub id: u64,
    pub before: Option<u64>,
    order: usize,
    parent: Option<u64>,
    geometry: RectF,
    /// Where the window was cut to when it was last drawn
    /// ([`crate::windows::WindowManager::window_clip`]).
    clip: Option<Rect>,
    live_source_size: Option<smithay::utils::Size<i32, Logical>>,
    snapshot: Snapshot,
    pixels: u64,
    running: Running,
    minimizing: Option<MinRun>,
}
#[derive(Default)]
pub struct Lifecycle {
    known: HashSet<u64>,
    cache: HashMap<u64, Cached>,
    stack: Vec<u64>,
    opening: HashMap<u64, Running>,
    minimized: HashSet<u64>,
    restoring: HashMap<u64, MinRun>,
    minimizing: HashMap<u64, MinRun>,
    ghosts: Vec<Ghost>,
    history: VecDeque<serde_json::Value>,
    now: Duration,
    policy: MotionPolicy,
}
impl Lifecycle {
    fn suspend(&mut self, ids: HashSet<u64>) {
        self.opening.clear();
        self.restoring.clear();
        self.minimizing.clear();
        self.ghosts.clear();
        self.cache.clear();
        self.stack.clear();
        self.known = ids;
    }
    /// The renderer is being replaced. Close and minimize effects of dead
    /// windows end now, since their copies died with its context, and no
    /// cached element may carry an old texture into the next copy. Effects
    /// of live windows hold no texture and go on.
    pub fn invalidate_textures(&mut self) {
        self.cache.clear();
        for ghost in std::mem::take(&mut self.ghosts) {
            let effect = if ghost.minimizing.is_some() {
                "minimize"
            } else {
                "destroy"
            };
            self.record_run(ghost.id, effect, &ghost.running, "gpu-reset");
        }
    }
    pub fn running(&self) -> bool {
        !self.opening.is_empty()
            || !self.ghosts.is_empty()
            || !self.restoring.is_empty()
            || !self.minimizing.is_empty()
    }
    /// Whether per-window effect state still names window `id`. A running
    /// destroy effect (a ghost) is not counted: it owns only its own
    /// copy, and retires when the effect ends.
    pub fn holds(&self, id: u64) -> bool {
        self.known.contains(&id)
            || self.cache.contains_key(&id)
            || self.stack.contains(&id)
            || self.opening.contains_key(&id)
            || self.minimized.contains(&id)
            || self.restoring.contains_key(&id)
            || self.minimizing.contains_key(&id)
    }

    pub fn opening_frame(&self, id: u64) -> Option<Frame> {
        let run = self.opening.get(&id)?;
        Some(run.frame(Effect::Map, self.now, self.policy))
    }
    /// Whether `id` is drawn by its map or restore effect: from its own
    /// size, not scaled by a mosaic spring.
    pub fn arriving(&self, id: u64) -> bool {
        self.opening.contains_key(&id) || self.restoring.contains_key(&id)
    }
    pub fn is_minimizing(&self, id: u64) -> bool {
        self.minimizing.contains_key(&id)
    }
    /// The rectangle the last frame drew `id`'s miniature in, if it was one.
    pub fn drawn_miniature(&self, id: u64) -> Option<Rect> {
        self.cache.get(&id)?.miniature
    }
    /// The minimize frame of `id`, whose window otherwise shows at `normal`.
    pub fn minimizing_frame(&self, id: u64, normal: RectF) -> Option<(RectF, f32)> {
        let run = self.minimizing.get(&id)?;
        let normal = run.stashed.map_or(normal, |stashed| stashed.buffer);
        let d = crate::minimize::duration(self.policy).as_secs_f64();
        let progress = if d > 0.0 {
            self.now.saturating_sub(run.start).as_secs_f64() / d
        } else {
            1.0
        };
        let f = crate::minimize::frame(
            crate::minimize::Effect::Minimize,
            progress,
            self.policy,
            run.monitor_sized,
        );
        Some((
            crate::minimize::geometry(normal, run.icon, f.icon_weight),
            f.alpha,
        ))
    }
    pub fn restoring_frame(&self, id: u64, normal: RectF) -> Option<(RectF, f32)> {
        let run = self.restoring.get(&id)?;
        let d = crate::minimize::duration(self.policy).as_secs_f64();
        let progress = if d > 0.0 {
            self.now.saturating_sub(run.start).as_secs_f64() / d
        } else {
            1.0
        };
        let f = crate::minimize::frame(
            crate::minimize::Effect::Unminimize,
            progress,
            self.policy,
            run.monitor_sized,
        );
        Some((
            crate::minimize::geometry(normal, run.icon, f.icon_weight),
            f.alpha,
        ))
    }
    pub fn ghosts(&self) -> impl Iterator<Item = &Ghost> {
        self.ghosts.iter()
    }
    fn destroy_frame(&self, ghost: &Ghost) -> Frame {
        ghost.running.frame(Effect::Destroy, self.now, self.policy)
    }
    pub fn element(
        &self,
        ghost: &Ghost,
        renderer: &GlesRenderer,
        view: crate::runtime::View,
    ) -> Option<
        smithay::backend::renderer::element::texture::TextureRenderElement<
            smithay::backend::renderer::gles::GlesTexture,
        >,
    > {
        let f = self.destroy_frame(ghost);
        let clip = crate::runtime::slide_clip(ghost.clip, view);
        let (geometry, alpha) = if let Some(run) = ghost.minimizing {
            let d = crate::minimize::duration(self.policy).as_secs_f64();
            let progress = if d > 0.0 {
                self.now.saturating_sub(run.start).as_secs_f64() / d
            } else {
                1.0
            };
            let f = crate::minimize::frame(
                crate::minimize::Effect::Minimize,
                progress,
                self.policy,
                run.monitor_sized,
            );
            (
                crate::minimize::geometry(ghost.geometry, run.icon, f.icon_weight),
                f.alpha,
            )
        } else {
            (rect_f(ghost.geometry, f), f.alpha)
        };
        if let Some(source) = ghost.live_source_size {
            return crate::size_change::snapshot_element_in_rect(
                renderer,
                &ghost.snapshot,
                alpha,
                live_snapshot_destination(geometry, source, view),
                clip,
            );
        }
        crate::size_change::snapshot_element(
            renderer,
            &ghost.snapshot,
            &crate::size_change::Frame {
                live: geometry,
                live_scale: f.scale,
                live_visible: false,
                snapshot: geometry,
                snapshot_alpha: alpha,
            },
            view,
            clip,
        )
    }
    /// Record a minimize or unminimize.
    fn record(&mut self, id: u64, effect: &str, kind: Kind, outcome: &str) {
        let duration = crate::minimize::duration(self.policy);
        self.push_record(id, effect, kind, outcome, duration);
    }
    /// Record `run`, whose ghost may also finish a minimize.
    fn record_run(&mut self, id: u64, effect: &str, run: &Running, outcome: &str) {
        let duration = if effect == "minimize" {
            crate::minimize::duration(self.policy)
        } else {
            run.duration(self.policy)
        };
        self.push_record(id, effect, run.kind, outcome, duration);
    }
    fn push_record(
        &mut self,
        id: u64,
        effect: &str,
        kind: Kind,
        outcome: &str,
        duration: Duration,
    ) {
        self.history.push_back(serde_json::json!({
            "window": id, "effect": effect, "kind": format!("{kind:?}"),
            "outcome": outcome, "at_ms": self.now.as_millis(),
            "duration_ms": duration.as_millis(),
        }));
        while self.history.len() > 32 {
            self.history.pop_front();
        }
    }
    pub fn to_json(&self) -> serde_json::Value {
        let frame_json = |f: Frame| {
            serde_json::json!({
                "scale": f.scale, "alpha": f.alpha, "pivot": f.pivot,
            })
        };
        // Where the whole buffer (shadows included) is drawn this frame.
        let rf = |r: RectF| [r.loc.x, r.loc.y, r.size.w, r.size.h];
        let drawn = |id: &u64| self.cache.get(id).map(|c| rf(c.presentation));
        let opening: Vec<_> = self
            .opening
            .iter()
            .map(|(id, run)| {
                serde_json::json!({
                    "window": id, "kind": format!("{:?}",run.kind),
                    "elapsed_ms": self.now.saturating_sub(run.start).as_millis(),
                    "duration_ms": run.duration(self.policy).as_millis(),
                    "frame": self.opening_frame(*id).map(frame_json),
                    "drawn": drawn(id),
                })
            })
            .collect();
        let destroying: Vec<_> = self
            .ghosts
            .iter()
            .filter(|g| g.minimizing.is_none())
            .map(|g| {
                serde_json::json!({
                    "window": g.id, "kind": format!("{:?}",g.running.kind),
                    "elapsed_ms": self.now.saturating_sub(g.running.start).as_millis(),
                    "duration_ms": g.running.duration(self.policy).as_millis(),
                    "frame": frame_json(self.destroy_frame(g)),
                    "drawn": rf(rect_f(g.geometry, self.destroy_frame(g))),
                })
            })
            .collect();
        let mut minimizing:Vec<_>=self.ghosts.iter().filter_map(|g|g.minimizing.map(|r| {
            let progress=self.now.saturating_sub(r.start).as_secs_f64()/crate::minimize::duration(self.policy).as_secs_f64();
            let f=crate::minimize::frame(crate::minimize::Effect::Minimize,progress,self.policy,r.monitor_sized);
            let rect=crate::minimize::geometry(g.geometry,r.icon,f.icon_weight);
            serde_json::json!({"window":g.id,"icon":[r.icon.loc.x,r.icon.loc.y,r.icon.size.w,r.icon.size.h],"rect":[rect.loc.x,rect.loc.y,rect.size.w,rect.size.h],"alpha":f.alpha,"monitor_sized":r.monitor_sized,"duration_ms":crate::minimize::duration(self.policy).as_millis()})
        })).collect();
        minimizing.extend(self.minimizing.iter().filter_map(|(id, run)| {
            let normal = self.cache.get(id)?.geometry.to_f64();
            let (rect, alpha) = self.minimizing_frame(*id, normal)?;
            Some(serde_json::json!({"window":id,"icon":[run.icon.loc.x,run.icon.loc.y,run.icon.size.w,run.icon.size.h],"rect":[rect.loc.x,rect.loc.y,rect.size.w,rect.size.h],"alpha":alpha,"monitor_sized":run.monitor_sized,"duration_ms":crate::minimize::duration(self.policy).as_millis(),"live":true}))
        }));
        let restoring:Vec<_>=self.restoring.iter().map(|(id,r)|serde_json::json!({"window":id,"elapsed_ms":self.now.saturating_sub(r.start).as_millis(),"duration_ms":crate::minimize::duration(self.policy).as_millis(),"icon":[r.icon.loc.x,r.icon.loc.y,r.icon.size.w,r.icon.size.h],"monitor_sized":r.monitor_sized,"drawn":drawn(id)})).collect();
        serde_json::json!({
            "retained_destroy_bytes": self.ghosts.iter().map(|g|g.pixels*4).sum::<u64>(),
            "snapshot_budget_bytes": 64*1024*1024,
            "snapshot_effect_limit": 32,
            "opening": opening, "destroying": destroying, "minimizing":minimizing,"restoring":restoring,"history": self.history,
        })
    }
}

pub fn step_frame(
    manager: &mut crate::windows::WindowManager,
    renderer: &mut GlesRenderer,
    state: &crate::State,
    now: Duration,
    policy: MotionPolicy,
    allowed: bool,
    destination: crate::minimize::TargetContext,
) {
    use smithay::backend::renderer::element::{
        surface::render_elements_from_surface_tree, Kind as RenderKind,
    };
    use smithay::wayland::seat::WaylandFocus;
    let ids: HashSet<u64> = manager.model().windows().map(|w| w.id).collect();
    let buffered: HashSet<u64> = ids
        .iter()
        .copied()
        .filter(|id| {
            manager
                .surface_of(*id)
                .as_ref()
                .and_then(crate::windows::committed_size)
                .is_some_and(|size| size.w > 0 && size.h > 0)
        })
        .collect();
    let minimized: HashSet<u64> = ids
        .iter()
        .copied()
        .filter(|id| manager.is_minimized(*id))
        .collect();
    let targets: HashMap<u64, (RectF, bool)> = ids
        .iter()
        .filter_map(|id| {
            let geometry = manager.geometry(*id)?;
            let monitor = state.monitor_geometry(geometry);
            let icon = crate::minimize::target(
                manager.client_icon_geometry(*id),
                manager.icon_geometry(*id),
                destination.dash_visible,
                monitor,
                destination.right_to_left,
            );
            Some((
                *id,
                (
                    icon,
                    crate::minimize::monitor_sized(
                        manager.is_fullscreen(*id),
                        geometry,
                        state.desktop_size(),
                    ),
                ),
            ))
        })
        .collect();
    let newly_minimized: Vec<_> = minimized
        .difference(&manager.window_lifecycle().minimized)
        .copied()
        .collect();
    let hidden = manager.hidden_by_minimize();
    // Mutter kills prior window effects before minimizing and continues to
    // sample the live surface. Only a surface that dies needs a retained copy.
    for id in newly_minimized {
        if !manager.window_lifecycle().cache.contains_key(&id) {
            continue;
        }
        manager
            .size_changes_mut()
            .end(id, crate::size_change::Outcome::Cancelled, now);
        let life = manager.window_lifecycle_mut();
        life.opening.remove(&id);
        life.restoring.remove(&id);
        if let Some((icon, monitor_sized)) = targets.get(&id) {
            let mut stashed = None;
            if let Some(cached) = life.cache.get(&id) {
                stashed = cached.miniature.map(|_| Stashed {
                    buffer: cached.presentation,
                    on_top: cached.stashed_on_top,
                });
                let kind = cached.kind;
                life.record(id, "minimize", kind, "started-live");
            }
            life.minimizing.insert(
                id,
                MinRun {
                    start: now,
                    icon: *icon,
                    monitor_sized: *monitor_sized,
                    stashed,
                },
            );
        }
    }
    let restored_ids: Vec<_> = manager
        .window_lifecycle()
        .minimized
        .difference(&minimized)
        .copied()
        .filter(|id| ids.contains(id))
        .collect();
    for id in restored_ids {
        manager
            .size_changes_mut()
            .end(id, crate::size_change::Outcome::Cancelled, now);
    }
    let settings = manager.mode_animation_settings();
    let opens = Timing::new(settings.window_open, settings.time);
    let closes = Timing::new(settings.window_close, settings.time);
    let entries = manager.render_entries();
    let waiting = manager.mosaic_hidden_dialogs();
    // Register actor clocks before caching. Minimize cancels prior effects;
    // its cache contains untransformed imports for safe promotion after death.
    // Hidden transients still run their map clock; becoming visible later
    // must not restart an already completed actor effect.
    let map_candidates: Vec<_> = buffered
        .iter()
        .filter_map(|id| manager.lifecycle_kind(*id).map(|kind| (*id, kind)))
        .collect();
    {
        let life = manager.window_lifecycle_mut();
        life.now = now;
        life.policy = policy;
        if !allowed || !policy.allows_fades() {
            life.suspend(ids);
            life.minimized = minimized;
            return;
        }
        let restored: Vec<_> = life
            .minimized
            .difference(&minimized)
            .copied()
            .filter(|id| ids.contains(id))
            .collect();
        for id in restored {
            life.ghosts.retain(|g| g.id != id);
            life.minimizing.remove(&id);
            life.opening.remove(&id);
            // Nor does a dialog return on screen that waits with its parent
            // in Mosaic's stash.
            if hidden.contains(&id) || waiting.contains(&id) {
                continue;
            }
            if let Some((icon, monitor_sized)) = targets.get(&id) {
                let kind = map_candidates.iter().find(|e| e.0 == id).map(|e| e.1);
                if !crate::minimize::restore_animates(policy, *monitor_sized) {
                    if let Some(kind) = kind {
                        life.record(id, "unminimize", kind, "instant");
                    }
                    continue;
                }
                life.restoring.insert(
                    id,
                    MinRun {
                        start: now,
                        icon: *icon,
                        monitor_sized: *monitor_sized,
                        stashed: None,
                    },
                );
                if let Some(kind) = kind {
                    life.record(id, "unminimize", kind, "started");
                }
            }
        }
        for (id, kind) in map_candidates {
            if life.known.insert(id) {
                let run = Running {
                    kind,
                    start: now,
                    timing: opens,
                };
                if opens.instant(kind, policy) {
                    life.record_run(id, "map", &run, "instant");
                    continue;
                }
                life.record_run(id, "map", &run, "started");
                life.opening.insert(id, run);
            }
        }
    }
    let mut shown = Vec::new();
    if allowed && policy.allows_fades() {
        for (index, (id, window, geometry)) in entries.iter().enumerate() {
            let Some(kind) = manager.lifecycle_kind(*id) else {
                continue;
            };
            let Some(surface) = window.wl_surface() else {
                continue;
            };
            let Some(size) = crate::windows::buffer_size(surface.as_ref()) else {
                continue;
            };
            if size.w <= 0 || size.h <= 0 {
                continue;
            }
            let scale = state.scale_for(*geometry).fractional_scale();
            let geo = crate::popup::window_geometry_loc(&surface);
            let buffer_geometry =
                Rect::new(crate::popup::surface_origin(&surface, geometry.loc), size);
            let restoring = manager
                .window_lifecycle()
                .restoring_frame(*id, buffer_geometry.to_f64());
            let mapped = manager.window_lifecycle().opening_frame(*id);
            let (
                mut capture_geometry,
                mut presentation,
                mut fade,
                mut live_scale,
                mut live_visible,
            ) = (
                buffer_geometry,
                buffer_geometry.to_f64(),
                1.0,
                (1.0, 1.0),
                true,
            );
            if let Some((r, alpha)) = restoring {
                presentation = r;
                fade = alpha;
            } else if let Some(f) = mapped {
                // GNOME scales the whole actor, client shadows included, so
                // the pivot sits on the buffer rect (windowManager.js:1514).
                presentation = rect(buffer_geometry, f);
                fade = f.alpha;
            } else {
                // Springing to its place in the mosaic, it is drawn scaled:
                // so is the frame kept in case it closes on the way.
                let placement = manager.surface_placement(*id, &surface, *geometry);
                if placement.is_scaled() {
                    live_scale = placement.scale;
                    let corner = placement.to_global(size.to_f64().to_point());
                    presentation = Rectangle::from_extremities(placement.origin, corner);
                    capture_geometry = presentation.to_i32_round();
                }
            }
            // A miniature in Mosaic's stash closes from where it is drawn.
            // A minimize keeps its start: its ghost runs the effect itself.
            let stash = miniature(manager, *id, &surface, size);
            if let Some(miniature) = stash {
                let run = manager.window_lifecycle().minimizing.get(id);
                (presentation, fade) = match run.and_then(|run| run.stashed) {
                    Some(start) => (start.buffer, 1.0),
                    None => (miniature.buffer, miniature.alpha),
                };
            }
            let resizing = manager
                .size_changes()
                .frame(*id)
                .filter(|_| stash.is_none());
            let mut resize_snapshot = None;
            let mut origin = (0, 0).into();
            if let Some((f, snapshot)) = resizing {
                live_scale = f.live_scale;
                live_visible = f.live_visible;
                fade = 1.0;
                let live = Rectangle::new(
                    (
                        f.live.loc.x - f64::from(geo.x) * live_scale.0,
                        f.live.loc.y - f64::from(geo.y) * live_scale.1,
                    )
                        .into(),
                    (
                        f64::from(size.w) * live_scale.0,
                        f64::from(size.h) * live_scale.1,
                    )
                        .into(),
                );
                let bounds = if live_visible {
                    crate::minimize::bounds(live, f.snapshot)
                } else {
                    f.snapshot
                };
                capture_geometry = bounds.to_i32_up();
                presentation = capture_geometry.to_f64();
                let view = crate::runtime::View {
                    offset: (capture_geometry.loc.x, capture_geometry.loc.y),
                    scale,
                };
                origin = view.physical(live.loc.x, live.loc.y);
                resize_snapshot =
                    crate::size_change::snapshot_element(renderer, snapshot, &f, view, None);
            }
            let elements: Vec<_> = if live_visible {
                render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                    renderer,
                    &surface,
                    origin,
                    scale,
                    fade,
                    RenderKind::Unspecified,
                )
                .into_iter()
                .map(|e| {
                    smithay::backend::renderer::element::utils::RescaleRenderElement::from_element(
                        e, origin, live_scale,
                    )
                })
                .collect()
            } else {
                Vec::new()
            };
            if elements.is_empty() && resize_snapshot.is_none() {
                continue;
            }
            shown.push((
                *id,
                Cached {
                    clip: manager.window_clip(*id),
                    geometry: capture_geometry,
                    presentation,
                    scale,
                    kind,
                    parent: manager.transient_parent(*id),
                    resizing: resizing.is_some(),
                    restoring: restoring.is_some(),
                    miniature: stash.map(|miniature| miniature.clip),
                    stashed_on_top: stash.is_some_and(|miniature| miniature.on_top),
                    resize_snapshot,
                    brightness: manager.modal_dim().multiplier(*id),
                    order: index,
                    elements,
                },
            ));
        }
    }
    let life = manager.window_lifecycle_mut();
    life.now = now;
    life.policy = policy;
    if !allowed || !policy.allows_fades() {
        life.suspend(ids);
        life.minimized = minimized;
        return;
    }
    // Release expired textures before admitting new snapshots to the budget.
    let finished = retire(&mut life.ghosts, |g| {
        let done = if g.minimizing.is_some() {
            now.saturating_sub(g.running.start) >= crate::minimize::duration(policy)
        } else {
            g.running.done(now, policy)
        };
        done || (g.minimizing.is_none() && g.parent.is_some_and(|p| !ids.contains(&p)))
    });
    for g in finished {
        life.record_run(
            g.id,
            if g.minimizing.is_some() {
                "minimize"
            } else {
                "destroy"
            },
            &g.running,
            "completed",
        );
    }
    life.restoring.retain(|id, r| {
        ids.contains(id)
            && !minimized.contains(id)
            && now.saturating_sub(r.start) < crate::minimize::duration(policy)
    });
    let visible_ids = entries.iter().map(|e| e.0).collect();
    let next = successors(&life.stack, &visible_ids);
    let gone: Vec<_> = life
        .cache
        .keys()
        .copied()
        .filter(|id| !ids.contains(id))
        .collect();
    for id in gone {
        let old = life.cache.remove(&id).expect("cached id");
        let min_run = life.minimizing.remove(&id);
        let minimizing = min_run.is_some();
        let run = Running {
            kind: old.kind,
            start: min_run.map_or(now, |run| run.start),
            timing: closes,
        };
        if hidden_dead_actor(minimizing, life.minimized.contains(&id)) {
            life.record_run(id, "destroy", &run, "minimized-hidden");
            continue;
        }
        if min_run
            .is_some_and(|run| now.saturating_sub(run.start) >= crate::minimize::duration(policy))
        {
            life.record(id, "minimize", old.kind, "completed");
            continue;
        }
        let effect = if minimizing { "minimize" } else { "destroy" };
        let mapping = life.opening.remove(&id).is_some();
        if !minimizing && closes.instant(old.kind, policy) {
            life.record_run(id, effect, &run, "instant");
            continue;
        }
        // Raw cached elements exclude active map/resize transforms. A safe
        // immediate close is preferable to an opaque full-size frozen jump.
        if let Some(reason) = interrupted_close(mapping && !minimizing, old.resizing && !minimizing)
        {
            life.record_run(id, effect, &run, reason);
            continue;
        }
        if !minimizing
            && old
                .parent
                .is_some_and(|parent| !ids.contains(&parent) || hidden.contains(&parent))
        {
            life.record_run(id, effect, &run, "parent-hidden-or-gone");
            continue;
        }
        let pixels = ((f64::from(old.geometry.size.w) * old.scale).round() as u64)
            .saturating_mul((f64::from(old.geometry.size.h) * old.scale).round() as u64);
        // Bound retained GPU copies to 64 MiB and 32 simultaneous effects.
        if !snapshot_allowed(
            life.ghosts.len(),
            life.ghosts.iter().map(|g| g.pixels).sum(),
            pixels,
        ) {
            life.record_run(id, effect, &run, "snapshot-budget");
            continue;
        }
        if let Some(texture) = copy_frame(renderer, &old) {
            life.record_run(
                id,
                effect,
                &run,
                if old.restoring {
                    "started-from-restore"
                } else {
                    "started"
                },
            );
            life.ghosts.push(Ghost {
                id,
                // Uncovered miniatures are drawn above every window.
                before: next
                    .get(old.order)
                    .copied()
                    .flatten()
                    .filter(|_| !old.stashed_on_top),
                order: old.order,
                parent: old.parent,
                geometry: retained_geometry(
                    old.geometry,
                    old.presentation,
                    minimizing || old.restoring || old.miniature.is_some(),
                ),
                pixels,
                clip: old.clip,
                live_source_size: (minimizing || old.restoring || old.miniature.is_some())
                    .then_some(old.geometry.size),
                snapshot: Snapshot {
                    texture,
                    id: smithay::backend::renderer::element::Id::new(),
                },
                running: run,
                minimizing: min_run,
            });
        } else {
            life.record_run(id, effect, &run, "snapshot-failed");
        }
    }
    let completed_min: Vec<_> = life
        .minimizing
        .iter()
        .filter(|(_, run)| now.saturating_sub(run.start) >= crate::minimize::duration(policy))
        .map(|(id, _)| *id)
        .collect();
    for id in completed_min {
        life.minimizing.remove(&id);
        if let Some(cached) = life.cache.get(&id) {
            let kind = cached.kind;
            life.record(id, "minimize", kind, "completed");
        }
    }
    life.ghosts.sort_by_key(|g| g.order);
    let completed: Vec<_> = life
        .opening
        .iter()
        .filter(|(id, r)| !ids.contains(id) || r.done(now, policy))
        .map(|(id, _)| *id)
        .collect();
    for id in completed {
        if let Some(run) = life.opening.remove(&id) {
            life.record_run(id, "map", &run, "completed");
        }
    }
    let visible: HashSet<_> = shown.iter().map(|e| e.0).collect();
    life.cache.retain(|id, _| visible.contains(id));
    for (id, cached) in shown {
        life.cache.insert(id, cached);
    }
    life.minimized = minimized;
    life.stack = entries.iter().map(|e| e.0).collect();
    // A first commit on a hidden workspace is a map too: showing that
    // workspace later must not replay a fresh-window effect.
    life.known.extend(buffered);
    life.known.retain(|id| ids.contains(id));
}
fn copy_frame(
    renderer: &mut GlesRenderer,
    cached: &Cached,
) -> Option<smithay::backend::renderer::gles::GlesTexture> {
    use smithay::backend::allocator::Fourcc;
    use smithay::backend::renderer::{
        utils::draw_render_elements, Bind, Color32F, Frame as _, Offscreen, Renderer,
    };
    use smithay::utils::{Physical, Size, Transform};
    let size: Size<i32, Physical> = (
        (f64::from(cached.geometry.size.w) * cached.scale).round() as i32,
        (f64::from(cached.geometry.size.h) * cached.scale).round() as i32,
    )
        .into();
    let dim_program = if cached.brightness < 1.0 {
        Some(crate::modal_dim::program(renderer)?)
    } else {
        None
    };
    let mut texture: smithay::backend::renderer::gles::GlesTexture = renderer
        .create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())
        .ok()?;
    {
        let mut target = renderer.bind(&mut texture).ok()?;
        let mut frame = renderer.render(&mut target, size, Transform::Normal).ok()?;
        let all = Rectangle::from_size(size);
        frame
            .clear(Color32F::new(0.0, 0.0, 0.0, 0.0), &[all])
            .ok()?;
        if let Some(program) = dim_program {
            frame.override_default_tex_program(
                program,
                vec![smithay::backend::renderer::gles::Uniform::new(
                    "brightness",
                    cached.brightness,
                )],
            );
        }
        draw_render_elements(&mut frame, cached.scale, &cached.elements, &[all]).ok()?;
        if let Some(snapshot) = &cached.resize_snapshot {
            draw_render_elements::<GlesRenderer, _, _>(
                &mut frame,
                1.0,
                std::slice::from_ref(snapshot),
                &[all],
            )
            .ok()?;
        }
        frame.clear_tex_program_override();
        let _ = frame.finish().ok()?;
    }
    Some(texture)
}
#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::motion::MotionLevel;
    fn policy(level: MotionLevel) -> MotionPolicy {
        MotionPolicy::new(level, 1.0)
    }
    #[test]
    fn no_ghost_or_cached_element_survives_a_renderer_replacement() {
        use smithay::backend::egl::{native::EGLSurfacelessDisplay, EGLContext, EGLDisplay};
        use smithay::backend::renderer::{element::Id, Offscreen};
        let renderer = unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }
            .and_then(|display| EGLContext::new(&display))
            .ok()
            .and_then(|context| unsafe { GlesRenderer::new(context) }.ok());
        let Some(mut renderer) = renderer else {
            eprintln!("skipped: no surfaceless EGL");
            return;
        };
        let run = |start| Running {
            kind: Kind::Normal,
            start,
            timing: Timing::Gnome,
        };
        let min_run = MinRun {
            start: Duration::ZERO,
            icon: Rectangle::default(),
            monitor_sized: false,
            stashed: None,
        };
        let mut ghost = |id, minimizing| Ghost {
            id,
            before: None,
            order: 0,
            parent: None,
            geometry: Rectangle::from_size((8.0, 8.0).into()),
            live_source_size: None,
            snapshot: Snapshot {
                texture: renderer
                    .create_buffer(smithay::backend::allocator::Fourcc::Abgr8888, (8, 8).into())
                    .unwrap(),
                id: Id::new(),
            },
            pixels: 64,
            clip: None,
            running: run(Duration::ZERO),
            minimizing,
        };
        let mut life = Lifecycle {
            known: HashSet::from([3]),
            ghosts: vec![ghost(1, None), ghost(2, Some(min_run))],
            opening: HashMap::from([(3, run(Duration::ZERO))]),
            ..Default::default()
        };
        life.cache.insert(
            3,
            Cached {
                clip: None,
                geometry: Rectangle::default(),
                presentation: Rectangle::default(),
                scale: 1.0,
                kind: Kind::Normal,
                parent: None,
                resizing: false,
                restoring: false,
                miniature: None,
                stashed_on_top: false,
                resize_snapshot: None,
                brightness: 1.0,
                order: 0,
                elements: Vec::new(),
            },
        );

        life.invalidate_textures();

        assert_eq!(life.ghosts().count(), 0);
        assert!(life.cache.is_empty());
        let ended: Vec<_> = life
            .history
            .iter()
            .map(|r| {
                (
                    r["window"].as_u64(),
                    r["effect"].as_str(),
                    r["outcome"].as_str(),
                )
            })
            .collect();
        assert_eq!(
            ended,
            [
                (Some(1), Some("destroy"), Some("gpu-reset")),
                (Some(2), Some("minimize"), Some("gpu-reset")),
            ]
        );
        // The live window keeps its map effect and does not replay it.
        assert!(life.known.contains(&3) && life.opening.contains_key(&3));
    }
    #[test]
    fn retained_restore_uses_live_size_rounding_not_endpoint_rounding() {
        let weight = 2f64.powf(-2.5);
        let geometry = Rectangle::new(
            (390.0 * (1.0 - weight), 241.0 * (1.0 - weight)).into(),
            (500.0 * (1.0 - weight), 350.0 * (1.0 - weight)).into(),
        );
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let view = crate::runtime::View {
                offset: (0, 0),
                scale,
            };
            let dest = live_snapshot_destination(geometry, (500, 350).into(), view);
            assert_eq!(dest.loc, view.physical(geometry.loc.x, geometry.loc.y));
            assert_eq!(
                dest.size.h,
                ((350.0 * scale).round() * (1.0 - weight)).round() as i32
            );
            if scale == 1.0 {
                assert_eq!(dest.size.h, 288);
                let end = view.physical(
                    geometry.loc.x + geometry.size.w,
                    geometry.loc.y + geometry.size.h,
                );
                assert_eq!(
                    end.y - dest.loc.y,
                    289,
                    "failed native capture added exactly one row"
                );
            }
        }
    }

    #[test]
    fn destroyed_restore_keeps_last_rendered_geometry_without_changing_normal_close() {
        let normal = Rect::new((100, 200).into(), (500, 350).into());
        let shown = RectF::new((75.25, 160.5).into(), (420.75, 300.25).into());
        assert_eq!(retained_geometry(normal, shown, true), shown);
        assert_eq!(retained_geometry(normal, shown, false), normal.to_f64());
        let start = frame(Kind::Normal, Effect::Destroy, 0.0, MotionPolicy::default());
        assert_eq!(
            rect_f(shown, start),
            shown,
            "retained fractional transform must not snap to integer geometry"
        );
    }
    #[test]
    fn hidden_actor_death_after_minimize_deadline_does_not_restart_destroy() {
        assert!(hidden_dead_actor(false, true));
        assert!(!hidden_dead_actor(true, true));
        assert!(!hidden_dead_actor(false, false));
    }
    #[test]
    fn live_minimize_frame_uses_latest_buffer_geometry_and_owns_no_snapshot() {
        let mut life = Lifecycle {
            policy: MotionPolicy::default(),
            now: Duration::from_millis(100),
            ..Default::default()
        };
        let icon = Rect::new((900, 700).into(), (64, 64).into()).to_f64();
        life.minimizing.insert(
            7,
            MinRun {
                start: Duration::ZERO,
                icon,
                monitor_sized: false,
                stashed: None,
            },
        );
        let normal = Rect::new((100, 200).into(), (500, 350).into()).to_f64();
        let (geometry, alpha) = life.minimizing_frame(7, normal).unwrap();
        assert_eq!(alpha, 45.0 / 255.0);
        assert_eq!(
            geometry,
            crate::minimize::geometry(normal, icon, 1.0 - 2f64.powf(-2.5))
        );
        assert!(life.ghosts.is_empty());
        assert!(life.running());
        life.suspend(HashSet::from([7]));
        assert!(!life.is_minimizing(7));
    }
    #[test]
    fn keyboard_workspace_slide_suppresses_lifecycle_and_resume_does_not_replay_map() {
        assert!(effects_allowed(false, false, false, false));
        assert!(!effects_allowed(false, false, true, false));
        let mut life = Lifecycle::default();
        life.opening.insert(
            7,
            Running {
                kind: Kind::Normal,
                start: Duration::ZERO,
                timing: Timing::Gnome,
            },
        );
        life.stack.push(7);
        life.suspend(HashSet::from([7]));
        assert!(!life.running());
        assert!(life.stack.is_empty());
        assert!(!life.known.insert(7));
    }
    #[test]
    fn interrupted_map_and_size_change_close_skip_raw_snapshot() {
        assert_eq!(interrupted_close(true, false), Some("interrupted-map"));
        assert_eq!(
            interrupted_close(false, true),
            Some("interrupted-size-change")
        );
        assert_eq!(interrupted_close(false, false), None);
    }
    #[test]
    fn expired_ghosts_release_budget_before_new_close() {
        let mut retained = vec![Duration::ZERO; 32];
        let removed = retire(&mut retained, |start| {
            Duration::from_millis(150).saturating_sub(*start) >= Duration::from_millis(150)
        });
        assert_eq!(removed.len(), 32);
        assert!(snapshot_allowed(retained.len(), 0, 1024));
        assert!(!snapshot_allowed(32, 0, 1));
        assert!(!snapshot_allowed(0, u64::MAX, 1));
    }
    /// Retained pixels filling the 64 MiB budget at four bytes each.
    const BUDGET_PIXELS: u64 = 64 * 1024 * 1024 / 4;
    /// Whether one more destroy effect of `pixels` joins `ghosts`, each a
    /// start time and its retained pixels, as `step_frame` asks.
    fn admits(ghosts: &[(Duration, u64)], pixels: u64) -> bool {
        snapshot_allowed(ghosts.len(), ghosts.iter().map(|g| g.1).sum(), pixels)
    }
    #[test]
    fn destroy_effects_are_admitted_up_to_32_and_refused_past_it() {
        let mut ghosts = vec![(Duration::ZERO, 1); 31];
        assert!(admits(&ghosts, 1), "the 32nd effect");
        ghosts.push((Duration::ZERO, 1));
        assert!(!admits(&ghosts, 1), "the 33rd effect");
    }
    #[test]
    fn destroy_effects_are_admitted_up_to_64_mib_and_refused_past_it() {
        assert!(admits(&[], BUDGET_PIXELS));
        assert!(!admits(&[], BUDGET_PIXELS + 1));
        let ghosts = [(Duration::ZERO, BUDGET_PIXELS - 1)];
        assert!(admits(&ghosts, 1));
        assert!(!admits(&ghosts, 2));
    }
    #[test]
    fn admission_resumes_once_expired_ghosts_are_released() {
        let later = Duration::from_millis(100);
        let lifetime = Duration::from_millis(150);
        let expired = |now: Duration| move |g: &(Duration, u64)| now - g.0 >= lifetime;
        // Full by count, then by bytes; only the older effects have expired.
        let by_count: Vec<_> = (0..32)
            .map(|i| (if i < 16 { Duration::ZERO } else { later }, 1))
            .collect();
        let by_bytes = vec![
            (Duration::ZERO, BUDGET_PIXELS / 2),
            (later, BUDGET_PIXELS / 2),
        ];
        for (mut ghosts, released) in [(by_count, 16), (by_bytes, 1)] {
            assert!(!admits(&ghosts, 1));
            assert!(retire(&mut ghosts, expired(later)).is_empty());
            assert!(!admits(&ghosts, 1));
            assert_eq!(retire(&mut ghosts, expired(lifetime)).len(), released);
            assert!(admits(&ghosts, 1));
        }
    }
    #[test]
    fn shared_stack_successors_preserve_order_without_hidden_windows() {
        assert_eq!(
            successors(&[1, 2, 3, 4], &HashSet::from([1, 4])),
            vec![Some(4), Some(4), Some(4), None]
        );
    }
    #[test]
    fn gnome51_normal_map_pivot_and_exponential_curve() {
        let p = policy(MotionLevel::Full);
        let start = frame(Kind::Normal, Effect::Map, 0.0, p);
        assert_eq!(start.scale, (0.01, 0.05));
        assert_eq!(start.alpha, 0.0);
        assert_eq!(start.pivot, (0.5, 1.0));
        let mid = frame(Kind::Normal, Effect::Map, 0.5, p);
        assert_eq!(mid.alpha, 247.0 / 255.0);
        // GNOME 51 paired capture (tests/gnome-reference/motion-reference.json):
        // ten milliseconds in, Clutter's byte opacity is 94.
        assert_eq!(
            frame(Kind::Normal, Effect::Map, 10.0 / 150.0, p).alpha,
            94.0 / 255.0
        );
        assert_eq!(frame(Kind::Normal, Effect::Map, 1.0, p).scale, (1.0, 1.0));
        assert_eq!(duration(Kind::Normal, p), Duration::from_millis(150));
    }
    #[test]
    fn destroy_and_attached_dialog_follow_quad() {
        let p = policy(MotionLevel::Full);
        let mid = frame(Kind::Normal, Effect::Destroy, 0.5, p);
        assert_eq!(mid.scale, (0.85, 0.85));
        assert_eq!(mid.alpha, 63.0 / 255.0);
        let d = frame(Kind::Dialog, Effect::Destroy, 0.5, p);
        assert_eq!(d.scale, (1.0, 0.25));
        assert_eq!(d.alpha, 1.0);
        assert_eq!(duration(Kind::Dialog, p), Duration::from_millis(100));
    }
    #[test]
    fn reduced_motion_and_slowdown() {
        let p = policy(MotionLevel::FadeOnly);
        let f = frame(Kind::Normal, Effect::Destroy, 0.5, p);
        assert_eq!(f.scale, (1.0, 1.0));
        assert_eq!(f.alpha, 63.0 / 255.0);
        let d = frame(Kind::Dialog, Effect::Map, 0.0, p);
        assert_eq!(d.scale, (1.0, 1.0));
        assert_eq!(d.alpha, 1.0);
        assert_eq!(
            duration(Kind::Normal, MotionPolicy::new(MotionLevel::Full, 2.0)),
            Duration::from_millis(300)
        );
    }
    #[test]
    fn animations_off_land_without_scale_or_fade() {
        let p = policy(MotionLevel::Off);
        let opened = frame(Kind::Normal, Effect::Map, 0.0, p);
        assert_eq!(opened.scale, (1.0, 1.0));
        assert_eq!(opened.alpha, 1.0);
        assert_eq!(frame(Kind::Dialog, Effect::Destroy, 0.0, p).alpha, 0.0);
        assert_eq!(duration(Kind::Normal, p), Duration::ZERO);
    }
    #[test]
    fn pivot_keeps_bottom_of_map_and_centre_of_destroy_fixed() {
        let r = Rect::new((100, 200).into(), (400, 300).into());
        let p = policy(MotionLevel::Full);
        let mapped = rect(r, frame(Kind::Normal, Effect::Map, 0.0, p));
        assert_eq!(mapped.loc.y + mapped.size.h, 500.0);
        assert_eq!(mapped.loc.x + mapped.size.w / 2.0, 300.0);
        let closed = rect(r, frame(Kind::Normal, Effect::Destroy, 1.0, p));
        assert_eq!(closed.loc.y + closed.size.h / 2.0, 350.0);
    }
    #[test]
    fn map_pivot_is_the_buffer_bottom_like_gnome() {
        // GNOME 51 scales the window actor, shadows included, about the
        // bottom centre of its buffer: 10 ms into the paired capture the
        // 528x379 buffer at (376, 229) is drawn at (540.6, 455.8) 198.7x152.2.
        let buffer = Rect::new((376, 229).into(), (528, 379).into());
        let drawn = rect(
            buffer,
            frame(
                Kind::Normal,
                Effect::Map,
                10.0 / 150.0,
                policy(MotionLevel::Full),
            ),
        );
        for (got, want) in [
            (drawn.loc.x, 540.6),
            (drawn.loc.y, 455.8),
            (drawn.size.w, 198.7),
            (drawn.size.h, 152.2),
        ] {
            assert!((got - want).abs() < 0.5, "{drawn:?}");
        }
    }

    const KINDS: [Kind; 2] = [Kind::Normal, Kind::Dialog];
    const EFFECTS: [Effect; 2] = [Effect::Map, Effect::Destroy];
    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }
    fn linear(seconds: f64) -> Timing {
        let curve = Curve::Linear;
        Timing::new(Some(Animation::Easing { seconds, curve }), 0.25)
    }
    fn spring(damping_ratio: f64) -> Timing {
        let animation = Animation::Spring {
            damping_ratio,
            stiffness: 800.0,
            epsilon: 0.0001,
        };
        Timing::new(Some(animation), 0.25)
    }
    #[test]
    fn strip_window_animation_default_is_gnomes_effect() {
        let default = Timing::new(None, 9.0);
        for level in [MotionLevel::Full, MotionLevel::FadeOnly] {
            let p = policy(level);
            for (kind, length) in [(Kind::Normal, 150), (Kind::Dialog, 100)] {
                assert_eq!(default.duration(kind, p), ms(length));
                let gnome = duration(kind, p).as_secs_f64();
                assert!(!default.done(kind, ms(length - 1), p));
                assert!(default.done(kind, ms(length), p));
                for effect in EFFECTS {
                    for at in [0, 10, 50, length, 500] {
                        assert_eq!(
                            default.frame(kind, effect, ms(at), p),
                            frame(kind, effect, ms(at).as_secs_f64() / gnome, p),
                            "{kind:?} {effect:?} {at}"
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn strip_window_animation_easing_replaces_only_the_timing() {
        let (p, timing) = (policy(MotionLevel::Full), linear(0.4));
        for kind in KINDS {
            assert_eq!(timing.duration(kind, p), ms(400));
            assert!(!timing.done(kind, ms(399), p) && timing.done(kind, ms(400), p));
        }
        let half = |kind, effect| timing.frame(kind, effect, ms(200), p);
        let near = |got: (f64, f64), want: (f64, f64)| {
            assert!((got.0 - want.0).abs() < 1e-9 && (got.1 - want.1).abs() < 1e-9);
        };
        let open = half(Kind::Normal, Effect::Map);
        near(open.scale, (0.505, 0.525));
        assert_eq!((open.alpha, open.pivot), (127.0 / 255.0, (0.5, 1.0)));
        let close = half(Kind::Normal, Effect::Destroy);
        near(close.scale, (0.9, 0.9));
        assert_eq!((close.alpha, close.pivot), (127.0 / 255.0, (0.5, 0.5)));
        near(half(Kind::Dialog, Effect::Map).scale, (1.0, 0.5));
        let close = half(Kind::Dialog, Effect::Destroy);
        near(close.scale, (1.0, 0.5));
        assert_eq!(close.alpha, 1.0);
    }
    #[test]
    fn strip_window_animation_spring_ends_when_it_settles() {
        let (p, timing) = (policy(MotionLevel::Full), spring(1.0));
        let track = timing.track(p).unwrap();
        for kind in KINDS {
            let length = timing.duration(kind, p);
            assert!((ms(300)..ms(500)).contains(&length), "{length:?}");
            assert!(timing.done(kind, length, p));
            assert!(!timing.done(kind, length - ms(2), p));
            for effect in EFFECTS {
                assert_eq!(
                    timing.frame(kind, effect, ms(50), p),
                    shape(kind, effect, track.value_at(0.05), p)
                );
                // It lands exactly, not within epsilon.
                assert_eq!(
                    timing.frame(kind, effect, length, p),
                    frame(kind, effect, 1.0, p)
                );
            }
        }
    }
    #[test]
    fn strip_window_animation_cubic_bezier_keeps_opacity_and_scale_in_range() {
        let p = policy(MotionLevel::Full);
        let curve = Curve::CubicBezier {
            x1: 0.3,
            y1: -10.0,
            x2: 0.7,
            y2: 10.0,
        };
        let timing = Timing::new(
            Some(Animation::Easing {
                seconds: 0.2,
                curve,
            }),
            0.25,
        );
        let normal = Rectangle::new((100, 100).into(), (800, 600).into());
        let mut largest = 0.0_f64;
        for at in 0..=200 {
            for (kind, effect) in KINDS.into_iter().flat_map(|k| EFFECTS.map(|e| (k, e))) {
                let f = timing.frame(kind, effect, ms(at), p);
                assert!((0.0..=1.0).contains(&f.alpha), "{at} {f:?}");
                assert!(f.scale.0 >= 0.0 && f.scale.1 >= 0.0, "{at} {f:?}");
                let drawn = rect(normal, f).size;
                assert!(drawn.w >= 0.0 && drawn.h >= 0.0, "{at} {drawn:?}");
                largest = largest.max(f.scale.0);
            }
        }
        assert!(largest > 1.5, "no overshoot: {largest}");
    }
    #[test]
    fn strip_window_animation_overshoot_keeps_opacity_and_scale_in_range() {
        let (p, timing) = (policy(MotionLevel::Full), spring(0.1));
        let mut largest = 0.0_f64;
        for at in 0..1000 {
            for (kind, effect) in KINDS.into_iter().flat_map(|k| EFFECTS.map(|e| (k, e))) {
                let f = timing.frame(kind, effect, ms(at), p);
                assert!((0.0..=1.0).contains(&f.alpha), "{at} {f:?}");
                assert!(f.scale.0 >= 0.0 && f.scale.1 >= 0.0, "{at} {f:?}");
                largest = largest.max(f.scale.0);
            }
        }
        assert!(largest > 1.5, "the spring overshoots: {largest}");
        // Past the end a closing dialog stays gone and an open one opaque.
        let past = |kind, effect| shape(kind, effect, 1.7, p);
        assert_eq!(past(Kind::Dialog, Effect::Destroy).scale, (1.0, 0.0));
        assert_eq!(past(Kind::Normal, Effect::Destroy).alpha, 0.0);
        assert_eq!(past(Kind::Normal, Effect::Map).alpha, 1.0);
    }
    #[test]
    fn strip_window_animation_off_is_instant() {
        let off = Timing::new(Some(Animation::Off), 0.25);
        for level in [MotionLevel::Full, MotionLevel::FadeOnly] {
            let p = policy(level);
            for kind in KINDS {
                assert!(off.instant(kind, p) && linear(0.0).instant(kind, p));
                assert_eq!(off.duration(kind, p), Duration::ZERO);
                let open = off.frame(kind, Effect::Map, Duration::ZERO, p);
                assert_eq!((open.scale, open.alpha), ((1.0, 1.0), 1.0));
                for timing in [Timing::Gnome, linear(0.4), spring(1.0)] {
                    assert!(!timing.instant(kind, p), "{timing:?}");
                }
            }
        }
    }
    #[test]
    fn strip_window_animation_reduced_motion_only_fades() {
        let p = policy(MotionLevel::FadeOnly);
        for timing in [linear(0.4), spring(0.1)] {
            for (kind, effect) in KINDS.into_iter().flat_map(|k| EFFECTS.map(|e| (k, e))) {
                for at in (0..600).step_by(10) {
                    let f = timing.frame(kind, effect, ms(at), p);
                    assert_eq!(f.scale, (1.0, 1.0), "{timing:?} {at}");
                }
            }
        }
        // A spring fades over animation-time; an easing keeps its own.
        assert_eq!(spring(0.1).duration(Kind::Normal, p), ms(250));
        assert!(!spring(0.1).done(Kind::Normal, ms(249), p));
        assert!(spring(0.1).done(Kind::Normal, ms(250), p));
        assert_eq!(linear(0.4).duration(Kind::Normal, p), ms(400));
        let half = spring(0.1).frame(Kind::Normal, Effect::Destroy, ms(125), p);
        assert_eq!(half.alpha, 31.0 / 255.0);
        // enable-animations off is instant whatever the keys say.
        let off = policy(MotionLevel::Off);
        assert!(linear(0.4).instant(Kind::Normal, off));
        assert!(spring(0.1).instant(Kind::Normal, off));
    }
    #[test]
    fn strip_window_animation_slowdown_stretches_easings_and_springs() {
        let (p, slow) = (
            policy(MotionLevel::Full),
            MotionPolicy::new(MotionLevel::Full, 2.0),
        );
        for timing in [linear(0.4), spring(1.0), spring(0.5)] {
            let length = timing.duration(Kind::Normal, p);
            assert_eq!(timing.duration(Kind::Normal, slow), length * 2);
            assert!(!timing.done(Kind::Normal, length, slow));
            assert!(timing.done(Kind::Normal, length * 2, slow));
            assert_eq!(
                timing.frame(Kind::Normal, Effect::Map, ms(100), slow),
                timing.frame(Kind::Normal, Effect::Map, ms(50), p)
            );
        }
    }
    #[test]
    fn strip_window_animation_running_effects_keep_their_own_timing() {
        let run = |timing| Running {
            kind: Kind::Normal,
            start: ms(100),
            timing,
        };
        let life = Lifecycle {
            now: ms(300),
            opening: HashMap::from([(1, run(linear(0.4))), (2, run(Timing::Gnome))]),
            ..Default::default()
        };
        assert_eq!(life.opening_frame(1).unwrap().alpha, 127.0 / 255.0);
        assert_eq!(life.opening_frame(2).unwrap().alpha, 1.0);
        let json = life.to_json();
        let mut lengths: Vec<_> = json["opening"]
            .as_array()
            .unwrap()
            .iter()
            .map(|run| (run["window"].as_u64(), run["duration_ms"].as_u64()))
            .collect();
        lengths.sort();
        assert_eq!(lengths, [(Some(1), Some(400)), (Some(2), Some(150))]);
    }
}
