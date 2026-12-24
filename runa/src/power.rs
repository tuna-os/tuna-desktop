//! Ending the session: what the power menu asks the session manager, and the
//! dialog the session manager asks its shell for.
//!
//! Nothing ends here. The manager (`tuna-compositor`, or gnome-session)
//! counts inhibitors, asks for confirmation through
//! `org.gnome.SessionManager.EndSessionDialog` and then acts.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use glib::Variant;

use tuna_shell_control::gsettings;

use crate::session::{BusyApp, PowerAction};
use crate::words::ntr;

const NAME: &str = "org.gnome.SessionManager";
const PATH: &str = "/org/gnome/SessionManager";
const INHIBITOR: &str = "org.gnome.SessionManager.Inhibitor";
const DIALOG: &str = "org.gnome.SessionManager.EndSessionDialog";
const DIALOG_PATH: &str = "/org/gnome/SessionManager/EndSessionDialog";
const DIALOG_XML: &str = r#"<node>
  <interface name="org.gnome.SessionManager.EndSessionDialog">
    <method name="Open">
      <arg type="u" direction="in"/>
      <arg type="u" direction="in"/>
      <arg type="u" direction="in"/>
      <arg type="ao" direction="in"/>
    </method>
    <method name="Close"/>
    <signal name="ConfirmedLogout"/>
    <signal name="ConfirmedReboot"/>
    <signal name="ConfirmedShutdown"/>
    <signal name="Canceled"/>
    <signal name="Closed"/>
  </interface>
</node>"#;

/// What this session can do, if [`allowed`]. In a window on another desktop, the session
/// manager may be that desktop's: only one that is this shell's own
/// compositor is asked for anything.
pub async fn offered(bus: &gio::DBusConnection) -> Vec<PowerAction> {
    let hardware = std::env::var("TUNA_SESSION_KIND").is_ok_and(|kind| kind == "hardware");
    let all: &[PowerAction] = match hardware {
        true => &[
            PowerAction::Suspend,
            PowerAction::Restart,
            PowerAction::PowerOff,
            PowerAction::LogOut,
        ],
        false if manager_is_our_compositor(bus).await => &[PowerAction::LogOut],
        false => &[],
    };
    all.to_vec()
}

/// Whether there is `action` when an administrator keeps (`kept`) the session from being ended. As
/// in GNOME, that is logging out, restarting and powering off.
pub fn offers(action: PowerAction, kept: bool) -> bool {
    action == PowerAction::Suspend || !kept
}

/// Whether the administrator allows `action` now.
fn allowed(action: PowerAction) -> bool {
    let kept = gsettings::settings("org.gnome.desktop.lockdown")
        .is_some_and(|s| s.boolean("disable-log-out"));
    offers(action, kept)
}

async fn manager_is_our_compositor(bus: &gio::DBusConnection) -> bool {
    let ask = async |method: &str, arg: &str| {
        let (dbus, args) = ("org.freedesktop.DBus", Some((arg,).to_variant()));
        let reply = call(bus, dbus, "/org/freedesktop/DBus", dbus, method, args, 5000).await;
        reply.ok().map(|r| r.child_value(0))
    };
    let Some(owner) = ask("GetNameOwner", NAME).await else {
        return false;
    };
    let pid = ask(
        "GetConnectionUnixProcessID",
        owner.str().unwrap_or_default(),
    )
    .await;
    pid.and_then(|p| p.get::<u32>()) == Some(std::os::unix::process::parent_id())
}

async fn call(
    bus: &gio::DBusConnection,
    name: &str,
    path: &str,
    iface: &str,
    method: &str,
    args: Option<Variant>,
    timeout: i32,
) -> Result<Variant, glib::Error> {
    let flags = gio::DBusCallFlags::NONE;
    let (name, args) = (Some(name), args.as_ref());
    bus.call_future(name, path, iface, method, args, None, flags, timeout)
        .await
}

/// Asks the session manager. It answers when the dialog has been.
pub async fn ask(bus: &gio::DBusConnection, action: PowerAction) {
    if !allowed(action) {
        eprintln!("runa-tuna: {action:?} refused by administrator policy");
        return;
    }
    let (method, args) = match action {
        PowerAction::Suspend => ("Suspend", None),
        PowerAction::Restart => ("Reboot", None),
        PowerAction::PowerOff => ("Shutdown", None),
        PowerAction::LogOut => ("Logout", Some((0u32,).to_variant())),
    };
    match call(bus, NAME, PATH, NAME, method, args, i32::MAX).await {
        Err(e) if !e.matches(gio::IOErrorEnum::Cancelled) => {
            eprintln!("runa-tuna: {method}: {e}");
        }
        _ => {}
    }
}

/// The dialog the session manager wants.
pub struct Wanted {
    pub action: PowerAction,
    pub seconds: u32,
    pub busy: Vec<BusyApp>,
}

/// The dialog's object on the session bus.
pub struct EndSession {
    bus: gio::DBusConnection,
    timer: RefCell<Option<glib::SourceId>>,
}

impl EndSession {
    /// Serves the dialog. `show` gets what to show, or `None` to close it.
    pub fn serve(
        bus: &gio::DBusConnection,
        show: impl Fn(Option<Wanted>) + 'static,
    ) -> Result<Rc<Self>, glib::Error> {
        let info = gio::DBusNodeInfo::for_xml(DIALOG_XML)?
            .lookup_interface(DIALOG)
            .expect("it is in the XML");
        let show = Rc::new(show);
        bus.register_object(DIALOG_PATH, &info)
            .method_call(move |bus, _, _, _, method, args, call| {
                if method == "Close" {
                    show(None);
                    return call.return_value(None);
                }
                let Some((action, seconds, paths)) = open_args(&args) else {
                    return call.return_dbus_error(
                        "org.gnome.Shell.ModalDialog.Error.UnknownType",
                        "Unknown dialog type requested",
                    );
                };
                let show = show.clone();
                glib::spawn_future_local(async move {
                    let mut busy = Vec::new();
                    for path in paths {
                        busy.extend(busy_app(&bus, &path).await);
                    }
                    // It may have changed meanwhile.
                    if !allowed(action) {
                        return call.return_dbus_error(
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "Ending the session is disabled by the administrator",
                        );
                    }
                    show(Some(Wanted {
                        action,
                        seconds,
                        busy,
                    }));
                    call.return_value(None);
                });
            })
            .build()?;
        Ok(Rc::new(Self {
            bus: bus.clone(),
            timer: RefCell::default(),
        }))
    }

    /// Runs `tick` every second until it returns false, or [`Self::answer`].
    pub fn count_down(&self, mut tick: impl FnMut() -> bool + 'static) {
        self.stop();
        let id = glib::timeout_add_local(Duration::from_secs(1), move || match tick() {
            true => glib::ControlFlow::Continue,
            false => glib::ControlFlow::Break,
        });
        *self.timer.borrow_mut() = Some(id);
    }

    /// Forgets a timer that has ended itself.
    pub fn forget(&self) {
        self.timer.take();
    }

    pub fn stop(&self) {
        if let Some(id) = self.timer.take() {
            id.remove();
        }
    }

    /// Tells the session manager: `None` is Cancel, and so is what isn't [`allowed`] any more.
    pub fn answer(&self, confirmed: Option<PowerAction>) {
        self.stop();
        let said = match confirmed.filter(|a| allowed(*a)) {
            Some(PowerAction::LogOut) => "ConfirmedLogout",
            Some(PowerAction::Restart) => "ConfirmedReboot",
            Some(PowerAction::PowerOff) => "ConfirmedShutdown",
            Some(PowerAction::Suspend) | None => "Canceled",
        };
        for signal in [said, "Closed"] {
            if let Err(e) = self
                .bus
                .emit_signal(None, DIALOG_PATH, DIALOG, signal, None)
            {
                eprintln!("runa-tuna: {signal}: {e}");
            }
        }
    }
}

/// `Open`'s type, seconds and inhibitors.
fn open_args(args: &Variant) -> Option<(PowerAction, u32, Vec<String>)> {
    if args.type_().as_str() != "(uuuao)" {
        return None;
    }
    let action = match args.child_value(0).get::<u32>()? {
        0 => PowerAction::LogOut,
        1 => PowerAction::PowerOff,
        // 3 also installs updates, which the session manager sees to.
        2 | 3 => PowerAction::Restart,
        _ => return None,
    };
    let paths = args.child_value(3);
    let paths = paths.iter().filter_map(|p| p.str().map(str::to_owned));
    Some((action, args.child_value(2).get()?, paths.collect()))
}

/// The app behind an inhibitor of logging out, with its reason.
async fn busy_app(bus: &gio::DBusConnection, path: &str) -> Option<BusyApp> {
    let get = async |method: &str| {
        let reply = call(bus, NAME, path, INHIBITOR, method, None, 5000).await;
        reply.ok().map(|r| r.child_value(0))
    };
    const LOGOUT: u32 = 1;
    if get("GetFlags").await?.get::<u32>()? & LOGOUT == 0 {
        return None;
    }
    let app: String = get("GetAppId").await?.get()?;
    Some(BusyApp {
        app: app.trim_end_matches(".desktop").to_owned(),
        reason: get("GetReason").await?.get()?,
    })
}

/// What the dialog says with `left` of `total` seconds to go.
pub fn countdown(action: PowerAction, total: u32, left: u32) -> String {
    let left = rounded(total, left);
    let left = left.into();
    match action {
        PowerAction::Restart => ntr(
            "The system will restart automatically in %d second",
            "The system will restart automatically in %d seconds",
            left,
        ),
        PowerAction::PowerOff => ntr(
            "The system will power off automatically in %d second",
            "The system will power off automatically in %d seconds",
            left,
        ),
        _ => ntr(
            "You will be logged out automatically in %d second",
            "You will be logged out automatically in %d seconds",
            left,
        ),
    }
}

/// GNOME counts in tens until the last ten seconds.
fn rounded(total: u32, left: u32) -> u32 {
    match left {
        0..=10 => left,
        _ => (left.div_ceil(10) * 10).min(total),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_in_tens_then_ones() {
        let shown = |left| rounded(60, left);
        assert_eq!(
            [60, 59, 51, 50, 11, 10, 9, 1].map(shown),
            [60, 60, 60, 50, 20, 10, 9, 1]
        );
        assert_eq!(rounded(45, 44), 45);
        assert_eq!(
            countdown(PowerAction::LogOut, 60, 1),
            "You will be logged out automatically in 1 second"
        );
    }

    #[test]
    fn an_administrator_can_keep_the_session() {
        use PowerAction::*;
        let left = |kept| [Suspend, Restart, PowerOff, LogOut].map(|a| offers(a, kept));
        assert_eq!(left(false), [true; 4]);
        assert_eq!(left(true), [true, false, false, false]);
    }

    #[test]
    fn open_takes_only_what_it_knows() {
        let args = |kind: u32| (kind, 0u32, 60u32, Vec::<glib::variant::ObjectPath>::new());
        let action = |kind| open_args(&args(kind).to_variant()).map(|(a, s, _)| (a, s));
        assert_eq!(action(0), Some((PowerAction::LogOut, 60)));
        assert_eq!(action(1), Some((PowerAction::PowerOff, 60)));
        assert_eq!(action(2), Some((PowerAction::Restart, 60)));
        assert_eq!(action(9), None);
        assert!(open_args(&("junk",).to_variant()).is_none());
    }
}
