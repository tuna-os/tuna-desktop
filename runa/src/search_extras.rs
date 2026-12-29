//! What the overview's search lists after the apps besides what programs find: GNOME's system
//! actions and Tuna's layout tours.

use std::cell::RefCell;
use std::collections::HashMap;

use adw::shell;
use rune::*;

use crate::layout_guide::Answer;
use crate::layout_mode::{self, Layout};
use crate::sensors::Follow;
use crate::session::{Cmd, PowerAction, Session};
use crate::system_actions::{self, SystemAction};
use crate::words::tr;

const ICON_POINTS: u32 = 96;
const ICON_SCALE: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Extra {
    System(SystemAction),
    Tour(Layout),
}

pub fn found(s: &Session, query: &str) -> Vec<Extra> {
    let system = system_actions::matching(query, |action| available(s, action));
    let tours = layout_mode::tours_found(query);
    let system = system.into_iter().map(Extra::System);
    system.chain(tours.into_iter().map(Extra::Tour)).collect()
}

fn power_action(action: SystemAction) -> Option<PowerAction> {
    match action {
        SystemAction::PowerOff => Some(PowerAction::PowerOff),
        SystemAction::Restart => Some(PowerAction::Restart),
        SystemAction::LogOut => Some(PowerAction::LogOut),
        SystemAction::Suspend => Some(PowerAction::Suspend),
        _ => None,
    }
}

fn available(s: &Session, action: SystemAction) -> bool {
    match action {
        SystemAction::LockScreen => !s.never_locks,
        SystemAction::SwitchUser => s.switch_user,
        SystemAction::LockOrientation => s.orientation_lock.is_some(),
        SystemAction::Screenshot => true,
        _ => power_action(action).is_some_and(|a| s.power.contains(&a)),
    }
}

impl Extra {
    pub fn title(self, s: &Session) -> String {
        match self {
            Self::System(action) => action.title(s.orientation_lock == Some(true)),
            Self::Tour(layout) => tr(layout.tour_name()),
        }
    }

    pub fn key(self) -> String {
        match self {
            Self::System(action) => format!("system-{action:?}"),
            Self::Tour(layout) => format!("tour-{}", layout.tour_name()),
        }
    }

    fn icon_name(self, s: &Session) -> &'static str {
        match self {
            Self::System(action) => action.icon(s.orientation_lock == Some(true)),
            Self::Tour(layout) => layout.icon(),
        }
    }

    pub fn picture(self, s: &Session) -> Option<Pixels> {
        thread_local! {
            static CACHE: RefCell<HashMap<&'static str, Option<Pixels>>> = RefCell::default();
        }
        let name = self.icon_name(s);
        CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            let draw = || adw::icon::picture(name, ICON_POINTS, ICON_SCALE, shell::overview_text());
            cache.entry(name).or_insert_with(draw).clone()
        })
    }

    pub fn cmds(self, s: &Session) -> Vec<Cmd> {
        let then = |cmd| vec![Cmd::CloseOverview, cmd];
        match self {
            Self::Tour(layout) => then(Cmd::LayoutTour(Answer::Take(layout))),
            Self::System(SystemAction::LockScreen) => then(Cmd::Lock),
            Self::System(SystemAction::SwitchUser) => then(Cmd::SwitchUser),
            Self::System(SystemAction::LockOrientation) => {
                let locked = s.orientation_lock == Some(true);
                then(Cmd::Follow(Follow::Rotation(locked)))
            }
            Self::System(SystemAction::Screenshot) => vec![Cmd::ScreenshotFromOverview],
            Self::System(action) => match power_action(action) {
                Some(power) => then(Cmd::Power(power)),
                None => Vec::new(),
            },
        }
    }
}
