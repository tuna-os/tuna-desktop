//! Uninstalling a Flatpak app without a toolkit: where it is installed, the
//! commands, the words and the notifications. app_remove.rs asks and says
//! where all of this comes from.

use gio::prelude::*;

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

/// Run `argv`; whether it exited 0. `quiet` drops its output.
pub async fn run(argv: &[String], quiet: bool) -> bool {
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
    // Not a tuple of Rust's: the hints would go in it as `v`.
    glib::Variant::tuple_from_iter([
        store.name.to_variant(),
        0u32.to_variant(),
        store.icon.to_variant(),
        summary.to_variant(),
        tuna_shell_host::body_markup::escape(body).to_variant(),
        Vec::<String>::new().to_variant(),
        hints.end(),
        (-1i32).to_variant(),
    ])
}

/// A transient notification from the store's source (the extension's
/// `MessageTray.Source` titled Bazaar with Bazaar's icon).
pub fn notify(store: &Store, summary: &str, body: &str) {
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
                    eprintln!("{}: uninstall notification: {e}", crate::NAME);
                }
            },
        );
    });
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
                assert_eq!(params.type_().as_str(), "(susssasa{sv}i)");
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
