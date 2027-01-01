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
//!
//! The same object starts the colour picker (`color_picker.rs`) for the
//! portal's `PickColor`, where the click is the consent.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gio::prelude::*;
use tuna_shell_control::screenshot_ui::{
    COMPOSITOR_NAME, INTERACTIVE_SCREENSHOT, INTERFACE, PATH, PICK_COLOR,
};

use crate::color_picker::{Color, ColorPicker};
use crate::screenshot_ui::ScreenshotUi;

/// Told the saved file, or `None` when there is none.
pub type Done = Box<dyn FnOnce(Option<PathBuf>)>;

/// The requests one opening of the screenshot UI answers.
#[derive(Default)]
pub struct Requests(pub(crate) RefCell<Vec<Done>>);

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

/// Requests taken by a capture. Dropped unanswered (the capture failed on
/// its way), they are told there is no picture: an app never waits on one
/// that will not come.
#[must_use = "a waiting request must be answered"]
pub struct Waiting(Vec<Done>);

impl Waiting {
    pub fn finish(mut self, file: Option<PathBuf>) {
        self.answer(file);
    }

    fn answer(&mut self, file: Option<PathBuf>) {
        for done in self.0.drain(..) {
            done(file.clone());
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.answer(None);
    }
}

/// The `org.gnome.Shell.Screenshot` method and arguments of a direct
/// screenshot key: the focused `window` or the whole screen, saved to `into`
/// (empty: the compositor's default place). No flash is asked for: GNOME shows
/// no effect for these keys, and a white screen is harsh on the eyes (#3964).
pub fn direct_call(window: bool, into: &str) -> (&'static str, glib::Variant) {
    match window {
        true => ("ScreenshotWindow", (true, false, false, into).to_variant()),
        false => ("Screenshot", (false, false, into).to_variant()),
    }
}

/// The file `org.gnome.Shell.Screenshot` says it saved, from its
/// `(success, filename_used)` reply.
pub fn saved_file(reply: &glib::Variant) -> Option<PathBuf> {
    let (success, file) = reply.get::<(bool, String)>()?;
    (success && !file.is_empty()).then(|| PathBuf::from(file))
}

/// GNOME's `(success, uri)` reply for the saved `file`.
fn reply(file: Option<&Path>) -> (bool, String) {
    match file {
        Some(file) => (true, gio::File::for_path(file).uri().to_string()),
        None => (false, String::new()),
    }
}

/// The `(success, r, g, b)` reply for the picked `color`.
fn color_reply(color: Option<Color>) -> (bool, f64, f64, f64) {
    let (r, g, b) = color.unwrap_or_default();
    (color.is_some(), r, g, b)
}

const SCHEMA: &str = "org.tuna.shell.screenshot";
const ENABLED_KEY: &str = "interactive-portal";

/// `org.tuna.shell.screenshot interactive-portal`: on, as GNOME 51, unless
/// switched off. Also on without the schema or the key.
fn enabled(settings: Option<&gio::Settings>) -> bool {
    settings.is_none_or(|settings| {
        let known = settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(ENABLED_KEY));
        !known || settings.boolean(ENABLED_KEY)
    })
}

/// Export the object on the shell's session connection.
pub fn serve(ui: &Rc<ScreenshotUi>, picker: &Rc<ColorPicker>) {
    let (ui, picker) = (ui.clone(), picker.clone());
    gio::bus_get(
        gio::BusType::Session,
        gio::Cancellable::NONE,
        move |conn| match conn {
            Ok(conn) => {
                if let Err(e) = register(
                    &conn,
                    Rc::new(|| enabled(crate::settings(SCHEMA).as_ref())),
                    Rc::new(move |done| ui.open_for_request(done)),
                    Rc::new(move |done| picker.pick(done)),
                ) {
                    eprintln!("tuna-shell-gtk: {INTERFACE} object: {e}");
                }
            }
            Err(e) => eprintln!("tuna-shell-gtk: {INTERFACE}: no session bus: {e}"),
        },
    );
}

/// Serve [`INTERFACE`] on `conn`, opening the UI through `open` while
/// `enabled`, which is asked for every request, and the colour picker
/// through `pick`.
fn register(
    conn: &gio::DBusConnection,
    enabled: Rc<dyn Fn() -> bool>,
    open: Rc<dyn Fn(Done)>,
    pick: Rc<dyn Fn(crate::color_picker::Done)>,
) -> Result<gio::RegistrationId, glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(&format!(
        r#"<node><interface name="{INTERFACE}">
             <method name="{INTERACTIVE_SCREENSHOT}">
               <arg type="b" direction="out" name="success"/>
               <arg type="s" direction="out" name="uri"/>
             </method>
             <method name="{PICK_COLOR}">
               <arg type="b" direction="out" name="success"/>
               <arg type="d" direction="out" name="r"/>
               <arg type="d" direction="out" name="g"/>
               <arg type="d" direction="out" name="b"/>
             </method>
           </interface></node>"#
    ))?;
    let info = node
        .lookup_interface(INTERFACE)
        .expect("the interface XML names the interface");
    conn.register_object(PATH, &info)
        .method_call(move |conn, sender, _, _, method, _, invocation| {
            // Only the compositor asks: it has admitted the app's broker.
            let sender = sender.map(str::to_owned);
            let (enabled, open, pick) = (enabled.clone(), open.clone(), pick.clone());
            let picks = method == PICK_COLOR;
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
                    } else if picks {
                        pick(Box::new(move |color| {
                            invocation.return_value(Some(&color_reply(color).to_variant()));
                        }));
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

    /// A capture that fails on its way drops its requests: they are told
    /// so, once, rather than left waiting.
    #[test]
    fn a_dropped_capture_answers_without_a_picture() {
        let answers = Rc::new(RefCell::new(Vec::new()));
        let requests = Requests::default();
        let told = answers.clone();
        requests.add(Box::new(move |file| told.borrow_mut().push(file)));
        let waiting = requests.take();
        let done: Done = Box::new(move |file| waiting.finish(file));
        assert!(answers.borrow().is_empty());
        drop(done);
        assert_eq!(*answers.borrow(), [None]);
    }

    #[test]
    fn a_direct_screenshot_asks_for_no_flash() {
        let (method, args) = direct_call(false, "/p/a.png");
        assert_eq!(method, "Screenshot");
        assert_eq!(
            args.get::<(bool, bool, String)>(),
            Some((false, false, "/p/a.png".to_owned()))
        );
        let (method, args) = direct_call(true, "");
        assert_eq!(method, "ScreenshotWindow");
        assert_eq!(
            args.get::<(bool, bool, bool, String)>(),
            Some((true, false, false, String::new()))
        );
    }

    #[test]
    fn only_a_saved_picture_is_a_file() {
        let file = |success: bool, name: &str| saved_file(&(success, name).to_variant());
        assert_eq!(file(true, "/p/a.png"), Some(PathBuf::from("/p/a.png")));
        assert_eq!(file(false, "/p/a.png"), None);
        assert_eq!(file(true, ""), None);
        assert_eq!(file(false, ""), None);
    }

    /// The shipped key: on by default, as GNOME 51, and what [`enabled`]
    /// follows.
    #[test]
    fn the_shipped_switch_is_on_until_switched_off() {
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let key = xml
            .split(&format!("<schema id=\"{SCHEMA}\""))
            .nth(1)
            .and_then(|rest| rest.split("</schema>").next())
            .and_then(|schema| {
                schema
                    .split(&format!("<key name=\"{ENABLED_KEY}\" type=\"b\">"))
                    .nth(1)
            })
            .expect("the interactive-portal key");
        assert!(key.trim_start().starts_with("<default>true</default>"));

        assert!(enabled(None), "no schema: as GNOME");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("org.tuna.shell.gschema.xml"), xml).unwrap();
        let compiled = std::process::Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status();
        if !compiled.is_ok_and(|status| status.success()) {
            eprintln!("skipped: no glib-compile-schemas");
            return;
        }
        let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let settings = gio::Settings::new_full(
            &source.lookup(SCHEMA, false).unwrap(),
            Some(&gio::memory_settings_backend_new()),
            None,
        );
        assert!(enabled(Some(&settings)));
        settings.set_boolean(ENABLED_KEY, false).unwrap();
        assert!(!enabled(Some(&settings)));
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
    /// `org.gnome.Shell.Screenshot`) is refused and opens nothing. So is
    /// the compositor while the switch is off, which is read per request.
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
                let switch = Rc::new(std::cell::Cell::new(true));
                let on = switch.clone();
                let picked = Rc::new(std::cell::Cell::new(0));
                let picks = picked.clone();
                let answer = Rc::new(std::cell::Cell::new(Some((0.0, 0.5, 1.0))));
                let color = answer.clone();
                register(
                    &shell,
                    Rc::new(move || on.get()),
                    Rc::new(move |done| {
                        count.set(count.get() + 1);
                        done(Some(PathBuf::from("/p/a b.png")));
                    }),
                    Rc::new(move |done| {
                        picks.set(picks.get() + 1);
                        done(color.get());
                    }),
                )
                .unwrap();
                let ask = |from: &gio::DBusConnection, method: &str| {
                    context.block_on(from.call_future(
                        shell.unique_name().as_deref(),
                        PATH,
                        INTERFACE,
                        method,
                        None,
                        None,
                        gio::DBusCallFlags::NONE,
                        5_000,
                    ))
                };
                let call = |from| ask(from, INTERACTIVE_SCREENSHOT);
                let denied = call(&stranger).unwrap_err();
                assert!(denied.to_string().contains("AccessDenied"), "{denied}");
                assert_eq!(opened.get(), 0);
                assert_eq!(
                    call(&compositor).unwrap().get::<(bool, String)>(),
                    Some((true, "file:///p/a%20b.png".to_owned()))
                );
                assert_eq!(opened.get(), 1);
                switch.set(false);
                let off = call(&compositor).unwrap_err();
                assert!(off.to_string().contains("NotSupported"), "{off}");
                assert_eq!(opened.get(), 1, "a request opened the UI while off");

                // The colour picker: the same caller, whatever the switch.
                let denied = ask(&stranger, PICK_COLOR).unwrap_err();
                assert!(denied.to_string().contains("AccessDenied"), "{denied}");
                assert_eq!(picked.get(), 0);
                let pick = || ask(&compositor, PICK_COLOR).unwrap();
                assert_eq!(pick().get(), Some((true, 0.0, 0.5, 1.0)));
                answer.set(None);
                assert_eq!(pick().get(), Some((false, 0.0, 0.0, 0.0)));
                assert_eq!((picked.get(), opened.get()), (2, 1));

                switch.set(true);
                call(&compositor).unwrap();
                assert_eq!(opened.get(), 2);
            })
            .unwrap();
    }
}
