//! GNOME's web login step as GTK widgets, shared by the unlock dialog and
//! the login dialog (feature `gtk`): the prompt's single button
//! (`authPrompt.js` `_authButton`, web login's "Log In") and the web login
//! dialog (`webLogin.js`: message, QR code of the URL, the URL without its
//! scheme, "Login code: ", Cancel and Done). Nothing here opens the URL.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::{Ask, View};

/// webLogin.js `QR_CODE_SIZE`.
const QR_CODE_SIZE: usize = 150;
/// webLogin.js `URL_LABEL_LONG_THRESHOLD`.
const URL_LABEL_LONG_THRESHOLD: usize = 45;

/// webLogin.js `_formatURLForDisplay`: no scheme, no trailing slash.
pub fn display_url(url: &str) -> String {
    let url = url.strip_suffix('/').unwrap_or(url);
    url.strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url)
        .to_owned()
}

/// The QR code of `text` as dark modules on light, with a quiet zone,
/// scaled by whole pixels to at least [`QR_CODE_SIZE`]: RGB rows and the
/// side length.
pub fn qr_pixels(text: &str) -> Option<(Vec<u8>, usize)> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    let quiet = 2;
    let modules = width + 2 * quiet;
    let scale = QR_CODE_SIZE.div_ceil(modules);
    let side = modules * scale;
    let mut pixels = vec![255u8; side * side * 3];
    for (index, color) in colors.iter().enumerate() {
        if *color != qrcode::Color::Dark {
            continue;
        }
        let (mx, my) = (index % width + quiet, index / width + quiet);
        for y in my * scale..(my + 1) * scale {
            let row = y * side * 3;
            pixels[row + mx * scale * 3..row + (mx + 1) * scale * 3].fill(0);
        }
    }
    Some((pixels, side))
}

fn qr_texture(text: &str) -> Option<gtk::gdk::Texture> {
    let (pixels, side) = qr_pixels(text)?;
    let side = i32::try_from(side).ok()?;
    Some(
        gtk::gdk::MemoryTexture::new(
            side,
            side,
            gtk::gdk::MemoryFormat::R8g8b8,
            &glib::Bytes::from_owned(pixels),
            usize::try_from(side).ok()? * 3,
        )
        .upcast(),
    )
}

/// The [`Ask::Button`] and [`Ask::WebLogin`] steps.
pub struct WebLogin {
    pub root: gtk::Box,
    button: gtk::Button,
    web: gtk::Box,
    web_title: gtk::Label,
    qr: gtk::Picture,
    url: gtk::Label,
    code_box: gtk::Box,
    code: gtk::Label,
    cancel: gtk::Button,
    done: gtk::Button,
    spinner: gtk::Spinner,
    shown: RefCell<Option<Ask>>,
    /// Something modal over the prompt has the focus.
    focus_held: Rc<Cell<bool>>,
}

impl WebLogin {
    /// `selectable`: the URL and the code can be selected and copied. The
    /// lock screen leaves it off, since a selectable label's context menu is
    /// a popup and a session-lock surface has none.
    pub fn new(selectable: bool) -> Rc<Self> {
        let button = gtk::Button::new();
        button.add_css_class("login-button");
        button.set_halign(gtk::Align::Center);
        button.set_visible(false);

        let web_title = gtk::Label::new(None);
        web_title.add_css_class("web-login-title-label");
        web_title.set_wrap(true);
        web_title.set_justify(gtk::Justification::Center);
        let qr = gtk::Picture::new();
        qr.set_can_shrink(false);
        qr.set_halign(gtk::Align::Center);
        let url = gtk::Label::new(None);
        url.add_css_class("web-login-url-label");
        url.set_selectable(selectable);
        // An address has no spaces to break at.
        url.set_wrap(true);
        url.set_wrap_mode(gtk::pango::WrapMode::Char);
        url.set_max_width_chars(i32::try_from(URL_LABEL_LONG_THRESHOLD).unwrap_or(-1));
        url.set_justify(gtk::Justification::Center);
        // A hyphen at a break would read as part of the address.
        let plain_breaks = gtk::pango::AttrList::new();
        plain_breaks.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
        url.set_attributes(Some(&plain_breaks));
        let code_title = gtk::Label::new(Some("Login code: "));
        code_title.add_css_class("web-login-code-title-label");
        let code = gtk::Label::new(None);
        code.add_css_class("web-login-code-label");
        code.set_selectable(selectable);
        // Selectable labels take the focus by themselves.
        for label in [&url, &code] {
            label.set_focusable(true);
        }
        let code_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        code_box.set_halign(gtk::Align::Center);
        code_box.append(&code_title);
        code_box.append(&code);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.add_css_class("web-login-prompt-button");
        let done = gtk::Button::with_label("Done");
        done.add_css_class("web-login-prompt-button");
        done.add_css_class("default");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.set_homogeneous(true);
        buttons.append(&cancel);
        buttons.append(&done);
        let spinner = gtk::Spinner::new();
        spinner.add_css_class("web-login-spinner");
        spinner.set_visible(false);
        let web = gtk::Box::new(gtk::Orientation::Vertical, 12);
        web.add_css_class("web-login-prompt");
        web.append(&web_title);
        web.append(&qr);
        web.append(&url);
        web.append(&code_box);
        web.append(&buttons);
        web.append(&spinner);
        web.set_visible(false);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&button);
        root.append(&web);
        root.set_visible(false);
        Rc::new(Self {
            root,
            button,
            web,
            web_title,
            qr,
            url,
            code_box,
            code,
            cancel,
            done,
            spinner,
            shown: RefCell::default(),
            focus_held: Rc::default(),
        })
    }

    /// `press()` for the button or Done; `cancel()` for the dialog's Cancel
    /// (authPrompt.js `_handleCancel`).
    pub fn connect(&self, press: impl Fn() + 'static, cancel: impl Fn() + 'static) {
        let press = Rc::new(press);
        let done = press.clone();
        self.button.connect_clicked(move |_| press());
        self.done.connect_clicked(move |_| done());
        self.cancel.connect_clicked(move |_| cancel());
    }

    /// Show the machine's step, or nothing when it is another one.
    pub fn render(&self, view: &View) {
        let wanted = view
            .ask
            .as_ref()
            .filter(|ask| matches!(ask, Ask::Button { .. } | Ask::WebLogin { .. }));
        let changed = self.shown.borrow().as_ref() != wanted;
        if changed {
            self.show(wanted);
        }
        self.button.set_sensitive(view.sensitive);
        self.done.set_sensitive(view.sensitive && !view.loading);
        self.web_title
            .set_opacity(if view.loading { 0.5 } else { 1.0 });
        self.qr.set_opacity(if view.loading { 0.5 } else { 1.0 });
        self.spinner.set_visible(view.loading);
        self.spinner.set_spinning(view.loading);
        if changed && view.sensitive {
            // `updateSensitivity` gives the shown widget the focus (once it
            // is mapped), unless [`Self::hold_focus`] is on by then; the
            // dialog's default button is Done.
            if let Some(target) = self.target() {
                let held = self.focus_held.clone();
                glib::idle_add_local_once(move || {
                    if !held.get() {
                        target.grab_focus();
                    }
                });
            }
        }
        if view.loading && self.done.has_focus() {
            self.cancel.grab_focus();
        }
    }

    /// While held, a new step does not take the focus by itself: a modal
    /// dialog over the prompt has it.
    pub fn hold_focus(&self, held: bool) {
        self.focus_held.set(held);
    }

    /// The button that answers the step on screen, if any.
    fn target(&self) -> Option<gtk::Button> {
        match self.shown.borrow().as_ref()? {
            Ask::Button { .. } => Some(self.button.clone()),
            Ask::WebLogin { .. } if self.done.is_sensitive() => Some(self.done.clone()),
            Ask::WebLogin { .. } => Some(self.cancel.clone()),
            Ask::Choices { .. } => None,
        }
    }

    /// Whether the button or the dialog is on screen.
    pub fn is_shown(&self) -> bool {
        self.shown.borrow().is_some()
    }

    /// Give the step the keyboard focus: a part that has it keeps it.
    pub fn focus(&self) {
        let held = self
            .root
            .root()
            .and_then(|root| root.focus())
            .is_some_and(|focus| focus.is_ancestor(&self.root));
        if !held {
            if let Some(target) = self.target() {
                target.grab_focus();
            }
        }
    }

    fn show(&self, ask: Option<&Ask>) {
        *self.shown.borrow_mut() = ask.cloned();
        self.root.set_visible(ask.is_some());
        self.button
            .set_visible(matches!(ask, Some(Ask::Button { .. })));
        self.web
            .set_visible(matches!(ask, Some(Ask::WebLogin { .. })));
        match ask {
            Some(Ask::Button { label }) => self.button.set_label(label),
            Some(Ask::WebLogin { message, url, code }) => {
                self.web_title.set_label(message);
                self.qr.set_paintable(
                    qr_texture(url)
                        .as_ref()
                        .map(|t| t.upcast_ref::<gtk::gdk::Paintable>()),
                );
                self.qr
                    .update_property(&[gtk::accessible::Property::Label(url)]);
                let shown = display_url(url);
                if shown.len() > URL_LABEL_LONG_THRESHOLD {
                    self.url.add_css_class("web-login-url-label-long");
                } else {
                    self.url.remove_css_class("web-login-url-label-long");
                }
                self.url.set_label(&shown);
                self.code.set_label(code.as_deref().unwrap_or_default());
                self.code_box.set_visible(code.is_some());
            }
            Some(Ask::Choices { .. }) | None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_show_without_scheme_or_trailing_slash() {
        assert_eq!(
            display_url("https://idp.example/device/"),
            "idp.example/device"
        );
        assert_eq!(display_url("http://a.example"), "a.example");
        assert_eq!(display_url("idp.example/x"), "idp.example/x");
    }

    #[test]
    fn qr_codes_are_whole_pixel_modules_with_a_quiet_zone() {
        let (pixels, side) = qr_pixels("https://idp.example/device").unwrap();
        assert!(side >= QR_CODE_SIZE);
        assert_eq!(pixels.len(), side * side * 3);
        // The quiet zone's corner is light; the finder pattern's is dark.
        assert_eq!(pixels[0], 255);
        let scale = side
            / (qrcode::QrCode::new(b"https://idp.example/device")
                .unwrap()
                .width()
                + 4);
        let finder = (2 * scale * side + 2 * scale) * 3;
        assert_eq!(pixels[finder], 0);
    }
}
