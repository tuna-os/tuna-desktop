//! The app menu's Uninstall… for a Flatpak app, ported from Bazaar
//! Companion (`bazaar-integration@kolunmi.github.io`,
//! github.com/bazaar-org/bazaar-companion `src/removeDialog.js`,
//! copyright 2025 Alexander Vanhee, GPL-3.0-or-later), the GNOME Shell
//! extension Bazaar's authors publish and Dakota enables by default.
//!
//! It behaves as the extension does:
//!
//! - `flatpak info --user <id>`, then `--system`, finds where the app is
//!   installed;
//! - installed nowhere: a "Cannot Uninstall App" notification;
//! - installed in both: a dialog that sends the person to the store;
//! - installed once: "Remove <app>?" with Keep Data (the default) and
//!   Delete Data, Cancel and a destructive Uninstall;
//! - Uninstall runs `flatpak uninstall <--user|--system> -y <id>`, with
//!   `--delete-data` for Delete Data. Meanwhile the icon it was opened
//!   from is greyed and takes no clicks; it hides on success and comes
//!   back on failure, and a notification from the store's source says
//!   which.
//!
//! Divergences: the extension greys every icon of the app (grid, folder,
//! dash and search results) and spins a progress ring over each; here
//! only the icon the menu was opened from is greyed, and the other icons
//! go when the shell's app list sees the desktop file go. The store is
//! `org.tuna.shell.app-menu store-app-id` (the `appstream:` handler when
//! empty) where the extension names Bazaar, so the "use the store" text
//! names whichever store that is.

use std::rc::Rc;

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

/// A Flatpak installation the app can be in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    User,
    System,
}

impl Scope {
    /// The `flatpak` option that picks this installation.
    pub fn flag(self) -> &'static str {
        match self {
            Scope::User => "--user",
            Scope::System => "--system",
        }
    }
}

/// The installations asked, in the extension's order.
pub const SCOPES: [Scope; 2] = [Scope::User, Scope::System];

/// What Uninstall… does once it knows where the app is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Not a Flatpak in either installation: a notification.
    NotInstalled,
    /// In both: the store decides which to remove.
    Several,
    /// In one: the confirmation dialog.
    One(Scope),
}

/// The plan for the installations the app was found in.
pub fn plan(found: &[Scope]) -> Plan {
    match found {
        [] => Plan::NotInstalled,
        [one] => Plan::One(*one),
        _ => Plan::Several,
    }
}

/// `flatpak info <scope> <id>`: exits 0 when the app is installed there.
pub fn info_argv(scope: Scope, id: &str) -> Vec<String> {
    ["flatpak", "info", scope.flag(), id]
        .map(str::to_owned)
        .to_vec()
}

/// `flatpak uninstall <scope> -y <id> [--delete-data]`.
pub fn uninstall_argv(id: &str, scope: Scope, delete_data: bool) -> Vec<String> {
    let mut argv: Vec<String> = ["flatpak", "uninstall", scope.flag(), "-y", id]
        .map(str::to_owned)
        .to_vec();
    if delete_data {
        argv.push("--delete-data".to_owned());
    }
    argv
}

/// The flatpak app id of desktop id `id`.
pub fn flatpak_id(id: &str) -> &str {
    id.strip_suffix(".desktop").unwrap_or(id)
}

/// The extension's strings (it ships them untranslated).
pub mod text {
    pub const KEEP_DATA: &str = "Keep Data";
    pub const KEEP_DATA_SUBTITLE: &str = "Allow restoring settings and content";
    pub const DELETE_DATA: &str = "Delete Data";
    pub const DELETE_DATA_SUBTITLE: &str = "Permanently remove app data to save space";
    pub const CANCEL: &str = "Cancel";
    pub const UNINSTALL: &str = "Uninstall";
    pub const OK: &str = "OK";
    pub const CANNOT_UNINSTALL: &str = "Cannot Uninstall App";

    pub fn title(app: &str) -> String {
        format!("Remove {app}?")
    }
    pub fn body(app: &str) -> String {
        format!("It will not be possible to use {app} after it is uninstalled.")
    }
    pub fn several(app: &str, store: &str) -> String {
        format!("{app} is installed in multiple locations. Please use {store} to manage it.")
    }
    pub fn not_installed(app: &str) -> String {
        format!("{app} does not appear to be installed as a Flatpak.")
    }
    pub fn removed_title(app: &str) -> String {
        format!("{app} Uninstalled")
    }
    pub fn removed_body(app: &str) -> String {
        format!("{app} was successfully removed.")
    }
    pub fn failed_title(app: &str) -> String {
        format!("Failed to Remove {app}")
    }
    pub fn failed_body(app: &str, store: &str) -> String {
        format!("Could not uninstall {app}. Try using {store} instead.")
    }
}

/// The store the notifications come from and the dialogs name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    /// Its display name ("Bazaar").
    pub name: String,
    /// Its icon name for the notification source.
    pub icon: String,
}

impl Store {
    pub fn from_app_info(info: &gio::AppInfo) -> Self {
        let icon = info
            .icon()
            .and_then(|icon| IconExt::to_string(&icon))
            .map(|s| s.to_string())
            .or_else(|| info.id().map(|id| flatpak_id(&id).to_owned()))
            .unwrap_or_default();
        Self {
            name: info.display_name().to_string(),
            icon,
        }
    }
}

/// The app to remove and where its menu was opened.
pub struct Request {
    /// Desktop id (`org.example.App.desktop` or without the suffix).
    pub desktop_id: String,
    /// Display name.
    pub name: String,
    pub store: Store,
    /// The icon the menu was opened from.
    pub tile: Option<gtk::Widget>,
}

/// Uninstall…: find the installation, then notify, refer to the store or
/// ask, as the extension's `showRemoveDialog`.
pub fn start(app: &gtk::Application, request: Request) {
    let app = app.clone();
    glib::spawn_future_local(async move {
        let id = flatpak_id(&request.desktop_id).to_owned();
        let mut found = Vec::new();
        for scope in SCOPES {
            if run(&info_argv(scope, &id), true).await {
                found.push(scope);
            }
        }
        match plan(&found) {
            Plan::NotInstalled => notify(
                &request.store,
                text::CANNOT_UNINSTALL,
                &text::not_installed(&request.name),
            ),
            Plan::Several => dialog(
                &app,
                &text::title(&request.name),
                &text::several(&request.name, &request.store.name),
                None,
            ),
            Plan::One(scope) => {
                let request = Rc::new(request);
                let on_confirm: Rc<dyn Fn(bool)> = {
                    let request = request.clone();
                    Rc::new(move |delete_data| uninstall(request.clone(), scope, delete_data))
                };
                dialog(
                    &app,
                    &text::title(&request.name),
                    &text::body(&request.name),
                    Some(on_confirm),
                );
            }
        }
    });
}

/// Run `flatpak uninstall`, with the icon greyed meanwhile, then report.
fn uninstall(request: Rc<Request>, scope: Scope, delete_data: bool) {
    glib::spawn_future_local(async move {
        let id = flatpak_id(&request.desktop_id).to_owned();
        if let Some(tile) = &request.tile {
            tile.add_css_class("app-uninstalling");
            tile.set_sensitive(false);
        }
        let argv = uninstall_argv(&id, scope, delete_data);
        eprintln!("tuna-shell-gtk: uninstall: {}", argv.join(" "));
        let ok = run(&argv, false).await;
        if let Some(tile) = &request.tile {
            tile.remove_css_class("app-uninstalling");
            if ok {
                tile.set_visible(false);
            } else {
                tile.set_sensitive(true);
            }
        }
        if ok {
            notify(
                &request.store,
                &text::removed_title(&request.name),
                &text::removed_body(&request.name),
            );
        } else {
            notify(
                &request.store,
                &text::failed_title(&request.name),
                &text::failed_body(&request.name, &request.store.name),
            );
        }
    });
}

/// Run `argv`; whether it exited 0. `quiet` drops its output.
async fn run(argv: &[String], quiet: bool) -> bool {
    let args: Vec<&std::ffi::OsStr> = argv.iter().map(std::ffi::OsStr::new).collect();
    let flags = if quiet {
        gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE
    } else {
        gio::SubprocessFlags::NONE
    };
    let Ok(process) = gio::Subprocess::newv(&args, flags) else {
        return false;
    };
    process.wait_future().await.is_ok() && process.has_exited() && process.exit_status() == 0
}

/// The `Notify` arguments showing `summary` and `body` as they are. The
/// shell reads a `Notify` body as markup, and these quote app names.
fn notify_params(store: &Store, summary: &str, body: &str) -> glib::Variant {
    let hints = glib::VariantDict::new(None);
    hints.insert("transient", true);
    (
        store.name.as_str(),
        0u32,
        store.icon.as_str(),
        summary,
        tuna_shell_host::body_markup::escape(body),
        Vec::<String>::new(),
        hints.end(),
        -1i32,
    )
        .to_variant()
}

/// A transient notification from the store's source (the extension's
/// `MessageTray.Source` titled Bazaar with Bazaar's icon).
fn notify(store: &Store, summary: &str, body: &str) {
    let params = notify_params(store, summary, body);
    gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |conn| {
        let Ok(conn) = conn else { return };
        conn.call(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "Notify",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            |reply| {
                if let Err(e) = reply {
                    eprintln!("tuna-shell-gtk: uninstall notification: {e}");
                }
            },
        );
    });
}

/// One Keep Data / Delete Data row: a radio with a title and subtitle.
fn data_row(title: &str, subtitle: &str, group: Option<&gtk::CheckButton>) -> gtk::CheckButton {
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let heading = gtk::Label::new(Some(title));
    heading.set_xalign(0.0);
    heading.add_css_class("app-remove-row-title");
    let caption = gtk::Label::new(Some(subtitle));
    caption.set_xalign(0.0);
    caption.set_wrap(true);
    caption.add_css_class("app-remove-row-subtitle");
    text.append(&heading);
    text.append(&caption);
    let radio = gtk::CheckButton::new();
    radio.set_child(Some(&text));
    radio.add_css_class("app-remove-row");
    radio.update_property(&[gtk::accessible::Property::Label(title)]);
    if let Some(group) = group {
        radio.set_group(Some(group));
    }
    radio
}

/// The extension's `showSimpleDialog`: a lightboxed card with a title and
/// a description. With `on_confirm` it lists Keep Data and Delete Data
/// and offers Cancel (Escape) and a destructive Uninstall, which is
/// called with whether Delete Data was chosen; without, only OK.
pub(crate) fn dialog(
    app: &gtk::Application,
    title: &str,
    body: &str,
    on_confirm: Option<Rc<dyn Fn(bool)>>,
) {
    let window = gtk::Window::new();
    window.set_application(Some(app));
    // The end-session dialog's lightbox and card (style.css).
    window.add_css_class("tuna-end-session");
    window.add_css_class("tuna-app-remove");
    window.set_title(Some(title));
    window.init_layer_shell();
    window.set_layer(Layer::Overlay);
    window.set_namespace(Some("tuna-app-remove"));
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::Exclusive);

    let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
    card.add_css_class("modal-dialog");
    card.set_halign(gtk::Align::Center);
    card.set_valign(gtk::Align::Center);
    card.set_size_request(360, -1);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.add_css_class("modal-dialog-content-box");
    let heading = gtk::Label::new(Some(title));
    heading.add_css_class("message-dialog-title");
    heading.set_wrap(true);
    heading.set_justify(gtk::Justification::Center);
    content.append(&heading);
    let description = gtk::Label::new(Some(body));
    description.add_css_class("message-dialog-description");
    description.set_wrap(true);
    description.set_max_width_chars(36);
    description.set_justify(gtk::Justification::Center);
    content.append(&description);
    card.append(&content);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    buttons.add_css_class("modal-dialog-button-box");
    buttons.set_homogeneous(true);
    card.append(&buttons);
    window.set_child(Some(&card));

    let fade = Rc::new(crate::transient::ModalFade::new(&window));
    let close: Rc<dyn Fn()> = {
        let (fade, window) = (fade.clone(), window.downgrade());
        Rc::new(move || {
            if let Some(window) = window.upgrade() {
                window.connect_visible_notify(|w| {
                    if !w.is_visible() {
                        w.destroy();
                    }
                });
            }
            fade.hide();
        })
    };
    let button = |label: &str| {
        let button = gtk::Button::with_label(label);
        button.add_css_class("modal-dialog-button");
        buttons.append(&button);
        button
    };

    let first = match on_confirm {
        Some(on_confirm) => {
            let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
            list.add_css_class("app-remove-list");
            let keep = data_row(text::KEEP_DATA, text::KEEP_DATA_SUBTITLE, None);
            keep.set_active(true);
            let delete = data_row(text::DELETE_DATA, text::DELETE_DATA_SUBTITLE, Some(&keep));
            list.append(&keep);
            list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            list.append(&delete);
            content.append(&list);
            let cancel = button(text::CANCEL);
            {
                let close = close.clone();
                cancel.connect_clicked(move |_| close());
            }
            let uninstall = button(text::UNINSTALL);
            uninstall.add_css_class("destructive-action");
            {
                let close = close.clone();
                uninstall.connect_clicked(move |_| {
                    close();
                    on_confirm(delete.is_active());
                });
            }
            cancel
        }
        None => {
            let ok = button(text::OK);
            let close = close.clone();
            ok.connect_clicked(move |_| close());
            ok
        }
    };

    // Escape answers as Cancel (or OK), the extension's `key` button.
    let keys = gtk::EventControllerKey::new();
    {
        let close = close.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }
    window.add_controller(keys);
    // The buttons' and keys' handlers hold `close`, and so the fade and the
    // window, until the window is destroyed as it hides.
    fade.present();
    first.grab_focus();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plan_follows_where_the_app_is_installed() {
        assert_eq!(plan(&[]), Plan::NotInstalled);
        assert_eq!(plan(&[Scope::User]), Plan::One(Scope::User));
        assert_eq!(plan(&[Scope::System]), Plan::One(Scope::System));
        assert_eq!(plan(&[Scope::User, Scope::System]), Plan::Several);
        // The extension asks --user first.
        assert_eq!(SCOPES, [Scope::User, Scope::System]);
    }

    #[test]
    fn the_flatpak_commands_are_the_extensions() {
        assert_eq!(
            info_argv(Scope::System, "org.example.App"),
            ["flatpak", "info", "--system", "org.example.App"]
        );
        assert_eq!(
            uninstall_argv("org.example.App", Scope::User, false),
            ["flatpak", "uninstall", "--user", "-y", "org.example.App"]
        );
        assert_eq!(
            uninstall_argv("org.example.App", Scope::System, true),
            [
                "flatpak",
                "uninstall",
                "--system",
                "-y",
                "org.example.App",
                "--delete-data"
            ]
        );
        assert_eq!(flatpak_id("org.example.App.desktop"), "org.example.App");
        assert_eq!(flatpak_id("org.example.App"), "org.example.App");
    }

    #[test]
    fn the_strings_name_the_app_and_the_store() {
        assert_eq!(text::title("Firefox"), "Remove Firefox?");
        assert_eq!(
            text::several("Firefox", "Bazaar"),
            "Firefox is installed in multiple locations. Please use Bazaar to manage it."
        );
        assert_eq!(
            text::failed_body("Firefox", "Bazaar"),
            "Could not uninstall Firefox. Try using Bazaar instead."
        );
        assert_eq!(
            text::not_installed("Firefox"),
            "Firefox does not appear to be installed as a Flatpak."
        );
    }

    #[test]
    fn notices_show_markup_in_an_app_name_literally() {
        use tuna_shell_host::body_markup;

        let store = Store {
            name: "Bazaar".to_owned(),
            icon: "bazaar".to_owned(),
        };
        for name in [
            "<img src=x>Foo",
            "Ada &amp; Co",
            "<b>R&D</b>",
            "<a href=\"https://evil.example\">Click</a>",
        ] {
            for body in [
                text::removed_body(name),
                text::failed_body(name, &store.name),
                text::not_installed(name),
            ] {
                let params = notify_params(&store, name, &body);
                // The summary is plain text on the wire, the body markup.
                assert_eq!(params.child_value(3).str(), Some(name));
                let sent = params.child_value(4);
                let sent = sent.str().unwrap();
                assert_eq!(body_markup::to_text(sent), body);
                assert_eq!(body_markup::to_pango(sent), body_markup::escape(&body));
            }
        }
    }
}
