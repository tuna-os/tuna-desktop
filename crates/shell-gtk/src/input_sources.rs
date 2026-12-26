//! GNOME 51's keyboard input-source policy (#346, ledger P-IN-06), as
//! gnome-shell 51.0 `js/ui/status/keyboard.js` `InputSourceManager` and
//! `InputSourcePopup` run it:
//!
//! - **MRU order.** Sources are kept most-recently-used first. Activating
//!   one moves it to the front; an interactive switch also saves the
//!   order to `org.gnome.desktop.input-sources mru-sources`, which seeds
//!   the order at the next start (`_updateMruSources`). When `sources`
//!   changes, the remembered order is kept for the sources that remain,
//!   new ones follow in settings order, and the front one is activated.
//! - **The switcher.** `switch-input-source` (Super+Space) opens the
//!   popup over the MRU list with the second entry selected
//!   (`switch-input-source-backward` the last); each further press steps,
//!   Left/Right step, releasing the binding's modifier picks, Escape
//!   cancels. A quick tap therefore flips between the two most recent
//!   sources. Fewer than two sources do nothing. While another shell
//!   popup holds the keyboard (or on the lock screen) it steps to the next
//!   source by position without a popup (`_modifiersSwitcher`).
//! - **Per window.** With `per-window` set, every window (and the
//!   overview, as one more window) remembers the source last active in
//!   it; focusing it activates that source again, and a window seen for
//!   the first time — or since `sources` changed — starts on the first
//!   source (`_setPerWindowInputSource`, `_getNewInputSource`). Turning
//!   the key off forgets every window's source.
//!
//! The compositor holds the XKB sources as the layouts of one keymap, in
//! settings order. Every activation sends the source's layout index
//! (`SetInputSource`), even one this module already holds as current, so
//! a restarted shell puts the compositor on the source it shows. An XKB
//! group toggle (`grp:caps_toggle`) changes the layout without the shell:
//! the compositor reports it (`InputSourceChanged`) and that source
//! becomes current here as if the user had picked it, with nothing sent
//! back.
//!
//! **IBus sources** take part once IBus describes their engines
//! ([`crate::ibus_property_menu::PropertyMenu::find_engines`]); engines it
//! does not know, and all of them while it is away, are left out. Such a
//! source has no layout of its own in the keymap: it uses the XKB source
//! with its engine's layout, else the first. While `sources` lists an IBus
//! source, every activation also sets IBus's global engine
//! (`ibusManager.setEngine`): the source's own, or `xkb:us::eng` for an XKB
//! source, whose keys then pass through IBus unchanged. When the last one
//! is removed the engine is set to that once more; an XKB-only session
//! leaves IBus alone.
//!
//! Until IBus has answered for every listed engine `mru-sources` is not
//! saved, and the order is read from it again afterwards
//! (`_ibusReadyCallback`), so a saved IBus source survives a login.
//!
//! **Password fields** drop the IBus sources (`_ibusSetContentType`): while
//! IBus reports the focused field's purpose as PASSWORD only the XKB
//! sources are listed, the most recent one is current, `mru-sources` is not
//! saved and no window's remembered source changes. The next field, or none,
//! brings the sources, their order and the window's source back; a source
//! the user picked meanwhile leads that order. With IBus sources only
//! nothing changes. IBus going away ends this too.
//!
//! Not carried over: gnome-shell names an XKB source's own IBus engine
//! (`xkb:de::ger`), where the compositor's keymap already holds the layout.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};
use tuna_ibus::engines::EngineDesc;
use tuna_osk::xkb::{unique_short_names, XkbNames};

use crate::ibus_property_menu::PropertyMenu;

/// GNOME's input-sources schema.
pub const SCHEMA: &str = "org.gnome.desktop.input-sources";
/// The IBus engine that passes keys through (`FALLBACK_ENGINE_ID`).
pub const XKB_ENGINE: &str = "xkb:us::eng";
/// `IBus.InputPurpose.PASSWORD`.
pub const PASSWORD_PURPOSE: u32 = 8;
/// `SwitcherPopup`'s `POPUP_DELAY_TIMEOUT`.
pub const POPUP_DELAY: Duration = Duration::from_millis(150);
/// `SwitcherPopup`'s `NO_MODS_TIMEOUT` for bindings without a modifier.
pub const NO_MODS_TIMEOUT: Duration = Duration::from_millis(1500);

/// One input source, as `sources` lists it: `('xkb', 'de+nodeadkeys')`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Source {
    pub kind: String,
    pub id: String,
}

impl Source {
    pub fn xkb(id: &str) -> Self {
        Self {
            kind: "xkb".into(),
            id: id.into(),
        }
    }

    fn is_ibus(&self) -> bool {
        self.kind == "ibus"
    }
}

/// What IBus answered about the engines `sources` names, by id: its
/// description, or `None` for an engine it does not know.
pub type Engines = HashMap<String, Option<EngineDesc>>;

fn engine<'a>(engines: &'a Engines, source: &Source) -> Option<&'a EngineDesc> {
    engines
        .get(&source.id)?
        .as_ref()
        .filter(|_| source.is_ibus())
}

/// `(display name, short name)` of a source.
fn source_names(source: &Source, names: &XkbNames, engines: &Engines) -> (String, String) {
    match engine(engines, source) {
        Some(engine) => (engine.display_name().to_owned(), engine.short_name()),
        None => names.lookup(&source.id),
    }
}

/// The compositor's layout for the source at `position`. An XKB source is
/// one of the keymap's layouts, in order; an IBus source uses the XKB
/// source with its engine's layout, else layout 0.
pub fn layout_index(sources: &[Source], engines: &Engines, position: usize) -> usize {
    let mut xkb = sources.iter().filter(|s| !s.is_ibus());
    match sources.get(position) {
        Some(source) if source.is_ibus() => engine(engines, source)
            .and_then(EngineDesc::xkb_id)
            .and_then(|id| xkb.position(|s| s.id == id))
            .unwrap_or(0),
        _ => sources
            .iter()
            .take(position)
            .filter(|s| !s.is_ibus())
            .count(),
    }
}

/// The XKB source that is the compositor's layout `index`: none beyond the
/// keymap, or for the `us` it falls back to without any XKB source.
pub fn layout_source(sources: &[Source], index: usize) -> Option<usize> {
    sources
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.is_ibus())
        .nth(index)
        .map(|(position, _)| position)
}

/// What remembers a source with `per-window`: a window, or the overview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Holder {
    Window(u64),
    Overview,
}

/// One source row of the panel's input-source menu, as GNOME 51's
/// `InputSourceIndicator` shows it: the display name (xkeyboard-config's,
/// or the IBus engine's), its short name and whether it is the current
/// source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelEntry {
    pub name: String,
    pub short: String,
    pub current: bool,
}

/// What the panel indicator shows: one row per source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanelModel {
    pub entries: Vec<PanelEntry>,
}

impl PanelModel {
    /// `_currentSourceChanged`: the indicator hides with fewer than two
    /// sources. GNOME keeps it for a lone IBus source with properties;
    /// here those have their own button (`ibus_property_menu`).
    pub fn visible(&self) -> bool {
        self.entries.len() > 1
    }

    /// The short name in the panel, empty with no source.
    pub fn current_short(&self) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| entry.current)
            .map(|entry| entry.short.as_str())
    }
}

/// The panel indicator's rows for `sources` (settings order, as
/// `_updateInputSources` sorts them): their names, and GNOME's subscripted
/// short names when two sources share one.
pub fn panel_model(
    sources: &[Source],
    names: &XkbNames,
    engines: &Engines,
    current: Option<usize>,
) -> PanelModel {
    let (full, shorts): (Vec<String>, Vec<String>) = sources
        .iter()
        .map(|source| source_names(source, names, engines))
        .unzip();
    PanelModel {
        entries: full
            .into_iter()
            .zip(unique_short_names(&shorts))
            .enumerate()
            .map(|(index, (name, short))| PanelEntry {
                name,
                short,
                current: current == Some(index),
            })
            .collect(),
    }
}

/// The sources that can be switched to, in settings order: the XKB ones
/// (the compositor's keymap) and the IBus ones whose engine IBus knows.
/// None at all means `us` (`KeyboardManager.DEFAULT_LAYOUT`), which the
/// keymap holds too (`gsettings::xkb_from_sources`).
pub fn usable_sources(list: &[(String, String)], engines: &Engines) -> Vec<Source> {
    let sources: Vec<Source> = list
        .iter()
        .map(|(kind, id)| Source {
            kind: kind.clone(),
            id: id.clone(),
        })
        .filter(|source| source.kind == "xkb" || engine(engines, source).is_some())
        .collect();
    if sources.is_empty() {
        vec![Source::xkb("us")]
    } else {
        sources
    }
}

/// `sources` without the IBus ones; `us` when that leaves none.
fn without_ibus(sources: &[Source]) -> Vec<Source> {
    let xkb: Vec<Source> = sources.iter().filter(|s| !s.is_ibus()).cloned().collect();
    if xkb.is_empty() {
        vec![Source::xkb("us")]
    } else {
        xkb
    }
}

/// `_updateMruSources`: `sources` in the order `mru` had them, new ones
/// following in settings order. `saved` seeds an empty `mru`.
fn mru_order(mru: &[Source], sources: &[Source], saved: &[Source]) -> Vec<Source> {
    let mru: Vec<&Source> = if mru.is_empty() {
        saved.iter().filter(|s| sources.contains(s)).collect()
    } else {
        mru.iter().collect()
    };
    let mut rest = sources.to_vec();
    let mut ordered = Vec::new();
    if mru.len() > 1 {
        for source in mru {
            if let Some(i) = rest.iter().position(|s| s == source) {
                ordered.push(rest.remove(i));
            }
        }
    }
    ordered.extend(rest);
    ordered
}

/// The IBus engines `sources` names.
fn ibus_ids(list: &[(String, String)]) -> Vec<String> {
    list.iter()
        .filter(|(kind, _)| kind == "ibus")
        .map(|(_, id)| id.clone())
        .collect()
}

/// An activation the manager asks for: the source's position in the
/// list, and whether the user chose it (then `mru-sources` is saved).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activation {
    pub index: usize,
    pub interactive: bool,
}

/// `InputSourceManager`'s state, without GTK.
#[derive(Debug, Default)]
pub struct Manager {
    sources: Vec<Source>,
    /// Bumped whenever `sources` changes (GNOME compares the window's
    /// `_inputSources` object with the manager's).
    generation: u64,
    mru: Vec<Source>,
    current: Option<usize>,
    per_window: bool,
    held: HashMap<Holder, (u64, Source)>,
    holder: Option<Holder>,
    /// The engines `sources` lists, usable or not, and IBus's answers.
    ibus: Vec<String>,
    engines: Engines,
    /// The MRU order was read before IBus had answered: read it again.
    reseed: bool,
    /// IBus's global engine follows the current source.
    driving: bool,
    /// A password field has the focus (`_disableIBus`).
    password: bool,
    /// The MRU order of all sources while the IBus ones are left out for
    /// it (`_mruSourcesBackup`).
    backup: Option<Vec<Source>>,
}

impl Manager {
    /// `sources` as the settings hold it, or IBus's answers, changed:
    /// `None` when the usable sources stay the same.
    pub fn update(&mut self, list: &[(String, String)], saved: &[Source]) -> Option<Activation> {
        self.ibus = ibus_ids(list);
        self.engines.retain(|id, _| self.ibus.contains(id));
        let complete = self.complete();
        let all = usable_sources(list, &self.engines);
        let sources = if self.password {
            without_ibus(&all)
        } else {
            all.clone()
        };
        let (dropped, drops) = (self.backup.is_some(), sources != all);
        // An empty order is one to read again, also for the same sources.
        if sources == self.sources && dropped == drops && !self.mru.is_empty() {
            if let Some(backup) = &mut self.backup {
                // What is left out may have changed.
                if self.reseed && complete {
                    backup.clear();
                }
                *backup = mru_order(backup, &all, saved);
            }
            self.reseed &= !complete;
            return None;
        }
        let holder = self.holder.filter(|_| self.per_window);
        if drops && !dropped {
            // The window's source to return to.
            if let (Some(holder), Some(source)) = (holder, self.current_source().cloned()) {
                self.held.entry(holder).or_insert((self.generation, source));
            }
        }
        // Read before the front source is activated in the window.
        let remembered = holder
            .filter(|_| dropped && !drops)
            .map(|holder| self.held.get(&holder).map(|(_, source)| source.clone()));
        let mut order = self
            .backup
            .take()
            .unwrap_or_else(|| std::mem::take(&mut self.mru));
        if self.reseed && complete {
            order.clear();
        }
        if order.is_empty() {
            self.reseed = !complete;
        }
        if drops {
            let order = mru_order(&order, &all, saved);
            self.mru = order.iter().filter(|s| !s.is_ibus()).cloned().collect();
            self.backup = Some(order);
            return Some(self.set_sources(sources, &[]));
        }
        self.mru = order;
        let front = self.set_sources(sources, saved);
        // Another window may have taken the focus since: its own source, or
        // the first one in a window not seen before.
        let index = match remembered {
            Some(Some(source)) => self.index_of(&source),
            Some(None) => Some(0),
            None => None,
        };
        Some(index.map_or(front, |index| self.activate(index, false)))
    }

    /// IBus answered for every listed engine: `_updateMruSettings` saves
    /// only then, having "a full picture of all the available sources".
    pub fn complete(&self) -> bool {
        self.ibus.iter().all(|id| self.engines.contains_key(id))
    }

    /// IBus's answers, or `None` when it went away; [`Manager::update`]
    /// then follows. The order is read from the settings again, as
    /// `_ibusReadyCallback` does, if it held an IBus source.
    pub fn set_engines(&mut self, engines: Option<Engines>) {
        match engines {
            Some(engines) => self.engines.extend(engines),
            None => {
                self.engines.clear();
                // Nobody would tell when the password field is left.
                self.password = false;
                if self.backup.take().is_some() || self.sources.iter().any(Source::is_ibus) {
                    self.mru.clear();
                }
            }
        }
    }

    /// `_ibusSetContentType`: the focused field's IBus input purpose.
    /// Whether that starts or ends the password state;
    /// [`Manager::update`] then follows.
    pub fn content_type(&mut self, purpose: u32) -> bool {
        let password = purpose == PASSWORD_PURPOSE;
        if password == self.password || (password && self.sources.iter().all(Source::is_ibus)) {
            return false;
        }
        self.password = password;
        true
    }

    /// `_updateMruSettings`: the order may be saved, being that of all the
    /// sources, none left out for a password field.
    pub fn may_save(&self) -> bool {
        self.complete() && self.backup.is_none()
    }

    /// The engine IBus must use for the current source (`setEngine`): none
    /// while no IBus source is listed, except once after the last one went.
    pub fn engine_request(&mut self) -> Option<String> {
        if !self.complete() || (self.ibus.is_empty() && !self.driving) {
            return None;
        }
        self.driving = !self.ibus.is_empty();
        let current = self.current_source().filter(|s| s.is_ibus());
        Some(current.map_or_else(|| XKB_ENGINE.to_owned(), |s| s.id.clone()))
    }

    fn current_source(&self) -> Option<&Source> {
        self.sources.get(self.current?)
    }

    /// The compositor's layout for the current source.
    pub fn current_layout(&self) -> Option<usize> {
        self.current
            .map(|position| layout_index(&self.sources, &self.engines, position))
    }

    /// `currentSource.xkbId`: an IBus source's is its engine's layout, or
    /// the layout it is used with when the engine names none.
    pub fn current_xkb_id(&self) -> String {
        let id = self.current_source().and_then(|source| {
            if !source.is_ibus() {
                return Some(source.id.clone());
            }
            engine(&self.engines, source)
                .and_then(EngineDesc::xkb_id)
                .or_else(|| {
                    let position = layout_source(&self.sources, self.current_layout()?)?;
                    Some(self.sources[position].id.clone())
                })
        });
        id.unwrap_or_else(|| "us".to_owned())
    }

    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    pub fn mru(&self) -> &[Source] {
        &self.mru
    }

    fn index_of(&self, source: &Source) -> Option<usize> {
        self.sources.iter().position(|s| s == source)
    }

    /// `_inputSourcesChanged` + `_updateMruSources`: take the new list,
    /// keep the MRU order for what remains (seeded from `saved` when no
    /// order is known yet), and activate the front source.
    pub fn set_sources(&mut self, sources: Vec<Source>, saved: &[Source]) -> Activation {
        self.sources = sources;
        self.generation += 1;
        self.current = None;
        self.mru = mru_order(&self.mru, &self.sources, saved);
        let front = self.mru[0].clone();
        self.activate(self.index_of(&front).unwrap_or(0), false)
    }

    /// `activateInputSource` → `_currentInputSourceChanged`: the source
    /// becomes current and moves to the MRU front; with `per-window` the
    /// current window remembers it (`_changePerWindowSource`).
    pub fn activate(&mut self, index: usize, interactive: bool) -> Activation {
        let index = index.min(self.sources.len().saturating_sub(1));
        self.current = Some(index);
        if let Some(source) = self.sources.get(index).cloned() {
            self.mru.retain(|s| *s != source);
            self.mru.insert(0, source.clone());
            if let Some(backup) = self.backup.as_mut().filter(|_| interactive) {
                backup.retain(|s| *s != source);
                backup.insert(0, source.clone());
            }
            // The stand-in for a dropped source is not the window's own.
            if self.per_window && (interactive || self.backup.is_none()) {
                if let Some(holder) = self.holder {
                    self.held.insert(holder, (self.generation, source));
                }
            }
        }
        Activation { index, interactive }
    }

    /// The compositor already made layout `index` active (an XKB group
    /// toggle): its XKB source becomes current like one the user picked,
    /// with nothing to send. False, changing nothing, for a layout that is
    /// no source's, or the one the current IBus source already uses.
    pub fn adopt(&mut self, index: usize) -> bool {
        if self.current_source().is_some_and(Source::is_ibus)
            && self.current_layout() == Some(index)
        {
            return false;
        }
        let position = layout_source(&self.sources, index);
        if let Some(position) = position {
            self.activate(position, true);
        }
        position.is_some()
    }

    /// `_modifiersSwitcher`: the next source by position, wrapping. On the
    /// lock screen (`xkb_only`) IBus sources are skipped: an engine must
    /// not compose into the password.
    pub fn next_by_position(&mut self, xkb_only: bool) -> Option<Activation> {
        let len = self.sources.len();
        let first = self.current.map_or(0, |c| c + 1);
        let next = (first..first + len)
            .map(|position| position % len)
            .find(|position| !(xkb_only && self.sources[*position].is_ibus()))?;
        Some(self.activate(next, true))
    }

    /// `_sourcesPerWindowChanged`: off forgets every window's source.
    pub fn set_per_window(&mut self, on: bool) {
        if self.per_window && !on {
            self.held.clear();
        }
        self.per_window = on;
    }

    /// `notify::focus-window` / overview showing and hiding →
    /// `_setPerWindowInputSource`. `None` (no window took the focus, or
    /// a shell popup holds the keyboard) keeps the current window.
    pub fn focus(&mut self, holder: Option<Holder>) -> Option<Activation> {
        let holder = holder?;
        if self.holder == Some(holder) {
            return None;
        }
        self.holder = Some(holder);
        if !self.per_window || self.sources.is_empty() {
            return None;
        }
        let remembered = self
            .held
            .get(&holder)
            .filter(|(generation, _)| *generation == self.generation)
            .map(|(_, source)| source.clone());
        let source = match remembered {
            Some(source) => source,
            // `_getNewInputSource`: the same source in the new list, else
            // the first one.
            None => self
                .held
                .get(&holder)
                .and_then(|(_, old)| self.index_of(old).map(|_| old.clone()))
                .unwrap_or_else(|| self.sources[0].clone()),
        };
        let index = self.index_of(&source).unwrap_or(0);
        Some(self.activate(index, false))
    }
}

/// `SwitcherPopup.show` → `_initialSelection`: the second entry, the
/// last going backward, the only one when alone.
pub fn initial_selection(len: usize, backward: bool) -> usize {
    if backward {
        len.saturating_sub(1)
    } else if len == 1 {
        0
    } else {
        1
    }
}

/// `_onModifierChange` and `show`'s race check: the binding's modifier
/// `mask` is no longer held in `mods`, so the popup picks. A binding
/// without a modifier never releases (`NO_MODS_TIMEOUT` finishes it).
pub fn released(mask: u32, mods: u32) -> bool {
    mask != 0 && mods & mask == 0
}

/// `primaryModifier`: the highest bit of a binding's modifier mask.
pub fn primary_modifier(mask: u32) -> u32 {
    if mask == 0 {
        0
    } else {
        1 << (31 - mask.leading_zeros())
    }
}

/// The panel's keyboard indicator (keyboard.js `InputSourceIndicator`):
/// the current source's short name in a panel button and a menu listing
/// every source, "Show Keyboard Layout" and "Keyboard Settings".
struct Panel {
    button: gtk::MenuButton,
    label: gtk::Label,
    list: gtk::Box,
    rows: RefCell<Vec<gtk::CheckButton>>,
    separator: gtk::Separator,
    show_layout: gtk::Button,
    settings: gtk::Button,
    shape: RefCell<Vec<(String, String)>>,
    updating: Rc<Cell<bool>>,
    owner: std::cell::OnceCell<std::rc::Weak<InputSources>>,
}

impl Panel {
    fn new() -> Rc<Self> {
        let label = gtk::Label::new(None);
        label.add_css_class("input-source-label");
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let popover = crate::transient::MenuPopover::new_popover();
        popover.set_child(Some(&list));
        let button = crate::panel_menu_button(&label, "Keyboard", &popover);
        button.set_visible(false);
        let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
        let show_layout = menu_button("Show Keyboard Layout", show_keyboard_layout);
        let settings = menu_button("Keyboard Settings", open_keyboard_settings);
        Rc::new(Self {
            button,
            label,
            list,
            rows: RefCell::new(Vec::new()),
            separator,
            show_layout,
            settings,
            shape: RefCell::new(Vec::new()),
            updating: Rc::new(Cell::new(false)),
            owner: std::cell::OnceCell::new(),
        })
    }

    /// Follow the manager. The menu is rebuilt only when the sources
    /// change, as `_sourcesChanged` does; a current-source change only
    /// moves the dot and the panel's short name.
    fn sync(&self, model: PanelModel) {
        let shape: Vec<(String, String)> = model
            .entries
            .iter()
            .map(|entry| (entry.name.clone(), entry.short.clone()))
            .collect();
        self.updating.set(true);
        if *self.shape.borrow() != shape {
            while let Some(child) = self.list.first_child() {
                self.list.remove(&child);
            }
            let mut rows = Vec::new();
            let mut group: Option<gtk::CheckButton> = None;
            for (index, entry) in model.entries.iter().enumerate() {
                let row = gtk::CheckButton::new();
                let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                let name = gtk::Label::new(Some(&entry.name));
                name.set_xalign(0.0);
                name.set_hexpand(true);
                let short = gtk::Label::new(Some(&entry.short));
                short.add_css_class("dim-label");
                content.append(&name);
                content.append(&short);
                row.set_child(Some(&content));
                row.update_property(&[gtk::accessible::Property::Label(&entry.name)]);
                // GTK's AT-SPI bridge gives a GtkCheckButton no Action:
                // without one, assistive technology (and G-INPUT-PANEL's
                // AT-SPI press) could read the rows but not choose one.
                crate::ibus_property_menu::expose_toggle_action(&row);
                if let Some(first) = &group {
                    row.set_group(Some(first));
                } else {
                    group = Some(row.clone());
                }
                let updating = self.updating.clone();
                let owner = self.owner.clone();
                row.connect_toggled(move |row| {
                    if !updating.get() && row.is_active() {
                        if let Some(ui) = owner.get().and_then(std::rc::Weak::upgrade) {
                            ui.choose_panel_source(index);
                        }
                    }
                });
                self.list.append(&row);
                rows.push(row);
            }
            self.list.append(&self.separator);
            self.list.append(&self.show_layout);
            self.list.append(&self.settings);
            *self.rows.borrow_mut() = rows;
            *self.shape.borrow_mut() = shape;
        }
        for (row, entry) in self.rows.borrow().iter().zip(&model.entries) {
            row.set_active(entry.current);
        }
        self.label
            .set_label(model.current_short().unwrap_or_default());
        let visible = model.visible();
        if !visible {
            if let Some(popover) = self.button.popover() {
                popover.popdown();
            }
        }
        self.button.set_visible(visible);
        self.updating.set(false);
    }
}

/// A flat button in a shell menu, GNOME's `addAction` row.
fn menu_button(label: &str, activate: fn()) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class("flat");
    button.set_halign(gtk::Align::Fill);
    if let Some(child) = button.child().and_downcast::<gtk::Label>() {
        child.set_xalign(0.0);
    }
    button.connect_clicked(move |_| activate());
    button
}

/// `InputSourceIndicator._showLayout`: GNOME's keyboard layout viewer.
fn show_keyboard_layout() {
    let app = gio::AppInfo::all()
        .into_iter()
        .find(|app| app.id().as_deref() == Some("org.gnome.Tecla.desktop"));
    if let Some(app) = app {
        let context = tuna_shell_host::apps::application_launch_context();
        if let Err(error) = app.launch(&[], Some(&context)) {
            eprintln!("tuna-shell-gtk: keyboard layout: {error}");
        }
    }
    // Not installed: GNOME's launcher is a no-op too (`app?.activate()`).
}

/// The menu's "Keyboard Settings", like the on-screen keyboard's.
fn open_keyboard_settings() {
    if let Err(error) = tuna_shell_host::apps::application_command("gnome-control-center")
        .arg("keyboard")
        .spawn()
    {
        eprintln!("tuna-shell-gtk: could not open keyboard settings: {error}");
    }
}

/// The open switcher popup.
struct Popup {
    window: gtk::ApplicationWindow,
    row: gtk::Box,
    items: RefCell<Vec<(usize, gtk::Box)>>,
    selected: Cell<usize>,
    mask: Cell<gtk::gdk::ModifierType>,
    open: Cell<bool>,
    /// Pending timers; each clears its own slot when it fires, so a
    /// close never removes a source that already ran.
    delay: Rc<RefCell<Option<glib::SourceId>>>,
    no_mods: Rc<RefCell<Option<glib::SourceId>>>,
}

/// The shell's input-source manager: GNOME's policy over the compositor.
pub struct InputSources {
    manager: RefCell<Manager>,
    /// The panel's keyboard indicator.
    panel: Rc<Panel>,
    settings: Option<gio::Settings>,
    names: XkbNames,
    /// Sends one `SetInputSource` to the compositor.
    set: Rc<dyn Fn(u32)>,
    /// The shell's connection to IBus, and the engines last asked of it.
    ibus: std::cell::OnceCell<Rc<PropertyMenu>>,
    asked: RefCell<Vec<String>>,
    /// The control connection the current source was last sent on.
    connection: Cell<Option<u64>>,
    popup: Popup,
    /// Told whenever the current source changes (the on-screen keyboard's
    /// `current-source-changed`).
    changed: RefCell<Vec<Rc<dyn Fn()>>>,
}

fn schema() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    Some(gio::Settings::new(SCHEMA))
}

fn source_list(settings: &gio::Settings, key: &str) -> Vec<(String, String)> {
    settings
        .settings_schema()
        .filter(|s| s.has_key(key))
        .and_then(|_| settings.value(key).get::<Vec<(String, String)>>())
        .unwrap_or_default()
}

impl InputSources {
    /// `set(index)` sends one `SetInputSource` to the compositor.
    pub fn new(app: &gtk::Application, set: Rc<dyn Fn(u32)>) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.add_css_class("tuna-switcher");
        window.add_css_class("tuna-input-source-switcher");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some("tuna-input-source-switcher"));
        // GNOME's popup is modal: it holds the keyboard to see the
        // binding's modifier released.
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        window.set_exclusive_zone(-1);
        window.set_title(Some("Switch Input Source"));
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("switcher-list");
        list.add_css_class("input-source-switcher");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.set_halign(gtk::Align::Center);
        list.append(&row);
        window.set_child(Some(&list));
        let ui = Rc::new(Self {
            manager: RefCell::new(Manager::default()),
            panel: Panel::new(),
            settings: schema(),
            names: XkbNames::system(),
            set,
            ibus: std::cell::OnceCell::new(),
            asked: RefCell::new(Vec::new()),
            connection: Cell::new(None),
            popup: Popup {
                window,
                row,
                items: RefCell::new(Vec::new()),
                selected: Cell::new(0),
                mask: Cell::new(gtk::gdk::ModifierType::empty()),
                open: Cell::new(false),
                delay: Rc::new(RefCell::new(None)),
                no_mods: Rc::new(RefCell::new(None)),
            },
            changed: RefCell::new(Vec::new()),
        });
        let _ = ui.panel.owner.set(Rc::downgrade(&ui));
        let keys = gtk::EventControllerKey::new();
        {
            let weak = Rc::downgrade(&ui);
            keys.connect_key_pressed(move |_, key, _, _| {
                let Some(ui) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                use gtk::gdk::Key;
                match key {
                    Key::Left | Key::KP_Left => ui.popup_step(true),
                    Key::Right | Key::KP_Right => ui.popup_step(false),
                    Key::Escape | Key::Tab => ui.popup_close(None),
                    Key::space | Key::Return | Key::KP_Enter | Key::ISO_Enter => ui.popup_finish(),
                    _ => {}
                }
                glib::Propagation::Stop
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            keys.connect_modifiers(move |_, state| {
                if let Some(ui) = weak.upgrade() {
                    ui.modifiers_changed(state);
                }
                glib::Propagation::Proceed
            });
        }
        {
            // A key event carries the state from before it, so a released
            // modifier shows only in the seat's state once the compositor's
            // modifiers event lands (`_onModifierChange`).
            let weak = Rc::downgrade(&ui);
            keys.connect_key_released(move |_, _, _, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.check_seat_modifiers();
                }
            });
        }
        ui.popup.window.add_controller(keys);
        {
            // `show`'s race check: a modifier released before the popup
            // held the keyboard is never reported, so look each time it
            // takes the keyboard. Not `is-active`: GTK drops the focus-out
            // a hidden window gets, so that stays true after the first
            // show and a later quick tap would leave the popup open.
            let focus = gtk::EventControllerLegacy::new();
            let weak = Rc::downgrade(&ui);
            focus.connect_event(move |_, event| {
                let focused = event
                    .downcast_ref::<gtk::gdk::FocusEvent>()
                    .is_some_and(|focus| focus.is_in());
                if focused {
                    if let Some(ui) = weak.upgrade() {
                        ui.check_seat_modifiers();
                    }
                }
                glib::Propagation::Proceed
            });
            ui.popup.window.add_controller(focus);
        }
        ui.install_actions();
        ui
    }

    /// Take IBus's engines from, and set its global engine over, the
    /// connection `ibus` holds.
    pub fn connect_ibus(self: &Rc<Self>, ibus: &Rc<PropertyMenu>) {
        let weak = Rc::downgrade(self);
        ibus.set_engines_changed(Rc::new(move |engines| {
            let Some(ui) = weak.upgrade() else { return };
            let ready = engines.is_some();
            ui.manager.borrow_mut().set_engines(engines);
            // A daemon that came back has its own engine set, also when
            // that changes no source.
            if !ui.follow_sources() && ready {
                ui.drive_engine();
            }
        }));
        let weak = Rc::downgrade(self);
        ibus.set_content_type_changed(Rc::new(move |purpose| {
            if let Some(ui) = weak.upgrade() {
                ui.content_type(purpose);
            }
        }));
        let _ = self.ibus.set(ibus.clone());
    }

    /// The focused field's input purpose, or `None` once IBus tells no more.
    fn content_type(&self, purpose: Option<u32>) {
        // The switcher takes the focus from the field: no news about it.
        if purpose.is_some() && self.popup.open.get() {
            return;
        }
        let changed = self.manager.borrow_mut().content_type(purpose.unwrap_or(0));
        if changed {
            self.follow_sources();
        }
    }

    /// The input-sources settings changed (or were sent first), and the
    /// compositor has their keymap: follow `per-window`, and on a new
    /// `sources` list re-run GNOME's MRU update.
    pub fn sync(&self) {
        let Some(settings) = self.settings.as_ref() else {
            return;
        };
        let per_window = settings
            .settings_schema()
            .is_some_and(|s| s.has_key("per-window"))
            && settings.boolean("per-window");
        self.manager.borrow_mut().set_per_window(per_window);
        let changed = self.follow_sources();
        let ids = ibus_ids(&source_list(settings, "sources"));
        if !changed && ids.is_empty() {
            // The last IBus source went without having been usable.
            self.drive_engine();
        }
        if *self.asked.borrow() != ids {
            self.asked.replace(ids.clone());
            if let Some(ibus) = self.ibus.get() {
                ibus.find_engines(ids);
            }
        }
    }

    /// Bring the manager up to `sources` and IBus's answers; whether the
    /// usable sources changed (the front one is then activated).
    fn follow_sources(&self) -> bool {
        let Some(settings) = self.settings.as_ref() else {
            return false;
        };
        let list = source_list(settings, "sources");
        let saved: Vec<Source> = source_list(settings, "mru-sources")
            .into_iter()
            .map(|(kind, id)| Source { kind, id })
            .collect();
        let activation = self.manager.borrow_mut().update(&list, &saved);
        let Some(activation) = activation else {
            self.sync_panel();
            return false;
        };
        self.popup_close(None);
        self.apply(activation);
        true
    }

    fn drive_engine(&self) {
        let Some(ibus) = self.ibus.get() else { return };
        let engine = self.manager.borrow_mut().engine_request();
        if let Some(engine) = engine {
            ibus.set_engine(&engine);
        }
    }

    /// The focused window or the overview, after every control update.
    pub fn focus(&self, holder: Option<Holder>) {
        let activation = self.manager.borrow_mut().focus(holder);
        if let Some(activation) = activation {
            self.apply(activation);
        }
    }

    /// `switch-input-source(-backward)` fired in `mode` from the
    /// accelerator `accelerator` (`_switchInputSource`).
    pub fn binding(&self, backward: bool, mode: u32, accelerator: &str) {
        if self.popup.open.get() {
            self.popup_step(backward);
            return;
        }
        if self.manager.borrow().mru().len() < 2 {
            return;
        }
        if mode & (tuna_shell_control::MODE_POPUP | tuna_shell_control::MODE_LOCK_SCREEN) != 0 {
            let xkb_only = mode & tuna_shell_control::MODE_LOCK_SCREEN != 0;
            let activation = self.manager.borrow_mut().next_by_position(xkb_only);
            if let Some(activation) = activation {
                self.apply(activation);
            }
            return;
        }
        let mask = gtk::accelerator_parse(accelerator)
            .map(|(_, mods)| mods.bits())
            .unwrap_or(0);
        self.popup_show(backward, primary_modifier(mask));
    }

    /// The compositor reports layout `index` active without a command of
    /// ours (`InputSourceChanged`).
    pub fn adopt(&self, index: u32) {
        let adopted =
            usize::try_from(index).is_ok_and(|index| self.manager.borrow_mut().adopt(index));
        if adopted {
            self.drive_engine();
            self.save_mru();
            self.current_changed();
        }
    }

    /// Send the current source again on a new control connection: a group
    /// toggle while there was none was reported to nobody.
    pub fn sync_connection(&self, generation: Option<u64>) {
        let Some(generation) = generation else {
            return;
        };
        let before = self.connection.replace(Some(generation));
        if before.is_some_and(|before| before != generation) {
            self.send_current();
        }
    }

    fn send_current(&self) {
        let layout = self.manager.borrow().current_layout();
        if let Some(index) = layout.and_then(|index| u32::try_from(index).ok()) {
            (self.set)(index);
        }
    }

    fn apply(&self, activation: Activation) {
        self.send_current();
        self.drive_engine();
        if activation.interactive {
            self.save_mru();
        }
        self.current_changed();
    }

    /// The panel and the listeners follow the current source.
    fn current_changed(&self) {
        self.sync_panel();
        let changed: Vec<Rc<dyn Fn()>> = self.changed.borrow().clone();
        for f in changed {
            f();
        }
    }

    /// The panel's keyboard indicator, in the panel's right box.
    pub fn button(&self) -> gtk::MenuButton {
        self.panel.button.clone()
    }

    /// `is.activate(true)` from the panel's menu. PopupMenu closes on
    /// activation, as a GNOME panel menu does.
    fn choose_panel_source(&self, index: usize) {
        if index >= self.manager.borrow().sources().len() {
            return;
        }
        if let Some(popover) = self.panel.button.popover() {
            popover.popdown();
        }
        let activation = self.manager.borrow_mut().activate(index, true);
        self.apply(activation);
    }

    /// Bring the panel's keyboard indicator up to the manager: its rows
    /// follow the sources, its dot and short name the current one.
    fn sync_panel(&self) {
        let manager = self.manager.borrow();
        let model = panel_model(
            manager.sources(),
            &self.names,
            &manager.engines,
            manager.current,
        );
        drop(manager);
        self.panel.sync(model);
    }

    /// The current source's XKB id (`currentSource.xkbId`), the group the
    /// on-screen keyboard draws; `us` before any source is known.
    pub fn current_id(&self) -> String {
        self.manager.borrow().current_xkb_id()
    }

    /// Call `f` after every change of the current source.
    pub fn connect_changed(&self, f: Rc<dyn Fn()>) {
        self.changed.borrow_mut().push(f);
    }

    /// `_updateMruSettings`.
    fn save_mru(&self) {
        if !self.manager.borrow().may_save() {
            return;
        }
        let Some(settings) = self.settings.as_ref() else {
            return;
        };
        if !settings
            .settings_schema()
            .is_some_and(|s| s.has_key("mru-sources"))
        {
            return;
        }
        let list: Vec<(String, String)> = self
            .manager
            .borrow()
            .mru()
            .iter()
            .map(|s| (s.kind.clone(), s.id.clone()))
            .collect();
        if source_list(settings, "mru-sources") != list {
            let _ = settings.set_value("mru-sources", &list.to_variant());
        }
    }

    fn popup_show(&self, backward: bool, mask: u32) {
        let manager = self.manager.borrow();
        let entries = panel_model(manager.sources(), &self.names, &manager.engines, None).entries;
        while let Some(child) = self.popup.row.first_child() {
            self.popup.row.remove(&child);
        }
        let mut items = Vec::new();
        for source in manager.mru() {
            let Some(index) = manager.index_of(source) else {
                continue;
            };
            let PanelEntry { name, short, .. } = &entries[index];
            let item = gtk::Box::new(gtk::Orientation::Vertical, 6);
            item.add_css_class("item-box");
            let symbol = gtk::Label::new(Some(short));
            symbol.add_css_class("input-source-switcher-symbol");
            symbol.set_size_request(96, 96);
            let text = gtk::Label::new(Some(name));
            item.append(&symbol);
            item.append(&text);
            item.update_property(&[gtk::accessible::Property::Label(name)]);
            self.popup.row.append(&item);
            items.push((index, item));
        }
        drop(manager);
        if items.is_empty() {
            return;
        }
        let selected = initial_selection(items.len(), backward);
        *self.popup.items.borrow_mut() = items;
        self.popup.open.set(true);
        self.popup
            .mask
            .set(gtk::gdk::ModifierType::from_bits_truncate(mask));
        self.select(selected);
        // Held for the keyboard but invisible for POPUP_DELAY, so a quick
        // tap never flashes it.
        self.popup.window.set_opacity(0.0);
        self.popup.window.present();
        if let Some(old) = self.popup.delay.borrow_mut().take() {
            old.remove();
        }
        let window = self.popup.window.downgrade();
        let slot = self.popup.delay.clone();
        let id = glib::timeout_add_local_once(POPUP_DELAY, move || {
            slot.borrow_mut().take();
            if let Some(window) = window.upgrade() {
                window.set_opacity(1.0);
            }
        });
        *self.popup.delay.borrow_mut() = Some(id);
        if mask == 0 {
            self.reset_no_mods();
        }
    }

    fn reset_no_mods(&self) {
        if let Some(old) = self.popup.no_mods.borrow_mut().take() {
            old.remove();
        }
        let window = self.popup.window.downgrade();
        let slot = self.popup.no_mods.clone();
        let id = glib::timeout_add_local_once(NO_MODS_TIMEOUT, move || {
            slot.borrow_mut().take();
            // The timer holds only the window: finish through its action.
            if let Some(window) = window.upgrade() {
                let _ = WidgetExt::activate_action(&window, "input-source.finish", None);
            }
        });
        *self.popup.no_mods.borrow_mut() = Some(id);
    }

    fn select(&self, index: usize) {
        self.popup.selected.set(index);
        for (i, (_, item)) in self.popup.items.borrow().iter().enumerate() {
            if i == index {
                item.add_css_class("selected");
            } else {
                item.remove_css_class("selected");
            }
        }
    }

    fn popup_step(&self, backward: bool) {
        let len = self.popup.items.borrow().len();
        if !self.popup.open.get() || len == 0 {
            return;
        }
        let current = self.popup.selected.get();
        let next = if backward {
            (current + len - 1) % len
        } else {
            (current + 1) % len
        };
        self.select(next);
        // A key press shows the popup at once (`_showImmediately`).
        self.popup.window.set_opacity(1.0);
        if self.popup.mask.get().is_empty() {
            self.reset_no_mods();
        }
    }

    /// Read the seat keyboard's modifiers a moment later (after the
    /// compositor's `wl_keyboard.modifiers` for the latest key).
    fn check_seat_modifiers(&self) {
        let window = self.popup.window.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(30), move || {
            let Some(window) = window.upgrade() else {
                return;
            };
            let state = gtk::gdk::Display::default()
                .and_then(|d| d.default_seat())
                .and_then(|s| s.keyboard())
                .map(|k| k.modifier_state())
                .unwrap_or_else(gtk::gdk::ModifierType::empty);
            let _ = WidgetExt::activate_action(
                &window,
                "input-source.modifiers",
                Some(&state.bits().to_variant()),
            );
        });
    }

    fn modifiers_changed(&self, state: gtk::gdk::ModifierType) {
        if !self.popup.open.get() {
            return;
        }
        let mask = self.popup.mask.get();
        if mask.is_empty() {
            self.reset_no_mods();
        } else if released(mask.bits(), state.bits()) {
            self.popup_finish();
        }
    }

    /// `_finish`: activate the selected source, interactively.
    fn popup_finish(&self) {
        let chosen = self
            .popup
            .items
            .borrow()
            .get(self.popup.selected.get())
            .map(|(index, _)| *index);
        self.popup_close(chosen);
    }

    fn popup_close(&self, chosen: Option<usize>) {
        if !self.popup.open.replace(false) {
            return;
        }
        for slot in [&self.popup.delay, &self.popup.no_mods] {
            if let Some(id) = slot.borrow_mut().take() {
                id.remove();
            }
        }
        self.popup.window.set_visible(false);
        if let Some(index) = chosen {
            let activation = self.manager.borrow_mut().activate(index, true);
            self.apply(activation);
        }
    }

    /// The popup's finish as a window action, for timers that hold only
    /// the window.
    fn install_actions(self: &Rc<Self>) {
        let finish = gio::SimpleAction::new("finish", None);
        let weak = Rc::downgrade(self);
        finish.connect_activate(move |_, _| {
            if let Some(ui) = weak.upgrade() {
                ui.popup_finish();
            }
        });
        let modifiers = gio::SimpleAction::new("modifiers", Some(glib::VariantTy::UINT32));
        let weak = Rc::downgrade(self);
        modifiers.connect_activate(move |_, state| {
            let state = state.and_then(|v| v.get::<u32>()).unwrap_or(0);
            if let Some(ui) = weak.upgrade() {
                ui.modifiers_changed(gtk::gdk::ModifierType::from_bits_truncate(state));
            }
        });
        let group = gio::SimpleActionGroup::new();
        group.add_action(&finish);
        group.add_action(&modifiers);
        self.popup
            .window
            .insert_action_group("input-source", Some(&group));
    }
}

/// The on-screen keyboard's `LanguageSelectionPopup`.
impl tuna_osk::view::Languages for InputSources {
    /// Every source with its display name, and the current one's position.
    fn menu(&self) -> (Vec<String>, Option<usize>) {
        let manager = self.manager.borrow();
        let names = manager
            .sources()
            .iter()
            .map(|source| source_names(source, &self.names, &manager.engines).0)
            .collect();
        (names, manager.current)
    }

    /// `activateInputSource(is, true)`: the user picked source `index`.
    fn choose(&self, index: usize) {
        if index >= self.manager.borrow().sources().len() {
            return;
        }
        let activation = self.manager.borrow_mut().activate(index, true);
        self.apply(activation);
    }

    fn settings(&self) -> Option<Rc<dyn Fn()>> {
        Some(Rc::new(|| {
            if let Err(e) = tuna_shell_host::apps::application_command("gnome-control-center")
                .arg("keyboard")
                .spawn()
            {
                eprintln!("tuna-shell-gtk: could not open keyboard settings: {e}");
            }
        }))
    }
}

/// The switching popup over two layouts, for the accessible bounds test.
#[cfg(test)]
pub(crate) fn bounds_preview(app: &gtk::Application) -> Rc<InputSources> {
    let ui = InputSources::new(app, Rc::new(|_| {}));
    let sources = ["us", "de"]
        .map(|id| Source {
            kind: "xkb".to_owned(),
            id: id.to_owned(),
        })
        .to_vec();
    ui.manager.borrow_mut().set_sources(sources, &[]);
    ui.popup_show(false, 0);
    ui
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xkb(ids: &[&str]) -> Vec<Source> {
        ids.iter().map(|id| Source::xkb(id)).collect()
    }

    fn ibus(id: &str) -> Source {
        Source {
            kind: "ibus".into(),
            id: id.into(),
        }
    }

    /// IBus's answers: engines by id, each with its `layout` or
    /// `layout+variant`.
    fn engines(known: &[(&str, &str)]) -> Engines {
        known
            .iter()
            .map(|(id, xkb)| {
                let (layout, variant) = xkb.split_once('+').unwrap_or((xkb, ""));
                let engine = EngineDesc {
                    name: (*id).into(),
                    longname: format!("Engine {id}"),
                    language: "zh_CN".into(),
                    layout: layout.into(),
                    layout_variant: variant.into(),
                    symbol: String::new(),
                };
                ((*id).to_owned(), Some(engine))
            })
            .collect()
    }

    fn setting(sources: &[Source]) -> Vec<(String, String)> {
        sources
            .iter()
            .map(|s| (s.kind.clone(), s.id.clone()))
            .collect()
    }

    #[test]
    fn source_positions_map_to_xkb_layouts_and_back() {
        let known = engines(&[("a", "de+nodeadkeys"), ("b", "jp"), ("c", "default")]);
        let layouts = |sources: &[Source]| -> Vec<usize> {
            (0..sources.len())
                .map(|position| layout_index(sources, &known, position))
                .collect()
        };
        let (us, de) = (Source::xkb("us"), Source::xkb("de+nodeadkeys"));
        // First, in the middle (after its layout and before it), alone.
        let first = [ibus("a"), us.clone(), de.clone()];
        assert_eq!(layouts(&first), [1, 0, 1]);
        assert_eq!(layout_source(&first, 0), Some(1));
        assert_eq!(layout_source(&first, 1), Some(2));
        assert_eq!(layout_source(&first, 2), None);
        let middle = [us.clone(), ibus("a"), ibus("b"), ibus("c"), de.clone()];
        // `jp` is no XKB source and `default` names no layout: layout 0.
        assert_eq!(layouts(&middle), [0, 1, 0, 0, 1]);
        assert_eq!(layout_source(&middle, 1), Some(4));
        assert_eq!(layouts(&[ibus("a")]), [0]);
        assert_eq!(layout_source(&[ibus("a")], 0), None);
    }

    #[test]
    fn an_ibus_source_joins_switching_and_sets_the_engine() {
        let list = setting(&[ibus("x"), Source::xkb("us"), Source::xkb("de")]);
        let mut m = Manager::default();
        m.set_engines(Some(engines(&[("x", "de")])));
        assert!(m.update(&list, &[]).is_some());
        assert_eq!(m.engine_request().as_deref(), Some("x"));
        assert_eq!(m.current_layout(), Some(1));
        assert_eq!(m.current_xkb_id(), "de", "never the engine's name");
        // The layout it already uses is no toggle; the other one is.
        assert!(!m.adopt(1));
        assert!(m.adopt(0));
        assert_eq!(m.current, Some(1));
        assert_eq!(m.engine_request().as_deref(), Some(XKB_ENGINE));
        assert_eq!(m.mru()[..2], [Source::xkb("us"), ibus("x")]);
        // Position switching: under a popup every source, on the lock
        // screen the XKB ones.
        assert_eq!(m.next_by_position(false).map(|a| a.index), Some(2));
        assert_eq!(m.next_by_position(true).map(|a| a.index), Some(1));
        m.activate(2, true);
        assert_eq!(m.next_by_position(false).map(|a| a.index), Some(0));
        assert_eq!(m.next_by_position(true).map(|a| a.index), Some(1));
        // Alone: no XKB source to adopt or to unlock with.
        assert!(m.update(&setting(&[ibus("x")]), &[]).is_some());
        assert!(!m.adopt(0));
        assert_eq!(m.next_by_position(true), None);
        assert_eq!(m.current_layout(), Some(0));
    }

    #[test]
    fn an_engine_without_a_layout_shows_the_layout_it_types_with() {
        let mut m = Manager::default();
        m.set_engines(Some(engines(&[("dictation", "default")])));
        m.update(&setting(&[ibus("dictation"), Source::xkb("fr")]), &[]);
        assert_eq!(m.current_xkb_id(), "fr");
        m.update(&setting(&[ibus("dictation")]), &[]);
        assert_eq!(m.current_xkb_id(), "us");
    }

    #[test]
    fn a_saved_ibus_entry_survives_until_ibus_answers() {
        let all = [Source::xkb("us"), Source::xkb("de"), ibus("x")];
        let list = setting(&all);
        let saved = [ibus("x"), Source::xkb("de"), Source::xkb("us")];
        let mut m = Manager::default();
        // Login, IBus not up: the XKB sources work, nothing may be saved
        // and IBus is not told anything.
        assert!(m.update(&list, &saved).is_some());
        assert_eq!(m.mru(), xkb(&["de", "us"]).as_slice());
        assert!(!m.complete());
        assert_eq!(m.engine_request(), None);
        // IBus answers: the saved order in full, its front active.
        m.set_engines(Some(engines(&[("x", "us")])));
        assert_eq!(m.update(&list, &saved).map(|a| a.index), Some(2));
        assert_eq!(m.mru(), saved.as_slice());
        assert!(m.complete());
        assert_eq!(m.engine_request().as_deref(), Some("x"));
        // It goes away and comes back.
        m.set_engines(None);
        assert_eq!(m.update(&list, &saved).map(|a| a.index), Some(1));
        assert_eq!(m.sources(), xkb(&["us", "de"]).as_slice());
        assert!(!m.complete());
        m.set_engines(Some(engines(&[("x", "us")])));
        assert_eq!(m.update(&list, &saved).map(|a| a.index), Some(2));
        assert_eq!(m.mru(), saved.as_slice());
        // One added later joins the order in use, not the saved one.
        m.activate(0, true);
        let more = setting(&[all[0].clone(), all[1].clone(), all[2].clone(), ibus("y")]);
        assert_eq!(m.update(&more, &saved), None);
        assert!(!m.complete());
        m.set_engines(Some(engines(&[("y", "us")])));
        assert_eq!(m.update(&more, &saved).map(|a| a.index), Some(0));
        assert_eq!(m.mru()[0], Source::xkb("us"));
        assert_eq!(m.mru()[3], ibus("y"));
    }

    #[test]
    fn an_engine_ibus_does_not_know_is_left_out() {
        let list = setting(&[Source::xkb("us"), ibus("gone"), Source::xkb("de")]);
        let mut m = Manager::default();
        m.update(&list, &[]);
        m.activate(1, true);
        m.set_engines(Some(Engines::from([("gone".to_owned(), None)])));
        // Answered, so saving may start; nothing else changes.
        assert_eq!(m.update(&list, &[]), None);
        assert!(m.complete());
        assert_eq!(m.sources(), xkb(&["us", "de"]).as_slice());
        assert_eq!(m.mru(), xkb(&["de", "us"]).as_slice());
    }

    #[test]
    fn xkb_only_sources_leave_the_ibus_engine_alone() {
        let list = setting(&xkb(&["us", "de"]));
        let mut m = Manager::default();
        m.update(&list, &[]);
        assert!(m.complete());
        assert_eq!(m.engine_request(), None);
        m.activate(1, true);
        assert_eq!(m.engine_request(), None);
        // IBus coming or going keeps the order and asks nothing.
        for engines in [Some(Engines::new()), None] {
            m.set_engines(engines);
            assert_eq!(m.update(&list, &[]), None);
            assert_eq!(m.engine_request(), None);
        }
        assert_eq!(m.mru(), xkb(&["de", "us"]).as_slice());
        // The last IBus source removed: the pass-through engine, once.
        m.set_engines(Some(engines(&[("x", "us")])));
        m.update(&setting(&[Source::xkb("us"), ibus("x")]), &[]);
        assert_eq!(m.engine_request().as_deref(), Some(XKB_ENGINE));
        m.update(&list, &[]);
        assert_eq!(m.engine_request().as_deref(), Some(XKB_ENGINE));
        assert_eq!(m.engine_request(), None);
    }

    #[test]
    fn per_window_restores_an_ibus_source() {
        let mut m = Manager::default();
        m.set_per_window(true);
        m.set_engines(Some(engines(&[("x", "us")])));
        m.update(&setting(&[Source::xkb("us"), ibus("x")]), &[]);
        m.focus(Some(Holder::Window(1)));
        m.activate(1, true);
        assert_eq!(m.focus(Some(Holder::Window(2))).map(|a| a.index), Some(0));
        assert_eq!(m.engine_request().as_deref(), Some(XKB_ENGINE));
        assert_eq!(m.focus(Some(Holder::Window(1))).map(|a| a.index), Some(1));
        assert_eq!(m.engine_request().as_deref(), Some("x"));
    }

    #[test]
    fn an_ibus_source_shows_its_engines_names() {
        let sources = [Source::xkb("us"), ibus("x"), ibus("y")];
        let known = engines(&[("x", "us"), ("y", "us")]);
        let model = panel_model(&sources, &XkbNames::default(), &known, Some(1));
        assert_eq!(model.entries[0].name, "us");
        assert_eq!(model.entries[1].name, "Engine x");
        assert_eq!(model.current_short(), Some("zh\u{2081}"));
        assert_eq!(model.entries[2].short, "zh\u{2082}");
    }

    /// A manager with `sources`, IBus knowing `x` (us) and `y` (de), and
    /// `order` as the saved MRU order.
    fn with_ibus(sources: &[Source], order: &[Source]) -> Manager {
        let mut m = Manager::default();
        m.set_engines(Some(engines(&[("x", "us"), ("y", "de")])));
        m.update(&setting(sources), order);
        m
    }

    /// The focused field's content type, as `InputSources::content_type`
    /// applies it: the source activated, if the usable sources changed.
    fn purpose(m: &mut Manager, purpose: u32, sources: &[Source]) -> Option<Source> {
        if !m.content_type(purpose) {
            return None;
        }
        m.update(&setting(sources), &[])
            .map(|a| m.sources()[a.index].clone())
    }

    #[test]
    fn a_password_field_drops_the_ibus_sources_and_restores_their_order() {
        let all = [Source::xkb("us"), ibus("x"), Source::xkb("de"), ibus("y")];
        let order = [ibus("x"), Source::xkb("de"), ibus("y"), Source::xkb("us")];
        let mut m = with_ibus(&all, &order);
        assert_eq!(m.engine_request().as_deref(), Some("x"));
        assert_eq!(
            purpose(&mut m, PASSWORD_PURPOSE, &all),
            Some(Source::xkb("de"))
        );
        // The panel and the switcher list `sources` and `mru`.
        assert_eq!(m.sources(), xkb(&["us", "de"]).as_slice());
        assert_eq!(m.mru(), xkb(&["de", "us"]).as_slice());
        assert_eq!(m.engine_request().as_deref(), Some(XKB_ENGINE));
        assert_eq!(m.current_layout(), Some(1));
        assert!(!m.may_save(), "the order without IBus is temporary");
        assert_eq!(purpose(&mut m, 0, &all), Some(ibus("x")));
        assert_eq!(m.sources(), all);
        assert_eq!(m.mru(), order);
        assert_eq!(m.engine_request().as_deref(), Some("x"));
        assert!(m.may_save());
        // A PIN is no password, to GNOME either.
        assert_eq!(purpose(&mut m, 9, &all), None);
        assert_eq!(m.sources(), all);
    }

    #[test]
    fn a_source_picked_in_a_password_field_stays_the_most_recent() {
        let all = [Source::xkb("us"), Source::xkb("de"), ibus("x")];
        let order = [ibus("x"), Source::xkb("us"), Source::xkb("de")];
        let mut m = with_ibus(&all, &order);
        purpose(&mut m, PASSWORD_PURPOSE, &all);
        m.activate(1, true);
        assert_eq!(purpose(&mut m, 0, &all), Some(Source::xkb("de")));
        assert_eq!(m.mru(), [all[1].clone(), all[2].clone(), all[0].clone()]);
    }

    #[test]
    fn a_password_field_changes_nothing_without_both_kinds_of_source() {
        // Only IBus sources: there is no keyboard layout to type with.
        let only = [ibus("x"), ibus("y")];
        let mut m = with_ibus(&only, &[]);
        assert_eq!(purpose(&mut m, PASSWORD_PURPOSE, &only), None);
        assert_eq!(m.sources(), only);
        assert_eq!(m.engine_request().as_deref(), Some("x"));
        assert!(m.may_save());
        // Only XKB sources: nothing to leave out, and picks are saved.
        let only = xkb(&["us", "de"]);
        let mut m = with_ibus(&only, &[]);
        assert_eq!(purpose(&mut m, PASSWORD_PURPOSE, &only), None);
        m.activate(1, true);
        assert!(m.may_save());
        assert_eq!(m.engine_request(), None);
        assert_eq!(purpose(&mut m, 0, &only), None);
        assert_eq!(m.mru(), xkb(&["de", "us"]).as_slice());
    }

    #[test]
    fn a_repeated_content_type_does_nothing() {
        let all = [ibus("x"), Source::xkb("us")];
        let mut m = with_ibus(&all, &[]);
        assert!(!m.content_type(0));
        assert!(m.content_type(PASSWORD_PURPOSE));
        assert!(m.update(&setting(&all), &[]).is_some());
        assert!(!m.content_type(PASSWORD_PURPOSE));
        assert_eq!(m.update(&setting(&all), &[]), None);
        assert!(m.content_type(0));
        assert!(m.update(&setting(&all), &[]).is_some());
        assert!(!m.content_type(0));
        assert!(!m.content_type(5));
        assert_eq!(m.update(&setting(&all), &[]), None);
    }

    #[test]
    fn ibus_going_away_ends_the_password_state() {
        let all = [Source::xkb("us"), Source::xkb("de"), ibus("x")];
        let list = setting(&all);
        let order = [ibus("x"), Source::xkb("de"), Source::xkb("us")];
        let mut m = with_ibus(&all, &order);
        purpose(&mut m, PASSWORD_PURPOSE, &all);
        m.set_engines(None);
        assert_eq!(m.update(&list, &order).map(|a| a.index), Some(1));
        assert_eq!(m.mru(), xkb(&["de", "us"]).as_slice());
        assert!(!m.may_save());
        // Back: its sources too, in the saved order.
        m.set_engines(Some(engines(&[("x", "us")])));
        assert_eq!(m.update(&list, &order).map(|a| a.index), Some(2));
        assert_eq!(m.mru(), order);
        // The field still focused says so again.
        assert_eq!(
            purpose(&mut m, PASSWORD_PURPOSE, &all),
            Some(Source::xkb("de"))
        );
    }

    #[test]
    fn a_sources_change_in_a_password_field_applies_on_restore() {
        let all = [Source::xkb("us"), ibus("x"), Source::xkb("de")];
        let order = [ibus("x"), Source::xkb("de"), Source::xkb("us")];
        let mut m = with_ibus(&all, &order);
        purpose(&mut m, PASSWORD_PURPOSE, &all);
        // One IBus source more, and IBus's answer: nothing to see yet.
        let more = [&all[..], &[ibus("y")]].concat();
        assert_eq!(m.update(&setting(&more), &[]), None);
        m.set_engines(Some(engines(&[("y", "de")])));
        assert_eq!(m.update(&setting(&more), &[]), None);
        assert_eq!(m.sources(), xkb(&["us", "de"]).as_slice());
        // One XKB source less.
        let fewer = [Source::xkb("us"), ibus("x"), ibus("y")];
        assert!(m.update(&setting(&fewer), &[]).is_some());
        assert_eq!(m.sources(), xkb(&["us"]).as_slice());
        assert_eq!(purpose(&mut m, 0, &fewer), Some(ibus("x")));
        assert_eq!(m.sources(), fewer);
        assert_eq!(m.mru(), [ibus("x"), Source::xkb("us"), ibus("y")]);
        // The current IBus source removed: the next one in the order.
        purpose(&mut m, PASSWORD_PURPOSE, &fewer);
        let rest = [Source::xkb("us"), ibus("y")];
        assert_eq!(m.update(&setting(&rest), &[]), None);
        assert_eq!(purpose(&mut m, 0, &rest), Some(Source::xkb("us")));
        // Every XKB source removed: `us` until the field is left.
        purpose(&mut m, PASSWORD_PURPOSE, &rest);
        m.update(&setting(&rest[1..]), &[]);
        assert_eq!(m.sources(), xkb(&["us"]).as_slice());
        assert_eq!(m.engine_request().as_deref(), Some(XKB_ENGINE));
        assert_eq!(purpose(&mut m, 0, &rest[1..]), Some(ibus("y")));
    }

    #[test]
    fn a_password_field_leaves_each_windows_source_alone() {
        let all = [Source::xkb("us"), Source::xkb("de"), ibus("x")];
        let (a, b) = (Some(Holder::Window(1)), Some(Holder::Window(2)));
        let mut m = with_ibus(&all, &[]);
        m.set_per_window(true);
        m.focus(b);
        m.activate(1, true);
        m.focus(a);
        m.activate(2, true);
        // In the same window.
        purpose(&mut m, PASSWORD_PURPOSE, &all);
        assert_eq!(purpose(&mut m, 0, &all), Some(ibus("x")));
        // Another window takes the focus before the content type follows:
        // it gets its own source, not the first one's.
        purpose(&mut m, PASSWORD_PURPOSE, &all);
        assert_eq!(m.focus(b).map(|a| a.index), Some(1));
        assert_eq!(purpose(&mut m, 0, &all), Some(Source::xkb("de")));
        assert_eq!(m.focus(a).map(|a| a.index), Some(2));
        // A window first seen in the password state starts on the first.
        purpose(&mut m, PASSWORD_PURPOSE, &all);
        m.focus(Some(Holder::Window(3)));
        assert_eq!(purpose(&mut m, 0, &all), Some(Source::xkb("us")));
        assert_eq!(m.focus(a).map(|a| a.index), Some(2));
        // Turned on with the window already focused.
        m.set_per_window(false);
        m.set_per_window(true);
        purpose(&mut m, PASSWORD_PURPOSE, &all);
        assert_eq!(purpose(&mut m, 0, &all), Some(ibus("x")));
    }

    #[test]
    fn usable_sources_are_the_keymaps_xkb_layouts() {
        let list = vec![
            ("ibus".to_owned(), "anthy".to_owned()),
            ("xkb".to_owned(), "de+nodeadkeys".to_owned()),
        ];
        let none = Engines::new();
        // IBus has not answered yet, or does not know the engine.
        assert_eq!(usable_sources(&list, &none), xkb(&["de+nodeadkeys"]));
        let unknown = Engines::from([("anthy".to_owned(), None)]);
        assert_eq!(usable_sources(&list, &unknown), xkb(&["de+nodeadkeys"]));
        assert_eq!(
            usable_sources(&list, &engines(&[("anthy", "jp")])),
            [ibus("anthy"), Source::xkb("de+nodeadkeys")]
        );
        // `us` stands in only when nothing is usable.
        assert_eq!(usable_sources(&[], &none), xkb(&["us"]));
        assert_eq!(usable_sources(&list[..1], &unknown), xkb(&["us"]));
        assert_eq!(
            usable_sources(&list[..1], &engines(&[("anthy", "jp")])),
            [ibus("anthy")]
        );
    }

    #[test]
    fn mru_seeds_from_settings_then_follows_activations_like_gnome() {
        let mut m = Manager::default();
        // First start: mru-sources orders the list; the front activates.
        let a = m.set_sources(xkb(&["us", "de", "fr"]), &xkb(&["fr", "us"]));
        assert_eq!(m.mru(), xkb(&["fr", "us", "de"]).as_slice());
        assert_eq!(
            a,
            Activation {
                index: 2,
                interactive: false
            }
        );
        // An interactive pick moves to the front.
        assert_eq!(
            m.activate(1, true),
            Activation {
                index: 1,
                interactive: true
            }
        );
        assert_eq!(m.mru(), xkb(&["de", "fr", "us"]).as_slice());
        // A sources change keeps the known order; new ones follow.
        let a = m.set_sources(xkb(&["us", "fr", "it"]), &[]);
        assert_eq!(m.mru(), xkb(&["fr", "us", "it"]).as_slice());
        assert_eq!(m.sources()[a.index], Source::xkb("fr"));
        // Unknown saved entries are dropped; one known entry keeps
        // settings order (GNOME reorders only for two or more).
        let mut fresh = Manager::default();
        fresh.set_sources(xkb(&["us", "de"]), &xkb(&["xx", "de"]));
        assert_eq!(fresh.mru(), xkb(&["us", "de"]).as_slice());
    }

    #[test]
    fn the_switcher_selects_the_second_most_recent_and_wraps() {
        assert_eq!(initial_selection(3, false), 1);
        assert_eq!(initial_selection(3, true), 2);
        assert_eq!(initial_selection(1, false), 0);
        // Popup mode steps by position, wrapping.
        let mut m = Manager::default();
        m.set_sources(xkb(&["us", "de", "fr"]), &[]);
        assert_eq!(m.next_by_position(false).map(|a| a.index), Some(1));
        assert_eq!(m.next_by_position(false).map(|a| a.index), Some(2));
        assert_eq!(m.next_by_position(false).map(|a| a.index), Some(0));
        assert_eq!(primary_modifier(0), 0);
        assert_eq!(primary_modifier(0b1001), 0b1000);
    }

    #[test]
    fn the_release_check_picks_once_the_bindings_modifier_is_up() {
        const SUPER: u32 = 1 << 26;
        const NUM_LOCK: u32 = 1 << 4;
        let mask = primary_modifier(SUPER);
        // A quick tap whose popup takes the keyboard after Super is up
        // (run 40842699440): the grab's check picks at once.
        assert!(released(mask, 0));
        // Held: the grab still sees Super; its release then picks, and a
        // lock modifier does not count as holding it.
        assert!(!released(mask, SUPER));
        assert!(!released(mask, SUPER | NUM_LOCK));
        assert!(released(mask, NUM_LOCK));
        // A binding without a modifier waits for NO_MODS_TIMEOUT.
        assert!(!released(primary_modifier(0), 0));
    }

    #[test]
    fn per_window_restores_each_windows_source_and_starts_new_ones_first() {
        let mut m = Manager::default();
        m.set_sources(xkb(&["us", "de"]), &[]);
        // Off: focus changes nothing.
        assert_eq!(m.focus(Some(Holder::Window(1))), None);
        m.set_per_window(true);
        // Window A: first seen → first source; the user picks German.
        assert_eq!(m.focus(Some(Holder::Window(2))).map(|a| a.index), Some(0));
        m.activate(1, true);
        // Window B: first seen → first source again.
        assert_eq!(m.focus(Some(Holder::Window(3))).map(|a| a.index), Some(0));
        // A popup holding the keyboard (no window) keeps B current.
        assert_eq!(m.focus(None), None);
        // Back to A: German returns; to B: US.
        assert_eq!(m.focus(Some(Holder::Window(2))).map(|a| a.index), Some(1));
        assert_eq!(m.focus(Some(Holder::Window(3))).map(|a| a.index), Some(0));
        // The overview is one more window.
        assert_eq!(m.focus(Some(Holder::Overview)).map(|a| a.index), Some(0));
        m.activate(1, true);
        assert_eq!(m.focus(Some(Holder::Window(3))).map(|a| a.index), Some(0));
        assert_eq!(m.focus(Some(Holder::Overview)).map(|a| a.index), Some(1));
        // A sources change maps remembered sources into the new list.
        m.set_sources(xkb(&["de", "fr"]), &[]);
        assert_eq!(
            m.focus(Some(Holder::Window(2)))
                .map(|a| m.sources()[a.index].clone()),
            Some(Source::xkb("de"))
        );
        // Off forgets every window.
        m.set_per_window(false);
        m.set_per_window(true);
        assert_eq!(m.focus(Some(Holder::Window(3))).map(|a| a.index), Some(0));
        assert_eq!(m.focus(Some(Holder::Window(2))).map(|a| a.index), Some(0));
    }

    /// The GTK side of the panel indicator under a real display:
    /// one source hides it, two show it with the current short name,
    /// and the menu lists both sources and the actions.
    #[test]
    fn the_panel_widget_follows_the_sources() {
        if std::env::var_os("TUNA_INPUT_PANEL_TEST_DISPLAY").is_none() {
            return;
        }
        gtk::init().expect("GTK display");
        let app = gtk::Application::builder()
            .application_id("org.tuna.InputPanelTest")
            .build();
        let sent = Rc::new(RefCell::new(Vec::new()));
        let ui = InputSources::new(&app, {
            let sent = sent.clone();
            Rc::new(move |index| sent.borrow_mut().push(index))
        });
        let settings = gio::Settings::new(SCHEMA);
        settings
            .set_value("sources", &vec![("xkb", "us")].to_variant())
            .unwrap();
        ui.sync();
        assert!(!ui.button().is_visible(), "one source hides the panel");
        settings
            .set_value("sources", &vec![("xkb", "us"), ("xkb", "de")].to_variant())
            .unwrap();
        // A fresh record sends its source though it never left the first.
        assert_eq!(sent.take(), [0]);
        ui.sync();
        assert_eq!(sent.take(), [0]);
        assert!(ui.button().is_visible(), "two sources show the panel");
        let names = XkbNames::system();
        let (us_name, us_short) = names.lookup("us");
        let (de_name, de_short) = names.lookup("de");
        assert_eq!(ui.panel.label.label(), us_short.as_str());
        let rows = ui.panel.rows.borrow();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].is_active());
        assert!(!rows[1].is_active());
        assert_eq!(
            ui.panel
                .button
                .popover()
                .and_then(|p| p.child())
                .and_then(|c| c.downcast::<gtk::Box>().ok())
                .map(|b| {
                    let mut names = Vec::new();
                    let mut child = b.first_child();
                    while let Some(c) = child {
                        child = c.next_sibling();
                        if let Some(row) = c.downcast_ref::<gtk::CheckButton>() {
                            if let Some(content) = row.child().and_downcast::<gtk::Box>() {
                                if let Some(name) =
                                    content.first_child().and_downcast::<gtk::Label>()
                                {
                                    names.push(name.label().to_string());
                                }
                            }
                        }
                    }
                    names
                }),
            Some(vec![us_name.clone(), de_name.clone()])
        );
        // Chosen as assistive technology chooses it: through the row's
        // exported action, a GtkCheckButton having none of its own.
        let german = rows[1].clone();
        drop(rows);
        assert!(
            german.activate_action("property.toggle", None).is_ok(),
            "the German row exports no toggle action"
        );
        assert_eq!(ui.panel.label.label(), de_short.as_str());
        assert_eq!(sent.take(), [1]);
        {
            let rows = ui.panel.rows.borrow();
            assert!(rows[1].is_active());
            assert!(!rows[0].is_active());
        }
        // A group toggle the compositor reports: the panel, the saved order
        // and the listeners follow, and nothing is sent back.
        let heard = Rc::new(Cell::new(0));
        ui.connect_changed({
            let heard = heard.clone();
            Rc::new(move || heard.set(heard.get() + 1))
        });
        ui.adopt(0);
        assert_eq!(ui.panel.label.label(), us_short.as_str());
        assert!(ui.panel.rows.borrow()[0].is_active());
        assert_eq!(
            source_list(&settings, "mru-sources"),
            [("xkb".into(), "us".into()), ("xkb".into(), "de".into())]
        );
        assert_eq!(heard.get(), 1);
        ui.adopt(2);
        assert_eq!(ui.current_id(), "us", "the keymap has no third layout");
        assert_eq!(heard.get(), 1);
        assert!(sent.borrow().is_empty());
        // Only a new control connection sends the source again.
        for generation in [None, Some(1), Some(1), None, Some(2)] {
            ui.sync_connection(generation);
        }
        assert_eq!(sent.take(), [0]);
    }

    #[test]
    fn the_panel_lists_sources_and_hides_with_only_one() {
        let mut names = XkbNames::default();
        names.add_rules(
            r#"<?xml version="1.0" encoding="UTF-8"?>
            <!DOCTYPE xkbConfigRegistry SYSTEM "xkb.dtd">
            <xkbConfigRegistry><layoutList>
              <layout><configItem><name>us</name>
                <shortDescription>en</shortDescription>
                <description>English (US)</description></configItem></layout>
              <layout><configItem><name>de</name>
                <shortDescription>de</shortDescription>
                <description>German</description></configItem>
                <variantList><variant><configItem><name>nodeadkeys</name>
                  <shortDescription>de</shortDescription>
                  <description>German (no dead keys)</description>
                </configItem></variant></variantList>
              </layout>
            </layoutList></xkbConfigRegistry>"#,
        );
        let sources = xkb(&["us", "de", "de+nodeadkeys"]);
        let model = panel_model(&sources, &names, &Engines::new(), Some(1));
        assert!(model.visible());
        assert_eq!(model.entries[0].name, "English (US)");
        assert_eq!(model.entries[0].short, "en");
        assert!(!model.entries[0].current);
        assert_eq!(model.entries[1].name, "German");
        assert!(model.entries[1].current);
        // GNOME's `unique_short_names`: the two German sources share
        // "de" and are subscripted per source, so each stays distinct.
        assert_eq!(model.entries[1].short, "de\u{2081}");
        assert_eq!(model.entries[2].short, "de\u{2082}");
        assert_eq!(model.entries[2].name, "German (no dead keys)");
        assert_eq!(model.current_short(), Some("de\u{2081}"));
        let one = panel_model(&xkb(&["us"]), &names, &Engines::new(), Some(0));
        assert!(!one.visible());
        assert_eq!(one.current_short(), Some("en"));
        let none = panel_model(&[], &names, &Engines::new(), None);
        assert!(!none.visible());
        assert_eq!(none.current_short(), None);
    }

    #[test]
    fn a_group_toggle_is_adopted_like_a_pick() {
        let mut m = Manager::default();
        m.set_sources(xkb(&["us", "de", "fr"]), &[]);
        m.set_per_window(true);
        m.focus(Some(Holder::Window(1)));
        assert!(m.adopt(1));
        assert_eq!(m.current, Some(1));
        assert_eq!(m.mru(), xkb(&["de", "us", "fr"]).as_slice());
        // Out of range: ignored.
        assert!(!m.adopt(3));
        assert_eq!(m.current, Some(1));
        assert_eq!(m.mru(), xkb(&["de", "us", "fr"]).as_slice());
        // The window it happened in remembers it.
        assert_eq!(m.focus(Some(Holder::Window(2))).map(|a| a.index), Some(0));
        assert_eq!(m.focus(Some(Holder::Window(1))).map(|a| a.index), Some(1));
    }

    /// A restarted shell knows nothing of the layout the compositor is on:
    /// its first activation names its own source by index.
    #[test]
    fn a_fresh_record_activates_its_own_source_by_index() {
        for saved in [&["us", "de"][..], &["de", "us"], &["fr", "us"]] {
            let mut m = Manager::default();
            let first = m.set_sources(xkb(&["us", "de", "fr"]), &xkb(saved));
            assert_eq!(m.sources()[first.index], Source::xkb(saved[0]));
            assert_eq!(m.current, Some(first.index));
        }
    }
}
