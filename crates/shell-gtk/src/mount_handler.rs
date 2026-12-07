//! `org.gtk.MountOperationHandler` at `/org/gtk/MountOperationHandler`,
//! which GNOME Shell 51 (`shellMountOperation.js` `GnomeShellMountOpHandler`)
//! owns so that gvfs and sandboxed apps show their mount prompts in the
//! shell: `AskPassword`, `AskQuestion`, `ShowProcesses` and `Close`.
//! Replies are deferred until the dialog is answered. Response codes are
//! `GMountOperationResult`: 0 handled, 1 aborted. A second `AskPassword`
//! for the same object id re-asks in the dialog that is still up, as
//! `reaskPassword` does after a wrong passphrase. `ShowProcesses` shows
//! the message and its choices; the busy-process list is not drawn.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{self as gtk, gio, glib};

use crate::mount_operation::{PasswordDialog, PasswordResponse, QuestionDialog};

pub const NAME: &str = "org.gtk.MountOperationHandler";
pub const PATH: &str = "/org/gtk/MountOperationHandler";
const XML: &str = r#"<node>
  <interface name="org.gtk.MountOperationHandler">
    <method name="AskPassword">
      <arg type="s" name="object_id" direction="in"/>
      <arg type="s" name="message" direction="in"/>
      <arg type="s" name="icon_name" direction="in"/>
      <arg type="s" name="default_user" direction="in"/>
      <arg type="s" name="default_domain" direction="in"/>
      <arg type="u" name="flags" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="response_details" direction="out"/>
    </method>
    <method name="AskQuestion">
      <arg type="s" name="object_id" direction="in"/>
      <arg type="s" name="message" direction="in"/>
      <arg type="s" name="icon_name" direction="in"/>
      <arg type="as" name="choices" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="response_details" direction="out"/>
    </method>
    <method name="ShowProcesses">
      <arg type="s" name="object_id" direction="in"/>
      <arg type="s" name="message" direction="in"/>
      <arg type="s" name="icon_name" direction="in"/>
      <arg type="ai" name="application_pids" direction="in"/>
      <arg type="as" name="choices" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="response_details" direction="out"/>
    </method>
    <method name="Close"/>
  </interface>
</node>"#;

const HANDLED: u32 = 0;
const ABORTED: u32 = 1;

/// The `(ua{sv})` reply.
pub fn reply(response: u32, details: &[(&str, glib::Variant)]) -> glib::Variant {
    let dict = glib::VariantDict::new(None);
    for (key, value) in details {
        dict.insert_value(key, value);
    }
    glib::Variant::tuple_from_iter([response.to_variant(), dict.end()])
}

/// `GPasswordSave` as the wire `u`.
fn save_value(remember: bool) -> u32 {
    if remember {
        2 // G_PASSWORD_SAVE_PERMANENTLY
    } else {
        0 // G_PASSWORD_SAVE_NEVER
    }
}

/// What the password dialog's answer sends back.
pub fn password_reply(answer: &PasswordResponse) -> glib::Variant {
    match answer {
        PasswordResponse::Cancel => reply(ABORTED, &[]),
        PasswordResponse::Unlock {
            password,
            remember,
            hidden_volume,
            system_volume,
            pim,
        } => reply(
            HANDLED,
            &[
                ("password", password.to_variant()),
                ("password_save", save_value(*remember).to_variant()),
                ("hidden_volume", hidden_volume.to_variant()),
                ("system_volume", system_volume.to_variant()),
                ("pim", pim.to_variant()),
            ],
        ),
    }
}

pub fn choice_reply(choice: i32) -> glib::Variant {
    reply(HANDLED, &[("choice", choice.to_variant())])
}

type Invocation = Rc<RefCell<Option<gio::DBusMethodInvocation>>>;

enum Shown {
    Password(Rc<PasswordDialog>),
    Question(QuestionDialog),
}

impl Shown {
    fn close(&self) {
        match self {
            Shown::Password(d) => d.close(),
            Shown::Question(d) => d.close(),
        }
    }
}

struct Entry {
    shown: Shown,
    pending: Invocation,
}

impl Entry {
    /// Answer the call still waiting, once.
    fn finish(&self, value: glib::Variant) {
        if let Some(invocation) = self.pending.borrow_mut().take() {
            invocation.return_value(Some(&value));
        }
    }
}

struct Handler {
    app: gtk::Application,
    entries: RefCell<HashMap<String, Entry>>,
}

impl Handler {
    fn ask_password(
        self: &Rc<Self>,
        id: String,
        message: &str,
        flags: gio::AskPasswordFlags,
        invocation: gio::DBusMethodInvocation,
    ) {
        let pending: Invocation = Rc::new(RefCell::new(Some(invocation)));
        let reused = match self.entries.borrow().get(&id) {
            Some(Entry {
                shown: Shown::Password(d),
                ..
            }) => Some(d.clone()),
            _ => None,
        };
        let dialog = match reused {
            Some(dialog) => {
                dialog.reask();
                dialog
            }
            None => {
                if let Some(old) = self.entries.borrow_mut().remove(&id) {
                    old.shown.close();
                    old.finish(reply(ABORTED, &[]));
                }
                PasswordDialog::new(&self.app, message, flags)
            }
        };
        let waiting = pending.clone();
        let me = Rc::downgrade(self);
        let key = id.clone();
        dialog.set_response(Some(Rc::new(move |answer| {
            if let Some(invocation) = waiting.borrow_mut().take() {
                invocation.return_value(Some(&password_reply(&answer)));
            }
            // A cancel ends the prompt; an unlock leaves the dialog up for a re-ask.
            if answer == PasswordResponse::Cancel {
                if let Some(me) = me.upgrade() {
                    if let Some(entry) = me.entries.borrow_mut().remove(&key) {
                        entry.shown.close();
                    }
                }
            }
        })));
        dialog.open();
        if let Some(old) = self.entries.borrow_mut().insert(
            id,
            Entry {
                shown: Shown::Password(dialog),
                pending,
            },
        ) {
            // A re-ask replaces its own spent entry.
            old.finish(reply(ABORTED, &[]));
        }
    }

    fn ask_choice(
        self: &Rc<Self>,
        id: String,
        message: &str,
        choices: &[String],
        invocation: gio::DBusMethodInvocation,
    ) {
        if let Some(old) = self.entries.borrow_mut().remove(&id) {
            old.shown.close();
            old.finish(reply(ABORTED, &[]));
        }
        let pending: Invocation = Rc::new(RefCell::new(Some(invocation)));
        let waiting = pending.clone();
        let me = Rc::downgrade(self);
        let key = id.clone();
        let dialog = QuestionDialog::open(
            &self.app,
            message,
            choices,
            Rc::new(move |choice| {
                if let Some(invocation) = waiting.borrow_mut().take() {
                    invocation.return_value(Some(&choice_reply(choice)));
                }
                if let Some(me) = me.upgrade() {
                    if let Some(entry) = me.entries.borrow_mut().remove(&key) {
                        entry.shown.close();
                    }
                }
            }),
        );
        self.entries.borrow_mut().insert(
            id,
            Entry {
                shown: Shown::Question(dialog),
                pending,
            },
        );
    }

    /// `Close`: every open prompt goes; waiting callers see an abort.
    fn close(&self) {
        let all: Vec<Entry> = self.entries.borrow_mut().drain().map(|(_, e)| e).collect();
        for entry in all {
            entry.shown.close();
            entry.finish(reply(ABORTED, &[]));
        }
    }
}

pub fn start(app: &gtk::Application) {
    let Some(info) = gio::DBusNodeInfo::for_xml(XML)
        .ok()
        .and_then(|node| node.lookup_interface(NAME))
    else {
        eprintln!("tuna-shell-gtk: mount operation handler interface did not parse");
        return;
    };
    let handler = Rc::new(Handler {
        app: app.clone(),
        entries: RefCell::new(HashMap::new()),
    });
    // Held for the session: an OwnerId releases nothing when it drops.
    let _ = gio::bus_own_name(
        gio::BusType::Session,
        NAME,
        gio::BusNameOwnerFlags::REPLACE,
        move |conn, _| {
            let handler = handler.clone();
            let registered = conn
                .register_object(PATH, &info)
                .method_call(move |_, _, _, _, method, params, invocation| {
                    match method {
                        "AskPassword" => {
                            if let Some((id, message, _icon, _user, _domain, flags)) =
                                params.get::<(String, String, String, String, String, u32)>()
                            {
                                let flags = gio::AskPasswordFlags::from_bits_truncate(flags);
                                handler.ask_password(id, &message, flags, invocation);
                                return;
                            }
                        }
                        "AskQuestion" => {
                            if let Some((id, message, _icon, choices)) =
                                params.get::<(String, String, String, Vec<String>)>()
                            {
                                handler.ask_choice(id, &message, &choices, invocation);
                                return;
                            }
                        }
                        "ShowProcesses" => {
                            if let Some((id, message, _icon, _pids, choices)) =
                                params.get::<(String, String, String, Vec<i32>, Vec<String>)>()
                            {
                                handler.ask_choice(id, &message, &choices, invocation);
                                return;
                            }
                        }
                        "Close" => {
                            handler.close();
                            invocation.return_value(None);
                            return;
                        }
                        _ => {}
                    }
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        &format!("bad call to {method}"),
                    );
                })
                .build();
            if let Err(e) = registered {
                eprintln!("tuna-shell-gtk: mount operation handler object: {e}");
            }
        },
        |_, _| {},
        |_, _| eprintln!("tuna-shell-gtk: {NAME} is owned elsewhere"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(v: &glib::Variant) -> glib::VariantDict {
        glib::VariantDict::new(Some(&v.child_value(1)))
    }

    #[test]
    fn interface_matches_gtks_mount_operation_handler() {
        let node = gio::DBusNodeInfo::for_xml(XML).unwrap();
        let iface = node.lookup_interface(NAME).unwrap();
        for m in ["AskPassword", "AskQuestion", "ShowProcesses", "Close"] {
            assert!(iface.lookup_method(m).is_some(), "{m}");
        }
    }

    #[test]
    fn unlock_returns_the_gvfs_detail_keys() {
        let v = password_reply(&PasswordResponse::Unlock {
            password: "hunter2".into(),
            remember: true,
            hidden_volume: false,
            system_volume: true,
            pim: 485,
        });
        assert_eq!(v.type_().as_str(), "(ua{sv})");
        assert_eq!(v.child_value(0).get::<u32>(), Some(HANDLED));
        let d = details(&v);
        assert_eq!(
            d.lookup::<String>("password").unwrap().as_deref(),
            Some("hunter2")
        );
        assert_eq!(d.lookup::<u32>("password_save").unwrap(), Some(2));
        assert_eq!(d.lookup::<bool>("system_volume").unwrap(), Some(true));
        assert_eq!(d.lookup::<u32>("pim").unwrap(), Some(485));
    }

    #[test]
    fn cancel_aborts_and_a_choice_returns_its_index() {
        let v = password_reply(&PasswordResponse::Cancel);
        assert_eq!(v.child_value(0).get::<u32>(), Some(ABORTED));
        let c = choice_reply(1);
        assert_eq!(c.child_value(0).get::<u32>(), Some(HANDLED));
        assert_eq!(details(&c).lookup::<i32>("choice").unwrap(), Some(1));
    }
}
