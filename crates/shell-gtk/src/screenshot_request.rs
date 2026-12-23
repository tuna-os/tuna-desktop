//! Interactive screenshots for apps: GNOME 51's `InteractiveScreenshot`
//! (screenshot.js `ScreenshotService.InteractiveScreenshotAsync`), which
//! xdg-desktop-portal-gnome calls for a Screenshot request with
//! `interactive` set.
//!
//! The compositor owns `org.gnome.Shell.Screenshot` and admits the caller;
//! it then asks this private object to show the screenshot UI
//! (`tuna_shell_control::screenshot_ui`). The user's own Capture is the
//! consent: nothing is returned for a UI that was closed, locked away or
//! kept off the disk by lockdown.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use tuna_shell_control::screenshot_ui::{COMPOSITOR_NAME, INTERACTIVE_SCREENSHOT, INTERFACE, PATH};

use crate::screenshot_ui::ScreenshotUi;

/// Told the saved file, or `None` when there is none.
pub type Done = Box<dyn FnOnce(Option<PathBuf>)>;

/// The requests one opening of the screenshot UI answers.
#[derive(Default)]
pub struct Requests(RefCell<Vec<Done>>);

impl Requests {
    pub fn add(&self, done: Done) {
        self.0.borrow_mut().push(done);
    }

    /// Everyone waiting, who are then this opening's no more: a capture
    /// takes them before it closes the UI, which answers the rest.
    pub fn take(&self) -> Waiting {
        Waiting(self.0.take())
    }
}

#[must_use = "a waiting request must be answered"]
pub struct Waiting(Vec<Done>);

impl Waiting {
    pub fn finish(self, file: Option<PathBuf>) {
        for done in self.0 {
            done(file.clone());
        }
    }
}

/// GNOME's `(success, uri)` reply for the saved `file`.
fn reply(file: Option<&Path>) -> (bool, String) {
    match file {
        Some(file) => (true, gio::File::for_path(file).uri().to_string()),
        None => (false, String::new()),
    }
}

/// `org.tuna.shell.screenshot interactive-portal`: on, as GNOME 51, unless
/// switched off. Read per request.
fn enabled() -> bool {
    crate::settings("org.tuna.shell.screenshot").is_none_or(|settings| {
        let known = settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key("interactive-portal"));
        !known || settings.boolean("interactive-portal")
    })
}

/// Export the object on the shell's session connection.
pub fn serve(ui: &Rc<ScreenshotUi>) {
    let ui = ui.clone();
    gio::bus_get(
        gio::BusType::Session,
        gio::Cancellable::NONE,
        move |conn| match conn {
            Ok(conn) => {
                if let Err(e) = register(&conn, Rc::new(move |done| ui.open_for_request(done))) {
                    eprintln!("tuna-shell-gtk: {INTERFACE} object: {e}");
                }
            }
            Err(e) => eprintln!("tuna-shell-gtk: {INTERFACE}: no session bus: {e}"),
        },
    );
}

/// Serve [`INTERFACE`] on `conn`, opening the UI through `open`.
fn register(
    conn: &gio::DBusConnection,
    open: Rc<dyn Fn(Done)>,
) -> Result<gio::RegistrationId, glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(&format!(
        r#"<node><interface name="{INTERFACE}">
             <method name="{INTERACTIVE_SCREENSHOT}">
               <arg type="b" direction="out" name="success"/>
               <arg type="s" direction="out" name="uri"/>
             </method>
           </interface></node>"#
    ))?;
    let info = node
        .lookup_interface(INTERFACE)
        .expect("the interface XML names the interface");
    conn.register_object(PATH, &info)
        .method_call(move |conn, sender, _, _, _, _, invocation| {
            // Only the compositor asks: it has admitted the app's broker.
            let (sender, open) = (sender.map(str::to_owned), open.clone());
            conn.call(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "GetNameOwner",
                Some(&(COMPOSITOR_NAME,).to_variant()),
                glib::VariantTy::new("(s)").ok(),
                gio::DBusCallFlags::NONE,
                5_000,
                gio::Cancellable::NONE,
                move |owner| {
                    let owner = owner.ok().and_then(|o| o.get::<(String,)>());
                    if sender.is_none() || owner.map(|(owner,)| owner) != sender {
                        invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "only the compositor opens the screenshot UI",
                        );
                    } else if !enabled() {
                        invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.NotSupported",
                            "interactive portal screenshots are switched off",
                        );
                    } else {
                        open(Box::new(move |file| {
                            invocation.return_value(Some(&reply(file.as_deref()).to_variant()));
                        }));
                    }
                },
            );
        })
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_waiting_request_gets_the_picture_once() {
        let requests = Requests::default();
        let answers = Rc::new(RefCell::new(Vec::new()));
        for id in 0..2 {
            let answers = answers.clone();
            requests.add(Box::new(move |file| answers.borrow_mut().push((id, file))));
        }
        let file = PathBuf::from("/p/a.png");
        // A capture takes the requests, then closes the UI, which must not
        // answer them a second time.
        let waiting = requests.take();
        requests.take().finish(None);
        assert!(answers.borrow().is_empty());
        waiting.finish(Some(file.clone()));
        assert_eq!(
            *answers.borrow(),
            [(0, Some(file.clone())), (1, Some(file))]
        );
    }

    #[test]
    fn replies_follow_gnome() {
        assert_eq!(reply(None), (false, String::new()));
        assert_eq!(
            reply(Some(Path::new(
                "/home/u/Pictures/Screenshots/Screenshot From 2026-12-23 10-00-00.png"
            ))),
            (
                true,
                "file:///home/u/Pictures/Screenshots/Screenshot%20From%202026-12-23%2010-00-00.png"
                    .to_owned()
            )
        );
    }

    /// The object on a private bus: anyone but the compositor (the owner of
    /// `org.gnome.Shell.Screenshot`) is refused and opens nothing.
    #[test]
    fn only_the_compositor_opens_the_ui() {
        use std::io::BufRead;
        use std::process::{Child, Command, Stdio};
        struct Daemon(Child);
        impl Drop for Daemon {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut daemon = Daemon(
            Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("a private test bus (dbus-daemon) starts"),
        );
        let mut address = String::new();
        std::io::BufReader::new(daemon.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let connect = || {
            gio::DBusConnection::for_address_sync(
                address.trim(),
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                    | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                None,
                gio::Cancellable::NONE,
            )
            .expect("connects to the test bus")
        };
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let (shell, compositor, stranger) = (connect(), connect(), connect());
                compositor
                    .call_sync(
                        Some("org.freedesktop.DBus"),
                        "/org/freedesktop/DBus",
                        "org.freedesktop.DBus",
                        "RequestName",
                        Some(&(COMPOSITOR_NAME, 4u32).to_variant()),
                        None,
                        gio::DBusCallFlags::NONE,
                        5_000,
                        gio::Cancellable::NONE,
                    )
                    .unwrap();
                let opened = Rc::new(std::cell::Cell::new(0));
                let count = opened.clone();
                register(
                    &shell,
                    Rc::new(move |done| {
                        count.set(count.get() + 1);
                        done(Some(PathBuf::from("/p/a b.png")));
                    }),
                )
                .unwrap();
                let call = |from: &gio::DBusConnection| {
                    context.block_on(from.call_future(
                        shell.unique_name().as_deref(),
                        PATH,
                        INTERFACE,
                        INTERACTIVE_SCREENSHOT,
                        None,
                        None,
                        gio::DBusCallFlags::NONE,
                        5_000,
                    ))
                };
                let denied = call(&stranger).unwrap_err();
                assert!(denied.to_string().contains("AccessDenied"), "{denied}");
                assert_eq!(opened.get(), 0);
                assert_eq!(
                    call(&compositor).unwrap().get::<(bool, String)>(),
                    Some((true, "file:///p/a%20b.png".to_owned()))
                );
                assert_eq!(opened.get(), 1);
            })
            .unwrap();
    }
}
