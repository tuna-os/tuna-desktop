//! What other programs find for the search entry (GNOME's search providers): a calculator, the
//! panels of Settings, files. They are asked on the session thread, which never waits for an
//! answer; a program that is slow or gone just has none.

use std::cell::RefCell;
use std::rc::Rc;

use adw::shell;
use gio::prelude::*;
use rune::*;

use crate::launcher::Do;
use crate::live_apps::LiveApps;
use crate::overview::Search;
use crate::providers::{self, Coalesce, ProviderSettings, Remote, ResultMeta};
use crate::session::{Cmd, Same, Session};

/// Who found something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Program {
    /// Another program, by its place among those that are asked.
    App(usize),
    /// An extension, which only `ext.rs` asks.
    Extension(String),
    /// Read Aloud's own results, which `speech_search.rs` makes.
    Speech,
}

/// Something a program found.
#[derive(Clone, Debug)]
pub struct Hit {
    pub id: String,
    pub name: String,
    pub about: Option<String>,
    pub icon: Option<Pixels>,
}

/// What one program found.
#[derive(Clone, Debug)]
pub struct Section {
    pub program: Program,
    /// Its app, or what an extension is called.
    pub app: String,
    /// An extension's. The app has its own.
    pub icon: Option<Pixels>,
    pub hits: Vec<Hit>,
}

/// Asks the programs. Lives on the session thread.
pub struct Finder {
    state: Rc<State>,
    /// Lists the programs again, soon.
    reload: Rc<Coalesce>,
    /// For its signal.
    _settings: Option<gio::Settings>,
}

struct State {
    apps: Rc<LiveApps>,
    bus: RefCell<Option<gio::DBusConnection>>,
    remotes: RefCell<Vec<Remote>>,
    terms: RefCell<Vec<String>>,
    /// Ends the questions whose answers nobody waits for any more.
    asked: RefCell<gio::Cancellable>,
    found: RefCell<Same<Vec<Section>>>,
    changed: Rc<dyn Fn()>,
}

impl State {
    /// Lists the programs that may be asked, in the user's order.
    fn reload(&self) {
        let Some(bus) = self.bus.borrow().clone() else {
            return;
        };
        let apps = self.apps.get();
        let chosen = providers::select(
            providers::discover(&providers::data_dirs()),
            &ProviderSettings::load(),
            |id| providers::provider_app(&apps, id).is_some(),
        );
        let remotes = chosen.into_iter().map(|info| Remote::new(info, &bus));
        *self.remotes.borrow_mut() = remotes.collect();
        self.clear();
    }

    fn clear(&self) {
        if !self.found.borrow().is_empty() {
            *self.found.borrow_mut() = Same::default();
            (self.changed)();
        }
    }

    /// Asks all programs again. What a program found stays until its new answer or its timeout.
    fn ask(self: &Rc<Self>) {
        self.asked.replace(gio::Cancellable::new()).cancel();
        let terms = self.terms.borrow().clone();
        if terms.is_empty() {
            self.clear();
            return;
        }
        let asked = self.asked.borrow().clone();
        for (program, remote) in self.remotes.borrow().iter().enumerate() {
            let (state, question) = (self.clone(), asked.clone());
            let app = remote
                .info
                .desktop_id
                .trim_end_matches(".desktop")
                .to_owned();
            remote.search(terms.clone(), &asked, move |results| {
                if question.is_cancelled() {
                    return;
                }
                if results.is_empty() {
                    state.replace(program, None);
                } else {
                    glib::spawn_future_local(state.take(question, program, app, results));
                }
            });
        }
    }

    /// Shows an answer once its icons are read, unless something else was asked meanwhile.
    async fn take(
        self: Rc<Self>,
        question: gio::Cancellable,
        program: usize,
        app: String,
        results: Vec<ResultMeta>,
    ) {
        let results: Vec<_> = results
            .into_iter()
            .map(|r| {
                (
                    r.id,
                    r.name,
                    r.description,
                    r.icon.and_then(|i| icon_names(&i)),
                )
            })
            .collect();
        let hits = gio::spawn_blocking(move || {
            let hit = |(id, name, about, icons): (_, _, _, Option<Vec<String>>)| Hit {
                id,
                name,
                about,
                icon: picture(&icons.unwrap_or_default()),
            };
            results.into_iter().map(hit).collect()
        });
        let Ok(hits) = hits.await else { return };
        if question.is_cancelled() {
            return;
        }
        let section = Section {
            program: Program::App(program),
            app,
            icon: None,
            hits,
        };
        self.replace(program, Some(section));
    }

    fn replace(&self, program: usize, section: Option<Section>) {
        let found = with_section(&self.found.borrow(), program, section);
        if let Some(found) = found {
            *self.found.borrow_mut() = Same::new(found);
            (self.changed)();
        }
    }
}

/// The sections with program's one replaced or, for `None`, dropped. `None` when nothing differs.
fn with_section(
    found: &[Section],
    program: usize,
    section: Option<Section>,
) -> Option<Vec<Section>> {
    let is_program = |s: &Section| s.program == Program::App(program);
    let old = found.iter().find(|s| is_program(s));
    match (old, &section) {
        (None, None) => return None,
        (Some(old), Some(new)) if same_hits(&old.hits, &new.hits) => return None,
        _ => {}
    }
    let mut found: Vec<Section> = found.iter().filter(|s| !is_program(s)).cloned().collect();
    if let Some(section) = section {
        let before = |s: &Section| matches!(s.program, Program::App(other) if other < program);
        found.insert(found.partition_point(before), section);
    }
    Some(found)
}

fn same_hits(a: &[Hit], b: &[Hit]) -> bool {
    let key = |h: &Hit| (h.id.clone(), h.name.clone(), h.about.clone());
    a.len() == b.len() && a.iter().map(key).eq(b.iter().map(key))
}

/// What the icon themes or files have of an icon.
fn icon_names(icon: &gio::Icon) -> Option<Vec<String>> {
    if let Some(themed) = icon.downcast_ref::<gio::ThemedIcon>() {
        return Some(themed.names().iter().map(|n| n.to_string()).collect());
    }
    let file = icon.downcast_ref::<gio::FileIcon>()?.file().path()?;
    Some(vec![file.to_str()?.to_owned()])
}

fn picture(names: &[String]) -> Option<Pixels> {
    let names = names.iter().map(String::as_str).chain(["text-x-generic"]);
    names
        .into_iter()
        .find_map(|n| adw::icon::picture(n, ICON as u32, 2, shell::overview_text()))
}

impl Finder {
    /// `changed` is called when there are other results.
    pub fn new(apps: Rc<LiveApps>, changed: Rc<dyn Fn()>) -> Self {
        let state = Rc::new(State {
            apps,
            bus: RefCell::default(),
            remotes: RefCell::default(),
            terms: RefCell::default(),
            asked: RefCell::new(gio::Cancellable::new()),
            found: RefCell::default(),
            changed,
        });
        let reload = Coalesce::new({
            let state = state.clone();
            move || state.reload()
        });
        let soon = reload.clone();
        Self {
            state,
            reload,
            _settings: providers::watch_settings(move || soon.request()),
        }
    }

    pub fn connect(&self, bus: &gio::DBusConnection) {
        *self.state.bus.borrow_mut() = Some(bus.clone());
        self.reload();
    }

    /// Apps came or went.
    pub fn reload(&self) {
        self.reload.request();
    }

    pub fn find(&self, text: &str) {
        let terms = providers::terms(text);
        if self.state.terms.replace(terms.clone()) != terms {
            self.state.ask();
        }
    }

    pub fn found(&self) -> Same<Vec<Section>> {
        self.state.found.borrow().clone()
    }

    /// Opens a result in its program.
    pub fn open(&self, program: usize, id: &str) {
        if let Some(remote) = self.state.remotes.borrow().get(program) {
            remote.activate(id, self.state.terms.borrow().clone());
        }
    }

    /// Goes on searching in the program.
    pub fn more(&self, program: usize) {
        if let Some(remote) = self.state.remotes.borrow().get(program) {
            remote.launch_search(self.state.terms.borrow().clone());
        }
    }
}

// How they look.

/// The size of a result's icon, and of its program's.
const ICON: f32 = 32.0;
const APP_ICON: f32 = 48.0;
/// A result with and without a line about it, and the space between two.
const TALL: f32 = 46.0;
const SHORT: f32 = 44.0;
const ROW_GAP: f32 = 4.0;
const ROW_WIDTH: f32 = 444.0;
/// Around the programs and between them.
const PADDING: f32 = 12.0;
const APART: f32 = 18.0;
/// Between the apps found and this.
const ABOVE: f32 = 12.0;

fn hit_height(hit: &Hit) -> f32 {
    // Its lines and the room around them, which big text needs more of.
    let title = shell::type_scale(1.0, 700.0).line_height;
    match &hit.about {
        Some(_) => TALL.max(title + shell::small(400.0).line_height + 12.0),
        None => SHORT.max(title + 25.0),
    }
}

fn section_height(section: &Section) -> f32 {
    let rows: f32 = section.hits.iter().map(hit_height).sum();
    let gaps = section.hits.len().saturating_sub(1) as f32 * ROW_GAP;
    // The app's tile beside them is as high as its name needs.
    (rows + gaps).max(shell::app_tile_size(APP_ICON))
}

/// The room all of it takes, with the space over it.
pub fn height(sections: &[Section]) -> f32 {
    if sections.is_empty() {
        return 0.0;
    }
    let all: f32 = sections.iter().map(section_height).sum();
    all + sections.len() as f32 * PADDING + PADDING + ABOVE
}

/// The results as one list, for the keyboard: program and result.
pub fn listed(s: &Session) -> impl Iterator<Item = (&Program, &Hit)> {
    let sections = s.launcher.results.iter();
    sections.flat_map(|s| s.hits.iter().map(|h| (&s.program, h)))
}

/// All of it. `selected` is the result that Enter opens, by its place in [`listed`].
pub fn view(s: &Session, selected: Option<usize>, room: f32) -> El {
    let mut at = 0;
    let mut list = col().gap(PADDING);
    for section in s.launcher.results.iter() {
        let program = &section.program;
        let more = match *program {
            Program::App(program) => {
                let app = s.app(&section.app);
                let name = app.map_or(section.app.as_str(), |a| &a.name);
                let key = format!("more-{program}");
                shell::app_tile(&key, name, s.icon(app), APP_ICON, false)
                    .on_press(move |s: &mut Search| s.cmds.send(Cmd::Launcher(Do::More(program))))
            }
            // It only says whose results these are.
            Program::Extension(_) | Program::Speech => {
                let id = &section.app;
                let (key, icon) = (format!("from-{id}"), section.icon.as_ref());
                let tile = shell::app_tile(&key, &section.app, icon, APP_ICON, false);
                tile.role("heading").focusable(false)
            }
        };
        let mut rows = col().gap(ROW_GAP);
        for hit in &section.hits {
            rows = rows.child(result(program, at, hit, selected == Some(at)));
            at += 1;
        }
        list = list.child(row().gap(APART).child(more).child(rows));
    }
    let list = col()
        .role("group")
        .label("Results")
        .mt(ABOVE)
        .hit()
        .padding(PADDING)
        .radius(18.0)
        .fill(shell::tint(0.06))
        .max_h(room - ABOVE)
        .child(list);
    shell::scrolling(list, "results", PADDING)
}

fn result(program: &Program, at: usize, hit: &Hit, selected: bool) -> El {
    let color = shell::overview_text();
    // Without a least width, a line too long for the row would not end in an ellipsis.
    let mut words = col().grow(1.0).min_w(0.0).justify_center().child(
        shell::line(&hit.name, shell::type_scale(1.0, 700.0))
            .color(color)
            .a11y_hidden(),
    );
    if let Some(about) = &hit.about {
        words = words.child(
            shell::line(about, shell::small(400.0))
                .color(color)
                .a11y_hidden(),
        );
    }
    let (program, id) = (program.clone(), hit.id.clone());
    row()
        .key(format!("result-{at}"))
        .role("button")
        .label(hit.name.clone())
        .description(hit.about.clone().unwrap_or_default())
        .w(ROW_WIDTH)
        .h(hit_height(hit))
        .px(12.0)
        .gap(12.0)
        .items_center()
        .radius(12.0)
        .fill(shell::tint(if selected { 0.1 } else { 0.0 }))
        .hover_fill(shell::tint(0.1))
        .child(shell::app_icon(hit.icon.as_ref(), ICON))
        .child(words)
        .on_press(move |s: &mut Search| {
            s.cmds
                .send(Cmd::Launcher(Do::Result(program.clone(), id.clone())));
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(program: usize, ids: &[&str]) -> Section {
        let hit = |id: &&str| Hit {
            id: id.to_string(),
            name: id.to_string(),
            about: None,
            icon: None,
        };
        Section {
            program: Program::App(program),
            app: format!("app{program}"),
            icon: None,
            hits: ids.iter().map(hit).collect(),
        }
    }

    fn programs(found: &[Section]) -> Vec<usize> {
        let program = |s: &Section| match s.program {
            Program::App(p) => p,
            _ => usize::MAX,
        };
        found.iter().map(program).collect()
    }

    #[test]
    fn inserts_in_program_order() {
        let found = vec![section(0, &["a"]), section(2, &["c"])];
        let found = with_section(&found, 1, Some(section(1, &["b"]))).unwrap();
        assert_eq!(programs(&found), [0, 1, 2]);
    }

    #[test]
    fn replaces_only_its_own_section() {
        let found = vec![section(0, &["a"]), section(1, &["b"])];
        let found = with_section(&found, 1, Some(section(1, &["b2"]))).unwrap();
        assert_eq!(programs(&found), [0, 1]);
        assert_eq!(found[0].hits[0].id, "a");
        assert_eq!(found[1].hits[0].id, "b2");
    }

    #[test]
    fn drops_a_section_on_an_empty_answer() {
        let found = vec![section(0, &["a"]), section(1, &["b"])];
        let found = with_section(&found, 0, None).unwrap();
        assert_eq!(programs(&found), [1]);
    }

    #[test]
    fn unchanged_answers_change_nothing() {
        let found = vec![section(0, &["a"])];
        assert!(with_section(&found, 0, Some(section(0, &["a"]))).is_none());
        assert!(with_section(&found, 1, None).is_none());
    }

    #[test]
    fn a_section_is_as_high_as_its_apps_tile_at_any_text_size() {
        // A result without a line about it is lower than the tile beside it.
        let found = [section(0, &["a"])];
        for text_scale in [1.0, 1.5] {
            shell::set_look(shell::Look {
                text_scale,
                ..shell::Look::default()
            });
            let tile = shell::app_tile_size(APP_ICON);
            let high = height(&found);
            shell::set_look(shell::Look::default());
            assert_eq!(high, tile + 2.0 * PADDING + ABOVE, "at {text_scale}");
        }
    }
}
