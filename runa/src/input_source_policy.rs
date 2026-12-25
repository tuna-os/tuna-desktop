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
//! (the shell asks it over its panel connection); engines it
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
//! Not carried over: gnome-shell drops the IBus sources while a password
//! field has the focus (`_ibusSetContentType`); and it names an XKB
//! source's own IBus engine (`xkb:de::ger`), where the compositor's keymap
//! already holds the layout.
//!
//! No toolkit is used here: the GTK shell's `input_sources` and Runa both
//! include this file.

use std::collections::HashMap;
use std::time::Duration;

use gio::prelude::*;
use tuna_ibus::engines::EngineDesc;
use tuna_osk::xkb::{XkbNames, unique_short_names};

/// GNOME's input-sources schema.
pub const SCHEMA: &str = "org.gnome.desktop.input-sources";
/// The IBus engine that passes keys through (`FALLBACK_ENGINE_ID`).
pub const XKB_ENGINE: &str = "xkb:us::eng";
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

    pub fn is_ibus(&self) -> bool {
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
pub fn source_names(source: &Source, names: &XkbNames, engines: &Engines) -> (String, String) {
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

/// The IBus engines `sources` names.
pub fn ibus_ids(list: &[(String, String)]) -> Vec<String> {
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
}

impl Manager {
    /// `sources` as the settings hold it, or IBus's answers, changed:
    /// `None` when the usable sources stay the same.
    pub fn update(&mut self, list: &[(String, String)], saved: &[Source]) -> Option<Activation> {
        self.ibus = ibus_ids(list);
        self.engines.retain(|id, _| self.ibus.contains(id));
        let complete = self.complete();
        let sources = usable_sources(list, &self.engines);
        if sources == self.sources {
            self.reseed &= !complete;
            return None;
        }
        if self.reseed && complete {
            self.mru.clear();
        }
        if self.mru.is_empty() {
            self.reseed = !complete;
        }
        Some(self.set_sources(sources, saved))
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
                if self.sources.iter().any(Source::is_ibus) {
                    self.mru.clear();
                }
            }
        }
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

    /// The engine of the source in use, when it isn't a plain layout.
    pub fn current_engine(&self) -> Option<&str> {
        let current = self.current_source().filter(|s| s.is_ibus());
        current.map(|s| s.id.as_str())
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

    /// The current source's position.
    pub fn current(&self) -> Option<usize> {
        self.current
    }

    pub fn engines(&self) -> &Engines {
        &self.engines
    }

    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    pub fn mru(&self) -> &[Source] {
        &self.mru
    }

    pub fn index_of(&self, source: &Source) -> Option<usize> {
        self.sources.iter().position(|s| s == source)
    }

    /// `_inputSourcesChanged` + `_updateMruSources`: take the new list,
    /// keep the MRU order for what remains (seeded from `saved` when no
    /// order is known yet), and activate the front source.
    pub fn set_sources(&mut self, sources: Vec<Source>, saved: &[Source]) -> Activation {
        self.sources = sources;
        self.generation += 1;
        self.current = None;
        if self.mru.is_empty() {
            self.mru = saved
                .iter()
                .filter(|s| self.sources.contains(s))
                .cloned()
                .collect();
        }
        let mut rest = self.sources.clone();
        let mut ordered = Vec::new();
        if self.mru.len() > 1 {
            for source in &self.mru {
                if let Some(i) = rest.iter().position(|s| s == source) {
                    ordered.push(rest.remove(i));
                }
            }
        }
        ordered.extend(rest);
        self.mru = ordered;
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
            if self.per_window {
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

/// The schema's settings, where it is installed.
pub fn schema() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    Some(gio::Settings::new(SCHEMA))
}

/// A list of sources in the settings, without what the schema lacks.
pub fn source_list(settings: &gio::Settings, key: &str) -> Vec<(String, String)> {
    settings
        .settings_schema()
        .filter(|s| s.has_key(key))
        .and_then(|_| settings.value(key).get::<Vec<(String, String)>>())
        .unwrap_or_default()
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
