//! GNOME 51's window preview chrome in the overview (windowPreview.js):
//! each preview's app icon, 70% over its bottom edge, and on the hovered
//! one the window title in a caption pill below and a round close button
//! on its top-right corner. The compositor draws the previews and tells
//! the shell where they are (`OverviewPreviews`); this click-through
//! overlay draws the chrome, taking input only on the close button.
//! Under keyboard navigation (Tab from the search entry) it also holds
//! one focusable push button per preview, named by its window's title,
//! as GNOME's previews are; the focused one shows its caption and close
//! button as a hovered one does, and Enter activates its window.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_control::features::overview_preview_glide::PreviewGlide;
use tuna_shell_control::{
    preview_hover_growth_of_grown, preview_hover_travel, MotionPolicy, PreviewInfo,
    PREVIEW_HOVER_GROWTH,
};

/// `ICON_SIZE`, `ICON_OVERLAP` and `ICON_TITLE_SPACING`.
const ICON_SIZE: i32 = 64;
const ICON_OVERLAP: f64 = 0.7;
const ICON_TITLE_SPACING: f64 = 6.0;
/// The close button (`.window-close`): 32px.
const CLOSE_SIZE: i32 = tuna_shell_control::PREVIEW_CLOSE_SIZE;
/// The hovered preview's caption and close button fade in and out
/// (`WINDOW_OVERLAY_FADE_TIME`, ease-out-quad).
const OVERLAY_FADE_MS: f64 = 200.0;
/// Leave room for the icon and close button's 4px blurred, 2px-offset
/// shadows (style.css), including their antialiased fringe.
const CHROME_BLEED: f64 = 12.0;
/// Fractional output scales are advertised in 120ths. An origin on
/// this logical grid is an integral physical pixel at every such scale,
/// so rebasing the GTK buffer cannot shift its subpixel rasterization.
const ORIGIN_QUANTUM: f64 = 120.0;

/// Bound the widgets in output coordinates, retaining fractional placement.
/// The old full-output surface clipped anything above/left of the output.
fn chrome_bounds(
    widgets: impl Iterator<Item = (f64, f64, i32, i32)>,
) -> Option<gtk::cairo::RectangleInt> {
    let (left, top, right, bottom) = widgets.fold(
        (f64::INFINITY, f64::INFINITY, 0.0_f64, 0.0_f64),
        |(left, top, right, bottom), (x, y, width, height)| {
            (
                left.min(x),
                top.min(y),
                right.max(x + f64::from(width)),
                bottom.max(y + f64::from(height)),
            )
        },
    );
    if !left.is_finite() {
        return None;
    }
    let origin = |start: f64| {
        (((start - CHROME_BLEED) / ORIGIN_QUANTUM).floor() * ORIGIN_QUANTUM).max(0.0) as i32
    };
    let x = origin(left);
    let y = origin(top);
    Some(gtk::cairo::RectangleInt::new(
        x,
        y,
        ((right + CHROME_BLEED).ceil() as i32 - x).max(1),
        ((bottom + CHROME_BLEED).ceil() as i32 - y).max(1),
    ))
}

/// Overlay opacity `elapsed_ms` into the fade under `policy`: a fade,
/// so fade-only keeps it; the slow-down factor stretches it.
pub fn overlay_opacity(elapsed_ms: f64, policy: MotionPolicy) -> f64 {
    let duration = policy.adjust_ms(OVERLAY_FADE_MS);
    let t = if policy.allows_fades() && duration > 0.0 {
        (elapsed_ms / duration).clamp(0.0, 1.0)
    } else {
        1.0
    };
    1.0 - (1.0 - t) * (1.0 - t)
}

/// One preview's caption and close button on their way in or out.
#[derive(Clone, Copy, Debug)]
struct OverlayFade {
    from: f64,
    to: f64,
    drawn: f64,
    /// The frame time of the fade's first frame.
    start_us: Option<i64>,
}

/// The fades of the previews whose overlay is drawn, on the frame clock.
/// They are fades, so Reduced Motion keeps them, animations off lands at
/// once and the slow-down factor stretches them. A reversal starts from
/// the drawn opacity.
#[derive(Debug, Default)]
struct OverlayFades(HashMap<u64, OverlayFade>);

impl OverlayFades {
    /// Of the `present` previews, those in `shown` fade in and any other
    /// overlay fades out. Returns what started: the window, whether it
    /// fades in, and from which opacity.
    fn sync(
        &mut self,
        present: &[u64],
        shown: &[u64],
        policy: MotionPolicy,
    ) -> Vec<(u64, bool, f64)> {
        self.0.retain(|id, _| present.contains(id));
        for &id in shown.iter().filter(|id| present.contains(id)) {
            self.0.entry(id).or_insert(OverlayFade {
                from: 0.0,
                to: 0.0,
                drawn: 0.0,
                start_us: None,
            });
        }
        let instant = !policy.allows_fades() || policy.adjust_ms(OVERLAY_FADE_MS) <= 0.0;
        let mut started = Vec::new();
        for (id, fade) in &mut self.0 {
            let show = shown.contains(id);
            let to = if show { 1.0 } else { 0.0 };
            if fade.to != to {
                started.push((*id, show, fade.drawn));
                fade.from = fade.drawn;
                fade.to = to;
                fade.start_us = None;
            }
            if instant {
                fade.drawn = to;
            }
        }
        self.0.retain(|_, fade| fade.to > 0.0 || fade.drawn > 0.0);
        started
    }

    /// Draw the frame at `now_us`. Returns the fades that landed, by
    /// window: true for one that faded in, false for one that is gone.
    fn step(&mut self, now_us: i64, policy: MotionPolicy) -> Vec<(u64, bool)> {
        let mut landed = Vec::new();
        self.0.retain(|id, fade| {
            if fade.drawn == fade.to {
                return true;
            }
            let start = *fade.start_us.get_or_insert(now_us);
            let eased = overlay_opacity((now_us - start) as f64 / 1000.0, policy);
            fade.drawn = if eased >= 1.0 {
                fade.to
            } else {
                fade.from + (fade.to - fade.from) * eased
            };
            if fade.drawn == fade.to {
                landed.push((*id, fade.to > 0.0));
            }
            fade.to > 0.0 || fade.drawn > 0.0
        });
        landed
    }

    /// The opacity of window `id`'s overlay, if it is drawn at all.
    fn opacity(&self, id: u64) -> Option<f64> {
        self.0.get(&id).map(|fade| fade.drawn)
    }

    fn moving(&self) -> bool {
        self.0.values().any(|fade| fade.drawn != fade.to)
    }
}

/// Where hovering has moved one preview's icon, caption and close button
/// from their resting places.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Offsets {
    icon: (i32, i32),
    title: (i32, i32),
    close: (i32, i32),
}

/// How far each preview's chrome has followed its window's hover growth,
/// over the overlay fade's 200 ms ease-out-quad, a reversal continuing
/// from the drawn place. Animations off lands at once and the slow-down
/// factor stretches it. Fade-only does not travel: the caption and close
/// button of a hovered preview are drawn at their hovered places for as
/// long as they show.
#[derive(Debug, Default)]
struct HoverTravel {
    tween: OverlayFades,
    hovered: Option<u64>,
    /// The previews whose drawn overlay the pointer has hovered.
    lifted: HashSet<u64>,
}

impl HoverTravel {
    /// `hovered` is the preview the compositor grows; `drawn` are those
    /// whose overlay is drawn.
    fn sync(&mut self, present: &[u64], hovered: Option<u64>, drawn: &[u64], policy: MotionPolicy) {
        self.hovered = hovered;
        self.lifted.retain(|id| drawn.contains(id));
        self.lifted.extend(hovered);
        self.tween.sync(present, hovered.as_slice(), policy);
    }

    /// Draw the frame at `now_us`. Returns the previews whose travel
    /// landed, each true into the hover and false out of it.
    fn step(&mut self, now_us: i64, policy: MotionPolicy) -> Vec<(u64, bool)> {
        let moving: Vec<(u64, bool)> = self
            .tween
            .0
            .iter()
            .filter(|(_, travel)| travel.drawn != travel.to)
            .map(|(id, travel)| (*id, travel.to > 0.0))
            .collect();
        self.tween.step(now_us, policy);
        moving
            .into_iter()
            .filter(|(id, _)| (self.tween.0.get(id)).is_none_or(|travel| travel.drawn == travel.to))
            .collect()
    }

    fn moving(&self) -> bool {
        self.tween.moving()
    }

    /// The offsets of window `id`'s chrome, its preview resting at
    /// `width`x`height`.
    fn offsets(&self, id: u64, width: i32, height: i32, policy: MotionPolicy) -> Offsets {
        let fade_only = policy.allows_fades() && !policy.allows_motion();
        let (icon, overlay) = if !fade_only {
            let amount = self.tween.opacity(id).unwrap_or(0.0);
            (amount, amount)
        } else {
            let held = |held: bool| if held { 1.0 } else { 0.0 };
            (
                held(self.hovered == Some(id)),
                held(self.lifted.contains(&id)),
            )
        };
        let icon = preview_hover_travel(width, height, icon);
        let (dw, dh) = preview_hover_travel(width, height, overlay);
        Offsets {
            icon: (0, icon.1),
            title: (0, dh),
            close: (dw, -dh),
        }
    }

    fn clear(&mut self) {
        self.tween.0.clear();
        self.lifted.clear();
    }
}

/// Which of a preview's [`Offsets`] a widget takes.
#[derive(Clone, Copy, Debug)]
enum Part {
    Icon,
    Title,
    Close,
}

impl Offsets {
    fn of(self, part: Part) -> (i32, i32) {
        match part {
            Part::Icon => self.icon,
            Part::Title => self.title,
            Part::Close => self.close,
        }
    }
}

/// A drawn widget that follows its preview's hover growth.
struct Traveller {
    window: u64,
    part: Part,
    widget: glib::WeakRef<gtk::Widget>,
    /// Its resting place in the surface, and the preview's resting size.
    rest: (f64, f64),
    size: (i32, i32),
}

/// The `grid-anim` trace's record of the overlay fades.
fn trace_overlay(window: u64, shown: bool, what: std::fmt::Arguments) {
    let way = if shown { "in" } else { "out" };
    let record = format_args!("{way} {what} window={window}");
    crate::grid_animation::trace("preview-overlay", record);
}

/// The opacity of `window`'s app icon: the preview's, opaque unless listed.
fn icon_opacity(opacities: &[(u64, u8)], window: u64) -> f64 {
    opacities
        .iter()
        .find(|(id, _)| *id == window)
        .map_or(1.0, |(_, alpha)| f64::from(*alpha) / 255.0)
}

/// The app icon of a preview drawn away from its slot: its top left corner
/// and size. GNOME's is a child of the preview, so it keeps its place on the
/// preview's bottom edge and takes its scale.
fn gliding_icon(glide: &PreviewGlide) -> (f64, f64, f64) {
    let size = f64::from(ICON_SIZE) * glide.scale;
    (
        glide.x + (glide.width - size) / 2.0,
        glide.y + glide.height - size * ICON_OVERLAP,
        size,
    )
}

/// The window whose preview is off the list and drawn elsewhere: the one a
/// drag holds, whose icon is then all the chrome it has.
fn held_off_the_list(previews: &[PreviewInfo], glide: Option<PreviewGlide>) -> Option<u64> {
    let window = glide?.window;
    (previews.iter().all(|p| p.window != window)).then_some(window)
}

/// Whether the `surface` holds a gliding icon and its shadow, as far as it
/// is on the output.
fn holds_icon(surface: &gtk::cairo::RectangleInt, (x, y, size): (f64, f64, f64)) -> bool {
    let (left, top) = (f64::from(surface.x()), f64::from(surface.y()));
    (x - CHROME_BLEED).max(0.0) >= left
        && (y - CHROME_BLEED).max(0.0) >= top
        && x + size + CHROME_BLEED <= left + f64::from(surface.width())
        && y + size + CHROME_BLEED <= top + f64::from(surface.height())
}

/// What one preview shows: its window's title and app icon.
pub struct PreviewWindow {
    pub title: String,
    pub icon: gio::Icon,
}

/// A key's move through the window picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
    /// Tab: the next preview in the picker's order.
    Next,
    /// Shift+Tab: the previous one.
    Previous,
}

impl Direction {
    fn of(key: gtk::gdk::Key) -> Option<Self> {
        use gtk::gdk::Key;
        Some(match key {
            Key::Left | Key::KP_Left => Self::Left,
            Key::Right | Key::KP_Right => Self::Right,
            Key::Up | Key::KP_Up => Self::Up,
            Key::Down | Key::KP_Down => Self::Down,
            Key::Tab | Key::KP_Tab => Self::Next,
            Key::ISO_Left_Tab => Self::Previous,
            _ => return None,
        })
    }
}

/// Where a key takes the window picker's focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewStep {
    /// Focus the preview at this index.
    Preview(usize),
    /// Back to the search entry: up from the top row, or back from the
    /// first preview (GNOME keeps the entry in the overview's Tab path).
    Search,
    /// Nothing that way: the focus stays.
    Stay,
}

/// St's directional focus between the previews (`x, y, width, height`):
/// the nearest preview whose center lies that way, the distance across
/// the move counting double so a row's neighbour wins over a diagonal.
pub fn preview_step(
    rects: &[(i32, i32, i32, i32)],
    from: usize,
    direction: Direction,
) -> PreviewStep {
    let center = |(x, y, w, h): (i32, i32, i32, i32)| (x + w / 2, y + h / 2);
    let Some(&here) = rects.get(from) else {
        return PreviewStep::Stay;
    };
    let (cx, cy) = center(here);
    let edge = |direction| match direction {
        Direction::Up | Direction::Previous => PreviewStep::Search,
        _ => PreviewStep::Stay,
    };
    match direction {
        Direction::Next => {
            if from + 1 < rects.len() {
                PreviewStep::Preview(from + 1)
            } else {
                edge(direction)
            }
        }
        Direction::Previous => {
            if from > 0 {
                PreviewStep::Preview(from - 1)
            } else {
                edge(direction)
            }
        }
        _ => rects
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != from)
            .filter_map(|(index, rect)| {
                let (x, y) = center(*rect);
                let (along, across) = match direction {
                    Direction::Left => (cx - x, y - cy),
                    Direction::Right => (x - cx, y - cy),
                    Direction::Up => (cy - y, x - cx),
                    _ => (y - cy, x - cx),
                };
                (along > 0).then_some((along + 2 * across.abs(), index))
            })
            .min()
            .map_or_else(|| edge(direction), |(_, index)| PreviewStep::Preview(index)),
    }
}

/// The largest monitor's width and height, which no output exceeds.
fn output_size() -> Option<(i32, i32)> {
    let monitors = gtk::gdk::Display::default()?.monitors();
    (0..monitors.n_items())
        .filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
        .map(|monitor| monitor.geometry())
        .map(|g| (g.width(), g.height()))
        .reduce(|a, b| (a.0.max(b.0), a.1.max(b.1)))
}

/// Hands the keyboard back to the search entry, with any typed text.
pub type OnLeave = Rc<dyn Fn(Option<char>)>;

pub struct PreviewChrome {
    window: gtk::ApplicationWindow,
    fixed: gtk::Fixed,
    shown: RefCell<(Vec<PreviewInfo>, Option<u64>)>,
    /// The previews drawn less than opaque, as `(window id, of 255)`.
    opacities: RefCell<Vec<(u64, u8)>>,
    /// Each drawn app icon, weakly, and the opacity last traced for it.
    icons: RefCell<Vec<(u64, glib::WeakRef<gtk::Image>)>>,
    traced_icons: RefCell<HashMap<u64, f64>>,
    /// The preview held or gliding back to its slot, whose icon goes with it.
    glide: Cell<Option<PreviewGlide>>,
    /// [`held_off_the_list`] at the last update.
    held: Cell<Option<u64>>,
    /// The surface's rectangle on the output.
    bounds: Cell<gtk::cairo::RectangleInt>,
    /// Each shown preview's title and icon, looked up at the last update.
    windows: RefCell<HashMap<u64, PreviewWindow>>,
    /// The fades of the captions and close buttons now drawn.
    fades: RefCell<OverlayFades>,
    /// Each drawn overlay's widgets, weakly: a render replaces them.
    overlays: RefCell<Vec<(u64, [glib::WeakRef<gtk::Widget>; 2])>>,
    /// The hover growth the drawn chrome follows, and what follows it.
    travel: RefCell<HoverTravel>,
    travellers: RefCell<Vec<Traveller>>,
    /// Whether the tick callback that draws the fades is running.
    fading: Cell<bool>,
    /// Keyboard navigation of the window picker (windowPreview.js: each
    /// preview is a focusable push button named by its window's title):
    /// one focus target per preview while it runs, kept across renders
    /// so the focus survives preview updates.
    keynav: RefCell<Option<Vec<(u64, gtk::Button)>>>,
    /// The preview the keyboard focus is on; it shows its caption and
    /// close button as a hovered one does.
    key_focus: Cell<Option<u64>>,
    close: Rc<dyn Fn(u64)>,
    activate: Rc<dyn Fn(u64)>,
    /// Hands the keyboard back to the search entry, with any typed text.
    on_leave: RefCell<Option<OnLeave>>,
}

impl PreviewChrome {
    pub fn new(
        app: &gtk::Application,
        close: Rc<dyn Fn(u64)>,
        activate: Rc<dyn Fn(u64)>,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.add_css_class("tuna-overview-chrome");
        window.init_layer_shell();
        window.set_layer(Layer::Top);
        window.set_namespace(Some(tuna_shell_control::PREVIEW_CHROME_NAMESPACE));
        for edge in [Edge::Top, Edge::Left] {
            window.set_anchor(edge, true);
        }
        // Output coordinates, as the compositor sends them: ignore the
        // bar's exclusive zone.
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_title(Some("Window Previews"));
        let fixed = gtk::Fixed::new();
        window.set_child(Some(&fixed));
        // Click-through from the first frame: no input until a close
        // button needs it.
        window.connect_realize(|w| {
            if let Some(surface) = w.surface() {
                surface.set_input_region(Some(&gtk::cairo::Region::create()));
            }
        });
        let chrome = Rc::new(Self {
            window,
            fixed,
            shown: RefCell::new((Vec::new(), None)),
            opacities: RefCell::default(),
            icons: RefCell::default(),
            traced_icons: RefCell::default(),
            glide: Cell::default(),
            held: Cell::default(),
            bounds: Cell::new(gtk::cairo::RectangleInt::new(0, 0, 0, 0)),
            windows: RefCell::default(),
            fades: RefCell::default(),
            overlays: RefCell::default(),
            travel: RefCell::default(),
            travellers: RefCell::default(),
            fading: Cell::new(false),
            keynav: RefCell::new(None),
            key_focus: Cell::new(None),
            close,
            activate,
            on_leave: RefCell::new(None),
        });
        // Arrows and Tab move between the previews; typing goes back to
        // the search entry with the typed text, as GNOME's entry
        // intercepts it anywhere in the overview.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&chrome);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(chrome) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if chrome.keynav.borrow().is_none() {
                return glib::Propagation::Proceed;
            }
            if let Some(c) = crate::overview::typed_text(key, state) {
                chrome.leave(Some(c));
                return glib::Propagation::Stop;
            }
            let Some(direction) = Direction::of(key) else {
                // Enter and Space activate the focused preview.
                return glib::Propagation::Proceed;
            };
            let ids = chrome.focusable();
            let rects: Vec<_> = {
                let shown = chrome.shown.borrow();
                ids.iter()
                    .filter_map(|id| shown.0.iter().find(|p| p.window == *id))
                    .map(|p| (p.x, p.y, p.width, p.height))
                    .collect()
            };
            let from = chrome
                .key_focus
                .get()
                .and_then(|id| ids.iter().position(|shown| *shown == id))
                .unwrap_or(0);
            match preview_step(&rects, from, direction) {
                PreviewStep::Preview(index) => chrome.focus(ids[index]),
                PreviewStep::Search => chrome.leave(None),
                PreviewStep::Stay => {}
            }
            glib::Propagation::Stop
        });
        chrome.window.add_controller(keys);
        chrome
    }

    /// Who takes the keyboard back when the navigation leaves the picker.
    pub fn set_on_leave(&self, on_leave: OnLeave) {
        *self.on_leave.borrow_mut() = Some(on_leave);
    }

    /// Show `previews` (empty hides the overlay); `windows` gives each
    /// preview's title and icon by window id, `opacities` the icons drawn
    /// less than opaque and `glide` the preview whose icon is off its slot.
    pub fn update(
        self: &Rc<Self>,
        previews: &[PreviewInfo],
        hovered: Option<u64>,
        opacities: &[(u64, u8)],
        glide: Option<PreviewGlide>,
        windows: &dyn Fn(u64) -> Option<PreviewWindow>,
    ) {
        let faded = *self.opacities.borrow() != opacities;
        if faded {
            *self.opacities.borrow_mut() = opacities.to_vec();
        }
        let moved = self.glide.replace(glide) != glide;
        // A held preview's icon is drawn and dropped by a render: a drop
        // that moves its window leaves the list as it was.
        let held = held_off_the_list(previews, glide);
        let same_held = self.held.replace(held) == held;
        // A held icon's surface covers the output. A glide's drop is its
        // farthest point, so the surface drawn for it holds the rest of the
        // way; only another one asks for more.
        let fits = held.is_some()
            || (self.gliding_icon()).is_none_or(|icon| holds_icon(&self.bounds.get(), icon));
        {
            let shown = self.shown.borrow();
            if shown.0 == previews && shown.1 == hovered && same_held && fits {
                // A fade or a glide alone keeps the drawn widgets.
                if faded {
                    self.fade_icons();
                }
                if moved {
                    self.place_icons();
                }
                return;
            }
        }
        *self.shown.borrow_mut() = (previews.to_vec(), hovered);
        *self.windows.borrow_mut() = (previews.iter().map(|p| p.window))
            .chain(held)
            .filter_map(|id| Some((id, windows(id)?)))
            .collect();
        self.render();
    }

    /// Where the drawn icon of the gliding preview goes, if there is one.
    fn gliding_icon(&self) -> Option<(f64, f64, f64)> {
        let glide = self.glide.get()?;
        let drawn = (self.icons.borrow().iter()).any(|(id, _)| *id == glide.window);
        drawn.then(|| gliding_icon(&glide))
    }

    /// Set each drawn app icon's opacity, tracing the changes.
    fn fade_icons(&self) {
        let opacities = self.opacities.borrow();
        let mut traced = self.traced_icons.borrow_mut();
        for (window, icon) in self.icons.borrow().iter() {
            let Some(icon) = icon.upgrade() else {
                continue;
            };
            icon.set_opacity(icon_opacity(&opacities, *window));
            let now = icon.opacity();
            if traced.insert(*window, now).unwrap_or(1.0) != now {
                let record = format_args!("window={window} opacity={now:.4}");
                crate::grid_animation::trace("preview-icon", record);
            }
        }
    }

    /// The previews keyboard navigation can focus, in the picker's order.
    fn focusable(&self) -> Vec<u64> {
        let windows = self.windows.borrow();
        self.shown
            .borrow()
            .0
            .iter()
            .map(|p| p.window)
            .filter(|id| windows.contains_key(id))
            .collect()
    }

    /// GNOME's Tab from the search entry into the window picker: the
    /// chrome takes the keyboard and the first preview (the last going
    /// `backward`) the focus. False with no previews.
    pub fn enter_keynav(self: &Rc<Self>, backward: bool) -> bool {
        let ids = self.focusable();
        let Some(&id) = (if backward { ids.last() } else { ids.first() }) else {
            return false;
        };
        if self.keynav.borrow().is_none() {
            *self.keynav.borrow_mut() = Some(Vec::new());
        }
        self.key_focus.set(Some(id));
        self.render();
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        self.window.set_focus_visible(true);
        self.focus(id);
        true
    }

    /// End keyboard navigation: the focus targets go and the chrome stops
    /// asking for the keyboard, which the compositor parks on search.
    pub fn leave_keynav(self: &Rc<Self>) {
        let Some(targets) = self.keynav.borrow_mut().take() else {
            return;
        };
        for (_, target) in targets {
            self.fixed.remove(&target);
        }
        self.key_focus.set(None);
        self.window.set_keyboard_mode(KeyboardMode::None);
        self.render();
    }

    fn leave(&self, typed: Option<char>) {
        let on_leave = self.on_leave.borrow().clone();
        if let Some(on_leave) = on_leave {
            on_leave(typed);
        }
    }

    fn focus(&self, id: u64) {
        let target = self.keynav.borrow().as_ref().and_then(|targets| {
            targets
                .iter()
                .find(|(target, _)| *target == id)
                .map(|(_, button)| button.clone())
        });
        if let Some(target) = target {
            target.grab_focus();
        }
    }

    /// One preview's focus target: a transparent push button over it,
    /// named by its window's title; Enter or Space activates the window.
    fn focus_target(self: &Rc<Self>, id: u64) -> gtk::Button {
        let target = gtk::Button::new();
        target.add_css_class("window-preview-focus");
        let activate = self.activate.clone();
        target.connect_clicked(move |_| activate(id));
        let weak = Rc::downgrade(self);
        target.connect_has_focus_notify(move |target| {
            let Some(chrome) = weak.upgrade() else {
                return;
            };
            if !target.has_focus() || chrome.key_focus.replace(Some(id)) == Some(id) {
                return;
            }
            // The caption and close button follow the focus, as on hover;
            // render after the focus change finishes.
            glib::idle_add_local_once(move || chrome.render());
        });
        target
    }

    /// Draw the chrome for the shown previews.
    fn render(self: &Rc<Self>) {
        let (previews, hovered) = self.shown.borrow().clone();
        let mut keynav = self.keynav.borrow_mut();
        // Rebuild everything but the focus targets.
        let mut child = self.fixed.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            let kept = keynav.as_ref().is_some_and(|targets| {
                targets
                    .iter()
                    .any(|(_, t)| t.upcast_ref::<gtk::Widget>() == &widget)
            });
            if !kept {
                self.fixed.remove(&widget);
            }
        }
        let windows = self.windows.borrow();
        self.overlays.borrow_mut().clear();
        self.icons.borrow_mut().clear();
        self.travellers.borrow_mut().clear();
        if let Some(targets) = keynav.as_mut() {
            targets.retain(|(id, target)| {
                let keep = windows.contains_key(id) && previews.iter().any(|p| p.window == *id);
                if !keep {
                    self.fixed.remove(target);
                }
                keep
            });
        }
        let held = self.held.get().filter(|id| windows.contains_key(id));
        if previews.is_empty() && held.is_none() {
            if keynav.take().is_some() {
                self.key_focus.set(None);
                self.window.set_keyboard_mode(KeyboardMode::None);
            }
            self.fades.borrow_mut().0.clear();
            self.travel.borrow_mut().clear();
            self.window.set_visible(false);
            return;
        }
        let focused = self.key_focus.get().filter(|_| keynav.is_some());
        let present: Vec<u64> = previews
            .iter()
            .map(|p| p.window)
            .filter(|id| windows.contains_key(id))
            .collect();
        let shown: Vec<u64> = present
            .iter()
            .copied()
            .filter(|id| hovered == Some(*id) || focused == Some(*id))
            .collect();
        let policy = crate::motion::current();
        for (id, show, from) in self.fades.borrow_mut().sync(&present, &shown, policy) {
            let ms = policy.adjust_ms(OVERLAY_FADE_MS);
            if policy.allows_fades() && ms > 0.0 {
                trace_overlay(id, show, format_args!("start from={from:.4} ms={ms:.0}"));
            } else {
                trace_overlay(id, show, format_args!("instant"));
            }
        }
        let drawn: Vec<u64> = present
            .iter()
            .copied()
            .filter(|id| self.fades.borrow().opacity(*id).is_some())
            .collect();
        let hovered = hovered.filter(|id| present.contains(id));
        self.travel
            .borrow_mut()
            .sync(&present, hovered, &drawn, policy);
        let mut inputs = Vec::new();
        for p in &previews {
            let Some(info) = windows.get(&p.window) else {
                continue;
            };
            if let Some(targets) = keynav.as_mut() {
                let existing = targets
                    .iter()
                    .find(|(id, _)| *id == p.window)
                    .map(|(_, target)| target.clone());
                let target = match existing {
                    Some(target) => {
                        self.fixed.move_(&target, f64::from(p.x), f64::from(p.y));
                        target
                    }
                    None => {
                        let target = self.focus_target(p.window);
                        self.fixed.put(&target, f64::from(p.x), f64::from(p.y));
                        targets.push((p.window, target.clone()));
                        target
                    }
                };
                target.set_size_request(p.width, p.height);
                target.update_property(&[gtk::accessible::Property::Label(&info.title)]);
            }
            // The published rect of the hovered preview is already grown:
            // the chrome starts from where it rests.
            let (gx, gy) = if hovered == Some(p.window) {
                preview_hover_growth_of_grown(p.width, p.height)
            } else {
                (0, 0)
            };
            let (x, y) = (p.x + gx, p.y + gy);
            let (width, height) = (p.width - 2 * gx, p.height - 2 * gy);
            let offsets = self
                .travel
                .borrow()
                .offsets(p.window, width, height, policy);
            let follow = |widget: &gtk::Widget, part: Part, rest: (f64, f64)| {
                let (dx, dy) = offsets.of(part);
                self.fixed
                    .put(widget, rest.0 + f64::from(dx), rest.1 + f64::from(dy));
                self.travellers.borrow_mut().push(Traveller {
                    window: p.window,
                    part,
                    widget: widget.downgrade(),
                    rest,
                    size: (width, height),
                });
            };
            let bottom = f64::from(y + height);
            let center_x = f64::from(x) + f64::from(width) / 2.0;
            let icon = gtk::Image::from_gicon(&info.icon);
            icon.set_pixel_size(ICON_SIZE);
            icon.add_css_class("window-icon");
            self.icons.borrow_mut().push((p.window, icon.downgrade()));
            follow(
                icon.upcast_ref(),
                Part::Icon,
                (
                    center_x - f64::from(ICON_SIZE) / 2.0,
                    bottom - f64::from(ICON_SIZE) * ICON_OVERLAP,
                ),
            );
            // Drawn while its preview is hovered or focused, and then
            // while it fades out, taking no input.
            let Some(opacity) = self.fades.borrow().opacity(p.window) else {
                continue;
            };
            let leaving = !shown.contains(&p.window);
            // Centered under the preview, never wider than it.
            let caption = gtk::Label::new(Some(&info.title));
            caption.add_css_class("window-caption");
            caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
            caption.set_max_width_chars(((width - 24) / 8).max(1));
            caption.set_halign(gtk::Align::Center);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row.set_size_request(width, -1);
            row.append(&caption);
            caption.set_hexpand(true);
            follow(
                row.upcast_ref(),
                Part::Title,
                (
                    f64::from(x),
                    bottom + f64::from(ICON_SIZE) * (1.0 - ICON_OVERLAP) + ICON_TITLE_SPACING,
                ),
            );
            // St.Button's default: the pointer's, not in the Tab path.
            let close = gtk::Button::from_icon_name("preview-close-symbolic");
            close.add_css_class("window-close");
            close.set_focusable(false);
            close.update_property(&[gtk::accessible::Property::Label("Close")]);
            let corner = (x + width - CLOSE_SIZE / 2, y - CLOSE_SIZE / 2);
            follow(
                close.upcast_ref(),
                Part::Close,
                (f64::from(corner.0), f64::from(corner.1)),
            );
            {
                let (close_fn, id) = (self.close.clone(), p.window);
                close.connect_clicked(move |_| close_fn(id));
            }
            if leaving {
                close.set_can_target(false);
            } else {
                // Where it settles: hovered, where the compositor keeps
                // this preview hovered for it.
                let (x, y) = if hovered == Some(p.window) {
                    let (x, y, _, _) = p.close_button();
                    (x, y)
                } else {
                    corner
                };
                inputs.push(gtk::cairo::RectangleInt::new(x, y, CLOSE_SIZE, CLOSE_SIZE));
            }
            let overlay: [gtk::Widget; 2] = [row.upcast(), close.upcast()];
            for widget in &overlay {
                widget.set_opacity(opacity);
            }
            self.overlays
                .borrow_mut()
                .push((p.window, overlay.map(|widget| widget.downgrade())));
        }
        // A held preview has no title or close button, only its icon, which
        // `place_icons` puts on it.
        if let Some((id, info)) = held.and_then(|id| Some((id, windows.get(&id)?))) {
            let icon = gtk::Image::from_gicon(&info.icon);
            icon.set_pixel_size(ICON_SIZE);
            icon.add_css_class("window-icon");
            self.icons.borrow_mut().push((id, icon.downgrade()));
            self.fixed.put(&icon, 0.0, 0.0);
            self.travellers.borrow_mut().push(Traveller {
                window: id,
                part: Part::Icon,
                widget: icon.upcast_ref::<gtk::Widget>().downgrade(),
                rest: (0.0, 0.0),
                size: (0, 0),
            });
        }
        self.fade_icons();
        self.tick_fades();
        drop((windows, keynav));
        // A transparent full-output buffer still shades every pixel on
        // transition frames. Keep the same widgets and output positions,
        // but allocate only their union, including CSS shadows.
        // child_position() reads the allocation, which does not exist
        // yet for these new children. The stored layout transform is
        // already the translation supplied to put(); None is identity.
        let position = |child: &gtk::Widget| {
            let (x, y) = self
                .fixed
                .child_transform(child)
                .map(|transform| transform.to_translate())
                .unwrap_or((0.0, 0.0));
            (f64::from(x), f64::from(y))
        };
        let children = std::iter::successors(self.fixed.first_child(), |w| w.next_sibling());
        // Room for a gliding icon, the whole way to its slot.
        let gliding = (self.gliding_icon())
            .map(|(x, y, size)| (x, y, size.ceil() as i32, size.ceil() as i32));
        // A held icon goes anywhere on the output with the pointer, so the
        // surface covers it while the drag lasts.
        let output = held.and_then(|_| output_size());
        let output = output.map(|(width, height)| (0.0, 0.0, width, height));
        let extra = gliding.into_iter().chain(output);
        let bounds = chrome_bounds(extra.chain(children.map(|child| {
            let (x, y) = position(&child);
            let (_, width, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
            let (_, height, _, _) = child.measure(gtk::Orientation::Vertical, width);
            // Room for the whole hover travel, either way.
            let grow = PREVIEW_HOVER_GROWTH;
            (
                x - f64::from(grow),
                y - f64::from(grow),
                width + 2 * grow,
                height + 2 * grow,
            )
        })));
        let Some(bounds) = bounds else {
            self.window.set_visible(false);
            return;
        };
        let mut child = self.fixed.first_child();
        while let Some(widget) = child {
            let (x, y) = position(&widget);
            self.fixed.move_(
                &widget,
                x - f64::from(bounds.x()),
                y - f64::from(bounds.y()),
            );
            child = widget.next_sibling();
        }
        for traveller in self.travellers.borrow_mut().iter_mut() {
            traveller.rest.0 -= f64::from(bounds.x());
            traveller.rest.1 -= f64::from(bounds.y());
        }
        self.bounds.set(bounds);
        self.place_icons();
        self.fixed.set_size_request(bounds.width(), bounds.height());
        // As with the switcher's thumbnail layer, explicitly request a
        // fresh natural size so a previously larger surface can shrink.
        self.window.set_default_size(1, 1);
        self.window.set_margin(Edge::Left, bounds.x());
        self.window.set_margin(Edge::Top, bounds.y());
        self.window.set_visible(true);
        // Clicks fall through to the compositor's previews except on
        // the close buttons.
        let region = gtk::cairo::Region::create();
        for rect in inputs {
            let _ = region.union_rectangle(&gtk::cairo::RectangleInt::new(
                rect.x() - bounds.x(),
                rect.y() - bounds.y(),
                rect.width(),
                rect.height(),
            ));
        }
        if let Some(surface) = self.window.surface() {
            surface.set_input_region(Some(&region));
        }
    }

    /// Draw the running fades on each frame until they all land.
    fn tick_fades(self: &Rc<Self>) {
        let moving = self.fades.borrow().moving() || self.travel.borrow().moving();
        if !moving || self.fading.replace(true) {
            return;
        }
        // Held weakly, so an interrupted fade keeps nothing alive (#658).
        let weak = Rc::downgrade(self);
        self.fixed.add_tick_callback(move |_, clock| {
            let Some(chrome) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let policy = crate::motion::current();
            let landed = chrome.fades.borrow_mut().step(clock.frame_time(), policy);
            let settled = chrome.travel.borrow_mut().step(clock.frame_time(), policy);
            chrome.follow_hover(&settled, policy);
            for (id, widgets) in chrome.overlays.borrow().iter() {
                let opacity = chrome.fades.borrow().opacity(*id).unwrap_or(0.0);
                for widget in widgets.iter().filter_map(glib::WeakRef::upgrade) {
                    widget.set_opacity(opacity);
                }
            }
            for &(id, shown) in &landed {
                trace_overlay(id, shown, format_args!("done"));
            }
            // A faded-out overlay's widgets go, outside this frame.
            if landed.iter().any(|&(_, shown)| !shown) {
                let weak = Rc::downgrade(&chrome);
                glib::idle_add_local_once(move || {
                    if let Some(chrome) = weak.upgrade() {
                        chrome.render();
                    }
                });
            }
            if chrome.fades.borrow().moving() || chrome.travel.borrow().moving() {
                glib::ControlFlow::Continue
            } else {
                chrome.fading.set(false);
                glib::ControlFlow::Break
            }
        });
    }

    /// Move the drawn chrome to this frame's place, and trace the travels
    /// that `settled` ([`HoverTravel::step`]).
    fn follow_hover(&self, settled: &[(u64, bool)], policy: MotionPolicy) {
        let travel = self.travel.borrow();
        for traveller in self.travellers.borrow().iter() {
            let Some(widget) = traveller.widget.upgrade() else {
                continue;
            };
            let (dx, dy) = self.place(traveller, &widget, &travel, policy);
            if matches!(traveller.part, Part::Close) && policy.allows_motion() {
                for &(id, hovered) in settled {
                    if id == traveller.window {
                        let way = if hovered { "in" } else { "out" };
                        crate::grid_animation::trace(
                            "preview-travel",
                            format_args!("{way} done close={dx},{dy}"),
                        );
                    }
                }
            }
        }
    }

    /// Put a traveller's widget where it is drawn: an icon on its gliding
    /// preview, anything else its hover travel, returned, from its rest.
    fn place(
        &self,
        traveller: &Traveller,
        widget: &gtk::Widget,
        travel: &HoverTravel,
        policy: MotionPolicy,
    ) -> (i32, i32) {
        let (width, height) = traveller.size;
        let (dx, dy) = travel
            .offsets(traveller.window, width, height, policy)
            .of(traveller.part);
        let glide = (self.glide.get()).filter(|glide| {
            matches!(traveller.part, Part::Icon) && glide.window == traveller.window
        });
        if let Some(glide) = glide {
            let (x, y, _) = gliding_icon(&glide);
            let bounds = self.bounds.get();
            let corner = gtk::graphene::Point::new(
                (x - f64::from(bounds.x())) as f32,
                (y - f64::from(bounds.y())) as f32,
            );
            let transform = gtk::gsk::Transform::new().translate(&corner).scale(
                crate::transient::invertible_scale(glide.scale),
                crate::transient::invertible_scale(glide.scale),
            );
            self.fixed.set_child_transform(widget, Some(&transform));
        } else {
            // A plain move also drops a finished glide's scale.
            self.fixed.move_(
                widget,
                traveller.rest.0 + f64::from(dx),
                traveller.rest.1 + f64::from(dy),
            );
        }
        (dx, dy)
    }

    /// Put each app icon on its preview, gliding or at rest.
    fn place_icons(&self) {
        let policy = crate::motion::current();
        let travel = self.travel.borrow();
        for traveller in self.travellers.borrow().iter() {
            if !matches!(traveller.part, Part::Icon) {
                continue;
            }
            if let Some(widget) = traveller.widget.upgrade() {
                self.place(traveller, &widget, &travel, policy);
                self.trace_place(traveller.window, &widget);
            }
        }
    }

    /// Trace where GTK draws `window`'s icon on the output, once the next
    /// frame has laid it out.
    fn trace_place(&self, window: u64, icon: &gtk::Widget) {
        if !crate::grid_animation::tracing() {
            return;
        }
        let fixed = self.fixed.downgrade();
        let surface = self.bounds.get();
        let laid_out = Cell::new(false);
        icon.add_tick_callback(move |icon, _| {
            // The first tick comes before its frame's layout.
            if !laid_out.replace(true) {
                return glib::ControlFlow::Continue;
            }
            if let Some(drawn) = fixed
                .upgrade()
                .and_then(|fixed| icon.compute_bounds(&fixed))
            {
                let record = format_args!(
                    "window={window} at={:.1},{:.1} size={:.1}",
                    f64::from(surface.x()) + f64::from(drawn.x()),
                    f64::from(surface.y()) + f64::from(drawn.y()),
                    drawn.width(),
                );
                crate::grid_animation::trace("preview-icon-place", record);
            }
            glib::ControlFlow::Break
        });
    }

    /// Forget what the overlay drew, so the next [`PreviewChrome::update`]
    /// looks every window's title and icon up again (the app list
    /// changed). The hover stays, so nothing fades in again.
    pub fn forget_windows(&self) {
        self.shown.borrow_mut().0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        chrome_bounds, gliding_icon, held_off_the_list, holds_icon, icon_opacity, overlay_opacity,
        preview_step, Direction, HoverTravel, Offsets, OverlayFades, PreviewStep,
    };
    use tuna_shell_control::features::overview_preview_glide::PreviewGlide;
    use tuna_shell_control::{MotionLevel, MotionPolicy, PreviewInfo};

    #[test]
    fn a_reverting_previews_icon_takes_its_opacity_and_every_other_is_opaque() {
        let opacities = [(2, 0), (3, 77)];
        assert_eq!(icon_opacity(&opacities, 2), 0.0);
        assert_eq!(icon_opacity(&opacities, 3), 77.0 / 255.0);
        assert_eq!(icon_opacity(&opacities, 1), 1.0);
        assert_eq!(icon_opacity(&[], 2), 1.0);
    }

    /// The previews GNOME 51.2 drew 0 to 250 ms after a drop on nothing
    /// (`overview-drag`, `drag-cancel`; the slot is 428.5 wide), and the icon
    /// that is a child of each (windowPreview.js): centred, 70% above the
    /// bottom edge, 64 px at the preview's scale. The icons follow from the
    /// source; the capture has the previews only.
    const GLIDE: [([f64; 4], [f64; 3]); 7] = [
        (
            [-108.1484, 610.3867, 256.0, 179.1992],
            [0.73, 762.82, 38.24],
        ),
        (
            [0.9844, 482.9492, 318.1016, 222.6719],
            [136.28, 672.36, 47.51],
        ),
        (
            [85.8672, 383.832, 366.3984, 256.4805],
            [241.7, 602.01, 54.72],
        ),
        (
            [119.2109, 344.8945, 385.375, 269.7617],
            [283.12, 574.36, 57.56],
        ),
        (
            [146.4961, 313.0352, 400.8984, 280.6328],
            [317.01, 551.75, 59.88],
        ),
        (
            [182.875, 270.5586, 421.5977, 295.1211],
            [362.19, 521.6, 62.97],
        ),
        ([195.0, 256.3984, 428.5, 299.9492], [377.25, 511.55, 64.0]),
    ];

    fn glide([x, y, width, height]: [f64; 4]) -> PreviewGlide {
        PreviewGlide {
            window: 1,
            x,
            y,
            width,
            height,
            scale: width / 428.5,
        }
    }

    /// The held preview is off the list, and only its icon is drawn for it;
    /// a gliding one is in the list and keeps its widgets.
    #[test]
    fn only_a_preview_off_the_list_is_held() {
        let held = glide(GLIDE[0].0);
        let info = |window| PreviewInfo {
            window,
            x: 195,
            y: 256,
            width: 429,
            height: 300,
        };
        assert_eq!(held_off_the_list(&[], Some(held)), Some(1));
        assert_eq!(held_off_the_list(&[info(2)], Some(held)), Some(1));
        assert_eq!(held_off_the_list(&[info(1), info(2)], Some(held)), None);
        assert_eq!(held_off_the_list(&[info(2)], None), None);
    }

    #[test]
    fn a_gliding_previews_icon_sits_on_it_at_its_scale() {
        for (preview, icon) in GLIDE {
            let (x, y, size) = gliding_icon(&glide(preview));
            for (ours, gnome) in [x, y, size].into_iter().zip(icon) {
                assert!((ours - gnome).abs() <= 0.01, "{preview:?}: {x} {y} {size}");
            }
        }
    }

    /// The surface drawn at the drop holds the icon all the way home, so no
    /// frame of the glide renders again; one drawn at rest does not.
    #[test]
    fn the_surface_drawn_at_the_drop_holds_the_whole_glide() {
        let at = |i: usize| gliding_icon(&glide(GLIDE[i].0));
        let rest = (377.25, 511.55, 64, 64);
        let (x, y, size) = at(0);
        let dropped = (x, y, size.ceil() as i32, size.ceil() as i32);
        let surface = chrome_bounds([dropped, rest].into_iter()).unwrap();
        let resting = chrome_bounds([rest].into_iter()).unwrap();
        for i in 0..GLIDE.len() {
            assert!(holds_icon(&surface, at(i)), "{i}");
        }
        assert!(!holds_icon(&resting, at(0)));
        assert!(holds_icon(&resting, at(6)));
    }

    #[test]
    fn bounds_include_shadow_bleed_without_rounding_widget_positions() {
        let bounds =
            chrome_bounds([(200.5, 400.2, 64, 64), (100.0, 500.2, 300, 32)].into_iter()).unwrap();
        assert_eq!((bounds.x(), bounds.y()), (0, 360));
        assert_eq!((bounds.width(), bounds.height()), (412, 185));
    }

    #[test]
    fn bounds_keep_output_edge_clipping_and_empty_chrome_has_no_surface() {
        let bounds = chrome_bounds([(-8.5, -16.0, 32, 32)].into_iter()).unwrap();
        assert_eq!((bounds.x(), bounds.y()), (0, 0));
        assert_eq!((bounds.width(), bounds.height()), (36, 28));
        assert!(chrome_bounds(std::iter::empty()).is_none());
    }

    #[test]
    fn bounds_origins_preserve_the_physical_grid_for_fractional_protocol_scales() {
        let bounds = chrome_bounds([(521.5, 297.2, 383, 64)].into_iter()).unwrap();
        for scale_120 in 60..=480 {
            assert_eq!(bounds.x() * scale_120 % 120, 0);
            assert_eq!(bounds.y() * scale_120 % 120, 0);
        }
    }

    #[test]
    fn the_hover_overlay_fades_in_over_200_ms_ease_out_quad() {
        let full = MotionPolicy::default();
        assert_eq!(overlay_opacity(0.0, full), 0.0);
        assert_eq!(overlay_opacity(100.0, full), 0.75);
        assert_eq!(overlay_opacity(200.0, full), 1.0);
        let fade_only = MotionPolicy::new(MotionLevel::FadeOnly, 1.0);
        assert_eq!(overlay_opacity(100.0, fade_only), 0.75);
        assert_eq!(
            overlay_opacity(200.0, MotionPolicy::new(MotionLevel::Full, 2.0)),
            0.75
        );
        assert_eq!(
            overlay_opacity(0.0, MotionPolicy::new(MotionLevel::Off, 1.0)),
            1.0
        );
    }

    #[test]
    fn arrows_move_to_the_nearest_preview_that_way_and_up_leaves_for_search() {
        // Two previews side by side over a wide third.
        let rects = [
            (100, 100, 300, 200),
            (500, 100, 300, 200),
            (200, 400, 600, 250),
        ];
        assert_eq!(
            preview_step(&rects, 0, Direction::Right),
            PreviewStep::Preview(1)
        );
        assert_eq!(
            preview_step(&rects, 1, Direction::Left),
            PreviewStep::Preview(0)
        );
        assert_eq!(
            preview_step(&rects, 0, Direction::Down),
            PreviewStep::Preview(2)
        );
        // The wide preview's center (500, 525) is nearer the right one's.
        assert_eq!(
            preview_step(&rects, 2, Direction::Up),
            PreviewStep::Preview(1)
        );
        assert_eq!(preview_step(&rects, 2, Direction::Down), PreviewStep::Stay);
        assert_eq!(preview_step(&rects, 1, Direction::Right), PreviewStep::Stay);
        assert_eq!(preview_step(&rects, 0, Direction::Up), PreviewStep::Search);
    }

    #[test]
    fn tab_follows_the_picker_order_and_back_from_the_first_leaves_for_search() {
        let rects = [(500, 100, 300, 200), (100, 100, 300, 200)];
        assert_eq!(
            preview_step(&rects, 0, Direction::Next),
            PreviewStep::Preview(1)
        );
        assert_eq!(preview_step(&rects, 1, Direction::Next), PreviewStep::Stay);
        assert_eq!(
            preview_step(&rects, 1, Direction::Previous),
            PreviewStep::Preview(0)
        );
        assert_eq!(
            preview_step(&rects, 0, Direction::Previous),
            PreviewStep::Search
        );
    }

    /// GNOME 51.2's title and close button opacity (identical) at 0, 50,
    /// 100, 150, 200 and 250 ms, pointer onto a preview and off it
    /// (`overview-hover-panel.js`): the landscape 608x456 preview of run
    /// 51723243515, the portrait 342x532 one of run 51956783548 and the
    /// square 456x456 one of run 51979835509. The fade does not depend on
    /// the preview's shape, and all three captures say so.
    #[test]
    fn the_hover_overlay_matches_the_gnome_51_capture() {
        let full = MotionPolicy::new(MotionLevel::Full, 1.0);
        let mut fades = OverlayFades::default();
        let mut now = 1_000_000;
        for (name, shown, gnome) in [
            ("enter", &[1][..], [0., 111., 191., 239., 255., 255.]),
            ("leave", &[][..], [255., 143., 63., 15., 0., 0.]),
            (
                "enter portrait",
                &[1][..],
                [0., 111., 191., 239., 255., 255.],
            ),
            ("leave portrait", &[][..], [255., 143., 63., 15., 0., 0.]),
            ("enter square", &[1][..], [0., 111., 191., 239., 255., 255.]),
            ("leave square", &[][..], [255., 143., 63., 15., 0., 0.]),
        ] {
            fades.sync(&[1], shown, full);
            for (i, byte) in gnome.into_iter().enumerate() {
                fades.step(now + i as i64 * 50_000, full);
                let drawn = fades.opacity(1).unwrap_or(0.0) * 255.0;
                assert!((drawn - byte).abs() <= 1.0, "{name} {i}: {drawn}");
            }
            now += 1_000_000;
        }
    }

    /// The `preview-overlay` trace says whose overlay each fade is (#3146).
    #[test]
    fn a_hover_that_moves_names_both_windows() {
        let full = MotionPolicy::new(MotionLevel::Full, 1.0);
        let mut fades = OverlayFades::default();
        assert_eq!(fades.sync(&[1, 2], &[1], full), [(1, true, 0.0)]);
        fades.step(0, full);
        assert_eq!(fades.step(200_000, full), [(1, true)]);
        let mut started = fades.sync(&[1, 2], &[2], full);
        started.sort_by_key(|(window, ..)| *window);
        assert_eq!(started, [(1, false, 1.0), (2, true, 0.0)]);
        fades.step(300_000, full);
        let mut landed = fades.step(500_000, full);
        landed.sort();
        assert_eq!(landed, [(1, false), (2, true)]);
    }

    #[test]
    fn a_reversed_hover_overlay_fade_starts_from_the_drawn_opacity() {
        let full = MotionPolicy::new(MotionLevel::Full, 1.0);
        let mut fades = OverlayFades::default();
        fades.sync(&[1], &[1], full);
        fades.step(0, full);
        fades.step(100_000, full);
        fades.sync(&[1], &[], full);
        assert_eq!(fades.opacity(1), Some(0.75));
        fades.step(200_000, full);
        fades.step(300_000, full);
        assert_eq!(fades.opacity(1), Some(0.75 * 0.25));
        fades.sync(&[1], &[1], full);
        assert_eq!(fades.opacity(1), Some(0.75 * 0.25));
        // A closed window's overlay goes with it.
        fades.sync(&[], &[], full);
        assert_eq!(fades.opacity(1), None);
        assert!(!fades.moving());
    }

    #[test]
    fn the_hover_overlay_fade_keeps_reduced_motion_off_and_slow_down() {
        for (level, factor, halfway) in [
            (MotionLevel::FadeOnly, 1.0, Some(0.25)),
            (MotionLevel::Full, 2.0, Some(0.5625)),
            (MotionLevel::Off, 1.0, None),
        ] {
            let policy = MotionPolicy::new(level, factor);
            let mut fades = OverlayFades::default();
            fades.sync(&[1], &[1], policy);
            fades.step(0, policy);
            fades.step(1_000_000, policy);
            assert_eq!(fades.opacity(1), Some(1.0));
            fades.sync(&[1], &[], policy);
            fades.step(2_000_000, policy);
            fades.step(2_100_000, policy);
            // Off: gone at once.
            assert_eq!(fades.opacity(1), halfway);
        }
    }

    /// The window of the GNOME 51.2 capture (608x456, run 51723243515) at
    /// 0, 50, 100, 150, 200 and 250 ms onto it and off it:
    /// `_adjustOverlayOffsets` floors the scaled window's growth a side, the
    /// icon and title go down with the bottom edge, the close button out and
    /// up with the top-right corner (3 px and 5 px at rest hovered).
    #[test]
    fn the_hover_chrome_travels_with_the_window_as_gnome_51() {
        let full = MotionPolicy::new(MotionLevel::Full, 1.0);
        let mut travel = HoverTravel::default();
        let mut now = 1_000_000;
        for (hovered, gnome) in [
            (Some(1), [(0, 0), (2, 1), (3, 2), (4, 3), (5, 3), (5, 3)]),
            (None, [(5, 3), (2, 2), (1, 0), (0, 0), (0, 0), (0, 0)]),
        ] {
            travel.sync(&[1], hovered, &[1], full);
            for (i, (dw, dh)) in gnome.into_iter().enumerate() {
                travel.step(now + i as i64 * 50_000, full);
                let drawn = travel.offsets(1, 608, 456, full);
                assert_eq!(drawn, offsets(dw, dh, dh), "{hovered:?} {i}");
            }
            now += 1_000_000;
        }
    }

    /// The chrome's travel measured on GNOME 51.2: the title's and close
    /// button's rectangles at 0, 50, 100, 150, 200 and 250 ms, pointer onto
    /// a preview and off it (`overview-hover-panel.js`), as `[x, y]` of
    /// each (the sizes, 206x34 and 42x42, do not change). The landscape
    /// 608x456 preview is run 51723243515, the portrait 342x532 one run
    /// 51956783548 and the square 456x456 one run 51979835509. The travel is each rectangle's distance from where it
    /// rests, not the formula `preview_hover_travel`: the title goes down
    /// by the window's growth, the close button out and up by it.
    #[test]
    fn the_hover_chrome_travel_matches_the_rectangles_gnome_51_drew() {
        type Series = [[i32; 2]; 6];
        struct Capture {
            name: &'static str,
            size: (i32, i32),
            hovered: bool,
            title: Series,
            close: Series,
        }
        let captures = [
            Capture {
                name: "enter",
                size: (608, 456),
                hovered: true,
                title: [
                    [537, 637],
                    [537, 638],
                    [537, 639],
                    [537, 640],
                    [537, 640],
                    [537, 640],
                ],
                close: [
                    [923, 135],
                    [925, 134],
                    [926, 133],
                    [927, 132],
                    [928, 132],
                    [928, 132],
                ],
            },
            Capture {
                name: "leave",
                size: (608, 456),
                hovered: false,
                title: [
                    [537, 640],
                    [537, 639],
                    [537, 637],
                    [537, 637],
                    [537, 637],
                    [537, 637],
                ],
                close: [
                    [928, 132],
                    [925, 133],
                    [924, 135],
                    [923, 135],
                    [923, 135],
                    [923, 135],
                ],
            },
            Capture {
                name: "enter portrait",
                size: (342, 532),
                hovered: true,
                title: [
                    [537, 675],
                    [537, 677],
                    [537, 678],
                    [537, 679],
                    [537, 680],
                    [537, 680],
                ],
                close: [
                    [790, 97],
                    [791, 95],
                    [792, 94],
                    [793, 93],
                    [793, 92],
                    [793, 92],
                ],
            },
            Capture {
                name: "leave portrait",
                size: (342, 532),
                hovered: false,
                title: [
                    [537, 680],
                    [537, 677],
                    [537, 676],
                    [537, 675],
                    [537, 675],
                    [537, 675],
                ],
                close: [
                    [793, 92],
                    [791, 95],
                    [790, 96],
                    [790, 97],
                    [790, 97],
                    [790, 97],
                ],
            },
            Capture {
                name: "enter square",
                size: (456, 456),
                hovered: true,
                title: [
                    [537, 637],
                    [537, 639],
                    [537, 640],
                    [537, 641],
                    [537, 641],
                    [537, 641],
                ],
                close: [
                    [847, 135],
                    [849, 133],
                    [850, 132],
                    [851, 131],
                    [851, 131],
                    [851, 131],
                ],
            },
            Capture {
                name: "leave square",
                size: (456, 456),
                hovered: false,
                title: [
                    [537, 641],
                    [537, 639],
                    [537, 638],
                    [537, 637],
                    [537, 637],
                    [537, 637],
                ],
                close: [
                    [851, 131],
                    [849, 133],
                    [848, 134],
                    [847, 135],
                    [847, 135],
                    [847, 135],
                ],
            },
        ];
        let full = MotionPolicy::new(MotionLevel::Full, 1.0);
        let mut now = 1_000_000;
        for c in captures {
            // The rest is the first sample going in and the last coming out.
            let rest = if c.hovered { 0 } else { 5 };
            let mut travel = HoverTravel::default();
            if c.hovered {
                travel.sync(&[1], Some(1), &[1], full);
            } else {
                // Start hovered, as GNOME's leave samples do.
                travel.sync(&[1], Some(1), &[1], full);
                travel.step(now, full);
                travel.step(now + 1_000_000, full);
                travel.sync(&[1], None, &[1], full);
                now += 2_000_000;
            }
            for i in 0..6 {
                travel.step(now + i as i64 * 50_000, full);
                let (dw, dh) = (
                    c.close[i][0] - c.close[rest][0],
                    c.close[rest][1] - c.close[i][1],
                );
                let drawn = travel.offsets(1, c.size.0, c.size.1, full);
                assert_eq!(
                    drawn.title,
                    (0, c.title[i][1] - c.title[rest][1]),
                    "{} {i}",
                    c.name
                );
                assert_eq!(drawn.close, (dw, -dh), "{} {i}", c.name);
            }
            now += 1_000_000;
        }
    }

    #[test]
    fn a_reversed_hover_travel_continues_from_the_drawn_place() {
        let full = MotionPolicy::new(MotionLevel::Full, 1.0);
        let mut travel = HoverTravel::default();
        travel.sync(&[1], Some(1), &[1], full);
        travel.step(0, full);
        travel.step(100_000, full);
        let drawn = travel.offsets(1, 608, 456, full);
        assert_eq!(drawn, offsets(3, 2, 2));
        travel.sync(&[1], None, &[1], full);
        assert_eq!(travel.offsets(1, 608, 456, full), drawn);
        travel.step(200_000, full);
        assert_eq!(travel.offsets(1, 608, 456, full), drawn);
        travel.step(400_000, full);
        assert_eq!(travel.offsets(1, 608, 456, full), offsets(0, 0, 0));
    }

    #[test]
    fn the_hover_travel_keeps_reduced_motion_off_and_slow_down() {
        // Halfway through 200 ms, hovering on and then off.
        for (level, factor, on, off) in [
            (MotionLevel::Full, 2.0, offsets(2, 1, 1), offsets(2, 2, 2)),
            (MotionLevel::Off, 1.0, offsets(5, 3, 3), offsets(0, 0, 0)),
            // No travel: the fading title and button stay at the hovered
            // place, the icon (which stays drawn) goes to rest.
            (
                MotionLevel::FadeOnly,
                1.0,
                offsets(5, 3, 3),
                offsets(5, 3, 0),
            ),
        ] {
            let policy = MotionPolicy::new(level, factor);
            let mut travel = HoverTravel::default();
            travel.sync(&[1], Some(1), &[1], policy);
            travel.step(0, policy);
            travel.step(100_000, policy);
            assert_eq!(travel.offsets(1, 608, 456, policy), on, "{level:?} on");
            travel.step(1_000_000, policy);
            travel.sync(&[1], None, &[1], policy);
            travel.step(2_000_000, policy);
            travel.step(2_100_000, policy);
            assert_eq!(travel.offsets(1, 608, 456, policy), off, "{level:?} off");
        }
    }

    /// The compositor holds the hover, and the shell takes input, where the
    /// settled close button is drawn.
    #[test]
    fn the_published_close_button_is_where_it_settles() {
        let published = PreviewInfo {
            window: 1,
            x: 331,
            y: 152,
            width: 618,
            height: 464,
        };
        // Resting at 336,156 608x456: on its corner, 5 px out and 3 up.
        assert_eq!(published.close_button(), (933, 137, 32, 32));
        // Portrait, resting at 400,100 456x608: 3 px out and 5 up.
        let published = PreviewInfo {
            window: 1,
            x: 396,
            y: 95,
            width: 464,
            height: 618,
        };
        assert_eq!(published.close_button(), (843, 79, 32, 32));
    }

    fn offsets(dw: i32, dh: i32, icon: i32) -> Offsets {
        Offsets {
            icon: (0, icon),
            title: (0, dh),
            close: (dw, -dh),
        }
    }
}
