//! Ctrl+Alt+Tab: which part of the shell the keyboard goes to (GNOME's `CtrlAltTabPopup`).

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use adw::icon::symbolic;
use adw::shell;
use rune::edit::{Key, KeyEvent};
use rune::*;
use tuna_shell_control::{MOD_ALT, MOD_CTRL};

use crate::input::Request;
use crate::input_source_policy::initial_selection;
use crate::input_views::{self, Chooser};
use crate::picking::Picking;
use crate::session::{Cmd, Session};
use crate::words::{later, tr};

/// `POPUP_APPICON_SIZE`.
const ICON: f32 = 96.0;
/// Around the card, for its shadow.
const AROUND: f32 = 16.0;

/// What GNOME registers with its `CtrlAltTabManager`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The user's own.
    Windows,
    TopBar,
    /// The overview's, or the dock.
    Dash,
    // What follows is in the overview.
    Apps,
    Previews,
    Search,
}

impl Part {
    /// What there is to choose from, in GNOME's order (`CtrlAltTabManager._sortItems`). Dash to Dock
    /// adds its dock.
    pub fn all(overview: bool, dock: bool) -> &'static [Self] {
        match overview {
            true => &[
                Self::TopBar,
                Self::Dash,
                Self::Apps,
                Self::Previews,
                Self::Search,
            ],
            false if dock => &[Self::Windows, Self::TopBar, Self::Dash],
            false => &[Self::Windows, Self::TopBar],
        }
    }

    pub fn name(self) -> String {
        tr(match self {
            Self::Windows | Self::Previews => later("Windows"),
            Self::TopBar => later("Top Bar"),
            Self::Dash => later("Dash"),
            Self::Apps => later("Apps"),
            Self::Search => later("Search"),
        })
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Windows | Self::Previews => "shell-focus-windows-symbolic",
            Self::TopBar => "shell-focus-top-bar-symbolic",
            Self::Dash => "shell-focus-dash-symbolic",
            Self::Apps => "shell-focus-app-grid-symbolic",
            Self::Search => "shell-focus-search-symbolic",
        }
    }
}

/// The popup, while it is up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Choice {
    pub parts: &'static [Part],
    pub chosen: usize,
    pub shown: bool,
    pub number: u32,
}

pub struct Parts {
    parts: RefCell<&'static [Part]>,
    picking: Rc<Picking>,
}

impl Parts {
    pub fn new(choose: impl Fn(Part) + 'static, changed: impl Fn() + 'static) -> Rc<Self> {
        Rc::new_cyclic(|own: &Weak<Self>| {
            let own = own.clone();
            let picked = move |at: usize| {
                let part = own
                    .upgrade()
                    .and_then(|p| p.parts.borrow().get(at).copied());
                part.into_iter().for_each(&choose);
            };
            Self {
                parts: RefCell::default(),
                picking: Picking::new(picked, changed),
            }
        })
    }

    pub fn choice(&self) -> Option<Choice> {
        self.picking.now().map(|now| Choice {
            parts: *self.parts.borrow(),
            chosen: now.chosen,
            shown: now.shown,
            number: now.number,
        })
    }

    /// The key was pressed with these modifiers.
    pub fn press(&self, parts: &'static [Part], backward: bool, mods: u32) {
        if self.picking.step(backward) {
            return;
        }
        *self.parts.borrow_mut() = parts;
        let first = initial_selection(parts.len(), backward);
        self.picking.open(parts.len(), first, mods);
    }

    pub fn ask(&self, request: Request) {
        self.picking.ask(request);
    }

    pub fn end(&self) {
        self.picking.end();
    }
}

pub fn height() -> f32 {
    // The card's border and padding, without the space above the name.
    input_views::item_height(ICON) - 6.0 + 2.0 * (13.0 + AROUND)
}

pub fn chooser(cmds: crate::session::Cmds) -> Chooser {
    let number = |s: &Session| s.parts.map(|c| c.number);
    Chooser::of(cmds, Cmd::Parts, number)
}

pub fn key(c: &mut Chooser, key: &KeyEvent, tx: &mut Tx) -> bool {
    // The key itself, should it come here: any other Tab closes the popup.
    let held = input_views::held(key.mods);
    if key.key == Key::Tab && held & (MOD_CTRL | MOD_ALT) == MOD_CTRL | MOD_ALT {
        c.ask(Request::Step(key.mods.shift));
        return true;
    }
    input_views::switcher_key(c, key, tx)
}

pub fn view(c: &Chooser, cx: &mut Cx<Chooser>) -> El {
    shell::focus_ring(cx);
    let Some(choice) = c.session.parts.filter(|c| c.shown) else {
        return el();
    };
    let cells = choice.parts.iter().enumerate().map(|(i, part)| {
        let icon = symbolic(part.icon(), ICON, shell::tint(1.0));
        let key = format!("part-{i}");
        input_views::item(&key, &part.name(), icon, i == choice.chosen)
            .gap(0.0)
            .on_press(move |c: &mut Chooser| c.ask(Request::Choose(i)))
    });
    let card = shell::switcher()
        .key("parts")
        .role("listbox")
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

    type Chosen = Rc<RefCell<Vec<Part>>>;

    fn with(test: impl FnOnce(Rc<Parts>, Chosen)) {
        let context = glib::MainContext::new();
        let run = || {
            let chosen = Chosen::default();
            let list = chosen.clone();
            let p = Parts::new(move |c| list.borrow_mut().push(c), || {});
            test(p, chosen);
        };
        context.with_thread_default(run).unwrap();
    }

    #[test]
    fn a_quick_press_goes_to_the_bar_or_the_dash() {
        with(|p, chosen| {
            for overview in [false, true] {
                p.press(Part::all(overview, false), false, MOD_CTRL | MOD_ALT);
                p.ask(Request::Focused(MOD_CTRL | MOD_ALT));
                // Alt is what counts.
                p.ask(Request::Held(MOD_ALT));
                assert!(p.choice().is_some());
                p.ask(Request::Held(0));
                assert!(p.choice().is_none());
            }
            assert_eq!(*chosen.borrow(), [Part::TopBar, Part::Dash]);
        });
    }

    #[test]
    fn a_dock_is_the_last_of_them() {
        with(|p, chosen| {
            p.press(Part::all(false, true), true, MOD_CTRL | MOD_ALT);
            p.ask(Request::Focused(MOD_CTRL | MOD_ALT));
            p.ask(Request::Held(0));
            assert_eq!(*chosen.borrow(), [Part::Dash]);
        });
    }

    #[test]
    fn it_goes_around_and_escape_changes_nothing() {
        with(|p, chosen| {
            let mods = MOD_CTRL | MOD_ALT;
            let all = Part::all(true, true);
            p.press(all, true, mods);
            let at = |p: &Parts| p.choice().map(|c| c.parts[c.chosen]);
            assert_eq!(at(&p), Some(Part::Search));
            p.press(all, false, mods);
            assert_eq!(at(&p), Some(Part::TopBar));
            assert!(p.choice().unwrap().shown);
            p.ask(Request::Step(true));
            p.ask(Request::Step(true));
            assert_eq!(at(&p), Some(Part::Previews));
            p.ask(Request::Cancel);
            assert!(p.choice().is_none() && chosen.borrow().is_empty());
        });
    }
}
