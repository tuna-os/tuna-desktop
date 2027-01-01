//! The window: a page to save a list, and pages to review one, apply it and
//! see what became of each item.
//!
//! Text from a list is only ever shown as plain text, never as markup or a
//! link, and an item that failed a check is named by its place in the list.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{accessible, gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tuna_transfer_list::{
    read, write, Account, App, Equivalent, Extension, Installed, List, On, Setting, Source, Value,
};

use crate::file;
use crate::restore::{self, Place};
use crate::sandbox;
use crate::system::{self, Flatpaks, Scope};

const FILE_NAME: &str = "transfer-list.json";
const WARNING: &str = "The list has no passwords, but it is not encrypted. It names your apps, \
     settings and any accounts and servers in it, which can help someone write a convincing scam. \
     Keep it to yourself, and delete it once the new computer is set up.";

/// A row the person can leave out, and what it stands for.
struct Choice<T> {
    check: gtk4::CheckButton,
    item: T,
}

fn chosen<T: Clone>(choices: &[Choice<T>]) -> Vec<T> {
    let active = choices.iter().filter(|choice| choice.check.is_active());
    active.map(|choice| choice.item.clone()).collect()
}

/// What Apply is to do with one item, in the order of the review.
#[derive(Clone)]
enum Task {
    Install(App, Scope),
    Set(Setting),
    /// Turn on Tuna's equivalent of an extension, by its title.
    TurnOn(&'static str, On),
    /// Nothing to do: the result is known.
    Known {
        title: String,
        result: String,
    },
}

#[derive(Clone)]
pub struct View {
    pub window: adw::ApplicationWindow,
    pages: adw::NavigationView,
    toasts: adw::ToastOverlay,
    /// On the old computer in a sandbox: it can save a list and open none.
    save_only: bool,
    /// The file of the list last shown for review.
    reviewed: Rc<RefCell<Option<PathBuf>>>,
    /// Whether a file was asked for, which a restore must not replace.
    asked: Rc<Cell<bool>>,
}

impl Default for View {
    fn default() -> Self {
        Self::new()
    }
}

impl View {
    pub fn new() -> Self {
        Self::build(sandbox::sandboxed(), None)
    }

    /// The window, which opens no list where `save_only`.
    pub fn with(save_only: bool) -> Self {
        Self::build(save_only, None)
    }

    /// A window whose page is saved and restored when `restore` is some.
    pub fn restorable(restore: Option<&tuna_restorable::Restore>) -> Self {
        Self::build(sandbox::sandboxed(), restore)
    }

    fn build(save_only: bool, restore: Option<&tuna_restorable::Restore>) -> Self {
        let pages = adw::NavigationView::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&pages));
        // The window is built before the view that its hooks ask.
        let hooked = Rc::new(RefCell::new(None::<WeakView>));
        let (from, to) = (hooked.clone(), hooked.clone());
        let window: adw::ApplicationWindow = tuna_restorable::window(
            restore,
            tuna_restorable::Hooks {
                save: Box::new(move || {
                    let view = from.borrow().as_ref().and_then(WeakView::upgrade);
                    view.map(|view| view.saved_state()).unwrap_or_default()
                }),
                restore: Box::new(move |state| {
                    let view = to.borrow().as_ref().and_then(WeakView::upgrade);
                    if let Some(view) = view {
                        view.restore_state(state);
                    }
                }),
                keys: restore::KEYS,
            },
        );
        window.set_title(Some("Move to a New Computer"));
        window.set_default_size(560, 680);
        window.set_content(Some(&toasts));
        let view = Self {
            window,
            pages,
            toasts,
            save_only,
            reviewed: Rc::default(),
            asked: Rc::default(),
        };
        hooked.replace(Some(view.downgrade()));
        view.start();
        view
    }

    fn start(&self) {
        let buttons = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .halign(gtk4::Align::Center)
            .build();
        let save = button("Save a List on the Old Computer", "pill");
        let view = self.downgrade();
        save.connect_clicked(move |_| {
            if let Some(view) = view.upgrade() {
                glib::spawn_future_local(async move { view.choose().await });
            }
        });
        let open = button("Open a List on the New Computer", "pill");
        let view = self.downgrade();
        open.connect_clicked(move |_| {
            if let Some(view) = view.upgrade() {
                glib::spawn_future_local(async move { view.ask_to_open().await });
            }
        });
        buttons.append(&save);
        // A sandbox can't install apps: it is for the old computer only.
        if !self.save_only {
            buttons.append(&open);
        }
        let status = adw::StatusPage::builder()
            .icon_name("computer-symbolic")
            .title("Move to a New Computer")
            .description(
                "Take your Flatpak apps, extensions and some of your settings with you in a small file. \
                 Online accounts, passwords and your own files are not included.",
            )
            .child(&buttons)
            .build();
        self.push("Move to a New Computer", &status, None);
    }

    // --- After a logout or a crash ---------------------------------------

    /// What is to come back of what is shown.
    pub fn saved_state(&self) -> tuna_restorable::State {
        let page = self.pages.visible_page();
        let name = page.map(|page| page.widget_name());
        match name.as_deref() {
            Some("save") => Place::Save,
            Some("review") => self
                .reviewed
                .borrow()
                .clone()
                .map_or(Place::Start, Place::Review),
            _ => Place::Start,
        }
        .to_state()
    }

    /// Shows the page of `state` again. It only reads: a list is checked as
    /// any opened one is, and nothing is applied. Waits its turn, so that a
    /// file asked for in the meantime wins.
    pub fn restore_state(&self, state: &tuna_restorable::State) {
        let place = Place::from_state(state);
        let view = self.clone();
        glib::spawn_future_local(async move {
            if view.asked.get() {
                return;
            }
            match place {
                Place::Start => {}
                Place::Save => view.choose().await,
                Place::Review(path) => view.open(path).await,
            }
        });
    }

    /// Opens the list at `path`, which the command line named, in place of
    /// anything being restored.
    pub fn open_instead(&self, path: PathBuf) {
        self.asked.set(true);
        let view = self.clone();
        glib::spawn_future_local(async move { view.open(path).await });
    }

    fn push(
        &self,
        title: &str,
        content: &impl IsA<gtk4::Widget>,
        bottom: Option<&gtk4::Button>,
    ) -> adw::NavigationPage {
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(content));
        if let Some(button) = bottom {
            button.set_margin_top(12);
            button.set_margin_bottom(12);
            button.set_halign(gtk4::Align::Center);
            toolbar.add_bottom_bar(button);
            toolbar.set_bottom_bar_style(adw::ToolbarStyle::RaisedBorder);
        }
        let page = adw::NavigationPage::new(&toolbar, title);
        self.pages.push(&page);
        page
    }

    fn say(&self, text: &str) {
        let toast = adw::Toast::new(text);
        toast.set_use_markup(false);
        self.toasts.add_toast(toast);
    }

    // --- The old computer ------------------------------------------------

    /// The page with what the list would hold. The person can leave any of it out.
    pub async fn choose(&self) {
        let installed = system::installed().await;
        let flatpaks = Flatpaks::read().await;
        let extensions = system::extensions();
        let (settings, left_out) = system::settings(&installed, &extensions);

        let page = adw::PreferencesPage::new();
        page.add(&note(WARNING));
        let mut kept_settings = Vec::new();
        let group = group("Settings", "Only those you have changed.");
        for setting in settings {
            let row = row(setting.key().title, &describe(&setting, &installed));
            kept_settings.push(choice(&row, setting));
            group.add(&row);
        }
        add_or_say(&page, &group, kept_settings.is_empty(), "None to save");

        let mut kept_extensions = Vec::new();
        let group = self::group(
            "Extensions",
            "A Tuna computer turns on its own equivalent where it has one.",
        );
        for extension in extensions {
            let subtitle = match extension.equivalent() {
                Some(found) => format!("Tuna: {}", found.title),
                None => "Tuna has no equivalent".to_owned(),
            };
            let row = row(extension.uuid(), &subtitle);
            kept_extensions.push(choice(&row, extension));
            group.add(&row);
        }
        if !kept_extensions.is_empty() {
            page.add(&group);
        }

        let mut kept_apps = Vec::new();
        let group = self::group(
            "Apps",
            "The new computer downloads them again, without their data.",
        );
        for app in flatpaks.apps {
            let row = row(&display_name(&app), app.id());
            kept_apps.push(choice(&row, app));
            group.add(&row);
        }
        add_or_say(&page, &group, kept_apps.is_empty(), "None to save");

        if !left_out.is_empty() || flatpaks.left_out > 0 {
            let group = self::group("Can't Be Saved", "Set these up by hand.");
            for (title, why) in left_out {
                group.add(&row(title, &sentence(&why.to_string())));
            }
            if flatpaks.left_out > 0 {
                let count = format!("Apps: {}", flatpaks.left_out);
                group.add(&row(&count, "Their names can't be saved in a list."));
            }
            page.add(&group);
        }

        let save = button("Save List…", "suggested-action");
        let view = self.downgrade();
        let kept = Rc::new((kept_apps, kept_extensions, kept_settings));
        save.connect_clicked(move |_| {
            let Some(view) = view.upgrade() else { return };
            let kept = kept.clone();
            glib::spawn_future_local(async move {
                let dialog = gtk4::FileDialog::builder()
                    .title("Save List")
                    .initial_name(FILE_NAME)
                    .build();
                // Refused only when the person closes the dialog.
                let Ok(file) = dialog.save_future(Some(&view.window)).await else {
                    return;
                };
                match file.path() {
                    Some(path) => {
                        let (apps, extensions) = (chosen(&kept.0), chosen(&kept.1));
                        view.save(path, &apps, &extensions, &chosen(&kept.2)).await;
                    }
                    None => view.say("The list can't be saved there."),
                }
            });
        });
        self.push("Save a List", &page, Some(&save))
            .set_widget_name("save");
    }

    /// Saves the list at `path` and says where it is.
    pub async fn save(
        &self,
        path: PathBuf,
        apps: &[App],
        extensions: &[Extension],
        settings: &[Setting],
    ) {
        let bytes = match write(&[], apps, extensions, settings) {
            Ok(bytes) => bytes,
            Err(why) => return self.say(&why.to_string()),
        };
        let target = path.clone();
        let saved = gio::spawn_blocking(move || file::save(&target, &bytes)).await;
        let private = match saved {
            Ok(Ok(private)) => private,
            Ok(Err(error)) => return self.say(&format!("The list was not saved: {error}")),
            Err(_) => return self.say("The list was not saved."),
        };
        // A sandbox is given its own path to the file, which means nothing to a person.
        let shown = match path.file_name() {
            Some(name) if sandbox::sandboxed() => {
                format!("{} is in the folder you chose.", name.to_string_lossy())
            }
            _ => path.display().to_string(),
        };
        let mut text = format!(
            "{shown}\n\nTake it to the new computer, open this app there and choose “Open a List”. \
             Then delete it."
        );
        if !private {
            text.push_str(
                "\n\nThis drive can’t keep the file private: anyone who can use the drive can read it.",
            );
        }
        let page = adw::StatusPage::builder()
            .icon_name("emblem-ok-symbolic")
            .title("List Saved")
            // A description is markup.
            .description(glib::markup_escape_text(&text))
            .build();
        self.push("List Saved", &page, None);
    }

    // --- The new computer ------------------------------------------------

    async fn ask_to_open(&self) {
        let dialog = gtk4::FileDialog::builder().title("Open List").build();
        let Ok(file) = dialog.open_future(Some(&self.window)).await else {
            return;
        };
        match file.path() {
            Some(path) => self.open(path).await,
            None => self.say("This file can't be opened."),
        }
    }

    /// Reads and checks the list at `path`, and shows it for the person to confirm.
    pub async fn open(&self, path: PathBuf) {
        // Nothing can be installed or set from a sandbox, so nothing may say it was.
        if self.save_only {
            return self.say("Open the list on the new computer. This one can only save.");
        }
        let source = path.clone();
        let bytes = match gio::spawn_blocking(move || file::load(&source)).await {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(error)) => return self.say(&format!("The file can't be read: {error}")),
            Err(_) => return self.say("The file can't be read."),
        };
        let installed = system::installed().await;
        match read(&bytes, &installed) {
            Ok(list) => self.review(list, &installed, &Flatpaks::read().await, path),
            Err(why) => self.say(&why.to_string()),
        }
    }

    fn review(&self, list: List, installed: &Installed, flatpaks: &Flatpaks, path: PathBuf) {
        let page = adw::PreferencesPage::new();
        page.add(&note(
            "Anyone could have made this file. Apply it only if you saved it yourself, and look \
             through it first. Nothing changes until you press Apply.",
        ));

        // The choices, and what is only listed.
        let mut choices: Vec<Choice<Task>> = Vec::new();
        let mut known: Vec<Task> = Vec::new();

        if !list.accounts.is_empty() {
            let group = group("Accounts", "Sign in to these yourself, in Settings.");
            for account in &list.accounts {
                group.add(&row(account.address(), &describe_account(account)));
                known.push(Task::Known {
                    title: account.address().to_owned(),
                    result: format!("Needs sign-in: {}", describe_account(account)),
                });
            }
            page.add(&group);
        }

        let extensions = group("Extensions", "Turns on Tuna's equivalent of each.");
        let unmatched = group("No Tuna Equivalent", "These are left behind.");
        let (mut any_extension, mut any_unmatched) = (false, false);
        // Each equivalent once, and the choice that turns it on.
        let mut shown: Vec<(On, Option<gtk4::CheckButton>)> = Vec::new();
        let mut needed: Vec<(&Equivalent, Option<usize>)> = Vec::new();
        for extension in &list.extensions {
            let Some(found) = extension.equivalent() else {
                unmatched.add(&row(extension.uuid(), ""));
                known.push(Task::Known {
                    title: extension.uuid().to_owned(),
                    result: "Not available: Tuna has no equivalent".to_owned(),
                });
                any_unmatched = true;
                continue;
            };
            if found.on != On::Already && shown.iter().any(|(on, _)| *on == found.on) {
                continue;
            }
            let mut about = format!("{} {}", extension.uuid(), found.note);
            if !found.consent.is_empty() {
                about = format!("{about}\n{}", found.consent);
            }
            let row = row(found.title, &about);
            if found.on == On::Already {
                known.push(Task::Known {
                    title: found.title.to_owned(),
                    result: format!("Built into Tuna. {}", found.note),
                });
            } else {
                let turn_on = choice(&row, Task::TurnOn(found.title, found.on));
                // A permission is granted only by the person's own tick.
                turn_on.check.set_active(found.consent.is_empty());
                needed.push((found, Some(choices.len())));
                shown.push((found.on, Some(turn_on.check.clone())));
                choices.push(turn_on);
            }
            extensions.add(&row);
            any_extension = true;
        }

        let settings = group("Settings", "Replaces what this computer has now.");
        let no_settings = list.settings.is_empty();
        for setting in list.settings {
            let row = row(setting.key().title, &describe(&setting, installed));
            choices.push(choice(&row, Task::Set(setting)));
            settings.add(&row);
        }

        let apps = group(
            "Apps to Install",
            "Downloaded from an app source this computer has.",
        );
        let missing = group(
            "Apps to Install by Hand",
            "This computer doesn't have their app source.",
        );
        let (mut any_app, mut any_missing) = (false, false);
        // Apps the list names that can be had from here, or already are.
        let named: Vec<String> = list
            .apps
            .iter()
            .filter(|app| flatpaks.has(app) || flatpaks.scope(app).is_some())
            .map(|app| app.id().to_owned())
            .collect();
        for app in list.apps {
            let from = format!("From {}, version {}", app.remote(), app.branch());
            if flatpaks.has(&app) {
                known.push(Task::Known {
                    title: app.id().to_owned(),
                    result: "Done: it was already installed".to_owned(),
                });
            } else if let Some(scope) = flatpaks.scope(&app) {
                let row = row(app.id(), &from);
                choices.push(choice(&row, Task::Install(app, scope)));
                apps.add(&row);
                any_app = true;
            } else {
                missing.add(&row(app.id(), &from));
                known.push(Task::Known {
                    title: app.id().to_owned(),
                    result: format!(
                        "Not available: this computer has no app source named {}",
                        app.remote()
                    ),
                });
                any_missing = true;
            }
        }
        // The apps Tuna's equivalents need, which the list does not name. Each
        // goes with its extension: unticking that one leaves the app out too.
        let mut with: Vec<(usize, usize)> = Vec::new();
        for (found, turn_on) in needed {
            let Some((id, remote)) = found.app else {
                continue;
            };
            let Ok(app) = App::new(id, remote, "stable") else {
                continue;
            };
            if flatpaks.has(&app) || named.iter().any(|name| name == id) {
                continue;
            }
            let from = format!("{}: needs this app, from {remote}", found.title);
            if let Some(scope) = flatpaks.scope(&app) {
                let row = row(id, &from);
                let install = choice(&row, Task::Install(app, scope));
                if let Some(turn_on) = turn_on {
                    choices[turn_on]
                        .check
                        .bind_property("active", &install.check, "sensitive")
                        .sync_create()
                        .build();
                    with.push((choices.len(), turn_on));
                }
                choices.push(install);
                apps.add(&row);
                any_app = true;
            } else {
                missing.add(&row(id, &from));
                known.push(Task::Known {
                    title: id.to_owned(),
                    result: format!(
                        "Not available: this computer has no app source named {remote}"
                    ),
                });
                any_missing = true;
            }
        }
        if any_app {
            page.add(&apps);
        }
        if any_extension {
            page.add(&extensions);
        }
        if !no_settings {
            page.add(&settings);
        }
        if any_unmatched {
            page.add(&unmatched);
        }
        if any_missing {
            page.add(&missing);
        }
        if !list.refused.is_empty() {
            let group = group("Refused", "These are not safe or not possible to use here.");
            for item in &list.refused {
                let why = sentence(&item.why.to_string());
                group.add(&row(&item.what.to_string(), &why));
                known.push(Task::Known {
                    title: item.what.to_string(),
                    result: format!("Not available: {}", item.why),
                });
            }
            page.add(&group);
        }

        let reviewed = path.clone();
        let apply = button("Apply", "suggested-action");
        let view = self.downgrade();
        apply.connect_clicked(move |apply| {
            let Some(view) = view.upgrade() else { return };
            // Once: the results take this page's place.
            apply.set_sensitive(false);
            let mut tasks: Vec<Task> = Vec::new();
            for (index, choice) in choices.iter().enumerate() {
                let without = with
                    .iter()
                    .any(|(app, turn_on)| *app == index && !choices[*turn_on].check.is_active());
                tasks.push(if choice.check.is_active() && !without {
                    choice.item.clone()
                } else {
                    Task::Known {
                        title: title(&choice.item),
                        result: "You left this out".to_owned(),
                    }
                });
            }
            tasks.extend(known.iter().cloned());
            let path = path.clone();
            glib::spawn_future_local(async move { view.apply(tasks, &path).await });
        });
        self.reviewed.replace(Some(reviewed));
        self.push("Review the List", &page, Some(&apply))
            .set_widget_name("review");
    }

    async fn apply(&self, tasks: Vec<Task>, path: &Path) {
        let page = adw::PreferencesPage::new();
        let top = group("Setting Up This Computer", "Keep this window open.");
        page.add(&top);
        let group = adw::PreferencesGroup::new();
        page.add(&group);
        let rows: Vec<adw::ActionRow> = tasks
            .iter()
            .map(|task| {
                let row = row(&title(task), "Waiting");
                group.add(&row);
                row
            })
            .collect();
        self.push("Results", &page, None);
        if let Some(results) = self.pages.visible_page() {
            // Going back would offer the same list again while it is applied.
            results.set_can_pop(false);
        }

        // Settings and known results at once, then the downloads, which are slow.
        let (slow, quick): (Vec<_>, Vec<_>) = tasks
            .iter()
            .zip(&rows)
            .partition(|(task, _)| matches!(task, Task::Install(..)));
        for (task, row) in quick.into_iter().chain(slow) {
            let result = match task {
                Task::Known { result, .. } => result.clone(),
                Task::Set(setting) => outcome(system::apply(setting)),
                Task::TurnOn(_, on) => outcome(system::turn_on(*on)),
                Task::Install(app, scope) => {
                    row.set_subtitle("Installing…");
                    outcome(system::install(app, *scope).await)
                }
            };
            row.set_subtitle(&result);
        }

        top.set_title("Finished");
        top.set_description(Some(
            "The list is no longer needed. It names your apps, settings and any accounts in it, \
             so delete it from the drive you carried it on.",
        ));
        let delete = button("Delete the List", "destructive-action");
        delete.set_halign(gtk4::Align::Start);
        let (view, path) = (self.downgrade(), path.to_owned());
        delete.connect_clicked(move |delete| {
            let Some(view) = view.upgrade() else { return };
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    delete.set_sensitive(false);
                    view.say("The list was deleted.");
                }
                Err(error) => view.say(&format!("The list was not deleted: {error}")),
            }
        });
        top.add(&delete);
    }

    /// For signal handlers, which must not keep the window alive.
    fn downgrade(&self) -> WeakView {
        WeakView {
            window: self.window.downgrade(),
            pages: self.pages.downgrade(),
            toasts: self.toasts.downgrade(),
            save_only: self.save_only,
            reviewed: self.reviewed.clone(),
            asked: self.asked.clone(),
        }
    }
}

#[derive(Clone)]
struct WeakView {
    window: glib::WeakRef<adw::ApplicationWindow>,
    pages: glib::WeakRef<adw::NavigationView>,
    toasts: glib::WeakRef<adw::ToastOverlay>,
    save_only: bool,
    reviewed: Rc<RefCell<Option<PathBuf>>>,
    asked: Rc<Cell<bool>>,
}

impl WeakView {
    fn upgrade(&self) -> Option<View> {
        Some(View {
            window: self.window.upgrade()?,
            pages: self.pages.upgrade()?,
            toasts: self.toasts.upgrade()?,
            save_only: self.save_only,
            reviewed: self.reviewed.clone(),
            asked: self.asked.clone(),
        })
    }
}

fn title(task: &Task) -> String {
    match task {
        Task::Install(app, _) => app.id().to_owned(),
        Task::Set(setting) => setting.key().title.to_owned(),
        Task::TurnOn(title, _) => (*title).to_owned(),
        Task::Known { title, .. } => title.clone(),
    }
}

fn outcome(result: Result<(), String>) -> String {
    match result {
        Ok(()) => "Done".to_owned(),
        Err(why) => format!("Not done: {why}"),
    }
}

fn button(label: &str, class: &str) -> gtk4::Button {
    let button = gtk4::Button::builder().label(label).name(label).build();
    button.add_css_class(class);
    button
}

fn group(title: &str, description: &str) -> adw::PreferencesGroup {
    adw::PreferencesGroup::builder()
        .title(title)
        .description(description)
        .build()
}

/// A group that is only a paragraph of our own text.
fn note(text: &str) -> adw::PreferencesGroup {
    adw::PreferencesGroup::builder().description(text).build()
}

/// A row of plain text, wrapped and never cut: a cut name can hide its end.
fn row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(subtitle)
        .title_lines(0)
        .subtitle_lines(0)
        .name(title)
        .build();
    row.upcast_ref::<gtk4::ListBoxRow>()
        .update_property(&[accessible::Property::Label(title)]);
    row
}

fn choice<T>(row: &adw::ActionRow, item: T) -> Choice<T> {
    let check = gtk4::CheckButton::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    check.update_property(&[accessible::Property::Label(&row.title())]);
    row.add_prefix(&check);
    row.set_activatable_widget(Some(&check));
    Choice { check, item }
}

fn add_or_say(page: &adw::PreferencesPage, group: &adw::PreferencesGroup, empty: bool, text: &str) {
    if empty {
        group.add(&row(text, ""));
    }
    page.add(group);
}

/// An installed app's own name, or its ID.
fn display_name(app: &App) -> String {
    let id = format!("{}.desktop", app.id());
    gio::AppInfo::all()
        .into_iter()
        .find(|info| info.id().is_some_and(|found| found == id))
        .map_or_else(|| app.id().to_owned(), |info| info.name().to_string())
}

fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| format!("{}{}.", first.to_uppercase(), chars.as_str()))
        .unwrap_or_default()
}

/// The provider and the real host, in ASCII first; how an internationalised
/// one is meant to be read comes after it.
fn describe_account(account: &Account) -> String {
    let provider = account.provider().title();
    let Some(server) = account.server() else {
        return provider.to_owned();
    };
    let unicode = server
        .unicode_host()
        .map(|name| format!(" (shown as {name})"))
        .unwrap_or_default();
    let mut text = format!("{provider} at {}{unicode}", server.host());
    // Only where it says more: a port or a path.
    let address = server.address();
    if address != format!("https://{}", server.host()) {
        text = format!("{text}\n{address}");
    }
    text
}

fn describe(setting: &Setting, installed: &Installed) -> String {
    match setting.value() {
        Value::Text(text) if setting.key().name == "button-layout" => describe_buttons(text),
        Value::Text(text) => match text.as_str() {
            "default" => "Default".to_owned(),
            "prefer-dark" => "Dark".to_owned(),
            "prefer-light" => "Light".to_owned(),
            "24h" => "24-hour".to_owned(),
            "12h" => "AM / PM".to_owned(),
            text => text.to_owned(),
        },
        Value::Real(real) => format!("{:.0}%", real * 100.0),
        Value::Whole(whole) => match setting.key().name {
            "cursor-size" | "dash-max-icon-size" => format!("{whole} pixels"),
            _ => whole.to_string(),
        },
        Value::Switch(true) => "On".to_owned(),
        Value::Switch(false) => "Off".to_owned(),
        Value::Texts(texts) if texts.is_empty() => "None".to_owned(),
        Value::Texts(texts) => texts.join(", "),
        Value::Sources(sources) if sources.is_empty() => "The system's own".to_owned(),
        Value::Sources(sources) => {
            let names = sources.iter().map(|source| match source {
                // A person may not know that `ara` can't type their password.
                Source::Xkb(name) => match installed.xkb.layout_title(name) {
                    Some(title) => format!("{title} ({name})"),
                    None => name.clone(),
                },
                Source::Ibus(name) => name.clone(),
            });
            names.collect::<Vec<_>>().join(", ")
        }
    }
}

fn describe_buttons(layout: &str) -> String {
    let buttons: Vec<&str> = layout.split([':', ',']).filter(|b| !b.is_empty()).collect();
    if buttons.is_empty() {
        "None: windows get no close button".to_owned()
    } else if buttons.contains(&"close") {
        layout.to_owned()
    } else {
        format!("{layout} (no close button)")
    }
}
