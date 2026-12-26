//! What the welcome offers (#3057) and when: Tuna's tour, online accounts and
//! AI agent setup, each where it is present, and the agent offer that waits
//! for Agents' preinstall (#3101). It draws nothing: `welcome` does.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;

use gio::prelude::*;

/// Dialog description.
pub const DESCRIPTION: &str = "Start with any of these, or skip them all";
/// The AI agent app, which `--setup` opens on choosing an agent.
pub const AGENTS_APP_ID: &str = "org.tunaos.Agents";
/// `org.tuna.shell`'s key: the agent offer awaits Agents' preinstall.
pub const PENDING_KEY: &str = "agent-offer-pending";
/// How often a pending offer looks for Agents.
pub const PENDING_POLL_SECONDS: u32 = 5;
/// One thing the welcome offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Tuna's tour: the desktop, Scrolling and Mosaic.
    Tour,
    /// Settings > Online Accounts.
    Accounts,
    /// `agents --setup`.
    Agent,
}

/// What this session has of the things the welcome can open.
#[derive(Clone, Copy, Debug, Default)]
pub struct Presence<'a> {
    pub tour: bool,
    pub settings: bool,
    pub agents: bool,
    pub omp: bool,
    pub flatpak: bool,
    /// `org.tuna.shell default-agent`; `None` without the key.
    pub default_agent: Option<&'a str>,
}

/// The offers to show, in order (#3057).
pub fn offers(present: Presence) -> Vec<Offer> {
    // Never over a choice already made (Initial Setup's, on Ohio).
    let agent =
        present.agents && present.omp && present.flatpak && present.default_agent == Some("");
    present
        .tour
        .then_some(Offer::Tour)
        .into_iter()
        .chain(present.settings.then_some(Offer::Accounts))
        .chain(agent.then_some(Offer::Agent))
        .collect()
}

impl Offer {
    pub fn label(self) -> &'static str {
        match self {
            Self::Tour => "Take Tour",
            Self::Accounts => "Connect Your Accounts",
            Self::Agent => "Set Up an AI Agent",
        }
    }

    /// Run the offer's program, if it has one: [`Offer::Tour`] is the
    /// dialog's to start.
    pub fn open(self) {
        let Some(command) = self.command() else {
            return;
        };
        let argv: Vec<OsString> = command.iter().map(OsString::from).collect();
        if let Err(error) = crate::default_agent::spawn(&argv) {
            eprintln!("{}: welcome: {}: {error}", crate::NAME, self.label());
        }
    }

    /// The program and arguments of an offer that runs one.
    fn command(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Tour => None,
            Self::Accounts => Some(&["gnome-control-center", "online-accounts"]),
            Self::Agent => Some(&["flatpak", "run", AGENTS_APP_ID, "--setup"]),
        }
    }
}

/// `<id>` from any application directory.
fn installed_desktop_file(id: &str) -> Option<PathBuf> {
    tuna_shell_host::apps::default_app_dirs()
        .into_iter()
        .map(|dir| dir.join(id))
        .find(|path| path.is_file())
}

/// `org.tuna.shell`'s settings, when the schema has `default-agent`.
pub fn agent_settings() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?
        .lookup(tuna_agent::SCHEMA, true)
        .filter(|schema| schema.has_key(tuna_agent::KEY))?;
    Some(gio::Settings::new(tuna_agent::SCHEMA))
}

/// Call `show` with whether the agent offer still applies (`default-agent`
/// empty): now, and on each change of the key while `settings` lives.
pub fn follow_default_agent(settings: &gio::Settings, show: impl Fn(bool) + 'static) {
    let empty = |settings: &gio::Settings| settings.string(tuna_agent::KEY).is_empty();
    let show = Rc::new(show);
    let changed = show.clone();
    settings.connect_changed(Some(tuna_agent::KEY), move |settings, _| {
        changed(empty(settings));
    });
    // Read after connecting: GSettings only reports keys read since.
    show(empty(settings));
}

/// Whether Flatpak's preinstall lists `app`: `*.preinstall` files of `dirs`,
/// a later directory's file replacing an earlier one of the same name, read
/// in name order with the last `Install=` deciding.
pub fn preinstall_lists(dirs: &[PathBuf], app: &str) -> bool {
    let mut files = BTreeMap::new();
    for entry in dirs.iter().filter_map(|dir| dir.read_dir().ok()).flatten() {
        let path = entry.ok().map(|entry| entry.path());
        if let Some(path) = path.filter(|p| p.extension().is_some_and(|e| e == "preinstall")) {
            files.insert(path.file_name().map(OsString::from), path);
        }
    }
    let group = format!("Flatpak Preinstall {app}");
    let mut listed = false;
    for path in files.values() {
        let file = glib::KeyFile::new();
        if file.load_from_file(path, glib::KeyFileFlags::NONE).is_ok() && file.has_group(&group) {
            listed = file.boolean(&group, "Install").unwrap_or(true);
        }
    }
    listed
}

/// Flatpak's `preinstall.d` directories, the administrator's last.
pub fn preinstall_dirs() -> [PathBuf; 2] {
    [
        ("FLATPAK_DATA_DIR", "/usr/share/flatpak"),
        ("FLATPAK_CONFIG_DIR", "/etc/flatpak"),
    ]
    .map(|(var, default)| {
        std::env::var_os(var)
            .map_or_else(|| PathBuf::from(default), PathBuf::from)
            .join("preinstall.d")
    })
}

/// `org.tuna.shell`'s settings, when the schema can hold a pending offer.
pub fn pending_settings() -> Option<gio::Settings> {
    agent_settings().filter(|settings| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(PENDING_KEY))
    })
}

pub fn set_pending(settings: &gio::Settings, pending: bool) {
    if let Err(error) = settings.set_boolean(PENDING_KEY, pending) {
        eprintln!("{}: {PENDING_KEY} not saved: {error}", crate::NAME);
    }
}

/// At the welcome: await Agents when it alone keeps the agent offer away and
/// it is `listed` for preinstall.
pub fn await_agent(settings: &gio::Settings, present: Presence, listed: bool) {
    let installed = Presence {
        agents: true,
        ..present
    };
    if listed && !present.agents && offers(installed).contains(&Offer::Agent) {
        set_pending(settings, true);
    }
}

/// [`await_agent`] with what this session has.
pub fn await_listed_agent(tour: bool) {
    if let Some(settings) = pending_settings() {
        let listed = preinstall_lists(&preinstall_dirs(), AGENTS_APP_ID);
        with_presence(tour, |present| await_agent(&settings, present, listed));
    }
}

/// What to do about a pending offer.
#[derive(Debug, PartialEq, Eq)]
pub enum Late {
    /// Nothing is pending.
    Done,
    /// Agents is not here yet.
    Wait,
    /// Make the offer: it is no longer pending.
    Offer,
}

pub fn settle(settings: &gio::Settings, present: Presence) -> Late {
    if !settings.boolean(PENDING_KEY) {
        return Late::Done;
    }
    let chosen = present.default_agent != Some("");
    let offered = offers(present).contains(&Offer::Agent);
    if !chosen && !offered {
        return Late::Wait;
    }
    set_pending(settings, false);
    if chosen {
        Late::Done
    } else {
        Late::Offer
    }
}

/// Call `f` with what this session has.
pub fn with_presence<T>(tour: bool, f: impl FnOnce(Presence) -> T) -> T {
    let path = crate::default_agent::launch_path();
    let on_path = |program| tuna_agent::find_on_path(program, path.as_deref()).is_some();
    let default_agent =
        agent_settings().map(|settings| settings.string(tuna_agent::KEY).to_string());
    f(Presence {
        tour,
        settings: on_path("gnome-control-center"),
        agents: installed_desktop_file(&format!("{AGENTS_APP_ID}.desktop")).is_some(),
        omp: on_path("omp"),
        flatpak: on_path("flatpak"),
        default_agent: default_agent.as_deref(),
    })
}

/// The offers this session can make.
pub fn session_offers(tour: bool) -> Vec<Offer> {
    with_presence(tour, offers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn everything() -> Presence<'static> {
        Presence {
            tour: true,
            settings: true,
            agents: true,
            omp: true,
            flatpak: true,
            default_agent: Some(""),
        }
    }

    #[test]
    fn welcome_offers_only_what_is_present() {
        use Offer::*;
        assert_eq!(offers(everything()), [Tour, Accounts, Agent]);
        assert_eq!(offers(Presence::default()), []);
        let no_settings = Presence {
            settings: false,
            ..everything()
        };
        assert_eq!(offers(no_settings), [Tour, Agent]);
    }

    #[test]
    fn welcome_offers_an_agent_only_when_none_is_chosen() {
        for present in [
            Presence {
                agents: false,
                ..everything()
            },
            Presence {
                omp: false,
                ..everything()
            },
            Presence {
                flatpak: false,
                ..everything()
            },
            Presence {
                default_agent: Some("omp"),
                ..everything()
            },
            Presence {
                default_agent: None,
                ..everything()
            },
        ] {
            assert_eq!(
                offers(present),
                [Offer::Tour, Offer::Accounts],
                "{present:?}"
            );
        }
    }

    #[test]
    fn agents_listed_for_preinstall_is_read_as_flatpak_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let (data, config) = (dir.path().join("data"), dir.path().join("config"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        let dirs = [data.clone(), config.clone()];
        let listed = || preinstall_lists(&dirs, AGENTS_APP_ID);
        assert!(!listed());
        let group = "[Flatpak Preinstall org.tunaos.Agents]\nBranch=stable\n";
        std::fs::write(data.join("ignored.conf"), group).unwrap();
        assert!(!listed());
        std::fs::write(data.join("apps.preinstall"), group).unwrap();
        assert!(listed());
        // A later file, then the administrator's of the same name, decide.
        std::fs::write(
            config.join("zz.preinstall"),
            "[Flatpak Preinstall org.tunaos.Agents]\nInstall=false\n",
        )
        .unwrap();
        assert!(!listed());
        std::fs::remove_file(config.join("zz.preinstall")).unwrap();
        std::fs::write(config.join("apps.preinstall"), "").unwrap();
        assert!(!listed());
    }

    #[test]
    fn a_late_agents_install_is_offered_exactly_once() {
        let dir = tempfile::tempdir().unwrap();
        let Some(source) = compiled_schema(dir.path()) else {
            return;
        };
        let schema = source.lookup(tuna_agent::SCHEMA, false).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        let pending = Presence {
            agents: false,
            ..everything()
        };

        // Not listed for preinstall (the person removed it, or the image
        // never had it): nothing is waited for.
        await_agent(&settings, pending, false);
        assert_eq!(settle(&settings, everything()), Late::Done);
        // Installed at first login: the dialog's own offer is the one.
        await_agent(&settings, everything(), true);
        assert_eq!(settle(&settings, everything()), Late::Done);
        // A chosen agent is never second-guessed.
        let chosen = Presence {
            default_agent: Some("omp"),
            ..pending
        };
        await_agent(&settings, chosen, true);
        assert_eq!(settle(&settings, everything()), Late::Done);

        await_agent(&settings, pending, true);
        assert_eq!(settle(&settings, pending), Late::Wait);
        assert_eq!(settle(&settings, everything()), Late::Offer);
        assert_eq!(settle(&settings, everything()), Late::Done);
        assert_eq!(settings.string(tuna_agent::KEY), "");

        // Chosen elsewhere while waiting: dropped for good.
        await_agent(&settings, pending, true);
        let chosen = Presence {
            default_agent: Some("omp"),
            ..everything()
        };
        assert_eq!(settle(&settings, chosen), Late::Done);
        assert_eq!(settle(&settings, everything()), Late::Done);
    }

    /// The shipped `org.tuna.shell` schema, compiled into `dir`.
    fn compiled_schema(dir: &std::path::Path) -> Option<gio::SettingsSchemaSource> {
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        std::fs::write(dir.join("org.tuna.shell.gschema.xml"), xml).unwrap();
        let status = std::process::Command::new("glib-compile-schemas")
            .arg(dir)
            .status();
        if !status.is_ok_and(|s| s.success()) {
            eprintln!("skipped: no glib-compile-schemas");
            return None;
        }
        Some(gio::SettingsSchemaSource::from_directory(dir, None, false).unwrap())
    }

    #[test]
    fn welcome_drops_the_agent_offer_once_one_is_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let Some(source) = compiled_schema(dir.path()) else {
            return;
        };
        let schema = source.lookup(tuna_agent::SCHEMA, false).unwrap();
        // A context of the test's own, to deliver the change signals on.
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let backend = gio::memory_settings_backend_new();
                let settings = gio::Settings::new_full(&schema, Some(&backend), None);
                let shown = Rc::new(std::cell::Cell::new(None));
                let seen = shown.clone();
                follow_default_agent(&settings, move |show| seen.set(Some(show)));
                let after = |agent: &str| {
                    settings.set_string(tuna_agent::KEY, agent).unwrap();
                    while context.iteration(false) {}
                    shown.get()
                };
                assert_eq!(shown.get(), Some(true));
                assert_eq!(after("omp"), Some(false));
                assert_eq!(after(""), Some(true));
                // Chosen between the offers being read and the dialog opening.
                after("omp");
                let late = Rc::new(std::cell::Cell::new(None));
                let seen = late.clone();
                follow_default_agent(&settings, move |show| seen.set(Some(show)));
                assert_eq!(late.get(), Some(false));
            })
            .unwrap();
    }
}
