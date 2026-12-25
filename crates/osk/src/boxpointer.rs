//! GNOME 51's BoxPointer open (gnome-shell 51.0 `js/ui/boxpointer.js`
//! `BoxPointer.open`, #501): a menu fades in, rises away from its arrow
//! and grows from 96%, all ease-out quad over 150 ms.
//!
//! The curve and its drawing are shared with the shell's menus
//! (`tuna-shell-gtk`'s `transient.rs`). [`new_popover`] is the popover of
//! a process without the shell's motion code: the login screen's menus
//! and its on-screen keyboard's popups. Reduced Motion keeps the fade
//! alone and animations off opens the menu at once ([`set_motion`]).

use std::cell::Cell;
use std::time::{Duration, Instant};

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use tuna_shell_control::MotionPolicy;

/// `boxpointer.js` POPUP_ANIMATION_TIME.
pub const MENU_MS: f64 = 150.0;
/// `-arrow-rise` of `.popup-menu-boxpointer` (`$base_padding`,
/// `_popovers.scss`): how far a menu rises.
pub const MENU_RISE: f64 = 6.0;
/// `BoxPointer.open` grows a menu from 96%.
pub const MENU_SCALE: f64 = 0.96;

/// The extended-key popup's rise and positioner offset.
pub use tuna_shell_control::{SUBKEYS_OFFSET, SUBKEYS_RISE};
/// The CSS class of the extended-key popup's popover.
pub const SUBKEYS_CLASS: &str = "keyboard-subkeys";

/// One frame of an opening menu. `dy` is for the arrow on top;
/// [`transform`] turns it to the arrow's side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub opacity: f64,
    pub dy: f64,
    pub scale: f64,
}

impl Frame {
    pub const REST: Frame = Frame {
        opacity: 1.0,
        dy: 0.0,
        scale: 1.0,
    };
}

/// `BoxPointer.open` at linear progress `t`; without `motion` (Reduced
/// Motion) only the fade.
pub fn open(t: f64, motion: bool) -> Frame {
    open_rising(t, motion, MENU_RISE)
}

/// [`open`] for a menu whose arrow rises `rise` pixels.
pub fn open_rising(t: f64, motion: bool, rise: f64) -> Frame {
    let left = 1.0 - t.clamp(0.0, 1.0);
    // Clutter's EASE_OUT_QUAD.
    let e = 1.0 - left * left;
    if !motion {
        return Frame {
            opacity: e,
            ..Frame::REST
        };
    }
    Frame {
        opacity: e,
        dy: -rise * (1.0 - e),
        scale: MENU_SCALE + (1.0 - MENU_SCALE) * e,
    }
}

/// How far `popover` rises: the extended-key popup further than a menu.
pub fn rise_of(popover: &impl IsA<gtk::Widget>) -> f64 {
    if popover.has_css_class(SUBKEYS_CLASS) {
        SUBKEYS_RISE
    } else {
        MENU_RISE
    }
}

/// The translation `(dx, dy)` and scale pivot `(cx, cy)` of a menu that
/// stands on `side` of what it belongs to: a menu below its button drops
/// down from it, one above its button or key rises up.
pub fn transform(
    dy: f64,
    side: gtk::PositionType,
    width: i32,
    height: i32,
) -> (f64, f64, f64, f64) {
    let w = f64::from(width);
    let h = f64::from(height);
    match side {
        gtk::PositionType::Top => (0.0, -dy, w / 2.0, h),
        gtk::PositionType::Left => (-dy, 0.0, w, h / 2.0),
        gtk::PositionType::Right => (dy, 0.0, 0.0, h / 2.0),
        _ => (0.0, dy, w / 2.0, 0.0),
    }
}

/// Snapshot `widget`'s `content` risen by `dy` and scaled about its
/// arrow's edge.
pub fn draw(
    snapshot: &gtk::Snapshot,
    widget: &impl IsA<gtk::Widget>,
    side: gtk::PositionType,
    dy: f64,
    scale: f64,
    content: impl FnOnce(&gtk::Snapshot),
) {
    if dy == 0.0 && scale == 1.0 {
        content(snapshot);
        return;
    }
    let (dx, dy, cx, cy) = transform(dy, side, widget.width(), widget.height());
    let scale = scale.max(0.0) as f32;
    let point = |x: f64, y: f64| gtk::graphene::Point::new(x as f32, y as f32);
    snapshot.save();
    snapshot.translate(&point(cx + dx, cy + dy));
    snapshot.scale(scale, scale);
    snapshot.translate(&point(-cx, -cy));
    content(snapshot);
    snapshot.restore();
}

thread_local! {
    static MOTION: Cell<Option<MotionPolicy>> = const { Cell::new(None) };
    static TRACE: Cell<Option<fn(&str)>> = const { Cell::new(None) };
}

/// GNOME's motion policy for [`new_popover`]'s menus, from their next
/// open on; full motion until it is set.
pub fn set_motion(policy: MotionPolicy) {
    MOTION.with(|m| m.set(Some(policy)));
}

/// Report each open and its frames to `trace` (proofs).
pub fn set_trace(trace: fn(&str)) {
    TRACE.with(|t| t.set(Some(trace)));
}

fn trace(line: std::fmt::Arguments) {
    if let Some(trace) = TRACE.with(Cell::get) {
        trace(&line.to_string());
    }
}

mod imp {
    use super::*;

    pub struct BoxPointerPopover {
        pub frame: Cell<Frame>,
        /// Counts opens and closes: a tick of an earlier open stops.
        pub generation: Cell<u64>,
    }

    impl Default for BoxPointerPopover {
        fn default() -> Self {
            Self {
                frame: Cell::new(Frame::REST),
                generation: Cell::new(0),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for BoxPointerPopover {
        const NAME: &'static str = "TunaBoxPointerPopover";
        type Type = super::BoxPointerPopover;
        type ParentType = gtk::Popover;
    }

    impl ObjectImpl for BoxPointerPopover {}

    impl WidgetImpl for BoxPointerPopover {
        fn map(&self) {
            self.parent_map();
            self.obj().play_open();
        }

        fn unmap(&self) {
            self.generation.set(self.generation.get().wrapping_add(1));
            self.parent_unmap();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let frame = self.frame.get();
            let popover = self.obj();
            draw(
                snapshot,
                &*popover,
                popover.side(),
                frame.dy,
                frame.scale,
                |snapshot| self.parent_snapshot(snapshot),
            );
        }
    }

    impl PopoverImpl for BoxPointerPopover {}
}

glib::wrapper! {
    /// A popover that opens as GNOME's BoxPointer does.
    pub struct BoxPointerPopover(ObjectSubclass<imp::BoxPointerPopover>)
        @extends gtk::Popover, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget,
            gtk::Native, gtk::ShortcutManager;
}

/// A popover that opens as GNOME's BoxPointer, to use as any other.
pub fn new_popover() -> gtk::Popover {
    glib::Object::new::<BoxPointerPopover>().upcast()
}

impl BoxPointerPopover {
    /// The side of its button the menu stands on. GTK flips a popover
    /// that does not fit (the login screen's bottom buttons) without
    /// changing its `position`; the popup's own anchor tells.
    fn side(&self) -> gtk::PositionType {
        use gtk::gdk::Gravity;
        let anchor = self
            .surface()
            .and_downcast::<gtk::gdk::Popup>()
            .map(|popup| popup.surface_anchor());
        match (self.position(), anchor) {
            (
                gtk::PositionType::Top | gtk::PositionType::Bottom,
                Some(Gravity::South | Gravity::SouthWest | Gravity::SouthEast),
            ) => gtk::PositionType::Top,
            (
                gtk::PositionType::Top | gtk::PositionType::Bottom,
                Some(Gravity::North | Gravity::NorthWest | Gravity::NorthEast),
            ) => gtk::PositionType::Bottom,
            (position, _) => position,
        }
    }

    fn show_frame(&self, frame: Frame) {
        if self.imp().frame.replace(frame) != frame || self.opacity() != frame.opacity {
            self.set_opacity(frame.opacity);
            self.queue_draw();
        }
        let (dx, dy, _, _) = transform(frame.dy, self.side(), 0, 0);
        trace(format_args!(
            "frame opacity={:.4} dx={dx:.2} dy={dy:.2} scale={:.4}",
            frame.opacity, frame.scale
        ));
    }

    /// `BoxPointer.open` on every map.
    fn play_open(&self) {
        let generation = self.imp().generation.get().wrapping_add(1);
        self.imp().generation.set(generation);
        let policy = MOTION.with(Cell::get).unwrap_or_default();
        let motion = policy.allows_motion();
        let duration = Duration::from_secs_f64(policy.adjust_ms(MENU_MS) / 1000.0);
        trace(format_args!("open motion={motion}"));
        let rise = rise_of(self);
        if duration.is_zero() {
            self.show_frame(Frame::REST);
            trace(format_args!("instant"));
            return;
        }
        self.show_frame(open_rising(0.0, motion, rise));
        // The clock starts with the first frame, as Clutter's does.
        let started = Cell::new(None);
        self.add_tick_callback(move |popover, _| {
            if popover.imp().generation.get() != generation {
                return glib::ControlFlow::Break;
            }
            let now = Instant::now();
            let start = started.get().unwrap_or(now);
            started.set(Some(start));
            let elapsed = now.duration_since(start);
            let t = elapsed.as_secs_f64() / duration.as_secs_f64();
            popover.show_frame(open_rising(t, motion, rise));
            if t < 1.0 {
                return glib::ControlFlow::Continue;
            }
            trace(format_args!(
                "settled ms={:.0} of={:.0}",
                elapsed.as_secs_f64() * 1000.0,
                duration.as_secs_f64() * 1000.0
            ));
            glib::ControlFlow::Break
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_menus_follow_gnome_51_boxpointer_open() {
        let start = open(0.0, true);
        assert_eq!((start.opacity, start.dy, start.scale), (0.0, -6.0, 0.96));
        // Ease-out quad: three quarters there at half time.
        let mid = open(0.5, true);
        assert!((mid.opacity - 0.75).abs() < 1e-9);
        assert!((mid.dy + 1.5).abs() < 1e-9);
        assert!((mid.scale - 0.99).abs() < 1e-9);
        assert_eq!(open(1.0, true), Frame::REST);
        assert_eq!(open(7.0, true), Frame::REST);
    }

    #[test]
    fn reduced_motion_keeps_only_the_login_menus_fade() {
        let mid = open(0.5, false);
        assert_eq!((mid.dy, mid.scale), (0.0, 1.0));
        assert!((mid.opacity - 0.75).abs() < 1e-9);
    }
}
