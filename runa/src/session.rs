//! What the surfaces draw: a plain copy of the session's state, and the
//! commands and answers they send back. No GLib or socket in here.

use crate::font::Rendering;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use jiff::civil::Date;
use rune::{DisplayTarget, Pixels};
use tuna_auth_prompt::{Ask as Pick, DEFAULT_QUESTION};
use tuna_shell_control::features::overview_preview_glide::PreviewGlide;
use tuna_shell_control::{AuthService, DwellClick, PreviewInfo, ResizePopup, Secret, WindowAction};
use tuna_shell_host::fuzzy;

use crate::access::Control;
use crate::audio_selection_service::Device;
use crate::capture::Shot;
use crate::consent::Choice;
use crate::dates::Dates;
use crate::displays::Displays;
use crate::dock;
use crate::ext::{Does, Shown};
use crate::indicators::Status;
use crate::input::{InputState, Request};
use crate::keynav::Place;
use crate::launcher::{Do, View};
use crate::launcher_entries::{Entry as Marks, app_key};
use crate::lock_notices::LockNotice;
use crate::lock_notifications::MediaAction;
use crate::monitors;
use crate::mount_rules::parse_pim;
use crate::notices::{Icon, Notice, Player};
use crate::pad_osd::{Pad, PadAsk};
use crate::parts;
use crate::pie::Wait;
use crate::secret::{Typed, never};
use crate::sensors::Follow;
use crate::services::Ask;
use crate::share_prompt::Card;
use crate::shortcuts_overlay::Entry;
use crate::spot::{Screen, Spot};
use crate::switcher::Switcher;
use crate::tiles::Tiles;
use crate::tray::{TrayAsk, TrayItem};
use crate::welcome::Welcome;
use tuna_shell_agents::network_agent::{ViewField, WifiSecret};

/// An installed application.
#[derive(Clone, Debug)]
pub struct App {
    pub id: String,
    pub name: String,
    /// What else it can be found by.
    pub keywords: Vec<String>,
    pub icon: Option<Pixels>,
}

/// An open window.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub id: u64,
    pub title: String,
    /// The desktop entry of its app, or what it calls itself when there is none.
    pub app: Option<String>,
    pub focused: bool,
}

/// The on-screen display.
#[derive(Clone, Debug, PartialEq)]
pub struct Osd {
    pub icon: String,
    /// Drawn, above the level when there is one.
    pub label: String,
    /// What it says to those who can't see it.
    pub spoken: String,
    /// A bar, which is full at `limit`. Over 1 is louder than sound should be.
    pub level: Option<f32>,
    pub limit: f32,
    /// The connector of the monitor it is for, if it is for one.
    pub monitor: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battery {
    pub percent: u8,
    pub icon: String,
    /// The level, as the user's language writes it.
    pub title: String,
    /// The level and what it is doing, in words.
    pub summary: String,
    /// What a gauge shows of it, and whether there is to be one in place of the icon.
    pub look: crate::battery_gauge_rules::Look,
    pub gauge: bool,
    /// The level is shown in the top bar too.
    pub in_bar: bool,
}

/// A slider of quick settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    pub icon: String,
    /// Zero while muted.
    pub percent: f64,
    /// 100, or more when the user allows amplification.
    pub limit: f64,
    pub muted: bool,
}

/// A toggle of quick settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Quick {
    pub key: &'static str,
    pub title: &'static str,
    pub subtitle: Option<String>,
    pub icon: String,
    pub on: bool,
    /// What a click asks for.
    pub cmd: Cmd,
    pub menu: Option<QuickMenu>,
}

/// What opens under a toggle.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuickMenu {
    pub icon: String,
    pub title: String,
    pub rows: Vec<QuickRow>,
    /// Sliders above the rows.
    pub slides: Vec<QuickSlide>,
    /// Said when there are no rows.
    pub empty: &'static str,
    /// The last row: its name and the panel of Settings it opens.
    pub settings: Option<(&'static str, &'static str)>,
    /// Asked for when it opens.
    pub opening: Option<Cmd>,
    /// Asked for when it closes, however that happens.
    pub closing: Option<Cmd>,
}

/// A slider in a menu, from 0 to 100.
#[derive(Clone, Debug, PartialEq)]
pub struct QuickSlide {
    pub label: String,
    pub percent: f64,
    pub what: Slides,
}

/// What a [`QuickSlide`] moves.
#[derive(Clone, Debug, PartialEq)]
pub enum Slides {
    Keyboard,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuickRow {
    /// Nothing is drawn when it is empty.
    pub icon: String,
    /// The icon gets a padlock.
    pub locked: bool,
    pub label: String,
    /// What screen readers say, when that is more than the label.
    pub described: Option<String>,
    /// What pressing it does, at its end.
    pub hint: Option<&'static str>,
    pub checked: bool,
    /// It is a switch, on or off, and leaves the menu open.
    pub switch: Option<bool>,
    /// A line goes above it.
    pub apart: bool,
    pub cmd: Option<Cmd>,
}

/// The quick settings that are on or off. `None`: the desktop can't do it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Toggles {
    pub dark: Option<bool>,
    pub night_light: Option<bool>,
    pub do_not_disturb: Option<bool>,
}

/// What the lock screen shows. Never what is typed there.
#[derive(Clone, Debug, PartialEq)]
pub struct LockView {
    /// The question is up, in place of the clock.
    pub prompt: bool,
    pub time: String,
    pub date: String,
    /// The user's.
    pub name: String,
    /// Says how to go on, once nobody has done anything for a while.
    pub hint: bool,
    /// What it says then, if the way chosen last has words of its own.
    pub hint_text: Option<&'static str>,
    /// What is asked for, such as "Password".
    pub question: String,
    /// The answer isn't to be seen.
    pub secret: bool,
    /// It takes an answer now.
    pub open: bool,
    /// There is an earlier question to go back to.
    pub back: bool,
    /// Something to read, and whether it is a problem.
    pub message: Option<(String, bool)>,
    /// Asked by other means than typing.
    pub ask: Option<Pick>,
    /// Web login waits for its outcome: only Cancel does something.
    pub loading: bool,
    /// The ways to answer, and the one in use. One alone is no choice.
    pub ways: Vec<AuthService>,
    pub way: AuthService,
    /// The fingerprint reader listens beside the question.
    pub fingerprint: bool,
    /// Another user can log in beside this one.
    pub other_user: bool,
    /// The user's picture.
    pub picture: Icon,
    /// What the settings let everybody see.
    pub notices: Vec<LockNotice>,
    pub players: Vec<Player>,
    /// What the power button offers here.
    pub power: Vec<PowerAction>,
    /// The question before the computer goes off.
    pub ending: Option<Dialog>,
    /// Somebody uses a screen that is touched.
    pub touch: bool,
    /// Counts how often what was typed had to go, and answers were wrong.
    pub clears: u32,
    pub wiggles: u32,
    /// How often the message is to be shaken.
    pub shakes: u32,
    /// The time a parent allows is up: [`crate::shield`] is in the place of the question.
    pub limit: bool,
    /// A parent is asked for more time.
    pub approval: Option<Prompt>,
}

impl Default for LockView {
    fn default() -> Self {
        Self {
            prompt: false,
            time: String::new(),
            date: String::new(),
            name: String::new(),
            hint: false,
            hint_text: None,
            question: DEFAULT_QUESTION.into(),
            secret: true,
            open: true,
            back: false,
            message: None,
            ask: None,
            loading: false,
            ways: Vec::new(),
            way: AuthService::Password,
            fingerprint: false,
            other_user: false,
            picture: Icon::Missing,
            notices: Vec::new(),
            players: Vec::new(),
            power: Vec::new(),
            ending: None,
            touch: false,
            shakes: 0,
            clears: 0,
            wiggles: 0,
            limit: false,
            approval: None,
        }
    }
}

impl<T> std::fmt::Debug for Same<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Same(..)")
    }
}

/// Something big that is only ever replaced: the same when it is the very same one.
#[derive(Default)]
pub struct Same<T>(Arc<T>);

impl<T> Same<T> {
    pub fn new(value: T) -> Self {
        Self(Arc::new(value))
    }
}

impl<T> Clone for Same<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> PartialEq for Same<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> std::ops::Deref for Same<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

/// What has to be drawn again after a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redraw {
    Nothing,
    /// The compositor says where the previews are on every frame of the overview's motion, and
    /// where fingers are on every move. Only what follows those is drawn.
    Previews,
    All,
}

/// A switch of the accessibility menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Access {
    /// On or off.
    Switch(bool),
    /// The same, and an administrator says which.
    Fixed(bool),
    /// This computer doesn't have it.
    Missing,
}

impl Access {
    pub fn on(self) -> bool {
        matches!(self, Self::Switch(true) | Self::Fixed(true))
    }

    pub fn can_change(self) -> bool {
        matches!(self, Self::Switch(_))
    }
}

/// Where fingers on the touchpad have things.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Swipe {
    pub workspace: Option<crate::dots::Swiped>,
    /// The overview: 0 is the desktop, 1 the windows and 2 the app grid. With how many seconds it
    /// takes to get there, once the fingers are gone.
    pub overview: Option<(f32, Option<f32>)>,
}

/// One consistent view of the session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub connected: bool,
    pub locked: bool,
    pub lock: LockView,
    pub clock: String,
    pub windows: Vec<Window>,
    pub workspaces: Vec<u32>,
    pub active_workspace: u32,
    pub overview: bool,
    pub app_grid: bool,
    /// The search entry has text in it.
    pub searching: bool,
    pub launcher: View,
    pub previews: Vec<PreviewInfo>,
    pub hovered: Option<u64>,
    /// The preview that is off its slot, held or gliding home, as it is drawn.
    pub glide: Option<PreviewGlide>,
    /// The previews that aren't opaque, as `(window, of 255)`.
    pub faded: Vec<(u64, u8)>,
    pub swipe: Swipe,
    /// A window is dragged in the overview.
    pub dragging: bool,
    /// The primary monitor.
    pub screen: (f32, f32),
    /// Where surfaces are put to be on the primary monitor, which stays that one across a replug.
    pub primary: DisplayTarget,
    /// The first place the primary monitor was known at, which the compositor already puts the shell on.
    pub primary_home: Option<DisplayTarget>,
    /// `RUNA_DASH_ICON`: the size the built-in dash's icons start at, whatever the monitor.
    pub dash_icon: Option<f32>,
    /// Alt+Tab, while it is up.
    pub switcher: Option<Switcher>,
    /// The workspace just switched to, and how many there are.
    pub workspace_popup: Option<(u32, u32)>,
    pub osd: Option<Osd>,
    pub read_aloud: Option<crate::read_aloud::Reading>,
    pub apps: Same<Vec<App>>,
    /// Those of them that a parent has blocked: only their windows are shown.
    pub blocked: Same<HashSet<String>>,
    /// The icon of an app that has none.
    pub no_icon: Same<Option<Pixels>>,
    pub favorites: Vec<String>,
    pub banner: Option<Notice>,
    pub notices: Vec<Notice>,
    /// Media players, the newest first.
    pub players: Vec<Player>,
    pub dates: Same<Dates>,
    pub displays: Displays,
    /// Times of day are written with AM and PM.
    pub twelve_hour: bool,
    pub toggles: Toggles,
    /// The colour of what is on, as `#rrggbb`.
    pub accent: &'static str,
    pub battery: Option<Battery>,
    /// The toggles for networks and other services this computer has.
    pub quick: Vec<Quick>,
    /// The toggles that come after those of the desktop.
    pub more: Vec<Quick>,
    /// The user's order of all of them, and those they hid.
    pub tiles: Tiles,
    /// The icons of the top bar's system button, but for the power.
    pub status: Vec<Status>,
    /// Another program sees the screen, and can be stopped.
    pub shared: bool,
    /// For how many seconds this shell has been recording the screen.
    pub recording: Option<u64>,
    /// What apps say on their icons, by their ids without `.desktop`.
    pub marks: BTreeMap<String, Marks>,
    /// The pad of a drawing tablet whose buttons are shown.
    pub pad: Option<Pad>,
    /// What other programs put in the top bar.
    pub tray: Vec<TrayItem>,
    /// What extensions show.
    pub extensions: Same<Shown>,
    pub volume: Option<Level>,
    /// Where sound can go, when there is a choice.
    pub outputs: Option<QuickMenu>,
    pub microphone: Option<Level>,
    /// What can be recorded from, when there is a choice.
    pub inputs: Option<QuickMenu>,
    pub brightness: Option<Level>,
    /// The switch for what the light sensor does.
    pub brightness_menu: Option<QuickMenu>,
    /// What the power menu offers.
    pub power: Vec<PowerAction>,
    /// It also offers to go to the login screen, for another user.
    pub switch_user: bool,
    /// The administrator allows no lock screen.
    pub never_locks: bool,
    /// Whether the screen is locked in its orientation; none where it cannot turn.
    pub orientation_lock: Option<bool>,
    /// The dialog over everything.
    pub dialog: Option<Dialog>,
    pub asker: Option<Asker>,
    /// More of it, when it is the one that ends the session.
    pub ending: Option<Ending>,
    /// Asks about a keyboard aid that the keyboard switched.
    pub aid: Option<Dialog>,
    /// The question over everything.
    pub prompt: Option<Prompt>,
    /// What is typed in secret may be shown when the user wants to see it.
    pub reveal: bool,
    /// Over the windows that don't answer.
    pub stuck: Vec<Stuck>,
    pub run: Option<RunCommand>,
    pub window_menu: Option<WindowMenu>,
    /// The scrolling layout.
    pub strip: crate::strip::Strip,
    /// What the keys of scroll mode's indicators are set to.
    pub strip_choices: BTreeMap<&'static str, String>,
    /// The tours of the desktop and its layouts: the card, and the windows to practise on.
    pub layout_tour: Option<crate::layout_guide::Card>,
    pub practice: Vec<crate::practice::Sheet>,
    /// The list of shortcuts offers them.
    pub tours: bool,
    /// The screenshot tool.
    pub shot: crate::capture::Tool,
    /// The round webcam bubble while a recording has one on screen.
    pub webcam: Option<crate::webcam_bubble::SessionWebcam>,
    /// The dash outside of the overview, when the user has turned that on.
    pub dock: Option<dock::View>,
    /// Ctrl+Alt+Tab.
    pub parts: Option<parts::Choice>,
    /// Super+P.
    pub monitors: Option<monitors::Choice>,
    /// What may have been plugged in, while the user is asked.
    pub devices: Option<Vec<Device>>,
    /// To someone who is here for the first time.
    pub welcome: Option<Welcome>,
    /// Input sources, input methods and the on-screen keyboard.
    pub input: InputState,
    /// Counts up each time a key asks for a menu.
    pub open_menu: (u32, Option<OpenMenu>),
    /// Counts up each time a key asks for the top bar.
    pub focus_bar: u32,
    /// Counts up each time the top bar has to let go of the keyboard.
    pub leave_bar: u32,
    /// Counts up each time a key asks for a part of the overview.
    pub go_to: (u32, Option<Place>),
    /// The keyboard is on the banner.
    pub on_banner: bool,
    /// The dialog asks whether to delete an app's data, and this is chosen now.
    pub delete_data: Option<bool>,
    /// What the cloud drive service asks or tells about a share, over everything else.
    pub share: Option<Arc<Card>>,
    /// The link to a share that was copied last.
    pub copied: Option<Same<String>>,
    /// The dialog asks about a folder of the cloud drives, with these files in it.
    pub files: Option<Files>,
    /// The search finds apps by some of their letters too.
    pub fuzzy: bool,
    /// The clipboard and what was copied before.
    pub clipboard: crate::clipboard::Clip,
    /// How the user wants everything to look.
    pub look: adw::shell::Look,
    /// The `text-scaling-factor` alone, without the size of the user's font.
    pub text_scaling: f32,
    /// Which parts are over a blur, and their colours then.
    pub glass: adw::shell::Glass,
    /// Which parts have no background at all: transparent ones with no blur over them.
    pub bare: crate::blur_state::Transparent,
    /// The fonts to look for, best first.
    pub fonts: String,
    /// How text is rasterised, from the font settings.
    pub text_rendering: Rendering,
    /// Another number once symbolic icons are to be drawn again, for there is another theme.
    pub icons: u64,
    /// The switches of the accessibility menu, and whether the top bar has its button.
    pub access: Vec<Access>,
    pub access_shown: bool,
    /// The click that resting the pointer makes next, while the top bar has its menu.
    pub click: Option<DwellClick>,
    /// The last wait for such a click.
    pub wait: Option<Wait>,
    /// Counts up each time the search entry has to be empty again, and to have the keyboard.
    pub search_clears: u32,
    pub search_focus: u32,
    /// What Settings shows in a corner of each monitor, by connector.
    pub labels: BTreeMap<String, String>,
    /// The window that is being resized, and its size in columns and rows.
    pub resizing: Option<ResizePopup>,
    /// The list of keyboard shortcuts, while it is open.
    pub shortcuts: Option<Same<Vec<Entry>>>,
}

/// One item of the dash.
#[derive(Clone, Debug, PartialEq)]
pub struct DashItem {
    pub app: String,
    pub favorite: bool,
    pub windows: Vec<u64>,
}

impl Session {
    /// What differs from an earlier state. Takes `&mut` only to compare without copying.
    pub fn redraw(&mut self, old: &Session) -> Redraw {
        // The lock screen also follows what isn't in here: monitors and the lock itself.
        if self.locked || old.locked {
            return Redraw::All;
        }
        let moved = self.previews != old.previews
            || self.hovered != old.hovered
            || self.glide != old.glide
            || self.faded != old.faded
            || self.swipe != old.swipe;
        let mine = (
            std::mem::replace(&mut self.previews, old.previews.clone()),
            std::mem::replace(&mut self.hovered, old.hovered),
            std::mem::replace(&mut self.glide, old.glide),
            std::mem::replace(&mut self.faded, old.faded.clone()),
            std::mem::replace(&mut self.swipe, old.swipe),
        );
        let same = *self == *old;
        (
            self.previews,
            self.hovered,
            self.glide,
            self.faded,
            self.swipe,
        ) = mine;
        match (same, moved) {
            (false, _) => Redraw::All,
            (true, true) => Redraw::Previews,
            (true, false) => Redraw::Nothing,
        }
    }

    pub fn app(&self, id: &str) -> Option<&App> {
        self.apps.iter().find(|a| a.id == id)
    }

    /// The icon to show for an app, installed or not.
    pub fn icon<'a>(&'a self, app: Option<&'a App>) -> Option<&'a Pixels> {
        app.and_then(|a| a.icon.as_ref()).or(self.no_icon.as_ref())
    }

    pub fn window(&self, id: u64) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    /// What an app says on its icon.
    pub fn marks(&self, app: &str) -> Marks {
        let marks = self.marks.get(app_key(app));
        marks.copied().unwrap_or_default()
    }

    /// The monitor of the overview's dash, which is a dock's where there is one.
    pub fn dash_spot(&self) -> Spot {
        let first = self.dock.as_ref().and_then(|d| d.docks.first());
        first.map_or_else(
            || Spot {
                target: self.primary.clone(),
                ..Spot::primary(self.screen)
            },
            |d| d.on.clone(),
        )
    }

    /// Keeps `primary` on the primary monitor as the monitors come and go.
    pub fn follow_primary(
        &mut self,
        outputs: &[tuna_shell_control::OutputInfo],
        screens: &[Screen],
    ) {
        let target = crate::spot::primary_target(outputs, screens);
        if target != DisplayTarget::default() {
            // Moving the dash when it first learns where it is would restart its rise at the start.
            let home = self.primary_home.get_or_insert_with(|| target.clone());
            if self.primary == DisplayTarget::default() && *home == target {
                return;
            }
        }
        self.primary = target;
    }

    /// Pinned apps, then running ones, as GNOME's dash orders them.
    pub fn dash(&self) -> Vec<DashItem> {
        let windows = |app: &str| -> Vec<u64> {
            let own = self
                .windows
                .iter()
                .filter(|w| w.app.as_deref() == Some(app));
            own.map(|w| w.id).collect()
        };
        let mut items: Vec<DashItem> = Vec::new();
        let shows = |of: fn(&dock::Prefs) -> bool| self.dock.as_ref().is_none_or(|d| of(&d.prefs));
        let favorites = self.favorites.iter().filter(|_| shows(|p| p.favorites));
        for id in favorites.filter(|id| self.app(id).is_some()) {
            items.push(DashItem {
                app: id.clone(),
                favorite: true,
                windows: windows(id),
            });
        }
        let running = self.windows.iter().filter(|_| shows(|p| p.running));
        for app in running.filter_map(|w| w.app.as_ref()) {
            if !items.iter().any(|i| &i.app == app) {
                items.push(DashItem {
                    app: app.clone(),
                    favorite: false,
                    windows: windows(app),
                });
            }
        }
        items
    }

    /// Apps matching `query`: those whose name starts with it, then those with a word that does,
    /// then those that have it anywhere, each by name.
    pub fn search(&self, query: &str, limit: usize) -> Vec<&App> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let rank = |app: &App| {
            let name = app.name.to_lowercase();
            let mut words = name.split(|c: char| !c.is_alphanumeric());
            let mut rest = app.keywords.iter().chain([&app.id]);
            if name.starts_with(&query) {
                Some(0)
            } else if words.any(|w| w.starts_with(&query)) {
                Some(1)
            } else {
                let found =
                    name.contains(&query) || rest.any(|k| k.to_lowercase().contains(&query));
                found.then_some(2)
            }
        };
        let offered = || self.apps.iter().filter(|a| !self.blocked.contains(&a.id));
        let mut hits: Vec<_> = offered().filter_map(|a| Some((rank(a)?, a))).collect();
        // The apps are sorted by name, and this keeps that order.
        hits.sort_by_key(|(rank, _)| *rank);
        let mut hits: Vec<_> = hits.into_iter().map(|(_, a)| a).collect();
        if self.fuzzy {
            let score = |a: &&App| fuzzy::app_score(&query, &a.name, &a.keywords);
            let others = offered().filter(|a| rank(a).is_none());
            let mut others: Vec<_> = others.map(|a| (score(&a), a)).collect();
            others.retain(|(score, _)| *score > 0.0);
            others.sort_by(|a, b| b.0.total_cmp(&a.0));
            hits.extend(others.into_iter().map(|(_, a)| a));
        }
        hits.truncate(limit);
        hits
    }
}

/// The desktop entry a window belongs to, from its Wayland app id.
///
/// The exact entry, else the same name in another case, else the entry whose
/// last part it is (`nautilus` for `org.gnome.Nautilus`).
pub fn match_app<'a>(app_id: &str, entries: &[&'a str]) -> Option<&'a str> {
    let id = app_id.strip_suffix(".desktop").unwrap_or(app_id);
    if id.is_empty() {
        return None;
    }
    let find = |test: &dyn Fn(&str) -> bool| entries.iter().copied().find(|e| test(e));
    find(&|e| e == id)
        .or_else(|| find(&|e| e.eq_ignore_ascii_case(id)))
        .or_else(|| {
            find(&|e| {
                e.rsplit('.')
                    .next()
                    .is_some_and(|n| n.eq_ignore_ascii_case(id))
            })
        })
}

/// The ways to end or pause the session.
pub use crate::end_session::Action as PowerAction;

/// What the dialog that ends the session shows besides a [`Dialog`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ending {
    /// A check box to install updates, and whether it is checked.
    pub install: Option<bool>,
    /// The battery may not last for them.
    pub low_battery: bool,
    /// The computer can restart into its boot menu, which Alt offers.
    pub boot_menu: bool,
    /// Who else is signed in, with a picture.
    pub people: Vec<(String, Icon)>,
}

/// An app that would rather not be closed now, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct BusyApp {
    pub app: String,
    pub reason: String,
}

/// A question with buttons.
#[derive(Clone, Debug, PartialEq)]
pub struct Dialog {
    pub title: String,
    pub body: String,
    pub busy: Vec<BusyApp>,
    pub buttons: Vec<(&'static str, Cmd)>,
    /// The button that Enter presses.
    pub default: usize,
    /// What Escape does.
    pub cancel: Cmd,
}

/// The app a [`Dialog`] asks about.
#[derive(Clone, Debug, PartialEq)]
pub struct Asker {
    /// Its launcher's id, when it is installed.
    pub app: Option<String>,
    /// The id it goes by, which it can't choose as freely as its name.
    pub id: String,
    /// The question's number.
    pub number: u64,
    /// Its own labels of the two buttons, in their order.
    pub labels: [Option<String>; 2],
    pub choices: Vec<Control>,
    /// The themed icon the portal names for the question.
    pub icon: Option<String>,
}

/// What a question about a folder of the cloud drives has besides its text.
#[derive(Clone, Debug, PartialEq)]
pub struct Files {
    /// What a screen reader calls them.
    pub label: &'static str,
    /// There may be thousands, or none.
    pub names: Same<Vec<String>>,
    /// The other answer than the safe one takes something away.
    pub destructive: bool,
}

/// A question of another program with something to type. Never what is typed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prompt {
    /// Another one for each question, so that an answer can't go to a later one.
    pub id: u64,
    pub title: String,
    pub body: String,
    /// Whose password it is, and whether that is the administrator.
    pub user: Option<(String, bool)>,
    /// The login name of `user`, whose picture is to show, and the picture once there is one.
    pub login: String,
    pub picture: Icon,
    /// Check boxes above the fields, none of them checked at first.
    pub options: Vec<String>,
    /// With the last option checked there is nothing to type here: what to do instead, and the
    /// button for that, if there is one.
    pub instead: Option<(String, Option<String>)>,
    pub fields: Vec<PromptField>,
    /// It is answered with one of the `choices`, in place of `cancel` and `ok`.
    pub choosing: bool,
    /// Buttons, each with the number it answers. The first has the keys.
    pub choices: Vec<(i32, String)>,
    /// The apps it is about: their ids and names.
    pub apps: Vec<(String, String)>,
    /// A check box: its label, and whether it starts out checked.
    pub check: Option<(String, bool)>,
    pub error: Option<String>,
    pub info: Option<String>,
    pub cancel: String,
    pub ok: String,
    /// It takes an answer now.
    pub open: bool,
    /// The answer doesn't need anything typed: it starts over.
    pub retry: bool,
    /// Counts how often what was typed had to go, and answers were wrong.
    pub clears: u32,
    pub wiggles: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PromptField {
    pub label: String,
    /// Only for reading.
    pub fixed: bool,
    pub kind: FieldKind,
    pub needs: Needs,
}

/// Whether what is typed may be seen. There is no room for a text that may not.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    /// `known`: there is an answer from before, which goes when the field stays empty.
    Secret { known: bool },
    /// `text`: what it starts with.
    Plain { text: String },
}

impl FieldKind {
    pub fn is_secret(&self) -> bool {
        matches!(self, Self::Secret { .. })
    }
}

impl Default for FieldKind {
    fn default() -> Self {
        Self::Secret { known: false }
    }
}

/// What a field takes.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Needs {
    #[default]
    Nothing,
    Something,
    /// VeraCrypt's number, or nothing.
    Pim,
    /// What this network takes: a SIM card's PIN, or what is right for its kind of password.
    Network {
        pin: bool,
        validator: Option<WifiSecret>,
    },
}

impl Prompt {
    /// There is something to type.
    pub fn types(&self) -> bool {
        self.fields.iter().any(|f| !f.fixed)
    }
}

impl PromptField {
    pub fn takes(&self, text: &str) -> bool {
        match &self.needs {
            _ if self.kind == (FieldKind::Secret { known: true }) && text.is_empty() => true,
            Needs::Nothing => true,
            Needs::Something => !text.is_empty(),
            Needs::Pim => parse_pim(text).is_some(),
            // The rules are the agent's.
            Needs::Network { pin, validator } => ViewField {
                label: String::new(),
                password: true,
                editable: !self.fixed,
                stored: false,
                pin: *pin,
                validator: validator.clone(),
            }
            .valid(text),
        }
    }
}

/// A window that doesn't answer, and what to do about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Stuck {
    pub window: u64,
    pub dialog: Dialog,
    /// Where the window is on its monitor: x, y, width and height.
    pub at: [f32; 4],
    /// The monitor's connector; the primary one without.
    pub monitor: Option<String>,
}

/// The menu of a window's title bar, or of the wallpaper.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowMenu {
    pub at: (f32, f32),
    /// The monitor it is on, and how big that is; the primary one without.
    pub monitor: Option<(String, (f32, f32))>,
    /// `None` is a line.
    pub rows: Vec<Option<WindowRow>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowRow {
    pub label: &'static str,
    pub enabled: bool,
    pub checked: bool,
    /// At its end.
    pub icon: Option<&'static str>,
    pub cmd: Cmd,
}

/// The Run a Command dialog.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunCommand {
    /// Why the last one didn't start.
    pub error: Option<String>,
    /// What was run before, the newest last.
    pub history: Vec<String>,
    /// What Tab adds to this line.
    pub completion: Option<Same<(String, String)>>,
}

/// A menu to open from the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMenu {
    Clipboard,
    Date,
    System,
}

/// What a surface asks for. What is typed as an answer to a prompt is never in it: see [`Answer`].
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    /// Asks for the password, or what else unlocks the session. True when something was typed to
    /// get there.
    ShowPrompt(bool),
    /// Whether there is anything in the field of the lock screen.
    PromptTyped(bool),
    /// Picks something the lock screen offers.
    Choose(String),
    /// Answers in another way.
    UseWay(AuthService),
    ClosePrompt,
    /// Goes back to the clock, whatever is asked.
    ShowClock,
    /// Cancels a [`Prompt`].
    Refuse(u64),
    /// Picks one of a [`Prompt`]'s choices, by its number.
    Pick(u64, i32),
    /// Goes elsewhere with what a [`Prompt`] asks for.
    Instead(u64),
    /// Asks a parent for more time, on the lock screen.
    MoreTime,
    /// Answers a question for permission.
    Permit(u64, Choice),
    /// Changes a choice of a portal's question: the question's number, the choice's, and the value.
    PermitPick(u64, usize, String),
    /// The lock screen was refused or taken away while the session is still locked.
    LockAgain,
    /// Monitors came or went, and took the surfaces on them along.
    Displays,
    /// The monitors that surfaces can be put on.
    Screens(Vec<Screen>),
    /// Asks the session thread for a sign of life: see `guard::watch`.
    Alive,
    ToggleOverview,
    CloseOverview,
    /// Goes to the column on the right of the strip, or with -1 to the one on the left.
    Column(i32),
    StripScroll(tuna_shell_control::features::strip_scroll::StripScroll),
    FloatingLayer(tuna_shell_control::features::floating_layer::FloatingLayer),
    CopySecret(tuna_shell_control::features::secret_clipboard::SecretClipboard),
    FocusWorkspace(u32),
    LayoutTour(crate::layout_guide::Answer),
    CloseShortcuts,
    /// The same, and takes a layout's tour once the list is gone.
    TourFromShortcuts(crate::layout_mode::Layout),
    /// Shows the app grid (opening the overview) or goes back to the windows.
    AppGrid(bool),
    /// The search entry has text in it.
    Searching(bool),
    /// Something with the apps of the overview.
    Launcher(Do),
    CloseWindow(u64),
    /// Focuses the app's window, or launches it when it has none.
    OpenApp(String),
    LaunchApp(String),
    Dark(bool),
    NightLight(bool),
    DoNotDisturb(bool),
    /// Does what a notification offers.
    Invoke(u64, String),
    /// Uses a notification without a default action.
    Activate(u64),
    /// Of the clipboard history. Prints without texts.
    Clip(crate::clipboard::Request),
    /// Answers the question of [`crate::removal`].
    Remove(crate::removal::Answer),
    /// Answers a question of [`crate::permits`], by its number.
    Grant(u64, tuna_shell_agents::clipboard_consent::Choice),
    /// Answers a question of [`crate::cloud_drives`], by its number.
    CloudAnswer(u64, bool),
    /// Answers a card of [`crate::share_prompt`], by its number.
    ShareAnswer(u64, bool),
    /// Such a card is on the screen.
    ShareShown(u64),
    /// Answers a notification, with the key of its button for that. The text prints as redacted.
    ReplyTo(u64, String, Secret),
    /// Takes a notification out of the list, and its banner away.
    Dismiss(u64),
    /// Takes only the banner away.
    HideBanner(u64),
    /// How much longer the banner stays. Without a time it is being read or answered.
    KeepBanner(Option<Duration>),
    /// The date menu shows the notifications, or no longer.
    ListOpen(bool),
    OpenLink(String),
    /// The first and last day the calendar shows.
    ShowDays(Date, Date),
    /// Opens the calendar app on a day.
    OpenCalendar(Date),
    /// Something for the media player with this name on the bus.
    Media(String, MediaAction),
    RaisePlayer(String),
    ClearNotices,
    /// Quick settings have been opened.
    QuickOpened,
    QuickClosed,
    /// The order and the hidden toggles of quick settings, as the user made them.
    ArrangeTiles(Tiles),
    /// The slider of the volume (true) or the microphone was let go.
    Slid(bool),
    /// Ends all sharing of the screen.
    StopSharing,
    StopRecording,
    /// Its button is on the screen.
    RecordingShown,
    Pad(PadAsk),
    /// Something for a program in the tray.
    Tray(TrayAsk),
    /// Something for an extension.
    Extension(Does),
    /// Where the button of the overview is in the top bar: its start from the leading edge, and
    /// its width.
    ActivitiesAt(u32, u32),
    /// Flips a switch of the accessibility menu.
    FlipAccess(usize),
    /// Answers the dialog about a keyboard aid: whether that is on.
    SwitchAid(bool),
    /// Has the screen follow a sensor, or no longer.
    Follow(Follow),
    /// Resting the pointer makes this click next.
    ClickType(DwellClick),
    /// Sets this key of scroll mode's indicators to a value.
    StripChoice(&'static str, String),
    /// Takes the keyboard off the banner.
    LeaveBanner,
    /// Something for a system service.
    Ask(Ask),
    Lock,
    Power(PowerAction),
    /// Locks, and shows the login screen.
    SwitchUser,
    /// The same from the lock screen, which stays.
    OtherUser,
    /// The answer to the end-session dialog. `None` is Cancel.
    EndSession(Option<PowerAction>),
    /// Restarts into the boot menu, from that dialog.
    BootOptions,
    /// The check box of that dialog.
    InstallUpdates(bool),
    KeepDisplays(bool),
    /// Force a window that doesn't answer to quit, or wait for it.
    ForceQuit(u64, bool),
    CloseRun,
    /// Tab, after this line.
    CompleteRun(String),
    /// Runs a command line, in a terminal or not.
    Run(String, bool),
    /// Closes the window menu, after something for its window.
    CloseWindowMenu(Option<(u64, WindowAction)>),
    /// Opens this panel of Settings from the wallpaper's menu, or the app itself for an empty name.
    WallpaperSettings(&'static str),
    /// Takes a picture of the screen, or of one window.
    Screenshot(Option<u64>),
    /// Opens the tool to choose what is on a screenshot.
    OpenScreenshot,
    /// The same from the search, once the overview has closed.
    ScreenshotFromOverview,
    /// The same to record it, or ends the recording that goes on.
    OpenRecording,
    /// Something of that tool.
    Shot(Shot),
    /// Says what was plugged in, and whether to open the settings for it.
    Device(Option<Device>, bool),
    /// Takes one of the offers in the welcome of this number, or closes it.
    Welcomed(u64, Option<crate::welcome_offers::Offer>),
    /// Something about the popup of Super+P.
    Monitors(Request),
    /// The same for Ctrl+Alt+Tab.
    Parts(Request),
    Dock(dock::Do),
    /// Something about how text gets typed.
    Input(Request),
}

/// What was typed, for whoever asked. It only moves, over a channel of its own.
#[derive(Debug)]
pub enum Answer {
    /// For the question of the lock screen.
    /// With the question it was typed for: `LockView::clears`.
    Unlock(u32, Typed),
    /// For a [`Prompt`]: its number, a value for each field, the check mark, and the options.
    Prompt {
        id: u64,
        values: Vec<Typed>,
        check: bool,
        options: Vec<bool>,
    },
}

never!(Answer: Clone);
never!(Answer: PartialEq);

/// Where surfaces send commands, and answers.
#[derive(Clone)]
pub struct Cmds(
    pub async_channel::Sender<Cmd>,
    pub async_channel::Sender<Answer>,
);

impl Cmds {
    pub fn send(&self, cmd: Cmd) {
        // The channel is unbounded: this only fails while the shell is quitting.
        let _ = self.0.try_send(cmd);
    }

    pub fn answer(&self, answer: Answer) {
        // As above.
        let _ = self.1.try_send(answer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prompts::{Prompts, tests as asking};
    use crate::tests::{asks, lock_screen, locked, prompt_dialog};

    /// Types into the dialog what a service asked for, and takes it to the service. Returns what
    /// was in the answer, and all that a log could say of the sessions and commands on the way.
    fn answer(p: &Prompts, typed: &[&str]) -> (Vec<String>, String) {
        let mut said = String::new();
        let say = |s: &Session, cmds: Vec<Cmd>| format!("{s:?} {cmds:?}\n");
        let asked = || asks(p.first().expect("something is asked"));
        let mut ui = prompt_dialog(asked());
        said += &say(&asked(), ui.commands());
        for (i, text) in typed.iter().enumerate() {
            // The button that shows the text has taken the keys.
            ui.runtime
                .update(move |_, tx| tx.focus(format!("field-{i}"), true));
            ui.write(text);
            said += &say(&asked(), ui.click(&format!("eye-{i}")));
        }
        said += &say(&asked(), ui.click("ok"));
        let sent = ui.answers.try_recv().expect("it is answered");
        said += &format!("{sent:?}\n");
        let Answer::Prompt {
            id, values, check, ..
        } = sent
        else {
            panic!("{sent:?} is for the lock screen");
        };
        let got = values.iter().map(|v| v.expose(str::to_owned)).collect();
        p.reply(id, values, check, &[]);
        let after = Session {
            prompt: p.first(),
            ..Default::default()
        };
        ui.follow(after.clone());
        said += &say(&after, ui.commands());
        (got, said)
    }

    #[test]
    fn nothing_typed_is_in_what_a_session_or_a_command_prints() {
        let clean = |said: &str, secrets: &[&str]| {
            assert!(said.contains("prompt: Some"), "{said}");
            for secret in secrets {
                assert!(!said.contains(secret), "{secret} is in {said}");
            }
        };

        let (p, _) = asking::prompts();
        asking::ask_polkit(&p);
        let (got, said) = answer(&p, &["polkit-word"]);
        assert_eq!(got, ["polkit-word"]);
        clean(&said, &["polkit-word"]);

        let (p, _) = asking::prompts();
        asking::ask_network(&p);
        let (got, said) = answer(&p, &["network-word"]);
        assert_eq!(got, ["network-word"]);
        clean(&said, &["network-word", asking::STORED]);
        // Left empty, for the stored one, which the surface never had.
        let (got, said) = answer(&p, &[]);
        assert_eq!(got, [""]);
        clean(&said, &[asking::STORED]);

        let (p, _) = asking::prompts();
        let heard = asking::ask_keyring(&p, false);
        let (got, said) = answer(&p, &["keyring-word"]);
        assert_eq!(got, ["keyring-word"]);
        assert_eq!(*heard.borrow(), ["password keyring-word false"]);
        clean(&said, &["keyring-word"]);

        let (p, _) = asking::prompts();
        let heard = asking::ask_keyring(&p, true);
        let (got, mut said) = answer(&p, &["first-word", "other-word"]);
        assert_eq!(got, ["first-word", "other-word"]);
        said += &answer(&p, &["new-word", "new-word"]).1;
        assert_eq!(heard.borrow()[1..], ["password new-word false"]);
        clean(&said, &["first-word", "other-word", "new-word"]);
    }

    #[test]
    fn nothing_typed_on_the_lock_screen_is_in_what_a_session_or_a_command_prints() {
        let mut compositor = crate::auth::tests::Compositor::new();
        let mut said = String::new();
        let mut screen = lock_screen(compositor.auth.view().clone());
        screen.early("hun-");
        for cmd in screen.commands() {
            said += &format!("{cmd:?}\n");
            compositor.execute(cmd);
        }
        compositor.asks(1, "Password: ", true);
        screen.follow(compositor.auth.view().clone());
        screen.early("ter2");
        let cmds = screen.click("submit");
        assert!(cmds.contains(&Cmd::PromptTyped(true)));
        said += &format!("{cmds:?} {:?}\n", locked(compositor.auth.view().clone()));
        let sent = screen.answers.try_recv().expect("it is answered");
        said += &format!("{sent:?}\n");
        let Answer::Unlock(_, typed) = sent else {
            panic!("{sent:?} is for a prompt");
        };
        compositor.answer(typed);
        said += &format!("{:?}\n", locked(compositor.auth.view().clone()));
        assert_eq!(compositor.answers(), [(1, "hun-ter2".to_owned())]);
        assert!(said.contains("prompt: true") && said.contains("Unlock("));
        for part in ["hun-", "ter2"] {
            assert!(!said.contains(part), "{said}");
        }
    }

    fn app(id: &str, name: &str) -> App {
        App {
            id: id.into(),
            name: name.into(),
            keywords: vec![],
            icon: None,
        }
    }

    fn window(id: u64, app: Option<&str>) -> Window {
        Window {
            id,
            title: format!("w{id}"),
            app: app.map(Into::into),
            focused: false,
        }
    }

    fn session() -> Session {
        Session {
            apps: Same::new(vec![
                app("files", "Files"),
                app("text", "Text Editor"),
                app("web", "Web"),
            ]),
            favorites: vec!["web".into(), "gone".into(), "files".into()],
            windows: vec![
                window(1, Some("text")),
                window(2, Some("web")),
                window(3, Some("text")),
                window(4, None),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn a_blocked_app_is_not_found_and_its_windows_keep_its_name() {
        let mut s = session();
        assert_eq!(s.search("text", 5).len(), 1);
        s.fuzzy = true;
        s.blocked = Same::new(["text".to_owned()].into());
        assert!(s.search("text", 5).is_empty());
        assert!(s.search("txt", 5).iter().all(|a| a.id != "text"));
        assert_eq!(s.app("text").unwrap().name, "Text Editor");
        assert!(s.dash().iter().any(|i| i.app == "text" && !i.favorite));
    }

    #[test]
    fn dash_has_installed_favorites_then_running_apps() {
        let dash = session().dash();
        let got: Vec<_> = dash
            .iter()
            .map(|i| (i.app.as_str(), i.favorite, i.windows.clone()))
            .collect();
        assert_eq!(
            got,
            [
                ("web", true, vec![2]),
                ("files", true, vec![]),
                ("text", false, vec![1, 3])
            ]
        );
    }

    #[test]
    fn the_dash_is_on_the_primary_monitor_it_was_told() {
        let target = DisplayTarget::Id(rune::DisplayId::from_raw(7));
        let s = Session {
            screen: (1280.0, 800.0),
            primary: target.clone(),
            ..Session::default()
        };
        assert_eq!(s.dash_spot().target, target);
        assert_eq!(
            Session::default().dash_spot().target,
            DisplayTarget::Primary
        );
    }

    #[test]
    fn the_primary_monitor_is_followed_across_a_replug() {
        let output = |name: &str, primary| tuna_shell_control::OutputInfo {
            name: name.into(),
            width: 1280,
            height: 800,
            primary,
        };
        let screen = |name: &str, id| Screen {
            name: name.into(),
            target: DisplayTarget::Id(rune::DisplayId::from_raw(id)),
            at: [0.0, 0.0],
        };
        let both = [screen("HEADLESS-1", 1), screen("HEADLESS-2", 2)];
        let mut s = Session::default();
        s.follow_primary(
            &[output("HEADLESS-1", true), output("HEADLESS-2", false)],
            &both,
        );
        assert_eq!(s.dash_spot().target, DisplayTarget::Primary);
        s.follow_primary(&[output("HEADLESS-2", true)], &both[1..]);
        assert_eq!(s.dash_spot().target, both[1].target);
        s.follow_primary(
            &[output("HEADLESS-1", true), output("HEADLESS-2", false)],
            &both,
        );
        assert_eq!(s.dash_spot().target, both[0].target);
        s.follow_primary(&[output("HEADLESS-1", true)], &[]);
        assert_eq!(s.dash_spot().target, DisplayTarget::Primary);
    }

    #[test]
    fn windows_find_their_desktop_entry() {
        let entries = ["org.gnome.Nautilus", "firefox"];
        assert_eq!(match_app("org.gnome.Nautilus", &entries), Some(entries[0]));
        assert_eq!(match_app("nautilus", &entries), Some(entries[0]));
        assert_eq!(match_app("Firefox", &entries), Some(entries[1]));
        assert_eq!(match_app("xterm", &entries), None);
        assert_eq!(match_app("", &entries), None);
    }

    #[test]
    fn search_ranks_and_ignores_blank_text() {
        let s = session();
        assert!(s.search("  ", 5).is_empty());
        assert_eq!(s.search("file", 5)[0].id, "files");
        assert!(s.search("zzzz", 5).is_empty());
    }

    #[test]
    fn some_letters_find_an_app_only_when_that_is_on_and_after_the_others() {
        let mut s = session();
        assert!(s.search("fls", 5).is_empty());
        s.fuzzy = true;
        assert_eq!(s.search("fls", 5)[0].id, "files");
        assert_eq!(s.search("file", 5)[0].id, "files");
        assert!(s.search("zzzz", 5).is_empty());
    }
}
