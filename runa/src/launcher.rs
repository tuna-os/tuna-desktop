//! What the overview offers besides windows: the pages of the app grid and its folders, the pinned
//! apps, the menus of apps, and what other programs find. This half runs on the session thread and
//! writes a [`View`] into the session; `grid.rs`, `sheet.rs` and `results.rs` draw it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gio::prelude::*;
use tuna_shell_control::gsettings::settings;
use tuna_shell_host::apps::{self, AppEntry, AppProvider};
use tuna_shell_host::control::ControlClient;

use crate::app_favorites::{AppFavorites, desktop_id};
use crate::app_menu::{self, Anchor, Command, Facts, Menu};
use crate::folders::{self, FolderWatch};
use crate::live_apps::LiveApps;
use crate::logic;
use crate::notify::NotifyUi;
use crate::providers;
use crate::removal::Removal;
use crate::results::{Finder, Program, Section};
use crate::session::{Same, Session, match_app};
use crate::speech_search::{self, SpeechSearch};
use crate::store::{is_flatpak, open_store_page, store_app, store_pages_enabled};
use crate::switcheroo::Switcheroo;

/// A folder of the app grid with the apps in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub apps: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    App(String),
    Folder(Folder),
}

impl Item {
    /// What GNOME calls it in the saved order of the grid.
    pub fn id(&self) -> String {
        match self {
            Self::App(id) => desktop_id(id),
            Self::Folder(folder) => folder.id.clone(),
        }
    }

    /// Its key in the grid.
    pub fn key(&self) -> String {
        match self {
            Self::App(id) => format!("app-{id}"),
            Self::Folder(folder) => format!("folder-{}", folder.id),
        }
    }
}

/// What the surfaces draw of all this.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub pages: Same<Vec<Vec<Item>>>,
    pub columns: usize,
    pub rows: usize,
    /// The folder that is open.
    pub folder: Option<String>,
    pub menu: Option<Menu>,
    /// The windows of an app, beside its icon in the dock.
    pub previews: Option<crate::dock_previews::Open>,
    pub results: Same<Vec<Section>>,
    /// Apps can be pinned to the dash.
    pub pins: bool,
    /// Apps that are being uninstalled.
    pub leaving: Vec<String>,
}

impl View {
    /// Where the open menu is, of whichever kind.
    pub fn anchor(&self) -> Option<&Anchor> {
        let menu = self.menu.as_ref().map(|m| &m.at);
        menu.or(self.previews.as_ref().map(|p| &p.at))
    }

    pub fn folder(&self, id: &str) -> Option<&Folder> {
        self.pages.iter().flatten().find_map(|item| match item {
            Item::Folder(folder) if folder.id == id => Some(folder),
            _ => None,
        })
    }

    /// The folder that is open.
    pub fn open_folder(&self) -> Option<&Folder> {
        self.folder(self.folder.as_deref()?)
    }
}

/// What the overview's surfaces ask for.
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    OpenFolder(String),
    CloseFolder,
    RenameFolder(String, String),
    /// Opens the menu of an app.
    Menu(String, Anchor),
    CloseMenu,
    ClosePreviews,
    /// Goes to a window of that menu, and closes it.
    Preview(u64),
    /// The windows in the menu with this id are scrolled to here.
    PreviewsScrolled(u32, [f32; 2]),
    /// A row of the open menu.
    Choose(Command),
    /// Goes to a window.
    Raise(u64),
    /// Pins an app here among the pinned ones, or moves it there.
    Pin(String, Option<usize>),
    Unpin(String),
    /// Puts everything into this order, page by page.
    Arrange(Vec<Vec<String>>),
    /// Puts an app into a folder, or makes one of it and another app.
    Into(String, Item),
    /// Takes an app out of a folder: the folder and the app.
    Out(String, String),
    /// What is typed in the search entry.
    Find(String),
    /// Opens something that a program found: the program and its result.
    Result(Program, String),
    /// Goes on searching in the program itself.
    More(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Before,
    After,
}

/// How many apps fit between the search entry and the dash: columns and rows.
pub fn shape((width, height): (f32, f32), room: (f32, f32)) -> (usize, usize) {
    let (columns, rows) = logic::grid_mode(width as i32, height as i32 - 250);
    let fit = |most: usize, room: f32| {
        let fits = (room + crate::grid::GAP) / (crate::grid::CELL + crate::grid::GAP);
        most.min(fits as usize).max(1)
    };
    (fit(columns, room.0), fit(rows, room.1))
}

/// The app a window with this name belongs to: the one that says so with its `StartupWMClass`,
/// or whose name it is.
fn app_of<'a>(
    classes: &'a HashMap<String, String>,
    name: &str,
    ids: &[&'a str],
) -> Option<&'a str> {
    let class = classes.get(name).map(String::as_str);
    class
        .filter(|id| ids.contains(id))
        .or_else(|| match_app(name, ids))
}

/// Which app a window belongs to, as GNOME's `WindowTracker` has it: by its name, and only one of
/// its sandbox's when it comes from one.
pub fn resolver(
    apps: AppProvider,
) -> impl Fn(Option<&str>, Option<&str>) -> Option<String> + 'static {
    let on_disk = RefCell::new(HashMap::new());
    move |name, sandbox| {
        if let Some(app) = apps.window_app(name, sandbox) {
            return Some(app.app_id.clone());
        }
        // An app that can't be started has windows of its own all the same.
        let id = sandbox.or(name)?.trim_end_matches(".desktop");
        let mut on_disk = on_disk.borrow_mut();
        let found = on_disk
            .entry(id.to_owned())
            .or_insert_with(|| apps::desktop_file_exists(id));
        found.then(|| id.to_owned())
    }
}

/// Every app's `StartupWMClass`. When two have the same, the one of that name gets it.
pub fn read_classes(entries: &[AppEntry]) -> HashMap<String, String> {
    let mut classes = HashMap::new();
    for entry in entries {
        if let Some(class) = &entry.startup_wm_class
            && (*class == entry.app_id || !classes.contains_key(class))
        {
            classes.insert(class.clone(), entry.app_id.clone());
        }
    }
    classes
}

/// The grid: folders and the apps in none, in the saved order and then by name.
fn pages(
    entries: &[AppEntry],
    folders: &[folders::Folder],
    favorites: &[String],
    layout: &[Vec<(String, i32)>],
    per_page: usize,
) -> Vec<Vec<Item>> {
    let (filled, loose) = folders::arrange(folders, entries, favorites);
    let mut items: HashMap<String, (String, Item)> = HashMap::new();
    let mut names = Vec::new();
    let filled = filled.into_iter().map(|(folder, apps)| {
        let apps = apps.iter().map(|a| a.app_id.clone()).collect();
        let (id, name) = (folder.id, folder.name);
        (name.clone(), Item::Folder(Folder { id, name, apps }))
    });
    let loose = loose
        .into_iter()
        .map(|a| (a.name.clone(), Item::App(a.app_id.clone())));
    for (name, item) in filled.chain(loose) {
        names.push(item.id());
        items.insert(item.id(), (name, item));
    }
    let keys: Vec<(&str, &str)> = names
        .iter()
        .map(|id| (id.as_str(), items[id].0.as_str()))
        .collect();
    let placed = logic::grid_layout_pages(&keys, layout, per_page);
    placed
        .into_iter()
        .map(|page| {
            page.iter()
                .filter_map(|id| Some(items.remove(id)?.1))
                .collect()
        })
        .filter(|page: &Vec<Item>| !page.is_empty())
        .collect()
}

/// Tells the user that something was done and how to undo it: a text, and the undoing.
type Tell = Box<dyn Fn(String, Rc<dyn Fn()>)>;

pub struct Launcher {
    pub apps: Rc<LiveApps>,
    favorites: Rc<AppFavorites>,
    folders: FolderWatch,
    /// Has the saved order in it.
    order: Option<gio::Settings>,
    gpus: Rc<Switcheroo>,
    classes: HashMap<String, String>,
    /// The grid has to be put together again.
    stale: Rc<Cell<bool>>,
    /// How many apps the pages were made for.
    shape: (usize, usize),
    finder: Finder,
    speech: SpeechSearch,
    /// Whether GNOME Software can show an app's page.
    software: Cell<bool>,
    pub removal: Removal,
}

const SOFTWARE: &str = "org.gnome.Software";

impl Launcher {
    /// `changed` is called after a change from elsewhere, maybe in the middle of a command.
    pub fn new(changed: Rc<dyn Fn()>, tell: Tell) -> Self {
        let apps = LiveApps::new();
        let favorites = AppFavorites::new(apps.clone());
        favorites.set_notifier(Rc::new(tell));
        let stale = Rc::new(Cell::new(true));
        let touch = {
            let (stale, changed) = (stale.clone(), changed.clone());
            Rc::new(move || {
                stale.set(true);
                changed();
            })
        };
        let folders = FolderWatch::new();
        folders.on_change({
            let touch = touch.clone();
            move || touch()
        });
        favorites.connect_changed({
            let touch = touch.clone();
            move || touch()
        });
        let order =
            settings("org.gnome.shell").filter(|s| crate::core::has(s, "app-picker-layout"));
        if let Some(order) = &order {
            order.connect_changed(Some("app-picker-layout"), move |_, _| touch());
        }
        Self {
            removal: Removal::new(changed.clone()),
            finder: Finder::new(apps.clone(), changed),
            speech: SpeechSearch::default(),
            apps,
            favorites,
            folders,
            order,
            gpus: Switcheroo::new(),
            classes: HashMap::new(),
            stale,
            shape: (0, 0),
            software: Cell::new(false),
        }
    }

    /// Takes the installed apps and their window classes.
    pub fn set_apps(
        &mut self,
        entries: Vec<AppEntry>,
        classes: HashMap<String, String>,
        blocked: &HashSet<String>,
    ) {
        folders::ensure_defaults(&entries);
        self.classes = classes;
        self.software.set(apps::desktop_file_exists(SOFTWARE));
        self.offer(entries, blocked);
    }

    /// Takes the installed apps and which of them a parent has blocked.
    pub fn offer(&mut self, entries: Vec<AppEntry>, blocked: &HashSet<String>) {
        let is_blocked = |e: &AppEntry| blocked.contains(&e.app_id);
        let (blocked, offered) = entries.into_iter().partition(is_blocked);
        self.apps.set(offered, blocked);
        self.stale.set(true);
        self.finder.reload();
    }

    pub fn connect(&mut self, bus: &gio::DBusConnection) {
        self.finder.connect(bus);
    }

    /// See [`app_of`].
    pub fn app_of<'a>(&'a self, name: &str, ids: &[&'a str]) -> Option<&'a str> {
        app_of(&self.classes, name, ids)
    }

    /// The pinned apps that are installed, by their ids without the extension.
    pub fn pinned(&self) -> Vec<String> {
        let ids = self.favorites.ids();
        ids.iter()
            .map(|id| id.trim_end_matches(".desktop").to_owned())
            .collect()
    }

    /// Brings `session` up to date.
    pub fn write(&mut self, session: &mut Session) {
        session.favorites = self.pinned();
        let shape = shape(session.screen, crate::grid::room(session.screen));
        let view = &mut session.launcher;
        view.pins = self.favorites.writable();
        view.results = self.speech.with(self.finder.found());
        view.leaving = self.removal.leaving();
        // What was over the overview goes with it.
        if !session.overview {
            view.folder = None;
            // A dock has menus without it.
            if session.dock.is_none() {
                view.menu = None;
            }
        }
        if !self.stale.replace(false) && self.shape == shape {
            return;
        }
        self.shape = shape;
        (view.columns, view.rows) = shape;
        self.folders.take_dirty();
        let apps = self.apps.get();
        // The session leaves out what isn't to be offered.
        let offered: Vec<AppEntry> = apps
            .apps()
            .iter()
            .filter(|e| session.apps.iter().any(|a| a.id == e.app_id))
            .cloned()
            .collect();
        view.pages = Same::new(pages(
            &offered,
            &self.folders.load(),
            &self.favorites.ids(),
            &folders::picker_layout(),
            shape.0 * shape.1,
        ));
        if view.open_folder().is_none() {
            view.folder = None;
        }
    }

    /// Carries out `what`. True when the overview is to close.
    pub fn run(
        &mut self,
        what: Do,
        session: &mut Session,
        control: Option<&mut ControlClient>,
        own: &NotifyUi,
    ) -> bool {
        let view = &mut session.launcher;
        match what {
            Do::OpenFolder(id) => view.folder = Some(id),
            Do::CloseFolder => (view.folder, view.menu) = (None, None),
            Do::RenameFolder(id, name) => {
                let name = name.trim();
                if !name.is_empty() && view.folder(&id).is_some_and(|f| f.name != name) {
                    folders::rename(&id, name);
                }
            }
            Do::Menu(app, at) => {
                let rows = app_menu::rows(&self.facts(&app, session));
                session.launcher.menu = (!rows.is_empty()).then_some(Menu { app, rows, at });
            }
            Do::CloseMenu => view.menu = None,
            Do::ClosePreviews => view.previews = None,
            // These need the dock.
            Do::Preview(_) | Do::PreviewsScrolled(..) => {}
            Do::Choose(command) => {
                if let Some(menu) = view.menu.take() {
                    return self.choose(&menu.app, command, session, control, own);
                }
            }
            Do::Raise(window) => {
                if let Some(control) = control {
                    let _ = control.activate_window(window);
                }
                return true;
            }
            Do::Pin(app, at) => {
                let id = desktop_id(&app);
                match (self.favorites.is_favorite(&id), at) {
                    (true, Some(at)) => self.favorites.move_to(&id, at),
                    (true, None) => {}
                    (false, at) => self.favorites.add_at(&id, at),
                }
            }
            Do::Unpin(app) => self.favorites.remove(&desktop_id(&app)),
            Do::Arrange(pages) => self.save(&logic::grid_save_pages(&pages)),
            Do::Into(app, Item::Folder(folder)) => folders::add_app(&folder.id, &desktop_id(&app)),
            Do::Into(app, Item::App(other)) => self.make_folder(&app, &other, &ids(view)),
            Do::Out(folder, app) => folders::remove_app(&folder, &desktop_id(&app)),
            Do::Find(text) => {
                self.speech.find(&providers::terms(&text));
                self.finder.find(&text)
            }
            Do::Result(program, id) => {
                match program {
                    Program::App(program) => self.finder.open(program, &id),
                    Program::Speech => speech_search::activate(&id),
                    Program::Extension(_) => {}
                }
                return true;
            }
            Do::More(program) => {
                self.finder.more(program);
                return true;
            }
        }
        false
    }

    /// Makes a folder of two apps, in the place of the second one.
    fn make_folder(&self, app: &str, other: &str, ids: &[Vec<String>]) {
        if app == other {
            return;
        }
        let folder = {
            let apps = self.apps.get();
            let both = [apps.entry(other), apps.entry(app)].map(|e| e.cloned());
            let [Some(other), Some(app)] = both else {
                return;
            };
            folders::create(&[&other, &app])
        };
        let Some(folder) = folder else { return };
        let pages = logic::grid_save_pages(ids);
        let (app, other) = (desktop_id(app), desktop_id(other));
        if let Some(pages) = logic::grid_pages_replace(&pages, &other, &folder, &app) {
            self.save(&pages);
        }
    }

    fn save(&self, pages: &[Vec<(String, i32)>]) {
        if self.order.is_some() {
            folders::save_picker_layout(pages);
        }
    }

    fn facts(&self, app: &str, session: &Session) -> Facts {
        let apps = self.apps.get();
        // A blocked one can still be running.
        let entry = apps.installed(app);
        let mut windows: Vec<(u64, String)> = session
            .windows
            .iter()
            .filter(|w| w.app.as_deref() == Some(app))
            .map(|w| {
                let name = entry.filter(|_| w.title.is_empty()).map(|e| e.name.clone());
                (w.id, name.unwrap_or_else(|| w.title.clone()))
            })
            .collect();
        windows.sort_by_key(|w| w.0);
        let menu = entry
            .map(|e| apps::desktop_menu(&e.app_id))
            .unwrap_or_default();
        Facts {
            installed: entry.is_some(),
            // Any app that doesn't run can be started.
            can_open_new_window: entry
                .is_some_and(|e| windows.is_empty() || e.can_open_new_window()),
            actions: menu.actions.into_iter().map(|a| (a.id, a.name)).collect(),
            favorite: entry
                .filter(|e| self.favorites.writable() && apps.entry(&e.app_id).is_some())
                .map(|e| self.favorites.is_favorite(&desktop_id(&e.app_id))),
            dual_gpu: self.gpus.has_dual_gpu(),
            prefers_other_gpu: menu.prefers_non_default_gpu,
            software: self.software.get(),
            store_page: entry.is_some_and(|e| {
                let file = desktop_id(&e.app_id);
                store_pages_enabled() && is_flatpak(&file) && store_app().is_some()
            }),
            windows,
        }
    }

    fn choose(
        &mut self,
        app: &str,
        command: Command,
        session: &Session,
        mut control: Option<&mut ControlClient>,
        own: &NotifyUi,
    ) -> bool {
        let entry = self.apps.get().installed(app).cloned();
        let name = entry.as_ref().map(|e| e.name.clone());
        let started = match (command, entry) {
            (Command::Raise(window), _) => {
                if let Some(control) = control {
                    let _ = control.activate_window(window);
                }
                return true;
            }
            (Command::Quit, _) => {
                for window in session
                    .windows
                    .iter()
                    .filter(|w| w.app.as_deref() == Some(app))
                {
                    if let Some(control) = control.as_mut() {
                        let _ = control.close_window(window.id);
                    }
                }
                return false;
            }
            (Command::TogglePin, Some(_)) => {
                let id = desktop_id(app);
                match self.favorites.is_favorite(&id) {
                    true => self.favorites.remove(&id),
                    false => self.favorites.add_at(&id, None),
                }
                return false;
            }
            (Command::Details, Some(_)) => {
                match self.facts(app, session).store_page {
                    true => open_store_page(&desktop_id(app)),
                    false => show_details(&desktop_id(app)),
                }
                return true;
            }
            (Command::Uninstall, Some(entry)) => {
                if let Some(store) = store_app() {
                    self.removal.start(app, &entry.name, &store);
                }
                return false;
            }
            (Command::NewWindow, Some(entry)) => apps::open_new_window(&entry),
            (Command::Action(id), Some(_)) => {
                let actions = apps::desktop_menu(app).actions;
                match actions.iter().find(|a| a.id == id) {
                    Some(action) => apps::launch_action(app, action),
                    None => Err(std::io::ErrorKind::NotFound.into()),
                }
            }
            (Command::OtherGpu { discrete }, Some(entry)) => {
                let gpu = self.gpus.discrete_environment().filter(|_| discrete);
                apps::launch_with_environment(&entry, &gpu.unwrap_or_default())
            }
            (_, None) => return false,
        };
        if let Err(e) = started {
            eprintln!("runa-tuna: {app} did not start: {e}");
            own.launch_failed(name.as_deref().unwrap_or(app), &e);
        }
        true
    }
}

fn ids(view: &View) -> Vec<Vec<String>> {
    let page = |page: &Vec<Item>| page.iter().map(Item::id).collect();
    view.pages.iter().map(page).collect()
}

/// Has the software store show an app.
fn show_details(id: &str) {
    let target = (id, "").to_variant();
    let arguments = vec![target].to_variant();
    let nothing = glib::VariantDict::new(None).end();
    let args = glib::Variant::tuple_from_iter(["details".to_variant(), arguments, nothing]);
    gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |bus| {
        let Ok(bus) = bus else { return };
        bus.call(
            Some(SOFTWARE),
            "/org/gnome/Software",
            "org.gtk.Actions",
            "Activate",
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            |reply| {
                if let Err(e) = reply {
                    eprintln!("runa-tuna: App Details: {e}");
                }
            },
        );
    });
}

/// What the actions of the shell's own notifications do, such as undoing: the notification's id,
/// the action's name and the doing.
#[derive(Clone, Default)]
pub struct Undo(Rc<RefCell<HashMap<u64, (&'static str, Undoing)>>>);

type Undoing = Rc<dyn Fn()>;

/// The action that undoes.
pub const UNDO: &str = "undo";

impl Undo {
    pub fn remember(&self, notification: u64, undo: Rc<dyn Fn()>) {
        self.on(notification, UNDO, undo);
    }

    pub fn on(&self, notification: u64, action: &'static str, what: Undoing) {
        self.0.borrow_mut().insert(notification, (action, what));
    }

    /// Does what `action` of a notification says. Only once.
    pub fn run(&self, notification: u64, action: &str) {
        let mut all = self.0.borrow_mut();
        let known = all.get(&notification).is_some_and(|(a, _)| *a == action);
        let what = known.then(|| all.remove(&notification)).flatten();
        drop(all);
        if let Some((_, what)) = what {
            what();
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn entry(id: &str, name: &str) -> AppEntry {
        AppEntry {
            app_id: id.into(),
            name: name.into(),
            generic_name: None,
            keywords: Vec::new(),
            argv: Vec::new(),
            icon: None,
            categories: Vec::new(),
            new_window: Default::default(),
            terminal: false,
            startup_wm_class: None,
        }
    }

    #[test]
    fn sixty_apps_are_on_three_pages_and_each_is_there_once() {
        let entries: Vec<_> = (0..60)
            .map(|i| entry(&format!("a{i:02}"), &format!("App {i:02}")))
            .collect();
        let (columns, rows) = shape((1280.0, 800.0), crate::grid::room((1280.0, 800.0)));
        assert_eq!((columns, rows), (8, 3));
        let pages = pages(&entries, &[], &[], &[], columns * rows);
        assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [24, 24, 12]);
        let ids: Vec<_> = pages.concat().iter().map(Item::id).collect();
        let want: Vec<_> = entries.iter().map(|e| desktop_id(&e.app_id)).collect();
        assert_eq!(ids, want);
    }

    #[test]
    fn folders_take_their_apps_and_the_saved_order_counts() {
        let entries = [
            entry("a", "A"),
            entry("b", "B"),
            entry("c", "C"),
            entry("d", "D"),
        ];
        let folder = folders::Folder {
            id: "tools".into(),
            name: "Tools".into(),
            apps: vec!["b.desktop".into(), "gone.desktop".into()],
            ..Default::default()
        };
        let layout = [vec![("tools".to_owned(), 0), ("d.desktop".to_owned(), 1)]];
        let got = pages(&entries, &[folder], &["a.desktop".into()], &layout, 24);
        let tools = Item::Folder(Folder {
            id: "tools".into(),
            name: "Tools".into(),
            apps: vec!["b".into()],
        });
        assert_eq!(
            got,
            [vec![tools, Item::App("d".into()), Item::App("c".into())]]
        );
    }

    #[test]
    fn a_small_screen_has_what_fits() {
        let screen = (1024.0, 600.0);
        let (columns, rows) = shape(screen, crate::grid::room(screen));
        let (width, height) = crate::grid::room(screen);
        let side = |n: usize| n as f32 * (crate::grid::CELL + crate::grid::GAP) - crate::grid::GAP;
        assert!(side(columns) <= width && side(rows) <= height);
    }

    #[test]
    fn windows_are_found_by_their_class() {
        let with_class = |id: &str, class: Option<&str>| AppEntry {
            startup_wm_class: class.map(str::to_owned),
            ..entry(id, id)
        };
        let ids = ["code", "code-url-handler", "own", "plain", "shared"];
        let entries = [
            with_class("code", Some("Code")),
            with_class("code-url-handler", Some("Code")),
            with_class("own", Some("shared")),
            with_class("plain", None),
            with_class("shared", Some("shared")),
        ];
        let classes = read_classes(&entries);
        let find = |name| app_of(&classes, name, &ids);
        assert_eq!(find("Code"), Some("code"));
        assert_eq!(find("shared"), Some("shared"));
        assert_eq!(find("plain"), Some("plain"));
        assert_eq!(find("unknown"), None);
        // Its app may have been left out.
        assert_eq!(app_of(&classes, "Code", &["plain"]), None);
    }

    #[test]
    fn a_notice_opens_what_it_is_about_only_with_its_own_action() {
        let opened = Rc::new(Cell::new(0));
        let (actions, count) = (Undo::default(), opened.clone());
        actions.on(3, "default", Rc::new(move || count.set(count.get() + 1)));
        actions.run(3, UNDO);
        assert_eq!(opened.get(), 0);
        actions.run(3, "default");
        assert_eq!(opened.get(), 1);
    }

    #[test]
    fn undoing_works_once() {
        let undo = Undo::default();
        let count = Rc::new(Cell::new(0));
        let add = count.clone();
        undo.remember(7, Rc::new(move || add.set(add.get() + 1)));
        undo.run(7, "default");
        undo.run(8, UNDO);
        assert_eq!(count.get(), 0);
        undo.run(7, UNDO);
        undo.run(7, UNDO);
        assert_eq!(count.get(), 1);
    }
}
