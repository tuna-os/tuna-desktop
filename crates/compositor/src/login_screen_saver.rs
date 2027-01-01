//! `org.gnome.ScreenSaver` and the idle screen shield at the login screen
//! (`--greeter`).
//!
//! GNOME 51's login screen answers it: gnome-shell creates its screen
//! shield in the `gdm` mode too (`main.js` `if (LoginManager.canLock())`,
//! true under GDM), whose `ScreenSaverDBus` (`shellDBus.js`) owns
//! `org.gnome.Shell.ScreenShield`, and the activatable
//! `org.gnome.ScreenSaver` service (`js/dbusServices/screensaver`) forwards
//! to it. Nothing owns `org.gnome.Shell` in Tuna's login session, so that
//! service bails out (`dbusService.js`, "Bail out when not running under
//! gnome-shell") and exits 0. When it exits before its name request lands,
//! dbus-broker keeps the activation pending, as it retires one only when
//! the unit fails (bus1/dbus-broker#209), and does not start the service
//! again: every caller waits out its own 25 s timeout. gsd-power and
//! gsd-usb-protection call it at startup, and xdg-desktop-portal-gtk's
//! inhibit backend opens a synchronous auto-starting proxy to it
//! (1.15.3 `inhibit.c`), which held xdg-desktop-portal and the greeter's
//! first portal call, so the login screen appeared 25 s late (marlin-vm
//! runs 46285973263 and 46295257436, after boot and after logout).
//!
//! The compositor answers instead, and its [`Shield`] is GNOME's shield
//! as `screenShield.js` runs it in the `gdm` mode, where `showDialog()`
//! leaves it locked (`_isLocked`) for good:
//! - gnome-session's presence going idle (`_onStatusChanged`, at the
//!   greeter's `org.gnome.desktop.session idle-delay`) fades the login
//!   screen to black over the long lightbox (`STANDARD_FADE_TIME`) and
//!   starts the activation time; the faded screen activates the shield:
//!   `ActiveChanged(true)`, on which gsd-power blanks the display (DPMS).
//! - `SetActive(true)` (gsd-power on lid close with `lock-enabled` off)
//!   activates it: the curtain's ease, a beat, the short fade, then
//!   `ActiveChanged(true)`.
//! - Input lights the lightboxes off at once (`_onUserBecameActive`, the
//!   locked branch): the shield stays active, as GNOME's login screen's
//!   does, and gsd-power turns the display on through its own idle watch.
//! - `SetActive(false)` deactivates it (`_continueDeactivate`, greeter
//!   branch): `WakeUpScreen`, no activation time, `ActiveChanged(false)`.
//! - Resuming from sleep wakes an active shield (`_wakeUpScreen`).
//!
//! The fade is the compositor's own black overlay over the greeter, and
//! the durations follow the greeter user's motion policy (GNOME's
//! `adjustAnimationTime`). One deliberate difference: `Lock` fails at once.
//! GDM's dconf sets `org.gnome.desktop.lockdown disable-lock-screen`
//! (`00-upstream-settings`), so the shield's `lock()` returns without
//! showing a lock screen and gnome-shell's `LockAsync`, which answers on
//! `lock-screen-shown`, never replies: gsd-power's synchronous `Lock`
//! (`lock_screensaver`) would wait out its timeout, the very stall this
//! module removes.
//!
//! It replaces an instance that is still bailing out (gnome-shell's
//! service allows replacement), and its owning the name completes an
//! activation already pending. A user session's shell serves the name
//! itself (`shell-common/src/screensaver.rs`).

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use tuna_shell_control::MotionPolicy;
use zbus::interface;
use zbus::object_server::SignalEmitter;

pub const NAME: &str = "org.gnome.ScreenSaver";
pub const PATH: &str = "/org/gnome/ScreenSaver";

/// gnome-session's presence (`gsm-presence.c`), which the shield follows.
const PRESENCE_NAME: &str = "org.gnome.SessionManager";
const PRESENCE_PATH: &str = "/org/gnome/SessionManager/Presence";
const PRESENCE_IFACE: &str = "org.gnome.SessionManager.Presence";
/// `GSM_PRESENCE_STATUS_IDLE` (`GnomeSession.PresenceStatus.IDLE`).
const PRESENCE_IDLE: u32 = 3;

/// `screenShield.js`: the long fade when the session goes idle.
const STANDARD_FADE_MS: f64 = 10_000.0;
/// `screenShield.js`: the short fade and the beat before it.
const MANUAL_FADE_MS: f64 = 300.0;
/// `overview.js` `ANIMATION_TIME`: the curtain's ease in `_resetLockScreen`.
const CURTAIN_MS: f64 = 250.0;

const NO_LOCK: &str = "the login screen has no lock screen";

/// What the shield tells the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    ActiveChanged(bool),
    WakeUpScreen,
}

/// One of the shield's black lightboxes (`lightbox.js`): `lightOn` eases
/// it to opaque (`EASE_OUT_QUAD`) and notifies `active` when done;
/// `lightOff()` hides it at once.
#[derive(Debug, Clone, Copy, Default)]
struct Lightbox {
    fade: Option<Fade>,
    /// The fade's end was notified (`notify::active`).
    done: bool,
}

#[derive(Debug, Clone, Copy)]
struct Fade {
    start: Instant,
    duration: Duration,
    from: f32,
}

impl Lightbox {
    fn alpha(&self, now: Instant) -> f32 {
        let Some(fade) = self.fade else {
            return 0.0;
        };
        if fade.duration.is_zero() {
            return 1.0;
        }
        let progress = (now.saturating_duration_since(fade.start).as_secs_f32()
            / fade.duration.as_secs_f32())
        .clamp(0.0, 1.0);
        fade.from + (1.0 - fade.from) * (1.0 - (1.0 - progress).powi(2))
    }

    fn light_on(&mut self, now: Instant, duration: Duration) {
        let from = self.alpha(now);
        self.fade = Some(Fade {
            start: now,
            duration,
            from,
        });
        self.done = false;
    }

    fn light_off(&mut self) {
        *self = Self::default();
    }

    fn visible(&self) -> bool {
        self.fade.is_some()
    }

    /// When the running fade ends and is still to be notified.
    fn end(&self) -> Option<Instant> {
        self.fade
            .filter(|_| !self.done)
            .map(|fade| fade.start + fade.duration)
    }
}

/// `_lockScreenState` (`MessageTray.State`): hiding takes no time here,
/// as the greeter's deactivation does not animate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Curtain {
    #[default]
    Hidden,
    /// `_resetLockScreen` with animation: shown at the ease's end.
    Showing(Instant),
    Shown,
}

/// GNOME's login-screen shield (`screenShield.js` in the `gdm` mode).
#[derive(Debug, Default)]
pub struct Shield {
    /// `_activationTime`.
    activation: Option<Instant>,
    /// `_isActive`: `GetActive` and `ActiveChanged`.
    active: bool,
    curtain: Curtain,
    /// `_longLightbox`: the idle fade.
    long: Lightbox,
    /// `_shortLightbox`: `activate()`'s fade.
    short: Lightbox,
    /// `_becameActiveId`: the next input lights the lightboxes off.
    watching: bool,
    /// `_lockScreenShown`'s beat before the short fade.
    beat: Option<Instant>,
    motion: MotionPolicy,
}

impl Shield {
    pub fn set_motion(&mut self, motion: MotionPolicy) {
        self.motion = motion;
    }

    /// GNOME's `adjustAnimationTime`.
    fn adjust(&self, ms: f64) -> Duration {
        Duration::from_secs_f64(self.motion.adjust_ms(ms).max(0.0) / 1000.0)
    }

    pub fn active(&self) -> bool {
        self.active
    }

    /// `GetActiveTime`: whole seconds since the activation began.
    pub fn active_time(&self, now: Instant) -> u32 {
        self.activation.map_or(0, |since| {
            u32::try_from(now.saturating_duration_since(since).as_secs()).unwrap_or(u32::MAX)
        })
    }

    /// How dark the login screen is: both lightboxes over it.
    pub fn alpha(&self, now: Instant) -> f32 {
        1.0 - (1.0 - self.long.alpha(now)) * (1.0 - self.short.alpha(now))
    }

    /// `_onStatusChanged`: only idle matters; a long fade already
    /// showing goes on.
    pub fn presence(&mut self, now: Instant, status: u32, out: &mut Vec<Signal>) {
        if status != PRESENCE_IDLE || self.long.visible() {
            return;
        }
        self.activation.get_or_insert(now);
        // `shouldLock` is false: the login screen is locked already.
        let fade = self.adjust(STANDARD_FADE_MS);
        self.activate_fade(Lightboxes::Long, now, fade);
        self.advance(now, out);
    }

    /// `SetActive`: `activate(true)` or `deactivate(false)`.
    pub fn set_active(&mut self, now: Instant, active: bool, out: &mut Vec<Signal>) {
        if active {
            self.activate(now, true, out);
        } else {
            self.deactivate(out);
        }
        self.advance(now, out);
    }

    /// Input (`_onUserBecameActive` through its user-active watch).
    pub fn user_active(&mut self) {
        if self.watching {
            self.became_active();
        }
    }

    /// Resumed from sleep (`_prepareForSleep(false)` → `_wakeUpScreen`).
    pub fn wake_up_screen(&mut self, out: &mut Vec<Signal>) {
        if !self.active {
            return;
        }
        self.became_active();
        out.push(Signal::WakeUpScreen);
    }

    /// Run what came due by `now`: the fades' ends, the curtain, the beat.
    pub fn advance(&mut self, now: Instant, out: &mut Vec<Signal>) {
        loop {
            let due = [
                self.long.end().map(|at| (at, Due::Long)),
                self.short.end().map(|at| (at, Due::Short)),
                match self.curtain {
                    Curtain::Showing(at) => Some((at, Due::Curtain)),
                    _ => None,
                },
                self.beat.map(|at| (at, Due::Beat)),
            ]
            .into_iter()
            .flatten()
            .filter(|(at, _)| *at <= now)
            .min_by_key(|(at, _)| *at);
            let Some((at, due)) = due else {
                return;
            };
            match due {
                // `_onLongLightbox`.
                Due::Long => {
                    self.long.done = true;
                    self.activate(at, false, out);
                }
                // `_onShortLightbox`.
                Due::Short => {
                    self.short.done = true;
                    self.set_is_active(true, out);
                }
                Due::Curtain => self.lock_screen_shown(at, true, out),
                Due::Beat => {
                    self.beat = None;
                    let fade = self.adjust(MANUAL_FADE_MS);
                    self.activate_fade(Lightboxes::Short, at, fade);
                }
            }
        }
    }

    /// When [`advance`](Self::advance) has work: `now` while a fade is
    /// drawn, so every frame shows it.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let fading = [self.long.end(), self.short.end()]
            .into_iter()
            .flatten()
            .map(|_| now);
        let curtain = match self.curtain {
            Curtain::Showing(at) => Some(at),
            _ => None,
        };
        fading.chain(curtain).chain(self.beat).min()
    }

    fn activate(&mut self, now: Instant, animate: bool, out: &mut Vec<Signal>) {
        self.activation.get_or_insert(now);
        // `_resetLockScreen` resets only a hidden shield.
        if self.curtain != Curtain::Hidden {
            return;
        }
        if animate {
            self.curtain = Curtain::Showing(now + self.adjust(CURTAIN_MS));
        } else {
            self.lock_screen_shown(now, false, out);
        }
    }

    /// `_lockScreenShown` with `fadeToBlack`.
    fn lock_screen_shown(&mut self, now: Instant, animate_fade: bool, out: &mut Vec<Signal>) {
        self.curtain = Curtain::Shown;
        if animate_fade {
            // A GLib timeout: not an animation, not adjusted.
            self.beat = Some(now + Duration::from_secs_f64(MANUAL_FADE_MS / 1000.0));
        } else {
            self.activate_fade(Lightboxes::Short, now, Duration::ZERO);
            self.set_is_active(true, out);
        }
    }

    fn activate_fade(&mut self, which: Lightboxes, now: Instant, duration: Duration) {
        match which {
            Lightboxes::Long => self.long.light_on(now, duration),
            Lightboxes::Short => self.short.light_on(now, duration),
        }
        self.watching = true;
    }

    /// `_onUserBecameActive`: locked, so the lightboxes go off and the
    /// shield stays as it is.
    fn became_active(&mut self) {
        self.watching = false;
        self.long.light_off();
        self.short.light_off();
    }

    /// `deactivate(false)` → `_continueDeactivate`, the greeter's branch:
    /// the lightboxes, the watch and the dialog stay.
    fn deactivate(&mut self, out: &mut Vec<Signal>) {
        self.curtain = Curtain::Hidden;
        out.push(Signal::WakeUpScreen);
        self.activation = None;
        self.set_is_active(false, out);
    }

    /// `_setActive`: signalled only when it changes.
    fn set_is_active(&mut self, active: bool, out: &mut Vec<Signal>) {
        if self.active != active {
            self.active = active;
            out.push(Signal::ActiveChanged(active));
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Due {
    Long,
    Short,
    Curtain,
    Beat,
}

#[derive(Debug, Clone, Copy)]
enum Lightboxes {
    Long,
    Short,
}

struct Shared {
    shield: Mutex<Shield>,
    wake: crate::wake::Wake,
    conn: OnceLock<zbus::Connection>,
    signals: crate::dbus_signals::SignalQueue,
}

impl Shared {
    /// Change the shield and queue what it signals, in order, under its
    /// lock; the event loop never waits on the bus.
    fn update<R>(&self, change: impl FnOnce(&mut Shield, &mut Vec<Signal>) -> R) -> R {
        let mut shield = self.shield.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out = Vec::new();
        let result = change(&mut shield, &mut out);
        for signal in out {
            self.emit(signal);
        }
        result
    }

    fn emit(&self, signal: Signal) {
        match signal {
            Signal::ActiveChanged(active) => {
                eprintln!("tuna-compositor: login screen shield active={active}");
            }
            Signal::WakeUpScreen => {
                eprintln!("tuna-compositor: login screen shield woke the screen")
            }
        }
        let Some(conn) = self.conn.get().cloned() else {
            return;
        };
        self.signals.emit(async move {
            match signal {
                Signal::ActiveChanged(active) => {
                    conn.emit_signal(None::<()>, PATH, NAME, "ActiveChanged", &(active,))
                        .await
                }
                Signal::WakeUpScreen => {
                    conn.emit_signal(None::<()>, PATH, NAME, "WakeUpScreen", &())
                        .await
                }
            }
        });
    }

    /// A change from the bus: the event loop draws and times it.
    fn update_from_bus<R>(&self, change: impl FnOnce(&mut Shield, &mut Vec<Signal>) -> R) -> R {
        let result = self.update(change);
        self.wake.signal();
        result
    }
}

struct Service {
    shared: Arc<Shared>,
}

#[interface(name = "org.gnome.ScreenSaver")]
impl Service {
    fn lock(&self) -> zbus::fdo::Result<()> {
        Err(zbus::fdo::Error::NotSupported(NO_LOCK.into()))
    }

    fn get_active(&self) -> bool {
        self.shared.update(|shield, _| shield.active())
    }

    fn set_active(&self, active: bool) {
        self.shared
            .update_from_bus(|shield, out| shield.set_active(Instant::now(), active, out));
    }

    /// Seconds since the shield began to activate.
    fn get_active_time(&self) -> u32 {
        self.shared
            .update(|shield, _| shield.active_time(Instant::now()))
    }

    #[zbus(signal)]
    async fn active_changed(emitter: &SignalEmitter<'_>, active: bool) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn wake_up_screen(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// The runtime's handle on the login screen's shield.
#[derive(Clone)]
pub struct LoginScreenSaver {
    shared: Arc<Shared>,
}

impl LoginScreenSaver {
    fn new() -> Self {
        Self {
            shared: Arc::new(Shared {
                shield: Mutex::default(),
                wake: crate::wake::Wake::default(),
                conn: OnceLock::new(),
                signals: crate::dbus_signals::SignalQueue::new("tuna-login-screen-saver-signals"),
            }),
        }
    }

    /// Serve it on the session bus from a thread for the compositor's
    /// life, following gnome-session's presence.
    pub fn start() -> Self {
        let saver = Self::new();
        let serving = saver.clone();
        let _ = std::thread::Builder::new()
            .name("tuna-login-screen-saver".into())
            .spawn(
                move || match serving.serve(zbus::connection::Builder::session()) {
                    Ok(conn) => {
                        eprintln!("tuna-compositor: serving {NAME}");
                        if let Err(e) = serving.follow_presence(&conn) {
                            eprintln!("tuna-compositor: {NAME}: no gnome-session presence: {e}");
                        }
                        // zbus's runtime serves the connection in the
                        // background while this thread parks; keep it alive.
                        loop {
                            std::thread::park();
                        }
                    }
                    Err(e) => eprintln!("tuna-compositor: {NAME}: {e}"),
                },
            );
        saver
    }

    /// Connect through `builder`, serve the interface and take [`NAME`],
    /// replacing an owner that allows it. The connection keeps serving
    /// while it is held.
    fn serve(&self, builder: zbus::connection::Builder<'_>) -> zbus::Result<zbus::Connection> {
        let service = Service {
            shared: self.shared.clone(),
        };
        let conn = zbus::block_on(builder.serve_at(PATH, service).build())?;
        let _ = self.shared.conn.set(conn.clone());
        // Queued rather than refused when the owner does not allow
        // replacement: the name comes to the compositor once that owner exits.
        let flags = zbus::fdo::RequestNameFlags::REPLACE_EXISTING;
        zbus::block_on(conn.request_name_with_flags(NAME, flags))?;
        Ok(conn)
    }

    /// `GnomeSession.Presence`: its status once the proxy is up, then
    /// every `StatusChanged`, from whichever process owns the name.
    /// Blocks while the connection lives.
    fn follow_presence(&self, conn: &zbus::Connection) -> zbus::Result<()> {
        use futures_lite::StreamExt as _;
        zbus::block_on(async {
            let presence: zbus::Proxy<'_> = zbus::proxy::Builder::new(conn)
                .destination(PRESENCE_NAME)
                .path(PRESENCE_PATH)
                .interface(PRESENCE_IFACE)
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await?;
            let mut changes = presence.receive_signal("StatusChanged").await?;
            if let Ok(status) = presence.get_property::<u32>("status").await {
                self.presence(status);
            }
            while let Some(message) = changes.next().await {
                if let Ok(status) = message.body().deserialize::<u32>() {
                    self.presence(status);
                }
            }
            Ok(())
        })
    }

    fn presence(&self, status: u32) {
        if status == PRESENCE_IDLE {
            eprintln!("tuna-compositor: login screen shield: gnome-session presence idle");
        }
        self.shared
            .update_from_bus(|shield, out| shield.presence(Instant::now(), status, out));
    }

    pub(crate) fn set_wake(&self, wake: &crate::wake::Wake) {
        self.shared.wake.connect(wake);
    }

    /// The greeter user's motion policy times the fades.
    pub fn set_motion(&self, motion: MotionPolicy) {
        self.shared.update(|shield, _| shield.set_motion(motion));
    }

    /// The user did something.
    pub fn user_active(&self) {
        self.shared.update(|shield, _| shield.user_active());
    }

    /// The system resumed from sleep.
    pub fn wake_up_screen(&self) {
        self.shared.update(|shield, out| shield.wake_up_screen(out));
    }

    /// Run what came due; called once per loop tick.
    pub fn tick(&self, now: Instant) {
        self.shared.update(|shield, out| shield.advance(now, out));
    }

    /// The black over the login screen.
    pub fn alpha(&self, now: Instant) -> f32 {
        self.shared.update(|shield, _| shield.alpha(now))
    }

    /// When [`tick`](Self::tick) next has work.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        self.shared.update(|shield, _| shield.next_deadline(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use tuna_shell_control::MotionLevel;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn advanced(shield: &mut Shield, at: Instant) -> Vec<Signal> {
        let mut out = Vec::new();
        shield.advance(at, &mut out);
        out
    }

    /// The idle fade: ten seconds of GNOME's ease-out to black, the
    /// activation time from its start, then active.
    #[test]
    fn presence_idle_fades_to_black_then_activates() {
        let t0 = Instant::now();
        let mut shield = Shield::default();
        let mut out = Vec::new();
        shield.presence(t0, 0, &mut out);
        assert_eq!(shield.alpha(t0), 0.0, "available is not idle");
        assert_eq!(shield.next_deadline(t0), None);
        shield.presence(t0, PRESENCE_IDLE, &mut out);
        assert!(out.is_empty());
        assert_eq!(shield.alpha(t0), 0.0);
        assert_eq!(
            shield.next_deadline(t0),
            Some(t0),
            "every frame shows the fade"
        );
        assert!((shield.alpha(t0 + ms(5_000)) - 0.75).abs() < 1e-4);
        assert!(advanced(&mut shield, t0 + ms(9_999)).is_empty());
        assert!(!shield.active());
        assert_eq!(
            shield.active_time(t0 + ms(9_999)),
            9,
            "counted from the idle"
        );
        // A second idle while the fade shows changes nothing.
        shield.presence(t0 + ms(9_000), PRESENCE_IDLE, &mut out);
        assert!(out.is_empty());
        assert_eq!(
            advanced(&mut shield, t0 + ms(10_000)),
            [Signal::ActiveChanged(true)]
        );
        assert!(shield.active());
        assert_eq!(shield.alpha(t0 + ms(10_000)), 1.0);
        assert_eq!(shield.next_deadline(t0 + ms(10_000)), None);
        assert_eq!(shield.active_time(t0 + ms(75_500)), 75);
    }

    /// GNOME's login screen is locked for good: input lifts the black at
    /// once and leaves the shield active, its activation time running;
    /// the next idle fades again without a second ActiveChanged.
    #[test]
    fn input_lifts_the_black_and_the_shield_stays_active() {
        let t0 = Instant::now();
        let mut shield = Shield::default();
        let mut out = Vec::new();
        shield.presence(t0, PRESENCE_IDLE, &mut out);
        advanced(&mut shield, t0 + ms(10_000));
        shield.user_active();
        assert_eq!(shield.alpha(t0 + ms(10_001)), 0.0);
        assert!(shield.active());
        assert_eq!(shield.active_time(t0 + ms(12_000)), 12);
        // Only the first input after a fade is the shield's.
        shield.user_active();
        shield.presence(t0 + ms(320_000), PRESENCE_IDLE, &mut out);
        assert!((shield.alpha(t0 + ms(325_000)) - 0.75).abs() < 1e-4);
        assert!(advanced(&mut shield, t0 + ms(330_000)).is_empty());
        assert_eq!(shield.alpha(t0 + ms(330_000)), 1.0);
        assert!(out.is_empty());
    }

    /// Input during the fade lifts it before the shield activates; the
    /// activation time stays from the idle, as GNOME's does.
    #[test]
    fn input_during_the_fade_cancels_it() {
        let t0 = Instant::now();
        let mut shield = Shield::default();
        let mut out = Vec::new();
        shield.presence(t0, PRESENCE_IDLE, &mut out);
        shield.user_active();
        assert_eq!(shield.alpha(t0 + ms(4_000)), 0.0);
        assert!(advanced(&mut shield, t0 + ms(20_000)).is_empty());
        assert!(!shield.active());
        assert_eq!(shield.next_deadline(t0 + ms(20_000)), None);
        assert_eq!(shield.active_time(t0 + ms(20_000)), 20);
    }

    /// gsd-power's `SetActive(true)`: the curtain (250 ms), the beat
    /// (300 ms), the short fade (300 ms), then active.
    #[test]
    fn set_active_true_fades_quickly_then_activates() {
        let t0 = Instant::now();
        let mut shield = Shield::default();
        let mut out = Vec::new();
        shield.set_active(t0, true, &mut out);
        assert!(out.is_empty(), "active only once the short fade is done");
        assert_eq!(shield.next_deadline(t0), Some(t0 + ms(250)));
        assert!(advanced(&mut shield, t0 + ms(250)).is_empty());
        assert_eq!(shield.next_deadline(t0 + ms(250)), Some(t0 + ms(550)));
        assert_eq!(shield.alpha(t0 + ms(549)), 0.0);
        assert!(advanced(&mut shield, t0 + ms(700)).is_empty());
        assert!((shield.alpha(t0 + ms(700)) - 0.75).abs() < 1e-4);
        assert_eq!(
            advanced(&mut shield, t0 + ms(850)),
            [Signal::ActiveChanged(true)]
        );
        assert_eq!(shield.alpha(t0 + ms(850)), 1.0);
        assert_eq!(shield.active_time(t0 + ms(1_850)), 1);
        // Shown already: a second SetActive(true) starts nothing.
        shield.user_active();
        shield.set_active(t0 + ms(2_000), true, &mut out);
        assert!(out.is_empty());
        assert_eq!(shield.next_deadline(t0 + ms(2_000)), None);
    }

    /// `SetActive(false)` wakes the screen and deactivates; after it,
    /// `SetActive(true)` activates again.
    #[test]
    fn set_active_false_wakes_and_deactivates() {
        let t0 = Instant::now();
        let mut shield = Shield::default();
        let mut out = Vec::new();
        shield.set_active(t0, false, &mut out);
        assert_eq!(out, [Signal::WakeUpScreen], "inactive: a wake only");
        out.clear();
        shield.presence(t0, PRESENCE_IDLE, &mut out);
        advanced(&mut shield, t0 + ms(10_000));
        shield.set_active(t0 + ms(11_000), false, &mut out);
        assert_eq!(out, [Signal::WakeUpScreen, Signal::ActiveChanged(false)]);
        assert!(!shield.active());
        assert_eq!(shield.active_time(t0 + ms(30_000)), 0);
        out.clear();
        shield.user_active();
        shield.set_active(t0 + ms(40_000), true, &mut out);
        assert_eq!(
            advanced(&mut shield, t0 + ms(40_850)),
            [Signal::ActiveChanged(true)]
        );
    }

    /// Resume wakes an active shield only.
    #[test]
    fn resume_wakes_an_active_shield() {
        let t0 = Instant::now();
        let mut shield = Shield::default();
        let mut out = Vec::new();
        shield.wake_up_screen(&mut out);
        assert!(out.is_empty());
        shield.presence(t0, PRESENCE_IDLE, &mut out);
        advanced(&mut shield, t0 + ms(10_000));
        shield.wake_up_screen(&mut out);
        assert_eq!(out, [Signal::WakeUpScreen]);
        assert_eq!(shield.alpha(t0 + ms(10_000)), 0.0);
        assert!(shield.active());
    }

    /// Animations off: no fade, active at the idle; the slow-down
    /// factor stretches the fade.
    #[test]
    fn the_motion_policy_times_the_fades() {
        let t0 = Instant::now();
        let mut shield = Shield::default();
        shield.set_motion(MotionPolicy::new(MotionLevel::Off, 1.0));
        let mut out = Vec::new();
        shield.presence(t0, PRESENCE_IDLE, &mut out);
        assert_eq!(out, [Signal::ActiveChanged(true)]);
        assert_eq!(shield.alpha(t0), 1.0);

        let mut shield = Shield::default();
        shield.set_motion(MotionPolicy::new(MotionLevel::Full, 2.0));
        out.clear();
        shield.presence(t0, PRESENCE_IDLE, &mut out);
        assert!(advanced(&mut shield, t0 + ms(19_999)).is_empty());
        assert_eq!(
            advanced(&mut shield, t0 + ms(20_000)),
            [Signal::ActiveChanged(true)]
        );
    }

    struct Bus(Child, String);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn private_bus() -> Bus {
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("private test bus starts");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Bus(daemon, address.trim().to_owned())
    }

    fn builder(bus: &Bus) -> zbus::connection::Builder<'_> {
        zbus::connection::Builder::address(bus.1.as_str()).method_timeout(Duration::from_secs(5))
    }

    fn call(
        caller: &zbus::Connection,
        method: &str,
        body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    ) -> zbus::Result<zbus::Message> {
        zbus::block_on(caller.call_method(Some(NAME), PATH, Some(NAME), method, body))
    }

    fn reply<T: serde::de::DeserializeOwned + zbus::zvariant::Type>(
        caller: &zbus::Connection,
        method: &str,
    ) -> T {
        call(caller, method, &())
            .unwrap()
            .body()
            .deserialize()
            .unwrap()
    }

    /// gnome-session's presence, as `gsm-presence.c` exports it.
    struct Presence;

    #[interface(name = "org.gnome.SessionManager.Presence")]
    impl Presence {
        #[zbus(property, name = "status")]
        fn status(&self) -> u32 {
            0
        }

        #[zbus(signal, name = "StatusChanged")]
        async fn status_signal(emitter: &SignalEmitter<'_>, status: u32) -> zbus::Result<()>;
    }

    /// The screen saver's signals as a caller sees them.
    fn signals(caller: &zbus::Connection) -> zbus::MessageStream {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(NAME)
            .build()
            .unwrap();
        zbus::block_on(zbus::MessageStream::for_match_rule(rule, caller, None)).unwrap()
    }

    fn next_signal(stream: &mut zbus::MessageStream) -> (String, Option<bool>) {
        let message = zbus::block_on(futures_lite::StreamExt::next(stream))
            .unwrap()
            .unwrap();
        let member = message.header().member().unwrap().to_string();
        let active = (member == "ActiveChanged").then(|| message.body().deserialize().unwrap());
        (member, active)
    }

    /// gnome-shell's bailing service holds the name with
    /// ALLOW_REPLACEMENT; the compositor takes it over and answers at
    /// once: inactive, no Lock.
    #[test]
    fn the_login_screen_takes_the_name_and_refuses_a_lock() {
        let bus = private_bus();
        let bailing = zbus::block_on(builder(&bus).build()).unwrap();
        let flags = zbus::fdo::RequestNameFlags::ALLOW_REPLACEMENT;
        assert_eq!(
            zbus::block_on(bailing.request_name_with_flags(NAME, flags)).unwrap(),
            zbus::fdo::RequestNameReply::PrimaryOwner
        );

        let saver = LoginScreenSaver::new();
        let served = saver.serve(builder(&bus)).unwrap();

        let caller = zbus::block_on(builder(&bus).build()).unwrap();
        let owner = zbus::block_on(async {
            let dbus = zbus::fdo::DBusProxy::new(&caller).await?;
            dbus.get_name_owner(NAME.try_into().unwrap()).await
        })
        .unwrap();
        assert_eq!(
            owner.as_str(),
            served.unique_name().unwrap().as_str(),
            "the compositor replaced the bailing owner"
        );
        assert!(!reply::<bool>(&caller, "GetActive"));
        assert_eq!(reply::<u32>(&caller, "GetActiveTime"), 0);
        // GNOME's greeter shield wakes the screen on any deactivation.
        let mut stream = signals(&caller);
        call(&caller, "SetActive", &(false,)).unwrap();
        assert_eq!(next_signal(&mut stream), ("WakeUpScreen".into(), None));
        // zbus decodes the org.freedesktop.DBus.Error.NotSupported reply.
        match call(&caller, "Lock", &()) {
            Err(zbus::Error::FDO(error)) => {
                assert_eq!(*error, zbus::fdo::Error::NotSupported(NO_LOCK.into()));
            }
            other => panic!("Lock must be refused: {other:?}"),
        }
    }

    /// gnome-session's presence going idle (from a process that starts
    /// after the compositor) fades and activates the shield; input lifts
    /// the black and keeps it active; SetActive(false) deactivates it and
    /// SetActive(true) activates it again.
    #[test]
    fn presence_idle_and_set_active_drive_the_bus() {
        let bus = private_bus();
        let saver = LoginScreenSaver::new();
        let conn = saver.serve(builder(&bus)).unwrap();
        let following = saver.clone();
        let (followed, presence_up) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = followed.send(());
            let _ = following.follow_presence(&conn);
        });
        presence_up.recv().unwrap();
        let caller = zbus::block_on(builder(&bus).build()).unwrap();
        let mut stream = signals(&caller);

        let session = zbus::block_on(
            builder(&bus)
                .serve_at(PRESENCE_PATH, Presence)
                .name(PRESENCE_NAME)
                .build(),
        )
        .unwrap();
        let emitter = SignalEmitter::new(&session, PRESENCE_PATH).unwrap();
        // The stranger's idle is not gnome-session's.
        let stranger = zbus::block_on(builder(&bus).build()).unwrap();
        let start = Instant::now();
        let deadline = start + Duration::from_secs(10);
        while saver.next_deadline(Instant::now()).is_none() {
            assert!(
                Instant::now() < deadline,
                "gnome-session's idle never arrived"
            );
            zbus::block_on(stranger.emit_signal(
                None::<()>,
                PRESENCE_PATH,
                PRESENCE_IFACE,
                "StatusChanged",
                &(PRESENCE_IDLE,),
            ))
            .unwrap();
            std::thread::sleep(ms(50));
            assert!(
                saver.next_deadline(Instant::now()).is_none(),
                "a stranger's StatusChanged started the fade"
            );
            zbus::block_on(Presence::status_signal(&emitter, PRESENCE_IDLE)).unwrap();
            // Lost when the watcher has not subscribed yet, so the loop sends
            // it again. Otherwise wait for it: arriving in the next round it
            // would pass for the stranger's.
            let arrival = Instant::now() + Duration::from_secs(2);
            while saver.next_deadline(Instant::now()).is_none() && Instant::now() < arrival {
                std::thread::sleep(ms(10));
            }
        }
        assert!(saver.alpha(Instant::now() + ms(5_000)) > 0.5);
        saver.tick(Instant::now() + ms(10_000));
        assert_eq!(
            next_signal(&mut stream),
            ("ActiveChanged".into(), Some(true))
        );
        assert!(reply::<bool>(&caller, "GetActive"));
        assert_eq!(saver.alpha(Instant::now() + ms(10_000)), 1.0);

        saver.user_active();
        assert_eq!(saver.alpha(Instant::now()), 0.0);
        assert!(
            reply::<bool>(&caller, "GetActive"),
            "GNOME's login screen stays active"
        );

        call(&caller, "SetActive", &(false,)).unwrap();
        assert_eq!(next_signal(&mut stream), ("WakeUpScreen".into(), None));
        assert_eq!(
            next_signal(&mut stream),
            ("ActiveChanged".into(), Some(false))
        );
        assert!(!reply::<bool>(&caller, "GetActive"));
        assert_eq!(reply::<u32>(&caller, "GetActiveTime"), 0);

        call(&caller, "SetActive", &(true,)).unwrap();
        saver.tick(Instant::now() + ms(250));
        saver.tick(Instant::now() + ms(550));
        saver.tick(Instant::now() + ms(850));
        assert_eq!(
            next_signal(&mut stream),
            ("ActiveChanged".into(), Some(true))
        );
        assert!(reply::<bool>(&caller, "GetActive"));
        match call(&caller, "Lock", &()) {
            Err(zbus::Error::FDO(error)) => {
                assert_eq!(*error, zbus::fdo::Error::NotSupported(NO_LOCK.into()));
            }
            other => panic!("Lock must stay refused: {other:?}"),
        }
    }
}
