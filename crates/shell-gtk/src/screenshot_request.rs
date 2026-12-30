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
//! portal's `PickColor`, where the click is the consent. Who may ask and how
//! requests are answered is in `screenshot_portal.rs`, which Runa shares.

use std::rc::Rc;

use gtk4::gio;
use tuna_shell_control::screenshot_ui::INTERFACE;

use crate::color_picker::ColorPicker;
use crate::screenshot_portal::{enabled, register, SCHEMA};
pub use crate::screenshot_portal::{saved_file, Done, Requests};
use crate::screenshot_ui::ScreenshotUi;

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
