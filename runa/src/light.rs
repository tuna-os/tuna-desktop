//! The brightness of the screen, and `org.gnome.Shell.Brightness`, which dims it when nobody does
//! anything. Both are the GTK shell's own (`brightness_service.rs`): it moves the backlight of each
//! monitor that has one together, and keeps the user's level apart from the dimming.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use tuna_output::NativeOutputInfo;
use tuna_shell_control::gsettings::settings;

use crate::brightness_service::{self, Controller};

/// How often the level is looked at while quick settings are open.
const LOOK: Duration = Duration::from_millis(500);

/// What a brightness key does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BrightnessStep {
    Up,
    Down,
    /// Goes up, and from full to nothing.
    Cycle,
}

type Outputs = Rc<RefCell<Vec<NativeOutputInfo>>>;

pub struct Light {
    /// The monitors as the compositor has them, which says which backlight is whose.
    outputs: Outputs,
    controller: Rc<Controller>,
    changed: Rc<dyn Fn()>,
    seen: Cell<Option<f64>>,
    timer: RefCell<Option<glib::SourceId>>,
}

impl Light {
    pub fn start(changed: impl Fn() + 'static) -> Rc<Self> {
        let idle = settings("org.gnome.settings-daemon.plugins.power")
            .filter(|s| crate::core::has(s, "idle-brightness"));
        let level = idle
            .as_ref()
            .map_or(0.3, |s| f64::from(s.int("idle-brightness")) / 100.0);
        let outputs = Outputs::default();
        let known = outputs.clone();
        let controller = brightness_service::start(Rc::new(move || known.borrow().clone()), level);
        idle.into_iter().for_each(|s| controller.settings(s));
        let floor = settings("org.tuna.shell.brightness");
        floor.into_iter().for_each(|s| controller.floor_settings(s));
        Rc::new(Self {
            outputs,
            controller,
            changed: Rc::new(changed),
            seen: Cell::default(),
            timer: RefCell::default(),
        })
    }

    /// In percent. `None` when no monitor has a backlight of its own.
    pub fn level(&self) -> Option<f64> {
        self.controller.level(None).map(|level| 100.0 * level)
    }

    pub fn follow(&self, outputs: &[NativeOutputInfo]) {
        if *self.outputs.borrow() != outputs {
            *self.outputs.borrow_mut() = outputs.to_vec();
            self.controller.refresh_soon();
        }
    }

    pub fn set_locked(&self, locked: bool) {
        self.controller.set_locked(locked);
    }

    /// True when there is a backlight to change this way.
    pub fn set(self: &Rc<Self>, percent: f64) -> bool {
        if !self.controller.has_output(None) {
            return false;
        }
        let changed = self.changed.clone();
        let done = move |result: Result<f64, String>| {
            if let Err(e) = result {
                eprintln!("runa-tuna: brightness: {e}");
            }
            changed();
        };
        self.controller.user(None, percent / 100.0, Box::new(done));
        true
    }

    /// The same for a key, which is about all monitors or this one. `done` gets the new level in
    /// percent.
    pub fn step(
        &self,
        output: Option<&str>,
        step: BrightnessStep,
        done: impl FnOnce(f64) + 'static,
    ) -> bool {
        if !self.controller.has_output(output) {
            return false;
        }
        let done = move |result: Result<f64, String>| match result {
            Ok(level) => done(100.0 * level),
            Err(e) => eprintln!("runa-tuna: brightness key: {e}"),
        };
        self.controller.step(output, step, Box::new(done));
        true
    }

    /// Quick settings were opened or closed.
    pub fn shown(self: &Rc<Self>, open: bool) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        if !open {
            return;
        }
        self.controller.refresh_soon();
        let light = Rc::downgrade(self);
        let look = move || {
            let Some(light) = light.upgrade() else {
                return glib::ControlFlow::Break;
            };
            light.controller.refresh_soon();
            let level = light.level();
            if light.seen.replace(level) != level {
                (light.changed)();
            }
            glib::ControlFlow::Continue
        };
        *self.timer.borrow_mut() = Some(glib::timeout_add_local(LOOK, look));
    }
}

/// Lifts a backlight that belongs to no known monitor to `floor`, so that the lock screen can be
/// seen.
pub fn raise_legacy_backlight(floor: tuna_backlight::Floor) {
    let root = std::env::var_os("TUNA_BACKLIGHT_ROOT")
        .map_or_else(|| PathBuf::from("/sys/class/backlight"), PathBuf::from);
    let Some(backlight) = crate::services::backlight_in(&root, floor) else {
        return;
    };
    if backlight.now >= backlight.floor {
        return;
    }
    glib::spawn_future_local(async move {
        let Ok(bus) = gio::bus_get_future(gio::BusType::System).await else {
            return;
        };
        let args = ("backlight", backlight.name, backlight.floor).to_variant();
        crate::services::set_backlight(&bus, args).await;
    });
}
