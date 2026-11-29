//! `org.gnome.ScreenSaver` at the login screen (`--greeter`).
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
//! The compositor answers instead, exactly as GNOME's login screen does
//! while it is not idle (`screenShield.js`): `GetActive` false,
//! `GetActiveTime` 0 (no activation time), and `SetActive(false)` succeeds
//! and emits `WakeUpScreen` (`deactivate` → `_continueDeactivate` emits
//! `wake-up-screen` in the greeter too). Two deliberate differences:
//! - `Lock` fails at once. GDM's dconf sets `org.gnome.desktop.lockdown
//!   disable-lock-screen` (`00-upstream-settings`), so the shield's `lock()`
//!   returns without showing a lock screen and gnome-shell's `LockAsync`,
//!   which answers on `lock-screen-shown`, never replies: gsd-power's
//!   synchronous `Lock` (`lock_screensaver`) would wait out its timeout,
//!   the very stall this module removes.
//! - `SetActive(true)` is refused. GNOME's shield fades the login screen to
//!   black and goes active (and on presence idle), which Tuna's login
//!   screen has no shield for yet (docs/greeter.md).
//!
//! It replaces an instance that is still bailing out (gnome-shell's
//! service allows replacement), and its owning the name completes an
//! activation already pending. A user session's shell serves the name
//! itself (`shell-gtk/src/screensaver.rs`).

use zbus::interface;
use zbus::object_server::SignalEmitter;

pub const NAME: &str = "org.gnome.ScreenSaver";
pub const PATH: &str = "/org/gnome/ScreenSaver";

const NO_LOCK: &str = "the login screen has no lock screen";
const NO_SHIELD: &str = "the login screen has no screen shield";

struct LoginScreenSaver;

#[interface(name = "org.gnome.ScreenSaver")]
impl LoginScreenSaver {
    fn lock(&self) -> zbus::fdo::Result<()> {
        Err(zbus::fdo::Error::NotSupported(NO_LOCK.into()))
    }

    fn get_active(&self) -> bool {
        false
    }

    /// Deactivating wakes the screen, as GNOME's greeter shield does even
    /// when it was not active.
    async fn set_active(
        &self,
        active: bool,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        if active {
            return Err(zbus::fdo::Error::NotSupported(NO_SHIELD.into()));
        }
        Self::wake_up_screen(&emitter).await?;
        Ok(())
    }

    /// Seconds the shield has been active: never.
    fn get_active_time(&self) -> u32 {
        0
    }

    #[zbus(signal)]
    async fn active_changed(emitter: &SignalEmitter<'_>, active: bool) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn wake_up_screen(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// Connect through `builder`, serve the interface and take [`NAME`],
/// replacing an owner that allows it. The connection keeps serving while
/// it is held.
pub fn serve(builder: zbus::connection::Builder<'_>) -> zbus::Result<zbus::Connection> {
    let conn = zbus::block_on(builder.serve_at(PATH, LoginScreenSaver).build())?;
    // Queued rather than refused when the owner does not allow
    // replacement: the name comes to the compositor once that owner exits.
    let flags = zbus::fdo::RequestNameFlags::REPLACE_EXISTING;
    zbus::block_on(conn.request_name_with_flags(NAME, flags))?;
    Ok(conn)
}

/// Serve it on the session bus from a thread for the compositor's life.
pub fn start() {
    let _ = std::thread::Builder::new()
        .name("tuna-login-screen-saver".into())
        .spawn(|| match serve(zbus::connection::Builder::session()) {
            Ok(_conn) => {
                eprintln!("tuna-compositor: serving {NAME}");
                // zbus's runtime serves the connection in the background
                // while this thread parks; keep it alive.
                loop {
                    std::thread::park();
                }
            }
            Err(e) => eprintln!("tuna-compositor: {NAME}: {e}"),
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;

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

    /// gnome-shell's bailing service holds the name with
    /// ALLOW_REPLACEMENT; the compositor takes it over, and callers get
    /// the login screen's answers at once.
    #[test]
    fn the_login_screen_takes_the_name_and_answers_inactive_without_a_lock() {
        let bus = private_bus();
        let bailing = zbus::block_on(builder(&bus).build()).unwrap();
        let flags = zbus::fdo::RequestNameFlags::ALLOW_REPLACEMENT;
        assert_eq!(
            zbus::block_on(bailing.request_name_with_flags(NAME, flags)).unwrap(),
            zbus::fdo::RequestNameReply::PrimaryOwner
        );

        let served = serve(builder(&bus)).unwrap();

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
        let active: bool = call(&caller, "GetActive", &())
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        assert!(!active);
        let time: u32 = call(&caller, "GetActiveTime", &())
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        assert_eq!(time, 0);
        // GNOME's greeter shield wakes the screen on any deactivation.
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(NAME)
            .member("WakeUpScreen")
            .build()
            .unwrap();
        let mut wakes =
            zbus::block_on(zbus::MessageStream::for_match_rule(rule, &caller, None)).unwrap();
        call(&caller, "SetActive", &(false,)).unwrap();
        let wake = zbus::block_on(futures_lite::StreamExt::next(&mut wakes))
            .unwrap()
            .unwrap();
        assert_eq!(
            wake.header().sender().map(|s| s.as_str()),
            Some(served.unique_name().unwrap().as_str()),
            "the compositor woke the screen"
        );
        for (method, refused, message) in [
            ("Lock", call(&caller, "Lock", &()), NO_LOCK),
            (
                "SetActive(true)",
                call(&caller, "SetActive", &(true,)),
                NO_SHIELD,
            ),
        ] {
            // zbus decodes the org.freedesktop.DBus.Error.NotSupported reply.
            match refused {
                Err(zbus::Error::FDO(error)) => {
                    assert_eq!(
                        *error,
                        zbus::fdo::Error::NotSupported(message.into()),
                        "{method}"
                    );
                }
                other => panic!("{method} must be refused: {other:?}"),
            }
        }
    }
}
