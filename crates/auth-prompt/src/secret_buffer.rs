//! The text of a password entry, which GTK holds only as dots while the
//! entry hides it.
//!
//! GTK answers accessibility requests from the entry's buffer, in some
//! versions with the text as typed whether or not the entry shows it (4.14's
//! `gtk_text_accessible_text_get_contents` and `editable_handle_method`; the
//! latter's `GetCharacterAtOffset` still in 4.22). GNOME's own entries give
//! assistive technology what is on the screen (`ClutterText`'s password
//! character), so [`guard`] gives an entry a buffer that does the same for
//! every reader, and [`typed`] is the one way to the text itself.

use std::cell::{Cell, RefCell};

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;

/// The character GtkText itself shows for a hidden one.
const DOT: char = '\u{25cf}';

fn dots(chars: usize) -> String {
    std::iter::repeat_n(DOT, chars).collect()
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct SecretBuffer {
        /// GTK's own password buffer, for its non-pageable memory.
        pub typed: gtk::PasswordEntryBuffer,
        /// What the dots being inserted stand for.
        pub incoming: RefCell<Option<glib::GString>>,
        pub shown: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SecretBuffer {
        const NAME: &'static str = "TunaSecretBuffer";
        type Type = super::SecretBuffer;
        type ParentType = gtk::EntryBuffer;
    }

    impl ObjectImpl for SecretBuffer {}

    impl EntryBufferImpl for SecretBuffer {
        fn text(&self) -> glib::GString {
            if self.shown.get() {
                self.typed.text()
            } else {
                dots(self.typed.length().into()).into()
            }
        }

        fn length(&self) -> u32 {
            self.typed.length().into()
        }

        fn insert_text(&self, position: u32, chars: &str) -> u32 {
            let position = u16::try_from(position).unwrap_or(u16::MAX);
            let incoming = self.incoming.take();
            let text = incoming.as_deref().unwrap_or(chars);
            let inserted = self.typed.insert_text(position, text);
            if inserted > 0 {
                let told = dots(inserted.into());
                self.obj()
                    .emit_inserted_text(position.into(), &told, inserted.into());
            }
            inserted.into()
        }

        fn delete_text(&self, position: u32, n_chars: Option<u32>) -> u32 {
            let position = u16::try_from(position).unwrap_or(u16::MAX);
            let n_chars = n_chars.map(|n| u16::try_from(n).unwrap_or(u16::MAX));
            let deleted = self.typed.delete_text(position, n_chars);
            if deleted > 0 {
                self.obj()
                    .emit_deleted_text(position.into(), deleted.into());
            }
            deleted.into()
        }

        /// GTK's own would delete from the text this buffer does not use.
        fn deleted_text(&self, _position: u32, _n_chars: Option<u32>) {
            self.obj().notify("text");
            self.obj().notify("length");
        }
    }
}

glib::wrapper! {
    pub struct SecretBuffer(ObjectSubclass<imp::SecretBuffer>) @extends gtk::EntryBuffer;
}

fn text_of(entry: &impl IsA<gtk::Editable>) -> Option<gtk::Text> {
    let entry = entry.upcast_ref::<gtk::Editable>();
    match entry.downcast_ref::<gtk::Text>() {
        Some(text) => Some(text.clone()),
        None => entry.delegate().and_downcast(),
    }
}

/// From now on everything but [`typed`] reads dots from `entry` while it
/// hides its text. What it holds already is kept.
pub fn guard(entry: &impl IsA<gtk::Editable>) {
    let Some(text) = text_of(entry) else { return };
    if text.buffer().is::<SecretBuffer>() {
        return;
    }
    let buffer = glib::Object::new::<SecretBuffer>();
    buffer.imp().shown.set(text.property("visibility"));
    buffer.imp().typed.set_text(text.buffer().text());
    text.set_buffer(&buffer);
    let secret = buffer.clone();
    text.connect_notify_local(Some("visibility"), move |text, _| {
        secret.imp().shown.set(text.property("visibility"));
    });
    // GTK 4.14 tells assistive technology what this signal carries.
    text.connect_insert_text(move |text, new, position| {
        let hidden = buffer.imp();
        if hidden.shown.get() || hidden.incoming.borrow().is_some() || new.is_empty() {
            return;
        }
        text.stop_signal_emission_by_name("insert-text");
        hidden.incoming.replace(Some(new.into()));
        text.insert_text(&dots(new.chars().count()), position);
        hidden.incoming.take();
    });
}

/// What was typed into `entry`, shown or not.
pub fn typed(entry: &impl IsA<gtk::Editable>) -> glib::GString {
    match text_of(entry).map(|text| text.buffer().downcast::<SecretBuffer>()) {
        Some(Ok(buffer)) => buffer.imp().typed.text(),
        _ => entry.text(),
    }
}
