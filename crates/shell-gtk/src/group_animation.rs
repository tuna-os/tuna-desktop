//! Notification group expansion: 200 ms ease-out-quad, clipped to its animated height.
use gtk::prelude::*;
use gtk4 as gtk;
use std::cell::Cell;
use std::rc::Rc;

const GROUP_MS: f64 = 200.0;

fn trace(what: std::fmt::Arguments) {
    if std::env::var_os("TUNA_TRANSIENT_TRACE").is_some() {
        use std::io::Write;
        let line = format!("tuna-shell-gtk: transient message-group {what}\n");
        let _ = std::io::stderr().lock().write_all(line.as_bytes());
    }
}

pub fn height_at(from: f64, to: f64, elapsed_ms: f64, enabled: bool) -> f64 {
    let p = if enabled {
        (elapsed_ms / GROUP_MS).clamp(0.0, 1.0)
    } else {
        1.0
    };
    from + (to - from) * (1.0 - (1.0 - p).powi(2))
}

pub struct Group {
    pub widget: gtk::ScrolledWindow,
    stack: gtk::Stack,
    height: Cell<f64>,
    generation: Cell<u64>,
}
impl Group {
    pub fn new(
        collapsed: &impl IsA<gtk::Widget>,
        expanded: &impl IsA<gtk::Widget>,
        open: bool,
    ) -> Rc<Self> {
        let stack = gtk::Stack::new();
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);
        stack.add_named(collapsed, Some("collapsed"));
        stack.add_named(expanded, Some("expanded"));
        stack.set_visible_child_name(if open { "expanded" } else { "collapsed" });
        let widget = gtk::ScrolledWindow::new();
        widget.set_policy(gtk::PolicyType::Never, gtk::PolicyType::External);
        widget.set_propagate_natural_height(true);
        widget.set_child(Some(&stack));
        widget.set_overflow(gtk::Overflow::Hidden);
        Rc::new(Self {
            widget,
            stack,
            height: Cell::new(-1.0),
            generation: Cell::new(0),
        })
    }
    fn set_height(&self, height: f64) -> i32 {
        let h = height.round().max(1.0) as i32;
        // Keep GTK's min <= max invariant when changing either direction.
        self.widget.set_min_content_height(0);
        self.widget.set_max_content_height(h);
        self.widget.set_min_content_height(h);
        self.height.set(height);
        h
    }
    /// The animation is over: follow the content's natural height again,
    /// so a card expanding inside the group makes it taller.
    fn settle(&self) {
        self.widget.set_min_content_height(-1);
        self.widget.set_max_content_height(-1);
        self.height.set(-1.0);
    }
    pub fn set_expanded(self: &Rc<Self>, open: bool) {
        let from = if self.height.get() < 0.0 {
            f64::from(self.widget.height())
        } else {
            self.height.get()
        };
        // Keyboard focus inside the state being replaced moves into the
        // new one, so Enter (expand) and Escape (collapse) never strand it.
        let focus = self
            .widget
            .root()
            .and_then(|root| root.focus())
            .filter(|focus| focus.is_ancestor(&self.stack));
        self.stack
            .set_visible_child_name(if open { "expanded" } else { "collapsed" });
        let child = self.stack.visible_child().expect("group has both states");
        if focus.is_some() {
            // The collapsed group is itself the focus stop (its top card's
            // Close sits inside it); the expanded one passes focus inward.
            if child.is_focusable() {
                child.grab_focus();
            } else {
                child.child_focus(gtk::DirectionType::TabForward);
            }
        }
        let (_, natural, _, _) =
            child.measure(gtk::Orientation::Vertical, self.widget.width().max(1));
        let to = f64::from(natural);
        // Height growth is motion: fade-only snaps it like off.
        let enabled = crate::motion::current().allows_motion();
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        if !enabled {
            self.set_height(to);
            self.settle();
            trace(format_args!("instant"));
            return;
        }
        let from_h = self.set_height(from);
        let to_h = to.round().max(1.0) as i32;
        trace(format_args!(
            "frame height={from_h} from={from_h} to={to_h}"
        ));
        let traced = Cell::new(Some(from_h));
        let weak = Rc::downgrade(self);
        let started = Cell::new(crate::anim_clock::manual().then(crate::anim_clock::now));
        self.widget.add_tick_callback(move |_, _| {
            let Some(group) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if generation != group.generation.get() {
                return glib::ControlFlow::Break;
            }
            let now = crate::anim_clock::now();
            let start = started.get().unwrap_or_else(|| {
                started.set(Some(now));
                now
            });
            let wall_ms = now.saturating_sub(start).as_secs_f64() * 1000.0;
            let policy = crate::motion::current();
            let enabled = policy.allows_motion();
            // GNOME's slow-down factor stretches the 200 ms ease.
            let elapsed_ms = wall_ms / policy.slowdown();
            let h = group.set_height(height_at(from, to, elapsed_ms, enabled));
            if traced.replace(Some(h)) != Some(h) {
                trace(format_args!("frame height={h} from={from_h} to={to_h}"));
            }
            if !enabled || elapsed_ms >= GROUP_MS {
                group.settle();
                if !enabled {
                    trace(format_args!("instant"));
                } else {
                    trace(format_args!(
                        "settled after {wall_ms:.0} ms of {GROUP_MS:.0} ms"
                    ));
                }
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::height_at;
    use tuna_shell_control::gsettings::derive_motion;

    #[test]
    fn notification_groups_expand_and_collapse_with_200_ms_ease_out_quad() {
        assert_eq!(height_at(100.0, 300.0, 0.0, true), 100.0);
        assert_eq!(height_at(100.0, 300.0, 100.0, true), 250.0);
        assert_eq!(height_at(100.0, 300.0, 200.0, true), 300.0);
        assert_eq!(height_at(300.0, 100.0, 100.0, true), 150.0);
        assert_eq!(height_at(100.0, 300.0, 0.0, false), 300.0);
        // Reduced Motion drops height motion too.
        let reduced = derive_motion(Some(true), Some("reduce"), None);
        assert_eq!(
            height_at(100.0, 300.0, 50.0, reduced.allows_motion()),
            300.0
        );
    }
}
