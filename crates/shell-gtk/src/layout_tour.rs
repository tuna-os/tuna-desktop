//! The hands-on tour of a window layout (#2015): what it asks for, step by
//! step, and whether it was offered yet. It draws nothing and touches no
//! window. Its owner feeds it what the compositor reports and shows
//! [`Tour::prompt`].
//!
//! Only Scrolling has steps so far; Mosaic has its offer key alone.

use gio::prelude::*;

use crate::layout_mode::Layout;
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

/// `layout`'s offer key in `org.tuna.shell.wm`; Windowed has no tour.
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
            eprintln!("tuna-shell-gtk: saving {key} failed: {error}");
        }
    }
}

/// Something the compositor reports the user did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    WindowOpened,
    ColumnFocused,
    ColumnMoved,
    /// The column took another of the preset widths.
    ColumnWidthCycled,
    /// The column grew or shrank to a width of its own.
    ColumnWidthAdjusted,
    WindowJoinedColumn,
    WindowLeftColumn,
    /// The view moved along the strip: drift keys or a swipe.
    ViewMoved,
    WorkspaceSwitched,
    WindowMovedToWorkspace,
    OverviewOpened,
    /// The session left the tour's layout.
    LayoutLeft,
}

/// One thing to try.
#[derive(Debug)]
struct Step {
    /// What to do, without the keys.
    ask: &'static str,
    /// The keyboard shortcuts overlay's rows that do it.
    rows: &'static [&'static str],
    /// What the compositor reports once it is done.
    done: Event,
}

const SCROLLING: [Step; 12] = [
    Step {
        ask: "Open a window",
        rows: &["Open a new window of the app"],
        done: Event::WindowOpened,
    },
    Step {
        ask: "Focus the column to the left or right",
        rows: &[
            "Focus the column on the left",
            "Focus the column on the right",
        ],
        done: Event::ColumnFocused,
    },
    Step {
        ask: "Move the column left or right",
        rows: &["Move the column left", "Move the column right"],
        done: Event::ColumnMoved,
    },
    Step {
        ask: "Step the column through its widths",
        rows: &["Cycle the column width"],
        done: Event::ColumnWidthCycled,
    },
    Step {
        ask: "Make the column a little wider or narrower",
        rows: &["Grow the column", "Shrink the column"],
        done: Event::ColumnWidthAdjusted,
    },
    Step {
        ask: "Put two windows in one column",
        rows: &[
            "Take the next column's top window into this column",
            "Move the window into or out of the column on the left",
        ],
        done: Event::WindowJoinedColumn,
    },
    Step {
        ask: "Take a window out of the column",
        rows: &["Move the column's bottom window out"],
        done: Event::WindowLeftColumn,
    },
    Step {
        ask: "Slide the view along the strip",
        rows: &[
            "Slide the view left without moving focus",
            "Slide the view right without moving focus",
        ],
        done: Event::ViewMoved,
    },
    Step {
        ask: "Switch to another workspace",
        rows: &[
            "Move to workspace on the left",
            "Move to workspace on the right",
        ],
        done: Event::WorkspaceSwitched,
    },
    Step {
        ask: "Move the window to another workspace",
        rows: &[
            "Move window one workspace to the left",
            "Move window one workspace to the right",
        ],
        done: Event::WindowMovedToWorkspace,
    },
    Step {
        ask: "Open the overview",
        rows: &["Show the overview"],
        done: Event::OverviewOpened,
    },
    Step {
        ask: "Turn Scrolling off",
        rows: &["Switch between floating and scroll mode"],
        done: Event::LayoutLeft,
    },
];

/// A tour under way.
#[derive(Debug)]
pub struct Tour {
    /// The steps left, the current one first.
    left: &'static [Step],
}

impl Tour {
    /// `layout`'s tour from its first step; `None` when it has none.
    pub fn new(layout: Layout) -> Option<Self> {
        match layout {
            Layout::Scrolling => Some(Self { left: &SCROLLING }),
            Layout::Windowed | Layout::Mosaic => None,
        }
    }

    /// Take a compositor event: true when it is what the current step waits
    /// for, and the tour went on to the next one.
    pub fn handle(&mut self, event: Event) -> bool {
        match self.left.split_first() {
            Some((step, rest)) if step.done == event => {
                self.left = rest;
                true
            }
            _ => false,
        }
    }

    /// Leave the tour at any step.
    pub fn skip(&mut self) {
        self.left = &[];
    }

    /// Whether the tour is over: every step done, or skipped.
    pub fn finished(&self) -> bool {
        self.left.is_empty()
    }

    /// What to show for the current step, with the keys that do it in the
    /// overlay's `entries` (read them again when a shortcut changes). A row
    /// nothing is bound to is left out. `None` once the tour is over.
    pub fn prompt(&self, entries: &[Entry]) -> Option<String> {
        let step = self.left.first()?;
        let chords: Vec<String> = step
            .rows
            .iter()
            .filter_map(|row| chord(entries, row))
            .collect();
        Some(if chords.is_empty() {
            step.ask.to_owned()
        } else {
            format!("{}: {}", step.ask, chords.join(" or "))
        })
    }
}

/// The first chord bound to the overlay's row `title`, as its key caps. The
/// user names custom shortcuts, so one of those is never the row.
fn chord(entries: &[Entry], title: &str) -> Option<String> {
    entries
        .iter()
        .find(|entry| entry.category != Category::Custom && entry.title == title)?
        .accels
        .iter()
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

    /// Scrolling's tour at the step that waits for `event`.
    fn tour_at(event: Event) -> Tour {
        let mut tour = Tour::new(Layout::Scrolling).unwrap();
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
        let mut tour = Tour::new(Layout::Scrolling).unwrap();
        for expected in events {
            let prompt = tour.prompt(&all);
            for other in events.into_iter().filter(|event| *event != expected) {
                assert!(!tour.handle(other), "{other:?} at {expected:?}");
                assert_eq!(tour.prompt(&all), prompt);
            }
            assert!(!tour.finished());
            assert!(tour.handle(expected));
            assert_ne!(tour.prompt(&all), prompt);
        }
        assert!(tour.finished());
        assert_eq!(tour.prompt(&all), None);
        assert!(!tour.handle(Event::LayoutLeft));
    }

    #[test]
    fn skipping_ends_the_tour_at_any_step() {
        for step in &SCROLLING {
            let mut tour = tour_at(step.done);
            tour.skip();
            assert!(tour.finished());
            assert!(!tour.handle(step.done));
            assert_eq!(tour.prompt(&entries(&defaults())), None);
        }
    }

    #[test]
    fn only_scrolling_has_steps_so_far() {
        assert!(Tour::new(Layout::Windowed).is_none());
        assert!(Tour::new(Layout::Mosaic).is_none());
    }

    #[test]
    fn every_row_a_step_names_is_bound_by_default() {
        let all = entries(&defaults());
        for row in SCROLLING.iter().flat_map(|step| step.rows) {
            assert!(chord(&all, row).is_some(), "{row}");
        }
        let prompt = |event| tour_at(event).prompt(&all).unwrap();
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
        let prompt = |sources: &Sources| tour.prompt(&entries(sources)).unwrap();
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
        assert_eq!(prompt(&sources), "Switch to another workspace");
    }

    #[test]
    fn a_strip_prompt_follows_the_strip_keybindings() {
        let tour = tour_at(Event::ColumnWidthAdjusted);
        let prompt = |strip| {
            let sources = Sources {
                strip,
                ..Sources::default()
            };
            tour.prompt(&entries(&sources)).unwrap()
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
        remember_answer(&settings, Layout::Scrolling, Answer::Skip);
    }
}
