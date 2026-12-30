//! The apps a parent has blocked, which the app grid, the search and the pinned apps leave out, as
//! GNOME's `parentalControlsManager.js` and libmalcontent have it. AccountsService keeps the list.
//!
//! Until it has answered no app is offered, and if it fails to, none is until it does. Where there
//! is no AccountsService, or malcontent isn't installed, every app is. This only hides: that a
//! blocked app doesn't start is up to malcontent and Flatpak.

use std::collections::{HashMap, HashSet};

use gio::prelude::*;
use tuna_shell_host::apps::{AppProvider, FilterKeys};

const ACCOUNTS: &str = "org.freedesktop.Accounts";
const ACCOUNTS_PATH: &str = "/org/freedesktop/Accounts";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const APP_FILTER: &str = "com.endlessm.ParentalControls.AppFilter";

/// What a parent allows.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Filter {
    /// AccountsService hasn't said yet.
    #[default]
    Unknown,
    /// There are no parental controls here.
    Off,
    List(List),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct List {
    /// Only what is on the list is allowed, rather than all but that.
    only: bool,
    /// Paths of programs, and types of files.
    names: HashSet<String>,
    /// Ids of Flatpak apps.
    flatpaks: HashSet<String>,
}

impl List {
    fn new(only: bool, names: Vec<String>) -> Self {
        let flatpaks = names.iter().filter_map(|name| flatpak_id(name));
        Self {
            only,
            flatpaks: flatpaks.map(str::to_owned).collect(),
            names: names.into_iter().collect(),
        }
    }

    /// `mct_app_filter_is_appinfo_allowed`: everything the app goes by has to be allowed.
    fn allows(&self, app: &Traits) -> bool {
        let named = app.program.iter().chain(&app.keys.content_types);
        let named = named.map(|name| self.names.contains(name));
        let flatpaks = app.keys.flatpaks.iter();
        let mut listed = named.chain(flatpaks.map(|id| self.flatpaks.contains(id)));
        listed.all(|listed| listed == self.only)
    }
}

/// The app in a ref like `app/org.gnome.Builder/x86_64/stable`.
fn flatpak_id(name: &str) -> Option<&str> {
    match *name.split('/').collect::<Vec<_>>() {
        ["app", id, arch, branch] if ![id, arch, branch].contains(&"") => Some(id),
        _ => None,
    }
}

/// What a list can name an app by.
#[derive(Clone, Debug, Default)]
pub struct Traits {
    /// Where its program is.
    program: Option<String>,
    keys: FilterKeys,
}

/// The traits of all apps that are offered. Looks for their programs on the disk.
pub fn traits(apps: &AppProvider) -> HashMap<String, Traits> {
    let of = |app: &tuna_shell_host::apps::AppEntry| {
        let program = app.argv.first().and_then(glib::find_program_in_path);
        // Without `..` and the like, as the list has it.
        let program = program.and_then(|path| gio::File::for_path(path).path());
        Traits {
            program: program.and_then(|path| path.into_os_string().into_string().ok()),
            keys: apps.filter_keys(&app.app_id).cloned().unwrap_or_default(),
        }
    };
    let apps = apps.apps().iter();
    apps.map(|app| (app.app_id.clone(), of(app))).collect()
}

impl Filter {
    /// Which of these apps aren't to be offered.
    pub fn blocked(&self, apps: &HashMap<String, Traits>) -> HashSet<String> {
        let blocks = |app: &Traits| match self {
            Self::Unknown => true,
            Self::Off => false,
            Self::List(list) => !list.allows(app),
        };
        let blocked = apps.iter().filter(|(_, app)| blocks(app));
        blocked.map(|(id, _)| id.clone()).collect()
    }
}

/// What AccountsService says of the user.
fn decode(reply: &glib::Variant) -> Result<Filter, String> {
    let properties = reply.child_value(0);
    let list = glib::VariantDict::new(Some(&properties)).lookup_value("AppFilter", None);
    // It leaves out what the user may not read.
    let list = list.ok_or("AccountsService doesn't tell the user's app filter")?;
    let (only, names) = list
        .get::<(bool, Vec<String>)>()
        .ok_or_else(|| format!("an app filter of the type {}", list.type_()))?;
    Ok(Filter::List(List::new(only, names)))
}

/// An error that says that there are no parental controls is an answer too.
fn failed(error: &glib::Error) -> Result<Filter, String> {
    use gio::DBusError as E;
    let none = [
        E::ServiceUnknown,
        E::NameHasNoOwner,
        E::InvalidArgs,
        E::UnknownInterface,
    ];
    let name = gio::DBusError::remote_error(error);
    let newer = name.as_deref() == Some("org.freedesktop.Accounts.User.UnknownInterface");
    if newer || none.iter().any(|kind| error.matches(*kind)) {
        return Ok(Filter::Off);
    }
    Err(error.to_string())
}

async fn read(bus: &gio::DBusConnection) -> Result<Filter, String> {
    let call = |path: &str, interface, method, args: glib::Variant, reply| {
        let reply = glib::VariantTy::new(reply).ok();
        let none = gio::DBusCallFlags::NONE;
        bus.call_future(
            Some(ACCOUNTS),
            path,
            interface,
            method,
            Some(&args),
            reply,
            none,
            -1,
        )
    };
    let user = i64::from(rustix::process::getuid().as_raw());
    let user = call(
        ACCOUNTS_PATH,
        ACCOUNTS,
        "FindUserById",
        (user,).to_variant(),
        "(o)",
    );
    let user = match user.await {
        Ok(user) => user.child_value(0),
        Err(e) => return failed(&e),
    };
    let user = user.str().unwrap_or_default();
    let all = call(
        user,
        PROPERTIES,
        "GetAll",
        (APP_FILTER,).to_variant(),
        "(a{sv})",
    );
    match all.await {
        Ok(reply) => decode(&reply),
        Err(e) => failed(&e),
    }
}

/// Says what a parent allows, now and after each change. What was said last holds while
/// AccountsService can't answer, which is asked again then.
pub fn watch(apply: impl Fn(Filter) + 'static) {
    glib::spawn_future_local(async move {
        let bus = match gio::bus_get_future(gio::BusType::System).await {
            Ok(bus) => bus,
            Err(e) => {
                eprintln!("runa-tuna: no parental controls without a system bus: {e}");
                return apply(Filter::Off);
            }
        };
        let (ask, asked) = async_channel::unbounded();
        // Before the first question, so that no change is missed.
        let changes = ask.clone();
        let _changes = bus.subscribe_to_signal(
            Some(ACCOUNTS),
            Some(PROPERTIES),
            Some("PropertiesChanged"),
            None,
            Some(APP_FILTER),
            gio::DBusSignalFlags::NONE,
            move |_| _ = changes.try_send(()),
        );
        crate::shared::bus_names::watch_name(&bus, ACCOUNTS, move |owned| {
            if owned {
                _ = ask.try_send(());
            }
        });
        let mut failures = 0;
        loop {
            while asked.try_recv().is_ok() {}
            match read(&bus).await {
                Ok(filter) => {
                    failures = 0;
                    apply(filter);
                    if asked.recv().await.is_err() {
                        return;
                    }
                }
                Err(e) => {
                    if failures == 0 {
                        eprintln!("runa-tuna: parental controls: {e}");
                    }
                    let later = crate::malcontent::next_retry(&mut failures);
                    _ = glib::future_with_timeout(later, asked.recv()).await;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(program: &str, types: &[&str], flatpaks: &[&str]) -> Traits {
        let owned = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
        Traits {
            program: (!program.is_empty()).then(|| program.to_owned()),
            keys: FilterKeys {
                content_types: owned(types),
                flatpaks: owned(flatpaks),
            },
        }
    }

    fn list(only: bool, names: &[&str]) -> Filter {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        let list = (only, names).to_variant();
        let properties = glib::VariantDict::new(None);
        properties.insert_value("AppFilter", &list);
        decode(&glib::Variant::tuple_from_iter([properties.end()])).unwrap()
    }

    fn blocked(filter: &Filter) -> Vec<String> {
        let apps = [
            ("game", app("/usr/bin/game", &[], &[])),
            ("web", app("/usr/bin/web", &["text/html"], &[])),
            (
                "chess",
                app(
                    "/usr/bin/flatpak",
                    &[],
                    &["org.gnome.Chess", "org.old.Chess"],
                ),
            ),
            ("gone", app("", &[], &[])),
        ];
        let apps = apps.map(|(id, app)| (id.to_owned(), app)).into();
        let mut blocked: Vec<_> = filter.blocked(&apps).into_iter().collect();
        blocked.sort();
        blocked
    }

    #[test]
    fn a_list_blocks_programs_types_and_flatpaks_under_any_of_their_names() {
        assert!(blocked(&list(false, &[])).is_empty());
        assert_eq!(blocked(&list(false, &["/usr/bin/game"])), ["game"]);
        assert_eq!(blocked(&list(false, &["text/html"])), ["web"]);
        for id in ["org.gnome.Chess", "org.old.Chess"] {
            let entry = format!("app/{id}/x86_64/stable");
            assert_eq!(blocked(&list(false, &[&entry])), ["chess"]);
        }
        // None of these is the app's.
        for other in [
            "org.gnome.Chess",
            "app/org.gnome.Chess",
            "app/org.gnome.Chess//stable",
            "app/org.gnome.Chess.Extra/x86_64/stable",
            "runtime/org.gnome.Chess/x86_64/stable",
            "game",
        ] {
            assert!(blocked(&list(false, &[other])).is_empty(), "{other}");
        }
    }

    #[test]
    fn a_list_of_what_is_allowed_blocks_the_rest() {
        assert_eq!(
            blocked(&list(true, &["/usr/bin/game"])),
            ["chess", "web"],
            "an app no list can name is left alone, as in GNOME"
        );
        let web = ["/usr/bin/web", "text/html"];
        assert_eq!(blocked(&list(true, &web)), ["chess", "game"]);
        assert_eq!(
            blocked(&list(true, &web[..1])),
            ["chess", "game", "web"],
            "all it goes by has to be on it"
        );
    }

    #[test]
    fn nothing_is_offered_before_the_answer_and_everything_without_controls() {
        assert_eq!(blocked(&Filter::default()).len(), 4);
        assert!(blocked(&Filter::Off).is_empty());
    }

    #[test]
    fn a_missing_service_or_interface_is_off_and_a_failure_is_not() {
        let error = |kind| glib::Error::new(kind, "");
        for kind in [
            gio::DBusError::ServiceUnknown,
            gio::DBusError::NameHasNoOwner,
            gio::DBusError::InvalidArgs,
        ] {
            assert_eq!(failed(&error(kind)), Ok(Filter::Off));
        }
        let newer = "org.freedesktop.Accounts.User.UnknownInterface";
        assert_eq!(
            failed(&gio::DBusError::new_for_dbus_error(newer, "")),
            Ok(Filter::Off)
        );
        for kind in [
            gio::DBusError::AccessDenied,
            gio::DBusError::NoReply,
            gio::DBusError::UnknownMethod,
        ] {
            assert!(failed(&error(kind)).is_err());
        }
    }

    #[test]
    fn a_filter_the_user_may_not_read_or_of_another_type_is_a_failure() {
        let empty = glib::VariantDict::new(None);
        assert!(decode(&glib::Variant::tuple_from_iter([empty.end()])).is_err());
        let odd = glib::VariantDict::new(None);
        odd.insert_value("AppFilter", &"all".to_variant());
        assert!(decode(&glib::Variant::tuple_from_iter([odd.end()])).is_err());
    }
}
