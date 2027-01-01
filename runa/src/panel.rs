//! The top bar and the two menus that open from it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use adw::shell::{self, Day};
use jiff::ToSpan;
use jiff::civil::Date;
use rune::edit::Key;
use rune::*;

use crate::a11y;
use crate::click_type;
use crate::clipboard::Request;
use crate::clipboard_menu::{self, COPIED_WORDS};
use crate::core::{GNOME_SETTINGS, TUNA_SETTINGS};
use crate::direction;
use crate::displays;
use crate::dots::Dots;
use crate::ext::{self, Slot};
use crate::gauge;
use crate::indicators::{Place, Status};
use crate::input_menu;
use crate::logic;
use crate::motion::Leaving;
use crate::notices;
use crate::remote_access_rules::STOP_SHARING;
use crate::screencast_recorder::elapsed;
use crate::sensors::BRIGHTNESS_MENU;
use crate::services::Ask;
use crate::session::{
    Cmd, Cmds, Level, OpenMenu, PowerAction, Quick, QuickMenu, QuickRow, QuickSlide, Session,
    Slides,
};
use crate::tiles::Tile;
use crate::tray::TrayAsk;
use crate::words::{later, ptr, tr, tr_or, trs};
use crate::{
    ext_view, extras, input_aid_rules, kbd_backlight, strip, strip_focus_mode, strip_menu,
    strip_position, tile_drag, tiles, tray_view,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Menu {
    Date,
    Input,
    System,
    Access,
    Click,
    Clipboard,
    NewWindows,
    FocusedColumn,
    /// Of this program in the tray.
    Tray(u64),
    /// Of this item of an extension.
    Extension(u64),
}

pub struct Panel {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    pub host: PopupHost,
    /// The bar itself, to ask for the keyboard. `None` in tests.
    pub bar: Option<OverlayHandle<Panel>>,
    open: Option<(Menu, PopupId)>,
    pub dots: Dots,
    pub rows_held: Option<crate::ws_grid::Drag>,
    /// The menu gets smaller, which its surface does last.
    shrinking: Leaving,
    /// The menu open in quick settings, by the key of its button.
    unfolded: Option<String>,
    /// What that menu asks for when it closes.
    folding: Option<Cmd>,
    /// A toggle of quick settings is being dragged, and the tray of hidden ones is in view.
    dragging: bool,
    /// The day whose events the date menu shows, instead of today.
    day: Option<Date>,
    size: (f32, f32),
    /// Where the clock and the system button are, `[x, y, w, h]`.
    clock_at: [f32; 4],
    input_at: [f32; 4],
    system_at: [f32; 4],
    access_at: [f32; 4],
    click_at: [f32; 4],
    new_windows_at: [f32; 4],
    focused_column_at: [f32; 4],
    clipboard_at: Option<[f32; 4]>,
    clipboard_shape: clipboard_menu::Shape,
    tray_at: BTreeMap<u64, [f32; 4]>,
    /// The program in the tray that was pressed, until it is known not to be a double click, and
    /// which press it was.
    tray_wait: (u32, Option<u64>),
    pub ext: ext_view::Bar,
    /// How far the wheel was turned for the next step along the strip.
    pub scrolled: f32,
    /// Where the button of the overview is.
    activities_at: Option<(u32, u32)>,
    /// The keyboard was asked for with a key, and is given back with Escape.
    pub held: bool,
}

impl Panel {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            host: PopupHost::default(),
            bar: None,
            open: None,
            dots: Dots::default(),
            rows_held: None,
            shrinking: Leaving::default(),
            unfolded: None,
            folding: None,
            dragging: false,
            day: None,
            size: (0.0, 0.0),
            clock_at: [0.0; 4],
            input_at: [0.0; 4],
            system_at: [0.0; 4],
            access_at: [0.0; 4],
            click_at: [0.0; 4],
            new_windows_at: [0.0; 4],
            focused_column_at: [0.0; 4],
            clipboard_at: None,
            clipboard_shape: Default::default(),
            tray_at: BTreeMap::new(),
            tray_wait: (0, None),
            ext: ext_view::Bar::default(),
            scrolled: 0.0,
            activities_at: None,
            held: false,
        }
    }

    /// The dots of the workspaces go with a swipe between them.
    pub fn swipe(&mut self, s: &Session, tx: &mut Tx) {
        let mut all = s.workspaces.iter();
        let active = all.position(|id| *id == s.active_workspace);
        if active.is_some_and(|a| self.dots.follow(a, s.swipe.workspace, tx)) {
            tx.animated();
        }
    }

    /// Takes a new state, and shows it in the menu that is open.
    pub fn set(&mut self, session: Arc<Session>, tx: &mut Tx) {
        let asked = session.open_menu;
        if asked.0 != self.session.open_menu.0 && !session.locked {
            self.session = session.clone();
            match asked.1 {
                Some(OpenMenu::Date) => self.toggle(Menu::Date, true, tx),
                Some(OpenMenu::Clipboard) => {
                    if session.clipboard.enabled {
                        self.toggle(Menu::Clipboard, true, tx);
                    }
                }
                Some(OpenMenu::System) => self.toggle(Menu::System, true, tx),
                None => _ = self.close(),
            }
        }
        if session.focus_bar != self.session.focus_bar && !session.locked {
            self.close();
            if let Some(bar) = &self.bar {
                bar.request_keys();
            }
            self.held = true;
            tx.focus_when_shown("activities", true);
        }
        if session.leave_bar != self.session.leave_bar {
            self.leave(tx);
        }
        self.swipe(&session, tx);
        let close = session.overview && !self.session.overview;
        self.session = session.clone();
        let gone = self.is_open(Menu::Input) && self.session.input.current().is_none();
        if close || gone || self.session.locked {
            self.close();
        }
        if self.is_open(Menu::Clipboard) {
            if !self.session.clipboard.enabled {
                self.close();
            }
        } else {
            // Nobody waits for them any more.
            self.session.clipboard.shown.take();
        }
        if !self.session.access_shown && self.is_open(Menu::Access) {
            self.close();
        }
        if self.session.click.is_none() && self.is_open(Menu::Click) {
            self.close();
        }
        for (menu, place) in STRIP_MENUS {
            if self.is_open(menu) && !self.session.status.iter().any(|s| s.place == place) {
                self.close();
            }
        }
        let tray = &self.session.tray;
        self.tray_at
            .retain(|id, _| tray.iter().any(|i| i.id == *id));
        if let Some((Menu::Tray(id), _)) = self.open
            && !self.tray_at.contains_key(&id)
        {
            self.close();
        }
        self.ext.keep(&self.session);
        if let Some((Menu::Extension(n), _)) = self.open
            && self.ext.place(&self.session, n).is_none()
        {
            self.close();
        }
        if let Some((_, id)) = self.open {
            self.host
                .update_popup_state(id, |m: &mut MenuState| m.set(session));
            self.resize(tx);
        }
    }

    /// Opens a part of quick settings, or closes it when it is open.
    fn unfold(&mut self, key: &str, tx: &mut Tx) {
        if self.ext.unfold(key) {
            if let Some((_, popup)) = self.open {
                let open = self.ext.open.clone();
                self.host
                    .update_popup_state(popup, |m: &mut MenuState| m.ext.open = open);
            }
            return self.fit();
        }
        if let Some((Menu::Tray(id), popup)) = self.open {
            let next = tray_view::pressed(self.unfolded.as_deref(), key);
            self.unfold_tray(id, next.clone());
            self.host
                .update_popup_state(popup, |m: &mut MenuState| m.unfolded = next);
            return self.resize(tx);
        }
        let same = self.unfolded.as_deref() == Some(key);
        self.unfolded = (!same).then(|| key.to_owned());
        self.folded();
        if !same {
            match below(&self.session, key) {
                Some(Below::Own(menu)) => {
                    menu.opening.into_iter().for_each(|c| self.cmds.send(c));
                    self.folding = menu.closing;
                }
                Some(Below::Extension(item)) => {
                    self.cmds.send(Cmd::Extension(ext::Does::Opened(item.n)));
                }
                None => {}
            }
        }
        if let Some((_, id)) = self.open {
            let now = self.unfolded.clone();
            self.host
                .update_popup_state(id, |m: &mut MenuState| m.unfolded = now);
            self.resize(tx);
        }
    }

    /// Gives the menu's surface room at once, but takes that away only when what was in it is gone.
    fn resize(&mut self, tx: &mut Tx) {
        let Some((menu, _)) = self.open else { return };
        let (width, height) = self.room(menu).1;
        let takes = match menu {
            Menu::System => shell::SUBMENU,
            Menu::Tray(_) => shell::FOLD,
            _ => 0.0,
        };
        let moves = takes > 0.0 && !shell::look().still;
        let same_width = width == self.size.0;
        if height == self.size.1 && same_width {
            self.shrinking.stop();
        } else if height > self.size.1 || !same_width || !moves {
            self.shrinking.stop();
            self.fit();
        } else if !self.shrinking.under_way() {
            self.shrinking.start(shell::time(takes), tx);
        }
    }

    /// Makes the menu's surface as big as what is in it.
    fn fit(&mut self) {
        if let Some((menu, id)) = self.open {
            let (at, size) = self.room(menu);
            if size != self.size {
                self.size = size;
                let _ = self.host.reposition(id, self.placement(at, size));
            }
        }
    }

    /// Tells the compositor where the button of the overview is, which an extension's may be ahead
    /// of. The first one of the bar goes to the edge of the screen, as GNOME's does.
    fn activities_moved(&mut self, at: [f32; 4]) {
        let slots = ext::arranged(PARTS, EXTENSIONS, &self.session.extensions.items);
        let first = slots[0].first() == Some(&Slot::Own("activities"));
        let lead = match direction::right_to_left() {
            true => self.session.screen.0 - at[0] - at[2],
            false => at[0],
        };
        // The rows of scroll mode in it are theirs, not the overview's, as in the GTK shell.
        let width = match self.session.strip.stacked {
            true => ACTIVITIES_PX + crate::ws_grid::GUTTER as f32,
            false => at[2],
        };
        let end = lead + width + PANEL_MARGIN;
        let start = if first { 0.0 } else { lead - PANEL_MARGIN };
        let span = (start.max(0.0).round(), end.max(0.0).round());
        let span = (span.0 as u32, (span.1 - span.0).max(0.0) as u32);
        if span.1 > 0 && self.activities_at.replace(span) != Some(span) {
            self.cmds.send(Cmd::ActivitiesAt(span.0, span.1));
        }
    }

    /// Where the menu's button is, and how big the menu is.
    fn room(&self, menu: Menu) -> ([f32; 4], (f32, f32)) {
        match menu {
            Menu::Date => (self.clock_at, date_size(&self.session, self.day)),
            Menu::System => (
                self.system_at,
                system_size(
                    &self.session,
                    self.unfolded.as_deref(),
                    &self.ext.open,
                    self.dragging,
                ),
            ),
            Menu::Access => (self.access_at, a11y::menu_size(&self.session)),
            Menu::Click => (self.click_at, click_type::size()),
            Menu::NewWindows => (
                self.new_windows_at,
                strip_menu::size(&strip_position::CHOICES),
            ),
            Menu::FocusedColumn => (
                self.focused_column_at,
                strip_menu::size(&strip_focus_mode::CHOICES),
            ),
            Menu::Clipboard => {
                // The button may only come with the menu, to the left of quick settings.
                let [x, y, _, h] = self.system_at;
                let at = self.clipboard_at.unwrap_or([x - 34.0, y, 34.0, h]);
                (
                    at,
                    clipboard_menu::size(&self.session, &self.clipboard_shape),
                )
            }
            Menu::Input => (
                self.input_at,
                input_menu::size(&self.session, self.unfolded.as_deref()),
            ),
            Menu::Tray(id) => (
                self.tray_at.get(&id).copied().unwrap_or_default(),
                tray_view::size(&self.session, id, self.unfolded.as_deref()),
            ),
            Menu::Extension(n) => (
                self.ext.place(&self.session, n).unwrap_or_default(),
                ext_view::size(&self.session, n, &self.ext.open),
            ),
        }
    }

    /// Takes the keyboard off the bar.
    fn leave(&mut self, tx: &mut Tx) -> bool {
        let held = std::mem::take(&mut self.held);
        if held {
            tx.blur();
            self.release_keys();
        }
        held
    }

    /// Under the middle of its button, unless that is too near an edge.
    fn placement(&self, at: [f32; 4], size: (f32, f32)) -> PopupPlacement {
        let room = (self.session.screen.0 - size.0).max(0.0);
        let x = (at[0] + (at[2] - size.0) / 2.0).round().clamp(0.0, room);
        let anchor = PopupAnchorRect::new(x, 0.0, size.0, panel_height());
        // The menu leaves the gap to the panel itself, for its shadow.
        PopupPlacement::below(anchor, size, 0.0)
    }

    /// The compositor draws how a menu goes away (`menu_close.rs`), whoever closes it.
    fn close(&mut self) -> Option<Menu> {
        let (menu, id) = self.open.take()?;
        self.shrinking.stop();
        self.cmds.send(Cmd::ListOpen(false));
        self.host.dismiss(id, PopupDismissReason::Programmatic);
        self.release_keys();
        self.closed(menu);
        Some(menu)
    }

    /// Says that the menu open in quick settings is gone.
    fn folded(&mut self) {
        self.folding
            .take()
            .into_iter()
            .for_each(|c| self.cmds.send(c));
    }

    /// Says that a menu is gone to those who want to know.
    fn closed(&mut self, menu: Menu) {
        self.folded();
        match menu {
            Menu::System => self.cmds.send(Cmd::QuickClosed),
            Menu::Clipboard => self.cmds.send(Cmd::Clip(Request::Leave)),
            Menu::Tray(id) => {
                self.unfold_tray(id, None);
                self.cmds.send(Cmd::Tray(TrayAsk::Opened(id, 0, false)));
            }
            _ => {}
        }
    }

    /// Opens a submenu of a program in the tray, and closes the others.
    fn unfold_tray(&mut self, id: u64, next: Option<String>) {
        let old = std::mem::replace(&mut self.unfolded, next);
        let (old, new) = (
            tray_view::steps(old.as_deref()),
            tray_view::steps(self.unfolded.as_deref()),
        );
        let same = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        let say = |row: i32, open| self.cmds.send(Cmd::Tray(TrayAsk::Opened(id, row, open)));
        old[same..].iter().rev().for_each(|row| say(*row, false));
        new[same..].iter().for_each(|row| say(*row, true));
    }

    pub fn clipboard_moved(&mut self, at: [f32; 4]) {
        self.clipboard_at = Some(at);
    }

    pub fn clipboard_pressed(&mut self, tx: &mut Tx) {
        self.toggle(Menu::Clipboard, false, tx);
    }

    pub fn tray_open(&self, id: u64) -> bool {
        self.is_open(Menu::Tray(id))
    }

    pub fn tray_moved(&mut self, id: u64, at: [f32; 4]) {
        self.tray_at.insert(id, at);
    }

    /// Opens the menu of a program in the tray, but gives a double click time first when that does
    /// something else.
    pub fn tray_pressed(&mut self, id: u64, tx: &mut Tx) {
        let Some(item) = tray_view::item(&self.session, id) else {
            return;
        };
        let (menu, activates) = (!item.menu.is_empty(), item.activates);
        // The first press of a double click was this one's.
        if !menu && activates {
            return self.cmds.send(Cmd::Tray(TrayAsk::Activate(id)));
        }
        let wait = self.bar.clone();
        let wait = wait.filter(|_| activates && !self.held && !self.tray_open(id));
        let Some(bar) = wait else {
            return self.tray_menu(id, tx);
        };
        let count = self.tray_wait.0.wrapping_add(1);
        self.tray_wait = (count, Some(id));
        glib::timeout_add_once(DOUBLE_CLICK, move || {
            bar.update(move |p: &mut Panel, tx| {
                if p.tray_wait == (count, Some(id)) {
                    p.tray_wait.1 = None;
                    p.tray_menu(id, tx);
                }
            });
        });
    }

    pub fn tray_twice(&mut self, id: u64) {
        let item = tray_view::item(&self.session, id);
        if item.is_some_and(|i| i.activates && !i.menu.is_empty()) {
            self.tray_wait.1 = None;
            self.close();
            self.cmds.send(Cmd::Tray(TrayAsk::Activate(id)));
        }
    }

    pub fn tray_second(&mut self, id: u64) {
        self.cmds.send(Cmd::Tray(TrayAsk::Second(id)));
    }

    /// Opens or closes its menu.
    pub fn tray_menu(&mut self, id: u64, tx: &mut Tx) {
        self.tray_wait.1 = None;
        let item = tray_view::item(&self.session, id);
        if item.is_some_and(|i| !i.menu.is_empty()) {
            self.toggle(Menu::Tray(id), false, tx);
        } else if item.is_some() {
            // Some have rows only once they are asked.
            self.cmds.send(Cmd::Tray(TrayAsk::Opened(id, 0, true)));
        }
    }

    /// Ends what [`Self::toggle`] may have begun for a menu without a grab.
    fn release_keys(&self) {
        if let Some(bar) = &self.bar {
            bar.release_keys();
        }
    }

    /// `keyboard`: it was a key that asked, so the menu's first control gets the keyboard.
    pub fn toggle(&mut self, menu: Menu, keyboard: bool, tx: &mut Tx) {
        if self.close() == Some(menu) {
            tx.blur();
            return;
        }
        type View = fn(&MenuState, &mut Cx<MenuState>) -> El;
        let (label, view): (_, View) = match menu {
            Menu::Date => (DATE, date_menu),
            Menu::System => (QUICK, system_menu),
            Menu::Access => (*ACCESS, a11y::menu),
            Menu::Click => (*CLICK, click_type::view),
            Menu::NewWindows => (strip_position::CHOICES.title, strip_menu::position_view),
            Menu::FocusedColumn => (strip_focus_mode::CHOICES.title, strip_menu::focus_mode_view),
            Menu::Clipboard => ("Clipboard", clipboard_menu::view),
            Menu::Input => (*KEYBOARD, input_menu::view),
            Menu::Tray(_) => ("Tray Icon Menu", tray_view::view),
            Menu::Extension(_) => ("Extension Menu", ext_view::menu),
        };
        (self.unfolded, self.day, self.dragging) = (None, None, false);
        self.clipboard_shape = Default::default();
        let keyboard = keyboard || self.held;
        let (at, size) = self.room(menu);
        self.size = size;
        if menu == Menu::System {
            self.cmds.send(Cmd::QuickOpened);
        }
        self.cmds.send(Cmd::ListOpen(menu == Menu::Date));
        if menu == Menu::Date {
            self.cmds.send(events_needed(&self.session, 0));
        }
        let mut tray = None;
        if let Menu::Tray(id) = menu {
            tray = Some(id);
            self.cmds.send(Cmd::Tray(TrayAsk::Opened(id, 0, true)));
        }
        let mut ext = ext_view::Rows::default();
        ext.open.clone_from(&self.ext.open);
        if let Menu::Extension(n) = menu {
            ext.of = Some(n);
            self.cmds.send(Cmd::Extension(ext::Does::Opened(n)));
        }
        let spec = PopupSpec::new(self.placement(at, size))
            .label(label)
            .grab(PopupGrabPolicy::PreferGrab);
        let (session, cmds) = (self.session.clone(), self.cmds.clone());
        let make = |sender| MenuState {
            session,
            cmds,
            month: 0,
            day: None,
            open_groups: HashSet::new(),
            open_notices: HashSet::new(),
            heights: HashMap::new(),
            unfolded: None,
            edit: Default::default(),
            tray,
            ext,
            clip: Default::default(),
            shown: false,
            keyboard,
            sender: Some(sender),
        };
        match self.host.open_stateful(&spec, make, view) {
            PopupOutcome::Native(handle) => {
                self.open = Some((menu, handle.id()));
                // Only a click gives a menu the keyboard. When a screen reader opened it, the
                // bar takes the keys and passes them on.
                if !handle.grab_attached()
                    && let Some(bar) = &self.bar
                {
                    bar.request_keys();
                    tx.focus("bar", false);
                }
            }
            PopupOutcome::FallbackInWindow(why) => eprintln!("runa-tuna: no menu: {why:?}"),
        }
    }

    pub fn is_open(&self, menu: Menu) -> bool {
        self.open.is_some_and(|(m, _)| m == menu)
    }
}

/// Runs every turn of the loop: the menus' presses and closings.
pub fn poll(panel: &mut Panel, _: f64, tx: &mut Tx) -> bool {
    let notes = panel.host.poll_events();
    let actions = panel.host.drain_actions();
    let _ = panel.host.schedule_retry_wake(tx);
    let mut changed = false;
    for action in actions {
        let payload = action.payload().unwrap_or_default();
        match action.id() {
            OPEN_APP => panel.cmds.send(Cmd::OpenApp(payload.into())),
            UNFOLD => panel.unfold(payload, tx),
            TILE_DRAG => {
                panel.dragging = payload == "1";
                panel.resize(tx);
            }
            DAY => {
                panel.day = payload.parse().ok();
                panel.fit();
            }
            clipboard_menu::SHAPE => {
                panel.clipboard_shape = clipboard_menu::Shape::read(payload);
                panel.fit();
            }
            clipboard_menu::COPIED => tx.announce(COPIED_WORDS, LiveRegion::Polite),
            _ => {}
        }
    }
    if panel.shrinking.done(tx) {
        panel.fit();
    }
    if panel.dots.pass(tx) {
        tx.animated();
        changed = true;
    }
    for note in notes {
        if let PopupNotification::Placed { id, .. } = note {
            let shown = |m: &mut MenuState| m.shown = true;
            changed |= panel.host.update_popup_state(id, shown);
        }
        if let PopupNotification::Dismissed { id, .. } = note
            && panel.open.is_some_and(|(_, open)| open == id)
        {
            let menu = panel.open.take().map(|(menu, _)| menu);
            menu.into_iter().for_each(|menu| panel.closed(menu));
            panel.held = false;
            panel.cmds.send(Cmd::ListOpen(false));
            panel.release_keys();
            tx.blur();
            changed = true;
        }
    }
    changed
}

thread_local! {
    static TEXT_SCALING: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
}

/// Sets the `text-scaling-factor` for [`panel_height`] on this thread, as `shell::set_look` does.
pub fn set_text_scaling(scaling: f32) {
    TEXT_SCALING.set(scaling);
}

/// How high the top bar is: as much higher as GNOME's Large Text makes texts larger. A larger font
/// alone doesn't change it, as in the GTK shell, until the bar's text needs more.
pub fn panel_height() -> f32 {
    let scaled = (32.0 * TEXT_SCALING.get()).round();
    shell::panel_height().max(scaled)
}

/// Something of rune-adwaita's in the top bar, made as high as this one needs it.
fn fitted(part: El) -> El {
    let height = panel_height() - 6.0;
    let part = part.h(height).radius(height / 2.0);
    match panel_height() > shell::panel_height() {
        // What it lights up with is as round as in the lower bar.
        true => part.clip_rounded(height / 2.0),
        false => part,
    }
}

/// `shell::panel_button`. With high contrast what is open has the outline that the GTK shell gives
/// it, as the white behind it alone is a faint sign.
pub fn bar_button(key: &str, label: &str, padding: f32, open: bool) -> El {
    let button = fitted(shell::panel_button(key, label, padding, open));
    if !open || !shell::look().high_contrast {
        return button;
    }
    button.child(
        el().key(format!("outline-{key}"))
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .radius((panel_height() - 6.0) / 2.0)
            .border(1.0, shell::tint(0.4))
            .a11y_hidden(),
    )
}

pub fn view(p: &Panel, cx: &mut Cx<Panel>) -> El {
    shell::focus_ring(cx);
    let s = &*p.session;
    if s.locked {
        return el();
    }
    let activities = bar_button("activities", &tr("Activities"), ACTIVITIES_PX, s.overview)
        .checked(s.overview)
        .on_layout(Panel::activities_moved)
        .on_wheel(|_: &mut Panel, _, _| true)
        .on_press(|p: &mut Panel, tx: &mut Tx| {
            p.leave(tx);
            p.cmds.send(Cmd::ToggleOverview);
        })
        .child(match s.strip.stacked {
            true => el().size(crate::ws_grid::GUTTER as f32, 8.0).a11y_hidden(),
            false => p.dots.view(s.workspaces.len()),
        })
        .child(
            // The compositor opens and closes the overview itself when a pointer or finger comes
            // down here, so what such a press does as it ends mustn't do it again.
            el().key("activities-pointer")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .focusable(false)
                .a11y_hidden()
                .on_press(|p: &mut Panel, tx: &mut Tx| _ = p.leave(tx)),
        )
        .children(
            s.strip
                .stacked
                .then(|| crate::ws_rows::view(p, p.dots.at(), p.dots.motion())),
        );

    let open = p.is_open(Menu::Date);
    let clock = bar_button("clock", DATE, 12.0, open)
        .role("menu")
        .description(s.clock.clone())
        .expanded(open)
        .on_layout(|p: &mut Panel, at| p.clock_at = at)
        .on_press(|p: &mut Panel, tx: &mut Tx| p.toggle(Menu::Date, false, tx))
        .child(shell::panel_text(s.clock.clone()));
    let clock = match s.toggles.do_not_disturb {
        Some(true) => clock.child(shell::panel_icon("notifications-disabled-symbolic")),
        _ => clock,
    };

    let input = s.input.current().map(|short| {
        let open = p.is_open(Menu::Input);
        bar_button("input", *KEYBOARD, 9.0, open)
            .role("menu")
            .mr(7.0)
            .expanded(open)
            .a11y_value(short.to_owned())
            .on_layout(|p: &mut Panel, at| p.input_at = at)
            .on_press(|p: &mut Panel, tx: &mut Tx| p.toggle(Menu::Input, false, tx))
            .child(shell::panel_text(short))
    });

    let open = p.is_open(Menu::System);
    let mut system = bar_button(
        "system",
        &ptr("System menu in the top bar", "System"),
        9.0,
        open,
    )
    .role("menu")
    .expanded(open)
    .on_layout(|p: &mut Panel, at| p.system_at = at)
    .on_press(|p: &mut Panel, tx: &mut Tx| p.toggle(Menu::System, false, tx));
    let (strip_status, system_status): (Vec<_>, Vec<_>) = s
        .status
        .iter()
        .partition(|status| matches!(status.place, Place::NewWindows | Place::FocusedColumn));
    let strip_button = |status: &Status, menu: Menu, at: fn(&mut Panel, [f32; 4])| {
        let open = p.is_open(menu);
        bar_button(strip_menu::key(menu), &status.label, 9.0, open)
            .role("menu")
            .expanded(open)
            .on_layout(at)
            .on_press(move |p: &mut Panel, tx: &mut Tx| p.toggle(menu, false, tx))
            .child(shell::panel_icon(&status.icon))
    };
    let strip_buttons: Vec<El> = strip_status
        .iter()
        .map(|status| match status.place {
            Place::NewWindows => {
                strip_button(status, Menu::NewWindows, |p, at| p.new_windows_at = at)
            }
            _ => strip_button(status, Menu::FocusedColumn, |p, at| {
                p.focused_column_at = at
            }),
        })
        .collect();
    system = system.children(system_status.iter().map(|status| {
        let icon = match ext_view::tint(status.tone, hex(s.accent)) {
            _ if status.alert => shell::panel_alert(&status.icon),
            Some(tint) => shell::panel_tinted(&status.icon, tint),
            None => shell::panel_icon(&status.icon),
        };
        icon.mr(8.0)
    }));
    let battery = s.battery.as_ref();
    system = system.child(match battery {
        Some(b) => gauge::in_bar(b),
        None => shell::panel_icon("system-shutdown-symbolic"),
    });
    if let Some(b) = battery.filter(|b| b.in_bar) {
        system = system.child(shell::panel_text(b.title.clone()));
    }
    let said = system_status.iter().map(|status| status.label.as_str());
    let said: Vec<&str> = said.chain(battery.map(|b| b.summary.as_str())).collect();
    if !said.is_empty() {
        system = system.description(said.join(", "));
    }

    let record = s.recording.map(|seconds| {
        fitted(shell::panel_stop_recording(
            "stop-recording",
            &tr("Stop Screencast"),
            &elapsed(seconds),
        ))
        .a11y_value(elapsed(seconds))
        .on_press(|p: &mut Panel| p.cmds.send(Cmd::StopRecording))
    });
    let stop = s.shared.then(|| {
        fitted(shell::panel_stop_sharing("stop-sharing", &tr(STOP_SHARING)))
            .on_press(|p: &mut Panel| p.cmds.send(Cmd::StopSharing))
    });

    let access = s.access_shown.then(|| {
        let open = p.is_open(Menu::Access);
        bar_button("access", *ACCESS, 9.0, open)
            .role("menu")
            .expanded(open)
            .on_layout(|p: &mut Panel, at| p.access_at = at)
            .on_press(|p: &mut Panel, tx: &mut Tx| p.toggle(Menu::Access, false, tx))
            .child(shell::panel_icon("accessibility-menu-symbolic"))
    });

    let click = s.click.map(|click| {
        let open = p.is_open(Menu::Click);
        // GNOME gives this one more room.
        bar_button("click", *CLICK, 15.0, open)
            .role("menu")
            .mr(7.0)
            .expanded(open)
            .on_layout(|p: &mut Panel, at| p.click_at = at)
            .on_press(|p: &mut Panel, tx: &mut Tx| p.toggle(Menu::Click, false, tx))
            .child(shell::panel_icon(input_aid_rules::icon_of(click)))
    });

    let bar = shell::panel()
        .h(panel_height())
        .key("bar")
        .focusable(true)
        .on_key(|p: &mut Panel, key, tx| match p.open {
            Some((_, id)) => p.host.forward_key(id, key),
            None => key.key == Key::Escape && p.leave(tx),
        })
        // To a window that was clicked, say. Its own menus only borrow it.
        .on_window_focus(|p: &mut Panel, on, tx| {
            if !on && p.open.is_none() {
                p.leave(tx);
            }
        })
        .on_wheel(Panel::wheel)
        .directional_focus();
    let mut parts = BTreeMap::from([
        // What an extension counts as one, as in the GTK shell.
        (
            "activities",
            [activities].into_iter().chain(strip::in_bar(s)).collect(),
        ),
        ("clock", vec![clock]),
        ("recording", record.into_iter().collect()),
        ("hover-click", click.into_iter().collect()),
        ("tray", tray_view::buttons(p).collect()),
        ("sharing", stop.into_iter().collect()),
        ("accessibility", access.into_iter().collect()),
        ("input-source", input.into_iter().collect()),
        ("clipboard", clipboard_menu::button(p).into_iter().collect()),
        (
            "system",
            strip_buttons.into_iter().chain([system]).collect(),
        ),
    ]);
    let slots = ext::arranged(PARTS, EXTENSIONS, &s.extensions.items);
    let [left, center, right] = slots.map(|slots| {
        let of = |slot| match slot {
            Slot::Own(name) => parts.remove(name).unwrap_or_default(),
            Slot::Item(n) => ext_view::button(p, n).into_iter().collect::<Vec<El>>(),
        };
        slots.into_iter().flat_map(of).collect::<Vec<_>>()
    });
    // Over the wallpaper in the overview, black otherwise, as in GNOME.
    direction::read(bar)
        .child(shell::panel_black(!s.overview && !s.bare.panel))
        .child(shell::panel_dim(s.overview && s.launcher.folder.is_some()))
        .child(shell::panel_side().children(left))
        .child(row().items_center().children(center))
        .child(shell::panel_side().justify_end().children(right))
}

/// What the top bar has at its start, in its middle and at its end. Extensions count these when
/// they say where a menu goes, also those Runa doesn't have or that are out of sight, so that a
/// place is the same one as in the GTK shell.
const PARTS: [&[&str]; 3] = [
    &["activities"],
    &["clock"],
    &[
        "recording",
        EXTENSIONS,
        "tray",
        "sharing",
        "hover-click",
        "input-method",
        "accessibility",
        "input-source",
        "clipboard",
        "system",
    ],
];
/// Where the buttons of extensions are that say no place.
const EXTENSIONS: &str = "extensions";

const STRIP_MENUS: [(Menu, Place); 2] = [
    (Menu::NewWindows, Place::NewWindows),
    (Menu::FocusedColumn, Place::FocusedColumn),
];

/// What a menu draws from.
pub struct MenuState {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    /// The month shown, counted from this one.
    pub month: i32,
    /// The day of the calendar that was picked, instead of today.
    pub day: Option<Date>,
    /// The groups of notifications that are open.
    pub open_groups: HashSet<String>,
    /// The notifications that show all they say, and how high that is.
    pub open_notices: HashSet<u64>,
    pub heights: HashMap<u64, f32>,
    /// The part of quick settings that is open.
    pub unfolded: Option<String>,
    /// What dragging and the menus of the toggles of quick settings have.
    pub edit: tile_drag::Editing,
    /// The program in the tray whose menu this is.
    pub tray: Option<u64>,
    pub ext: ext_view::Rows,
    /// What the clipboard's menu has of its own.
    pub clip: clipboard_menu::Local,
    /// Not in the first frame, so that the menu moves in.
    pub shown: bool,
    /// It was opened with a key: its first control gets the keyboard.
    pub keyboard: bool,
    /// `None` in tests, which have no popup to close.
    pub sender: Option<PopupActionSender>,
}

/// The names of the menus. Rune wants them to live as long as the program.
const DATE: &str = "Date and Time";
const QUICK: &str = "Quick Settings";
static ACCESS: LazyLock<&str> = LazyLock::new(|| trs("Accessibility"));
static CLICK: LazyLock<&str> = LazyLock::new(|| trs("Dwell Click"));
static KEYBOARD: LazyLock<&str> = LazyLock::new(|| trs("Keyboard"));

/// Asks for the events of the calendar's page `months` after this one.
fn events_needed(s: &Session, months: i32) -> Cmd {
    let month = jiff::ZonedDateTime::now().date().first_of_month() + months.months();
    let days = s.dates.month_page(month);
    Cmd::ShowDays(days[0], days[days.len() - 1])
}

impl MenuState {
    fn set(&mut self, session: Arc<Session>) {
        self.session = session;
        self.clip.follow(&self.session.clipboard);
        if !self.session.tiles.editable {
            self.edit = Default::default();
        }
        notices::still_open(&self.session, &mut self.open_groups);
        notices::still_there(&self.session, &mut self.open_notices, &mut self.heights);
    }

    /// How high all the text of a notification is, once that is known.
    pub fn high(&self, id: u64) -> f32 {
        self.heights.get(&id).copied().unwrap_or_default()
    }

    /// The menu, which moves in once its surface is there.
    pub fn unfolding(&self, menu: El) -> El {
        let mut surface = direction::read(col().w_full().h_full());
        // With animations off the card doesn't move, but Rune would fade in what it holds.
        if shell::look().still {
            surface = surface.instant_entrances();
        }
        match self.shown {
            true => surface.child(shell::unfolding(menu).enter_in_instant()),
            false => surface,
        }
    }

    /// Makes `e` the control that has the keyboard when the menu was opened with it.
    pub fn first(&self, e: El) -> El {
        if self.keyboard { e.autofocus() } else { e }
    }

    pub fn close(&self, tx: &mut Tx) {
        if let Some(sender) = &self.sender {
            sender.emit_and_dismiss("done", tx);
        }
    }

    /// Shows the month `months` after this one, and a day other than today.
    fn show_day(&mut self, months: i32, day: Option<Date>) {
        (self.month, self.day) = (months, day);
        self.cmds.send(events_needed(&self.session, months));
        // Another day may have more events, and need more room.
        if let Some(sender) = &self.sender {
            sender.emit_with(DAY, day.map(|day| day.to_string()).unwrap_or_default());
        }
    }

    /// Turns the calendar's pages. As in GNOME, the same day of the other month is picked.
    fn turn(&mut self, by: i32) {
        let today = jiff::ZonedDateTime::now().date();
        let day = self.day.unwrap_or(today);
        let day = day.checked_add(by.months()).unwrap_or(day);
        self.show_day(self.month + by, Some(day));
    }

    /// Makes `e` open an app and close the menu.
    pub fn opens(&self, e: El, app: &str) -> El {
        match &self.sender {
            Some(sender) => e.on_press(sender.on_press_with_dismiss(OPEN_APP, app)),
            None => e,
        }
    }

    /// Makes `e` open or close a part of quick settings.
    pub fn unfolds(&self, e: El, key: &str) -> El {
        let key = key.to_owned();
        match &self.sender {
            Some(sender) => e.on_press(sender.on_press_with(UNFOLD, key)),
            None => e.on_press(move |m: &mut MenuState| m.unfold(&key)),
        }
    }

    /// Opens or closes a part of quick settings, or a submenu.
    pub fn unfold(&mut self, key: &str) {
        match &self.sender {
            Some(sender) => sender.emit_with(UNFOLD, key.to_owned()),
            None => {
                self.unfolded = match self.tray {
                    Some(_) => tray_view::pressed(self.unfolded.as_deref(), key),
                    None => (self.unfolded.as_deref() != Some(key)).then(|| key.to_owned()),
                };
            }
        }
    }

    /// Makes `e` ask for something and close the menu, as picking a row does.
    pub fn does(&self, e: El, cmd: Cmd) -> El {
        let closes = self.sender.is_some();
        e.on_press(move |m: &mut MenuState, tx: &mut Tx| {
            m.cmds.send(cmd.clone());
            if closes {
                m.close(tx);
            }
        })
    }
}

/// Beside a button of the top bar, and part of it in GNOME.
const PANEL_MARGIN: f32 = 3.0;
const ACTIVITIES_PX: f32 = 12.0;
const OPEN_APP: &str = "open-app";
/// A day of the calendar was picked.
const DAY: &str = "day";
/// A toggle of quick settings was picked up ("1") or let go.
pub const TILE_DRAG: &str = "tile-drag";
const UNFOLD: &str = "unfold";
/// The buttons of quick settings that open a menu and aren't toggles.
pub const POWER_MENU: &str = "power";
const SOUND_MENU: &str = "sound-output";
const INPUT_MENU: &str = "sound-input";
/// GTK's time for the second click of a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// The toggles this desktop supports.
pub fn available(s: &Session) -> Vec<Tile> {
    let t = s.toggles;
    let own = |key, title, icon: &str, on: Option<bool>, set: fn(bool) -> Cmd| {
        on.map(|on| Quick {
            key,
            title,
            subtitle: None,
            icon: icon.into(),
            on,
            cmd: set(!on),
            menu: None,
        })
    };
    let own = [
        own(
            "dark",
            trs("Dark Style"),
            "dark-mode-symbolic",
            t.dark,
            Cmd::Dark,
        ),
        own(
            "night-light",
            trs("Night Light"),
            "night-light-symbolic",
            t.night_light,
            Cmd::NightLight,
        ),
        own(
            "dnd",
            trs("Do Not Disturb"),
            "notifications-disabled-symbolic",
            t.do_not_disturb,
            Cmd::DoNotDisturb,
        ),
    ];
    let mut all = s.quick.clone();
    all.extend(own.into_iter().flatten());
    all.extend(s.more.iter().cloned());
    let all = all.into_iter().map(|q| Tile::Own(Box::new(q)));
    let others = s.extensions.toggles().cloned().map(Tile::Extension);
    all.chain(others).collect()
}

/// The toggles to show: those this desktop supports and the user didn't hide.
pub fn toggles(s: &Session) -> Vec<Tile> {
    tiles::arranged(available(s), &s.tiles)
}

/// The settings app that is installed.
pub fn settings_app(s: &Session) -> Option<&'static str> {
    [TUNA_SETTINGS, GNOME_SETTINGS]
        .into_iter()
        .find(|id| s.app(id).is_some())
}

/// What opens in quick settings.
enum Below {
    Own(Box<QuickMenu>),
    Extension(Arc<ext::Item>),
}

/// The menu a button opens.
fn below(s: &Session, key: &str) -> Option<Below> {
    let own = match key {
        POWER_MENU => has_power_menu(s).then(|| power_menu(s)),
        SOUND_MENU => s.outputs.clone(),
        INPUT_MENU => s.inputs.clone(),
        BRIGHTNESS_MENU => s.brightness_menu.clone(),
        key => {
            let mut all = toggles(s).into_iter();
            match all.find(|t| t.key() == key)? {
                Tile::Own(q) => q.menu,
                Tile::Extension(item) => {
                    return ext_view::has_menu(&item).then_some(Below::Extension(item));
                }
            }
        }
    };
    own.map(|menu| Below::Own(Box::new(menu)))
}

fn has_power_menu(s: &Session) -> bool {
    !s.power.is_empty() || s.switch_user
}

/// GNOME's: suspending, then everything that ends the session, then logging out and other users.
fn power_menu(s: &Session) -> QuickMenu {
    let row = |action: &PowerAction| QuickRow {
        label: match action {
            PowerAction::Suspend => tr("Suspend"),
            PowerAction::Restart => tr("Restart…"),
            PowerAction::PowerOff => tr("Power Off…"),
            PowerAction::LogOut => tr("Log Out…"),
        },
        apart: *action == PowerAction::LogOut,
        cmd: Some(Cmd::Power(*action)),
        ..QuickRow::default()
    };
    let switch = s.switch_user.then(|| QuickRow {
        label: tr("Switch User…"),
        // The line is above logging out, where there is that.
        apart: !s.power.contains(&PowerAction::LogOut),
        cmd: Some(Cmd::SwitchUser),
        ..QuickRow::default()
    });
    QuickMenu {
        icon: "system-shutdown-symbolic".into(),
        title: ptr("title", "Power Off"),
        rows: s.power.iter().map(row).chain(switch).collect(),
        ..QuickMenu::default()
    }
}

/// Room for the words of a menu without rows.
const EMPTY: f32 = 78.0;
/// And for a slider in one.
const SLIDE: f32 = shell::QUICK_SLIDER + 6.0;

/// The height of a part of quick settings that is open.
fn unfolded_height(m: &QuickMenu) -> f32 {
    let rows = m.rows.len() + usize::from(m.settings.is_some());
    let slides = m.slides.len() as f32 * SLIDE;
    let more = match m.rows.is_empty() && m.slides.is_empty() {
        true => EMPTY,
        false => slides,
    };
    let apart = m.rows.iter().filter(|r| r.apart).count();
    shell::quick_menu_height(rows, usize::from(m.settings.is_some()) + apart, more)
}

fn sliders(s: &Session) -> usize {
    [&s.volume, &s.microphone, &s.brightness]
        .into_iter()
        .flatten()
        .count()
}

pub(crate) fn system_size(
    s: &Session,
    unfolded: Option<&str>,
    open: &ext_view::Open,
    dragging: bool,
) -> (f32, f32) {
    let rows = toggles(s).len().div_ceil(2) as f32;
    let (width, height) = shell::quick_toggle_size();
    let gap = shell::QUICK_GAP;
    let width = 2.0 * width + gap;
    let mut content = shell::ROUND_BUTTON + rows * (height + gap);
    if let Some(tray) = tile_drag::tray_height(s, dragging) {
        content += tray + gap;
    }
    content += sliders(s) as f32 * (shell::QUICK_SLIDER + gap);
    match unfolded.and_then(|key| below(s, key)) {
        Some(Below::Own(menu)) => content += unfolded_height(&menu) + gap,
        Some(Below::Extension(item)) => content += ext_view::quick_height(&item, open) + gap,
        None => {}
    }
    let (width, height) = shell::menu_size((width, content), shell::QUICK_PADDING);
    // It scrolls where the screen is too low.
    (width, height.min(s.screen.1 - panel_height()))
}

pub fn system_menu(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    shell::focus_ring(cx);
    let s = &*m.session;
    let accent = hex(s.accent);
    let open = m.unfolded.as_deref();
    let menu = open.and_then(|key| below(s, key));
    let dimmed = menu.is_some();
    let dim = |e: El| shell::dimming(e, dimmed);
    let mut content = col().gap(shell::QUICK_GAP).child(dim(first_row(m)));
    // A menu goes under the row its button is in.
    let menu_under = |content: El, keys: &[&str]| {
        let menu = match (&menu, open) {
            (Some(menu), Some(key)) if keys.contains(&key) => Some(match menu {
                Below::Own(menu) => unfolded(m, key, menu, accent),
                Below::Extension(item) => ext_view::unfolded(m, item, accent),
            }),
            _ => None,
        };
        let place = format!("under-{}", keys.first().unwrap_or(&""));
        content.child(shell::submenu_place(&place, menu, shell::QUICK_GAP))
    };
    content = menu_under(content, &[POWER_MENU]);

    if let Some(level) = &s.volume {
        let line = slider(level, "volume", &tr("Volume"), accent, Ask::Volume, |on| {
            Some(Ask::Mute(on))
        });
        let line = beside(
            line,
            m,
            SOUND_MENU,
            &tr("Sound Output"),
            s.outputs.is_some(),
        );
        content = menu_under(content.child(dim(line)), &[SOUND_MENU]);
    }
    if let Some(level) = &s.microphone {
        let mute = |on| Some(Ask::MuteMicrophone(on));
        let line = slider(
            level,
            "microphone",
            &tr("Microphone"),
            accent,
            Ask::Microphone,
            mute,
        );
        let line = beside(line, m, INPUT_MENU, &tr("Sound Input"), s.inputs.is_some());
        content = menu_under(content.child(dim(line)), &[INPUT_MENU]);
    }
    if let Some(level) = &s.brightness {
        let line = slider(
            level,
            "brightness",
            &tr("Brightness"),
            accent,
            Ask::Brightness,
            |_| None,
        );
        let label = tr("Open brightness menu");
        let line = beside(
            line,
            m,
            BRIGHTNESS_MENU,
            &label,
            s.brightness_menu.is_some(),
        );
        content = menu_under(content.child(dim(line)), &[BRIGHTNESS_MENU]);
    }
    let shown = tile_drag::previewed(m);
    for pair in shown.chunks(2) {
        let cells = pair.iter().map(|tile| {
            let view = match tile {
                Tile::Own(q) => toggle(m, q, accent),
                Tile::Extension(item) => ext_view::toggle(m, item, accent),
            };
            tile_drag::grab(m, tile, view)
        });
        let line = row().gap(shell::QUICK_GAP).children(cells);
        let keys: Vec<_> = pair.iter().map(Tile::key).collect();
        let keys: Vec<&str> = keys.iter().map(|k| &**k).collect();
        content = menu_under(content.child(dim(line)), &keys);
    }
    if let Some(tray) = tile_drag::tray(m) {
        content = content.child(dim(tray));
    }
    let content = content.grow(1.0).min_h(0.0).directional_focus();
    // Its toggles are as wide as they are.
    let content = shell::scrolling_beside(content, "quick", shell::QUICK_PADDING);
    let card = match menu {
        Some(_) => shell::dimmed_menu(36.0, shell::QUICK_PADDING, content),
        None => shell::quick_settings_menu(36.0, shell::QUICK_PADDING, content),
    };
    // Its surface has room for all of it already, or still.
    let height = system_size(s, open, &m.ext.open, m.edit.dragging()).1;
    let motion = shell::submenu_height(menu.is_some());
    // On a low screen it has less, and what is in it scrolls.
    let card = el()
        .w_full()
        .shrink()
        .min_h(0.0)
        .animated_height(height, motion)
        .child(card);
    let surface = m.unfolding(card);
    let surface = match tile_drag::carried(m, accent) {
        Some(copy) => surface.child(copy),
        None => surface,
    };
    match tile_drag::menu(m, cx.window_size()) {
        Some(menu) => surface.child(menu),
        None => surface,
    }
}

/// Adds the button of a slider's menu, when it has one.
fn beside(line: El, m: &MenuState, key: &'static str, label: &str, menu: bool) -> El {
    if !menu {
        return line;
    }
    let button = shell::quick_flat(key, label, "go-next-symbolic", 6.0)
        .expanded(m.unfolded.as_deref() == Some(key));
    line.child(m.unfolds(button, key))
}

/// Lets a long battery label cut itself short instead of pushing the buttons out of the menu.
fn shrinking(pill: El) -> El {
    let radius = shell::ROUND_BUTTON / 2.0;
    row()
        .min_w(0.0)
        .shrink_by(1.0)
        .clip_rounded(radius)
        .child(pill.min_w(0.0).shrink_by(1.0))
}

/// The battery and what doesn't fit a toggle.
fn first_row(m: &MenuState) -> El {
    let s = &*m.session;
    let mut first = row().w_full().h(shell::ROUND_BUTTON).gap(shell::QUICK_GAP);
    let claim = s.extensions.power.as_ref();
    let mark = claim.map(|claim| ext_view::Mark::of(claim, hex(s.accent)));
    let color = |m: Option<&ext_view::Mark>| m.map_or(shell::tint(1.0), |m| m.text);
    if let Some(b) = &s.battery {
        let label = format!("Battery {}", b.title);
        let pill = gauge::pill(b, &label, color(mark.as_ref()));
        let pill = match &mark {
            Some(mark) => mark.on_pill(pill),
            None => pill,
        };
        first = first.child(shrinking(pill));
        first = first.child(el().grow(1.0));
    }
    let take = shell::round_button(
        "screenshot",
        &tr("Take Screenshot"),
        "screenshooter-symbolic",
    );
    first = first.child(m.first(m.does(take, Cmd::OpenScreenshot)));
    if let Some(app) = settings_app(s) {
        let button =
            shell::round_button("settings", &tr("Settings"), "org.gnome.Settings-symbolic");
        first = first.child(m.opens(button, app));
    }
    if s.battery.is_none() {
        first = first.child(el().grow(1.0));
    }
    let lock = shell::round_button(
        "lock",
        &ptr("action", "Lock Screen"),
        "system-lock-screen-symbolic",
    )
    .on_press(|m: &mut MenuState| m.cmds.send(Cmd::Lock));
    if !s.never_locks {
        first = first.child(lock);
    }
    if has_power_menu(s) {
        let mark = mark.filter(|_| s.battery.is_none());
        let power = shell::round_button_in(
            POWER_MENU,
            &tr("Power Off Menu"),
            "system-shutdown-symbolic",
            color(mark.as_ref()),
        )
        .expanded(m.unfolded.as_deref() == Some(POWER_MENU));
        let power = match &mark {
            Some(mark) => mark.on_round(power),
            None => power,
        };
        first = first.child(m.unfolds(power, POWER_MENU));
    }
    first
}

pub fn toggle(m: &MenuState, q: &Quick, accent: Option<Color>) -> El {
    let look = shell::QuickToggle {
        key: q.key,
        title: q.title,
        subtitle: q.subtitle.as_deref(),
        icon: &q.icon,
        on: q.on,
        tint: None,
    };
    let cmd = q.cmd.clone();
    let press = move |m: &mut MenuState| m.cmds.send(cmd.clone());
    if q.menu.is_none() {
        return shell::quick_toggle(&look, accent).on_press(press);
    }
    let open = m.unfolded.as_deref() == Some(q.key);
    let (toggle, arrow) = shell::quick_halves(&look, open, accent);
    let arrow = match opens_menu(q.key) {
        Some(words) => arrow.label(tr_or(words, &format!("{} Menu", q.title))),
        None => arrow,
    };
    let halves = (toggle.on_press(press), m.unfolds(arrow, q.key));
    shell::quick_joined(halves, q.on, accent)
}

/// What GNOME calls the arrow of a toggle.
fn opens_menu(key: &str) -> Option<&'static str> {
    Some(match key {
        "wifi" => later("Open Wi–Fi menu"),
        "wired" => later("Open wired connections menu"),
        "bluetooth" => later("Open Bluetooth menu"),
        "mobile" => later("Open mobile connections menu"),
        "power-mode" => later("Open power profiles menu"),
        "keyboard-backlight" => later("Open keyboard brightness menu"),
        _ => return None,
    })
}

/// A slider beside its icon, which mutes what can be muted.
fn slider(
    level: &Level,
    key: &'static str,
    label: &str,
    accent: Option<Color>,
    set: fn(f64) -> Ask,
    mute: fn(bool) -> Option<Ask>,
) -> El {
    let muted = level.muted;
    let icon = match mute(!muted) {
        Some(ask) => {
            let label = if muted { tr("Unmute") } else { tr("Mute") };
            shell::quick_flat(&format!("{key}-mute"), &label, &level.icon, 9.0)
                .on_press(move |m: &mut MenuState| m.cmds.send(Cmd::Ask(ask.clone())))
        }
        None => el().child(adw::icon::symbolic(&level.icon, 16.0, Color::WHITE)),
    };
    let value = (level.percent, level.limit);
    let change = move |m: &mut MenuState, v, done| {
        m.cmds.send(Cmd::Ask(set(v)));
        if done && key != "brightness" {
            m.cmds.send(Cmd::Slid(key == "volume"));
        }
    };
    let track = shell::quick_slider(key, label, value, accent, change);
    row()
        .h(shell::QUICK_SLIDER)
        .items_center()
        .gap(10.0)
        .child(icon)
        .child(el().grow(1.0).min_w(0.0).child(track))
}

/// The menu that is open in quick settings.
fn unfolded(m: &MenuState, key: &str, menu: &QuickMenu, accent: Option<Color>) -> El {
    let mut rows = col();
    for (i, slide) in menu.slides.iter().enumerate() {
        rows = rows.child(slide_view(&format!("{key}-slide-{i}"), slide, accent));
    }
    if menu.rows.is_empty() && menu.slides.is_empty() {
        let words = shell::line(menu.empty, shell::bold());
        rows = rows.child(col().h(EMPTY).items_center().justify_center().child(words));
    }
    for (i, r) in menu.rows.iter().enumerate() {
        if r.apart {
            rows = rows.child(shell::quick_separator());
        }
        let label = r.described.as_deref().unwrap_or(&r.label);
        let mut line = shell::quick_row(&row_key(key, i, r.cmd.as_ref()), label);
        if !r.icon.is_empty() {
            line = line.child(shell::network_icon(&r.icon, r.locked));
        }
        line = line.child(shell::quick_label(&r.label));
        if let Some(hint) = r.hint {
            line = line.child(shell::quick_hint(hint)).description(hint);
        }
        if r.checked {
            line = line.child(shell::quick_check()).a11y_selected(true);
        }
        if let Some(on) = r.switch {
            line = line.role("menuitemcheckbox").checked(on);
            line = line.child(shell::quick_switch(on, accent));
        }
        line = match r.cmd.clone() {
            Some(cmd) if r.switch.is_some() => {
                line.on_press(move |m: &mut MenuState| m.cmds.send(cmd.clone()))
            }
            Some(cmd) => m.does(line, cmd),
            None => line,
        };
        rows = rows.child(line);
    }
    if let Some((name, panel)) = menu.settings {
        let line = shell::quick_row(&format!("{key}-settings"), name);
        let line = line.child(shell::quick_label(name));
        rows = rows.child(shell::quick_separator());
        rows = rows.child(m.does(line, Cmd::Ask(Ask::Settings(panel))));
    }
    let on = m.session.quick.iter().any(|q| q.key == key && q.on);
    // GNOME marks only the power mode's.
    let on = on && key == "power-mode";
    shell::quick_menu(&menu.title, &menu.icon, on, accent, rows)
}

/// A row's key, which is also its accessible ID. Those of the power menu say what they do: which of
/// them a computer has differs, so a place in the list names no row.
fn row_key(menu: &str, at: usize, cmd: Option<&Cmd>) -> String {
    let does = match cmd {
        Some(Cmd::Power(action)) => power_name(*action),
        Some(Cmd::SwitchUser) => "switch-user",
        _ => return format!("{menu}-{at}"),
    };
    format!("{menu}-{does}")
}

/// What a row of a power menu is keyed by, here and on the lock screen.
pub(crate) fn power_name(action: PowerAction) -> &'static str {
    match action {
        PowerAction::Suspend => "suspend",
        PowerAction::Restart => "restart",
        PowerAction::PowerOff => "power-off",
        PowerAction::LogOut => "log-out",
    }
}

fn slide_view(key: &str, slide: &QuickSlide, accent: Option<Color>) -> El {
    let what = slide.what.clone();
    let value = (slide.percent, 100.0);
    let change = move |m: &mut MenuState, v: f64, _| {
        m.cmds.send(match &what {
            Slides::Keyboard => {
                let percent = kbd_backlight::slider_brightness(v);
                Cmd::Ask(Ask::Extra(extras::Extra::Keyboard(percent)))
            }
        });
    };
    let track = shell::quick_slider(key, &slide.label, value, accent, change);
    el().h(SLIDE).px(12.0).child(track)
}

/// The date menu without the cards below its calendar.
const DATE_SIZE: (f32, f32) = (766.0, 424.0);
/// How far what is left to scroll to fades away.
const FADE: f32 = 68.0;
/// From the calendar to the first card.
const DISPLAYS_GAP: f32 = 15.0;

/// Room for the cards, which scroll where the screen is too low.
pub fn date_size(s: &Session, day: Option<Date>) -> (f32, f32) {
    let day = day.unwrap_or_else(|| jiff::ZonedDateTime::now().date());
    let (mut width, mut height) = DATE_SIZE;
    // What bigger text adds to the month, and to the two lines above it.
    width += month_width(s) - 280.0;
    height += shell::calendar_height() - 307.0;
    height += shell::body().line_height + shell::large(800.0).line_height - 44.0;
    match displays::height(s, day) {
        0.0 => {}
        cards => height += DISPLAYS_GAP + cards,
    }
    (width, height.min(s.screen.1 - panel_height()))
}

/// The month, with the numbers of its weeks if there are any.
fn month_width(s: &Session) -> f32 {
    match s.dates.numbered {
        true => shell::calendar_width() + shell::week_number_width(),
        false => shell::calendar_width(),
    }
}

/// The notifications that came in, and a calendar.
pub fn date_menu(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    shell::focus_ring(cx);
    let line = shell::column_separator().ml(6.0).mr(10.0);
    let content = row()
        .grow(1.0)
        .min_h(0.0)
        .padding(4.0)
        .on_key(|m: &mut MenuState, key, _| {
            // It closes the groups first, and then the menu.
            let closes = key.key == Key::Escape && !m.open_groups.is_empty();
            if closes {
                m.open_groups.clear();
            }
            closes
        })
        .child(notices::list(m))
        .child(line)
        .child(calendar(m));
    m.unfolding(shell::calendar_menu(30.0, 6.0, content))
}

fn calendar(m: &MenuState) -> El {
    let dates = &m.session.dates;
    let today = jiff::ZonedDateTime::now().date();
    let shown = m.day.unwrap_or(today);
    let month = today.first_of_month() + m.month.months();
    // Today can be pressed when another day or month shows.
    let away = m.month != 0 || shown != today;
    let shade = shell::tint(if away || shell::look().high_contrast {
        1.0
    } else {
        0.5
    });
    let date = dates.day(today);
    let head = col()
        .key("today")
        .mx(4.0)
        .mt(4.0)
        .padding(10.0)
        .pt(11.0)
        .pb(9.0)
        .radius(12.0)
        .child(shell::line(dates.weekday(today), shell::bold()).color(shade))
        .child(shell::line(date.clone(), shell::large(800.0)).color(shade));
    let head = match away {
        true => head
            .role("button")
            .label(date)
            .hover_fill(shell::tint(0.07))
            .on_press(|m: &mut MenuState| m.show_day(0, None)),
        false => head,
    };

    let page = dates.month_page(month);
    let (names, weeks) = (dates.weekdays(), dates.weeks(&page));
    // The numbers of weeks can't get the keyboard, so their days say them.
    let label = |at: usize, day: Date| {
        let day = format!("{}, {}", dates.weekday(day), dates.day(day));
        let week = weeks.get(at / 7);
        week.map_or_else(|| day.clone(), |(_, week)| format!("{day}, {week}"))
    };
    let days: Vec<Day> = page
        .iter()
        .enumerate()
        .map(|(at, day)| Day {
            number: day.day() as u8,
            label: label(at, *day),
            today: *day == today,
            weekend: logic::is_weekend(*day),
            other_month: day.month() != month.month(),
            selected: *day == shown,
            events: !displays::events_of(&m.session, *day).is_empty(),
        })
        .collect();
    let pagers = [
        m.first(shell::calendar_pager(
            "previous-month",
            &tr("Previous month"),
            "pan-start-symbolic",
        ))
        .on_press(|m: &mut MenuState| m.turn(-1)),
        shell::calendar_pager("next-month", &tr("Next month"), "pan-end-symbolic")
            .on_press(|m: &mut MenuState| m.turn(1)),
    ];
    let press = |at: usize, e: El| {
        let day = page[at];
        let months = (day.year() - today.year()) as i32 * 12 + (day.month() - today.month()) as i32;
        e.on_press(move |m: &mut MenuState| m.show_day(months, Some(day)))
    };
    let accent = hex(m.session.accent);
    let title = dates.month(month, today);
    let page = shell::calendar(&title, names, &days, &weeks, accent, pagers, press);

    let cards = displays::cards(m, shown, today);
    let cards = col()
        .key("displays")
        .role("group")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(displays::GAP)
        .px(4.0)
        .pt(DISPLAYS_GAP)
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(FADE)
        .children(cards);
    col()
        .w(month_width(&m.session) + 10.0)
        .h_full()
        .min_h(0.0)
        .child(head)
        .child(page.mt(11.0).mx(5.0))
        .child(cards)
}

#[cfg(test)]
#[path = "top_row_tests.rs"]
mod top_row_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_of_quick_settings_says_when_it_opens_and_closes() {
        let (send, sent) = async_channel::unbounded();
        let mut panel = Panel::new(Cmds(send, async_channel::unbounded().0));
        let wifi = |open| Cmd::Ask(Ask::WifiMenu(open));
        let quick = |key, opening, closing| Quick {
            key,
            title: "",
            subtitle: None,
            icon: String::new(),
            on: true,
            cmd: Cmd::QuickOpened,
            menu: Some(QuickMenu {
                opening,
                closing,
                ..QuickMenu::default()
            }),
        };
        panel.session = Arc::new(Session {
            quick: vec![
                quick("wifi", Some(wifi(true)), Some(wifi(false))),
                quick("bluetooth", None, None),
            ],
            ..Session::default()
        });
        let view: fn(&Panel, &mut Cx<Panel>) -> El = |_, _| el();
        let mut panel = Runtime::new(panel, view, (100.0, 100.0), Env::new(true, 1.0));
        let mut after = |act: fn(&mut Panel, &mut Tx)| {
            panel.update(act);
            std::iter::from_fn(|| sent.try_recv().ok()).collect::<Vec<_>>()
        };
        assert_eq!(after(|p, tx| p.unfold("wifi", tx)), [wifi(true)]);
        assert_eq!(after(|p, tx| p.unfold("wifi", tx)), [wifi(false)]);
        assert_eq!(after(|p, tx| p.unfold("wifi", tx)), [wifi(true)]);
        assert_eq!(after(|p, tx| p.unfold("bluetooth", tx)), [wifi(false)]);
        assert_eq!(after(|p, tx| p.unfold("wifi", tx)), [wifi(true)]);
        // The whole of quick settings goes.
        let gone = [wifi(false), Cmd::QuickClosed];
        assert_eq!(after(|p, _| p.closed(Menu::System)), gone);
        assert_eq!(after(|p, _| p.closed(Menu::System)), [Cmd::QuickClosed]);
    }
}
