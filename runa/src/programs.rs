//! What other programs ask of the shell over `org.gnome.Shell`, whose service ([`shell_dbus`]) and
//! list of callers are the GTK shell's.

use std::collections::BTreeMap;
use std::rc::Rc;

use gio::prelude::*;
use tuna_shell_control::AcceleratorGrab;

use crate::compass_windows::Backend;
use crate::session::Osd;
use crate::shell_dbus::{self, AcceleratorRequest, OsdRequest, Service, ShellActions};
use crate::words::tr;

/// What a program asked for.
#[derive(Debug, PartialEq)]
pub enum Asked {
    Osd(Osd),
    FocusSearch,
    ShowApplications,
    /// The labels to show, by connector, in place of those before.
    Labels(BTreeMap<String, String>),
}

/// The shell, as far as the service knows it.
pub struct Programs {
    /// Called in the middle of a D-Bus call.
    pub ask: Box<dyn Fn(Asked)>,
    pub overview: Box<dyn Fn() -> bool>,
    pub grab: Box<dyn Fn(Vec<AcceleratorGrab>) -> Option<AcceleratorRequest>>,
    /// Lets the program that a key belongs to come to the front.
    pub token: Box<dyn Fn() -> Option<String>>,
}

impl ShellActions for Programs {
    fn show_osd(&self, request: &OsdRequest) {
        if let Some(osd) = osd(request) {
            (self.ask)(Asked::Osd(osd));
        }
    }

    fn focus_search(&self) {
        (self.ask)(Asked::FocusSearch);
    }

    fn show_applications(&self) {
        (self.ask)(Asked::ShowApplications);
    }

    fn overview_active(&self) -> bool {
        (self.overview)()
    }

    fn set_monitor_labels(&self, labels: &BTreeMap<String, String>) {
        (self.ask)(Asked::Labels(labels.clone()));
    }

    fn set_accelerator_grabs(&self, grabs: Vec<AcceleratorGrab>) -> Option<AcceleratorRequest> {
        (self.grab)(grabs)
    }

    fn activation_token(&self) -> Option<String> {
        (self.token)()
    }
}

/// Takes the shell's name and answers under it.
pub fn start(programs: Programs, windows: Option<Rc<dyn Backend>>) -> Rc<Service> {
    shell_dbus::start(Rc::new(programs), windows)
}

/// `None` without an icon: GNOME shows nothing then.
fn osd(request: &OsdRequest) -> Option<Osd> {
    let icon = icon_name(request.icon.as_deref()?)?;
    let label = request.label.clone().unwrap_or_default();
    // The daemon says no more than this; a reader of the screen hears what the icon shows.
    let spoken = match &*label {
        "" if icon.starts_with("audio-") => &tr("Volume"),
        "" if icon.starts_with("microphone-") => &tr("Microphone"),
        "" if icon.starts_with("display-brightness") => &tr("Brightness"),
        "" if icon.starts_with("keyboard-brightness") => &tr("Keyboard Brightness"),
        label => label,
    };
    let finite = |n: Option<f64>| n.filter(|n| n.is_finite()).map(|n| n as f32);
    Some(Osd {
        spoken: spoken.to_owned(),
        level: finite(request.level),
        limit: finite(request.max_level).unwrap_or(1.0),
        label,
        icon,
        monitor: None,
    })
}

/// The first name of a serialized icon.
fn icon_name(icon: &str) -> Option<String> {
    let icon = gio::Icon::for_string(icon).ok()?;
    let themed = icon.downcast::<gio::ThemedIcon>().ok()?;
    themed.names().first().map(|n| n.to_string())
}

#[cfg(test)]
pub(crate) mod test_bus {
    use std::process::{Child, Command, Stdio};

    /// A session bus of our own.
    pub(crate) struct Bus(Child, pub(crate) String);

    impl Bus {
        pub(crate) fn new() -> Self {
            use std::io::{BufRead, BufReader};
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("dbus-daemon runs");
            let mut address = String::new();
            BufReader::new(child.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            Self(child, address.trim().to_owned())
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::process::Command;
    use std::time::{Duration, Instant};

    use super::test_bus::Bus;
    use super::*;

    #[test]
    fn an_osd_needs_an_icon_and_is_named_for_it() {
        let request = |icon: Option<&str>, label: Option<&str>| OsdRequest {
            icon: icon.map(Into::into),
            label: label.map(Into::into),
            level: Some(0.75),
            max_level: None,
        };
        assert_eq!(osd(&request(None, Some("Hello"))), None);
        let shown = osd(&request(Some("audio-volume-high-symbolic"), None)).unwrap();
        assert_eq!((&*shown.spoken, &*shown.label), ("Volume", ""));
        assert_eq!((shown.level, shown.limit), (Some(0.75), 1.0));
        let named = ". GThemedIcon input-keyboard-symbolic input-keyboard";
        let shown = osd(&request(Some(named), Some("English"))).unwrap();
        assert_eq!(shown.icon, "input-keyboard-symbolic");
        assert_eq!(shown.spoken, "English");
        let odd = OsdRequest {
            level: Some(f64::NAN),
            ..request(Some("x"), None)
        };
        assert_eq!(osd(&odd).unwrap().level, None);
    }

    fn wait(done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < end, "it never happened");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    type Reply = Result<glib::Variant, glib::Error>;

    /// Calls a method of the shell, which answers on this same thread.
    fn call(from: &gio::DBusConnection, interface: &str, method: &str, args: &str) -> Reply {
        let args = glib::Variant::parse(None, args).unwrap();
        let answer: Rc<RefCell<Option<Reply>>> = Rc::default();
        let heard = answer.clone();
        from.call(
            Some(shell_dbus::NAME),
            shell_dbus::PATH,
            interface,
            method,
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
            move |reply| *heard.borrow_mut() = Some(reply),
        );
        wait(|| answer.borrow().is_some());
        answer.take().unwrap()
    }

    fn own(bus: &gio::DBusConnection, name: &str) {
        let args = (name, 4u32).to_variant();
        let bus_name = "org.freedesktop.DBus";
        let done = Rc::new(Cell::new(false));
        let owned = done.clone();
        bus.call(
            Some(bus_name),
            "/org/freedesktop/DBus",
            bus_name,
            "RequestName",
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
            move |reply| {
                assert_eq!(reply.unwrap().get::<(u32,)>(), Some((1,)));
                owned.set(true);
            },
        );
        wait(|| done.get());
    }

    /// The whole service on a bus of its own: who may ask, what reaches the shell, and the keys.
    ///
    /// GLib keeps one session bus for a process, so this runs in a process of its own.
    #[test]
    fn programs_reach_the_shell_only_when_they_may() {
        const ALONE: &str = "RUNA_TEST_PROGRAMS_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let bus = Bus::new();
            let name = "programs::tests::programs_reach_the_shell_only_when_they_may";
            let run = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture"])
                .env(ALONE, &bus.1)
                .env("DBUS_SESSION_BUS_ADDRESS", &bus.1)
                .env_remove("TUNA_SHELL_DBUS_UNRESTRICTED")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&run.stdout) + String::from_utf8_lossy(&run.stderr);
            assert!(run.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let context = glib::MainContext::default();
        let _owner = context.acquire().unwrap();
        let connect = || {
            let address = std::env::var(ALONE).unwrap();
            let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
            let none = gio::Cancellable::NONE;
            gio::DBusConnection::for_address_sync(&address, flags, None, none).unwrap()
        };

        let asked: Rc<RefCell<Vec<Asked>>> = Rc::default();
        let tables: Rc<RefCell<Vec<Vec<AcceleratorGrab>>>> = Rc::default();
        let service = {
            let (asked, tables) = (asked.clone(), tables.clone());
            let programs = Programs {
                ask: Box::new(move |a| asked.borrow_mut().push(a)),
                overview: Box::new(|| true),
                grab: Box::new(move |grabs| {
                    tables.borrow_mut().push(grabs);
                    let id = tables.borrow().len() as u64;
                    Some(AcceleratorRequest { generation: 1, id })
                }),
                token: Box::new(|| Some("token-1".into())),
            };
            start(programs, None)
        };
        let ran: Rc<RefCell<Vec<usize>>> = Rc::default();
        let run = ran.clone();
        service.set_internal(
            &[("<Super>a".into(), 1, 0)],
            Rc::new(move |i, _| run.borrow_mut().push(i)),
        );
        service.command_result(1, true);

        let (stranger, keys) = (connect(), connect());
        own(&keys, "org.gnome.SettingsDaemon.MediaKeys");
        let (properties, shell) = ("org.freedesktop.DBus.Properties", "org.gnome.Shell");
        let version = "('org.gnome.Shell', 'ShellVersion')";
        let get = |args| call(&stranger, properties, "Get", args);
        // Until the name is taken.
        let end = Instant::now() + Duration::from_secs(10);
        while get(version).is_err() {
            assert!(Instant::now() < end, "nobody took org.gnome.Shell");
        }

        // Anybody may look.
        let read = |args| get(args).unwrap().child_value(0).as_variant().unwrap();
        assert_eq!(read(version).str(), Some(shell_dbus::SHELL_VERSION));
        assert_eq!(read("('org.gnome.Shell', 'Mode')").str(), Some("user"));
        let active = read("('org.gnome.Shell', 'OverviewActive')");
        assert_eq!(active.get::<bool>(), Some(true));

        let osd = "({'icon': <'audio-volume-high-symbolic'>, 'level': <0.5>},)";
        for (method, args) in [
            ("ShowOSD", osd),
            ("FocusSearch", "()"),
            ("ShowApplications", "()"),
            ("ShowMonitorLabels", "({'DP-1': <1>},)"),
            ("HideMonitorLabels", "()"),
            ("GrabAccelerator", "('XF86AudioPlay', uint32 1, uint32 0)"),
            (
                "GrabAccelerators",
                "([('XF86AudioPlay', uint32 1, uint32 0)],)",
            ),
            ("UngrabAccelerator", "(uint32 1,)"),
            ("UngrabAccelerators", "([uint32 1],)"),
        ] {
            let refused = call(&stranger, shell, method, args).unwrap_err();
            assert!(
                refused.matches(gio::DBusError::AccessDenied),
                "{method}: {refused}"
            );
        }
        // There is no way to run code in the shell, for anybody.
        for from in [&stranger, &keys] {
            let refused = call(from, shell, "Eval", "('1',)").unwrap_err();
            assert!(refused.matches(gio::DBusError::UnknownMethod), "{refused}");
        }
        assert!(asked.borrow().is_empty() && tables.borrow().len() == 1);

        for (method, args) in [
            ("ShowOSD", osd),
            ("FocusSearch", "()"),
            ("ShowApplications", "()"),
            ("ShowMonitorLabels", "({'DP-1': <1>},)"),
        ] {
            call(&keys, shell, method, args).unwrap();
        }
        let labels = BTreeMap::from([("DP-1".to_owned(), "1".to_owned())]);
        {
            let asked = asked.borrow();
            assert!(matches!(&asked[0], Asked::Osd(o) if o.level == Some(0.5)));
            let rest = [
                Asked::FocusSearch,
                Asked::ShowApplications,
                Asked::Labels(labels),
            ];
            assert_eq!(asked[1..], rest);
        }

        // A key is the program's once the compositor says so, and only then.
        type Heard = (u32, Option<String>);
        let heard: Rc<RefCell<Vec<Heard>>> = Rc::default();
        let hear = heard.clone();
        let _hears = keys.subscribe_to_signal(
            None,
            Some(shell),
            Some("AcceleratorActivated"),
            Some(shell_dbus::PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |s| {
                let more = glib::VariantDict::new(Some(&s.parameters.child_value(1)));
                let token = more.lookup("activation-token").unwrap();
                let action = s.parameters.child_value(0).get().unwrap();
                hear.borrow_mut().push((action, token));
            },
        );
        let answers = {
            let (service, tables) = (service.clone(), tables.clone());
            glib::timeout_add_local(Duration::from_millis(5), move || {
                service.command_result(tables.borrow().len() as u64, true);
                glib::ControlFlow::Continue
            })
        };
        let play = "('XF86AudioPlay', uint32 1, uint32 0)";
        let got = call(&keys, shell, "GrabAccelerator", play).unwrap();
        let (action,) = got.get::<(u32,)>().unwrap();
        assert_ne!(action, 0);
        let own_key = "('<Super>a', uint32 1, uint32 0)";
        let taken = call(&keys, shell, "GrabAccelerator", own_key).unwrap();
        assert_eq!(taken.get::<(u32,)>(), Some((0,)), "the shell has this key");
        service.accelerator_activated(action, 5, 1);
        wait(|| !heard.borrow().is_empty());
        assert_eq!(*heard.borrow(), [(action, Some("token-1".into()))]);
        let ours = tables.borrow().last().unwrap()[0].accelerator.action;
        service.accelerator_activated(ours, 6, 1);
        assert_eq!(*ran.borrow(), [0]);

        // What a program had goes with it.
        let before = tables.borrow().len();
        drop(_hears);
        keys.close_sync(gio::Cancellable::NONE).unwrap();
        wait(|| tables.borrow().len() > before);
        assert_eq!(tables.borrow().last().unwrap().len(), 1);
        wait(|| matches!(asked.borrow().last(), Some(Asked::Labels(l)) if l.is_empty()));
        answers.remove();
    }
}
