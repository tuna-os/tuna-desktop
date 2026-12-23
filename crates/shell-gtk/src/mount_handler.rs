//! `org.gtk.MountOperationHandler` at `/org/gtk/MountOperationHandler`,
//! which GNOME Shell 51 (`shellMountOperation.js` `GnomeShellMountOpHandler`)
//! owns so that gvfs and sandboxed apps show their mount prompts in the
//! shell: `AskPassword`, `AskQuestion`, `ShowProcesses` and `Close`.
//! Replies are deferred until the dialog is answered. Response codes are
//! `GMountOperationResult`: 0 handled, 1 aborted. A second `AskPassword`
//! for the same object id re-asks in the dialog that is still up, as
//! `reaskPassword` does after a wrong passphrase. `ShowProcesses` shows
//! the message and its choices; the busy-process list is not drawn.
//!
//! Prompts are keyed by the caller's bus name and its object id (#1659),
//! so a second caller can never take the answer to another's prompt;
//! `Close` ends the calling sender's prompts only, a sender's prompts go
//! when it leaves the bus, and at most 8 per sender and 32 in all are open.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{self as gtk, gio, glib};

use crate::mount_operation::{PasswordDialog, PasswordResponse, QuestionDialog};
use crate::services::{bus_watch_name, NameWatch, WatchBus};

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

/// Open prompts the handler keeps at most, per caller and in all (#1659).
const MAX_PER_SENDER: usize = 8;
const MAX_TOTAL: usize = 32;

/// Open prompts, keyed by who asked and the id they chose. The id is the
/// caller's own, so two callers can use the same one and never reach each
/// other's prompt; a call reuses, replaces or closes only its own sender's
/// entries.
struct Prompts<V> {
    map: HashMap<(String, String), V>,
}

impl<V> Prompts<V> {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    fn key(sender: &str, id: &str) -> (String, String) {
        (sender.to_owned(), id.to_owned())
    }

    fn get(&self, sender: &str, id: &str) -> Option<&V> {
        self.map.get(&Self::key(sender, id))
    }

    fn remove(&mut self, sender: &str, id: &str) -> Option<V> {
        self.map.remove(&Self::key(sender, id))
    }

    /// Whether a new prompt for `sender` and `id` fits: replacing the
    /// sender's own id always does.
    fn has_room(&self, sender: &str, id: &str) -> bool {
        self.map.contains_key(&Self::key(sender, id))
            || (self.map.len() < MAX_TOTAL
                && self.map.keys().filter(|(s, _)| s == sender).count() < MAX_PER_SENDER)
    }

    fn insert(&mut self, sender: &str, id: &str, value: V) -> Option<V> {
        self.map.insert(Self::key(sender, id), value)
    }

    fn has_sender(&self, sender: &str) -> bool {
        self.map.keys().any(|(s, _)| s == sender)
    }

    /// Take every prompt `sender` has open.
    fn take_sender(&mut self, sender: &str) -> Vec<V> {
        let keys: Vec<_> = self
            .map
            .keys()
            .filter(|(s, _)| s == sender)
            .cloned()
            .collect();
        keys.into_iter()
            .filter_map(|k| self.map.remove(&k))
            .collect()
    }
}

struct Handler {
    app: gtk::Application,
    entries: RefCell<Prompts<Entry>>,
    /// A name watch per caller with a prompt open, so its prompts go when
    /// it leaves the bus.
    watches: RefCell<HashMap<String, NameWatch>>,
}

impl Handler {
    /// Start watching `sender` until its last prompt is gone.
    fn watch(self: &Rc<Self>, invocation: &gio::DBusMethodInvocation, sender: &str) {
        if sender.is_empty() || self.watches.borrow().contains_key(sender) {
            return;
        }
        let me = Rc::downgrade(self);
        let name = sender.to_owned();
        let watch = bus_watch_name(
            WatchBus::Connection(&invocation.connection()),
            sender,
            gio::BusNameWatcherFlags::NONE,
            || {},
            move || {
                if let Some(me) = me.upgrade() {
                    me.sender_left(&name);
                }
            },
        );
        self.watches.borrow_mut().insert(sender.to_owned(), watch);
    }

    /// Stop watching `sender` once it has no prompt open.
    fn prune(&self, sender: &str) {
        if self.entries.borrow().has_sender(sender) {
            return;
        }
        if let Some(watch) = self.watches.borrow_mut().remove(sender) {
            // Not inside GIO's own callback: unwatch on the next idle.
            glib::idle_add_local_once(move || watch.unwatch());
        }
    }

    /// A caller left the bus: its prompts close, unanswered (nobody is
    /// waiting for the reply).
    fn sender_left(&self, sender: &str) {
        let gone = self.entries.borrow_mut().take_sender(sender);
        for entry in gone {
            entry.shown.close();
            entry.finish(reply(ABORTED, &[]));
        }
        self.prune(sender);
    }

    fn ask_password(
        self: &Rc<Self>,
        sender: &str,
        id: String,
        message: &str,
        flags: gio::AskPasswordFlags,
        invocation: gio::DBusMethodInvocation,
    ) {
        if !self.entries.borrow().has_room(sender, &id) {
            invocation.return_value(Some(&reply(ABORTED, &[])));
            return;
        }
        self.watch(&invocation, sender);
        let pending: Invocation = Rc::new(RefCell::new(Some(invocation)));
        let reused = match self.entries.borrow().get(sender, &id) {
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
                if let Some(old) = self.entries.borrow_mut().remove(sender, &id) {
                    old.shown.close();
                    old.finish(reply(ABORTED, &[]));
                }
                PasswordDialog::new(&self.app, message, flags)
            }
        };
        let waiting = pending.clone();
        let me = Rc::downgrade(self);
        let key = (sender.to_owned(), id.clone());
        dialog.set_response(Some(Rc::new(move |answer| {
            if let Some(invocation) = waiting.borrow_mut().take() {
                invocation.return_value(Some(&password_reply(&answer)));
            }
            // A cancel ends the prompt; an unlock leaves the dialog up for a re-ask.
            if answer == PasswordResponse::Cancel {
                if let Some(me) = me.upgrade() {
                    let gone = me.entries.borrow_mut().remove(&key.0, &key.1);
                    if let Some(entry) = gone {
                        entry.shown.close();
                    }
                    me.prune(&key.0);
                }
            }
        })));
        dialog.open();
        if let Some(old) = self.entries.borrow_mut().insert(
            sender,
            &id,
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
        sender: &str,
        id: String,
        message: &str,
        choices: &[String],
        invocation: gio::DBusMethodInvocation,
    ) {
        if !self.entries.borrow().has_room(sender, &id) {
            invocation.return_value(Some(&reply(ABORTED, &[])));
            return;
        }
        self.watch(&invocation, sender);
        if let Some(old) = self.entries.borrow_mut().remove(sender, &id) {
            old.shown.close();
            old.finish(reply(ABORTED, &[]));
        }
        let pending: Invocation = Rc::new(RefCell::new(Some(invocation)));
        let waiting = pending.clone();
        let me = Rc::downgrade(self);
        let key = (sender.to_owned(), id.clone());
        let dialog = QuestionDialog::open(
            &self.app,
            message,
            choices,
            Rc::new(move |choice| {
                if let Some(invocation) = waiting.borrow_mut().take() {
                    invocation.return_value(Some(&choice_reply(choice)));
                }
                if let Some(me) = me.upgrade() {
                    let gone = me.entries.borrow_mut().remove(&key.0, &key.1);
                    if let Some(entry) = gone {
                        entry.shown.close();
                    }
                    me.prune(&key.0);
                }
            }),
        );
        self.entries.borrow_mut().insert(
            sender,
            &id,
            Entry {
                shown: Shown::Question(dialog),
                pending,
            },
        );
    }

    /// `Close`: the calling sender's own prompts go; its waiting calls see
    /// an abort. Another caller's prompts are left alone.
    fn close(&self, sender: &str) {
        let mine = self.entries.borrow_mut().take_sender(sender);
        for entry in mine {
            entry.shown.close();
            entry.finish(reply(ABORTED, &[]));
        }
        self.prune(sender);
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
        entries: RefCell::new(Prompts::new()),
        watches: RefCell::new(HashMap::new()),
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
                    // Prompts belong to the caller that asked for them (#1659).
                    let sender = invocation
                        .sender()
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    match method {
                        "AskPassword" => {
                            if let Some((id, message, _icon, _user, _domain, flags)) =
                                params.get::<(String, String, String, String, String, u32)>()
                            {
                                let flags = gio::AskPasswordFlags::from_bits_truncate(flags);
                                handler.ask_password(&sender, id, &message, flags, invocation);
                                return;
                            }
                        }
                        "AskQuestion" => {
                            if let Some((id, message, _icon, choices)) =
                                params.get::<(String, String, String, Vec<String>)>()
                            {
                                handler.ask_choice(&sender, id, &message, &choices, invocation);
                                return;
                            }
                        }
                        "ShowProcesses" => {
                            if let Some((id, message, _icon, _pids, choices)) =
                                params.get::<(String, String, String, Vec<i32>, Vec<String>)>()
                            {
                                handler.ask_choice(&sender, id, &message, &choices, invocation);
                                return;
                            }
                        }
                        "Close" => {
                            handler.close(&sender);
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
    fn a_second_caller_with_the_same_id_gets_its_own_prompt() {
        // #1659: the table is keyed by (sender, id).
        let mut t: Prompts<&str> = Prompts::new();
        assert!(t.insert(":1.10", "op-1", "a's prompt").is_none());
        assert!(t.insert(":1.99", "op-1", "b's prompt").is_none());
        assert_eq!(t.get(":1.10", "op-1"), Some(&"a's prompt"));
        assert_eq!(t.get(":1.99", "op-1"), Some(&"b's prompt"));
        // B cannot reuse, replace or remove A's entry by guessing its id.
        assert_eq!(t.remove(":1.99", "op-1"), Some("b's prompt"));
        assert_eq!(t.get(":1.10", "op-1"), Some(&"a's prompt"));
    }

    #[test]
    fn close_and_a_vanished_sender_take_only_their_own_prompts() {
        let mut t: Prompts<u32> = Prompts::new();
        t.insert(":1.1", "a", 1);
        t.insert(":1.1", "b", 2);
        t.insert(":1.2", "a", 3);
        let mut mine = t.take_sender(":1.1");
        mine.sort();
        assert_eq!(mine, vec![1, 2]);
        assert!(!t.has_sender(":1.1"));
        assert!(t.has_sender(":1.2"));
        assert_eq!(t.get(":1.2", "a"), Some(&3));
        assert!(t.take_sender(":1.1").is_empty());
    }

    #[test]
    fn open_prompts_are_capped_per_sender_and_in_all() {
        let mut t: Prompts<()> = Prompts::new();
        for i in 0..MAX_PER_SENDER {
            assert!(t.has_room(":1.1", &format!("id{i}")));
            t.insert(":1.1", &format!("id{i}"), ());
        }
        assert!(!t.has_room(":1.1", "one-more"), "per-sender cap");
        assert!(t.has_room(":1.1", "id0"), "its own id is a replacement");
        assert!(t.has_room(":1.2", "x"), "another sender is unaffected");
        for s in 2..=(MAX_TOTAL / MAX_PER_SENDER) {
            for i in 0..MAX_PER_SENDER {
                t.insert(&format!(":1.{s}"), &format!("id{i}"), ());
            }
        }
        assert_eq!(t.map.len(), MAX_TOTAL);
        assert!(!t.has_room(":1.200", "new"), "total cap");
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
