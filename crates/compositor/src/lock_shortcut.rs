//! The keys that lock the session, which the compositor does itself: GNOME's
//! `org.gnome.settings-daemon.plugins.media-keys` `screensaver` and
//! `screensaver-static`, followed as the shell and gsd-media-keys follow them.
//!
//! The shell (or gsd-media-keys through it) still grabs these keys, so where
//! they apply and who wins a clash stays its choice. A press that fires such a
//! grab, or that nobody grabbed, locks at once instead of being reported
//! ([`crate::windows::WindowManager::set_lock_keys`]).
//!
//! The mechanics are `lockdown_settings.rs`'s: the native `Settings` live on
//! one owned GLib thread, and each read arrives on a channel the tick drains
//! without waiting. Without a session bus nothing is read, and the shell's
//! own handling of the key remains.
use crate::wake::Wake;
use gio::{glib, prelude::*};
use smithay::input::keyboard::xkb;
use std::sync::mpsc;

const SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const KEYS: [&str; 2] = ["screensaver", "screensaver-static"];
/// GNOME's default, for a system without the schema.
const DEFAULT: &str = "<Super>l";

/// A key as the grabs name it: its keysym and `MOD_*` bits.
pub(crate) type LockKey = (u32, u32);

/// Opens the settings on the worker thread.
type Factory = Box<dyn FnOnce() -> Option<gio::Settings> + Send>;

pub(crate) struct LockShortcut {
    reads: mpsc::Receiver<Vec<LockKey>>,
    context: glib::MainContext,
    loop_: glib::MainLoop,
}

fn open_installed() -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    Some(gio::Settings::new_full(
        &schema,
        None::<&gio::SettingsBackend>,
        None,
    ))
}

/// The keys the user chose, none of them if the setting is empty.
fn read(settings: &gio::Settings) -> Vec<LockKey> {
    let schema = settings.settings_schema();
    let has = |key: &&str| {
        schema.as_ref().is_some_and(|schema| {
            schema.has_key(key) && schema.key(key).value_type().as_str() == "as"
        })
    };
    KEYS.iter()
        .filter(|key| has(key))
        .flat_map(|key| settings.strv(key))
        .filter_map(|accelerator| parse(&accelerator))
        .collect()
}

/// The keysym and modifiers the shell grabs for `accelerator`; `None` for
/// what it does not grab, never a chord with less than what is written.
fn parse(accelerator: &str) -> Option<LockKey> {
    use tuna_shell_control::{MOD_ALT, MOD_CTRL, MOD_LOGO, MOD_SHIFT};
    let mut name = accelerator.trim();
    let mut mods = 0;
    while let Some(after) = name.strip_prefix('<') {
        let (token, rest) = after.split_once('>')?;
        mods |= match token.to_ascii_lowercase().as_str() {
            "shift" => MOD_SHIFT,
            "control" | "ctrl" | "primary" => MOD_CTRL,
            "alt" | "mod1" | "meta" => MOD_ALT,
            "super" | "mod4" | "hyper" => MOD_LOGO,
            _ => return None,
        };
        name = rest;
    }
    if name.is_empty() || name.contains('\0') {
        return None;
    }
    // GDK, which the shell asks first, also knows XF86's names without XF86.
    let keysym = [name, &format!("XF86{name}")]
        .into_iter()
        .map(|name| xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS).raw())
        .find(|keysym| *keysym != 0)?;
    // Letters are grabbed as their lower case.
    let lower = char::from_u32(xkb::keysym_to_utf32(keysym.into()))
        .filter(|c| c.is_uppercase())
        .map(|c| c.to_lowercase())
        .filter(|lower| lower.len() == 1)
        .and_then(|mut lower| lower.next())
        .map_or(keysym, |c| xkb::utf32_to_keysym(c.into()).raw());
    Some((lower, mods))
}

impl LockShortcut {
    /// Start the worker on the installed schema; `wake` runs after each read.
    pub(crate) fn start(wake: &Wake) -> Self {
        if !crate::lockdown::session_bus_present() {
            return Self::idle();
        }
        Self::with_factory(wake, Box::new(open_installed))
    }

    /// Without keys: the login screen, which has no session to lock.
    pub(crate) fn idle() -> Self {
        let context = glib::MainContext::new();
        Self {
            reads: mpsc::channel().1,
            loop_: glib::MainLoop::new(Some(&context), false),
            context,
        }
    }

    fn with_factory(wake: &Wake, factory: Factory) -> Self {
        let (tx, reads) = mpsc::channel();
        let context = glib::MainContext::new();
        let loop_ = glib::MainLoop::new(Some(&context), false);
        let (worker_context, worker_loop, wake) = (context.clone(), loop_.clone(), wake.clone());
        let publish = move |keys| {
            if tx.send(keys).is_ok() {
                wake.signal();
            }
        };
        let spawned = std::thread::Builder::new()
            .name("tuna-lock-keys".into())
            .spawn(move || {
                let _ = worker_context.with_thread_default(|| {
                    let Some(settings) = factory() else {
                        publish(parse(DEFAULT).into_iter().collect());
                        return;
                    };
                    // Connected BEFORE the first read: GSettings emits
                    // `changed` only for keys read since.
                    let changed = publish.clone();
                    let handler = settings.connect_changed(None, move |settings, key| {
                        if KEYS.contains(&key) {
                            changed(read(settings));
                        }
                    });
                    publish(read(&settings));
                    worker_loop.run();
                    settings.disconnect(handler);
                });
            });
        if let Err(error) = spawned {
            eprintln!("tuna-compositor: lock shortcut settings worker: {error}");
        }
        Self {
            reads,
            context,
            loop_,
        }
    }

    /// The newest keys since the last call, without waiting.
    pub(crate) fn poll(&self) -> Option<Vec<LockKey>> {
        self.reads.try_iter().last()
    }
}

impl Drop for LockShortcut {
    fn drop(&mut self) {
        // Queued on the worker's context, so it also ends a loop that has
        // not started running yet.
        let loop_ = self.loop_.clone();
        self.context.invoke(move || loop_.quit());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::time::{Duration, Instant};
    use tuna_shell_control::{MOD_CTRL, MOD_LOGO};

    const L: u32 = 0x6c;
    const K: u32 = 0x6b;

    thread_local! {
        /// The worker's settings, for the user's writes below.
        static USER: RefCell<Option<gio::Settings>> = const { RefCell::new(None) };
    }

    fn next(keys: &LockShortcut) -> Vec<LockKey> {
        let limit = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(read) = keys.poll() {
                return read;
            }
            assert!(Instant::now() < limit, "the keys are read");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn keys_parse_to_what_the_shell_grabs() {
        for (text, key) in [
            ("<Super>l", Some((L, MOD_LOGO))),
            ("<Super>L", Some((L, MOD_LOGO))),
            ("<Primary><Mod4>k", Some((K, MOD_CTRL | MOD_LOGO))),
            ("XF86ScreenSaver", Some((0x1008_ff2d, 0))),
            ("ScreenSaver", Some((0x1008_ff2d, 0))),
            ("<Super>Cyrillic_EF", Some((0x6c6, MOD_LOGO))),
            ("<Mod5>l", None),
            ("<Unknown>l", None),
            ("<Super", None),
            ("", None),
            ("disabled", None),
            ("<Super>", None),
            ("<Super>nonsense", None),
        ] {
            assert_eq!(parse(text), key, "{text}");
        }
    }

    #[test]
    fn without_the_schema_gnomes_default_locks() {
        let (wake, _source) = Wake::new().unwrap();
        let keys = LockShortcut::with_factory(&wake, Box::new(|| None));
        assert_eq!(next(&keys), [(L, MOD_LOGO)]);
    }

    #[test]
    fn the_users_keys_are_followed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("proof.gschema.xml"),
            format!(
                "<schemalist><schema id='{SCHEMA}' path='/tuna/lock-keys-proof/'>\
                 <key name='screensaver' type='as'><default>['&lt;Super&gt;l']</default></key>\
                 </schema></schemalist>"
            ),
        )
        .unwrap();
        let compiled = std::process::Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status();
        assert!(compiled.unwrap().success());
        let path = dir.path().to_owned();
        let (wake, _source) = Wake::new().unwrap();
        let keys = LockShortcut::with_factory(
            &wake,
            Box::new(move || {
                let schemas = gio::SettingsSchemaSource::from_directory(&path, None, false).ok()?;
                let backend = gio::memory_settings_backend_new();
                let schema = schemas.lookup(SCHEMA, false)?;
                let settings = gio::Settings::new_full(&schema, Some(&backend), None);
                USER.with(|user| *user.borrow_mut() = Some(settings.clone()));
                Some(settings)
            }),
        );
        assert_eq!(next(&keys), [(L, MOD_LOGO)]);
        for (value, expected) in [
            (
                vec!["<Super>k", "<Super>l"],
                vec![(K, MOD_LOGO), (L, MOD_LOGO)],
            ),
            (vec![], vec![]),
        ] {
            keys.context.invoke(move || {
                USER.with(|user| {
                    let user = user.borrow();
                    user.as_ref()
                        .unwrap()
                        .set_strv("screensaver", value)
                        .unwrap();
                });
            });
            assert_eq!(next(&keys), expected);
        }
    }
}
