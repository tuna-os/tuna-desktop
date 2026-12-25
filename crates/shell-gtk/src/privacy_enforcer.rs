//! Holds the PipeWire graph to the privacy kill-switches of
//! `org.gnome.desktop.privacy`: what [`crate::privacy`] plans, run, retried and
//! logged. Whoever follows the graph calls [`Enforcer::enforce`] after a change.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio::prelude::*;
use tuna_shell_host::settings::PrivacyPolicy;

use crate::privacy::{self, Action, ActionQueue, PrivacyScan, Tracker};
use crate::NAME;

/// Dispatch budget per enforcement tick. Graphs are small; on a
/// pathological one the remainder stays queued and drains on later
/// ticks instead of being dropped.
const MAX_PRIVACY_ACTIONS: usize = 64;

/// The privacy kill-switches, when the schema is installed. Missing
/// schemas (or keys) read as no settings object, and enforcement
/// then plans nothing — like an unreachable service.
fn privacy_settings() -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup("org.gnome.desktop.privacy", true)?;
    Some(gio::Settings::new("org.gnome.desktop.privacy"))
}

/// One kill-switch without a critical log when an older schema
/// lacks the key.
fn privacy_bool(settings: &gio::Settings, key: &str) -> bool {
    if settings
        .settings_schema()
        .is_none_or(|schema| !schema.has_key(key))
    {
        return false;
    }
    settings.boolean(key)
}

/// Current kill-switch policy (all-allowed without settings).
fn privacy_policy(settings: Option<&gio::Settings>) -> PrivacyPolicy {
    let Some(settings) = settings else {
        return PrivacyPolicy::default();
    };
    PrivacyPolicy {
        camera_disabled: privacy_bool(settings, "disable-camera"),
        microphone_disabled: privacy_bool(settings, "disable-microphone"),
        sound_output_disabled: privacy_bool(settings, "disable-sound-output"),
    }
}

/// Folds the latest graph against a policy (`AudioState::privacy_scan`).
type Scan = Box<dyn Fn(&PrivacyPolicy) -> PrivacyScan>;

pub struct Enforcer {
    settings: Option<gio::Settings>,
    scan: Scan,
    tracker: RefCell<Tracker>,
    last_actions: RefCell<Vec<Action>>,
    last_unclassified_video_sources: RefCell<Vec<u64>>,
    queue: RefCell<ActionQueue>,
    drain_pending: Cell<bool>,
}

impl Enforcer {
    /// Follows the kill-switches from now on. `scan` may be called at any
    /// time from the main loop.
    pub fn start(scan: impl Fn(&PrivacyPolicy) -> PrivacyScan + 'static) -> Rc<Self> {
        let enforcer = Rc::new(Self {
            settings: privacy_settings(),
            scan: Box::new(scan),
            tracker: RefCell::default(),
            last_actions: RefCell::default(),
            last_unclassified_video_sources: RefCell::default(),
            queue: RefCell::default(),
            drain_pending: Cell::new(false),
        });
        if let Some(settings) = enforcer.settings.as_ref() {
            let weak = Rc::downgrade(&enforcer);
            settings.connect_changed(None::<&str>, move |_, _| {
                if let Some(enforcer) = weak.upgrade() {
                    enforcer.enforce();
                }
            });
        }
        enforcer
    }

    fn scanned(&self) -> PrivacyScan {
        (self.scan)(&privacy_policy(self.settings.as_ref()))
    }

    /// Enforce the privacy kill-switches against the latest graph:
    /// mute what the policy requires, destroy camera nodes, and
    /// unmute on explicit restore. Runs on every graph event and on
    /// every settings change, so a bypass attempt (or a respawning
    /// node) is answered within one event. Each tick dispatches at
    /// most [`MAX_PRIVACY_ACTIONS`] steps through the bounded async
    /// helpers; the rest stays queued and drains on later ticks, and
    /// failed steps schedule a retry — the tracker retains restore
    /// ownership until the graph observes the unmute, so deferred or
    /// failed work is never forgotten. Only a changed step set is
    /// logged, so a steady state stays silent.
    pub fn enforce(self: &Rc<Self>) {
        let scan = self.scanned();
        let Some(cookie) = scan.cookie.filter(|_| scan.authoritative) else {
            // A retry cleared the cache or its initial dump is incomplete.
            // Preserve both restore ownership and queued intent until the
            // restarted monitor publishes a complete graph baseline.
            return;
        };
        if scan.unclassified_video_sources != *self.last_unclassified_video_sources.borrow() {
            if !scan.unclassified_video_sources.is_empty() {
                eprintln!("{NAME}: camera policy left unclassified video sources intact: {:?}; provider provenance unavailable", scan.unclassified_video_sources);
            }
            *self.last_unclassified_video_sources.borrow_mut() =
                scan.unclassified_video_sources.clone();
        }
        let planned = self.tracker.borrow_mut().plan(&scan);
        if planned != *self.last_actions.borrow() {
            if !planned.is_empty() {
                eprintln!("{NAME}: privacy enforcement {planned:?}");
            }
            *self.last_actions.borrow_mut() = planned.clone();
        }
        let batch = {
            let mut queue = self.queue.borrow_mut();
            queue.offer(planned);
            queue.take(MAX_PRIVACY_ACTIONS)
        };
        for action in batch {
            self.tracker.borrow_mut().dispatched(&action);
            let Some(serial) = scan.serials.get(&action.node()).copied() else {
                self.queue.borrow_mut().report(&action, false);
                continue;
            };
            let weak = Rc::downgrade(self);
            privacy::run_async(action, cookie, serial, move |ok| {
                if let Some(me) = weak.upgrade() {
                    me.tracker
                        .borrow_mut()
                        .completed_for(&action, Some(cookie), serial, ok);
                    let current = me.scanned();
                    let replaced =
                        privacy::completion_needs_replan(&current, action.node(), cookie, serial);
                    if me.queue.borrow_mut().report(&action, ok) || replaced {
                        me.schedule_drain();
                    }
                }
            });
        }
        if !self.queue.borrow().is_empty() {
            self.schedule_drain();
        }
    }

    /// Run enforcement again shortly, coalesced: at most one drain
    /// tick is ever pending, and it re-plans from the live graph, so
    /// queued work drains without depending on future graph events.
    fn schedule_drain(self: &Rc<Self>) {
        if self.drain_pending.get() {
            return;
        }
        self.drain_pending.set(true);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
            if let Some(enforcer) = weak.upgrade() {
                enforcer.drain_pending.set(false);
                enforcer.enforce();
            }
        });
    }
}
