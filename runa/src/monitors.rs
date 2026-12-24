//! Super+P: how the monitors are used together. The compositor says what there is to choose from
//! and does it.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::icon::symbolic;
use adw::shell;
use rune::*;
use tuna_shell_control::MonitorSwitchConfig;

use crate::input::Request;
use crate::input_source_policy::{NO_MODS_TIMEOUT, POPUP_DELAY, primary_modifier, released};
use crate::input_views::{self, Chooser};
use crate::monitor_switch_rules::{self as rules, Item};
use crate::session::{Cmd, Session};
use crate::words::{tr, tr_or};

/// The namespace the GTK shell gives it too.
pub const NAMESPACE: &str = "tuna-monitor-switch";
const ICON: f32 = 96.0;
/// Around the card, for its shadow.
const AROUND: f32 = 16.0;
/// How long after the popup has the keyboard its modifiers are known.
const MODIFIERS_KNOWN: Duration = Duration::from_millis(30);

/// The popup, while it is up.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub items: Vec<Item>,
    pub chosen: usize,
    /// It has the keyboard before it is seen, so that a quick press shows nothing.
    pub shown: bool,
    /// Another one each time it comes up.
    pub number: u32,
}

/// What the compositor said last.
#[derive(Clone, Copy, Default)]
struct Known {
    can_switch: bool,
    has_builtin: bool,
    current: Option<MonitorSwitchConfig>,
}

struct Open {
    choice: Choice,
    /// The modifier that ends it when it is let go.
    mask: u32,
    focused: bool,
    held: u32,
}

pub struct Monitors {
    known: Cell<Known>,
    open: RefCell<Option<Open>>,
    number: Cell<u32>,
    /// Counts what puts off the choice that comes by itself.
    waits: Cell<u32>,
    choose: Box<dyn Fn(MonitorSwitchConfig)>,
    changed: Box<dyn Fn()>,
    own: Weak<Self>,
}

impl Monitors {
    pub fn new(
        choose: impl Fn(MonitorSwitchConfig) + 'static,
        changed: impl Fn() + 'static,
    ) -> Rc<Self> {
        Rc::new_cyclic(|own| Self {
            known: Cell::default(),
            open: RefCell::default(),
            number: Cell::default(),
            waits: Cell::default(),
            choose: Box::new(choose),
            changed: Box::new(changed),
            own: own.clone(),
        })
    }

    pub fn choice(&self) -> Option<Choice> {
        self.open.borrow().as_ref().map(|o| o.choice.clone())
    }

    pub fn follow(
        &self,
        can_switch: bool,
        has_builtin: bool,
        current: Option<MonitorSwitchConfig>,
    ) {
        self.known.set(Known {
            can_switch,
            has_builtin,
            current,
        });
        if !can_switch {
            // The monitor that made it possible went away.
            self.end();
        }
    }

    /// The key was pressed with these modifiers.
    pub fn press(&self, mods: u32) {
        if self.open.borrow().is_some() {
            return self.step(false);
        }
        let known = self.known.get();
        if !known.can_switch {
            return;
        }
        let items = rules::items(known.has_builtin);
        let number = self.number.get().wrapping_add(1);
        self.number.set(number);
        let mask = primary_modifier(mods);
        *self.open.borrow_mut() = Some(Open {
            choice: Choice {
                chosen: rules::initial_selection(known.current, items.len()),
                items,
                shown: false,
                number,
            },
            mask,
            focused: false,
            held: 0,
        });
        self.after(POPUP_DELAY, move |m| {
            if let Some(o) = &mut *m.open.borrow_mut()
                && o.choice.number == number
            {
                o.choice.shown = true;
            }
            (m.changed)();
        });
        if mask == 0 {
            self.wait();
        }
        (self.changed)();
    }

    fn after(&self, wait: Duration, f: impl FnOnce(&Self) + 'static) {
        let own = self.own.clone();
        // `timeout_add_local` would use the default context, also in a test that has its own.
        glib::MainContext::ref_thread_default().spawn_local(async move {
            glib::timeout_future(wait).await;
            if let Some(m) = own.upgrade() {
                f(&m);
            }
        });
    }

    /// Without a modifier to let go of, it chooses by itself after a while.
    fn wait(&self) {
        let (count, number) = (self.waits.get().wrapping_add(1), self.number.get());
        self.waits.set(count);
        self.after(NO_MODS_TIMEOUT, move |m| {
            if m.waits.get() == count && m.number.get() == number {
                m.pick();
            }
        });
    }

    fn step(&self, backward: bool) {
        let mask = match &mut *self.open.borrow_mut() {
            Some(o) => {
                let c = &mut o.choice;
                c.chosen = rules::step(c.chosen, c.items.len(), backward);
                c.shown = true;
                o.mask
            }
            None => return,
        };
        if mask == 0 {
            self.wait();
        }
        (self.changed)();
    }

    /// Picks when the modifier has been let go, which may have been before the popup had the
    /// keyboard.
    fn check(&self, number: u32) {
        let let_go =
            self.open.borrow().as_ref().is_some_and(|o| {
                o.choice.number == number && o.focused && released(o.mask, o.held)
            });
        if let_go {
            self.pick();
        }
    }

    fn pick(&self) {
        let open = self.open.borrow_mut().take();
        if let Some(Open { choice, .. }) = open {
            (self.choose)(choice.items[choice.chosen].config);
            (self.changed)();
        }
    }

    fn end(&self) {
        if self.open.borrow_mut().take().is_some() {
            (self.changed)();
        }
    }

    pub fn ask(&self, request: Request) {
        match request {
            Request::Focused(mods) => {
                if let Some(o) = &mut *self.open.borrow_mut() {
                    (o.focused, o.held) = (true, mods);
                }
                let number = self.number.get();
                self.after(MODIFIERS_KNOWN, move |m| m.check(number));
            }
            Request::Held(mods) => {
                let mask = self.open.borrow_mut().as_mut().map(|o| {
                    o.held = mods;
                    o.mask
                });
                match mask {
                    Some(0) => self.wait(),
                    Some(_) => self.check(self.number.get()),
                    None => {}
                }
            }
            Request::Step(backward) => self.step(backward),
            Request::Choose(index) => {
                let there = match &mut *self.open.borrow_mut() {
                    Some(o) if index < o.choice.items.len() => {
                        o.choice.chosen = index;
                        true
                    }
                    _ => false,
                };
                if there {
                    self.pick();
                }
            }
            Request::Pick => self.pick(),
            Request::Cancel => self.end(),
            _ => {}
        }
    }
}

pub fn height() -> f32 {
    // The card's border and padding.
    input_views::item_height(ICON) + 2.0 * (13.0 + AROUND)
}

pub fn chooser(cmds: crate::session::Cmds) -> Chooser {
    let number = |s: &Session| s.monitors.as_ref().map(|c| c.number);
    Chooser::of(cmds, Cmd::Monitors, number)
}

pub fn view(c: &Chooser, cx: &mut Cx<Chooser>) -> El {
    shell::focus_ring(cx);
    let shown = c.session.monitors.as_ref().filter(|c| c.shown);
    let Some(choice) = shown else {
        return el();
    };
    let cells = choice.items.iter().enumerate().map(|(i, item)| {
        let icon = symbolic(item.icon, ICON, shell::tint(1.0));
        let key = format!("monitors-{i}");
        input_views::item(&key, &tr(item.label), icon, i == choice.chosen)
            .on_press(move |c: &mut Chooser| c.ask(Request::Choose(i)))
    });
    let card = shell::switcher()
        .key("monitors")
        .role("listbox")
        .label(tr_or("Switch monitor", "Switch Monitor"))
        .hit()
        .child(row().gap(shell::SWITCHER_GAP).children(cells));
    row()
        .w_full()
        .h_full()
        .padding(AROUND)
        .justify_center()
        .child(card)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::MOD_LOGO;

    type Chosen = Rc<RefCell<Vec<MonitorSwitchConfig>>>;

    /// With a main context of its own: timers left in the default one would run on the thread of
    /// another test.
    fn with(test: impl FnOnce(Rc<Monitors>, Chosen)) {
        let context = glib::MainContext::new();
        let run = || {
            let chosen = Chosen::default();
            let list = chosen.clone();
            let m = Monitors::new(move |c| list.borrow_mut().push(c), || {});
            test(m, chosen);
        };
        context.with_thread_default(run).unwrap();
    }

    #[test]
    fn one_monitor_has_nothing_to_switch() {
        with(|m, chosen| {
            m.press(MOD_LOGO);
            assert!(m.choice().is_none());
            m.follow(true, true, Some(MonitorSwitchConfig::AllMirror));
            m.press(MOD_LOGO);
            // The one after what is in force.
            assert_eq!(m.choice().unwrap().chosen, 1);
            m.follow(false, true, None);
            assert!(m.choice().is_none());
            assert!(chosen.borrow().is_empty());
        });
    }

    #[test]
    fn letting_go_of_the_modifier_chooses() {
        with(|m, chosen| {
            m.follow(true, false, Some(MonitorSwitchConfig::AllMirror));
            m.press(MOD_LOGO);
            m.press(MOD_LOGO);
            assert_eq!(m.choice().unwrap().chosen, 0);
            m.ask(Request::Focused(MOD_LOGO));
            m.ask(Request::Held(MOD_LOGO));
            assert!(chosen.borrow().is_empty());
            m.ask(Request::Held(0));
            assert_eq!(*chosen.borrow(), [MonitorSwitchConfig::AllMirror]);
            assert!(m.choice().is_none());
        });
    }

    #[test]
    fn escape_changes_nothing_and_a_click_chooses() {
        with(|m, chosen| {
            m.follow(true, true, None);
            m.press(MOD_LOGO);
            m.ask(Request::Cancel);
            assert!(m.choice().is_none() && chosen.borrow().is_empty());
            m.press(MOD_LOGO);
            m.ask(Request::Choose(9));
            assert!(m.choice().is_some());
            m.ask(Request::Choose(2));
            assert_eq!(*chosen.borrow(), [MonitorSwitchConfig::External]);
        });
    }
}
