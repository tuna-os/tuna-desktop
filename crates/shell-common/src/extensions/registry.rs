//! The extension lifecycle, free of GTK and processes: which extensions
//! should run, what happens when one fails, and which tray items are
//! superseded right now. The host ([`super::Host`]) performs the
//! [`Action`]s and reports back.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use tuna_extension::broker::Fault;
use tuna_extension::discovery::{Found, Installed, Origin};
use tuna_extension::supervisor::{Decision, RestartBudget};
use tuna_extension::tray::SupersedeRule;
use tuna_extension::Capability;

/// Where one extension is in its life this session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Not enabled (or user extensions are turned off).
    Off,
    /// Launched, waiting for hello.
    Starting,
    /// Welcomed.
    Running,
    /// Failed; restarting after the backoff.
    Restarting,
    /// The restart budget is spent: off until the next login or a
    /// manual restart.
    Failed(String),
    /// Held back after a shell crash (#1900): the crashed shell's
    /// breadcrumb named it, or the session is in safe mode. Off until a
    /// manual restart or the next login.
    Quarantined(String),
}

impl State {
    pub fn name(&self) -> &'static str {
        match self {
            State::Off => "off",
            State::Starting => "starting",
            State::Running => "running",
            State::Restarting => "restarting",
            State::Failed(_) => "failed",
            State::Quarantined(_) => "quarantined",
        }
    }

    /// Why an extension is held back for the session, if it is.
    pub fn held(&self) -> Option<&str> {
        match self {
            State::Failed(why) | State::Quarantined(why) => Some(why),
            _ => None,
        }
    }

    fn live(&self) -> bool {
        matches!(self, State::Starting | State::Running)
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub installed: Installed,
    pub enabled: bool,
    pub developing: bool,
    pub state: State,
    /// Bumped on every launch: messages from an older connection are
    /// ignored.
    pub generation: u64,
    pub budget: RestartBudget,
    /// The last failure, kept for the Extensions window.
    pub last_error: Option<String>,
}

/// Something the host must do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Launch {
        id: String,
        generation: u64,
    },
    /// Close the connection and end the process.
    Stop {
        id: String,
        generation: u64,
    },
    RestartAfter {
        id: String,
        generation: u64,
        delay: Duration,
    },
    /// Tell the user that the restart budget turned `id` off; the
    /// notice offers Restart and Details (#1924).
    Notice {
        id: String,
        title: String,
        body: String,
    },
    /// The tray's superseding rules changed.
    TrayRules(Vec<SupersedeRule>),
}

impl Action {
    /// The notice that `name`'s restart budget is spent; `reason` is its
    /// last fault.
    fn turned_off(id: &str, name: &str, reason: &str) -> Self {
        Action::Notice {
            id: id.to_owned(),
            title: format!("“{name}” was turned off"),
            body: format!(
                "The extension {reason} and kept failing. It stays off until you \
                 restart it or log in again."
            ),
        }
    }
}

/// Fixed reasons, shown in Extensions.
pub const QUARANTINE_REASON: &str = "was being shown when the shell crashed";
pub const SAFE_MODE_REASON: &str = "is held back: the shell is in safe mode after repeated crashes";

/// The user's settings (`org.tuna.shell.extensions`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub enabled: BTreeSet<String>,
    pub developing: BTreeSet<String>,
    pub disable_user_extensions: bool,
    pub revoked: BTreeMap<String, BTreeSet<Capability>>,
}

#[derive(Debug, Default)]
pub struct Registry {
    entries: BTreeMap<String, Entry>,
    next_generation: u64,
    settings: Settings,
    problems: Vec<(std::path::PathBuf, String)>,
    tray_rules: Vec<SupersedeRule>,
    /// Ids to hold back when first seen (#1900).
    quarantine: BTreeSet<String>,
    safe_mode: bool,
    /// Ids whose crash notice is still to be posted.
    blamed: BTreeSet<String>,
    safe_mode_noticed: bool,
}

impl Registry {
    pub fn entries(&self) -> &BTreeMap<String, Entry> {
        &self.entries
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.get(id)
    }

    pub fn problems(&self) -> &[(std::path::PathBuf, String)] {
        &self.problems
    }

    pub fn revoked(&self, id: &str) -> BTreeSet<Capability> {
        self.settings.revoked.get(id).cloned().unwrap_or_default()
    }

    /// Enabled by the user's settings, whether or not it is held back.
    fn selected(&self, e: &Entry) -> bool {
        e.enabled && !(self.settings.disable_user_extensions && e.installed.origin == Origin::User)
    }

    fn wanted(&self, e: &Entry) -> bool {
        self.selected(e) && e.state.held().is_none()
    }

    /// Apply a starting shell's crash recovery. Call before the first
    /// [`reconcile`](Self::reconcile), which holds back what it names
    /// as the entries are first seen.
    pub fn recover(&mut self, recovery: &super::crash_guard::Recovery) {
        self.safe_mode = recovery.safe_mode;
        self.quarantine.clone_from(&recovery.quarantined);
        self.blamed.clone_from(&recovery.blamed);
    }

    /// Apply a fresh scan and the user's settings.
    pub fn reconcile(&mut self, found: Found, settings: Settings) -> Vec<Action> {
        let mut actions = Vec::new();
        let old_revoked = std::mem::replace(&mut self.settings, settings).revoked;
        self.problems = found.problems;
        // A development session and a subsequently installed copy must
        // not share state or a budget, even when their manifests match.
        let gone: Vec<String> = self
            .entries
            .iter()
            .filter(|(id, entry)| {
                !found.extensions.contains_key(*id)
                    || entry.developing != self.settings.developing.contains(*id)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            if let Some(e) = self.entries.remove(&id) {
                if e.state.live() {
                    actions.push(Action::Stop {
                        id,
                        generation: e.generation,
                    });
                }
            }
        }
        for (id, installed) in found.extensions {
            let developing = self.settings.developing.contains(&id);
            let enabled = developing || self.settings.enabled.contains(&id);
            let is_new = !self.entries.contains_key(&id);
            let entry = self.entries.entry(id.clone()).or_insert_with(|| Entry {
                installed: installed.clone(),
                enabled,
                developing,
                state: State::Off,
                generation: 0,
                budget: RestartBudget::new(),
                last_error: None,
            });
            if is_new {
                if self.quarantine.remove(&id) {
                    entry.state = State::Quarantined(QUARANTINE_REASON.to_owned());
                } else if self.safe_mode && enabled {
                    entry.state = State::Quarantined(SAFE_MODE_REASON.to_owned());
                }
            }
            let manifest_changed = entry.installed != installed;
            entry.installed = installed;
            entry.enabled = enabled;
            let revoked_changed = old_revoked.get(&id) != self.settings.revoked.get(&id);
            let live = entry.state.live();
            let generation = entry.generation;
            let wanted = self.wanted(&self.entries[&id]);
            if live && (!wanted || manifest_changed || revoked_changed) {
                // Off, or relaunch with the new manifest or grant.
                actions.push(Action::Stop {
                    id: id.clone(),
                    generation,
                });
                self.set_state(&id, State::Off);
            }
            let entry = &self.entries[&id];
            if wanted && matches!(entry.state, State::Off) {
                actions.extend(self.launch(&id));
            } else if !wanted && matches!(entry.state, State::Restarting) {
                self.set_state(&id, State::Off);
            }
        }
        actions.extend(self.recovery_notices());
        actions.extend(self.tray_changed());
        actions
    }

    /// The notices a recovering shell owes the user, once each.
    fn recovery_notices(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        for id in std::mem::take(&mut self.blamed) {
            let name = self
                .entries
                .get(&id)
                .map_or_else(|| id.clone(), |e| e.installed.manifest.name.clone());
            actions.push(Action::Notice {
                id: id.clone(),
                title: format!("“{name}” was turned off"),
                body: "The shell crashed while showing this extension. It stays off until \
                       you log in again or restart it in Extensions."
                    .to_owned(),
            });
        }
        let held_by_safe_mode = self
            .entries
            .values()
            .any(|e| matches!(&e.state, State::Quarantined(why) if why == SAFE_MODE_REASON));
        if held_by_safe_mode && !self.safe_mode_noticed {
            self.safe_mode_noticed = true;
            actions.push(Action::Notice {
                // About every extension, so no one extension's actions.
                id: String::new(),
                title: "Extensions are turned off".to_owned(),
                body: "The shell crashed several times, so it started without extensions. \
                       You can turn them back on one at a time in Extensions."
                    .to_owned(),
            });
        }
        actions
    }

    fn set_state(&mut self, id: &str, state: State) {
        if let Some(e) = self.entries.get_mut(id) {
            e.state = state;
        }
    }

    fn launch(&mut self, id: &str) -> Vec<Action> {
        let Some(e) = self.entries.get_mut(id) else {
            return Vec::new();
        };
        self.next_generation += 1;
        e.generation = self.next_generation;
        // Settings and Setup read the manifest: on is all it has to be.
        if !e.installed.manifest.has_program() {
            e.state = State::Running;
            return Vec::new();
        }
        e.state = State::Starting;
        vec![Action::Launch {
            id: id.to_owned(),
            generation: e.generation,
        }]
    }

    fn current(&self, id: &str, generation: u64) -> bool {
        self.entries
            .get(id)
            .is_some_and(|e| e.generation == generation)
    }

    /// The extension said hello and was welcomed.
    pub fn welcomed(&mut self, id: &str, generation: u64) -> Vec<Action> {
        if !self.current(id, generation) {
            return Vec::new();
        }
        self.set_state(id, State::Running);
        self.tray_changed()
    }

    /// The connection `generation` failed (crash, hang, violation).
    pub fn failed(
        &mut self,
        id: &str,
        generation: u64,
        fault: &Fault,
        now: Instant,
    ) -> Vec<Action> {
        if !self.current(id, generation) {
            return Vec::new();
        }
        let Some(e) = self.entries.get_mut(id) else {
            return Vec::new();
        };
        if !e.state.live() {
            return Vec::new();
        }
        let reason = fault.to_string();
        e.last_error = Some(reason.clone());
        let name = e.installed.manifest.name.clone();
        let mut actions = vec![Action::Stop {
            id: id.to_owned(),
            generation,
        }];
        if e.developing {
            // Leave the lease and executable watch in place. A rebuild
            // can recover even a binary that failed to launch.
            e.state = State::Failed(reason);
            actions.extend(self.tray_changed());
            return actions;
        }
        match e.budget.failed(now) {
            Decision::RestartAfter(delay) => {
                e.state = State::Restarting;
                actions.push(Action::RestartAfter {
                    id: id.to_owned(),
                    generation,
                    delay,
                });
            }
            Decision::Disable => {
                actions.push(Action::turned_off(id, &name, &reason));
                e.state = State::Failed(reason);
            }
        }
        actions.extend(self.tray_changed());
        actions
    }

    /// A backoff elapsed.
    pub fn restart_due(&mut self, id: &str, generation: u64) -> Vec<Action> {
        let due = self
            .entries
            .get(id)
            .is_some_and(|e| e.generation == generation && matches!(e.state, State::Restarting));
        if !due {
            return Vec::new();
        }
        self.set_state(id, State::Off);
        if self.entries.get(id).is_some_and(|e| self.wanted(e)) {
            self.launch(id)
        } else {
            Vec::new()
        }
    }

    /// "Restart" in the Extensions window: a fresh budget.
    pub fn manual_restart(&mut self, id: &str) -> Vec<Action> {
        let Some(e) = self.entries.get_mut(id) else {
            return Vec::new();
        };
        e.budget.reset();
        e.last_error = None;
        self.relaunch(id)
    }

    /// A new image replaces the live process without charging or resetting
    /// its budget. A failed development process waits for this update.
    pub fn binary_updated(&mut self, id: &str) -> Vec<Action> {
        if self
            .entries
            .get(id)
            .is_some_and(|e| e.state.live() || e.developing)
        {
            return self.relaunch(id);
        }
        Vec::new()
    }

    fn relaunch(&mut self, id: &str) -> Vec<Action> {
        let e = self.entries.get_mut(id).expect("known extension");
        if e.developing {
            e.last_error = None;
        }
        let mut actions = Vec::new();
        if e.state.live() {
            actions.push(Action::Stop {
                id: id.to_owned(),
                generation: e.generation,
            });
        }
        e.state = State::Off;
        if self.entries.get(id).is_some_and(|e| self.wanted(e)) {
            actions.extend(self.launch(id));
        }
        actions.extend(self.tray_changed());
        actions
    }

    /// The whole revoked setting, for the extension broker.
    pub fn all_revoked(&self) -> &BTreeMap<String, BTreeSet<Capability>> {
        &self.settings.revoked
    }

    /// The extensions the extension broker has: enabled, and not held back
    /// after a shell crash, with a program to run. A failed one stays listed, because the broker
    /// keeps it off and would start one that is added again. One under
    /// development is never the broker's: the shell runs it.
    pub fn brokered_entries(&self) -> impl Iterator<Item = (&String, &Entry)> {
        self.entries.iter().filter(|(_, e)| {
            self.selected(e)
                && !e.developing
                && e.installed.manifest.has_program()
                && !matches!(e.state, State::Quarantined(_))
        })
    }

    /// Take each extension's state from the extension broker, which
    /// restarts them itself. `reported` is `None` for one that is neither
    /// running nor failed. The user is told of the failures of `announced`.
    pub fn follow_broker(
        &mut self,
        reported: impl Fn(&str) -> Option<State>,
        announced: &BTreeSet<String>,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        let ids: Vec<String> = self.brokered_entries().map(|(id, _)| id.clone()).collect();
        for id in ids {
            let state = match reported(&id) {
                Some(state) => state,
                None if matches!(self.entries[&id].state, State::Running | State::Failed(_)) => {
                    State::Restarting
                }
                None => continue,
            };
            if let State::Failed(reason) = &state {
                if announced.contains(&id) {
                    let name = &self.entries[&id].installed.manifest.name;
                    actions.push(Action::turned_off(&id, name, reason));
                }
            }
            self.set_state(&id, state);
        }
        actions.extend(self.tray_changed());
        actions
    }

    /// Rules of running extensions that hold `supersede-tray-items`.
    pub fn active_tray_rules(&self) -> Vec<SupersedeRule> {
        self.entries
            .values()
            .filter(|e| e.state == State::Running)
            .filter(|e| {
                e.installed
                    .manifest
                    .capabilities
                    .contains(&Capability::SupersedeTrayItems)
                    && !self
                        .settings
                        .revoked
                        .get(&e.installed.manifest.id)
                        .is_some_and(|r| r.contains(&Capability::SupersedeTrayItems))
            })
            .flat_map(|e| e.installed.manifest.supersedes_tray_items.iter().cloned())
            .collect()
    }

    fn tray_changed(&mut self) -> Vec<Action> {
        let rules = self.active_tray_rules();
        if rules == self.tray_rules {
            return Vec::new();
        }
        self.tray_rules = rules.clone();
        vec![Action::TrayRules(rules)]
    }
}

/// GNOME's `enabled-extensions` carried over once: an installed
/// extension that replaces GNOME extensions (`gnome-uuid`) is enabled
/// exactly when the user had one of them enabled; the rest keep their
/// current state.
pub fn migrate_enabled(
    current: &BTreeSet<String>,
    found: &Found,
    gnome: &[String],
) -> BTreeSet<String> {
    let mut enabled = current.clone();
    for (id, e) in &found.extensions {
        if e.manifest.gnome_uuids.is_empty() {
            continue;
        }
        if e.manifest.gnome_uuids.iter().any(|u| gnome.contains(u)) {
            enabled.insert(id.clone());
        } else {
            enabled.remove(id);
        }
    }
    enabled
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use tuna_extension::Manifest;

    fn installed(id: &str, extra: &str, origin: Origin) -> Installed {
        let text =
            format!("id = \"{id}\"\nname = \"{id}\"\nexec = \"/bin/true\"\napi = 1\n{extra}");
        let path = PathBuf::from(format!("/x/{id}.toml"));
        Installed {
            manifest: Manifest::parse(&text, Path::new(&path), true).unwrap(),
            path,
            origin,
        }
    }

    const TAILSCALE: &str = "capabilities = [\"supersede-tray-items\"]\ngnome-uuid = [\"ts@qs\"]\n[[supersedes-tray-item]]\nid = \"tailscale\"\nprocess = \"tailscale\"\n";

    fn found(list: Vec<Installed>) -> Found {
        Found {
            extensions: list
                .into_iter()
                .map(|i| (i.manifest.id.clone(), i))
                .collect(),
            problems: Vec::new(),
        }
    }

    fn enabled(ids: &[&str]) -> Settings {
        Settings {
            enabled: ids.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    fn ts() -> Found {
        found(vec![installed(
            "org.t.Tailscale",
            TAILSCALE,
            Origin::System,
        )])
    }

    #[test]
    fn follow_broker_takes_states_from_the_link() {
        let none = BTreeSet::new();
        let id = "org.t.Tailscale";
        let mut r = Registry::default();
        r.reconcile(ts(), enabled(&[id]));
        assert_eq!(r.entry(id).unwrap().state, State::Starting);
        assert!(r.follow_broker(|_| None, &none).is_empty());
        assert_eq!(r.entry(id).unwrap().state, State::Starting);
        let running = |_: &str| Some(State::Running);
        let rules = r.follow_broker(running, &none);
        assert!(matches!(&rules[..], [Action::TrayRules(rules)] if rules.len() == 1));
        assert_eq!(r.entry(id).unwrap().state, State::Running);
        // Grace, then a broker that is gone for good.
        let rules = r.follow_broker(|_| None, &none);
        assert_eq!(rules, [Action::TrayRules(Vec::new())]);
        assert_eq!(r.entry(id).unwrap().state, State::Restarting);
        r.follow_broker(|_| Some(State::Failed("is unavailable".into())), &none);
        assert_eq!(r.entry(id).unwrap().state.held(), Some("is unavailable"));
        // Failed, it is still the broker's, which may start it again.
        assert_eq!(r.brokered_entries().count(), 1);
        r.follow_broker(|_| None, &none);
        assert_eq!(r.entry(id).unwrap().state, State::Restarting);
        // A disabled extension is not the broker's.
        let mut r = Registry::default();
        r.reconcile(ts(), enabled(&[]));
        r.follow_broker(running, &none);
        assert_eq!(r.entry(id).unwrap().state, State::Off);
    }

    /// ADR 0014: the shell runs a development extension itself, also beside
    /// the extension broker.
    #[test]
    fn a_development_extension_is_not_the_brokers() {
        let (id, dev) = ("org.t.Tailscale", "org.t.Other");
        let settings = Settings {
            developing: [dev.to_owned()].into(),
            ..enabled(&[id])
        };
        let mut r = Registry::default();
        let actions = r.reconcile(two(), settings);
        let brokered: Vec<_> = r.brokered_entries().map(|(id, _)| id.as_str()).collect();
        assert_eq!(brokered, [id]);
        let generation = actions
            .iter()
            .find_map(|a| match a {
                Action::Launch { id, generation } if id == dev => Some(*generation),
                _ => None,
            })
            .unwrap();
        r.welcomed(dev, generation);
        let announced = [id.to_owned(), dev.to_owned()].into();
        for reported in [None, Some(State::Failed("is unavailable".into()))] {
            let actions = r.follow_broker(|_| reported.clone(), &announced);
            assert_eq!(r.entry(dev).unwrap().state, State::Running);
            assert!(!actions
                .iter()
                .any(|a| matches!(a, Action::Notice { id, .. } if id == dev)));
        }
        assert_eq!(r.entry(id).unwrap().state.held(), Some("is unavailable"));
    }

    fn launched(actions: &[Action]) -> Option<u64> {
        actions.iter().find_map(|a| match a {
            Action::Launch { generation, .. } => Some(*generation),
            _ => None,
        })
    }

    fn rules(actions: &[Action]) -> Option<usize> {
        actions.iter().find_map(|a| match a {
            Action::TrayRules(r) => Some(r.len()),
            _ => None,
        })
    }

    #[test]
    fn enabling_launches_and_disabling_stops() {
        let mut r = Registry::default();
        assert!(r.reconcile(ts(), Settings::default()).is_empty());
        let a = r.reconcile(ts(), enabled(&["org.t.Tailscale"]));
        let generation = launched(&a).unwrap();
        r.welcomed("org.t.Tailscale", generation);
        let a = r.reconcile(ts(), Settings::default());
        assert!(a.contains(&Action::Stop {
            id: "org.t.Tailscale".into(),
            generation
        }));
        assert_eq!(r.entry("org.t.Tailscale").unwrap().state, State::Off);
    }

    #[test]
    fn one_without_a_program_is_on_and_starts_nothing() {
        let id = "org.t.Page";
        let text = format!(
            "id = \"{id}\"\nname = \"Page\"\napi = 1\ncapabilities = [\"extend-settings\"]\n\
             [[settings-page]]\nid = \"page\"\ntitle = \"Page\"\n"
        );
        let path = PathBuf::from(format!("/x/{id}.toml"));
        let page = || {
            found(vec![Installed {
                manifest: Manifest::parse(&text, &path, true).unwrap(),
                path: path.clone(),
                origin: Origin::System,
            }])
        };
        let mut r = Registry::default();
        r.reconcile(page(), Settings::default());
        assert_eq!(r.entry(id).unwrap().state, State::Off);
        assert_eq!(launched(&r.reconcile(page(), enabled(&[id]))), None);
        assert_eq!(r.entry(id).unwrap().state, State::Running);
        assert_eq!(r.brokered_entries().count(), 0);
        r.reconcile(page(), Settings::default());
        assert_eq!(r.entry(id).unwrap().state, State::Off);
    }

    /// The owner's requirement: the Tailscale extension hides the
    /// `tailscale systray` item while it runs, and the item comes back
    /// when it is disabled or crashes.
    #[test]
    fn tray_rules_follow_running_hide_disable_and_crash() {
        let mut r = Registry::default();
        let a = r.reconcile(ts(), enabled(&["org.t.Tailscale"]));
        assert_eq!(rules(&a), None, "not superseding before hello");
        let generation = launched(&a).unwrap();
        // Hide: welcomed.
        assert_eq!(rules(&r.welcomed("org.t.Tailscale", generation)), Some(1));
        // Restore: disabled.
        assert_eq!(rules(&r.reconcile(ts(), Settings::default())), Some(0));
        // Crash: rules go at once, come back after the restart's hello.
        let a = r.reconcile(ts(), enabled(&["org.t.Tailscale"]));
        let generation = launched(&a).unwrap();
        r.welcomed("org.t.Tailscale", generation);
        let a = r.failed(
            "org.t.Tailscale",
            generation,
            &Fault::Exited("signal 11".into()),
            Instant::now(),
        );
        assert_eq!(rules(&a), Some(0));
        let next = launched(&r.restart_due("org.t.Tailscale", generation)).unwrap();
        assert_eq!(rules(&r.welcomed("org.t.Tailscale", next)), Some(1));
    }

    #[test]
    fn revoking_supersede_restores_the_tray_item() {
        let mut r = Registry::default();
        let generation = launched(&r.reconcile(ts(), enabled(&["org.t.Tailscale"]))).unwrap();
        r.welcomed("org.t.Tailscale", generation);
        let mut s = enabled(&["org.t.Tailscale"]);
        s.revoked.insert(
            "org.t.Tailscale".into(),
            [Capability::SupersedeTrayItems].into(),
        );
        let a = r.reconcile(ts(), s);
        assert_eq!(rules(&a), Some(0));
        assert!(launched(&a).is_some(), "relaunched with the reduced grant");
    }

    fn two() -> Found {
        found(vec![
            installed("org.t.Tailscale", TAILSCALE, Origin::System),
            installed("org.t.Other", "", Origin::User),
        ])
    }

    fn notices(actions: &[Action]) -> Vec<String> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Notice { title, .. } => Some(title.clone()),
                _ => None,
            })
            .collect()
    }

    /// #1900: the extension a crashed shell's breadcrumb named stays off,
    /// with one notice; the others start; Restart brings it back.
    #[test]
    fn a_quarantined_extension_is_held_back_until_restarted() {
        let mut r = Registry::default();
        r.recover(&super::super::crash_guard::Recovery {
            safe_mode: false,
            quarantined: ["org.t.Tailscale".to_owned()].into(),
            blamed: ["org.t.Tailscale".to_owned()].into(),
        });
        let a = r.reconcile(two(), enabled(&["org.t.Tailscale", "org.t.Other"]));
        let launches: Vec<_> = a
            .iter()
            .filter_map(|a| match a {
                Action::Launch { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(launches, ["org.t.Other"]);
        assert_eq!(notices(&a), ["“org.t.Tailscale” was turned off"]);
        let e = r.entry("org.t.Tailscale").unwrap();
        assert_eq!(e.state.name(), "quarantined");
        assert_eq!(e.state.held(), Some(QUARANTINE_REASON));
        // Settings churn neither launches it nor repeats the notice.
        let a = r.reconcile(two(), enabled(&["org.t.Tailscale", "org.t.Other"]));
        assert!(launched(&a).is_none() && notices(&a).is_empty());
        assert!(launched(&r.manual_restart("org.t.Tailscale")).is_some());
    }

    /// #1900: in safe mode nothing enabled starts, one notice says why,
    /// and each extension can be restarted on its own.
    #[test]
    fn safe_mode_starts_nothing_until_each_is_restarted() {
        let mut r = Registry::default();
        r.recover(&super::super::crash_guard::Recovery {
            safe_mode: true,
            ..Default::default()
        });
        // Nothing enabled: nothing held back, so nothing to say.
        assert!(notices(&r.reconcile(found(Vec::new()), Settings::default())).is_empty());
        let a = r.reconcile(two(), enabled(&["org.t.Tailscale", "org.t.Other"]));
        assert!(launched(&a).is_none());
        assert_eq!(notices(&a), ["Extensions are turned off"]);
        assert!(
            notices(&r.reconcile(two(), enabled(&["org.t.Tailscale", "org.t.Other"]))).is_empty()
        );
        let a = r.manual_restart("org.t.Other");
        assert!(launched(&a).is_some());
        assert_eq!(
            r.entry("org.t.Tailscale").unwrap().state.name(),
            "quarantined"
        );
    }

    /// An extension enabled later in a safe-mode session is the user's
    /// choice and starts.
    #[test]
    fn safe_mode_holds_back_only_what_was_enabled_at_start() {
        let mut r = Registry::default();
        r.recover(&super::super::crash_guard::Recovery {
            safe_mode: true,
            ..Default::default()
        });
        assert!(launched(&r.reconcile(two(), enabled(&["org.t.Tailscale"]))).is_none());
        assert!(
            launched(&r.reconcile(two(), enabled(&["org.t.Tailscale", "org.t.Other"]))).is_some()
        );
        assert_eq!(
            r.entry("org.t.Tailscale").unwrap().state.name(),
            "quarantined"
        );
    }

    #[test]
    fn crash_loop_turns_off_with_a_notice_until_manual_restart() {
        let mut r = Registry::default();
        let mut generation = launched(&r.reconcile(ts(), enabled(&["org.t.Tailscale"]))).unwrap();
        let now = Instant::now();
        for _ in 0..3 {
            let a = r.failed("org.t.Tailscale", generation, &Fault::MissedHeartbeat, now);
            assert!(a.iter().any(|a| matches!(a, Action::RestartAfter { .. })));
            generation = launched(&r.restart_due("org.t.Tailscale", generation)).unwrap();
        }
        let a = r.failed("org.t.Tailscale", generation, &Fault::MissedHeartbeat, now);
        assert!(a.iter().any(|a| matches!(a, Action::Notice { .. })));
        assert!(matches!(
            r.entry("org.t.Tailscale").unwrap().state,
            State::Failed(_)
        ));
        // Settings churn does not resurrect it this session.
        assert!(launched(&r.reconcile(ts(), enabled(&["org.t.Tailscale"]))).is_none());
        assert!(launched(&r.manual_restart("org.t.Tailscale")).is_some());
    }

    #[test]
    fn a_hostile_fault_makes_a_fixed_text_notice() {
        // #1656: the notice and the stored last error repeat nothing the
        // process sent, markup and newlines included.
        let hostile = "<a href=\"https://x\">Click</a>\nYour disk is full";
        let mut r = Registry::default();
        let mut generation = launched(&r.reconcile(ts(), enabled(&["org.t.Tailscale"]))).unwrap();
        let now = Instant::now();
        let fault = Fault::WrongId(hostile.into());
        for _ in 0..3 {
            r.failed("org.t.Tailscale", generation, &fault, now);
            generation = launched(&r.restart_due("org.t.Tailscale", generation)).unwrap();
        }
        let a = r.failed("org.t.Tailscale", generation, &fault, now);
        let body = a
            .iter()
            .find_map(|a| match a {
                Action::Notice { id, body, .. } => {
                    // The notice's Restart and Details act on this one.
                    assert_eq!(id, "org.t.Tailscale");
                    Some(body.clone())
                }
                _ => None,
            })
            .expect("a notice once the budget is spent");
        let last = r
            .entry("org.t.Tailscale")
            .unwrap()
            .last_error
            .clone()
            .unwrap();
        for text in [&body, &last] {
            assert!(
                !text.contains('<') && !text.contains("disk") && !text.contains("Click"),
                "{text:?}"
            );
        }
    }

    #[test]
    fn stale_generations_are_ignored() {
        let mut r = Registry::default();
        let first = launched(&r.reconcile(ts(), enabled(&["org.t.Tailscale"]))).unwrap();
        let second = launched(&r.manual_restart("org.t.Tailscale")).unwrap();
        assert!(r.welcomed("org.t.Tailscale", first).is_empty());
        assert!(r
            .failed(
                "org.t.Tailscale",
                first,
                &Fault::MissedHeartbeat,
                Instant::now()
            )
            .is_empty());
        assert_eq!(rules(&r.welcomed("org.t.Tailscale", second)), Some(1));
    }

    #[test]
    fn binary_update_restarts_only_its_owner_and_preserves_failure_history() {
        let id = "org.t.Tailscale";
        let peer = "org.t.Other";
        let mut r = Registry::default();
        let found = found(vec![
            installed(id, TAILSCALE, Origin::System),
            installed(peer, "", Origin::System),
        ]);
        r.reconcile(found, enabled(&[id, peer]));
        let peer_generation = r.entry(peer).unwrap().generation;
        let now = Instant::now();
        let first = r.entry(id).unwrap().generation;
        r.failed(id, first, &Fault::MissedHeartbeat, now);
        let second = launched(&r.restart_due(id, first)).unwrap();
        let update = r.binary_updated(id);
        let third = launched(&update).unwrap();
        assert_eq!(
            update,
            vec![
                Action::Stop {
                    id: id.into(),
                    generation: second
                },
                Action::Launch {
                    id: id.into(),
                    generation: third
                },
            ]
        );
        assert_eq!(r.entry(peer).unwrap().generation, peer_generation);
        assert!(r
            .failed(id, second, &Fault::MissedHeartbeat, now)
            .is_empty());
        assert!(r.failed(id, third, &Fault::MissedHeartbeat, now).contains(
            &Action::RestartAfter {
                id: id.into(),
                generation: third,
                delay: Duration::from_secs(2),
            }
        ));
    }

    #[test]
    fn failed_development_images_recover_on_rebuild_until_the_lease_ends() {
        let id = "org.u.Dev";
        let mut r = Registry::default();
        let settings = Settings {
            developing: [id.into()].into(),
            ..Settings::default()
        };
        let find = || found(vec![installed(id, "", Origin::User)]);
        let mut generation = launched(&r.reconcile(find(), settings)).unwrap();
        let now = Instant::now();
        for _ in 0..5 {
            assert_eq!(
                r.failed(id, generation, &Fault::MissedHeartbeat, now),
                vec![Action::Stop {
                    id: id.into(),
                    generation
                },]
            );
            generation = launched(&r.binary_updated(id)).unwrap();
        }
        assert_eq!(
            r.reconcile(Found::default(), Settings::default()),
            vec![Action::Stop {
                id: id.into(),
                generation
            },]
        );
        let new = launched(&r.reconcile(find(), enabled(&[id]))).unwrap();
        assert_ne!(new, generation);
        assert!(r
            .failed(id, generation, &Fault::MissedHeartbeat, now)
            .is_empty());
    }

    #[test]
    fn user_extensions_can_be_turned_off_wholesale() {
        let mut r = Registry::default();
        let f = || found(vec![installed("org.u.Mine", "", Origin::User)]);
        let mut s = enabled(&["org.u.Mine"]);
        s.disable_user_extensions = true;
        assert!(launched(&r.reconcile(f(), s)).is_none());
        assert!(launched(&r.reconcile(f(), enabled(&["org.u.Mine"]))).is_some());
    }

    #[test]
    fn gnome_enabled_list_migrates() {
        let f = found(vec![
            installed(
                "org.t.Tailscale",
                "gnome-uuid = [\"ts@qs\"]\n",
                Origin::System,
            ),
            installed(
                "org.t.Gsconnect",
                "gnome-uuid = [\"gsconnect@andyholmes.github.io\"]\n",
                Origin::System,
            ),
            installed("org.t.New", "", Origin::System),
        ]);
        let current: BTreeSet<String> = ["org.t.Gsconnect".into(), "org.t.New".into()].into();
        let out = migrate_enabled(&current, &f, &["ts@qs".into()]);
        assert!(out.contains("org.t.Tailscale"), "enabled in GNOME");
        assert!(!out.contains("org.t.Gsconnect"), "disabled in GNOME");
        assert!(
            out.contains("org.t.New"),
            "no GNOME counterpart keeps its state"
        );
    }
}
