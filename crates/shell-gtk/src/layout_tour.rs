//! The hands-on tour of a window layout (#2015): what it asks for, step by
//! step, where it is practised, and whether it was offered yet. It draws
//! nothing and touches no window itself. Its owner (`layout_tour_window`)
//! feeds a [`Guide`] what the compositor reports, does what the guide asks
//! ([`Request`]) and shows [`Guide::step`] and [`Guide::prompt`].
//!
//! The tour practises on two windows of its own on an empty workspace, so
//! its steps need not touch the user's windows. With no empty workspace it
//! runs on the open windows.
//!
//! Scrolling and Mosaic have a tour each. The user starts one from the Window
//! Layout menu, from the keyboard shortcuts overlay, or from the one offer
//! made when they first turn that layout on. The whole tour offers each
//! layout's part in turn, so none starts without being chosen.

use std::cell::{Cell, RefCell};

use gio::prelude::*;
use tuna_shell_control::{features, Feature, FeatureBody};

use crate::layout_mode::{self, Layout};
use crate::shell_dbus::parse_accelerator;
use crate::shortcuts_overlay::{key_caps, Category, Entry};

/// The value of an offer key before the tour was offered.
const NOT_OFFERED: &str = "not-offered";
/// Offered, and not answered (yet).
const OFFERED: &str = "offered";

/// The user's answer to the offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// "Take the tour".
    Tour,
    /// "Skip".
    Skip,
}

impl Answer {
    fn nick(self) -> &'static str {
        match self {
            Self::Tour => "tour",
            Self::Skip => "skip",
        }
    }
}

/// `layout`'s offer key in `org.tuna.shell.wm`; the welcome dialog offers
/// the whole tour, which Windowed's is.
fn offer_key(layout: Layout) -> Option<&'static str> {
    match layout {
        Layout::Windowed => None,
        Layout::Mosaic => Some("mosaic-tour-offer"),
        Layout::Scrolling => Some("scrolling-tour-offer"),
    }
}

/// [`offer_key`], when the installed schema has it.
fn installed_key(settings: &gio::Settings, layout: Layout) -> Option<&'static str> {
    offer_key(layout).filter(|key| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(key))
    })
}

/// Whether to offer `layout`'s tour now that the user turned it on: true
/// once per layout. The offer is remembered before it is shown, so one left
/// unanswered does not come back; one that cannot be remembered is not made.
pub fn take_offer(settings: &gio::Settings, layout: Layout) -> bool {
    installed_key(settings, layout).is_some_and(|key| {
        settings.string(key) == NOT_OFFERED && settings.set_string(key, OFFERED).is_ok()
    })
}

/// Remember the user's answer to `layout`'s offer.
pub fn remember_answer(settings: &gio::Settings, layout: Layout, answer: Answer) {
    if let Some(key) = installed_key(settings, layout) {
        if let Err(error) = settings.set_string(key, answer.nick()) {
            eprintln!("{}: saving {key} failed: {error}", crate::NAME);
        }
    }
}

/// Whether an offer may show at all: not over the welcome dialog, and only in
/// a user's session (`XDG_SESSION_CLASS`, where unset means a user's).
pub fn may_offer(welcome_up: bool, session_class: Option<&str>) -> bool {
    !welcome_up && session_class.is_none_or(|class| class.starts_with("user"))
}

/// Something the compositor reports the user did, as the named features
/// `layout_event` (scroll mode) and `mosaic_event` in `Handled::Feature`.
/// `LayoutLeft` is what the last step asks for, and it ends the tour of that
/// layout at any other.
pub use tuna_shell_control::features::layout_event::LayoutEvent as Event;
pub use tuna_shell_control::features::mosaic_event::MosaicEvent;

/// What the shell itself sees the user do in the desktop part. A menu counts
/// once it closes, so the card does not go on underneath it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopEvent {
    OverviewOpened,
    AppsShown,
    CalendarClosed,
    QuickSettingsClosed,
}

/// An event of a part of the tour; each part takes only its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reported {
    Desktop(DesktopEvent),
    Scrolling(Event),
    Mosaic(MosaicEvent),
}

impl From<DesktopEvent> for Reported {
    fn from(event: DesktopEvent) -> Self {
        Self::Desktop(event)
    }
}

impl From<Event> for Reported {
    fn from(event: Event) -> Self {
        Self::Scrolling(event)
    }
}

impl From<MosaicEvent> for Reported {
    fn from(event: MosaicEvent) -> Self {
        Self::Mosaic(event)
    }
}

impl Reported {
    /// Whether this says `layout` was left.
    fn left(self, layout: Layout) -> bool {
        match layout {
            Layout::Windowed => false,
            Layout::Mosaic => self == MosaicEvent::LayoutLeft.into(),
            Layout::Scrolling => self == Event::LayoutLeft.into(),
        }
    }
}

/// The event in a named feature's frame; `None` for another feature, and for
/// a body that cannot be decoded, which is logged.
pub fn event(name: &str, body: &FeatureBody) -> Option<Reported> {
    fn decode<F: Feature + Into<Reported>>(body: &FeatureBody) -> Option<Reported> {
        features::decode::<F>(body)
            .inspect_err(|e| eprintln!("{}: {} not understood: {e}", crate::NAME, F::NAME))
            .ok()
            .map(Into::into)
    }
    match name {
        Event::NAME => decode::<Event>(body),
        MosaicEvent::NAME => decode::<MosaicEvent>(body),
        _ => None,
    }
}

/// Scroll mode's touchpad swipes, as `org.tuna.shell.strip` sets them. They
/// differ from GNOME's: in scroll mode three fingers move the strip and switch
/// workspaces up and down. "Up" is with natural scrolling, the touchpad's
/// default. The shortcuts overlay lists them too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Swipes {
    /// The fingers that slide the view sideways, if any do.
    strip: Option<u32>,
    /// The fingers that switch workspaces up and down, if any do.
    workspace: Option<u32>,
    gnome_mapping: bool,
}

impl Swipes {
    /// Read them from the `org.tuna.shell.strip` settings; a key an older
    /// schema lacks has its default, as in the compositor.
    pub fn read(strip: Option<&gio::Settings>) -> Self {
        let nick = |key: &str| {
            strip
                .filter(|settings| {
                    settings
                        .settings_schema()
                        .is_some_and(|schema| schema.has_key(key))
                })
                .map(|settings| settings.string(key))
        };
        if nick("touchpad-swipe").as_deref() == Some("gnome") {
            return Self {
                strip: None,
                workspace: None,
                gnome_mapping: true,
            };
        }
        let fingers = |key| match nick(key).as_deref() {
            Some("four") => Some(4),
            Some("disabled") => None,
            _ => Some(3),
        };
        Self {
            strip: fingers("strip-swipe-fingers"),
            workspace: fingers("workspace-swipe-fingers"),
            gnome_mapping: false,
        }
    }

    /// The fingers of each swipe the shortcuts overlay lists in scroll mode,
    /// as the compositor takes them (`SwipeMapping::choose`).
    pub fn listed(self) -> Listed {
        Listed {
            overview: gnome_fingers(self.workspace),
            // Workspaces are stacked: only GNOME's mapping switches them
            // sideways.
            sideways: self.gnome_mapping.then(|| gnome_fingers(self.strip)),
            view: self.strip,
            vertical: self.workspace,
        }
    }

    /// The swipe that makes `event` happen, if one does. A swipe scroll mode
    /// does not take is GNOME's, except that scroll mode has no sideways
    /// workspace swipe: up opens the overview.
    fn hint(self, event: Reported) -> Option<String> {
        let event = match event {
            Reported::Scrolling(event) => event,
            Reported::Desktop(DesktopEvent::OverviewOpened) => {
                return Some("swipe up with three fingers".into());
            }
            _ => return None,
        };
        let (way, fingers) = match event {
            Event::ViewMoved => ("sideways", self.strip?),
            Event::WorkspaceSwitched => match self.workspace {
                Some(fingers) => ("up or down", fingers),
                None if self.gnome_mapping => ("sideways", gnome_fingers(self.strip)),
                None => return None,
            },
            Event::OverviewOpened => ("up", gnome_fingers(self.workspace)),
            _ => return None,
        };
        let fingers = if fingers == 3 { "three" } else { "four" };
        Some(format!("swipe {way} with {fingers} fingers"))
    }
}

/// [`Swipes::listed`]: the fingers of each swipe, `None` where none does it.
#[derive(Clone, Copy, Debug)]
pub struct Listed {
    pub overview: u32,
    /// Switching workspaces sideways.
    pub sideways: Option<u32>,
    /// Sliding the view.
    pub view: Option<u32>,
    /// Switching workspaces up and down.
    pub vertical: Option<u32>,
}

/// The fewest fingers whose swipe is GNOME's when scroll mode has `taken`.
fn gnome_fingers(taken: Option<u32>) -> u32 {
    if taken == Some(3) {
        4
    } else {
        3
    }
}

/// One thing to try.
#[derive(Debug)]
struct Step {
    /// What to do, without the keys.
    ask: &'static str,
    /// The keyboard shortcuts overlay's rows that do it.
    rows: &'static [&'static str],
    /// How to do it with a pointer alone.
    pointer: &'static str,
    /// What is reported once it is done.
    done: Reported,
}

/// The parts of the whole tour, in order. Each layout's is also a tour of
/// its own.
pub const PARTS: [Layout; 3] = [Layout::Windowed, Layout::Scrolling, Layout::Mosaic];

/// The desktop itself, the same in every layout.
const DESKTOP: [Step; 4] = [
    Step {
        ask: "Open the overview, where you see your windows and search",
        rows: &["Show the overview"],
        pointer: "click the workspace pill in the top bar",
        done: Reported::Desktop(DesktopEvent::OverviewOpened),
    },
    Step {
        ask: "Show all your apps",
        rows: &["Show all apps"],
        pointer: "click Show Apps in the overview's dash",
        done: Reported::Desktop(DesktopEvent::AppsShown),
    },
    Step {
        ask: "Look at your notifications and calendar, then close them",
        rows: &["Show the notification list"],
        pointer: "click the clock in the top bar",
        done: Reported::Desktop(DesktopEvent::CalendarClosed),
    },
    Step {
        ask: "Look at Quick Settings, where Window Layout is, then close it",
        rows: &["Open the quick settings menu"],
        pointer: "click the icons at the end of the top bar",
        done: Reported::Desktop(DesktopEvent::QuickSettingsClosed),
    },
];

const SCROLLING: [Step; 12] = [
    Step {
        ask: "Open a window",
        rows: &["Open a new window of the app"],
        pointer: "click an app in the overview",
        done: Reported::Scrolling(Event::WindowOpened),
    },
    Step {
        ask: "Focus the column to the left or right",
        rows: &[
            "Focus the column on the left",
            "Focus the column on the right",
        ],
        pointer: "click a window in it",
        done: Reported::Scrolling(Event::ColumnFocused),
    },
    Step {
        ask: "Move the column left or right",
        rows: &["Move the column left", "Move the column right"],
        pointer: "drag its window's title bar to another gap between columns",
        done: Reported::Scrolling(Event::ColumnMoved),
    },
    Step {
        ask: "Step the column through its widths",
        rows: &["Cycle the column width"],
        pointer: "double-click its window's left or right edge",
        done: Reported::Scrolling(Event::ColumnWidthCycled),
    },
    Step {
        ask: "Make the column a little wider or narrower",
        rows: &["Grow the column", "Shrink the column"],
        pointer: "drag its window's left or right edge",
        done: Reported::Scrolling(Event::ColumnWidthAdjusted),
    },
    Step {
        ask: "Put two windows in one column",
        rows: &[
            "Move the window into or out of the column on the left",
            "Take the next column's top window into this column",
        ],
        pointer: "drag one's title bar to the other's top or bottom edge",
        done: Reported::Scrolling(Event::WindowJoinedColumn),
    },
    Step {
        ask: "Take a window out of the column",
        rows: &["Move the column's bottom window out"],
        pointer: "drag its title bar to a gap between columns",
        done: Reported::Scrolling(Event::WindowLeftColumn),
    },
    Step {
        ask: "Slide the view along the strip",
        rows: &[
            "Slide the view left without moving focus",
            "Slide the view right without moving focus",
        ],
        // A held window leaves the strip, and the rest must overflow for
        // the view to have anywhere to slide. A window that fills the screen
        // would leave no other title bar to hold (#3266).
        pointer: "drag a window's side edge to make it wider, with another window still showing, \
                  then drag that other window's title bar to the left or right edge of the screen",
        done: Reported::Scrolling(Event::ViewMoved),
    },
    Step {
        ask: "Switch to another workspace",
        rows: &[
            "Move to workspace on the left",
            "Move to workspace on the right",
        ],
        pointer: "click one in the overview",
        done: Reported::Scrolling(Event::WorkspaceSwitched),
    },
    Step {
        ask: "Move the window to another workspace",
        rows: &[
            "Move window one workspace to the left",
            "Move window one workspace to the right",
        ],
        pointer: "drag it there in the overview",
        done: Reported::Scrolling(Event::WindowMovedToWorkspace),
    },
    Step {
        ask: "Open the overview",
        rows: &["Show the overview"],
        // The pill is a scrollbar in scroll mode: only the space before it
        // opens the overview.
        pointer: "click the start of the top bar, before the workspace pill",
        done: Reported::Scrolling(Event::OverviewOpened),
    },
    Step {
        ask: "Turn Scrolling off",
        rows: &["Switch between floating and scroll mode"],
        pointer: "choose another layout in Quick Settings, Window Layout",
        done: Reported::Scrolling(Event::LayoutLeft),
    },
];

const MOSAIC: [Step; 5] = [
    Step {
        ask: "Open a window and watch the windows arrange",
        rows: &["Open a new window of the app"],
        pointer: "click an app in the overview",
        done: Reported::Mosaic(MosaicEvent::WindowOpened),
    },
    Step {
        ask: "Close a window",
        rows: &["Close window"],
        pointer: "click the close button in its title bar",
        done: Reported::Mosaic(MosaicEvent::WindowClosed),
    },
    Step {
        ask: "Keep opening windows until one does not fit: it floats over the others, \
              or goes to a workspace of its own",
        rows: &["Open a new window of the app"],
        pointer: "open more apps from the overview",
        done: Reported::Mosaic(MosaicEvent::WindowOverflowed),
    },
    // A pointer's or a finger's drop and a keyboard swap are reported alike.
    Step {
        ask: "Drag or swap a window to a new place",
        rows: &[
            "Swap the window with the one on the left",
            "Swap the window with the one on the right",
            "Swap the window with the one above",
            "Swap the window with the one below",
        ],
        pointer: "drag its title bar",
        done: Reported::Mosaic(MosaicEvent::WindowDropped),
    },
    Step {
        ask: "Turn Mosaic off (the keys switch to Scrolling)",
        rows: &["Switch between floating and scroll mode"],
        pointer: "choose Windowed in Quick Settings, Window Layout",
        done: Reported::Mosaic(MosaicEvent::LayoutLeft),
    },
];

/// A tour under way.
#[derive(Debug)]
pub struct Tour {
    /// The layout it is of.
    layout: Layout,
    /// How many steps it has.
    total: usize,
    /// The steps left, the current one first.
    left: &'static [Step],
}

impl Tour {
    /// `layout`'s part from its first step.
    pub fn new(layout: Layout) -> Self {
        let steps: &'static [Step] = match layout {
            Layout::Windowed => &DESKTOP,
            Layout::Scrolling => &SCROLLING,
            Layout::Mosaic => &MOSAIC,
        };
        Self {
            layout,
            total: steps.len(),
            left: steps,
        }
    }

    /// Whether the current step is to leave the layout.
    fn leaving(&self) -> bool {
        self.left
            .first()
            .is_some_and(|step| step.done.left(self.layout))
    }

    /// Whether the current step is done by `event`.
    fn waits_for(&self, event: Reported) -> bool {
        self.left.first().is_some_and(|step| step.done == event)
    }

    /// Take a compositor event: true when the tour went on to its next step
    /// or ended. It goes on when the event is what the current step waits
    /// for. Leaving the layout ends it at any step: the rest cannot be done.
    pub fn handle(&mut self, event: impl Into<Reported>) -> bool {
        let event = event.into();
        match self.left.split_first() {
            Some((step, rest)) if step.done == event => {
                self.left = rest;
                true
            }
            Some(_) if event.left(self.layout) => {
                self.left = &[];
                true
            }
            _ => false,
        }
    }

    /// The current step's number, from 1, and how many there are.
    pub fn step(&self) -> (usize, usize) {
        let total = self.total;
        ((total - self.left.len() + 1).min(total), total)
    }

    /// Whether the tour is over: every step done, or the layout left.
    pub fn finished(&self) -> bool {
        self.left.is_empty()
    }

    /// Whether the current step asks the user to open the overview from the
    /// top bar's workspace pill.
    pub fn points_at_workspace_pill(&self) -> bool {
        matches!(
            self.left.first().map(|step| step.done),
            Some(Reported::Desktop(DesktopEvent::OverviewOpened))
                | Some(Reported::Scrolling(Event::OverviewOpened))
        )
    }

    /// What to show for the current step: the keys that do it in the
    /// overlay's `entries`, the swipe in `swipes` and the way with a pointer
    /// (read the first two again when a setting changes). A row nothing is
    /// bound to is left out. `None` once the tour is over.
    pub fn prompt(&self, entries: &[Entry], swipes: Swipes) -> Option<String> {
        let step = self.left.first()?;
        // The two chords that join a column do not work from the same side.
        let sides: &[&str] = if step.done == Event::WindowJoinedColumn.into() {
            &[
                " joins the column on the left",
                " takes a window from the column on the right",
            ]
        } else {
            &[]
        };
        let chords: Vec<String> = step
            .rows
            .iter()
            .enumerate()
            .filter_map(|(at, row)| {
                let side = sides.get(at).copied().unwrap_or_default();
                Some(chord(entries, row, self.layout)? + side)
            })
            .collect();
        let or = if sides.is_empty() { " or " } else { ", or " };
        let ways: Vec<String> = [
            (!chords.is_empty()).then(|| fold_arrows(&chords).unwrap_or_else(|| chords.join(or))),
            swipes.hint(step.done),
            Some(step.pointer.to_owned()),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut prompt = format!("{}: {}", step.ask, ways.join("; or "));
        if step.done == MosaicEvent::WindowDropped.into() && !chords.is_empty() {
            prompt.push_str(&self.way_to_a_tile(entries));
        }
        Some(prompt)
    }

    /// The step before leaves the focus on the window that did not fit, where
    /// the swap keys do nothing, and with `new-workspace` overflow the view on
    /// that window's workspace: the keys back to a tiled one.
    fn way_to_a_tile(&self, entries: &[Entry]) -> String {
        let keys = |rows: &[&str]| {
            let chords: Vec<String> = rows
                .iter()
                .filter_map(|row| chord(entries, row, self.layout))
                .collect();
            (!chords.is_empty())
                .then(|| fold_arrows(&chords).unwrap_or_else(|| chords.join(" or ")))
        };
        let mut way = String::new();
        if let Some(focus) = keys(&[
            "Focus the window on the left",
            "Focus the window on the right",
            "Focus the window above",
            "Focus the window below",
        ]) {
            way = format!(". To swap by keyboard, focus a tiled window first: {focus}");
        }
        if let Some(back) = keys(&["Move to workspace on the left"]) {
            way.push_str(&format!(
                ". If the window that did not fit took you to another workspace, \
                 go back before that: {back}"
            ));
        }
        way
    }
}

/// What a layout's tour and its offer say.
pub struct Words {
    /// The heading, which is also the surface's accessible name.
    pub title: &'static str,
    /// The Skip button's accessible name.
    pub skip: &'static str,
    /// What the offer asks.
    pub offer: &'static str,
    /// The accessible name of the offer's "Take the tour" button.
    pub take: &'static str,
    /// The note with no empty workspace to practise on.
    pub own_windows: &'static str,
    /// The note otherwise.
    pub practice_windows: &'static str,
}

pub const WHOLE_TOUR: &str = "Tuna Tour";
/// Offers the next part of the whole tour.
pub const SKIP_PART: &str = "Skip This Part";

/// What the card says of where the tour is: the step, and in the whole tour
/// the part it is in.
pub fn progress(
    layout: Layout,
    part: Option<(usize, usize)>,
    (step, total): (usize, usize),
) -> String {
    let Some((part, parts)) = part else {
        return format!("Step {step} of {total}");
    };
    format!(
        "{}, step {step} of {total}",
        part_name(layout, (part, parts))
    )
}

/// Which of the whole tour's parts `layout`'s is, for its offer and its steps.
pub fn part_name(layout: Layout, (part, parts): (usize, usize)) -> String {
    let name = match layout {
        Layout::Windowed => "Desktop",
        layout => layout.label(),
    };
    format!("Part {part} of {parts}: {name}")
}

pub fn words(layout: Layout) -> Words {
    match layout {
        Layout::Mosaic => Words {
            title: "Mosaic Tour",
            skip: "Skip the Mosaic Tour",
            offer: "Would you like a short tour of Mosaic?",
            take: "Start the Mosaic Tour",
            own_windows: "The Mosaic tour uses your own open windows.",
            practice_windows: "The Mosaic tour opens two practice windows on an empty workspace.",
        },
        // The whole tour: the welcome dialog makes its offer.
        Layout::Windowed => Words {
            title: WHOLE_TOUR,
            skip: "End Tour",
            offer: "Would you like a tour of Tuna?",
            take: "Start the Tuna Tour",
            own_windows: "The desktop comes first. Scrolling and Mosaic are optional.",
            practice_windows: "The desktop comes first. Scrolling and Mosaic are optional.",
        },
        Layout::Scrolling => Words {
            title: "Scrolling Tour",
            skip: "Skip the Scrolling Tour",
            offer: "Would you like a short tour of Scrolling?",
            take: "Start the Scrolling Tour",
            own_windows: "This tour uses your own open windows.",
            practice_windows: "This tour opens two practice windows on an empty workspace.",
        },
    }
}

/// A tour whose last step was done, for the card that says so. Runa shows it;
/// the GTK shell, which gets fixes only, closes its card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completion {
    /// The layout of the last part.
    layout: Layout,
    /// Whether it was the whole tour.
    whole: bool,
    /// The layout that is on now.
    now: Layout,
    /// Whether the tour turned its layout on, and that was taken back.
    restored: bool,
}

#[cfg_attr(not(test), allow(dead_code))]
impl Completion {
    /// The heading of its card.
    pub fn title(&self) -> &'static str {
        card_title(
            self.layout,
            self.whole.then_some((PARTS.len(), PARTS.len())),
        )
    }

    /// What the card says.
    pub fn message(&self) -> String {
        let now = self.now.label();
        if self.restored {
            format!("Tour complete. Your previous layout was restored: {now} is on.")
        } else {
            format!("Tour complete. {now} is on.")
        }
    }
}

/// What a practice window says.
pub const PRACTICE_TEXT: &str = "A window to practise on. It closes when the tour ends.";

/// The heading of a tour's card.
pub fn card_title(layout: Layout, part: Option<(usize, usize)>) -> &'static str {
    if part.is_some() {
        WHOLE_TOUR
    } else {
        words(layout).title
    }
}

/// Which windows `layout`'s tour uses, for its card.
pub fn windows_note(guide: &Guide, layout: Layout) -> &'static str {
    if guide.uses_practice_windows() {
        words(layout).practice_windows
    } else {
        words(layout).own_windows
    }
}

/// The titles of the two windows the tour opens to practise on.
pub const PRACTICE_TITLES: [&str; 2] = ["Practice Window 1", "Practice Window 2"];
/// How the title of every practice window starts, those opened later too.
pub const PRACTICE_PREFIX: &str = "Practice Window ";

/// A window as the compositor lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopWindow {
    pub id: u64,
    pub workspace: u32,
    pub focused: bool,
    /// Shown on every workspace, so it occupies none.
    pub everywhere: bool,
    pub title: String,
}

/// The workspaces and windows as the compositor last listed them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Desktop {
    pub active: u32,
    pub workspaces: Vec<u32>,
    pub windows: Vec<DesktopWindow>,
    pub overview: bool,
    /// The overview shows the app grid.
    pub apps: bool,
}

impl Desktop {
    /// Where to practise: the active workspace if it is empty, else the next
    /// empty one, else any. `None` when every workspace holds a window.
    pub fn empty_workspace(&self) -> Option<u32> {
        let at = self.workspaces.iter().position(|id| *id == self.active)?;
        let (before, after) = self.workspaces.split_at(at);
        after.iter().chain(before).copied().find(|workspace| {
            !self
                .windows
                .iter()
                .any(|window| !window.everywhere && window.workspace == *workspace)
        })
    }

    fn workspace_of(&self, id: u64) -> Option<u32> {
        let window = self.windows.iter().find(|window| window.id == id)?;
        Some(window.workspace)
    }
}

/// Whether a practice window went to another workspace between two lists.
/// The compositor's report names no window, and removed or inserted
/// workspaces renumber those after them. Two practice windows parting or
/// meeting is a move. So is one changing its number while no window of the
/// user's does, unless the workspaces alone may explain it: it went down by
/// no more than the workspaces below it that could have been removed, or up
/// by no more than a workspace inserted before it could push it. An
/// insertion shows as the active workspace going up with no practice window
/// on it, or as the list growing with the active workspace left below where
/// the window was. A column moved to a new workspace above the active one,
/// or up from the first, also grows the list, though the view follows it and
/// keeps its number; the user's window
/// is then focused on the active workspace before and after, and the
/// windows it left there are pushed up.
fn practice_moved(was: &Desktop, is: &Desktop, practice: &[u64]) -> bool {
    // Each window listed both times: its id, and its workspace then and now.
    let (ours, others): (Vec<_>, Vec<_>) = is
        .windows
        .iter()
        .filter(|window| !window.everywhere)
        .filter_map(|window| {
            let then = was.workspace_of(window.id)?;
            Some((window.id, then, window.workspace))
        })
        .partition(|(id, ..)| practice.contains(id));
    let split = ours
        .iter()
        .any(|a| ours.iter().any(|b| (a.1 == b.1) != (a.2 == b.2)));
    let renumbered = |&(_, then, now): &(u64, u32, u32)| then != now;
    // How far an insertion moved the active workspace, with none of ours.
    let followed = if ours.iter().any(|window| window.2 == is.active) {
        0
    } else {
        is.active.saturating_sub(was.active)
    };
    let grown = is.workspaces.len().saturating_sub(was.workspaces.len()) as u32;
    // The user's focused window stayed on the active workspace's number, as
    // when its column goes to a new workspace inserted there.
    let focused = |list: &Desktop, id| list.windows.iter().any(|w| w.id == id && w.focused);
    let inserted_here = was.active == is.active
        && others.iter().any(|&(id, then, now)| {
            (then, now) == (was.active, is.active) && focused(was, id) && focused(is, id)
        });
    let unexplained = |&(_, then, now): &(u64, u32, u32)| {
        if now > then {
            let below = is.active < then || (inserted_here && then == is.active);
            now - then > followed.max(if below { grown } else { 0 })
        } else {
            then - now > removable_below(was, then, &ours, &others)
        }
    };
    split || (ours.iter().any(unexplained) && !others.iter().any(renumbered))
}

/// How many workspaces below `below` in `was` may have been removed: those
/// that were empty, or whose windows all closed or moved away. The windows
/// are listed as in [`practice_moved`]. A window of the user's and a practice
/// window that come to share a workspace look the same whichever of them
/// moved: it was the practice one if that had the focus.
fn removable_below(
    was: &Desktop,
    below: u32,
    ours: &[(u64, u32, u32)],
    others: &[(u64, u32, u32)],
) -> u32 {
    let practice_focused = was
        .windows
        .iter()
        .any(|window| window.focused && ours.iter().any(|o| o.0 == window.id));
    let joined = |then, now| !practice_focused && ours.iter().any(|o| o.2 == now && o.1 != then);
    let mut removable = 0;
    for workspace in 0..below {
        let stayed = others.iter().any(|&(_, then, now)| {
            then == workspace && now == workspace - removable && !joined(then, now)
        });
        removable += u32::from(!stayed);
    }
    removable
}

/// Where the user has to go before the move step can be done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Away {
    /// The shortcuts' row towards a practice window's workspace; `None` on it.
    row: Option<&'static str>,
}

/// What a [`Guide`] asks its owner to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Make this workspace active.
    Focus(u32),
    /// Focus this window, switching to its workspace.
    Activate(u64),
    /// Open the practice windows on the active workspace.
    Open,
    /// Open one more practice window.
    OpenAnother,
    /// Close the practice windows, and no other.
    Close,
}

/// How far the practice windows are.
#[derive(Debug)]
enum Stage {
    /// Waiting for the empty workspace to be active; `asked` is the switch.
    Switching {
        asked: Option<u64>,
    },
    /// Waiting for both windows.
    Opening,
    /// The windows are up, but what the compositor saw of them may still be
    /// on its way. It answers this command after sending that.
    Settling {
        asked: u64,
    },
    Ready,
}

/// The tour's own workspace and windows, and the way back to the user's.
#[derive(Debug)]
struct Practice {
    /// The workspace the user was on.
    origin: u32,
    /// The window the user had focused there.
    focused: Option<u64>,
    /// The user's windows on `origin`, the focused one first: they tell
    /// where it is once workspaces are renumbered.
    anchors: Vec<u64>,
    workspace: u32,
    /// The windows there when the practice ones were asked for.
    before: Vec<u64>,
    /// The practice windows' ids, once the compositor lists them.
    windows: Vec<u64>,
    stage: Stage,
}

impl Practice {
    fn new(desktop: &Desktop) -> Option<Self> {
        let workspace = desktop.empty_workspace()?;
        let mut here: Vec<&DesktopWindow> = desktop
            .windows
            .iter()
            .filter(|window| !window.everywhere && window.workspace == desktop.active)
            .collect();
        here.sort_by_key(|window| !window.focused);
        Some(Self {
            origin: desktop.active,
            focused: here.first().filter(|w| w.focused).map(|w| w.id),
            anchors: here.iter().map(|window| window.id).collect(),
            workspace,
            before: Vec::new(),
            windows: Vec::new(),
            stage: Stage::Switching { asked: None },
        })
    }

    /// The practice windows `desktop` lists that are not yet known.
    fn new_windows(&self, desktop: &Desktop) -> Vec<u64> {
        desktop
            .windows
            .iter()
            .filter(|w| {
                !self.before.contains(&w.id)
                    && !self.windows.contains(&w.id)
                    && w.title.starts_with(PRACTICE_PREFIX)
            })
            .map(|window| window.id)
            .collect()
    }

    /// Whether `desktop` lists a window the user opened: one that was not
    /// there before and is not of the two the tour starts with.
    fn lists_users_window(&self, desktop: &Desktop) -> bool {
        desktop.windows.iter().any(|w| !self.before.contains(&w.id))
    }

    /// How to get the user back to where they were; `None` when that
    /// workspace is gone.
    fn way_back(&self, desktop: &Desktop) -> Option<Request> {
        let anchored: Vec<u32> = self
            .anchors
            .iter()
            .filter_map(|id| desktop.workspace_of(*id))
            .collect();
        let workspace = if anchored.contains(&self.origin) {
            self.origin
        } else if let Some(renumbered) = anchored.first() {
            *renumbered
        } else {
            desktop
                .workspaces
                .contains(&self.origin)
                .then_some(self.origin)?
        };
        let focused = self
            .focused
            .filter(|id| desktop.workspace_of(*id) == Some(workspace));
        Some(focused.map_or(Request::Focus(workspace), Request::Activate))
    }
}

/// Does a [`Request`]; the id of the compositor command it sent, if it sent
/// one.
type Host = Box<dyn Fn(Request) -> Option<u64>>;

/// A [`Tour`] under way.
struct Running {
    tour: Tour,
    /// The layout that was on as the tour started, to go back to: its own,
    /// when that was on already.
    before: Layout,
    /// The parts still to be offered in the whole tour; `None` for one on
    /// its own.
    rest: Option<&'static [Layout]>,
    /// A window was reported open with none of the user's listed: a
    /// practice window's late report, or one sent ahead of the list.
    opened: bool,
}

/// Runs a layout's tour, or the Scrolling offer: at most one of the two, with
/// its layout on, in an unlocked session. It changes the layout and calls its
/// host, so it borrows nothing of its own while either runs.
pub struct Guide {
    settings: gio::Settings,
    running: RefCell<Option<Running>>,
    locked: Cell<bool>,
    /// The layout when last looked at, to tell a switch from a rewrite.
    last: Cell<Layout>,
    /// Whether the offer waits for its answer.
    offering: Cell<Option<Layout>>,
    /// The finished tour, until its card is closed.
    completed: Cell<Option<Completion>>,
    /// The whole tour's parts still to come after `offering`'s, when the
    /// offer is one of its parts; `None` for a layout's own offer.
    offered_parts: Cell<Option<&'static [Layout]>>,
    /// Without one the tour runs on the open windows.
    host: RefCell<Option<Host>>,
    desktop: RefCell<Desktop>,
    practice: RefCell<Option<Practice>>,
    /// An ended tour's way back, kept until the session is unlocked.
    returning: RefCell<Option<Practice>>,
}

impl Guide {
    /// `settings` are [`layout_mode::settings`].
    pub fn new(settings: gio::Settings) -> Self {
        let last = Cell::new(layout_mode::current(&settings));
        Self {
            settings,
            running: RefCell::default(),
            locked: Cell::default(),
            last,
            offering: Cell::default(),
            completed: Cell::default(),
            offered_parts: Cell::default(),
            host: RefCell::default(),
            desktop: RefCell::default(),
            practice: RefCell::default(),
            returning: RefCell::default(),
        }
    }

    /// Give the guide an owner that can do its [`Request`]s.
    pub fn set_host(&self, host: impl Fn(Request) -> Option<u64> + 'static) {
        self.host.replace(Some(Box::new(host)));
    }

    fn ask(&self, request: Request) -> Option<u64> {
        self.host.borrow().as_ref().and_then(|host| host(request))
    }

    /// Take the compositor's workspaces and windows as they are now.
    pub fn observe(&self, desktop: Desktop) {
        let (overview, apps) = (desktop.overview, desktop.apps);
        let was = self.desktop.replace(desktop);
        self.take_practice_move(&was);
        self.advance_practice();
        self.go_back();
        self.take_held_opening();
        if overview && !was.overview {
            self.handle(DesktopEvent::OverviewOpened);
        }
        if apps && !was.apps {
            self.handle(DesktopEvent::AppsShown);
        }
    }

    /// The practice windows listed now, once they are ready.
    fn listed_practice(&self) -> Vec<u64> {
        let practice = self.practice.borrow();
        let Some(practice) = practice
            .as_ref()
            .filter(|practice| matches!(practice.stage, Stage::Ready))
        else {
            return Vec::new();
        };
        let desktop = self.desktop.borrow();
        let listed = practice.windows.iter().copied();
        listed
            .filter(|id| desktop.workspace_of(*id).is_some())
            .collect()
    }

    /// Whether the current step is to move a window to another workspace.
    fn asks_a_move(&self) -> bool {
        self.running
            .borrow()
            .as_ref()
            .is_some_and(|running| running.tour.waits_for(Event::WindowMovedToWorkspace.into()))
    }

    /// With practice windows listed, the list tells the move step is done:
    /// the report alone may be of the user's own window.
    fn take_practice_move(&self, was: &Desktop) {
        if !self.asks_a_move()
            || !practice_moved(was, &self.desktop.borrow(), &self.listed_practice())
        {
            return;
        }
        if let Some(running) = self.running.borrow_mut().as_mut() {
            running.tour.handle(Event::WindowMovedToWorkspace);
        }
    }

    /// Set while the move step waits and the user would move a window of
    /// their own: they are asked back to a practice window first.
    pub fn away(&self) -> Option<Away> {
        if !self.asks_a_move() {
            return None;
        }
        let practice = self.listed_practice();
        let desktop = self.desktop.borrow();
        let target = desktop.workspace_of(*practice.first()?)?;
        let here = |window: &DesktopWindow| {
            practice.contains(&window.id)
                && (window.everywhere || window.workspace == desktop.active)
        };
        let ready = match desktop.windows.iter().find(|window| window.focused) {
            Some(focused) => practice.contains(&focused.id),
            None => desktop.windows.iter().any(here),
        };
        if ready {
            return None;
        }
        let at = |id: u32| desktop.workspaces.iter().position(|w| *w == id);
        let row = (!desktop.windows.iter().any(here)).then(|| {
            if at(target) < at(desktop.active) {
                "Move to workspace on the left"
            } else {
                "Move to workspace on the right"
            }
        });
        Some(Away { row })
    }

    /// Whether a window reported open can be the user's: always with no
    /// practice windows. The report names no window, and those of the
    /// practice windows can come at any time.
    fn may_be_users(&self) -> bool {
        self.practice
            .borrow()
            .as_ref()
            .is_none_or(|practice| practice.lists_users_window(&self.desktop.borrow()))
    }

    /// Take the report held back once the user's window is listed.
    fn take_held_opening(&self) {
        let held = self
            .running
            .borrow()
            .as_ref()
            .filter(|running| running.opened)
            .map(|running| running.tour.layout);
        let Some(layout) = held.filter(|_| self.may_be_users()) else {
            return;
        };
        if let Some(running) = self.running.borrow_mut().as_mut() {
            running.opened = false;
        }
        match layout {
            Layout::Mosaic => self.handle(MosaicEvent::WindowOpened),
            Layout::Windowed | Layout::Scrolling => self.handle(Event::WindowOpened),
        };
    }

    /// The compositor answered a command.
    pub fn command_result(&self, id: u64, applied: bool) {
        let mut practice = self.practice.borrow_mut();
        match practice.as_mut().map(|practice| &mut practice.stage) {
            Some(Stage::Switching { asked }) if *asked == Some(id) && !applied => {
                *practice = None;
            }
            // The barrier changes nothing, so "stale" answers it too.
            Some(stage @ Stage::Settling { .. }) => {
                if matches!(stage, Stage::Settling { asked } if *asked == id) {
                    *stage = Stage::Ready;
                }
            }
            _ => {}
        }
    }

    /// Whether the tour under way has its own windows or, with none under
    /// way, whether one started now would.
    pub fn uses_practice_windows(&self) -> bool {
        if self.practice.borrow().is_some() {
            return true;
        }
        if self.running.borrow().is_some() {
            return false;
        }
        self.host.borrow().is_some() && self.desktop.borrow().empty_workspace().is_some()
    }

    /// Set up the practice windows for a tour that starts, or go back to
    /// those of the one that starts over.
    fn begin_practice(&self) {
        if self.host.borrow().is_none() {
            return;
        }
        if self.practice.borrow().is_none() {
            let practice = Practice::new(&self.desktop.borrow());
            self.practice.replace(practice);
            self.switch_to_practice();
            return;
        }
        let (none_left, elsewhere) = {
            let practice = self.practice.borrow();
            let desktop = self.desktop.borrow();
            let Some(practice) = practice.as_ref() else {
                return;
            };
            // Still on its way up: nothing to go back to yet.
            if !matches!(practice.stage, Stage::Settling { .. } | Stage::Ready) {
                return;
            }
            let left: Vec<&DesktopWindow> = desktop
                .windows
                .iter()
                .filter(|window| practice.windows.contains(&window.id))
                .collect();
            let here = left
                .iter()
                .any(|window| window.everywhere || window.workspace == desktop.active);
            let elsewhere = left.first().filter(|_| !here).map(|window| window.id);
            (left.is_empty(), elsewhere)
        };
        if none_left {
            self.set_up_again();
        } else if let Some(window) = elsewhere {
            self.ask(Request::Activate(window));
        }
    }

    /// New practice windows for a tour that starts over with none left,
    /// keeping the way back. With no empty workspace now, go that way and
    /// run on the open windows.
    fn set_up_again(&self) {
        let Some(old) = self.practice.take() else {
            return;
        };
        // Drop what is left of the closed windows.
        self.ask(Request::Close);
        let workspace = self.desktop.borrow().empty_workspace();
        if let Some(workspace) = workspace {
            self.practice.replace(Some(Practice {
                workspace,
                windows: Vec::new(),
                stage: Stage::Switching { asked: None },
                ..old
            }));
            self.switch_to_practice();
        } else {
            self.returning.replace(Some(old));
            self.go_back();
        }
    }

    /// Ask for the empty workspace, or for the windows when already on it.
    fn switch_to_practice(&self) {
        let target = self.practice.borrow().as_ref().map(|p| p.workspace);
        let Some(target) = target else {
            return;
        };
        if target == self.desktop.borrow().active {
            self.advance_practice();
            return;
        }
        let sent = self.ask(Request::Focus(target));
        let mut practice = self.practice.borrow_mut();
        match (sent, practice.as_mut()) {
            (Some(id), Some(practice)) => practice.stage = Stage::Switching { asked: Some(id) },
            _ => *practice = None,
        }
    }

    /// Go on with the practice windows as far as the desktop allows.
    fn advance_practice(&self) {
        let request = {
            let desktop = self.desktop.borrow();
            let mut practice = self.practice.borrow_mut();
            let Some(practice) = practice.as_mut() else {
                return;
            };
            match &practice.stage {
                Stage::Switching { .. } if desktop.active == practice.workspace => {
                    practice.before = desktop.windows.iter().map(|window| window.id).collect();
                    practice.stage = Stage::Opening;
                    Request::Open
                }
                Stage::Opening => {
                    let new = practice.new_windows(&desktop);
                    if new.len() < PRACTICE_TITLES.len() {
                        return;
                    }
                    // Not the user's either, however late one is reported.
                    practice.before.extend(&new);
                    practice.windows = new;
                    // Already active: the command only marks the time.
                    Request::Focus(desktop.active)
                }
                // Those opened since, for the user.
                Stage::Settling { .. } | Stage::Ready => {
                    let new = practice.new_windows(&desktop);
                    practice.windows.extend(new);
                    return;
                }
                _ => return,
            }
        };
        let sent = self.ask(request);
        if request == Request::Open {
            return;
        }
        if let Some(practice) = self.practice.borrow_mut().as_mut() {
            practice.stage = sent.map_or(Stage::Ready, |asked| Stage::Settling { asked });
        }
    }

    /// Once no tour runs, leave its workspace and close its windows.
    fn end_practice(&self) {
        if self.running.borrow().is_some() {
            return;
        }
        self.close_practice();
    }

    fn close_practice(&self) {
        let Some(practice) = self.practice.take() else {
            return;
        };
        let opened = !matches!(practice.stage, Stage::Switching { .. });
        self.returning.replace(Some(practice));
        // Leave first: an emptied workspace may be removed, renumbering.
        self.go_back();
        if opened {
            self.ask(Request::Close);
        }
    }

    /// Take the user back, unless the session is locked.
    fn go_back(&self) {
        if self.locked.get() {
            return;
        }
        let Some(practice) = self.returning.take() else {
            return;
        };
        let request = practice.way_back(&self.desktop.borrow());
        if let Some(request) = request {
            self.ask(request);
        }
    }

    /// Start `layout`'s tour from its first step, also when a tour is under
    /// way, and turn that layout on for it. It closes an offer that is up,
    /// and answers it when it is that layout's. Windowed's is the whole tour:
    /// the desktop, then an offer of each of the other layouts' parts.
    pub fn start(&self, layout: Layout) {
        let continuation = if self.offering.get() == Some(layout) {
            self.offered_parts.get()
        } else {
            None
        };
        let rest = (layout == PARTS[0]).then_some(&PARTS[1..]).or(continuation);
        self.begin(layout, rest);
    }

    fn begin(&self, layout: Layout, rest: Option<&'static [Layout]>) {
        if self.locked.get() {
            return;
        }
        let tour = Tour::new(layout);
        self.completed.set(None);
        self.offering.set(None);
        self.offered_parts.set(None);
        let before = self
            .running
            .borrow()
            .as_ref()
            .map_or_else(|| layout_mode::current(&self.settings), |r| r.before);
        let mut next = Some(Running {
            tour,
            before,
            rest,
            opened: false,
        });
        // One that replaces a tour is in place before the setting changes,
        // so that its handlers leave the practice windows alone.
        if self.running.borrow().is_some() {
            self.running.replace(next.take());
        }
        // Not the user's switch, so nothing to offer, whether the setting's
        // handlers run now or later.
        self.last.set(layout);
        layout_mode::set(&self.settings, layout);
        self.last.set(layout_mode::current(&self.settings));
        if layout_mode::current(&self.settings) == layout {
            // Taken, whether or not it was offered first.
            remember_answer(&self.settings, layout, Answer::Tour);
            if next.is_some() {
                self.running.replace(next);
            }
            // The desktop part opens no window; one before it may have.
            if layout == Layout::Windowed {
                self.close_practice();
            } else {
                self.begin_practice();
            }
        } else {
            self.running.take();
            self.end_practice();
        }
    }

    /// The part under way is done or skipped: offer the next one, and after
    /// the last, or at the end of a layout's own tour, go back to the layout
    /// from before. No layout's part starts without being taken.
    pub fn next_part(&self) {
        let Some(running) = self.running.take() else {
            return;
        };
        self.offered_parts.set(None);
        self.offering.set(None);
        self.restore(running.before);
        self.offered_parts.set(None);
        self.offering.set(None);
        if let Some([next, rest @ ..]) = running.rest {
            // Keep the practice windows for the part that was just offered;
            // `decline` or `skip` closes them if it is not taken.
            self.offered_parts.set(Some(rest));
            self.offering.set(Some(*next));
        } else {
            self.end_practice();
        }
    }

    /// Set the layout from before the tour: the tour's doing, so nothing to
    /// offer.
    fn restore(&self, before: Layout) {
        self.last.set(before);
        layout_mode::set(&self.settings, before);
    }

    /// The whole tour's part under way, from 1, and how many there are;
    /// `None` for a layout's own tour.
    pub fn part(&self) -> Option<(usize, usize)> {
        let rest = self.running.borrow().as_ref()?.rest?;
        Some((PARTS.len() - rest.len(), PARTS.len()))
    }

    /// The whole tour's part on offer, from 1, and how many there are;
    /// `None` for a layout's own offer.
    pub fn offered_part(&self) -> Option<(usize, usize)> {
        let rest = self.offered_parts.get()?;
        Some((PARTS.len() - rest.len(), PARTS.len()))
    }

    /// The layout of the tour under way.
    pub fn tour_layout(&self) -> Option<Layout> {
        Some(self.running.borrow().as_ref()?.tour.layout)
    }

    /// The user asked for a new window of the focused one's app. A practice
    /// window has no app that opens another, so while the tour runs the tour
    /// opens it, from a practice window or on its emptied workspace: true
    /// when it did.
    pub fn new_window(&self) -> bool {
        let ours = self.running.borrow().is_some()
            && self.practice.borrow().as_ref().is_some_and(|practice| {
                let desktop = self.desktop.borrow();
                let focused = desktop.windows.iter().find(|window| window.focused);
                matches!(practice.stage, Stage::Ready)
                    && focused.map_or(desktop.active == practice.workspace, |window| {
                        practice.windows.contains(&window.id)
                    })
            });
        if ours {
            self.ask(Request::OpenAnother);
        }
        ours
    }

    /// Take a compositor event: true when the tour went on or ended.
    pub fn handle(&self, event: impl Into<Reported>) -> bool {
        let event = event.into();
        let Some(layout) = self.tour_layout() else {
            return false;
        };
        // The compositor writes the setting as it leaves a layout, and may not
        // have yet: the last step's restore or next part written now would be
        // lost under it. [`Self::layout_changed`] goes on once it has moved.
        if event.left(layout)
            && layout_mode::current(&self.settings) == layout
            && self
                .running
                .borrow()
                .as_ref()
                .is_some_and(|r| r.tour.leaving())
        {
            return false;
        }
        // What the practice windows and the switch to them did is not the
        // user's doing.
        let preparing = self
            .practice
            .borrow()
            .as_ref()
            .is_some_and(|practice| !matches!(practice.stage, Stage::Ready));
        if preparing && !event.left(layout) {
            return false;
        }
        // The list tells, not this report: see [`Self::take_practice_move`].
        if event == Event::WindowMovedToWorkspace.into() && !self.listed_practice().is_empty() {
            return false;
        }
        let opening = matches!(
            event,
            Reported::Scrolling(Event::WindowOpened) | Reported::Mosaic(MosaicEvent::WindowOpened)
        );
        let unlisted = opening && !self.may_be_users();
        let (moved, finished, done) = {
            let mut running = self.running.borrow_mut();
            let Some(running) = running.as_mut() else {
                return false;
            };
            if unlisted {
                running.opened |= running.tour.waits_for(event);
                return false;
            }
            let tour = &mut running.tour;
            let done = !event.left(layout) || tour.leaving();
            (tour.handle(event), tour.finished(), done)
        };
        if finished {
            self.finish(done);
        } else if moved && event == Event::WindowOpened.into() {
            self.ensure_second_column();
        }
        moved
    }

    /// Scrolling's next step focuses another column: with fewer than two
    /// practice windows left open there may be none, so open one.
    fn ensure_second_column(&self) {
        let alone = self.practice.borrow().as_ref().is_some_and(|practice| {
            let desktop = self.desktop.borrow();
            let listed = desktop
                .windows
                .iter()
                .filter(|window| practice.windows.contains(&window.id))
                .count();
            listed < PRACTICE_TITLES.len()
        });
        if alone {
            self.ask(Request::OpenAnother);
        }
    }

    /// The part is over: with its last step `done` the next whole-tour part
    /// is offered, and with its layout left before that the tour ends there.
    fn finish(&self, done: bool) {
        if done {
            let ended = self.running.borrow().as_ref().and_then(|running| {
                // With a part still to offer, the whole tour goes on.
                let last = running.rest.is_none_or(<[Layout]>::is_empty);
                last.then_some((running.tour.layout, running.rest, running.before))
            });
            self.next_part();
            if let Some((layout, rest, before)) = ended {
                self.completed.set(Some(Completion {
                    layout,
                    whole: rest.is_some(),
                    now: layout_mode::current(&self.settings),
                    restored: before != layout,
                }));
            }
        } else {
            self.running.take();
            self.end_practice();
        }
    }

    /// The tour that was finished, while its card is to be shown.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn completion(&self) -> Option<Completion> {
        self.completed.get()
    }

    /// Close the card of the finished tour.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn dismiss(&self) {
        self.completed.set(None);
    }

    /// End the tour, and turn its layout off again if the tour turned it on.
    /// From the offer of one of the whole tour's parts, that answers it.
    pub fn skip(&self) {
        if let Some(layout) = self.offering.take() {
            remember_answer(&self.settings, layout, Answer::Skip);
        }
        self.completed.set(None);
        let running = self.running.take();
        let now = layout_mode::current(&self.settings);
        let before = running
            .filter(|running| running.tour.layout == now)
            .map(|running| running.before);
        if let Some(before) = before {
            self.restore(before);
        }
        self.offered_parts.set(None);
        self.end_practice();
    }

    /// The layout setting changed. A tour is over once it is not the tour's
    /// layout, and an offer once it is not the offered one: the steps cannot
    /// be done then. A switch at the last step, which asks for one, finishes
    /// that part, as [`Self::next_part`] does. A switch to
    /// Scrolling or Mosaic makes that layout's offer, unless a tour runs, the
    /// session is locked or `may_offer` says no; an offer held back stays to
    /// be made later.
    pub fn layout_changed(&self, may_offer: bool) {
        let now = layout_mode::current(&self.settings);
        let was = self.last.replace(now);
        // The card names the layout that is on.
        if self.completed.get().is_some_and(|done| done.now != now) {
            self.completed.set(None);
        }
        if self.tour_layout().is_some_and(|layout| layout != now) {
            // At the last step the report alone does not end the part.
            let done = self
                .running
                .borrow()
                .as_ref()
                .is_some_and(|running| running.tour.leaving());
            self.finish(done);
            // The tour went on to another layout: `now` is no longer on.
            if layout_mode::current(&self.settings) != now {
                return;
            }
        }
        if self.offered_parts.get().is_none()
            && self.offering.get().is_some_and(|layout| layout != now)
        {
            self.offering.set(None);
        }
        if was != now
            && may_offer
            && !self.locked.get()
            && self.running.borrow().is_none()
            && self.offering.get().is_none()
            && take_offer(&self.settings, now)
        {
            self.completed.set(None);
            self.offering.set(Some(now));
        }
    }

    /// The layout whose tour is offered, while the offer is to be shown.
    pub fn offering(&self) -> Option<Layout> {
        self.offering.get()
    }

    /// The offer's Skip, or Skip This Part: remember it, and leave the layout
    /// on. In the whole tour, offer the part after, if there is one.
    pub fn decline(&self) {
        if let Some(layout) = self.offering.take() {
            remember_answer(&self.settings, layout, Answer::Skip);
        }
        if let Some([next, rest @ ..]) = self.offered_parts.take() {
            self.offered_parts.set(Some(rest));
            self.offering.set(Some(*next));
        } else {
            self.end_practice();
        }
    }

    /// The session locked, which ends the tour as [`Self::skip`] does and
    /// closes the offer unanswered, or unlocked. None starts while it is
    /// locked.
    pub fn set_locked(&self, locked: bool) {
        self.locked.set(locked);
        if locked {
            self.offering.set(None);
            self.offered_parts.set(None);
            self.skip();
        } else {
            self.go_back();
        }
    }

    /// [`Tour::step`] of the tour under way.
    pub fn step(&self) -> Option<(usize, usize)> {
        Some(self.running.borrow().as_ref()?.tour.step())
    }

    /// Whether the current step points at the top bar's workspace pill.
    pub fn points_at_workspace_pill(&self) -> bool {
        self.running
            .borrow()
            .as_ref()
            .is_some_and(|running| running.tour.points_at_workspace_pill())
    }

    /// [`Tour::prompt`] of the tour under way, or the way back to a
    /// practice window while the user is [`Self::away`].
    pub fn prompt(&self, entries: &[Entry], swipes: Swipes) -> Option<String> {
        if let Some(Away { row }) = self.away() {
            let ways: Vec<String> = row
                .and_then(|row| chord(entries, row, Layout::Scrolling))
                .into_iter()
                .chain(["click one in the overview".into()])
                .collect();
            let ways = if row.is_none() {
                "click one".into()
            } else {
                ways.join("; or ")
            };
            return Some(format!("Go back to a practice window first: {ways}"));
        }
        self.running.borrow().as_ref()?.tour.prompt(entries, swipes)
    }
}

/// Left, right, up and down chords that differ only in their arrow, as one
/// phrase; `None` for any other chords.
fn fold_arrows(chords: &[String]) -> Option<String> {
    let [left, right, up, down] = chords else {
        return None;
    };
    let keys = left.strip_suffix('←')?;
    [(right, '→'), (up, '↑'), (down, '↓')]
        .iter()
        .all(|(chord, arrow)| chord.strip_suffix(*arrow) == Some(keys))
        .then(|| format!("{keys}arrows"))
}

/// The first chord bound to the overlay's row `title` that works in `layout`,
/// as its key caps; a keypad key only when there is no other. In scroll
/// mode, scroll mode's own chords win over GNOME's, so one they take is left out of a
/// GNOME row. The user names custom shortcuts, so one of those is never the
/// row.
fn chord(entries: &[Entry], title: &str, layout: Layout) -> Option<String> {
    let rows = || {
        entries
            .iter()
            .filter(|entry| entry.category != Category::Custom && entry.title == title)
    };
    // Elsewhere a row of scroll mode's own is the last resort: the one a
    // Mosaic step names, new window, the shell grabs while that tour runs.
    let row = rows()
        .find(|entry| layout == Layout::Scrolling || !entry.scroll_mode)
        .or_else(|| rows().next())?;
    // Scroll mode takes its chords from GNOME's. Mosaic's give way to one
    // bound to anything else, which the compositor leaves to the shell.
    let takes = |entry: &&Entry| match layout {
        Layout::Scrolling => entry.scroll_mode && !row.scroll_mode,
        Layout::Mosaic => row.mosaic && !entry.mosaic && !entry.scroll_mode,
        Layout::Windowed => false,
    };
    let taken: Vec<_> = entries
        .iter()
        .filter(takes)
        .flat_map(|entry| &entry.accels)
        .filter_map(|accel| parse_accelerator(accel))
        .collect();
    let mut free: Vec<&String> = row
        .accels
        .iter()
        .filter(|accel| parse_accelerator(accel).is_none_or(|chord| !taken.contains(&chord)))
        .collect();
    free.sort_by_key(|accel| accel.contains(">KP_"));
    free.into_iter()
        .find_map(|accel| key_caps(accel))
        .map(|caps| caps.join("+"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::{self, Action, Binding, Target};
    use crate::shortcuts_overlay::{entries, tests::strip_keys, Sources};
    use crate::test_settings::SettingsFixture;

    /// GNOME 51's default bindings, and the strip's.
    fn defaults() -> Sources {
        Sources {
            bindings: keybindings::bindings(None, None, None, None, false, &[]),
            overlay_key: Some("Super_L".into()),
            strip: strip_keys(|_| ()),
            ..Sources::default()
        }
    }

    /// The shipped swipes.
    fn swipes() -> Swipes {
        Swipes::read(None)
    }

    /// The prompt's part with the keys, without the pointer's.
    fn keys(prompt: Option<String>) -> String {
        prompt.unwrap().split("; or ").next().unwrap().to_owned()
    }

    /// Scrolling's tour at the step that waits for `event`.
    fn tour_at(event: impl Into<Reported>) -> Tour {
        let event = event.into();
        let mut tour = Tour::new(Layout::Scrolling);
        while tour.left[0].done != event {
            assert!(tour.handle(tour.left[0].done));
        }
        tour
    }

    #[test]
    fn a_step_advances_only_on_its_own_event() {
        let events = [
            Event::WindowOpened,
            Event::ColumnFocused,
            Event::ColumnMoved,
            Event::ColumnWidthCycled,
            Event::ColumnWidthAdjusted,
            Event::WindowJoinedColumn,
            Event::WindowLeftColumn,
            Event::ViewMoved,
            Event::WorkspaceSwitched,
            Event::WindowMovedToWorkspace,
            Event::OverviewOpened,
            Event::LayoutLeft,
        ];
        let all = entries(&defaults());
        let mut tour = Tour::new(Layout::Scrolling);
        for expected in events {
            let prompt = tour.prompt(&all, swipes());
            // Leaving the layout ends the tour instead, at any step.
            for other in events
                .into_iter()
                .filter(|event| ![expected, Event::LayoutLeft].contains(event))
            {
                assert!(!tour.handle(other), "{other:?} at {expected:?}");
                assert_eq!(tour.prompt(&all, swipes()), prompt);
            }
            assert!(!tour.finished());
            assert!(tour.handle(expected));
            assert_ne!(tour.prompt(&all, swipes()), prompt);
        }
        assert!(tour.finished());
        assert_eq!(tour.prompt(&all, swipes()), None);
        assert!(!tour.handle(Event::LayoutLeft));
    }

    #[test]
    fn leaving_the_layout_ends_the_tour_at_any_step() {
        for step in &SCROLLING {
            let mut tour = tour_at(step.done);
            assert!(tour.handle(Event::LayoutLeft), "{:?}", step.done);
            assert!(tour.finished(), "{:?}", step.done);
            assert_eq!(tour.prompt(&entries(&defaults()), swipes()), None);
            assert!(!tour.handle(step.done));
        }
    }

    /// A guide over fresh settings with `layout` on.
    fn guide(fixture: &SettingsFixture, layout: Layout) -> Guide {
        let settings = fixture.settings("org.tuna.shell.wm");
        layout_mode::set(&settings, layout);
        Guide::new(settings)
    }

    /// Report `event` as the compositor does: one that leaves the layout at
    /// the last step is followed by its write of the layout it went to. True
    /// when the tour went on or ended.
    fn report(guide: &Guide, event: impl Into<Reported>) -> bool {
        let event = event.into();
        let before = (guide.tour_layout(), guide.step());
        if guide.handle(event) {
            return true;
        }
        if let Some(layout) = before.0.filter(|layout| event.left(*layout)) {
            let to = match layout {
                Layout::Mosaic => Layout::Scrolling,
                Layout::Scrolling | Layout::Windowed => Layout::Windowed,
            };
            layout_mode::set(&guide.settings, to);
            guide.layout_changed(true);
        }
        (guide.tour_layout(), guide.step()) != before
    }

    fn wm_fixture() -> SettingsFixture {
        SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ))
    }

    #[test]
    fn starting_the_tour_turns_scrolling_on_and_skip_restores_the_layout() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for before in [Layout::Windowed, Layout::Mosaic, Layout::Scrolling] {
            let guide = guide(&fixture, before);
            let layout = || layout_mode::current(&guide.settings);
            assert_eq!(guide.step(), None);
            guide.start(Layout::Scrolling);
            assert_eq!(layout(), Layout::Scrolling, "from {before:?}");
            assert_eq!(guide.step(), Some((1, 12)));
            assert!(guide.handle(Event::WindowOpened));
            assert_eq!(guide.step(), Some((2, 12)));
            // Scrolling stays on when the tour found it on.
            guide.skip();
            assert_eq!(layout(), before);
            assert_eq!(guide.step(), None);
            assert_eq!(guide.prompt(&[], swipes()), None);
            // With no tour an event goes nowhere, and Skip changes nothing.
            assert!(!guide.handle(Event::WindowOpened));
            layout_mode::set(&guide.settings, Layout::Scrolling);
            guide.skip();
            assert_eq!(layout(), Layout::Scrolling);
        }
    }

    #[test]
    fn leaving_scrolling_ends_the_tour_and_keeps_the_layout_chosen() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for chosen in [Layout::Windowed, Layout::Mosaic] {
            // The compositor's report and the setting come in either order.
            for reported_first in [true, false] {
                let guide = guide(&fixture, Layout::Windowed);
                guide.start(Layout::Scrolling);
                guide.layout_changed(true);
                assert!(guide.step().is_some(), "Scrolling is still on");
                if reported_first {
                    assert!(guide.handle(Event::LayoutLeft));
                    assert_eq!(guide.step(), None);
                }
                layout_mode::set(&guide.settings, chosen);
                guide.layout_changed(true);
                assert_eq!(guide.step(), None);
                assert!(!guide.handle(Event::LayoutLeft));
                guide.skip();
                assert_eq!(layout_mode::current(&guide.settings), chosen);
            }
        }
    }

    #[test]
    fn a_wrong_event_leaves_the_guide_at_its_step() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        guide.start(Layout::Scrolling);
        assert!(!guide.handle(Event::ColumnMoved));
        assert_eq!(guide.step(), Some((1, 12)));
        // The last step's own event ends it.
        for step in &SCROLLING {
            assert!(guide.step().is_some());
            assert!(report(&guide, step.done));
        }
        assert_eq!(guide.step(), None);
    }

    #[test]
    fn restarting_the_tour_goes_to_its_first_step_and_keeps_the_way_back() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Mosaic);
        guide.start(Layout::Scrolling);
        assert!(guide.handle(Event::WindowOpened));
        guide.start(Layout::Scrolling);
        assert_eq!(guide.step(), Some((1, 12)));
        // Scrolling was the first start's doing, not the user's.
        guide.skip();
        assert_eq!(layout_mode::current(&guide.settings), Layout::Mosaic);
    }

    #[test]
    fn a_lock_ends_the_tour_and_none_starts_behind_it() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        guide.start(Layout::Scrolling);
        guide.set_locked(true);
        assert_eq!(guide.step(), None);
        guide.start(Layout::Scrolling);
        assert_eq!(guide.step(), None);
        assert_eq!(layout_mode::current(&guide.settings), Layout::Windowed);
        guide.set_locked(false);
        assert_eq!(guide.step(), None, "an unlock brings no tour back");
        guide.start(Layout::Scrolling);
        assert_eq!(guide.step(), Some((1, 12)));
    }

    /// Switch `guide`'s layout as the user does, then tell it.
    fn switch(guide: &Guide, layout: Layout, may_offer: bool) {
        layout_mode::set(&guide.settings, layout);
        guide.layout_changed(may_offer);
    }

    fn offer_value(guide: &Guide) -> String {
        guide.settings.string("scrolling-tour-offer").into()
    }

    /// A guide over settings where no tour was offered, with `layout` on.
    fn unoffered(fixture: &SettingsFixture, layout: Layout) -> Guide {
        let guide = guide(fixture, layout);
        guide.settings.reset("scrolling-tour-offer");
        guide
    }

    #[test]
    fn turning_scrolling_on_offers_the_tour_once() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for before in [Layout::Windowed, Layout::Mosaic] {
            let guide = unoffered(&fixture, before);
            switch(&guide, Layout::Scrolling, true);
            assert!(guide.offering().is_some(), "from {before:?}");
            assert_eq!(offer_value(&guide), "offered");
            assert_eq!(guide.step(), None, "no tour until it is taken");
            // The same value written again changes nothing.
            guide.layout_changed(true);
            assert!(guide.offering().is_some());
            switch(&guide, before, true);
            switch(&guide, Layout::Scrolling, true);
            assert!(guide.offering().is_none(), "offered once");
        }
    }

    #[test]
    fn both_answers_to_the_offer_are_remembered() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = unoffered(&fixture, Layout::Windowed);
        switch(&guide, Layout::Scrolling, true);
        guide.decline();
        assert!(guide.offering().is_none());
        assert_eq!(offer_value(&guide), "skip");
        assert_eq!(layout_mode::current(&guide.settings), Layout::Scrolling);
        assert_eq!(guide.step(), None);

        // "Take the tour", and the menu item while the offer is up.
        let guide = unoffered(&fixture, Layout::Windowed);
        switch(&guide, Layout::Scrolling, true);
        guide.start(Layout::Scrolling);
        assert!(guide.offering().is_none());
        assert_eq!(offer_value(&guide), "tour");
        assert_eq!(guide.step(), Some((1, 12)));
        // The user chose Scrolling before the tour: it stays on.
        guide.skip();
        assert_eq!(layout_mode::current(&guide.settings), Layout::Scrolling);
        switch(&guide, Layout::Windowed, true);
        switch(&guide, Layout::Scrolling, true);
        assert!(guide.offering().is_none());

        let guide = unoffered(&fixture, Layout::Windowed);
        switch(&guide, Layout::Scrolling, true);
        guide.start(Layout::Scrolling);
        guide.set_locked(true);
        assert_eq!(layout_mode::current(&guide.settings), Layout::Scrolling);
    }

    #[test]
    fn a_suppressed_offer_is_kept_for_later() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let kept = |guide: &Guide, case: &str| {
            assert!(guide.offering().is_none(), "{case}");
            assert_eq!(offer_value(guide), "not-offered", "{case}");
        };
        // On already when the shell starts.
        let guide = unoffered(&fixture, Layout::Scrolling);
        guide.layout_changed(true);
        kept(&guide, "startup");
        // The tour turned it on, whether the setting's handler runs after.
        let guide = unoffered(&fixture, Layout::Windowed);
        guide.start(Layout::Scrolling);
        guide.settings.reset("scrolling-tour-offer");
        guide.layout_changed(true);
        kept(&guide, "the tour's own switch");
        // A tour is running.
        guide.last.set(Layout::Windowed);
        guide.layout_changed(true);
        kept(&guide, "tour running");
        // Locked.
        let guide = unoffered(&fixture, Layout::Windowed);
        guide.set_locked(true);
        switch(&guide, Layout::Scrolling, true);
        kept(&guide, "locked");
        guide.set_locked(false);
        guide.layout_changed(true);
        kept(&guide, "an unlock is no switch");
        // The welcome dialog, or a session that is not a user's.
        let guide = unoffered(&fixture, Layout::Windowed);
        switch(&guide, Layout::Scrolling, false);
        kept(&guide, "may not offer");
        // The next switch offers it.
        switch(&guide, Layout::Windowed, true);
        switch(&guide, Layout::Scrolling, true);
        assert!(guide.offering().is_some());
    }

    /// A guide over settings where Mosaic's tour was not offered.
    fn unoffered_mosaic(fixture: &SettingsFixture, layout: Layout) -> Guide {
        let guide = guide(fixture, layout);
        guide.settings.reset("mosaic-tour-offer");
        guide
    }

    fn mosaic_offer_value(guide: &Guide) -> String {
        guide.settings.string("mosaic-tour-offer").into()
    }

    #[test]
    fn turning_mosaic_on_offers_its_tour_once() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for before in [Layout::Windowed, Layout::Scrolling] {
            let guide = unoffered_mosaic(&fixture, before);
            switch(&guide, Layout::Mosaic, true);
            assert_eq!(guide.offering(), Some(Layout::Mosaic), "from {before:?}");
            assert_eq!(mosaic_offer_value(&guide), "offered");
            assert_eq!(guide.step(), None, "no tour until it is taken");
            switch(&guide, before, true);
            assert_ne!(guide.offering(), Some(Layout::Mosaic), "closed on leaving");
            assert_eq!(mosaic_offer_value(&guide), "offered", "unanswered");
            switch(&guide, Layout::Mosaic, true);
            assert!(guide.offering().is_none(), "offered once");
        }
    }

    #[test]
    fn both_answers_to_the_mosaic_offer_are_remembered() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = unoffered_mosaic(&fixture, Layout::Windowed);
        guide.settings.reset("scrolling-tour-offer");
        switch(&guide, Layout::Mosaic, true);
        guide.decline();
        assert!(guide.offering().is_none());
        assert_eq!(mosaic_offer_value(&guide), "skip");
        assert_eq!(offer_value(&guide), "not-offered");
        assert_eq!(layout_mode::current(&guide.settings), Layout::Mosaic);

        let guide = unoffered_mosaic(&fixture, Layout::Windowed);
        switch(&guide, Layout::Mosaic, true);
        guide.start(Layout::Mosaic);
        assert!(guide.offering().is_none());
        assert_eq!(mosaic_offer_value(&guide), "tour");
        assert_eq!(guide.step(), Some((1, 5)));
        guide.skip();
        assert_eq!(layout_mode::current(&guide.settings), Layout::Mosaic);
    }

    #[test]
    fn a_direct_switch_or_a_lock_closes_the_offer_unanswered() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = unoffered_mosaic(&fixture, Layout::Windowed);
        guide.settings.reset("scrolling-tour-offer");
        switch(&guide, Layout::Mosaic, true);
        // Straight to Scrolling: its offer replaces Mosaic's.
        switch(&guide, Layout::Scrolling, true);
        assert_eq!(guide.offering(), Some(Layout::Scrolling));
        guide.decline();
        assert_eq!(offer_value(&guide), "skip");
        assert_eq!(mosaic_offer_value(&guide), "offered");

        let guide = unoffered_mosaic(&fixture, Layout::Windowed);
        switch(&guide, Layout::Mosaic, true);
        guide.set_locked(true);
        assert!(guide.offering().is_none());
        guide.decline();
        assert_eq!(mosaic_offer_value(&guide), "offered");
    }

    #[test]
    fn a_suppressed_mosaic_offer_is_kept_for_later() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        // On already when the shell starts.
        let guide = unoffered_mosaic(&fixture, Layout::Mosaic);
        guide.layout_changed(true);
        assert!(guide.offering().is_none());
        // May not offer, then locked.
        switch(&guide, Layout::Windowed, true);
        switch(&guide, Layout::Mosaic, false);
        guide.set_locked(true);
        switch(&guide, Layout::Windowed, true);
        switch(&guide, Layout::Mosaic, true);
        assert!(guide.offering().is_none());
        assert_eq!(mosaic_offer_value(&guide), "not-offered");
        guide.set_locked(false);
        switch(&guide, Layout::Windowed, true);
        switch(&guide, Layout::Mosaic, true);
        assert!(guide.offering().is_some());
    }

    #[test]
    fn only_a_user_session_without_the_welcome_dialog_may_offer() {
        assert!(may_offer(false, None));
        assert!(may_offer(false, Some("user")));
        assert!(may_offer(false, Some("user-early")));
        assert!(!may_offer(false, Some("greeter")));
        assert!(!may_offer(false, Some("lock-screen")));
        assert!(!may_offer(true, Some("user")));
    }

    #[test]
    fn a_lock_or_leaving_scrolling_closes_the_offer_without_an_answer() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = unoffered(&fixture, Layout::Windowed);
        switch(&guide, Layout::Scrolling, true);
        guide.set_locked(true);
        assert!(guide.offering().is_none());
        guide.set_locked(false);
        assert!(guide.offering().is_none(), "an unlock brings no offer back");
        assert_eq!(offer_value(&guide), "offered");
        assert_eq!(layout_mode::current(&guide.settings), Layout::Scrolling);

        for chosen in [Layout::Windowed, Layout::Mosaic] {
            let guide = unoffered(&fixture, Layout::Windowed);
            switch(&guide, Layout::Scrolling, true);
            switch(&guide, chosen, true);
            // Mosaic may make its own offer in its place.
            assert_ne!(guide.offering(), Some(Layout::Scrolling), "{chosen:?}");
            assert_eq!(offer_value(&guide), "offered");
            guide.decline();
            assert_eq!(offer_value(&guide), "offered", "no card, no answer");
        }
    }

    /// What the guide asked of its owner, and the command ids handed out.
    type Asked = std::rc::Rc<RefCell<Vec<Request>>>;

    /// Give `guide` an owner that records, numbering commands from 1.
    fn hosted(guide: &Guide) -> Asked {
        let asked = Asked::default();
        let (log, next) = (asked.clone(), Cell::new(0));
        guide.set_host(move |request| {
            log.borrow_mut().push(request);
            matches!(request, Request::Focus(_) | Request::Activate(_)).then(|| {
                next.set(next.get() + 1);
                next.get()
            })
        });
        asked
    }

    fn take(asked: &Asked) -> Vec<Request> {
        std::mem::take(&mut asked.borrow_mut())
    }

    fn window(id: u64, workspace: u32, focused: bool) -> DesktopWindow {
        DesktopWindow {
            id,
            workspace,
            focused,
            everywhere: false,
            title: format!("User {id}"),
        }
    }

    /// Windows 1 and 2 on workspace 0, 2 focused, and an empty workspace 1.
    fn desktop() -> Desktop {
        Desktop {
            active: 0,
            workspaces: vec![0, 1],
            windows: vec![window(1, 0, false), window(2, 0, true)],
            ..Desktop::default()
        }
    }

    /// `desktop()` on workspace 1 with both practice windows there.
    fn practising_desktop() -> Desktop {
        let mut desktop = desktop();
        desktop.active = 1;
        desktop.windows[1].focused = false;
        for (id, title) in [3, 4].into_iter().zip(PRACTICE_TITLES) {
            let mut practice = window(id, 1, id == 4);
            practice.title = title.into();
            desktop.windows.push(practice);
        }
        desktop
    }

    /// A guide whose tour has its practice windows up and ready.
    fn practising(fixture: &SettingsFixture, layout: Layout) -> (Guide, Asked) {
        let guide = guide(fixture, layout);
        let asked = hosted(&guide);
        guide.observe(desktop());
        guide.start(Layout::Scrolling);
        assert_eq!(take(&asked), [Request::Focus(1)]);
        let mut there = desktop();
        there.active = 1;
        guide.observe(there);
        assert_eq!(take(&asked), [Request::Open]);
        guide.observe(practising_desktop());
        assert_eq!(take(&asked), [Request::Focus(1)], "the barrier");
        guide.command_result(2, false);
        (guide, asked)
    }

    #[test]
    fn the_tour_practises_on_an_empty_workspace_or_on_none() {
        let mut desktop = desktop();
        assert_eq!(desktop.empty_workspace(), Some(1));
        // The active one when it is empty, then the next empty one.
        desktop.workspaces = vec![0, 1, 2, 3];
        desktop.active = 2;
        assert_eq!(desktop.empty_workspace(), Some(2));
        desktop.windows.push(window(3, 2, false));
        assert_eq!(desktop.empty_workspace(), Some(3));
        desktop.windows.push(window(4, 3, false));
        assert_eq!(desktop.empty_workspace(), Some(1));
        // A window on every workspace occupies none.
        let mut sticky = window(5, 1, false);
        sticky.everywhere = true;
        desktop.windows.push(sticky);
        assert_eq!(desktop.empty_workspace(), Some(1));
        desktop.windows.push(window(6, 1, false));
        assert_eq!(desktop.empty_workspace(), None);
        assert_eq!(Desktop::default().empty_workspace(), None);
    }

    #[test]
    fn without_an_empty_workspace_the_tour_uses_the_open_windows() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        let asked = hosted(&guide);
        let mut full = desktop();
        full.windows.push(window(3, 1, false));
        guide.observe(full);
        assert!(!guide.uses_practice_windows());
        guide.start(Layout::Scrolling);
        assert!(!guide.uses_practice_windows());
        assert!(guide.handle(Event::WindowOpened));
        guide.skip();
        assert_eq!(take(&asked), []);
    }

    #[test]
    fn the_practice_windows_and_the_switch_advance_no_step() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        let asked = hosted(&guide);
        guide.observe(desktop());
        assert!(guide.uses_practice_windows(), "the offer says so");
        guide.start(Layout::Scrolling);
        let ignored = || {
            assert!(!guide.handle(Event::WorkspaceSwitched));
            assert!(!guide.handle(Event::WindowOpened));
            assert_eq!(guide.step(), Some((1, 12)));
        };
        ignored();
        // Still on the user's workspace: nothing opens there.
        guide.observe(desktop());
        assert_eq!(take(&asked), [Request::Focus(1)]);
        let mut there = desktop();
        there.active = 1;
        guide.observe(there);
        ignored();
        // One of the two is up.
        let mut one = practising_desktop();
        one.windows.pop();
        guide.observe(one);
        ignored();
        guide.observe(practising_desktop());
        assert_eq!(take(&asked), [Request::Open, Request::Focus(1)]);
        // The windows are there, their events may not be yet.
        ignored();
        guide.command_result(1, true);
        ignored();
        guide.command_result(2, false);
        guide.observe(opened_desktop());
        assert!(guide.handle(Event::WindowOpened), "the user's own");
        assert_eq!(guide.step(), Some((2, 12)));
    }

    /// `practising_desktop()` with a window the user opened there.
    fn opened_desktop() -> Desktop {
        let mut desktop = practising_desktop();
        desktop.windows.push(window(9, 1, false));
        desktop
    }

    #[test]
    fn a_practice_windows_late_event_completes_no_step() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for (layout, opened) in [
            (Layout::Mosaic, Reported::from(MosaicEvent::WindowOpened)),
            (Layout::Scrolling, Event::WindowOpened.into()),
        ] {
            let (guide, _) = practising(&fixture, Layout::Windowed);
            guide.start(layout);
            // Listed and settled, then reported open: each of the two, late.
            assert!(!guide.handle(opened), "{layout:?}");
            guide.observe(practising_desktop());
            assert!(!guide.handle(opened), "{layout:?}");
            assert_eq!(guide.step().map(|step| step.0), Some(1), "{layout:?}");
            guide.skip();
        }
    }

    #[test]
    fn the_users_window_completes_step_1_listed_before_or_after_its_event() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let (guide, _) = practising(&fixture, Layout::Windowed);
        guide.observe(opened_desktop());
        assert_eq!(guide.step(), Some((1, 12)), "not without its event");
        assert!(guide.handle(Event::WindowOpened));
        assert_eq!(guide.step(), Some((2, 12)));
        guide.skip();
        // The compositor sends a tick's events before its window list.
        let (guide, _) = practising(&fixture, Layout::Windowed);
        assert!(!guide.handle(Event::WindowOpened));
        guide.observe(opened_desktop());
        assert_eq!(guide.step(), Some((2, 12)));
        guide.observe(opened_desktop());
        assert_eq!(guide.step(), Some((2, 12)), "once");
    }

    /// A practising guide at step 10, "Move the window to another workspace".
    fn at_the_move_step(fixture: &SettingsFixture) -> Guide {
        let (guide, _) = practising(fixture, Layout::Windowed);
        guide.observe(opened_desktop());
        for step in &SCROLLING[..9] {
            assert!(report(&guide, step.done), "{:?}", step.done);
        }
        assert_eq!(guide.step(), Some((10, 12)));
        guide
    }

    /// `opened_desktop()` with the focused practice window moved on.
    fn moved_desktop() -> Desktop {
        let mut desktop = opened_desktop();
        desktop.workspaces = vec![0, 1, 2];
        desktop.active = 2;
        desktop.windows[3].workspace = 2;
        desktop
    }

    fn prompt(guide: &Guide) -> String {
        guide.prompt(&entries(&defaults()), swipes()).unwrap()
    }

    #[test]
    fn moving_the_users_window_does_not_complete_the_move_step() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = at_the_move_step(&fixture);
        // The user's window brought to the practice workspace, and their
        // workspace removed, which renumbers the practice one.
        let mut brought = opened_desktop();
        brought.active = 0;
        brought.workspaces = vec![0];
        for window in &mut brought.windows {
            window.workspace = 0;
        }
        assert!(!guide.handle(Event::WindowMovedToWorkspace));
        guide.observe(brought);
        assert!(!guide.handle(Event::WindowMovedToWorkspace));
        assert_eq!(guide.step(), Some((10, 12)));
    }

    #[test]
    fn moving_a_practice_window_completes_the_move_step_in_either_order() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for event_first in [true, false] {
            let guide = at_the_move_step(&fixture);
            if event_first {
                guide.handle(Event::WindowMovedToWorkspace);
                guide.observe(moved_desktop());
            } else {
                guide.observe(moved_desktop());
                guide.handle(Event::WindowMovedToWorkspace);
            }
            assert_eq!(guide.step(), Some((11, 12)), "{event_first}");
        }
    }

    #[test]
    fn the_last_practice_window_left_completes_the_move_step() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = at_the_move_step(&fixture);
        let lone = |mut desktop: Desktop| {
            desktop.windows.retain(|w| w.id != 3 && w.id != 9);
            desktop
        };
        guide.observe(lone(opened_desktop()));
        assert_eq!(guide.step(), Some((10, 12)));
        guide.observe(lone(moved_desktop()));
        assert_eq!(guide.step(), Some((11, 12)));
    }

    /// `count` workspaces with `windows` as `(id, workspace)`; 3 and 4 are
    /// the practice windows, any other the user's.
    fn listed(active: u32, count: u32, windows: &[(u64, u32)]) -> Desktop {
        Desktop {
            active,
            workspaces: (0..count).collect(),
            windows: windows
                .iter()
                .map(|&(id, workspace)| window(id, workspace, false))
                .collect(),
            ..Desktop::default()
        }
    }

    /// `desktop` with window `id` focused.
    fn focusing(id: u64, mut desktop: Desktop) -> Desktop {
        for window in &mut desktop.windows {
            window.focused = window.id == id;
        }
        desktop
    }

    /// A guide at the move step whose last list is `desktop`, which is not
    /// judged as a change from the lists before it.
    fn at_the_move_step_on(fixture: &SettingsFixture, desktop: Desktop) -> Guide {
        let guide = at_the_move_step(fixture);
        guide.desktop.replace(desktop);
        guide
    }

    #[test]
    fn a_removed_workspace_does_not_complete_the_move_step() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let cases = [
            // The user's window moved down a workspace, then its emptied one
            // removed: only the practice windows change number.
            vec![
                listed(1, 4, &[(1, 0), (2, 1), (3, 2), (4, 2)]),
                listed(0, 4, &[(1, 0), (2, 0), (3, 2), (4, 2)]),
                listed(0, 3, &[(1, 0), (2, 0), (3, 1), (4, 1)]),
            ],
            // The user's only window closed, and its workspace removed.
            vec![
                listed(1, 3, &[(1, 0), (3, 1), (4, 1)]),
                listed(0, 2, &[(3, 0), (4, 0)]),
            ],
            // The user's only window moved to the practice workspace, and
            // the old one removed in the same list.
            vec![
                listed(1, 3, &[(1, 0), (3, 1), (4, 1)]),
                listed(0, 2, &[(1, 0), (3, 0), (4, 0)]),
            ],
            // The same by shortcut, which keeps their window focused.
            vec![
                focusing(1, listed(0, 3, &[(1, 0), (3, 1), (4, 1)])),
                focusing(1, listed(0, 2, &[(1, 0), (3, 0), (4, 0)])),
            ],
            // The same past another of the user's workspaces.
            vec![
                focusing(2, listed(1, 4, &[(1, 0), (2, 1), (3, 2), (4, 2)])),
                focusing(2, listed(1, 3, &[(1, 0), (2, 1), (3, 1), (4, 1)])),
            ],
            // The user's window moved to a workspace inserted before the
            // practice one.
            vec![
                listed(1, 4, &[(1, 0), (2, 2), (3, 1), (4, 1)]),
                listed(2, 4, &[(1, 0), (2, 1), (3, 2), (4, 2)]),
            ],
            // The user's lone window moved to a workspace inserted before
            // its own, which they are on: it keeps its number.
            vec![
                listed(0, 3, &[(1, 0), (3, 1), (4, 1)]),
                listed(1, 4, &[(1, 0), (3, 2), (4, 2)]),
            ],
            // The same by shortcut or window menu: the view follows the
            // window to the new first workspace, so it stays on number 0.
            // The workspace it left is then removed.
            vec![
                listed(0, 3, &[(1, 0), (3, 1), (4, 1)]),
                listed(0, 4, &[(1, 0), (3, 2), (4, 2)]),
                listed(0, 3, &[(1, 0), (3, 1), (4, 1)]),
            ],
            // The same from the practice workspace, when that is the first.
            vec![
                focusing(1, listed(0, 1, &[(1, 0), (3, 0), (4, 0)])),
                focusing(1, listed(0, 2, &[(1, 0), (3, 1), (4, 1)])),
            ],
            // The user's column moved to a new workspace above the practice
            // one (Super+Y), which is not the first: it keeps the number.
            vec![
                focusing(2, listed(1, 3, &[(1, 0), (2, 1), (3, 1), (4, 1)])),
                focusing(2, listed(1, 4, &[(1, 0), (2, 1), (3, 2), (4, 2)])),
            ],
            // The same with one practice window left.
            vec![
                focusing(2, listed(1, 3, &[(1, 0), (2, 1), (4, 1)])),
                focusing(2, listed(1, 4, &[(1, 0), (2, 1), (4, 2)])),
            ],
            // To a new workspace below the user's own (Super+U), which
            // pushes the practice one along.
            vec![
                focusing(2, listed(0, 3, &[(1, 0), (2, 0), (3, 1), (4, 1)])),
                focusing(2, listed(1, 4, &[(1, 0), (2, 1), (3, 2), (4, 2)])),
            ],
        ];
        for (case, lists) in cases.into_iter().enumerate() {
            let mut lists = lists.into_iter();
            let guide = at_the_move_step_on(&fixture, lists.next().unwrap());
            for list in lists {
                guide.handle(Event::WindowMovedToWorkspace);
                guide.observe(list);
                assert_eq!(guide.step(), Some((10, 12)), "case {case}");
            }
        }
    }

    /// The compositor drops the empty last workspace in the same list, so
    /// the list shrinks, but nothing below the practice window went.
    #[test]
    fn a_lone_practice_window_moved_to_the_left_completes_the_move_step() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let alone = focusing(4, listed(1, 3, &[(1, 0), (4, 1)]));
        let cases = [
            // By shortcut, which the view follows.
            [alone.clone(), focusing(4, listed(0, 2, &[(1, 0), (4, 0)]))],
            // By window menu or overview drag, which leave the view behind.
            [alone, listed(1, 2, &[(1, 0), (4, 0)])],
            // From above two workspaces of the user's.
            [
                focusing(4, listed(2, 4, &[(1, 0), (2, 1), (4, 2)])),
                focusing(4, listed(1, 3, &[(1, 0), (2, 1), (4, 1)])),
            ],
            // A column holding both practice windows.
            [
                focusing(4, listed(1, 3, &[(1, 0), (3, 1), (4, 1)])),
                focusing(4, listed(0, 2, &[(1, 0), (3, 0), (4, 0)])),
            ],
        ];
        for (case, [before, after]) in cases.into_iter().enumerate() {
            let guide = at_the_move_step_on(&fixture, before);
            guide.observe(after);
            assert_eq!(guide.step(), Some((11, 12)), "case {case}");
        }
    }

    /// By window menu, which leaves the view behind and focuses a window
    /// that stayed: the list grows by the new last workspace.
    #[test]
    fn a_lone_practice_window_moved_to_the_right_completes_the_move_step() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let cases = [
            [
                listed(1, 3, &[(1, 0), (4, 1)]),
                listed(1, 4, &[(1, 0), (4, 2)]),
            ],
            // From the first workspace, beside a window of the user's.
            [
                focusing(4, listed(0, 1, &[(1, 0), (4, 0)])),
                focusing(1, listed(0, 2, &[(1, 0), (4, 1)])),
            ],
            // The same from a later workspace.
            [
                focusing(4, listed(1, 3, &[(1, 1), (4, 1)])),
                focusing(1, listed(1, 4, &[(1, 1), (4, 2)])),
            ],
        ];
        for (case, [before, after]) in cases.into_iter().enumerate() {
            let guide = at_the_move_step_on(&fixture, before);
            guide.observe(after);
            assert_eq!(guide.step(), Some((11, 12)), "case {case}");
        }
    }

    #[test]
    fn with_no_practice_window_left_any_move_completes_the_move_step() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = at_the_move_step(&fixture);
        guide.observe(desktop());
        assert!(!prompt(&guide).starts_with("Go back"));
        assert!(guide.handle(Event::WindowMovedToWorkspace));
    }

    #[test]
    fn the_move_step_asks_the_user_back_to_a_practice_window() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = at_the_move_step(&fixture);
        let ask = prompt(&guide);
        assert!(ask.starts_with("Move the window to another workspace"));
        // On the user's workspace, to the left of the practice one.
        let mut away = opened_desktop();
        away.active = 0;
        for window in &mut away.windows {
            window.focused = window.id == 2;
        }
        guide.observe(away);
        let back = keys(Some(prompt(&guide)));
        let right = chord(
            &entries(&defaults()),
            "Move to workspace on the right",
            Layout::Scrolling,
        )
        .unwrap();
        assert_eq!(back, format!("Go back to a practice window first: {right}"));
        // The user's window focused on the practice workspace.
        let mut beside = opened_desktop();
        for window in &mut beside.windows {
            window.focused = window.id == 9;
        }
        guide.observe(beside);
        assert_eq!(
            prompt(&guide),
            "Go back to a practice window first: click one"
        );
        guide.observe(opened_desktop());
        assert_eq!(prompt(&guide), ask);
        assert_eq!(guide.step(), Some((10, 12)));
    }

    #[test]
    fn every_end_of_the_tour_closes_the_practice_windows_and_goes_back() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let back = [Request::Activate(2), Request::Close];
        let (guide, asked) = practising(&fixture, Layout::Windowed);
        guide.skip();
        assert_eq!(take(&asked), back);
        guide.skip();
        assert_eq!(take(&asked), [], "once");

        let (guide, asked) = practising(&fixture, Layout::Windowed);
        guide.observe(opened_desktop());
        for step in &SCROLLING {
            if step.done == Event::WindowMovedToWorkspace.into() {
                guide.observe(moved_desktop());
            } else {
                assert!(report(&guide, step.done), "{:?}", step.done);
            }
        }
        assert_eq!(take(&asked), back, "finished");

        for chosen in [Layout::Windowed, Layout::Mosaic] {
            let (guide, asked) = practising(&fixture, Layout::Windowed);
            layout_mode::set(&guide.settings, chosen);
            guide.layout_changed(true);
            assert_eq!(take(&asked), back, "{chosen:?}");
        }
    }

    #[test]
    fn a_lock_closes_the_practice_windows_and_goes_back_after_the_unlock() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let (guide, asked) = practising(&fixture, Layout::Windowed);
        guide.set_locked(true);
        assert_eq!(take(&asked), [Request::Close]);
        guide.observe(practising_desktop());
        guide.set_locked(true);
        assert_eq!(take(&asked), []);
        guide.set_locked(false);
        assert_eq!(take(&asked), [Request::Activate(2)]);
        guide.set_locked(false);
        assert_eq!(take(&asked), []);
    }

    #[test]
    fn the_way_back_follows_the_users_windows() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let way_back = |change: fn(&mut Desktop)| {
            let (guide, asked) = practising(&fixture, Layout::Windowed);
            let mut now = practising_desktop();
            change(&mut now);
            guide.observe(now);
            guide.skip();
            let mut asked = take(&asked);
            assert_eq!(asked.pop(), Some(Request::Close));
            asked
        };
        // The focused window closed, or moved to the practice workspace.
        assert_eq!(
            way_back(|d| d.windows.retain(|w| w.id != 2)),
            [Request::Focus(0)]
        );
        assert_eq!(
            way_back(|d| d.windows[1].workspace = 1),
            [Request::Focus(0)]
        );
        // Workspaces were renumbered.
        assert_eq!(
            way_back(|d| {
                d.workspaces = vec![5, 6];
                d.windows[0].workspace = 5;
                d.windows[1].workspace = 5;
            }),
            [Request::Activate(2)]
        );
        // All of them gone: the workspace, if it is still there.
        assert_eq!(
            way_back(|d| d.windows.retain(|w| w.id > 2)),
            [Request::Focus(0)]
        );
        assert_eq!(
            way_back(|d| {
                d.windows.retain(|w| w.id > 2);
                d.workspaces = vec![1];
            }),
            []
        );
    }

    #[test]
    fn restarting_keeps_the_practice_windows_and_the_way_back() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let (guide, asked) = practising(&fixture, Layout::Mosaic);
        // The user is back on their own workspace and starts over.
        let mut home = opened_desktop();
        home.active = 0;
        guide.observe(home);
        assert!(guide.handle(Event::WindowOpened));
        guide.start(Layout::Scrolling);
        guide.layout_changed(true);
        assert_eq!(guide.step(), Some((1, 12)));
        assert_eq!(take(&asked), [Request::Activate(3)]);
        guide.observe(practising_desktop());
        assert_eq!(take(&asked), [], "no more windows");
        guide.skip();
        assert_eq!(take(&asked), [Request::Activate(2), Request::Close]);
    }

    #[test]
    fn a_new_window_from_a_practice_window_is_the_tours_to_open() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let (guide, asked) = practising(&fixture, Layout::Windowed);
        assert!(guide.new_window(), "no desktop file opens another");
        assert_eq!(take(&asked), [Request::OpenAnother]);
        // The third window is one of the tour's too.
        let mut three = practising_desktop();
        three.windows[3].focused = false;
        let mut third = window(5, 1, true);
        third.title = "Practice Window 3".into();
        three.windows.push(third);
        guide.observe(three.clone());
        assert!(guide.handle(Event::WindowOpened), "asked for by the user");
        assert!(guide.new_window());
        assert_eq!(take(&asked), [Request::OpenAnother]);
        // The user's own window opens its app's, as ever.
        let mut home = three.clone();
        home.active = 0;
        home.windows[4].focused = false;
        home.windows[1].focused = true;
        guide.observe(home);
        assert!(!guide.new_window());
        // With nothing left there to focus, the practice workspace is enough.
        let mut emptied = desktop();
        emptied.active = 1;
        emptied.windows[1].focused = false;
        guide.observe(emptied);
        assert!(guide.new_window());
        assert_eq!(take(&asked), [Request::OpenAnother]);
        guide.skip();
        take(&asked);
        assert!(!guide.new_window(), "no tour");
        assert_eq!(take(&asked), []);
    }

    #[test]
    fn taking_the_tour_without_an_offer_answers_it() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = unoffered(&fixture, Layout::Windowed);
        guide.start(Layout::Scrolling);
        assert_eq!(offer_value(&guide), "tour");
        guide.skip();
        switch(&guide, Layout::Scrolling, true);
        assert!(guide.offering().is_none(), "the tour just taken");
        // One that does not start answers nothing.
        let guide = unoffered(&fixture, Layout::Windowed);
        guide.set_locked(true);
        guide.start(Layout::Scrolling);
        assert_eq!(offer_value(&guide), "not-offered");
    }

    #[test]
    fn restarting_on_the_practice_workspace_stays_there() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let (guide, asked) = practising(&fixture, Layout::Windowed);
        // One practice window was moved to another workspace.
        let mut moved = practising_desktop();
        moved.windows[2].workspace = 0;
        guide.observe(moved);
        guide.start(Layout::Scrolling);
        assert_eq!(guide.step(), Some((1, 12)));
        assert_eq!(take(&asked), []);
    }

    #[test]
    fn restarting_with_no_practice_window_left_sets_the_practice_up_again() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let (guide, asked) = practising(&fixture, Layout::Windowed);
        let mut closed = practising_desktop();
        closed.windows.truncate(2);
        guide.observe(closed.clone());
        guide.start(Layout::Scrolling);
        assert_eq!(take(&asked), [Request::Close, Request::Open]);
        assert!(!guide.handle(Event::WindowOpened), "the tour's own");
        let mut again = practising_desktop();
        again.windows[2].id = 5;
        again.windows[3].id = 6;
        guide.observe(again.clone());
        assert_eq!(take(&asked), [Request::Focus(1)], "the barrier");
        guide.command_result(3, false);
        again.windows.push(window(9, 1, false));
        guide.observe(again.clone());
        assert!(guide.handle(Event::WindowOpened));
        // The way back is still to where the user first was.
        guide.skip();
        assert_eq!(take(&asked), [Request::Activate(2), Request::Close]);

        // With every workspace taken since, back to the user's windows.
        let (guide, asked) = practising(&fixture, Layout::Windowed);
        closed.windows.push(window(7, 1, true));
        guide.observe(closed);
        guide.start(Layout::Scrolling);
        assert_eq!(take(&asked), [Request::Close, Request::Activate(2)]);
        assert!(!guide.uses_practice_windows());
        assert!(guide.handle(Event::WindowOpened));
    }

    #[test]
    fn a_refused_switch_leaves_the_tour_on_the_open_windows() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        let asked = hosted(&guide);
        guide.observe(desktop());
        guide.start(Layout::Scrolling);
        guide.command_result(1, false);
        assert!(!guide.uses_practice_windows());
        assert!(guide.handle(Event::WindowOpened));
        assert_eq!(take(&asked), [Request::Focus(1)]);
    }

    #[test]
    fn leaving_scrolling_before_the_windows_are_up_ends_the_tour() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        let asked = hosted(&guide);
        guide.observe(desktop());
        guide.start(Layout::Scrolling);
        assert!(guide.handle(Event::LayoutLeft));
        assert_eq!(guide.step(), None);
        assert_eq!(take(&asked), [Request::Focus(1), Request::Activate(2)]);
    }

    #[test]
    fn only_a_whole_layout_event_is_taken_from_a_feature() {
        let body = features::encode(&Event::ColumnMoved).unwrap();
        assert_eq!(
            event("layout_event", &body),
            Some(Event::ColumnMoved.into())
        );
        assert_eq!(event("another_feature", &body), None);
        for malformed in [vec![], vec![255], vec![0, 0]] {
            assert_eq!(event("layout_event", &FeatureBody::new(malformed)), None);
        }
    }

    const DESKTOP_EVENTS: [DesktopEvent; 4] = [
        DesktopEvent::OverviewOpened,
        DesktopEvent::AppsShown,
        DesktopEvent::CalendarClosed,
        DesktopEvent::QuickSettingsClosed,
    ];

    /// `guide` in the whole tour at `part`, by way of the steps before it.
    fn take_to_part(guide: &Guide, part: usize) {
        guide.start(Layout::Windowed);
        let desktop = DESKTOP_EVENTS.map(Reported::from);
        let scrolling = SCROLLING.iter().map(|step| step.done);
        let mut events = desktop.into_iter().chain(scrolling);
        while guide.part() != Some((part, 3)) {
            if let Some(offered) = guide.offering() {
                guide.start(offered);
                continue;
            }
            let event = events.next().unwrap();
            assert!(report(guide, event), "{event:?}");
        }
    }

    #[test]
    fn the_whole_tour_goes_through_every_part_and_back_to_the_layout() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for before in Layout::ALL {
            let guide = unoffered(&fixture, before);
            guide.start(Layout::Windowed);
            assert_eq!(guide.part(), Some((1, 3)));
            assert_eq!(guide.step(), Some((1, 4)));
            take_to_part(&guide, 2);
            assert_eq!(guide.tour_layout(), Some(Layout::Scrolling));
            assert_eq!(guide.step(), Some((1, 12)));
            take_to_part(&guide, 3);
            assert_eq!(guide.tour_layout(), Some(Layout::Mosaic));
            for event in &MOSAIC_EVENTS[..4] {
                assert!(guide.handle(*event));
            }
            // Super+Shift+T in Mosaic goes to Scrolling.
            switch(&guide, Layout::Scrolling, true);
            assert_eq!(guide.step(), None);
            assert_eq!(layout_mode::current(&guide.settings), before);
            assert_eq!(guide.offering(), None);
            assert_eq!(offer_value(&guide), "tour");
        }
    }

    #[test]
    fn the_last_step_goes_on_once_whichever_reports_it_first() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for setting_first in [true, false] {
            let guide = guide(&fixture, Layout::Windowed);
            take_to_part(&guide, 2);
            for step in &SCROLLING[..11] {
                assert!(guide.handle(step.done));
            }
            if setting_first {
                switch(&guide, Layout::Windowed, true);
                assert!(!guide.handle(Event::LayoutLeft));
            } else {
                assert!(report(&guide, Event::LayoutLeft));
            }
            assert_eq!(guide.offering(), Some(Layout::Mosaic), "{setting_first}");
            assert_eq!(guide.part(), None, "{setting_first}");
            guide.start(Layout::Mosaic);
            assert_eq!(guide.part(), Some((3, 3)), "{setting_first}");
            assert_eq!(guide.step(), Some((1, 5)));
            guide.skip();
        }
    }

    #[test]
    fn the_whole_tour_offers_each_part_before_it_starts() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        guide.start(Layout::Windowed);
        for event in DESKTOP_EVENTS {
            assert!(report(&guide, event));
        }
        assert_eq!(guide.offering(), Some(Layout::Scrolling));
        assert_eq!(guide.tour_layout(), None);
        assert_eq!(guide.part(), None);
        guide.start(Layout::Scrolling);
        assert_eq!(guide.part(), Some((2, 3)));
        for step in &SCROLLING {
            assert!(report(&guide, step.done));
        }
        assert_eq!(guide.offering(), Some(Layout::Mosaic));
        assert_eq!(guide.tour_layout(), None);
        guide.start(Layout::Mosaic);
        assert_eq!(guide.part(), Some((3, 3)));
        for event in MOSAIC_EVENTS {
            assert!(report(&guide, event));
        }
        assert_eq!(guide.offering(), None);
        assert_eq!(guide.step(), None);
    }

    #[test]
    fn a_part_can_be_skipped_and_the_whole_tour_ended() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let whole = guide(&fixture, Layout::Scrolling);
        whole.start(Layout::Windowed);
        whole.next_part();
        assert_eq!(whole.offering(), Some(Layout::Scrolling));
        whole.start(Layout::Scrolling);
        assert_eq!(whole.part(), Some((2, 3)));
        whole.next_part();
        assert_eq!(whole.offering(), Some(Layout::Mosaic));
        whole.start(Layout::Mosaic);
        assert_eq!(whole.part(), Some((3, 3)));
        whole.skip();
        assert_eq!(whole.step(), None);
        assert_eq!(layout_mode::current(&whole.settings), Layout::Scrolling);
        // A layout's own tour has no parts.
        whole.start(Layout::Mosaic);
        assert_eq!(whole.part(), None);
        whole.skip();
    }

    #[test]
    fn skipping_a_parts_offer_goes_on_to_the_next() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = unoffered(&fixture, Layout::Windowed);
        guide.start(Layout::Windowed);
        guide.next_part();
        assert_eq!(guide.offering(), Some(Layout::Scrolling));
        guide.decline();
        assert_eq!(guide.offering(), Some(Layout::Mosaic));
        assert_eq!(offer_value(&guide), "skip");
        guide.start(Layout::Mosaic);
        assert_eq!(guide.part(), Some((3, 3)));
        // End Tour, from the offer of part 2.
        guide.start(Layout::Windowed);
        guide.next_part();
        guide.skip();
        assert_eq!(guide.offering(), None);
        assert_eq!(guide.step(), None);
        assert_eq!(layout_mode::current(&guide.settings), Layout::Windowed);
    }

    #[test]
    fn leaving_a_layout_midway_ends_the_whole_tour() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for part in [1, 2] {
            let guide = guide(&fixture, Layout::Windowed);
            take_to_part(&guide, part);
            switch(&guide, Layout::Mosaic, false);
            assert_eq!(guide.step(), None, "part {part}");
            assert_eq!(layout_mode::current(&guide.settings), Layout::Mosaic);
        }
    }

    #[test]
    fn the_whole_tour_keeps_its_practice_windows_between_layouts() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        let asked = hosted(&guide);
        guide.observe(desktop());
        guide.start(Layout::Windowed);
        assert_eq!(take(&asked), [], "the desktop part opens nothing");
        assert!(!guide.uses_practice_windows());
        guide.next_part();
        assert_eq!(guide.offering(), Some(Layout::Scrolling));
        assert_eq!(take(&asked), []);
        guide.start(Layout::Scrolling);
        assert_eq!(take(&asked), [Request::Focus(1)]);
        let mut there = desktop();
        there.active = 1;
        guide.observe(there);
        guide.observe(practising_desktop());
        assert_eq!(take(&asked), [Request::Open, Request::Focus(1)]);
        guide.command_result(3, false);
        guide.next_part();
        assert_eq!(guide.offering(), Some(Layout::Mosaic));
        assert_eq!(guide.tour_layout(), None);
        assert!(guide.uses_practice_windows());
        assert_eq!(take(&asked), [], "the same windows wait for the answer");
        guide.start(Layout::Mosaic);
        assert_eq!(guide.part(), Some((3, 3)));
        assert_eq!(take(&asked), [], "the same windows");
        guide.skip();
        assert_eq!(take(&asked), [Request::Activate(2), Request::Close]);
    }

    #[test]
    fn the_whole_tour_started_over_a_layouts_closes_its_practice_windows() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let (guide, asked) = practising(&fixture, Layout::Windowed);
        guide.start(Layout::Windowed);
        assert_eq!(guide.part(), Some((1, 3)));
        assert!(!guide.uses_practice_windows());
        assert_eq!(take(&asked), [Request::Activate(2), Request::Close]);
    }

    #[test]
    fn the_overview_and_app_grid_count_as_they_open() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        let shown = |overview, apps| Desktop {
            overview,
            apps,
            ..desktop()
        };
        // Open since login, under the welcome dialog.
        guide.observe(shown(true, false));
        guide.start(Layout::Windowed);
        guide.observe(shown(true, false));
        assert_eq!(guide.step(), Some((1, 4)));
        guide.observe(shown(false, false));
        guide.observe(shown(true, false));
        assert_eq!(guide.step(), Some((2, 4)));
        guide.observe(shown(true, true));
        assert_eq!(guide.step(), Some((3, 4)));
        // Super+A does both at once.
        guide.observe(shown(false, false));
        guide.start(Layout::Windowed);
        guide.observe(shown(true, true));
        assert_eq!(guide.step(), Some((3, 4)));
        guide.skip();
    }

    #[test]
    fn a_desktop_prompt_names_keys_and_a_pointers_way() {
        let all = entries(&defaults());
        let mut tour = Tour::new(Layout::Windowed);
        for event in DESKTOP_EVENTS {
            let step = &tour.left[0];
            assert!(!step.pointer.is_empty());
            for row in step.rows {
                assert!(chord(&all, row, Layout::Windowed).is_some(), "{row}");
            }
            assert!(tour.prompt(&all, swipes()).is_some());
            assert!(tour.handle(event));
        }
        assert!(tour.finished());
        // GNOME 51's default is no single key's name.
        let sources = Sources {
            overlay_key: Some("Super".into()),
            ..defaults()
        };
        let prompt = Tour::new(Layout::Windowed).prompt(&entries(&sources), swipes());
        assert_eq!(
            prompt.unwrap(),
            "Open the overview, where you see your windows and search: Super; or swipe up \
             with three fingers; or click the workspace pill in the top bar"
        );
    }

    #[test]
    fn only_the_overview_steps_point_at_the_workspace_pill() {
        let mut desktop = Tour::new(Layout::Windowed);
        for event in DESKTOP_EVENTS {
            assert_eq!(
                desktop.points_at_workspace_pill(),
                event == DesktopEvent::OverviewOpened
            );
            assert!(desktop.handle(event));
        }
        let mut scrolling = Tour::new(Layout::Scrolling);
        for step in &SCROLLING {
            assert_eq!(
                scrolling.points_at_workspace_pill(),
                step.done == Reported::Scrolling(Event::OverviewOpened),
                "{:?}",
                step.done
            );
            assert!(scrolling.handle(step.done));
        }
    }

    const MOSAIC_EVENTS: [MosaicEvent; 5] = [
        MosaicEvent::WindowOpened,
        MosaicEvent::WindowClosed,
        MosaicEvent::WindowOverflowed,
        MosaicEvent::WindowDropped,
        MosaicEvent::LayoutLeft,
    ];

    #[test]
    fn each_mosaic_step_advances_only_on_its_own_event() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        guide.start(Layout::Mosaic);
        assert_eq!(layout_mode::current(&guide.settings), Layout::Mosaic);
        for (number, expected) in (1..).zip(MOSAIC_EVENTS) {
            assert_eq!(guide.step(), Some((number, 5)));
            for other in MOSAIC_EVENTS
                .into_iter()
                .filter(|event| ![expected, MosaicEvent::LayoutLeft].contains(event))
            {
                assert!(!guide.handle(other), "{other:?} at {expected:?}");
            }
            assert!(report(&guide, expected));
        }
        assert_eq!(guide.step(), None);
    }

    #[test]
    fn a_tour_takes_no_event_of_the_other_layout() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        guide.start(Layout::Mosaic);
        assert!(!guide.handle(Event::WindowOpened));
        assert!(!guide.handle(Event::LayoutLeft));
        assert_eq!(guide.step(), Some((1, 5)));
        guide.start(Layout::Scrolling);
        assert!(!guide.handle(MosaicEvent::WindowOpened));
        assert!(!guide.handle(MosaicEvent::LayoutLeft));
        assert_eq!(guide.step(), Some((1, 12)));
    }

    #[test]
    fn skipping_the_mosaic_tour_restores_the_layout_and_offers_nothing() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for before in Layout::ALL {
            let guide = unoffered(&fixture, before);
            guide.settings.reset("mosaic-tour-offer");
            guide.start(Layout::Mosaic);
            guide.layout_changed(true);
            assert_eq!(guide.tour_layout(), Some(Layout::Mosaic));
            assert_eq!(guide.settings.string("mosaic-tour-offer"), "tour");
            guide.skip();
            guide.layout_changed(true);
            assert_eq!(layout_mode::current(&guide.settings), before);
            assert!(guide.offering().is_none(), "from {before:?}");
            assert_eq!(offer_value(&guide), "not-offered", "from {before:?}");
        }
    }

    #[test]
    fn switching_layouts_or_locking_ends_the_mosaic_tour() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        for chosen in [Layout::Windowed, Layout::Scrolling] {
            let (guide, asked) = practising(&fixture, Layout::Windowed);
            guide.start(Layout::Mosaic);
            take(&asked);
            switch(&guide, chosen, true);
            assert_eq!(guide.step(), None, "{chosen:?}");
            assert_eq!(take(&asked), [Request::Activate(2), Request::Close]);
            assert_eq!(layout_mode::current(&guide.settings), chosen);
        }
        let guide = guide(&fixture, Layout::Windowed);
        guide.start(Layout::Mosaic);
        guide.set_locked(true);
        assert_eq!(guide.step(), None);
        assert_eq!(layout_mode::current(&guide.settings), Layout::Windowed);
    }

    #[test]
    fn the_other_tour_replaces_one_under_way_and_keeps_the_way_back() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let (guide, asked) = practising(&fixture, Layout::Windowed);
        guide.start(Layout::Mosaic);
        guide.layout_changed(true);
        assert_eq!(guide.step(), Some((1, 5)));
        assert_eq!(take(&asked), [], "the same practice windows");
        guide.skip();
        assert_eq!(layout_mode::current(&guide.settings), Layout::Windowed);
        assert_eq!(take(&asked), [Request::Activate(2), Request::Close]);
    }

    #[test]
    fn a_mosaic_prompt_names_keys_that_work_in_mosaic() {
        let all = entries(&defaults());
        let mut tour = Tour::new(Layout::Mosaic);
        let mut prompts = Vec::new();
        for event in MOSAIC_EVENTS {
            let step = &tour.left[0];
            assert!(!step.pointer.is_empty());
            for row in step.rows {
                assert!(chord(&all, row, Layout::Mosaic).is_some(), "{row}");
            }
            prompts.push(tour.prompt(&all, swipes()).unwrap());
            assert!(tour.handle(event));
        }
        assert!(prompts[0].starts_with("Open a window and watch"));
        assert!(prompts[0].contains(": Super+Enter; or "), "{}", prompts[0]);
        assert!(prompts[1].contains("Alt+F4"), "{}", prompts[1]);
        assert!(prompts[2].contains("workspace of its own"));
        assert!(
            prompts[3].starts_with(
                "Drag or swap a window to a new place: Super+Ctrl+Shift+arrows; \
                 or drag its title bar"
            ),
            "{}",
            prompts[3]
        );
        assert!(prompts[4].contains("Super+Shift+T"), "{}", prompts[4]);
    }

    #[test]
    fn the_mosaic_swap_step_says_how_to_reach_a_tiled_window() {
        // The window that did not fit has the focus, and no place to swap.
        let mut tour = Tour::new(Layout::Mosaic);
        for event in &MOSAIC_EVENTS[..3] {
            assert!(tour.handle(*event));
        }
        let prompt = tour.prompt(&entries(&defaults()), swipes()).unwrap();
        assert!(
            prompt.ends_with(
                ". To swap by keyboard, focus a tiled window first: \
                 Super+Ctrl+arrows. If the window that did \
                 not fit took you to another workspace, go back before that: Super+Page Up"
            ),
            "{prompt}"
        );
    }

    #[test]
    fn a_mosaic_prompt_leaves_out_a_swap_chord_bound_elsewhere() {
        // The compositor leaves a chord the user bound to the shell.
        let mut sources = defaults();
        sources.custom.push((
            "Terminal".into(),
            "<Control><Shift><Super>Left".into(),
            "ptyxis".into(),
        ));
        let mut tour = Tour::new(Layout::Mosaic);
        for event in &MOSAIC_EVENTS[..3] {
            assert!(tour.handle(*event));
        }
        assert_eq!(
            keys(tour.prompt(&entries(&sources), swipes())),
            "Drag or swap a window to a new place: Super+Ctrl+Shift+→ or \
             Super+Ctrl+Shift+↑ or Super+Ctrl+Shift+↓"
        );
    }

    #[test]
    fn finishing_a_tour_restores_the_layout_and_offers_nothing() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        // Mosaic's keys switch to Scrolling; the report and the setting come
        // in either order.
        for reported_first in [true, false] {
            fixture
                .settings("org.tuna.shell.wm")
                .reset("scrolling-tour-offer");
            let guide = guide(&fixture, Layout::Windowed);
            guide.start(Layout::Mosaic);
            guide.layout_changed(true);
            for event in &MOSAIC_EVENTS[..4] {
                assert!(guide.handle(*event));
            }
            if reported_first {
                // The compositor's write of the setting is still to come: a
                // restore now would be lost under it.
                assert!(!guide.handle(MosaicEvent::LayoutLeft));
                assert_eq!(layout_mode::current(&guide.settings), Layout::Mosaic);
            }
            layout_mode::set(&guide.settings, Layout::Scrolling);
            guide.layout_changed(true);
            assert_eq!(guide.step(), None);
            assert_eq!(layout_mode::current(&guide.settings), Layout::Windowed);
            assert!(!guide.handle(MosaicEvent::LayoutLeft));
            guide.layout_changed(true);
            assert_eq!(guide.offering(), None, "{reported_first}");
        }
    }

    #[test]
    fn finishing_a_tour_started_with_its_layout_on_stays_in_it() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let scrolling = SCROLLING.map(|step| step.done);
        let mosaic = MOSAIC_EVENTS.map(Reported::from);
        // The offer card's way in: the user turned the layout on, then took
        // the tour. The last step's keys leave it.
        for (layout, events) in [
            (Layout::Scrolling, &scrolling[..]),
            (Layout::Mosaic, &mosaic[..]),
        ] {
            for key in ["scrolling-tour-offer", "mosaic-tour-offer"] {
                fixture.settings("org.tuna.shell.wm").reset(key);
            }
            let guide = guide(&fixture, layout);
            guide.start(layout);
            for event in events {
                assert!(report(&guide, *event), "{event:?}");
            }
            assert_eq!(guide.step(), None);
            assert_eq!(layout_mode::current(&guide.settings), layout);
            guide.layout_changed(true);
            assert_eq!(guide.offering(), None, "{layout:?}");
        }
    }

    #[test]
    fn a_finished_tour_says_so_and_which_layout_is_on() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let scrolling = SCROLLING.map(|step| step.done);
        for (before, says) in [
            (
                Layout::Windowed,
                "Tour complete. Your previous layout was restored: Windowed is on.",
            ),
            // The tour did not turn Scrolling on, so there is nothing to
            // say it took back.
            (Layout::Scrolling, "Tour complete. Scrolling is on."),
        ] {
            let guide = guide(&fixture, before);
            guide.start(Layout::Scrolling);
            for event in scrolling {
                assert_eq!(guide.completion(), None);
                assert!(report(&guide, event));
            }
            guide.layout_changed(true);
            let done = guide.completion().expect("a finished tour");
            assert_eq!(done.title(), "Scrolling Tour");
            assert_eq!(done.message(), says);
            guide.dismiss();
            assert_eq!(guide.completion(), None);
        }
    }

    #[test]
    fn only_the_last_part_of_the_whole_tour_completes_it() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        guide.start(Layout::Windowed);
        for event in DESKTOP_EVENTS {
            assert!(report(&guide, event));
        }
        guide.start(Layout::Scrolling);
        for step in &SCROLLING {
            assert!(report(&guide, step.done));
        }
        assert_eq!(guide.offering(), Some(Layout::Mosaic));
        assert_eq!(guide.completion(), None);
        guide.start(Layout::Mosaic);
        for event in MOSAIC_EVENTS {
            assert!(report(&guide, event));
        }
        let done = guide.completion().expect("a finished tour");
        assert_eq!(done.title(), WHOLE_TOUR);
        // A later switch makes it untrue, and a new tour replaces it.
        switch(&guide, Layout::Mosaic, false);
        assert_eq!(guide.completion(), None);
    }

    #[test]
    fn an_unfinished_tour_says_nothing_of_completing() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        let guide = guide(&fixture, Layout::Windowed);
        let finish = || {
            guide.start(Layout::Scrolling);
            for step in &SCROLLING {
                assert!(report(&guide, step.done));
            }
            assert!(guide.completion().is_some());
        };
        finish();
        guide.start(Layout::Scrolling);
        assert_eq!(guide.completion(), None, "a new tour");
        guide.skip();
        assert_eq!(guide.completion(), None, "skipped");
        guide.start(Layout::Windowed);
        guide.skip();
        assert_eq!(guide.completion(), None, "ended");
        guide.start(Layout::Scrolling);
        switch(&guide, Layout::Mosaic, false);
        assert_eq!(guide.completion(), None, "left early");
        finish();
        guide.set_locked(true);
        assert_eq!(guide.completion(), None, "locked");
    }

    #[test]
    fn only_a_whole_mosaic_event_is_taken_from_a_feature() {
        let body = features::encode(&MosaicEvent::WindowDropped).unwrap();
        assert_eq!(
            event("mosaic_event", &body),
            Some(MosaicEvent::WindowDropped.into())
        );
        assert_eq!(event("mosaic_event", &FeatureBody::new(vec![255])), None);
    }

    #[test]
    fn every_row_a_step_names_is_bound_by_default() {
        let all = entries(&defaults());
        for row in SCROLLING.iter().flat_map(|step| step.rows) {
            assert!(chord(&all, row, Layout::Scrolling).is_some(), "{row}");
        }
        let prompt = |event| keys(tour_at(event).prompt(&all, swipes()));
        assert_eq!(
            prompt(Event::ColumnMoved),
            "Move the column left or right: Super+Shift+← or Super+Shift+→"
        );
        assert_eq!(
            prompt(Event::WindowLeftColumn),
            "Take a window out of the column: Super+O"
        );
        assert_eq!(prompt(Event::OverviewOpened), "Open the overview: Super");
    }

    #[test]
    fn the_join_step_says_which_key_works_where() {
        let all = entries(&defaults());
        assert_eq!(
            keys(tour_at(Event::WindowJoinedColumn).prompt(&all, swipes())),
            "Put two windows in one column: Super+Shift+[ joins the column on the left, \
             or Super+I takes a window from the column on the right"
        );
    }

    #[test]
    fn step_two_opens_a_window_when_there_is_no_other_to_focus() {
        let _guard = crate::test_dispatch_guard();
        let fixture = wm_fixture();
        // Both practice windows closed, then one opened; and both still there.
        for closed in [true, false] {
            let (guide, asked) = practising(&fixture, Layout::Windowed);
            let mut there = practising_desktop();
            if closed {
                there.windows.retain(|w| ![3, 4].contains(&w.id));
            }
            let mut third = window(5, 1, true);
            third.title = "Practice Window 3".into();
            there.windows.push(third);
            guide.observe(there);
            assert!(guide.handle(Event::WindowOpened));
            let expected: &[Request] = if closed { &[Request::OpenAnother] } else { &[] };
            assert_eq!(take(&asked), expected, "closed: {closed}");
            // The one the tour opens does not take the step.
            assert!(!guide.handle(Event::WindowOpened));
            assert_eq!(guide.step(), Some((2, 12)));
            guide.skip();
            take(&asked);
        }
    }

    #[test]
    fn a_prompt_leaves_out_a_chord_scroll_mode_takes() {
        let all = entries(&defaults());
        // Scroll mode moves the whole workspace with GNOME's first chord.
        assert_eq!(
            keys(tour_at(Event::WindowMovedToWorkspace).prompt(&all, swipes())),
            "Move the window to another workspace: Super+Alt+Shift+← or Super+Alt+Shift+→"
        );
        // Rebound out of the way, it is the window's again.
        let sources = Sources {
            strip: strip_keys(|settings| {
                for key in ["move-workspace-up", "move-workspace-down"] {
                    settings.set_strv(key, Vec::<&str>::new()).unwrap();
                }
            }),
            ..defaults()
        };
        assert_eq!(
            keys(tour_at(Event::WindowMovedToWorkspace).prompt(&entries(&sources), swipes())),
            "Move the window to another workspace: Super+Shift+Page Up or Super+Shift+Page Down"
        );
    }

    #[test]
    fn a_prompt_follows_the_current_binding() {
        let tour = tour_at(Event::WorkspaceSwitched);
        let bound = |target, accelerator: &str| Binding {
            action: Action::Workspace(target),
            accelerator: accelerator.into(),
            modes: tuna_shell_control::MODE_NORMAL,
            flags: 0,
        };
        let mut sources = Sources {
            bindings: vec![
                bound(Target::Left, "<Super>F7"),
                bound(Target::Right, "<Super>F8"),
            ],
            // A custom shortcut's name does not make it the action.
            custom: vec![(
                "Move to workspace on the left".into(),
                "<Super>F1".into(),
                "true".into(),
            )],
            ..Sources::default()
        };
        let prompt = |sources: &Sources| keys(tour.prompt(&entries(sources), swipes()));
        assert_eq!(
            prompt(&sources),
            "Switch to another workspace: Super+F7 or Super+F8"
        );
        sources.bindings[1].accelerator = "<Control>F9".into();
        assert_eq!(
            prompt(&sources),
            "Switch to another workspace: Super+F7 or Ctrl+F9"
        );
        sources.bindings.remove(0);
        assert_eq!(prompt(&sources), "Switch to another workspace: Ctrl+F9");
        sources.bindings.clear();
        assert_eq!(
            tour.prompt(&entries(&sources), swipes()).unwrap(),
            "Switch to another workspace: swipe up or down with three fingers; \
             or click one in the overview"
        );
    }

    #[test]
    fn a_strip_prompt_follows_the_strip_keybindings() {
        let tour = tour_at(Event::ColumnWidthAdjusted);
        let prompt = |strip| {
            let sources = Sources {
                strip,
                ..Sources::default()
            };
            keys(tour.prompt(&entries(&sources), swipes()))
        };
        assert_eq!(
            prompt(strip_keys(|_| ())),
            "Make the column a little wider or narrower: Super+= or Super+-"
        );
        let rebound = strip_keys(|settings| {
            settings
                .set_strv("increase-column-width", ["<Super>F7"])
                .unwrap();
            settings.set_strv("decrease-column-width", [""; 0]).unwrap();
        });
        assert_eq!(
            prompt(rebound),
            "Make the column a little wider or narrower: Super+F7"
        );
    }

    #[test]
    fn every_step_can_be_done_without_the_keyboard() {
        let all = entries(&defaults());
        for step in &SCROLLING {
            let prompt = tour_at(step.done).prompt(&all, swipes()).unwrap();
            assert!(!step.pointer.is_empty());
            assert!(
                prompt.ends_with(&format!("; or {}", step.pointer)),
                "{prompt}"
            );
        }
        let prompt = |event| tour_at(event).prompt(&all, swipes()).unwrap();
        assert_eq!(
            prompt(Event::ViewMoved),
            "Slide the view along the strip: Super+[ or Super+]; \
             or swipe sideways with three fingers; \
             or drag a window's side edge to make it wider, with another window still showing, \
             then drag that other window's title bar to the left or right edge of the screen"
        );
        assert_eq!(
            prompt(Event::OverviewOpened),
            "Open the overview: Super; or swipe up with four fingers; \
             or click the start of the top bar, before the workspace pill"
        );
        assert!(prompt(Event::LayoutLeft).contains(crate::layout_mode::TITLE));
    }

    #[test]
    fn a_prompt_names_the_swipe_the_strip_settings_give() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let settings = fixture.settings("org.tuna.shell.strip");
        assert_eq!(Swipes::read(Some(&settings)), swipes());
        let (three, four) = ("three", "four");
        let off = "disabled";
        for (mode, strip, workspace, view, switch, overview) in [
            (
                "niri",
                three,
                three,
                Some(three),
                Some("up or down with three"),
                four,
            ),
            (
                "niri",
                four,
                three,
                Some(four),
                Some("up or down with three"),
                four,
            ),
            (
                "niri",
                three,
                four,
                Some(three),
                Some("up or down with four"),
                three,
            ),
            ("niri", three, off, Some(three), None, three),
            ("niri", four, off, Some(four), None, three),
            ("niri", off, off, None, None, three),
            (
                "gnome",
                four,
                four,
                None,
                Some("sideways with three"),
                three,
            ),
        ] {
            settings.set_string("touchpad-swipe", mode).unwrap();
            settings.set_string("strip-swipe-fingers", strip).unwrap();
            settings
                .set_string("workspace-swipe-fingers", workspace)
                .unwrap();
            let swipe = |event| {
                let prompt = tour_at(event).prompt(&[], Swipes::read(Some(&settings)));
                let prompt = prompt.unwrap();
                let swipe = prompt.split_once("swipe ")?.1;
                Some(swipe.split_once(" fingers")?.0.to_owned())
            };
            let case = (mode, strip, workspace);
            assert_eq!(
                swipe(Event::ViewMoved),
                view.map(|n| format!("sideways with {n}")),
                "{case:?}"
            );
            assert_eq!(
                swipe(Event::WorkspaceSwitched).as_deref(),
                switch,
                "{case:?}"
            );
            assert_eq!(
                swipe(Event::OverviewOpened),
                Some(format!("up with {overview}")),
                "{case:?}"
            );
            // The other steps have no swipe.
            assert_eq!(swipe(Event::ColumnMoved), None);
        }
    }

    #[test]
    fn each_layout_offers_its_tour_once_and_keeps_the_answer() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let settings = fixture.settings("org.tuna.shell.wm");
        assert!(!take_offer(&settings, Layout::Windowed));
        for (layout, key, answer, kept) in [
            (
                Layout::Scrolling,
                "scrolling-tour-offer",
                Answer::Tour,
                "tour",
            ),
            (Layout::Mosaic, "mosaic-tour-offer", Answer::Skip, "skip"),
        ] {
            assert_eq!(settings.string(key), "not-offered");
            assert!(take_offer(&settings, layout));
            // Left unanswered, it does not come back.
            assert_eq!(settings.string(key), "offered");
            assert!(!take_offer(&settings, layout));
            remember_answer(&settings, layout, answer);
            // A new login reads the same answer.
            let login = fixture.settings("org.tuna.shell.wm");
            assert_eq!(login.string(key), kept);
            assert!(!take_offer(&login, layout));
        }
    }

    #[test]
    fn an_older_schema_without_the_keys_offers_nothing() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(
            "<schemalist><schema id='org.tuna.shell.wm' path='/org/tuna/shell/wm/'>\
             <key name='corner-tiling' type='b'><default>false</default></key>\
             </schema></schemalist>",
        );
        let settings = fixture.settings("org.tuna.shell.wm");
        assert!(!take_offer(&settings, Layout::Scrolling));
        // Nor does one without the swipe keys abort.
        assert_eq!(Swipes::read(Some(&settings)), swipes());
        remember_answer(&settings, Layout::Scrolling, Answer::Skip);
    }

    #[test]
    fn the_card_says_which_part_of_the_whole_tour_it_is_in() {
        assert_eq!(progress(Layout::Mosaic, None, (2, 5)), "Step 2 of 5");
        assert_eq!(
            progress(Layout::Windowed, Some((1, 3)), (1, 4)),
            "Part 1 of 3: Desktop, step 1 of 4"
        );
        assert_eq!(card_title(Layout::Scrolling, Some((2, 3))), "Tuna Tour");
        assert_eq!(card_title(Layout::Scrolling, None), "Scrolling Tour");
    }
}
