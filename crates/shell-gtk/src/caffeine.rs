//! Caffeine: a built-in Quick Settings toggle that keeps the session awake.
//!
//! Dakota (Bluefin) enabled the Caffeine GNOME Shell extension by default
//! (`caffeine@patapon.info`, eonpatapon/gnome-shell-extension-caffeine,
//! GPL-2.0-or-later). Tuna Desktop runs no GNOME Shell extensions, so the
//! behaviour is ported here as native shell behaviour. The code is written
//! fresh in Rust; the behaviour (toggle, timer presets, restore, indicator
//! modes, notifications and the keys behind them) follows Caffeine v61.
//!
//! While on, the shell holds one `org.gnome.SessionManager.Inhibit` with
//! the suspend and idle flags. Tuna's compositor serves that name
//! (`crates/compositor/src/session_manager.rs`); its idle lock, blanking
//! and ext-idle-notify honour the idle flag, and gnome-settings-daemon's
//! power plugin reads `InhibitedActions` for automatic suspend. The
//! compositor drops an inhibitor when its caller leaves the bus, so a shell
//! crash cannot leave the session awake forever; with `restore-state` the
//! restarted shell takes it again.
//!
//! Settings live in `org.tuna.shell.caffeine`. Its keys mirror Caffeine's
//! (`show-toggle`, `user-enabled`, `restore-state`, `countdown-timer`,
//! `duration-timer-list`, `show-indicator`, `show-notifications`,
//! `show-timer`) with the same names and types, and a one-shot migration
//! copies a Dakota user's values from `/org/gnome/shell/extensions/caffeine/`
//! the first time the shell starts ([`migration_values`]). The toggle shows
//! only with `show-toggle`, off by default because GNOME Shell 51 has no
//! such toggle; Ohio turns it on, as Dakota enabled the extension.
//!
//! Not ported: Caffeine's app triggers (`inhibit-apps`), fullscreen and
//! MPRIS auto-enable, Night Light and screen-blank control, the indicator
//! position and the keyboard shortcut. The countdown shows in the toggle's
//! subtitle, not as a label beside the panel icon.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio::prelude::*;

use crate::bus_names::{self, WatchBus};

pub const TITLE: &str = "Caffeine";
pub const MENU_TITLE: &str = "Caffeine Timer";
pub const ICON_ON: &str = "my-caffeine-on-symbolic";
pub const ICON_OFF: &str = "my-caffeine-off-symbolic";
pub const SCHEMA: &str = "org.tuna.shell.caffeine";
/// Where Caffeine kept its settings (`org.gnome.shell.extensions.caffeine`).
pub const LEGACY_PATH: &str = "/org/gnome/shell/extensions/caffeine/";

pub const SM_NAME: &str = "org.gnome.SessionManager";
pub const SM_PATH: &str = "/org/gnome/SessionManager";
pub const SM_IFACE: &str = "org.gnome.SessionManager";
/// `GSM_INHIBITOR_FLAG_SUSPEND | GSM_INHIBITOR_FLAG_IDLE`, as Caffeine asks.
pub const INHIBIT_FLAGS: u32 = 4 | 8;
pub const APP_ID: &str = "org.tuna.Shell";
pub const REASON: &str = "Caffeine is on";
pub const CALL_TIMEOUT_MS: i32 = 2000;

/// `show-indicator`: when the panel shows the Caffeine icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShowIndicator {
    OnlyActive,
    Always,
    Never,
}

impl ShowIndicator {
    pub fn parse(value: &str) -> Self {
        match value {
            "always" => Self::Always,
            "never" => Self::Never,
            _ => Self::OnlyActive,
        }
    }

    pub fn visible(self, on: bool) -> bool {
        match self {
            Self::OnlyActive => on,
            Self::Always => true,
            Self::Never => false,
        }
    }
}

/// The seam to `org.gnome.SessionManager`: hold or release the inhibitor.
pub trait Inhibitor {
    fn set_held(&self, held: bool);
}

/// Caffeine's state: on or off, the chosen countdown and what is left of
/// it. Every change of `on` goes through [`Core::set_on`], which is the
/// only place the inhibitor is taken or released.
pub struct Core<I: Inhibitor> {
    inhibitor: I,
    on: bool,
    /// `countdown-timer`: seconds, 0 for no timer ("Infinite").
    duration: u32,
    remaining: Option<u32>,
}

impl<I: Inhibitor> Core<I> {
    pub fn new(inhibitor: I, duration: u32) -> Self {
        Self {
            inhibitor,
            on: false,
            duration,
            remaining: None,
        }
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn remaining(&self) -> Option<u32> {
        self.remaining
    }

    pub fn duration(&self) -> u32 {
        self.duration
    }

    /// Turn Caffeine on or off; true when the state changed. Turning it
    /// on starts the countdown when one is chosen.
    pub fn set_on(&mut self, on: bool) -> bool {
        if on == self.on {
            return false;
        }
        self.on = on;
        self.inhibitor.set_held(on);
        self.remaining = if on && self.duration > 0 {
            Some(self.duration)
        } else {
            None
        };
        true
    }

    /// `countdown-timer` changed. While on, the countdown restarts from
    /// the new value (Caffeine's `changed::countdown-timer` handler).
    pub fn set_duration(&mut self, seconds: u32) {
        self.duration = seconds;
        if self.on {
            self.remaining = (seconds > 0).then_some(seconds);
        }
    }

    /// A timer preset was picked from the menu: remember it and turn
    /// Caffeine on, restarting the countdown (`timer-clicked`).
    pub fn choose(&mut self, seconds: u32) {
        self.duration = seconds;
        if self.on {
            self.remaining = (seconds > 0).then_some(seconds);
        } else {
            self.set_on(true);
        }
    }

    /// One second passed; true when the countdown ran out and turned
    /// Caffeine off.
    pub fn tick(&mut self) -> bool {
        match self.remaining {
            Some(left) if left > 1 => {
                self.remaining = Some(left - 1);
                false
            }
            Some(_) => {
                self.set_on(false);
                true
            }
            None => false,
        }
    }

    /// Shell start: with `restore-state`, a session that had Caffeine on
    /// gets it back.
    pub fn restore(&mut self, user_enabled: bool, restore_state: bool) -> bool {
        user_enabled && restore_state && self.set_on(true)
    }

    /// The toggle's subtitle: the countdown while one runs (`show-timer`),
    /// else the chosen duration while off.
    pub fn subtitle(&self, show_timer: bool) -> Option<String> {
        match (self.on, self.remaining) {
            (true, Some(left)) if show_timer => Some(clock(left)),
            (true, _) => None,
            (false, _) => (self.duration > 0).then(|| duration_label(self.duration)),
        }
    }
}

/// `HH:MM:SS`, or `MM:SS` under an hour (Caffeine's `_printTimer`).
pub fn clock(seconds: u32) -> String {
    let (h, m, s) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// A preset's menu label: "1 hour 30 minutes", "15 minutes", "Infinite".
/// A preset under a minute has no label and is left out, as in Caffeine.
pub fn duration_label(seconds: u32) -> String {
    if seconds == 0 {
        return "Infinite".into();
    }
    let (h, m) = (seconds / 3600, seconds % 3600 / 60);
    let mut parts = Vec::new();
    match h {
        0 => {}
        1 => parts.push("1 hour".to_owned()),
        h => parts.push(format!("{h} hours")),
    }
    match m {
        0 => {}
        1 => parts.push("1 minute".to_owned()),
        m => parts.push(format!("{m} minutes")),
    }
    parts.join(" ")
}

/// The menu's presets: `duration-timer-list` without sub-minute entries,
/// then "Infinite" (0).
pub fn presets(list: &[i32]) -> Vec<u32> {
    list.iter()
        .filter_map(|&s| u32::try_from(s).ok())
        .filter(|&s| s >= 60)
        .chain(std::iter::once(0))
        .collect()
}

/// The keys the migration copies, with their GVariant types.
pub const MIGRATED_KEYS: [(&str, &str); 8] = [
    ("show-toggle", "b"),
    ("user-enabled", "b"),
    ("restore-state", "b"),
    ("countdown-timer", "i"),
    ("duration-timer-list", "ai"),
    ("show-indicator", "s"),
    ("show-notifications", "b"),
    ("show-timer", "b"),
];

/// The values to copy from Caffeine's settings, given the output of
/// `dconf dump /org/gnome/shell/extensions/caffeine/`: each known key the
/// user set, parsed as its type. Unknown keys, other groups and values
/// that do not parse are skipped. `show-indicator` was an enum, which
/// dconf stores as its nick string; only the three nicks are taken.
pub fn migration_values(dump: &str) -> Vec<(&'static str, glib::Variant)> {
    let mut in_root = false;
    let mut out = Vec::new();
    for line in dump.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_root = line == "[/]";
            continue;
        }
        if !in_root {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Some(&(name, ty)) = MIGRATED_KEYS.iter().find(|(k, _)| *k == key.trim()) else {
            continue;
        };
        let Ok(variant) = glib::Variant::parse(glib::VariantTy::new(ty).ok(), value.trim()) else {
            continue;
        };
        if name == "show-indicator"
            && !matches!(variant.str(), Some("only-active" | "always" | "never"))
        {
            continue;
        }
        out.push((name, variant));
    }
    out
}

/// Copy Caffeine's settings into `settings` once: when `migrated` is
/// false, read Caffeine's dconf path off the main loop and copy what the
/// user set, then mark it done. A failed `dconf` run is retried at the
/// next start.
pub fn migrate(settings: &gio::Settings, after: impl FnOnce() + 'static) {
    if settings.boolean("migrated") {
        after();
        return;
    }
    let launched = gio::Subprocess::newv(
        &[
            std::ffi::OsStr::new("dconf"),
            std::ffi::OsStr::new("dump"),
            std::ffi::OsStr::new(LEGACY_PATH),
        ],
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    );
    let Ok(process) = launched else {
        after();
        return;
    };
    let settings = settings.clone();
    let finished = process.clone();
    process.communicate_utf8_async(None, gio::Cancellable::NONE, move |result| {
        if let (Ok((Some(dump), _)), true) = (result, finished.is_successful()) {
            for (key, value) in migration_values(&dump) {
                if let Err(e) = settings.set_value(key, &value) {
                    eprintln!("tuna-shell-gtk: caffeine: migrating {key}: {e}");
                }
            }
            let _ = settings.set_boolean("migrated", true);
        }
        after();
    });
}

/// The inhibitor on the session bus. The wanted state is reconciled with
/// at most one call in flight, so a quick off/on cannot leak a cookie; a
/// SessionManager that leaves and returns forgets the old cookie (its
/// inhibitors went with it) and gets a fresh one while wanted.
#[derive(Clone, Default)]
pub struct DbusInhibitor(Rc<DbusState>);

#[derive(Default)]
struct DbusState {
    conn: RefCell<Option<gio::DBusConnection>>,
    present: Cell<bool>,
    want: Cell<bool>,
    cookie: Cell<Option<u32>>,
    busy: Cell<bool>,
}

impl DbusInhibitor {
    pub fn new() -> Self {
        let this = Self::default();
        {
            let state = Rc::downgrade(&this.0);
            gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |conn| {
                let (Some(state), Ok(conn)) = (state.upgrade(), conn) else {
                    return;
                };
                *state.conn.borrow_mut() = Some(conn);
                DbusInhibitor(state).reconcile();
            });
        }
        let appeared = Rc::downgrade(&this.0);
        let vanished = Rc::downgrade(&this.0);
        let _ = bus_names::bus_watch_name(
            WatchBus::Type(gio::BusType::Session),
            SM_NAME,
            gio::BusNameWatcherFlags::NONE,
            move || {
                if let Some(state) = appeared.upgrade() {
                    state.present.set(true);
                    state.cookie.set(None);
                    DbusInhibitor(state).reconcile();
                }
            },
            move || {
                if let Some(state) = vanished.upgrade() {
                    state.present.set(false);
                    state.cookie.set(None);
                }
            },
        );
        this
    }

    fn reconcile(&self) {
        let state = &self.0;
        if state.busy.get() || !state.present.get() {
            return;
        }
        let Some(conn) = state.conn.borrow().clone() else {
            return;
        };
        let (method, args) = match (state.want.get(), state.cookie.get()) {
            (true, None) => (
                "Inhibit",
                (APP_ID, 0u32, REASON, INHIBIT_FLAGS).to_variant(),
            ),
            (false, Some(cookie)) => ("Uninhibit", (cookie,).to_variant()),
            _ => return,
        };
        state.busy.set(true);
        let weak = Rc::downgrade(state);
        conn.call(
            Some(SM_NAME),
            SM_PATH,
            SM_IFACE,
            method,
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
            gio::Cancellable::NONE,
            move |reply| {
                let Some(state) = weak.upgrade() else {
                    return;
                };
                state.busy.set(false);
                match (method, reply) {
                    ("Inhibit", Ok(reply)) => {
                        state.cookie.set(reply.get::<(u32,)>().map(|(c,)| c));
                    }
                    ("Uninhibit", _) => state.cookie.set(None),
                    (_, Err(e)) => {
                        // Not retried in a loop: the next toggle or the
                        // manager's return tries again.
                        eprintln!("tuna-shell-gtk: caffeine: {method} failed: {e}");
                        return;
                    }
                    _ => {}
                }
                DbusInhibitor(state).reconcile();
            },
        );
    }
}

impl Inhibitor for DbusInhibitor {
    fn set_held(&self, held: bool) {
        self.0.want.set(held);
        self.reconcile();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records every hold and release.
    #[derive(Clone, Default)]
    struct Fake(Rc<RefCell<Vec<bool>>>);

    impl Inhibitor for Fake {
        fn set_held(&self, held: bool) {
            self.0.borrow_mut().push(held);
        }
    }

    fn core(duration: u32) -> (Core<Fake>, Rc<RefCell<Vec<bool>>>) {
        let fake = Fake::default();
        let calls = fake.0.clone();
        (Core::new(fake, duration), calls)
    }

    #[test]
    fn caffeine_toggle_holds_and_releases_the_inhibitor_once() {
        let (mut c, calls) = core(0);
        assert!(c.set_on(true));
        assert!(!c.set_on(true), "a repeated on is no change");
        assert!(c.is_on());
        assert!(c.set_on(false));
        assert!(!c.set_on(false));
        assert_eq!(*calls.borrow(), vec![true, false]);
    }

    #[test]
    fn caffeine_infinite_has_no_countdown() {
        let (mut c, calls) = core(0);
        c.set_on(true);
        assert_eq!(c.remaining(), None);
        for _ in 0..10_000 {
            assert!(!c.tick());
        }
        assert!(c.is_on());
        assert_eq!(*calls.borrow(), vec![true]);
        assert_eq!(c.subtitle(true), None);
    }

    #[test]
    fn caffeine_timer_expiry_turns_it_off_and_releases() {
        let (mut c, calls) = core(3);
        c.set_on(true);
        assert_eq!(c.remaining(), Some(3));
        assert_eq!(c.subtitle(true).as_deref(), Some("00:03"));
        assert_eq!(c.subtitle(false), None, "show-timer off hides it");
        assert!(!c.tick());
        assert!(!c.tick());
        assert!(c.tick(), "the third second runs out");
        assert!(!c.is_on());
        assert_eq!(c.remaining(), None);
        assert_eq!(*calls.borrow(), vec![true, false]);
    }

    #[test]
    fn caffeine_choosing_a_preset_turns_on_or_restarts() {
        let (mut c, calls) = core(0);
        c.choose(900);
        assert!(c.is_on());
        assert_eq!(c.remaining(), Some(900));
        c.tick();
        c.choose(1800);
        assert_eq!(c.remaining(), Some(1800), "restarted, not re-held");
        c.choose(0);
        assert_eq!(c.remaining(), None);
        assert!(c.is_on());
        assert_eq!(*calls.borrow(), vec![true]);
    }

    #[test]
    fn caffeine_duration_change_restarts_only_while_on() {
        let (mut c, _) = core(60);
        c.set_duration(120);
        assert_eq!(c.remaining(), None);
        assert_eq!(c.subtitle(true).as_deref(), Some("2 minutes"));
        c.set_on(true);
        c.tick();
        c.set_duration(3600);
        assert_eq!(c.remaining(), Some(3600));
        assert_eq!(c.subtitle(true).as_deref(), Some("01:00:00"));
    }

    #[test]
    fn caffeine_restore_state_needs_both_keys() {
        for (enabled, restore, on) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
            (false, false, false),
        ] {
            let (mut c, calls) = core(0);
            assert_eq!(c.restore(enabled, restore), on);
            assert_eq!(c.is_on(), on);
            assert_eq!(calls.borrow().len(), usize::from(on));
        }
    }

    #[test]
    fn caffeine_labels_and_presets_follow_caffeine() {
        assert_eq!(duration_label(0), "Infinite");
        assert_eq!(duration_label(900), "15 minutes");
        assert_eq!(duration_label(3600), "1 hour");
        assert_eq!(duration_label(5460), "1 hour 31 minutes");
        assert_eq!(duration_label(7260), "2 hours 1 minute");
        assert_eq!(clock(59), "00:59");
        assert_eq!(clock(3661), "01:01:01");
        assert_eq!(presets(&[900, 1800, 3600]), vec![900, 1800, 3600, 0]);
        assert_eq!(presets(&[30, -5, 120]), vec![120, 0]);
    }

    #[test]
    fn caffeine_show_indicator_modes() {
        assert!(ShowIndicator::parse("only-active").visible(true));
        assert!(!ShowIndicator::parse("only-active").visible(false));
        assert!(ShowIndicator::parse("always").visible(false));
        assert!(!ShowIndicator::parse("never").visible(true));
        assert_eq!(ShowIndicator::parse("bogus"), ShowIndicator::OnlyActive);
    }

    #[test]
    fn caffeine_migration_copies_known_keys_with_their_types() {
        // A Dakota user's `dconf dump /org/gnome/shell/extensions/caffeine/`.
        let dump = "[/]\n\
            cli-toggle=false\n\
            countdown-timer=1800\n\
            duration-timer-list=[600, 2700, 7200]\n\
            indicator-position-max=3\n\
            restore-state=true\n\
            show-indicator='always'\n\
            show-notifications=false\n\
            show-timer=true\n\
            show-toggle=false\n\
            user-enabled=true\n\
            \n\
            [sub]\n\
            user-enabled=false\n";
        let values: Vec<(&str, String)> = migration_values(dump)
            .into_iter()
            .map(|(k, v)| (k, v.print(false).to_string()))
            .collect();
        assert_eq!(
            values,
            vec![
                ("countdown-timer", "1800".into()),
                ("duration-timer-list", "[600, 2700, 7200]".into()),
                ("restore-state", "true".into()),
                ("show-indicator", "'always'".into()),
                ("show-notifications", "false".into()),
                ("show-timer", "true".into()),
                ("show-toggle", "false".into()),
                ("user-enabled", "true".into()),
            ]
        );
    }

    #[test]
    fn caffeine_migration_skips_bad_values_and_empty_dumps() {
        assert!(migration_values("").is_empty());
        let dump = "[/]\ncountdown-timer='soon'\nshow-indicator='sometimes'\nuser-enabled=1\n";
        assert!(migration_values(dump).is_empty());
    }
}
