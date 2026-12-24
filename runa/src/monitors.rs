//! Super+P: how the monitors are used together. The compositor says what there is to choose from
//! and does it.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::icon::symbolic;
use adw::shell;
use rune::*;
use tuna_shell_control::MonitorSwitchConfig;

use crate::input::Request;
use crate::input_views::{self, Chooser};
use crate::monitor_switch_rules::{self as rules, Item};
use crate::picking::Picking;
use crate::session::{Cmd, Session};
use crate::words::{tr, tr_or};

/// The namespace the GTK shell gives it too.
pub const NAMESPACE: &str = "tuna-monitor-switch";
const ICON: f32 = 96.0;
/// Around the card, for its shadow.
const AROUND: f32 = 16.0;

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

pub struct Monitors {
    known: Cell<Known>,
    items: RefCell<Vec<Item>>,
    picking: Rc<Picking>,
}

impl Monitors {
    pub fn new(
        choose: impl Fn(MonitorSwitchConfig) + 'static,
        changed: impl Fn() + 'static,
    ) -> Rc<Self> {
        Rc::new_cyclic(|own: &Weak<Self>| {
            let own = own.clone();
            let picked = move |at: usize| {
                let item = own.upgrade().and_then(|m| {
                    let items = m.items.borrow();
                    items.get(at).map(|i| i.config)
                });
                item.into_iter().for_each(&choose);
            };
            Self {
                known: Cell::default(),
                items: RefCell::default(),
                picking: Picking::new(picked, changed),
            }
        })
    }

    pub fn choice(&self) -> Option<Choice> {
        self.picking.now().map(|now| Choice {
            items: self.items.borrow().clone(),
            chosen: now.chosen,
            shown: now.shown,
            number: now.number,
        })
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
            self.picking.end();
        }
    }

    /// The key was pressed with these modifiers.
    pub fn press(&self, mods: u32) {
        let known = self.known.get();
        if self.picking.step(false) || !known.can_switch {
            return;
        }
        let items = rules::items(known.has_builtin);
        let first = rules::initial_selection(known.current, items.len());
        let count = items.len();
        *self.items.borrow_mut() = items;
        self.picking.open(count, first, mods);
    }

    pub fn ask(&self, request: Request) {
        self.picking.ask(request);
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
