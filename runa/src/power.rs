//! Ending the session: what the power menu asks the session manager, and the
//! dialog the session manager asks its shell for.
//!
//! Nothing ends here. The manager (`tuna-compositor`, or gnome-session)
//! counts inhibitors, asks for confirmation through
//! `org.gnome.SessionManager.EndSessionDialog` and then acts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use glib::Variant;

use tuna_shell_control::gsettings;

use crate::end_session::{
    Account, BOOT_LOADER_MENU_TIMEOUT_US, Content, END_SESSION_DIALOG_IFACE as DIALOG,
    END_SESSION_DIALOG_PATH as DIALOG_PATH, END_SESSION_DIALOG_XML as DIALOG_XML, FollowedAccount,
    LOGIND, MANAGER_IFACE, MANAGER_PATH, OtherSession, PostUpdate, UpdateState, action_allowed,
    can_reboot_to_boot_loader_menu, confirmed_signal, display_seconds, follow_account,
    menu_actions, offline_update_state, open_args, open_type, other_sessions, post_update,
    session_format, tell_updates,
};
use crate::session::{BusyApp, PowerAction};
use crate::words::{fill, ntr, ptr, ptrs};

const NAME: &str = "org.gnome.SessionManager";
const PATH: &str = "/org/gnome/SessionManager";
const INHIBITOR: &str = "org.gnome.SessionManager.Inhibitor";

/// Whether this is a session of its own, rather than a window on another desktop.
pub fn hardware() -> bool {
    std::env::var("TUNA_SESSION_KIND").is_ok_and(|kind| kind == "hardware")
}

/// What this session can do, if [`allowed`]. In a window on another desktop, the session
/// manager may be that desktop's: only one that is this shell's own
/// compositor is asked for anything.
pub async fn offered(bus: &gio::DBusConnection) -> Vec<PowerAction> {
    match hardware() {
        true => menu_actions(false).to_vec(),
        false if manager_is_our_compositor(bus).await => menu_actions(true).to_vec(),
        false => Vec::new(),
    }
}

/// Whether the administrator allows `action` now.
fn allowed(action: PowerAction) -> bool {
    let kept = gsettings::settings("org.gnome.desktop.lockdown")
        .is_some_and(|s| s.boolean("disable-log-out"));
    action_allowed(action, !kept)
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
    pub content: Content,
    pub seconds: u32,
    pub busy: Vec<BusyApp>,
    /// The check box to install updates, where there is one.
    pub install: bool,
    /// The computer can restart into its boot menu, as far as logind has said.
    pub boot_menu: bool,
    /// Whom it is about.
    pub people: Option<Rc<People>>,
}

/// What becomes of the dialog.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    No,
    Yes,
    /// A restart into the boot menu.
    BootMenu,
}

/// Whether the computer can restart into its boot menu.
pub async fn has_boot_menu() -> bool {
    match gio::bus_get_future(gio::BusType::System).await {
        Ok(system) => can_reboot_to_boot_loader_menu(&system).await,
        Err(_) => false,
    }
}

/// Has logind show the boot menu at the next restart.
async fn show_boot_menu() -> Result<Variant, glib::Error> {
    let system = gio::bus_get_future(gio::BusType::System).await?;
    let time = Some((BOOT_LOADER_MENU_TIMEOUT_US,).to_variant());
    let method = "SetRebootToBootLoaderMenu";
    call(
        &system,
        LOGIND,
        MANAGER_PATH,
        MANAGER_IFACE,
        method,
        time,
        25_000,
    )
    .await
}

impl Wanted {
    /// Whether the check box is there and checked.
    pub fn checked(&self) -> bool {
        self.content.checkbox_visible() && self.install
    }

    /// The title, the text and the button that goes on, with `left` seconds to go.
    pub fn says(&self, left: u32) -> (String, String, &'static str) {
        let action = self.content.action;
        let body = countdown(action, self.seconds, left);
        let left = display_seconds(self.seconds, left).into();
        let name = self.people.as_ref().and_then(|p| p.own.borrow().clone());
        match (action, name) {
            (PowerAction::Restart, _) if self.content.update_restart => (
                ptr("title", "Restart & Install Updates"),
                ntr(
                    "The system will automatically restart and install updates in %d second",
                    "The system will automatically restart and install updates in %d seconds",
                    left,
                ),
                ptrs("button", "Restart & Install"),
            ),
            (PowerAction::Restart, _) => (
                match self.checked() {
                    true => ptr("title", "Install Updates & Restart"),
                    false => ptr("title", "Restart"),
                },
                body,
                ptrs("button", "Restart"),
            ),
            (PowerAction::PowerOff, _) => (
                match self.checked() {
                    true => ptr("title", "Install Updates & Power Off"),
                    false => ptr("title", "Power Off"),
                },
                body,
                ptrs("button", "Power Off"),
            ),
            (_, Some(name)) => {
                let body = ntr(
                    "%s will be logged out automatically in %d second",
                    "%s will be logged out automatically in %d seconds",
                    left,
                );
                (
                    ptr("title", "Log Out %s").replacen("%s", &name, 1),
                    body.replacen("%s", &name, 1),
                    ptrs("button", "Log Out"),
                )
            }
            (_, None) => (ptr("title", "Log Out"), body, ptrs("button", "Log Out")),
        }
    }
}

/// Gets the picture of whoever has changed.
type Changed = dyn Fn(Option<&str>);

/// The people a dialog names, as AccountsService knows them for as long as this lives: the user who
/// logs out, or those who are signed in too when the computer goes off.
pub struct People {
    own: RefCell<Option<String>>,
    others: RefCell<Vec<(OtherSession, Option<Account>)>>,
    followed: RefCell<Vec<Rc<FollowedAccount>>>,
    changed: Box<Changed>,
}

impl People {
    /// AccountsService keeps the name of a picture's file when the picture changes.
    pub fn find(content: Content, changed: impl Fn(Option<&str>) + 'static) -> Rc<Self> {
        let people = Rc::new(Self {
            own: RefCell::default(),
            others: RefCell::default(),
            followed: RefCell::default(),
            changed: Box::new(changed),
        });
        let weak = Rc::downgrade(&people);
        glib::spawn_future_local(async move {
            let Ok(system) = gio::bus_get_future(gio::BusType::System).await else {
                return;
            };
            let others = match content.shows_other_sessions() {
                true => other_sessions(&system).await,
                false => Vec::new(),
            };
            let Some(people) = weak.upgrade() else { return };
            if !content.shows_other_sessions() {
                let user = glib::user_name();
                people.follow(&system, &user.to_string_lossy(), |people, account| {
                    *people.own.borrow_mut() = account.map(|a| a.real_name);
                });
                return;
            }
            let names: Vec<_> = others.iter().map(|o| o.user_name.clone()).collect();
            *people.others.borrow_mut() = others.into_iter().map(|o| (o, None)).collect();
            for (i, name) in names.iter().enumerate() {
                people.follow(&system, name, move |people, account| {
                    people.others.borrow_mut()[i].1 = account;
                });
            }
            (people.changed)(None);
        });
        people
    }

    fn follow(
        self: &Rc<Self>,
        system: &gio::DBusConnection,
        user: &str,
        set: impl Fn(&Self, Option<Account>) + 'static,
    ) {
        let weak = Rc::downgrade(self);
        let followed = follow_account(system, user, move |account| {
            if let Some(people) = weak.upgrade() {
                let picture = account.as_ref().and_then(|a| a.icon.clone());
                set(&people, account);
                (people.changed)(picture.as_deref());
            }
        });
        self.followed.borrow_mut().push(followed);
    }

    /// The others, each with the file of a picture.
    pub fn others(&self) -> Vec<(String, Option<String>)> {
        let others = self.others.borrow();
        let others = others.iter().map(|(session, account)| {
            let picture = account.as_ref().and_then(|a| a.icon.clone());
            (label(session, account.as_ref()), picture)
        });
        others.collect()
    }
}

/// What a session of somebody else is called.
fn label(session: &OtherSession, account: Option<&Account>) -> String {
    match session_format(session.remote, &session.kind) {
        Some(format) => fill(
            format,
            &[account.map_or(&*session.user_name, |a| &*a.real_name)],
        ),
        None => session.user_name.clone(),
    }
}

/// The dialog's object on the session bus.
pub struct EndSession {
    bus: gio::DBusConnection,
    timer: RefCell<Option<glib::SourceId>>,
    /// Counts what the session manager asks, so that nothing late answers something newer.
    asked: Cell<u64>,
    /// The session manager waits for an answer.
    open: Cell<bool>,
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
        let served = Rc::new(Self {
            bus: bus.clone(),
            timer: RefCell::default(),
            asked: Cell::default(),
            open: Cell::default(),
        });
        let own = served.clone();
        bus.register_object(DIALOG_PATH, &info)
            .method_call(move |_, _, _, _, method, args, call| {
                if method == "Close" {
                    own.next();
                    show(None);
                    if own.open.replace(false) {
                        own.emit("Closed");
                    }
                    return call.return_value(None);
                }
                let asked = open_args(&args);
                let asked = asked.and_then(|(kind, s, busy)| Some((open_type(kind)?, s, busy)));
                let Some(((action, update_restart), seconds, paths)) = asked else {
                    return call.return_dbus_error(
                        "org.gnome.Shell.ModalDialog.Error.UnknownType",
                        "Unknown dialog type requested",
                    );
                };
                // It takes the place of what is open, which gets no answer.
                let turn = own.next();
                own.open.set(false);
                show(None);
                let (own, show) = (own.clone(), show.clone());
                glib::spawn_future_local(async move {
                    let updates = offline_update_state(&own.bus).await;
                    let mut busy = Vec::new();
                    for path in paths {
                        busy.extend(busy_app(&own.bus, &path).await);
                    }
                    if own.asked.get() != turn {
                        return call.return_dbus_error(
                            "org.freedesktop.DBus.Error.Cancelled",
                            "The end-session dialog request was superseded",
                        );
                    }
                    // It may have changed meanwhile.
                    if !allowed(action) {
                        return call.return_dbus_error(
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "Ending the session is disabled by the administrator",
                        );
                    }
                    own.open.set(true);
                    show(Some(wanted(action, update_restart, updates, seconds, busy)));
                    call.return_value(None);
                });
            })
            .build()?;
        Ok(served)
    }

    fn next(&self) -> u64 {
        self.asked.set(self.asked.get() + 1);
        self.asked.get()
    }

    fn emit(&self, signal: &str) {
        let sent = self
            .bus
            .emit_signal(None, DIALOG_PATH, DIALOG, signal, None);
        if let Err(e) = sent {
            eprintln!("runa-tuna: {signal}: {e}");
        }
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

    /// Tells the session manager. What isn't [`allowed`] any more is a Cancel. gnome-software hears
    /// first what is to become of its updates, and logind of the boot menu.
    pub fn answer(self: &Rc<Self>, wanted: &Wanted, answer: Choice) {
        self.stop();
        let action = wanted.content.action;
        let signal = confirmed_signal(action).filter(|_| answer != Choice::No && allowed(action));
        let Some(signal) = signal else {
            return self.said("Canceled");
        };
        let plan = post_update(wanted.content, wanted.checked(), signal);
        let boot_menu = answer == Choice::BootMenu;
        if plan == PostUpdate::Nothing && !boot_menu {
            return self.said(signal);
        }
        let (own, turn) = (self.clone(), self.asked.get());
        glib::spawn_future_local(async move {
            if boot_menu && let Err(e) = show_boot_menu().await {
                eprintln!("runa-tuna: the boot menu: {e}");
            }
            if own.asked.get() != turn {
                return;
            }
            let signal = tell_updates(&own.bus, plan, signal).await;
            if own.asked.get() == turn {
                own.said(if allowed(action) { signal } else { "Canceled" });
            }
        });
    }

    fn said(&self, signal: &str) {
        self.open.set(false);
        self.emit(signal);
        self.emit("Closed");
    }
}

/// What to show once gnome-software has said whether there are `updates`. Scheduled ones are
/// installed by any restart.
fn wanted(
    action: PowerAction,
    update_restart: bool,
    updates: Option<UpdateState>,
    seconds: u32,
    busy: Vec<BusyApp>,
) -> Wanted {
    let scheduled = action == PowerAction::Restart && updates == Some(UpdateState::Scheduled);
    let content = Content {
        action,
        update_restart: update_restart || scheduled,
        updates,
    };
    Wanted {
        content,
        seconds,
        busy,
        install: content.checkbox_visible(),
        boot_menu: false,
        people: None,
    }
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
    let left = display_seconds(total, left).into();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn of(kind: u32, updates: Option<UpdateState>) -> Wanted {
        let (action, update_restart) = open_type(kind).unwrap();
        wanted(action, update_restart, updates, 60, Vec::new())
    }

    #[test]
    fn counts_in_tens_then_ones() {
        let says = |left| of(0, None).says(left).1;
        let in_seconds = |n| format!("You will be logged out automatically in {n} seconds");
        assert_eq!(says(59), in_seconds(60));
        assert_eq!(says(11), in_seconds(20));
        assert_eq!(says(9), in_seconds(9));
        assert_eq!(says(1), "You will be logged out automatically in 1 second");
    }

    #[test]
    fn the_dialog_says_what_the_gtk_shells_does() {
        use UpdateState::{Prepared, Scheduled};
        for kind in 0..=3 {
            for updates in [
                None,
                Some(UpdateState::None),
                Some(Prepared),
                Some(Scheduled),
            ] {
                for install in [false, true] {
                    let mut wanted = of(kind, updates);
                    wanted.install = install;
                    let theirs = wanted.content.text(wanted.checked(), None, 60);
                    assert_eq!(wanted.says(60), theirs, "{kind} {updates:?} {install}");
                }
            }
        }
        // Whoever logs out is named.
        let mut wanted = of(0, None);
        wanted.people = Some(Rc::new(People {
            own: RefCell::new(Some("Ada %d".into())),
            others: RefCell::default(),
            followed: RefCell::default(),
            changed: Box::new(|_| ()),
        }));
        assert_eq!(
            wanted.says(1),
            wanted.content.text(false, Some("Ada %d"), 1)
        );
    }

    #[test]
    fn scheduled_updates_come_with_any_restart() {
        use UpdateState::{Prepared, Scheduled};
        assert!(of(3, None).content.update_restart);
        assert!(of(2, Some(Scheduled)).content.update_restart);
        assert!(!of(2, Some(Prepared)).content.update_restart);
        assert!(!of(1, Some(Scheduled)).content.update_restart);
        // The others offer it.
        let checked = |kind, updates| of(kind, updates).checked();
        assert!(checked(1, Some(Scheduled)) && checked(2, Some(Prepared)));
        assert!(!checked(0, Some(Prepared)) && !checked(2, Some(UpdateState::None)));
    }

    #[test]
    fn others_are_called_as_in_the_gtk_shell() {
        let account = Account {
            real_name: "Bob %s Builder".into(),
            icon: None,
        };
        for (remote, kind) in [(false, "wayland"), (false, "tty"), (true, "tty")] {
            let session = OtherSession {
                user_name: "bob".into(),
                remote,
                kind: kind.into(),
            };
            for account in [None, Some(&account)] {
                let name = account.map(|a| &*a.real_name);
                let theirs = crate::end_session::session_label("bob", name, remote, kind);
                assert_eq!(label(&session, account), theirs);
            }
        }
    }

    #[test]
    fn an_administrator_can_keep_the_session() {
        use PowerAction::*;
        let left =
            |kept: bool| [Suspend, Restart, PowerOff, LogOut].map(|a| action_allowed(a, !kept));
        assert_eq!(left(false), [true; 4]);
        assert_eq!(left(true), [true, false, false, false]);
    }

    #[test]
    fn open_takes_only_what_it_knows() {
        let args = |kind: u32| (kind, 0u32, 60u32, Vec::<glib::variant::ObjectPath>::new());
        let action = |kind| {
            let (kind, seconds, _) = open_args(&args(kind).to_variant())?;
            Some((open_type(kind)?.0, seconds))
        };
        assert_eq!(action(0), Some((PowerAction::LogOut, 60)));
        assert_eq!(action(1), Some((PowerAction::PowerOff, 60)));
        assert_eq!(action(2), Some((PowerAction::Restart, 60)));
        assert_eq!(action(9), None);
        assert!(open_args(&("junk",).to_variant()).is_none());
    }
}
