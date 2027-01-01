//! Tuna's extensions (docs/extensions.md) on the session thread. `extensions/host.rs` runs them for
//! both shells and lets through only what each may ask for; this keeps what they show as plain data
//! for the surfaces, and tells the host what the user did with it. `ext_view.rs` draws it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::shell;
use rune::Pixels;
use tuna_extension::broker::Contribution;
use tuna_extension::decoration::{Anchor, Claim};
use tuna_extension::discovery;
use tuna_extension::protocol::{IndicatorArea, PanelBox, PanelPlacement, SearchResult};
use tuna_extension::tray::{SupersedeRule, superseded};
use tuna_shell_control::features::secret_clipboard::SecretClipboard;

use crate::extensions::host::{self, NOTICE_ICON, SearchUpdate, View, insert_after};
use crate::extensions::remote::Remote;
use crate::indicators::{Place, Status};
use crate::launcher::Do;
use crate::notify::NotifyUi;
use crate::providers::ProviderSettings;
use crate::results::{Hit, Program, Section};
use crate::session::{Cmd, Same, Session};
use crate::tray::TrayItem;

/// A slider tells where it came to rest, not every step.
const REST: Duration = Duration::from_millis(250);

/// Something that an extension shows.
#[derive(Clone, Debug)]
pub struct Item {
    /// Its number, which no other item gets.
    pub n: u64,
    pub extension: String,
    pub key: String,
    /// All of it has passed the extension's own checks (`tuna_extension::broker::Session`).
    pub shows: Contribution,
    /// `false` while the extension can't be reached.
    pub sensitive: bool,
    /// Counts what the extension said, also when that was the same again: it may have refused what
    /// the user did.
    pub turn: u64,
}

impl Item {
    /// Its button is in the top bar.
    pub fn in_bar(&self) -> bool {
        match &self.shows {
            Contribution::Indicator { area, .. } => *area == IndicatorArea::Panel,
            Contribution::PanelMenu { .. } => true,
            _ => false,
        }
    }

    pub fn is_toggle(&self) -> bool {
        matches!(self.shows, Contribution::Toggle { .. })
    }

    /// What the settings of quick settings call a toggle, as in the GTK shell.
    pub fn tile(&self) -> String {
        host::toggle_id(&self.extension, &self.key)
    }

    fn placement(&self) -> Option<PanelPlacement> {
        match self.shows {
            Contribution::PanelMenu { placement, .. } => placement,
            _ => None,
        }
    }
}

/// What the surfaces draw of all extensions, the first one drawn first.
#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub items: Vec<Arc<Item>>,
    /// Who marks the battery or the power button of quick settings.
    pub power: Option<Claim>,
}

impl Shown {
    pub fn item(&self, n: u64) -> Option<&Arc<Item>> {
        self.items.iter().find(|i| i.n == n)
    }

    pub fn toggles(&self) -> impl Iterator<Item = &Arc<Item>> {
        self.items.iter().filter(|i| i.is_toggle())
    }
}

/// What the surfaces tell of an item, by [`Item::n`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Does {
    /// A button was pressed, or a toggle that is to be on or off.
    Press(u64, bool),
    /// A row of its menu was chosen.
    Row(u64, String),
    /// A slider of its menu was moved.
    Slide(u64, String, u8),
    /// Its menu is about to be drawn.
    Opened(u64),
}

/// Where an item of the top bar goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot<'a> {
    /// Something of the shell's own, which may be out of sight.
    Own(&'a str),
    Item(u64),
}

/// Puts the items into the three parts of the top bar. `own` is what the shell has in each. Items
/// that say no place go before the one called `rest`.
pub fn arranged<'a>(own: [&[&'a str]; 3], rest: &str, items: &[Arc<Item>]) -> [Vec<Slot<'a>>; 3] {
    let mut parts = own.map(|names| names.iter().map(|n| Slot::Own(n)).collect::<Vec<_>>());
    let placed = items.iter().filter(|i| i.in_bar());
    let (placed, others): (Vec<_>, Vec<_>) = placed.partition(|i| i.placement().is_some());
    for item in placed {
        let Some(place) = item.placement() else {
            continue;
        };
        let part = match place.panel_box {
            PanelBox::Left => &mut parts[0],
            PanelBox::Center => &mut parts[1],
            PanelBox::Right => &mut parts[2],
        };
        let at = insert_after(part.len(), place.position).map_or(0, |i| i + 1);
        part.insert(at, Slot::Item(item.n));
    }
    for part in &mut parts {
        if let Some(at) = part.iter().position(|s| *s == Slot::Own(rest)) {
            part.splice(at..at, others.iter().map(|i| Slot::Item(i.n)));
        }
    }
    parts
}

type Sections = Same<Vec<Section>>;

/// What was asked of extensions for the overview, and what they found.
#[derive(Default)]
struct Search {
    query: String,
    /// Counts the questions.
    turn: u64,
    /// The extensions asked, by name: id, name and icon.
    asked: Vec<(String, String, String)>,
    found: BTreeMap<String, Section>,
    /// The last [`Extensions::with`]: what it was given and what came of it.
    merged: Option<(Sections, Sections)>,
}

/// What the extensions show, as the host says it.
struct Model {
    items: RefCell<Vec<Arc<Item>>>,
    last: Cell<u64>,
    /// `None` when it has to be put together again.
    shown: RefCell<Option<Same<Shown>>>,
    search: RefCell<Search>,
    supersedes: RefCell<Vec<SupersedeRule>>,
    /// May be called while anything is in use.
    changed: Box<dyn Fn()>,
    show_apps: Box<dyn Fn()>,
    copies: Box<dyn Fn(SecretClipboard)>,
}

impl Model {
    fn new(
        changed: Box<dyn Fn()>,
        show_apps: Box<dyn Fn()>,
        copies: Box<dyn Fn(SecretClipboard)>,
    ) -> Rc<Self> {
        Rc::new(Self {
            items: RefCell::default(),
            last: Cell::new(0),
            shown: RefCell::default(),
            search: RefCell::default(),
            supersedes: RefCell::default(),
            changed,
            show_apps,
            copies,
        })
    }

    fn next(&self) -> u64 {
        self.last.set(self.last.get() + 1);
        self.last.get()
    }

    fn draws_again(&self) {
        *self.shown.borrow_mut() = None;
        (self.changed)();
    }

    fn find(&self, n: u64) -> Option<Arc<Item>> {
        self.items.borrow().iter().find(|i| i.n == n).cloned()
    }

    fn results(self: &Rc<Self>, extension: &str, results: &[SearchResult]) {
        let (turn, name, own) = {
            let search = self.search.borrow();
            let Some((_, name, icon)) = search.asked.iter().find(|(id, ..)| id == extension) else {
                return;
            };
            (search.turn, name.clone(), icon.clone())
        };
        let (model, extension, results) = (self.clone(), extension.to_owned(), results.to_vec());
        // Icons are files.
        let read = gio::spawn_blocking(move || {
            let picture = |name: &str, size| {
                [name, NOTICE_ICON]
                    .into_iter()
                    .filter(|name| !name.is_empty())
                    .find_map(|name| icon(name, size, discovery::default_dirs()))
            };
            let hits = results.into_iter().map(|r| Hit {
                icon: picture(&r.icon, 32),
                id: r.id,
                name: r.label,
                about: Some(r.subtitle).filter(|s| !s.is_empty()),
            });
            (picture(&own, 48), hits.collect::<Vec<_>>())
        });
        glib::spawn_future_local(async move {
            if let Ok((icon, hits)) = read.await {
                model.found(turn, extension, name, icon, hits);
            }
        });
    }

    /// Shows what an extension found, unless something else was asked meanwhile or it stopped.
    fn found(
        &self,
        turn: u64,
        extension: String,
        name: String,
        icon: Option<Pixels>,
        hits: Vec<Hit>,
    ) {
        {
            let mut search = self.search.borrow_mut();
            let asked = search.asked.iter().any(|(id, ..)| *id == extension);
            if search.turn != turn || !asked {
                return;
            }
            search.merged = None;
            if hits.is_empty() {
                search.found.remove(&extension);
            } else {
                let section = Section {
                    program: Program::Extension(extension.clone()),
                    app: name,
                    icon,
                    hits,
                };
                search.found.insert(extension, section);
            }
        }
        (self.changed)();
    }
}

/// The picture of the icon `name`: the desktop's, else one that an extension ships in the `icons`
/// of its data directory, which [`adw::icon::picture`] doesn't look in.
fn icon<T>(name: &str, size: u32, dirs: impl IntoIterator<Item = (PathBuf, T)>) -> Option<Pixels> {
    let draw = |name: &str| adw::icon::picture(name, size, 2, shell::overview_text());
    let shipped = || {
        let file = format!("{name}.svg");
        let themes = dirs.into_iter().map(|(dir, _)| dir.join("icons/hicolor"));
        themes
            .flat_map(|theme| ["scalable", "symbolic"].map(|kind| theme.join(kind)))
            .filter_map(|kind| std::fs::read_dir(kind).ok())
            .flat_map(|contexts| contexts.flatten())
            .map(|context| context.path().join(&file))
            .find(|path| path.is_file())
    };
    draw(name).or_else(|| draw(shipped()?.to_str()?))
}

/// Whether `new` can take the place of `old` in the same button or toggle.
fn same_kind(old: &Contribution, new: &Contribution) -> bool {
    use Contribution::*;
    match (old, new) {
        (Indicator { area: a, .. }, Indicator { area: b, .. }) => a == b,
        (PanelMenu { placement: a, .. }, PanelMenu { placement: b, .. }) => a == b,
        (Toggle { .. }, Toggle { .. }) => true,
        _ => false,
    }
}

/// What the host tells to draw.
struct Draws(Rc<Model>);

impl View for Draws {
    fn draw(&self, id: &str, key: &str, contribution: Contribution) {
        let model = &self.0;
        {
            let mut items = model.items.borrow_mut();
            let at = items.iter().position(|i| i.extension == id && i.key == key);
            let old = at.map(|at| (at, items[at].clone()));
            let kept = old
                .as_ref()
                .filter(|(_, old)| same_kind(&old.shows, &contribution));
            let item = |n| {
                Arc::new(Item {
                    n,
                    extension: id.to_owned(),
                    key: key.to_owned(),
                    shows: contribution.clone(),
                    sensitive: true,
                    turn: model.next(),
                })
            };
            if let Some((at, old)) = kept {
                items[*at] = item(old.n);
            } else {
                if let Some((at, _)) = old {
                    items.remove(at);
                }
                // A decoration is on a control of the shell: see `Shown::power`.
                if !matches!(contribution, Contribution::Decoration { .. }) {
                    items.push(item(model.next()));
                }
            }
        }
        model.draws_again();
    }

    fn set_sensitive(&self, id: &str, key: &str, sensitive: bool) {
        let mut items = self.0.items.borrow_mut();
        if let Some(item) = items.iter_mut().find(|i| i.extension == id && i.key == key) {
            Arc::make_mut(item).sensitive = sensitive;
        }
        drop(items);
        self.0.draws_again();
    }

    fn remove(&self, id: &str, key: &str) {
        let mut items = self.0.items.borrow_mut();
        items.retain(|i| i.extension != id || i.key != key);
        drop(items);
        self.0.draws_again();
    }

    fn stopped(&self, id: &str) {
        self.0.items.borrow_mut().retain(|i| i.extension != id);
        self.0.draws_again();
    }

    fn search(&self, update: SearchUpdate) {
        match update {
            SearchUpdate::Results { extension, results } => self.0.results(extension, results),
            SearchUpdate::Gone { extension } => {
                let mut search = self.0.search.borrow_mut();
                search.asked.retain(|(id, ..)| id != extension);
                search.found.remove(extension);
                search.merged = None;
                drop(search);
                (self.0.changed)();
            }
        }
    }

    /// The surface with the row has done it: the compositor takes the clipboard only from who has
    /// the keyboard (`ext_view::row`).
    fn copy(&self, _: &str) {}

    fn copy_secret(&self, secret: SecretClipboard) {
        (self.0.copies)(secret);
    }

    fn show_applications(&self) {
        (self.0.show_apps)();
    }

    fn supersede(&self, rules: Vec<SupersedeRule>) {
        *self.0.supersedes.borrow_mut() = rules;
        (self.0.changed)();
    }
}

type Slides = Rc<RefCell<BTreeMap<(u64, String), u8>>>;

pub struct Extensions {
    host: Rc<host::Core>,
    model: Rc<Model>,
    /// The sliders that were moved a moment ago.
    slides: Slides,
}

impl Extensions {
    /// Starts those the user has switched on. `changed`, `show_apps` and `copies`, which
    /// takes a secret to the clipboard, may be called while anything is in use.
    pub fn start(
        notify: Rc<NotifyUi>,
        changed: impl Fn() + 'static,
        show_apps: impl Fn() + 'static,
        copies: impl Fn(SecretClipboard) + 'static,
    ) -> Rc<Self> {
        for (dir, _) in discovery::default_dirs() {
            adw::icon::add_data_dir(dir);
        }
        let host = host::Core::new(Some(notify), Remote::from_env());
        let me = Self::over(
            host,
            Model::new(Box::new(changed), Box::new(show_apps), Box::new(copies)),
        );
        me.host.start();
        me
    }

    fn over(host: Rc<host::Core>, model: Rc<Model>) -> Rc<Self> {
        host.set_view(Box::new(Draws(model.clone())));
        Rc::new(Self {
            host,
            model,
            slides: Slides::default(),
        })
    }

    /// What there is to draw: the very same until something changes.
    pub fn shown(&self) -> Same<Shown> {
        let mut shown = self.model.shown.borrow_mut();
        let power = || {
            let mut owners = self.host.decoration_owners();
            owners.remove(&Anchor::QuickSettingsPower)
        };
        let make = || {
            Same::new(Shown {
                items: self.model.items.borrow().clone(),
                power: power(),
            })
        };
        shown.get_or_insert_with(make).clone()
    }

    /// The icons among those of the system: each extension's together, the first one first.
    pub fn status(&self) -> Vec<Status> {
        let items = self.model.items.borrow();
        let mut order: Vec<&str> = Vec::new();
        let mut icons: Vec<(usize, &str, Status)> = Vec::new();
        for item in items.iter() {
            let Contribution::Indicator {
                icon,
                label,
                tooltip,
                tone,
                area: IndicatorArea::QuickSettings,
            } = &item.shows
            else {
                continue;
            };
            let known = order.iter().position(|id| *id == item.extension);
            let at = known.unwrap_or_else(|| {
                order.push(&item.extension);
                order.len() - 1
            });
            let said = if label.is_empty() { tooltip } else { label };
            let said = match tone.name() {
                Some(tone) => format!("{said}, {tone}"),
                None => said.clone(),
            };
            let status = Status {
                tone: *tone,
                ..Status::new(Place::Extension, icon, said)
            };
            icons.push((at, &item.key, status));
        }
        icons.sort_by_key(|(at, key, _)| (*at, *key));
        icons.into_iter().map(|(_, _, status)| status).collect()
    }

    /// The programs in the tray, without those an extension stands for.
    pub fn tray(&self, all: &[TrayItem]) -> Vec<TrayItem> {
        let rules = self.model.supersedes.borrow();
        let shown = all
            .iter()
            .filter(|i| !superseded(&i.identity, rules.iter()));
        shown.cloned().collect()
    }

    /// What extensions found, ahead of what other programs did.
    pub fn with(&self, others: Sections) -> Sections {
        let mut search = self.model.search.borrow_mut();
        if search.found.is_empty() {
            return others;
        }
        if let Some((given, merged)) = &search.merged
            && *given == others
        {
            return merged.clone();
        }
        let own = search
            .asked
            .iter()
            .filter_map(|(id, ..)| search.found.get(id));
        let merged: Vec<Section> = own.chain(others.iter()).cloned().collect();
        let merged = Same::new(merged);
        search.merged = Some((others, merged.clone()));
        merged
    }

    /// Asks the extensions that `text` is for (`Session::search` says which, and what they hear).
    /// An empty one ends their search.
    fn find(&self, text: &str) {
        // GNOME's switch for all search in other programs.
        let off = !text.is_empty() && ProviderSettings::load().disable_external;
        let text = if off { "" } else { text };
        {
            let mut search = self.model.search.borrow_mut();
            if search.query == text {
                return;
            }
            let turn = search.turn + 1;
            *search = Search {
                query: text.to_owned(),
                turn,
                ..Search::default()
            };
        }
        let asked = self.host.search(text).into_iter();
        let asked = asked.map(|(id, name)| {
            let icon = self.host.icon(&id);
            (id, name, icon)
        });
        self.model.search.borrow_mut().asked = asked.collect();
        (self.model.changed)();
    }

    /// Ends what goes with the overview.
    pub fn follow(&self, s: &Session) {
        if !s.overview || s.locked {
            self.find("");
        }
    }

    /// Carries out what is for an extension. Returns what is left for the shell.
    pub fn take(self: &Rc<Self>, cmd: Cmd) -> Option<Cmd> {
        match cmd {
            Cmd::Extension(does) => {
                self.run(does);
                return None;
            }
            Cmd::Launcher(Do::Result(Program::Extension(id), result)) => {
                self.host.activate_search_result(&id, &result);
                return Some(Cmd::CloseOverview);
            }
            Cmd::Launcher(Do::Find(ref text)) => self.find(text),
            Cmd::QuickOpened => {
                let items = self.model.items.borrow().clone();
                let toggles = items.iter().filter(|i| i.is_toggle());
                toggles.for_each(|i| self.host.mark(&i.extension));
            }
            _ => {}
        }
        Some(cmd)
    }

    fn run(self: &Rc<Self>, does: Does) {
        let (Does::Press(n, _) | Does::Row(n, _) | Does::Slide(n, ..) | Does::Opened(n)) = does;
        // One that went away meanwhile has nothing to press, whatever took its place.
        let Some(item) = self.model.find(n).filter(|i| i.sensitive) else {
            return;
        };
        match does {
            Does::Press(_, on) => self.host.press(&item.extension, &item.key, on),
            Does::Row(_, row) => self.host.menu_item(&item.extension, &item.key, &row, None),
            Does::Opened(_) => self.host.mark(&item.extension),
            Does::Slide(_, row, value) => {
                let slot = (n, row);
                if self
                    .slides
                    .borrow_mut()
                    .insert(slot.clone(), value)
                    .is_some()
                {
                    return;
                }
                let me = Rc::downgrade(self);
                glib::spawn_future_local(async move {
                    glib::timeout_future(REST).await;
                    let Some(me) = me.upgrade() else { return };
                    let value = me.slides.borrow_mut().remove(&slot);
                    if let Some(item) = me.model.find(slot.0) {
                        me.host
                            .menu_item(&item.extension, &item.key, &slot.1, value);
                    }
                });
            }
        }
    }
}

#[cfg(test)]
#[path = "ext_tests.rs"]
pub mod tests;
