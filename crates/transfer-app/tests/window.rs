//! The whole way of a list, through the window's own widgets on a real
//! display: saved on an old computer, read on a new one, confirmed, applied.
//! `flatpak` and `ibus` are stand-ins that record what they are asked, and
//! settings are kept in memory. Without `TUNA_REQUIRE_DISPLAY` there is no
//! display to need.

// The file dialog's own widgets are GTK's deprecated ones.
#![allow(deprecated)]

use std::cell::Cell;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita::prelude::*;
use tuna_transfer_app::ui::View;

const FLATPAK: &str = r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
case "$1 $2" in
  "remotes --system") echo flathub ;;
  "remotes --user") echo mine ;;
  "list --app") cat apps ;;
  "install "*)
    printf '[%s]' "$@" >>log
    echo >>log
    case "$*" in *Broken*) echo 'error: No such ref' >&2; exit 1 ;; esac
    # As Flatpak does where the remote says that an app has a new name.
    id=$(echo "${7%//*}" | sed 's/OldName/NewName/')
    printf '%s\t%s\tstable\n' "$id" "$6" >>apps ;;
  *) echo "unexpected: $*" >>log; exit 1 ;;
esac
"#;

fn script(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn until<T>(what: &str, mut done: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(value) = done() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        if !glib::MainContext::default().iteration(false) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn widgets(root: &gtk4::Widget) -> Vec<gtk4::Widget> {
    let mut found = vec![root.clone()];
    let mut child = root.first_child();
    while let Some(widget) = child {
        found.extend(widgets(&widget));
        child = widget.next_sibling();
    }
    found
}

/// The page now shown, by its title, once it is.
fn page(view: &View, title: &str) -> gtk4::Widget {
    until(title, || {
        widgets(view.window.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<libadwaita::NavigationView>().ok())
            .find_map(|pages| pages.visible_page().filter(|page| page.title() == title))
            .map(|page| page.upcast())
    })
}

fn press(page: &gtk4::Widget, label: &str) {
    let button = widgets(page)
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk4::Button>().ok())
        .find(|button| button.label().is_some_and(|text| text == label));
    button
        .unwrap_or_else(|| panic!("no {label} button"))
        .emit_clicked();
}

/// Every row's title and subtitle.
fn rows(page: &gtk4::Widget) -> Vec<(String, String)> {
    widgets(page)
        .into_iter()
        .filter_map(|widget| widget.downcast::<libadwaita::ActionRow>().ok())
        .map(|row| {
            assert!(!row.uses_markup(), "{} is markup", row.title());
            (
                row.title().to_string(),
                row.subtitle().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

fn leave_out(page: &gtk4::Widget, title: &str) {
    let row = widgets(page)
        .into_iter()
        .filter(|widget| widget.widget_name() == title)
        .find(|widget| widget.is::<libadwaita::ActionRow>())
        .unwrap_or_else(|| panic!("no {title} row"));
    let check = widgets(&row)
        .into_iter()
        .find_map(|widget| widget.downcast::<gtk4::CheckButton>().ok())
        .unwrap_or_else(|| panic!("{title} can't be left out"));
    assert!(check.is_active());
    check.set_active(false);
}

/// Picks `path` in the file dialog that is open.
fn pick(path: &Path) {
    let dialog = until("the file dialog", || {
        gtk4::Window::list_toplevels()
            .into_iter()
            .filter_map(|window| window.downcast::<gtk4::FileChooserDialog>().ok())
            .find(|dialog| dialog.is_visible())
    });
    let file = gio::File::for_path(path);
    // The folder is loaded in the background, and until then the dialog has another.
    let folder = file.parent().unwrap();
    let settle = |time| {
        let start = Instant::now();
        until("the dialog", || (start.elapsed() > time).then_some(()));
    };
    // The dialog loads its first folder in the background and would go back to it.
    settle(Duration::from_millis(500));
    if dialog.action() == gtk4::FileChooserAction::Save {
        dialog.set_current_folder(Some(&folder)).unwrap();
        dialog.set_current_name(&file.basename().unwrap().to_string_lossy());
    } else {
        dialog.set_file(&file).unwrap();
    }
    settle(Duration::from_millis(500));
    let chosen = dialog.file().and_then(|file| file.path());
    assert_eq!(chosen.as_deref(), Some(path));
    dialog.response(gtk4::ResponseType::Accept);
}

fn finished(view: &View) -> Vec<(String, String)> {
    let results = page(view, "Results");
    until("the results", || {
        let busy = rows(&results)
            .iter()
            .any(|(_, result)| result == "Waiting" || result == "Installing…");
        (!busy).then_some(())
    });
    rows(&results)
}

fn result<'a>(results: &'a [(String, String)], title: &str) -> &'a str {
    let found: Vec<_> = results.iter().filter(|(t, _)| t == title).collect();
    assert_eq!(found.len(), 1, "{title} in {results:?}");
    &found[0].1
}

/// One test: GTK may only be used from the thread that initialised it.
#[test]
fn a_list_goes_from_the_old_computer_to_the_new_one() {
    if std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none() {
        return;
    }
    // Before GIO reads it: never this user's own settings.
    std::env::set_var("GSETTINGS_BACKEND", "memory");
    // No portal: GTK shows its own file dialog, which the test can use.
    std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "disabled:");
    let folder = tempfile::tempdir().unwrap();
    let bin = folder.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    script(&bin.join("flatpak"), FLATPAK);
    script(&bin.join("ibus"), "#!/bin/sh\necho anthy\n");
    let path = std::env::var("PATH").unwrap();
    std::env::set_var("PATH", format!("{}:{path}", bin.display()));
    // GNOME Shell's and Tuna's settings, whether or not they are installed here.
    std::env::set_var("GSETTINGS_SCHEMA_DIR", schemas(folder.path()));
    libadwaita::init().expect("a display");

    let list = folder.path().join("list.json");
    round_trip(&bin, &list);
    a_hostile_list_changes_nothing(&bin, &list);
    a_title_bar_without_a_close_button_is_said(&list);
    gnome_extensions_turn_on_tunas(&list);
    a_sandbox_opens_no_list(&list);
    a_restored_window_shows_its_page_again_and_applies_nothing(&bin, &list);
}

const GNOME_SHELL: &str = r#"<schemalist>
  <schema id="org.gnome.shell" path="/org/gnome/shell/">
    <key name="enabled-extensions" type="as"><default>[]</default></key>
    <key name="disabled-extensions" type="as"><default>[]</default></key>
    <key name="disable-user-extensions" type="b"><default>false</default></key>
    <key name="favorite-apps" type="as"><default>[]</default></key>
  </schema>
</schemalist>"#;

fn schemas(folder: &Path) -> std::path::PathBuf {
    let dir = folder.join("schemas");
    std::fs::create_dir(&dir).unwrap();
    let tuna = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
    );
    std::fs::copy(tuna, dir.join("org.tuna.shell.gschema.xml")).unwrap();
    std::fs::write(dir.join("org.gnome.shell.gschema.xml"), GNOME_SHELL).unwrap();
    let status = std::process::Command::new("glib-compile-schemas")
        .arg("--strict")
        .arg(&dir)
        .status()
        .expect("glib-compile-schemas");
    assert!(status.success());
    dir
}

/// A list saved on a GNOME computer: what has an equivalent is turned on, and
/// nothing the list itself names is written.
fn gnome_extensions_turn_on_tunas(list: &Path) {
    let text = r#"{"format": "org.tunaos.TransferList", "version": 1,
      "apps": [{"id": "io.github.maniacx.BudsLink", "remote": "far-away", "branch": "stable"}],
      "extensions": ["ubuntu-dock@ubuntu.com", "ubuntu-appindicators@ubuntu.com",
        "caffeine@patapon.info", "gsconnect@andyholmes.github.io", "ding@rastersoft.com",
        "valent@andyholmes.ca", "BudsLink-Companion@maniacx.github.com",
        "tailscale-gnome-qs@tailscale-qs.github.io"],
      "settings": [
        {"schema": "org.gnome.shell", "key": "favorite-apps",
          "value": ["org.gnome.Maps.desktop"]},
        {"schema": "org.tuna.shell.dock", "key": "dock-position", "value": "LEFT"},
        {"schema": "org.gnome.desktop.wm.preferences", "key": "num-workspaces", "value": 4}]}"#;
    std::fs::write(list, text).unwrap();
    let dock = gio::Settings::new("org.tuna.shell.dock");
    let tray = gio::Settings::new("org.tuna.shell.tray");
    let caffeine = gio::Settings::new("org.tuna.shell.caffeine");
    let view = View::new();
    view.window.present();
    let (opening, path) = (view.clone(), list.to_owned());
    glib::spawn_future_local(async move { opening.open(path).await });
    let review = page(&view, "Review the List");
    let shown = rows(&review);
    // Two names of one equivalent, and its app: one row each.
    result(&shown, "Phone connection (Valent)");
    result(&shown, "org.tunaos.valent");
    assert!(result(&shown, "Tailscale").contains("sensitive permission"));
    assert_eq!(result(&shown, "Number of workspaces"), "4");
    assert_eq!(result(&rows(&review), "ding@rastersoft.com"), "");
    assert!(!dock.boolean("enabled") && !tray.boolean("enabled"));
    // GSConnect's equivalent needs an app from a remote this computer lacks.
    assert_eq!(
        result(&rows(&review), "org.tunaos.valent"),
        "Phone connection (Valent): needs this app, from flatpark"
    );
    leave_out(&review, "Caffeine");
    leave_out(&review, "Phone connection (Valent)");
    // Its app goes with it.
    leave_out(&review, "BudsLink");
    press(&review, "Apply");
    let results = finished(&view);
    assert_eq!(result(&results, "Dock"), "Done");
    assert_eq!(result(&results, "Tray icons"), "Done");
    assert_eq!(result(&results, "Caffeine"), "You left this out");
    // Not ticked by us, so not turned on.
    assert_eq!(result(&results, "Tailscale"), "You left this out");
    // The list's own source for it is missing, so ours is still offered.
    let budslink: Vec<&str> = results
        .iter()
        .filter(|(title, _)| title == "io.github.maniacx.BudsLink")
        .map(|(_, result)| result.as_str())
        .collect();
    assert_eq!(
        budslink,
        [
            "You left this out",
            "Not available: this computer has no app source named far-away"
        ]
    );
    assert!(
        !list.with_file_name("bin").join("log").exists(),
        "installed"
    );
    assert_eq!(
        result(&results, "ding@rastersoft.com"),
        "Not available: Tuna has no equivalent"
    );
    assert!(dock.boolean("enabled") && tray.boolean("enabled"));
    assert!(!caffeine.boolean("show-toggle"));
    assert_eq!(dock.string("dock-position"), "LEFT");
    let pinned = gio::Settings::new("org.gnome.shell").value("favorite-apps");
    assert_eq!(pinned, ["org.gnome.Maps.desktop"].to_variant());
    view.window.destroy();
}

/// The Flatpak only saves: a list given to it is not read, so nothing is applied.
fn a_sandbox_opens_no_list(list: &Path) {
    let view = View::with(None, true);
    view.window.present();
    let opened = Rc::new(Cell::new(false));
    let (opening, done, path) = (view.clone(), opened.clone(), list.to_owned());
    glib::spawn_future_local(async move {
        opening.open(path).await;
        done.set(true);
    });
    until("the list to be refused", || opened.get().then_some(()));
    let start = page(&view, "Move to a New Computer");
    let labels: Vec<_> = widgets(&start)
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk4::Button>().ok()?.label())
        .collect();
    assert!(
        !labels.iter().any(|label| label.starts_with("Open")),
        "{labels:?}"
    );
    view.window.destroy();
}

fn state(pairs: &[(&str, &str)]) -> tuna_restorable::State {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

/// A new window with `saved` put back.
fn restored(saved: &tuna_restorable::State) -> View {
    let view = View::new();
    view.window.present();
    view.restore_state(saved);
    view
}

/// Lets what was started, a file read included, finish.
fn run_for(time: Duration) {
    let start = Instant::now();
    until("the time to pass", || {
        (start.elapsed() > time).then_some(())
    });
}

fn a_restored_window_shows_its_page_again_and_applies_nothing(bin: &Path, list: &Path) {
    let _ = std::fs::remove_file(bin.join("log"));
    let interface = gio::Settings::new("org.gnome.desktop.interface");
    interface.reset("color-scheme");
    std::fs::write(
        list,
        r#"{"format": "org.tunaos.TransferList", "version": 1,
          "apps": [{"id": "org.example.One", "remote": "flathub", "branch": "stable"}],
          "settings": [{"schema": "org.gnome.desktop.interface", "key": "color-scheme",
                        "value": "prefer-dark"}]}"#,
    )
    .unwrap();
    let path = list.to_str().unwrap();

    let first = View::new();
    first.window.present();
    assert_eq!(first.saved_state(), state(&[("page", "start")]));
    let (opening, file) = (first.clone(), list.to_owned());
    glib::spawn_future_local(async move { opening.open(file).await });
    page(&first, "Review the List");
    let saved = first.saved_state();
    assert_eq!(saved, state(&[("page", "review"), ("file", path)]));

    let again = restored(&saved);
    page(&again, "Review the List");
    assert_eq!(again.saved_state(), saved);
    // Seen again, and nothing was applied.
    run_for(Duration::from_millis(500));
    page(&again, "Review the List");
    assert!(!bin.join("log").exists(), "flatpak was asked to install");
    assert!(interface.user_value("color-scheme").is_none());
    assert!(list.exists());

    // An apply, running or finished, does not come back.
    press(&page(&again, "Review the List"), "Apply");
    page(&again, "Results");
    assert_eq!(again.saved_state(), state(&[("page", "start")]));
    finished(&again);
    assert_eq!(again.saved_state(), state(&[("page", "start")]));
    interface.reset("color-scheme");
    let _ = std::fs::remove_file(bin.join("log"));

    let choosing = restored(&state(&[("page", "save")]));
    page(&choosing, "Save a List");
    assert_eq!(choosing.saved_state(), state(&[("page", "save")]));

    // A file that is gone, or that can't be read: the start page.
    let gone = list.with_file_name("gone.json");
    for file in [gone.as_path(), bin] {
        let view = restored(&state(&[
            ("page", "review"),
            ("file", file.to_str().unwrap()),
        ]));
        run_for(Duration::from_millis(500));
        page(&view, "Move to a New Computer");
        assert_eq!(view.saved_state(), state(&[("page", "start")]));
        view.window.destroy();
    }

    // A file asked for on the command line wins.
    let other = list.with_file_name("other.json");
    std::fs::copy(list, &other).unwrap();
    let view = restored(&saved);
    view.open_instead(other.clone());
    page(&view, "Review the List");
    run_for(Duration::from_millis(500));
    assert_eq!(
        view.saved_state(),
        state(&[("page", "review"), ("file", other.to_str().unwrap())])
    );
    assert!(!bin.join("log").exists(), "flatpak was asked to install");
    assert!(interface.user_value("color-scheme").is_none());

    for view in [first, again, choosing, view] {
        view.window.destroy();
    }
}

fn a_title_bar_without_a_close_button_is_said(list: &Path) {
    for (layout, shown) in [
        ("", "None: windows get no close button"),
        (":", "None: windows get no close button"),
        ("appmenu:minimize", "appmenu:minimize (no close button)"),
        ("close:", "close:"),
    ] {
        let text = format!(
            r#"{{"format": "org.tunaos.TransferList", "version": 1, "settings": [
              {{"schema": "org.gnome.desktop.wm.preferences", "key": "button-layout",
                "value": "{layout}"}}]}}"#
        );
        std::fs::write(list, text).unwrap();
        let view = View::new();
        view.window.present();
        let (opening, path) = (view.clone(), list.to_owned());
        glib::spawn_future_local(async move { opening.open(path).await });
        let rows = rows(&page(&view, "Review the List"));
        assert_eq!(result(&rows, "Title bar buttons"), shown);
        view.window.destroy();
    }
}

fn round_trip(bin: &Path, list: &Path) {
    let interface = gio::Settings::new("org.gnome.desktop.interface");
    let input = gio::Settings::new("org.gnome.desktop.input-sources");
    let wm = gio::Settings::new("org.gnome.desktop.wm.preferences");
    let sources = vec![("xkb", "us+dvorak"), ("ibus", "anthy")].to_variant();

    // The old computer.
    interface.set_string("color-scheme", "prefer-dark").unwrap();
    interface.set_double("text-scaling-factor", 1.25).unwrap();
    interface.set_int("cursor-size", 48).unwrap();
    input.set_value("sources", &sources).unwrap();
    // Not GNOME's: it can't be carried.
    wm.set_string("button-layout", "close:custom").unwrap();
    std::fs::write(
        bin.join("apps"),
        "org.example.One\tflathub\tstable\norg.example.Broken\tflathub\tstable\n\
         org.example.Mine\tmine\tbeta\norg.example.Far\tfar-away\tstable\n\
         org.example.Left\tflathub\tstable\norg.example.OldName\tflathub\tstable\norg.example.Here\tflathub\tstable\n\
         org.example.Odd\t-odd\tstable\n",
    )
    .unwrap();
    let old = View::new();
    old.window.present();
    press(
        &page(&old, "Move to a New Computer"),
        "Save a List on the Old Computer",
    );
    let choose = page(&old, "Save a List");
    let shown = rows(&choose);
    assert_eq!(result(&shown, "Light or dark style"), "Dark");
    assert_eq!(
        result(&shown, "Title bar buttons"),
        "The value is not allowed."
    );
    assert_eq!(
        result(&shown, "Apps: 1"),
        "Their names can't be saved in a list."
    );
    leave_out(&choose, "org.example.Left");
    leave_out(&choose, "Pointer size");
    press(&choose, "Save List…");
    pick(list);
    page(&old, "List Saved");
    old.window.destroy();

    let mode = std::fs::metadata(list).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let text = std::fs::read_to_string(list).unwrap();
    for left_out in ["org.example.Left", "cursor-size", "custom", "-odd"] {
        assert!(!text.contains(left_out), "{left_out} is in {text}");
    }

    // The new computer: other settings, one of the apps, no `far-away`.
    for (settings, key) in [
        (&interface, "color-scheme"),
        (&interface, "text-scaling-factor"),
        (&input, "sources"),
    ] {
        settings.reset(key);
    }
    std::fs::write(bin.join("apps"), "org.example.Here\tflathub\tstable\n").unwrap();
    let new = View::new();
    new.window.present();
    press(
        &page(&new, "Move to a New Computer"),
        "Open a List on the New Computer",
    );
    pick(list);
    let review = page(&new, "Review the List");
    assert_eq!(
        result(&rows(&review), "Keyboard layouts and input methods"),
        "English (Dvorak) (us+dvorak), anthy"
    );
    // Seen, and nothing has changed yet.
    assert!(!bin.join("log").exists());
    assert_eq!(interface.string("color-scheme"), "default");
    leave_out(&review, "Text size");
    press(&review, "Apply");
    let results = finished(&new);

    assert_eq!(interface.string("color-scheme"), "prefer-dark");
    assert_eq!(input.value("sources"), sources);
    assert!(interface.user_value("text-scaling-factor").is_none());
    assert_eq!(result(&results, "Light or dark style"), "Done");
    assert_eq!(result(&results, "Text size"), "You left this out");
    assert_eq!(result(&results, "org.example.One"), "Done");
    // One failure does not stop the rest.
    assert_eq!(
        result(&results, "org.example.Broken"),
        "Not done: No such ref"
    );
    assert_eq!(result(&results, "org.example.Mine"), "Done");
    assert_eq!(
        result(&results, "org.example.OldName"),
        "Not done: its app source installed org.example.NewName instead"
    );
    assert_eq!(
        result(&results, "org.example.Here"),
        "Done: it was already installed"
    );
    assert_eq!(
        result(&results, "org.example.Far"),
        "Not available: this computer has no app source named far-away"
    );
    let install = |scope: &str, remote: &str, app: &str| {
        format!("[install][--assumeyes][--app][{scope}][--][{remote}][{app}]\n")
    };
    assert_eq!(
        std::fs::read_to_string(bin.join("log")).unwrap(),
        install("--system", "flathub", "org.example.One//stable")
            + &install("--system", "flathub", "org.example.Broken//stable")
            + &install("--user", "mine", "org.example.Mine//beta")
            + &install("--system", "flathub", "org.example.OldName//stable")
    );

    press(&page(&new, "Results"), "Delete the List");
    assert!(!list.exists());
    new.window.destroy();
}

fn a_hostile_list_changes_nothing(bin: &Path, list: &Path) {
    let _ = std::fs::remove_file(bin.join("log"));
    let interface = gio::Settings::new("org.gnome.desktop.interface");
    let input = gio::Settings::new("org.gnome.desktop.input-sources");
    interface.reset("color-scheme");
    input.reset("sources");
    let hostile = r#"{"format": "org.tunaos.TransferList", "version": 1,
      "accounts": [
        {"provider": "owncloud", "server": "https://cloud.example.com@evil.example", "address": "sam"},
        {"provider": "owncloud", "server": "http://cloud.example.com", "address": "sam"},
        {"provider": "owncloud", "server": "https://\u0430pple.example/nc", "address": "sam"}],
      "apps": [
        {"id": "-y", "remote": "flathub", "branch": "stable"},
        {"id": "org.example.A", "remote": "https://evil.example/repo", "branch": "stable"},
        {"id": "org.example.B", "remote": "/tmp/evil.flatpakref", "branch": "stable"},
        {"id": "org.example.C", "remote": "unknown", "branch": "stable"}],
      "settings": [
        {"schema": "org.gnome.desktop.input-sources", "key": "sources", "value": [["xkb", "../../../tmp/evil"]]},
        {"schema": "org.gnome.desktop.interface", "key": "gtk-theme", "value": "<b>evil</b>"},
        {"schema": "org.gnome.desktop.interface", "key": "color-scheme", "value": "evil"}]}"#;
    let view = View::new();
    view.window.present();
    let open = |text: &str| {
        std::fs::write(list, text).unwrap();
        let (view, list) = (view.clone(), list.to_owned());
        let opened = Rc::new(Cell::new(false));
        let done = opened.clone();
        glib::spawn_future_local(async move {
            view.open(list).await;
            done.set(true);
        });
        opened
    };

    // A file that is no list of this version is not shown at all.
    for bad in [
        hostile.replace("\"version\": 1", "\"version\": 2"),
        " ".repeat(300 * 1024),
        "{}".to_owned(),
    ] {
        let opened = open(&bad);
        until("the file to be refused", || opened.get().then_some(()));
        page(&view, "Move to a New Computer");
    }

    open(hostile);
    let review = page(&view, "Review the List");
    let shown = rows(&review);
    // The real host comes first, in ASCII.
    let account = result(&shown, "sam");
    assert!(
        account.starts_with("Nextcloud at xn--pple-43d.example (shown as "),
        "{account}"
    );
    assert_eq!(
        result(&shown, "Account 1"),
        "The server address contains a user name or password."
    );
    for (title, subtitle) in &shown {
        assert!(!format!("{title}{subtitle}").contains("evil"), "{shown:?}");
    }
    press(&review, "Apply");
    let results = finished(&view);
    let refused = results
        .iter()
        .filter(|(_, result)| result.starts_with("Not available"));
    assert_eq!(refused.count(), 9, "{results:?}");
    assert!(result(&results, "sam").starts_with("Needs sign-in"));

    assert!(!bin.join("log").exists(), "flatpak was asked to install");
    assert!(input.user_value("sources").is_none());
    assert!(interface.user_value("color-scheme").is_none());
    view.window.destroy();
}
