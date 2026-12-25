//! `org.gtk.MountOperationHandler` at `/org/gtk/MountOperationHandler`,
//! which GNOME Shell 51 (`shellMountOperation.js` `GnomeShellMountOpHandler`)
//! owns so that gvfs and sandboxed apps show their mount prompts in the
//! shell: `AskPassword`, `AskQuestion`, `ShowProcesses` and `Close`.
//! Replies are deferred until the dialog is answered. Response codes are
//! `GMountOperationResult`: 0 handled, 1 aborted, 2 unhandled. A second
//! `AskPassword` for the same object id re-asks in the dialog that is still
//! up, as `reaskPassword` does after a wrong passphrase; a second
//! `AskQuestion` or `ShowProcesses` updates the open dialog. A call that is
//! replaced or closed while it waits is answered unhandled: GTK takes that
//! as "wait for the newer call", and an abort as the user's Cancel.
//! `ShowProcesses` lists the apps the pids belong to
//! ([`tuna_shell_host::app_scope::app_of_process`]).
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

use crate::mount_operation::{
    apps_for_pids, PasswordDialog, PasswordResponse, QuestionDialog, DISMISSED,
};
use crate::services::{bus_watch_name, own_name, private_session_bus, NameWatch, WatchBus};

pub const NAME: &str = "org.gtk.MountOperationHandler";
pub const PATH: &str = "/org/gtk/MountOperationHandler";
/// The interface, unlike the name and the path, is `org.Gtk` in GTK's
/// gtkdbusinterfaces.xml and in GNOME Shell's interface file.
const INTERFACE: &str = "org.Gtk.MountOperationHandler";
const XML: &str = r#"<node>
  <interface name="org.Gtk.MountOperationHandler">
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
const UNHANDLED: u32 = 2;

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
                ("password", password.expose().to_variant()),
                ("password_save", save_value(*remember).to_variant()),
                ("hidden_volume", hidden_volume.to_variant()),
                ("system_volume", system_volume.to_variant()),
                ("pim", pim.to_variant()),
            ],
        ),
    }
}

pub fn choice_reply(choice: i32) -> glib::Variant {
    if choice == DISMISSED {
        return reply(ABORTED, &[]);
    }
    reply(HANDLED, &[("choice", choice.to_variant())])
}

/// A method call that can be answered once.
trait Call {
    fn answer(self, value: &glib::Variant);
}

impl Call for gio::DBusMethodInvocation {
    fn answer(self, value: &glib::Variant) {
        self.return_value(Some(value));
    }
}

/// The call an open prompt still owes an answer (`_currentInvocation`).
struct Waiting<C>(RefCell<Option<C>>);

impl<C: Call> Waiting<C> {
    fn new(call: C) -> Rc<Self> {
        Rc::new(Self(RefCell::new(Some(call))))
    }

    /// Answer the call still waiting, once.
    fn finish(&self, value: &glib::Variant) {
        let call = self.0.borrow_mut().take();
        if let Some(call) = call {
            call.answer(value);
        }
    }

    /// `_clearCurrentRequest(UNHANDLED)`: the prompt went without an answer
    /// from the user.
    fn drop_unanswered(&self) {
        self.finish(&reply(UNHANDLED, &[]));
    }

    /// `_setCurrentRequest`: `call` waits from here on, not the one before.
    fn replace(&self, call: C) {
        self.drop_unanswered();
        *self.0.borrow_mut() = Some(call);
    }
}

type Invocation = Rc<Waiting<gio::DBusMethodInvocation>>;

enum Shown {
    Password(Rc<PasswordDialog>),
    Question(Rc<QuestionDialog>),
    Processes(Rc<QuestionDialog>),
}

impl Shown {
    fn close(&self) {
        match self {
            Shown::Password(d) => d.close(),
            Shown::Question(d) | Shown::Processes(d) => d.close(),
        }
    }
}

struct Entry {
    shown: Shown,
    pending: Invocation,
}

impl Entry {
    /// The prompt goes without an answer from the user.
    fn discard(self) {
        self.shown.close();
        self.pending.drop_unanswered();
    }
}

/// The installed app `id` names. One hidden from menus is listed too, as
/// GNOME lists any app with a window.
fn installed_app(id: &str) -> Option<tuna_shell_host::apps::AppEntry> {
    tuna_shell_host::apps::default_app_dirs()
        .into_iter()
        .map(|dir| dir.join(format!("{id}.desktop")))
        .find(|path| path.is_file())
        .and_then(|path| tuna_shell_host::apps::handler_entry_from_file(&path))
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

/// How long a question may be, and one of its answers. What asks is another program.
const MAX_TEXT: usize = 8192;
const MAX_CHOICES: usize = 16;

fn too_much(message: &str, choices: &[String]) -> bool {
    message.len() > MAX_TEXT
        || choices.len() > MAX_CHOICES
        || choices.iter().any(|c| c.len() > MAX_TEXT)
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
            entry.discard();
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
        if !self.entries.borrow().has_room(sender, &id) || message.len() > MAX_TEXT {
            invocation.return_value(Some(&reply(ABORTED, &[])));
            return;
        }
        self.watch(&invocation, sender);
        let pending: Invocation = Waiting::new(invocation);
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
                    old.discard();
                }
                PasswordDialog::new(&self.app, message, flags)
            }
        };
        let waiting = pending.clone();
        let me = Rc::downgrade(self);
        let key = (sender.to_owned(), id.clone());
        dialog.set_response(Some(Rc::new(move |answer| {
            waiting.finish(&password_reply(&answer));
            // A cancel ends the prompt; an unlock leaves the dialog up for a re-ask.
            if matches!(answer, PasswordResponse::Cancel) {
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
            // A re-ask replaces its own entry, spent unless asked early.
            old.pending.drop_unanswered();
        }
    }

    /// `AskQuestion`, or `ShowProcesses` when `pids` is given.
    fn ask_choice(
        self: &Rc<Self>,
        sender: &str,
        id: String,
        message: &str,
        pids: Option<&[i32]>,
        choices: &[String],
        invocation: gio::DBusMethodInvocation,
    ) {
        if !self.entries.borrow().has_room(sender, &id) || too_much(message, choices) {
            invocation.return_value(Some(&reply(ABORTED, &[])));
            return;
        }
        let apps: Vec<_> = apps_for_pids(
            pids.unwrap_or_default(),
            tuna_shell_host::app_scope::app_of_process,
        )
        .iter()
        .filter_map(|id| installed_app(id))
        .collect();
        let open = match (self.entries.borrow().get(sender, &id), pids) {
            (
                Some(Entry {
                    shown: Shown::Question(dialog),
                    pending,
                }),
                None,
            )
            | (
                Some(Entry {
                    shown: Shown::Processes(dialog),
                    pending,
                }),
                Some(_),
            ) => Some((dialog.clone(), pending.clone())),
            _ => None,
        };
        if let Some((dialog, pending)) = open {
            pending.replace(invocation);
            dialog.update(message, &apps, choices);
            return;
        }
        self.watch(&invocation, sender);
        if let Some(old) = self.entries.borrow_mut().remove(sender, &id) {
            old.discard();
        }
        let pending: Invocation = Waiting::new(invocation);
        let waiting = pending.clone();
        let me = Rc::downgrade(self);
        let key = (sender.to_owned(), id.clone());
        let dialog = Rc::new(QuestionDialog::open(
            &self.app,
            message,
            &apps,
            choices,
            Rc::new(move |choice| {
                waiting.finish(&choice_reply(choice));
                if let Some(me) = me.upgrade() {
                    let gone = me.entries.borrow_mut().remove(&key.0, &key.1);
                    if let Some(entry) = gone {
                        entry.shown.close();
                    }
                    me.prune(&key.0);
                }
            }),
        ));
        self.entries.borrow_mut().insert(
            sender,
            &id,
            Entry {
                shown: match pids {
                    Some(_) => Shown::Processes(dialog),
                    None => Shown::Question(dialog),
                },
                pending,
            },
        );
    }

    /// `Close`: the calling sender's own prompts go; its waiting calls are
    /// answered unhandled. Another caller's prompts are left alone.
    fn close(&self, sender: &str) {
        let mine = self.entries.borrow_mut().take_sender(sender);
        for entry in mine {
            entry.discard();
        }
        self.prune(sender);
    }
}

pub fn start(app: &gtk::Application) {
    let Some(info) = gio::DBusNodeInfo::for_xml(XML)
        .ok()
        .and_then(|node| node.lookup_interface(INTERFACE))
    else {
        eprintln!("tuna-shell-gtk: mount operation handler interface did not parse");
        return;
    };
    let handler = Rc::new(Handler {
        app: app.clone(),
        entries: RefCell::new(Prompts::new()),
        watches: RefCell::new(HashMap::new()),
    });
    let conn = match private_session_bus() {
        Ok(conn) => conn,
        Err(e) => {
            eprintln!("tuna-shell-gtk: mount operation handler: no session bus: {e}");
            return;
        }
    };
    let bus = conn.clone();
    own_name(
        &conn,
        NAME,
        gio::BusNameOwnerFlags::REPLACE,
        move || {
            let handler = handler.clone();
            let registered = bus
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
                                handler
                                    .ask_choice(&sender, id, &message, None, &choices, invocation);
                                return;
                            }
                        }
                        "ShowProcesses" => {
                            if let Some((id, message, _icon, pids, choices)) =
                                params.get::<(String, String, String, Vec<i32>, Vec<String>)>()
                            {
                                handler.ask_choice(
                                    &sender,
                                    id,
                                    &message,
                                    Some(&pids),
                                    &choices,
                                    invocation,
                                );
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
        || eprintln!("tuna-shell-gtk: {NAME} is owned elsewhere"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(v: &glib::Variant) -> glib::VariantDict {
        glib::VariantDict::new(Some(&v.child_value(1)))
    }

    #[test]
    fn a_question_has_its_limits() {
        let choices = |n| vec!["Yes".to_owned(); n];
        assert!(!too_much("Eject?", &choices(MAX_CHOICES)));
        assert!(too_much("Eject?", &choices(MAX_CHOICES + 1)));
        assert!(too_much(&"x".repeat(MAX_TEXT + 1), &[]));
        assert!(too_much("Eject?", &["x".repeat(MAX_TEXT + 1)]));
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
        // GTK's gtkdbusinterfaces.xml and GNOME Shell's interface file spell
        // it with a capital G, unlike the bus name and the object path.
        let node = gio::DBusNodeInfo::for_xml(XML).unwrap();
        let iface = node
            .lookup_interface("org.Gtk.MountOperationHandler")
            .expect("the interface GtkMountOperation calls");
        for m in ["AskPassword", "AskQuestion", "ShowProcesses", "Close"] {
            assert!(iface.lookup_method(m).is_some(), "{m}");
        }
    }

    #[test]
    fn unlock_returns_the_gvfs_detail_keys() {
        let v = password_reply(&PasswordResponse::Unlock {
            password: tuna_shell_agents::Secret::new("hunter2".into()),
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

    /// Whatever prints an answer leaves the password out.
    #[test]
    fn a_printed_answer_has_no_password() {
        let answer = PasswordResponse::Unlock {
            password: tuna_shell_agents::Secret::new("hunter2".into()),
            remember: true,
            hidden_volume: false,
            system_volume: false,
            pim: 0,
        };
        let printed = format!("{answer:?}");
        assert!(!printed.contains("hunter2"), "{printed}");
    }

    #[test]
    fn cancel_aborts_and_a_choice_returns_its_index() {
        let v = password_reply(&PasswordResponse::Cancel);
        assert_eq!(v.child_value(0).get::<u32>(), Some(ABORTED));
        let c = choice_reply(1);
        assert_eq!(c.child_value(0).get::<u32>(), Some(HANDLED));
        assert_eq!(details(&c).lookup::<i32>("choice").unwrap(), Some(1));
        let escape = choice_reply(DISMISSED);
        assert_eq!(escape.child_value(0).get::<u32>(), Some(ABORTED));
        assert_eq!(escape.child_value(1).n_children(), 0);
    }

    /// Records each answer as (call, response code).
    struct Recorded(&'static str, Rc<RefCell<Vec<(&'static str, u32)>>>);

    impl Call for Recorded {
        fn answer(self, value: &glib::Variant) {
            let code = value.child_value(0).get::<u32>().unwrap();
            self.1.borrow_mut().push((self.0, code));
        }
    }

    #[test]
    fn a_replaced_or_closed_call_is_unhandled_not_aborted() {
        // gtkmountoperation.c `call_processes_proxy_cb` returns on
        // unhandled ("it means we called the method again") and cancels
        // the unmount on aborted.
        let answers = Rc::new(RefCell::new(Vec::new()));
        let call = |name| Recorded(name, answers.clone());
        let waiting = Waiting::new(call("first"));
        waiting.replace(call("update"));
        assert_eq!(*answers.borrow(), [("first", UNHANDLED)]);
        waiting.finish(&choice_reply(1));
        waiting.drop_unanswered();
        assert_eq!(answers.borrow()[1..], [("update", HANDLED)], "once only");

        answers.borrow_mut().clear();
        Waiting::new(call("closed")).drop_unanswered();
        assert_eq!(*answers.borrow(), [("closed", UNHANDLED)]);
    }
}
