//! The GNOME 51 brightness contract. Positive capability requires an actual
//! associated backlight; synthetic test roots are never native qualification.
use crate::brightness::{self, Device, Floor, Model, Policy};
use gio::prelude::*;
use glib::variant::ToVariant;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use tuna_backlight::CONNECTOR_DISABLED;

const NAME: &str = "org.gnome.Shell.Brightness";
const PATH: &str = "/org/gnome/Shell/Brightness";
const XML: &str = r#"<node><interface name="org.gnome.Shell.Brightness">
<method name="SetDimming"><arg type="b" direction="in" name="enable"/></method>
<method name="SetAutoBrightnessTarget"><arg type="d" direction="in" name="target"/></method>
<property name="HasBrightnessControl" type="b" access="read"/>
<signal name="BrightnessChanged"/>
</interface></node>"#;
type Done = Box<dyn FnOnce(Result<f64, String>)>;
/// The policy fields one request sets. A request deferred behind a write is
/// kept as this, never as a whole `Policy`: the write in flight has not
/// committed yet, so a copy taken then would put its old values back (#2401).
#[derive(Clone, Copy, Debug, Default)]
struct PolicyChange {
    dimming: Option<bool>,
    auto: Option<f64>,
    idle: Option<f64>,
}
impl PolicyChange {
    fn onto(self, policy: Policy) -> Policy {
        Policy {
            dimming: self.dimming.unwrap_or(policy.dimming),
            idle: self.idle.unwrap_or(policy.idle),
            auto: self.auto.unwrap_or(policy.auto),
        }
    }
    /// Both changes; `later` wins where they set the same field.
    fn then(self, later: Self) -> Self {
        Self {
            dimming: later.dimming.or(self.dimming),
            auto: later.auto.or(self.auto),
            idle: later.idle.or(self.idle),
        }
    }
    /// The part that is accepted without a backlight.
    fn without_hardware(self) -> Self {
        Self {
            dimming: self.dimming.filter(|dimming| !dimming),
            auto: self.auto.filter(|auto| *auto < 0.0),
            idle: self.idle,
        }
    }
    fn needs_hardware(self) -> bool {
        self.dimming == Some(true) || self.auto.is_some_and(|auto| auto >= 0.0)
    }
}
/// A policy write in flight: what to commit, and the request to replay when
/// scanout stops before it can be read back.
#[derive(Clone, Copy)]
struct PolicyWrite {
    target: Policy,
    change: PolicyChange,
}
pub struct Controller {
    model: RefCell<Model>,
    outputs: Rc<dyn Fn() -> Vec<tuna_output::NativeOutputInfo>>,
    root: PathBuf,
    fixture_manifest: Option<PathBuf>,
    session: RefCell<Option<gio::DBusConnection>>,
    system: RefCell<Option<gio::DBusConnection>>,
    busy: Cell<bool>,
    available: Cell<bool>,
    idle_requested: Cell<Option<f64>>,
    /// The dimming / auto-brightness changes that arrived while a write was
    /// in flight, or a dimming change while scanout is disabled; applied when
    /// the write completes or scanout resumes (gsd-power never retries).
    policy_requested: Cell<Option<PolicyChange>>,
    scanout_retry_queued: Cell<bool>,
    /// Successful logind writes whose readback was blocked by scanout reset.
    unread_dimming: RefCell<Vec<(String, u32)>>,
    settings: RefCell<Option<gio::Settings>>,
    /// `org.tuna.shell.brightness` `floor`, the user's setting.
    floor_setting: Cell<Floor>,
    /// The session is locked: GNOME's floor applies whatever the setting.
    locked: Cell<bool>,
    /// The effective floor changed; applied once no write is in flight.
    floor_requested: Cell<bool>,
    floor_settings: RefCell<Option<gio::Settings>>,
    /// One `actual_brightness` watch per device the model tracks (#1542):
    /// the kernel's backlight core `sysfs_notify`s that attribute on every
    /// change, logind's writes and firmware hotkeys alike, so an external
    /// change is observed without polling. No backlight, no wakeups.
    watches: RefCell<Vec<Watch>>,
    /// A refresh is queued on the main loop (coalesces bursts).
    refresh_queued: Cell<bool>,
    inventory_error: RefCell<InventoryError>,
}

/// The inventory's last failure, so each one is logged once. The inventory is
/// re-read when outputs or a watched backlight change and on every slider poll;
/// while the panel is powered off (`PowerSaveMode` 3, the connector's `enabled`
/// is `disabled`) every read fails the same way, and himachal's journal took
/// two identical lines every half second (under the old 500 ms timer) for the
/// whole blank (10132 in one boot).
#[derive(Debug, Default)]
struct InventoryError(Option<String>);

impl InventoryError {
    /// The line to log for this read, if it is a new failure.
    fn note(&mut self, result: Result<(), &str>) -> Option<String> {
        match result {
            Ok(()) => {
                self.0 = None;
                None
            }
            Err(e) if self.0.as_deref() == Some(e) => None,
            Err(CONNECTOR_DISABLED) => {
                self.0 = Some(CONNECTOR_DISABLED.into());
                None
            }
            Err(e) => {
                self.0 = Some(e.to_owned());
                Some(format!("tuna-shell-gtk: brightness inventory: {e}"))
            }
        }
    }
}

/// An open `actual_brightness` and its priority-data source.
struct Watch {
    path: PathBuf,
    /// Held so the descriptor outlives its source.
    _file: Rc<std::fs::File>,
    source: Option<glib::SourceId>,
}
impl Drop for Watch {
    fn drop(&mut self) {
        // A source whose descriptor stopped reading already ended itself.
        if let Some(source) = self
            .source
            .take()
            .and_then(|id| glib::MainContext::default().find_source_by_id(&id))
        {
            source.destroy();
        }
    }
}
impl Controller {
    fn new(
        outputs: Rc<dyn Fn() -> Vec<tuna_output::NativeOutputInfo>>,
        model: Model,
        root: PathBuf,
        fixture_manifest: Option<PathBuf>,
    ) -> Self {
        Self {
            model: RefCell::new(model),
            outputs,
            fixture_manifest,
            root,
            session: RefCell::new(None),
            system: RefCell::new(None),
            busy: Cell::new(false),
            available: Cell::new(false),
            idle_requested: Cell::new(None),
            policy_requested: Cell::new(None),
            scanout_retry_queued: Cell::new(false),
            unread_dimming: RefCell::new(Vec::new()),
            settings: RefCell::new(None),
            floor_setting: Cell::new(Floor::Gnome),
            locked: Cell::new(false),
            floor_requested: Cell::new(false),
            floor_settings: RefCell::new(None),
            watches: RefCell::new(Vec::new()),
            refresh_queued: Cell::new(false),
            inventory_error: RefCell::new(InventoryError::default()),
        }
    }
    fn output_inventory(&self) -> Result<Vec<tuna_output::NativeOutputInfo>, String> {
        if let Some(path) = &self.fixture_manifest {
            return brightness::controlled_outputs(path);
        }
        Ok((self.outputs)())
    }
    fn refresh(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let devices = self
            .output_inventory()
            .and_then(|outputs| brightness::inventory(&self.root, &outputs));
        let valid = devices.is_ok();
        let line = self
            .inventory_error
            .borrow_mut()
            .note(devices.as_ref().map(|_| ()).map_err(String::as_str));
        if let Some(line) = line {
            eprintln!("{line}");
        }
        if let Ok(devices) = &devices {
            self.watch(devices.iter().map(|d| d.path.join("actual_brightness")));
        }
        let changed = match devices {
            Ok(devices) => {
                let mut model = self.model.borrow_mut();
                for (name, target) in self.unread_dimming.borrow_mut().drain(..) {
                    if let Some(device) = devices
                        .iter()
                        .find(|d| d.name == name && d.current == target)
                    {
                        // Count this as a readback of our write, not an external
                        // hotkey change. The model checks the fresh identity.
                        let _ = model.observe_failure(device, target);
                    }
                }
                model.refresh(devices)
            }
            Err(_) => {
                // Preserve the user baseline across transient read failures.
                false
            }
        };
        let available = valid && self.system.borrow().is_some() && self.model.borrow().available();
        if self.available.replace(available) != available {
            if let Some(conn) = self.session.borrow().as_ref() {
                let values = std::collections::HashMap::from([(
                    "HasBrightnessControl",
                    available.to_variant(),
                )]);
                let _ = conn.emit_signal(
                    None,
                    PATH,
                    "org.freedesktop.DBus.Properties",
                    "PropertiesChanged",
                    Some(&(NAME, values, Vec::<String>::new()).to_variant()),
                );
            }
        }
        // Reconcile devices whenever availability or device state changed.
        // The current!=target filter below avoids redundant writes; when
        // an external change on one output cancels global dimming, remaining
        // outputs (which still reflect the dimmed value) are restored here.
        if available && changed && !self.dimming_pending() {
            let targets = self.model.borrow().targets();
            if let Ok(targets) = targets {
                let pending: Vec<_> = targets
                    .into_iter()
                    .filter(|(d, n)| d.current != *n)
                    .map(|(d, n)| (d, n, None))
                    .collect();
                if !pending.is_empty() {
                    self.apply(
                        pending,
                        false,
                        None,
                        Box::new(|result| {
                            if let Err(e) = result {
                                eprintln!("tuna-shell-gtk: held brightness policy: {e}");
                            }
                        }),
                    );
                }
            }
        }
    }
    fn dimming_pending(&self) -> bool {
        self.policy_requested
            .get()
            .is_some_and(|change| change.dimming.is_some())
    }
    /// Re-read the inventory on the main loop soon, once however often
    /// this is called before it runs: the outputs changed, or a watched
    /// backlight did.
    pub fn refresh_soon(self: &Rc<Self>) {
        if self.refresh_queued.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(service) = weak.upgrade() {
                service.refresh_queued.set(false);
                service.refresh();
            }
        });
    }
    /// Keep exactly one watch per `actual_brightness` in `paths`.
    fn watch(self: &Rc<Self>, paths: impl Iterator<Item = PathBuf>) {
        let wanted: Vec<PathBuf> = paths.collect();
        let mut watches = self.watches.borrow_mut();
        if watches.len() == wanted.len() && watches.iter().zip(&wanted).all(|(w, p)| &w.path == p) {
            return;
        }
        watches.retain(|w| wanted.contains(&w.path));
        for path in wanted {
            if watches.iter().any(|w| w.path == path) {
                continue;
            }
            // Opening arms the notification: kernfs reports a change made
            // after the open as PRI|ERR until the attribute is read again.
            let Ok(file) = std::fs::File::open(&path) else {
                continue;
            };
            let file = Rc::new(file);
            use std::os::fd::AsRawFd;
            let (weak, reader) = (Rc::downgrade(self), file.clone());
            let source = crate::fd_watch::add_local(
                file.as_raw_fd(),
                glib::IOCondition::PRI | glib::IOCondition::ERR,
                move |_, _| {
                    // Reading the attribute from its start consumes this
                    // notification; the inventory read is separate.
                    use std::os::unix::fs::FileExt;
                    let readable = reader.read_at(&mut [0u8; 64], 0).is_ok();
                    let Some(service) = weak.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    service.refresh_soon();
                    // Unreadable once the device went away: the refresh
                    // decides what to watch now.
                    if readable {
                        glib::ControlFlow::Continue
                    } else {
                        glib::ControlFlow::Break
                    }
                },
            );
            watches.push(Watch {
                path,
                _file: file,
                source: Some(source),
            });
        }
    }
    pub fn has_output(self: &Rc<Self>, output: Option<&str>) -> bool {
        self.refresh();
        self.available.get() && self.model.borrow().has_output(output)
    }
    pub fn level(&self, output: Option<&str>) -> Option<f64> {
        self.model.borrow().user_level(output)
    }
    pub fn user(self: &Rc<Self>, output: Option<&str>, level: f64, done: Done) {
        self.refresh();
        if !self.available.get() {
            done(Err("no associated backlight".into()));
            return;
        }
        let targets = self.model.borrow().user_targets(output, level);
        match targets {
            Ok(targets) => self.apply(targets, true, None, done),
            Err(e) => done(Err(e)),
        }
    }
    pub fn step(
        self: &Rc<Self>,
        output: Option<&str>,
        step: crate::services::BrightnessStep,
        done: Done,
    ) {
        self.refresh();
        let Some(level) = self.level(output) else {
            done(Err("no associated backlight".into()));
            return;
        };
        let Some(increment) = self.model.borrow().step_size(output) else {
            done(Err("no brightness range".into()));
            return;
        };
        let next = match step {
            crate::services::BrightnessStep::Up => (level + increment).min(1.0),
            crate::services::BrightnessStep::Down => (level - increment).max(0.0),
            crate::services::BrightnessStep::Cycle => {
                if (1.0 - level).abs() < 0.001 {
                    0.0
                } else {
                    (level + increment).min(1.0)
                }
            }
        };
        self.user(output, next, done);
    }
    /// The controller owns the genuine subscription; its callback holds only a
    /// weak controller reference, so the listener does not form an ownership cycle.
    pub fn settings(self: &Rc<Self>, settings: gio::Settings) {
        let weak = Rc::downgrade(self);
        settings.connect_changed(Some("idle-brightness"), move |settings, _| {
            if let Some(service) = weak.upgrade() {
                service.idle(f64::from(settings.int("idle-brightness")) / 100.0);
            }
        });
        *self.settings.borrow_mut() = Some(settings);
    }
    /// The floor the controls use now: GNOME's while the session is locked
    /// (a black lock screen cannot be found again), else the setting.
    pub fn floor(&self) -> Floor {
        if self.locked.get() {
            Floor::Gnome
        } else {
            self.floor_setting.get()
        }
    }
    /// Follow `org.tuna.shell.brightness` `floor` live.
    pub fn floor_settings(self: &Rc<Self>, settings: gio::Settings) {
        let read = |settings: &gio::Settings| {
            Floor::from_nick(settings.string("floor").as_str()).unwrap_or_default()
        };
        self.floor_setting.set(read(&settings));
        let weak = Rc::downgrade(self);
        settings.connect_changed(Some("floor"), move |settings, _| {
            if let Some(service) = weak.upgrade() {
                service.floor_setting.set(read(settings));
                service.floor_changed();
            }
        });
        *self.floor_settings.borrow_mut() = Some(settings);
        self.floor_changed();
    }
    /// The session's lock state. Locking with a floor below GNOME's lifts
    /// the backlight to GNOME's floor, and it stays there after unlock.
    /// Deferred to the main loop: the caller holds the shell borrowed, and
    /// the inventory reads the shell's outputs.
    pub fn set_locked(self: &Rc<Self>, locked: bool) {
        if self.locked.replace(locked) == locked {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(service) = weak.upgrade() {
                service.floor_changed();
                if locked && service.floor_setting.get() != Floor::Gnome {
                    // An unassociated (legacy) backlight has no model.
                    crate::services::raise_legacy_backlight(Floor::Gnome);
                }
            }
        });
    }
    fn floor_changed(self: &Rc<Self>) {
        self.floor_requested.set(true);
        self.drain_idle();
    }
    /// Apply the effective floor to the model, then write what it moved.
    fn drain_floor(self: &Rc<Self>) {
        let floor = self.floor();
        self.model.borrow_mut().set_floor(floor);
        if !self.available.get() {
            return;
        }
        let targets = self.model.borrow().targets();
        let pending: Vec<_> = match targets {
            Ok(targets) => targets
                .into_iter()
                .filter(|(d, n)| d.current != *n)
                .map(|(d, n)| (d, n, None))
                .collect(),
            Err(e) => {
                eprintln!("tuna-shell-gtk: brightness floor: {e}");
                return;
            }
        };
        if pending.is_empty() {
            return;
        }
        self.apply(
            pending,
            false,
            None,
            Box::new(|result| {
                if let Err(e) = result {
                    eprintln!("tuna-shell-gtk: brightness floor: {e}");
                }
            }),
        );
    }
    /// Session end with the backlight below GNOME's floor: lift it
    /// synchronously, so the greeter (GNOME's floor, no brightness
    /// control) is not left black. Best effort, one second per device.
    pub fn restore_gnome_floor_sync(&self) {
        if self.floor_setting.get() == Floor::Gnome {
            return;
        }
        let Some(conn) = self.system.borrow().clone() else {
            return;
        };
        let devices: Vec<Device> = self.model.borrow().devices();
        for device in devices {
            let Ok(actual) = brightness::readback(&device) else {
                continue;
            };
            let min = device.minimum();
            if actual >= min {
                continue;
            }
            if let Err(e) = conn.call_sync(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1/session/auto",
                "org.freedesktop.login1.Session",
                "SetBrightness",
                Some(&("backlight", device.name.as_str(), min).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                1000,
                gio::Cancellable::NONE,
            ) {
                eprintln!("tuna-shell-gtk: brightness floor at exit: {e}");
            }
        }
    }
    /// Live installed idle policy. Coalesce changes during an owned hardware
    /// transaction, then apply the latest value after that actual completion.
    pub fn idle(self: &Rc<Self>, level: f64) {
        if !level.is_finite() {
            eprintln!("tuna-shell-gtk: non-finite idle brightness");
            return;
        }
        self.idle_requested.set(Some(level.clamp(0.0, 1.0)));
        self.drain_idle();
    }
    fn drain_idle(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        if self.floor_requested.take() {
            self.drain_floor();
            if self.busy.get() {
                // Its completion drains the rest.
                return;
            }
        }
        if let Some(change) = self.policy_requested.take() {
            self.policy(
                change,
                Box::new(|result| {
                    if let Err(error) = result {
                        eprintln!("tuna-shell-gtk: deferred brightness policy: {error}");
                    }
                }),
            );
            if self.busy.get() {
                return;
            }
        }
        let Some(idle) = self.idle_requested.take() else {
            return;
        };
        self.refresh();
        if self.busy.get() {
            self.idle_requested.set(Some(idle));
            return;
        }
        self.policy(
            PolicyChange {
                idle: Some(idle),
                ..Default::default()
            },
            Box::new(|result| {
                if let Err(error) = result {
                    eprintln!("tuna-shell-gtk: live idle brightness: {error}");
                }
            }),
        );
    }
    fn completed(self: &Rc<Self>) {
        self.busy.set(false);
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(service) = weak.upgrade() {
                service.drain_idle();
            }
        });
    }
    fn policy(self: &Rc<Self>, change: PolicyChange, done: Done) {
        if change.auto.is_some_and(|auto| !auto.is_finite()) {
            done(Err("non-finite automatic brightness target".into()));
            return;
        }
        // A change still waiting for its turn comes before this one.
        let earlier = self.policy_requested.take().unwrap_or_default();
        let merged = earlier.then(change);
        // Queued before the refresh, so the first inventory after scanout
        // resumes does not reconcile the old dimming.
        self.policy_requested.set(Some(merged));
        self.refresh();
        if self.busy.get() {
            // Dropping SetDimming(false) here left `dimming` set and every
            // brightness target clamped to the idle level.
            done(Ok(0.0));
            return;
        }
        if merged.dimming.is_some()
            && self.inventory_error.borrow().0.as_deref() == Some(CONNECTOR_DISABLED)
            && self.system.borrow().is_some()
        {
            self.retry_after_scanout();
            done(Ok(0.0));
            return;
        }
        self.policy_requested.set(None);
        if !self.available.get() {
            let old = self.model.borrow().policy;
            self.model.borrow_mut().policy = merged.without_hardware().onto(old);
            if change.needs_hardware() {
                done(Err("no associated backlight".into()));
            } else {
                done(Ok(0.0));
            }
            return;
        }
        let old = self.model.borrow().policy;
        let policy = merged.onto(old);
        self.model.borrow_mut().policy = policy;
        let targets = self.model.borrow().targets();
        self.model.borrow_mut().policy = old;
        match targets {
            Ok(targets) => self.apply(
                targets.into_iter().map(|(d, n)| (d, n, None)).collect(),
                false,
                Some(PolicyWrite {
                    target: policy,
                    change: merged,
                }),
                done,
            ),
            Err(e) => done(Err(e)),
        }
    }
    /// Re-modesetting the same connector need not change the output inventory
    /// or notify `actual_brightness`. Probe only while a dimming change is
    /// waiting, with at most one timer outstanding.
    fn retry_after_scanout(self: &Rc<Self>) {
        if self.scanout_retry_queued.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(250), move || {
            if let Some(service) = weak.upgrade() {
                service.scanout_retry_queued.set(false);
                if service.dimming_pending() {
                    service.drain_idle();
                }
            }
        });
    }
    /// One bounded batch at a time. A failed request never reports its requested
    /// percentage as observed; partial hardware writes are returned as failures.
    fn apply(
        self: &Rc<Self>,
        targets: Vec<(Device, u32, Option<u32>)>,
        user: bool,
        policy: Option<PolicyWrite>,
        done: Done,
    ) {
        if targets.is_empty() {
            done(Err("no associated backlight".into()));
            return;
        }
        if self.busy.replace(true) {
            done(Err("brightness update already pending".into()));
            return;
        }
        let Some(conn) = self.system.borrow().clone() else {
            self.busy.set(false);
            done(Err("system bus unavailable".into()));
            return;
        };
        struct Batch {
            left: usize,
            error: Vec<String>,
            level: f64,
            done: Option<Done>,
        }
        let batch = Rc::new(RefCell::new(Batch {
            left: targets.len(),
            error: Vec::new(),
            level: 0.0,
            done: Some(done),
        }));
        let dimming_request = policy
            .map(|write| write.change)
            .filter(|change| change.dimming.is_some());
        let finish = move |service: &Rc<Self>, result: Result<f64, String>| {
            let mut b = batch.borrow_mut();
            match result {
                Ok(level) => b.level = b.level.max(level),
                Err(e) => b.error.push(e),
            }
            b.left -= 1;
            if b.left != 0 {
                return;
            }
            service.completed();
            let result = if b.error.is_empty() {
                if let Some(write) = policy {
                    service.model.borrow_mut().policy = write.target;
                }
                if user {
                    service.model.borrow_mut().sync_factors();
                    if let Some(conn) = service.session.borrow().as_ref() {
                        let _ = conn.emit_signal(
                            None,
                            PATH,
                            NAME,
                            "BrightnessChanged",
                            Some(&().to_variant()),
                        );
                    }
                }
                Ok(b.level)
            } else if let Some(change) =
                dimming_request.filter(|_| b.error.iter().all(|e| e == CONNECTOR_DISABLED))
            {
                // Whatever arrived during the write is newer.
                let later = service.policy_requested.take().unwrap_or_default();
                service.policy_requested.set(Some(change.then(later)));
                Ok(0.0)
            } else {
                Err(b.error.join("; "))
            };
            b.done.take().unwrap()(result);
        };
        for (device, target, desired_user) in targets {
            // Verify original identity/range immediately before admission too.
            if let Err(e) = brightness::readback(&device) {
                finish(self, Err(e));
                continue;
            }
            let service = self.clone();
            let finish = finish.clone();
            conn.call(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1/session/auto",
                "org.freedesktop.login1.Session",
                "SetBrightness",
                Some(&("backlight", device.name.as_str(), target).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
                move |reply| {
                    let readback = (|| {
                        if !service
                            .output_inventory()?
                            .iter()
                            .any(|o| Some(o) == device.owner.as_ref())
                        {
                            return Err("output disappeared during brightness update".into());
                        }
                        brightness::readback(&device)
                    })();
                    let result = match readback {
                        Ok(actual) => match reply {
                            Err(error) => service
                                .model
                                .borrow_mut()
                                .observe_failure(&device, actual)
                                .and(Err(error.to_string())),
                            Ok(_) => service.model.borrow_mut().acknowledge(
                                &device,
                                target,
                                actual,
                                desired_user,
                            ),
                        },
                        Err(error) if dimming_request.is_some() && error == CONNECTOR_DISABLED => {
                            match reply {
                                Err(failure) => Err(failure.to_string()),
                                Ok(_) => {
                                    service
                                        .unread_dimming
                                        .borrow_mut()
                                        .push((device.name, target));
                                    Err(error)
                                }
                            }
                        }
                        Err(error) => Err(error),
                    };
                    finish(&service, result);
                },
            );
        }
    }
}

pub fn start(
    outputs: Rc<dyn Fn() -> Vec<tuna_output::NativeOutputInfo>>,
    idle: f64,
) -> Rc<Controller> {
    let mut model = Model::default();
    model.policy.idle = idle.clamp(0.0, 1.0);
    let fixture_manifest = if std::env::var_os("TUNA_BACKLIGHT_ROOT").is_some() {
        std::env::var_os("TUNA_BACKLIGHT_TEST_CONNECTORS").map(PathBuf::from)
    } else {
        None
    };
    let root = std::env::var_os("TUNA_BACKLIGHT_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/sys/class/backlight".into());
    let service = Rc::new(Controller::new(outputs, model, root, fixture_manifest));
    let weak = Rc::downgrade(&service);
    gio::bus_get(gio::BusType::System, gio::Cancellable::NONE, move |conn| {
        if let Some(service) = weak.upgrade() {
            match conn {
                Ok(conn) => *service.system.borrow_mut() = Some(conn),
                Err(e) => eprintln!("tuna-shell-gtk: brightness system bus: {e}"),
            }
            service.refresh();
        }
    });
    let info = gio::DBusNodeInfo::for_xml(XML)
        .expect("brightness interface XML")
        .lookup_interface(NAME)
        .expect("brightness interface");
    let svc = service.clone();
    let _owner = gio::bus_own_name(
        gio::BusType::Session,
        NAME,
        gio::BusNameOwnerFlags::NONE,
        move |conn, _| {
            *svc.session.borrow_mut() = Some(conn.clone());
            let methods = svc.clone();
            let properties = svc.clone();
            let result = conn
                .register_object(PATH, &info)
                .method_call(move |_, _, _, _, method, params, invocation| {
                    let change = match method {
                        "SetDimming" => {
                            let Some((value,)) = params.get::<(bool,)>() else {
                                invocation.return_dbus_error(
                                    "org.freedesktop.DBus.Error.InvalidArgs",
                                    "expected boolean",
                                );
                                return;
                            };
                            PolicyChange {
                                dimming: Some(value),
                                ..Default::default()
                            }
                        }
                        "SetAutoBrightnessTarget" => {
                            let Some((value,)) = params.get::<(f64,)>() else {
                                invocation.return_dbus_error(
                                    "org.freedesktop.DBus.Error.InvalidArgs",
                                    "expected double",
                                );
                                return;
                            };
                            if !value.is_finite() {
                                invocation.return_dbus_error(
                                    "org.freedesktop.DBus.Error.InvalidArgs",
                                    "non-finite target",
                                );
                                return;
                            }
                            PolicyChange {
                                auto: Some(value),
                                ..Default::default()
                            }
                        }
                        _ => {
                            invocation.return_dbus_error(
                                "org.freedesktop.DBus.Error.UnknownMethod",
                                method,
                            );
                            return;
                        }
                    };
                    methods.policy(
                        change,
                        Box::new(move |result| match result {
                            Ok(_) => invocation.return_value(Some(&().to_variant())),
                            Err(e) => invocation
                                .return_dbus_error("org.gnome.Shell.Brightness.Error.Failed", &e),
                        }),
                    );
                })
                .property(move |_, _, _, _, name| match name {
                    "HasBrightnessControl" => {
                        properties.refresh();
                        properties.available.get().to_variant()
                    }
                    _ => ().to_variant(),
                })
                .build();
            if let Err(e) = result {
                eprintln!("tuna-shell-gtk: brightness DBus registration: {e}");
            }
        },
        |_, _| {},
        |_, _| {},
    );
    // Normally inventory reads are driven by output/backlight notifications or
    // requests. A pending dimming change also watches for scanout reactivation.
    service
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A controller with no bus and an empty backlight root.
    fn controller() -> Rc<Controller> {
        Rc::new(Controller::new(
            Rc::new(Vec::new),
            Model::default(),
            "/nonexistent-tuna-backlight".into(),
            None,
        ))
    }

    /// Issue #2401: sysfs already shows the restored idle level while the
    /// write's completion is outstanding, so SetDimming(false) arrives busy.
    /// Replaying a snapshot taken then put the old idle level back.
    #[test]
    fn a_request_deferred_behind_an_idle_change_keeps_the_new_idle_level() {
        let service = controller();
        service.model.borrow_mut().policy = Policy {
            dimming: true,
            idle: 0.2,
            auto: -1.0,
        };
        service.busy.set(true);
        service.policy(
            PolicyChange {
                dimming: Some(false),
                ..Default::default()
            },
            Box::new(|r| assert!(r.is_ok())),
        );
        // The idle write completes and commits its policy.
        service.model.borrow_mut().policy.idle = 0.3;
        service.busy.set(false);
        service.drain_idle();
        let policy = service.model.borrow().policy;
        assert!(!policy.dimming);
        assert_eq!(policy.idle, 0.3);
    }

    #[test]
    fn without_a_backlight_only_resets_are_accepted() {
        let service = controller();
        service.policy(
            PolicyChange {
                dimming: Some(true),
                ..Default::default()
            },
            Box::new(|r| assert!(r.is_err())),
        );
        service.policy(
            PolicyChange {
                auto: Some(0.8),
                ..Default::default()
            },
            Box::new(|r| assert!(r.is_err())),
        );
        let policy = service.model.borrow().policy;
        assert!(!policy.dimming);
        assert_eq!(policy.auto, -1.0);
    }

    #[test]
    fn a_new_request_wins_over_one_still_deferred() {
        let service = controller();
        service.busy.set(true);
        for dimming in [true, false] {
            service.policy(
                PolicyChange {
                    dimming: Some(dimming),
                    ..Default::default()
                },
                Box::new(|r| assert!(r.is_ok())),
            );
        }
        let change = service.policy_requested.get().unwrap();
        assert_eq!(change.dimming, Some(false));
    }

    #[test]
    fn requests_deferred_together_all_apply() {
        let service = controller();
        service.model.borrow_mut().policy = Policy {
            dimming: true,
            idle: 0.3,
            auto: 0.8,
        };
        service.busy.set(true);
        service.policy(
            PolicyChange {
                dimming: Some(false),
                ..Default::default()
            },
            Box::new(|r| assert!(r.is_ok())),
        );
        service.policy(
            PolicyChange {
                auto: Some(-1.0),
                ..Default::default()
            },
            Box::new(|r| assert!(r.is_ok())),
        );
        service.busy.set(false);
        service.drain_idle();
        let policy = service.model.borrow().policy;
        assert!(!policy.dimming);
        assert_eq!(policy.auto, -1.0);
    }

    #[test]
    fn a_disabled_connector_is_not_logged_but_later_failures_are() {
        let mut latch = InventoryError::default();
        assert_eq!(latch.note(Err(CONNECTOR_DISABLED)), None);
        assert_eq!(latch.0.as_deref(), Some(CONNECTOR_DISABLED));
        assert!(latch.note(Err("owned connector inactive")).is_some());
    }

    /// Reconciling the old policy first would flash the old brightness.
    #[test]
    fn only_a_waiting_dimming_change_holds_back_reconciliation() {
        let service = controller();
        service.busy.set(true);
        service.policy(
            PolicyChange {
                auto: Some(-1.0),
                ..Default::default()
            },
            Box::new(|r| assert!(r.is_ok())),
        );
        assert!(!service.dimming_pending());
        service.policy(
            PolicyChange {
                dimming: Some(true),
                ..Default::default()
            },
            Box::new(|r| assert!(r.is_ok())),
        );
        assert!(service.dimming_pending());
        assert_eq!(service.policy_requested.get().unwrap().auto, Some(-1.0));
    }

    #[test]
    fn a_repeated_inventory_failure_is_logged_once_per_change() {
        let mut latch = InventoryError::default();
        let inactive = "owned connector inactive";
        assert_eq!(
            latch.note(Err(inactive)).as_deref(),
            Some("tuna-shell-gtk: brightness inventory: owned connector inactive")
        );
        // The 500 ms timer and the panel slider's poll, for a whole blank.
        for _ in 0..1000 {
            assert_eq!(latch.note(Err(inactive)), None);
        }
        let other = latch.note(Err("actual owned connector identity changed"));
        assert!(other.is_some_and(|line| line.ends_with("identity changed")));
        assert_eq!(latch.note(Ok(())), None);
        // Blanked again after the panel came back: logged again.
        assert!(latch.note(Err(inactive)).is_some());
    }
}
