//! GNOME's NetworkManager secret agent (networkAgent.js): registered
//! with NetworkManager's AgentManager as org.gnome.Shell.NetworkAgent,
//! it answers for a Wi-Fi network's password (WPA/SAE) or WEP key when
//! NetworkManager needs one to connect. It also handles 802.1X, mobile PINs
//! and VPN plugin external-UI prompts, and stores agent-owned secrets through
//! libsecret. This is the service part (ADR 0024): the shell draws the dialog,
//! a [`Surface`], and answers by the [`View`]'s request number. A view holds
//! no secret; a stored one is moved out with [`NetworkAgent::take_value`].

use crate::network_secrets::{self, Field};
use crate::Secret;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gio::prelude::*;

const NM: &str = "org.freedesktop.NetworkManager";
const AGENT_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager/AgentManager";
const AGENT_MANAGER: &str = "org.freedesktop.NetworkManager.AgentManager";
const AGENT_PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
const AGENT_ID: &str = "org.gnome.Shell.NetworkAgent";
const NO_SECRETS: &str = "org.freedesktop.NetworkManager.SecretAgent.NoSecrets";
const USER_CANCELED: &str = "org.freedesktop.NetworkManager.SecretAgent.UserCanceled";
/// NMSecretAgentGetSecretsFlags: the agent may prompt.
const ALLOW_INTERACTION: u32 = 0x1;

const XML: &str = r#"
<node>
  <interface name="org.freedesktop.NetworkManager.SecretAgent">
    <method name="GetSecrets">
      <arg type="a{sa{sv}}" name="connection" direction="in"/>
      <arg type="o" name="connection_path" direction="in"/>
      <arg type="s" name="setting_name" direction="in"/>
      <arg type="as" name="hints" direction="in"/>
      <arg type="u" name="flags" direction="in"/>
      <arg type="a{sa{sv}}" name="secrets" direction="out"/>
    </method>
    <method name="CancelGetSecrets">
      <arg type="o" name="connection_path" direction="in"/>
      <arg type="s" name="setting_name" direction="in"/>
    </method>
    <method name="SaveSecrets">
      <arg type="a{sa{sv}}" name="connection" direction="in"/>
      <arg type="o" name="connection_path" direction="in"/>
    </method>
    <method name="DeleteSecrets">
      <arg type="a{sa{sv}}" name="connection" direction="in"/>
      <arg type="o" name="connection_path" direction="in"/>
    </method>
  </interface>
</node>
"#;

/// What the shell's dialog shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// Named by every answer; one for a request that is over does nothing.
    /// A request whose reply is still in flight can still be cancelled.
    pub request: u64,
    pub title: String,
    pub message: String,
    pub fields: Vec<ViewField>,
}

/// One entry of the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewField {
    pub label: String,
    /// Hidden while typed.
    pub password: bool,
    pub editable: bool,
    /// Whether [`NetworkAgent::take_value`] has something to fill it with.
    pub stored: bool,
    /// A mobile PIN: 4 to 8 digits.
    pub pin: bool,
    /// How a Wi-Fi password or key is checked; `None` takes what is not empty.
    pub validator: Option<WifiSecret>,
}
impl ViewField {
    /// Whether `value` can answer this field, as [`NetworkAgent::submit`] checks it.
    pub fn valid(&self, value: &str) -> bool {
        network_secrets::takes(self.editable, self.pin, self.validator.as_ref(), value)
    }
}

/// Where prompts are shown: the dialog in the shell, a recording stand-in
/// in tests.
pub trait Surface {
    fn show(&self, view: &View);
    fn close(&self);
}

/// The one secret GNOME's dialog asks for on a Wi-Fi network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WifiSecret {
    /// WPA/WPA2/WPA3 personal: `psk`.
    Psk,
    /// Static WEP: `wep-key<idx>`, of NM's key type (1 hex/ascii key,
    /// 2 passphrase).
    Wep { index: u32, key_type: u32 },
}

impl WifiSecret {
    /// From the connection's 802-11-wireless-security key-mgmt
    /// (networkAgent.js `_getWirelessSecrets`); `None` for 802.1X.
    pub fn for_key_mgmt(key_mgmt: &str, wep_index: u32, wep_type: u32) -> Option<Self> {
        match key_mgmt {
            "wpa-none" | "wpa-psk" | "sae" => Some(Self::Psk),
            "none" => Some(Self::Wep {
                index: wep_index,
                key_type: wep_type,
            }),
            _ => None,
        }
    }

    /// The secret's key in the reply and its entry's hint.
    pub fn key(&self) -> String {
        match self {
            Self::Psk => "psk".to_owned(),
            Self::Wep { index, .. } => format!("wep-key{index}"),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Psk => "Password",
            Self::Wep { .. } => "Key",
        }
    }

    /// GNOME's validators (`_validateWpaPsk`, `_validateStaticWep`).
    pub fn valid(&self, value: &str) -> bool {
        let hex = |v: &str| v.chars().all(|c| c.is_ascii_hexdigit());
        match self {
            Self::Psk => {
                if value.len() == 64 {
                    hex(value)
                } else {
                    (8..=63).contains(&value.len())
                }
            }
            Self::Wep { key_type: 1, .. } => match value.len() {
                10 | 26 => hex(value),
                5 | 13 => value.chars().all(|c| c.is_ascii_alphabetic()),
                _ => false,
            },
            Self::Wep { key_type: 2, .. } => value.len() <= 64,
            Self::Wep { .. } => true,
        }
    }
}

/// The dialog's description, with GNOME's curly quotes.
pub fn wifi_message(ssid: &str) -> String {
    format!("Passwords or encryption keys are required to access the wireless network \u{201c}{ssid}\u{201d}")
}

struct Pending {
    invocation: gio::DBusMethodInvocation,
    connection: glib::Variant,
    connection_path: String,
    setting: String,
    fields: Vec<Field>,
    values: BTreeMap<String, Secret>,
}

/// The setting's dictionary in a GetSecrets reply: VPN nests an `a{ss}`
/// under `secrets`, every other setting has its string values directly.
fn reply_settings(setting: &str, values: &BTreeMap<String, Secret>) -> glib::Variant {
    let inner = glib::VariantDict::new(None);
    if setting == "vpn" {
        let secrets: BTreeMap<&str, &str> = values
            .iter()
            .map(|(key, value)| (key.as_str(), value.expose()))
            .collect();
        inner.insert_value("secrets", &secrets.to_variant());
    } else {
        for (key, value) in values {
            inner.insert_value(key, &value.expose().to_variant());
        }
    }
    inner.end()
}

/// The agent owns one request; cancellation also invalidates async work.
pub struct NetworkAgent {
    surface: Rc<dyn Surface>,
    pending: RefCell<Option<Pending>>,
    /// The current request's number.
    generation: Cell<u64>,
    replying: RefCell<Option<(String, String)>>,
}
impl NetworkAgent {
    pub fn new(surface: Rc<dyn Surface>) -> Rc<Self> {
        Rc::new(Self {
            surface,
            pending: RefCell::default(),
            generation: Cell::new(0),
            replying: RefCell::default(),
        })
    }

    fn get_secrets(
        self: &Rc<Self>,
        connection: glib::Variant,
        connection_path: String,
        setting: String,
        hints: Vec<String>,
        flags: u32,
        invocation: gio::DBusMethodInvocation,
    ) {
        self.dismiss();
        let generation = self.generation.get();
        *self.pending.borrow_mut() = Some(Pending {
            invocation,
            connection: connection.clone(),
            connection_path,
            setting: setting.clone(),
            fields: vec![],
            values: BTreeMap::new(),
        });
        let weak = Rc::downgrade(self);
        // The caller's thread-default context: the shell's default context
        // in production, a fresh context in tests.
        glib::MainContext::ref_thread_default().spawn_local(async move {
            let prompt = if setting == "vpn" {
                network_secrets::vpn(&connection, &hints, flags).await
            } else {
                network_secrets::fields(&connection, &setting, &hints)
                    .map(|fields| {
                        let ssid = network_secrets::section(&connection, "802-11-wireless")
                            .and_then(|s| s.lookup_value("ssid", None))
                            .and_then(|v| v.get::<Vec<u8>>())
                            .map(|s| String::from_utf8_lossy(&s).into_owned());
                        let conn = network_secrets::section(&connection, "connection");
                        network_secrets::VpnPrompt {
                            title: "Authentication required".into(),
                            message: ssid.map(|s| wifi_message(&s)).unwrap_or_else(|| {
                                format!(
                                    "Authentication is required to connect to “{}”",
                                    network_secrets::text(conn.as_ref(), "id")
                                )
                            }),
                            fields,
                            values: BTreeMap::new(),
                        }
                    })
                    .ok_or_else(|| "unsupported NetworkManager secret request".to_owned())
            };
            let Some(agent) = weak.upgrade() else { return };
            if agent.generation.get() != generation {
                return;
            }
            let mut prompt = match prompt {
                Ok(p) => p,
                Err(error) => {
                    agent.fail(&error);
                    return;
                }
            };
            let conn = network_secrets::section(&connection, "connection");
            let uuid = network_secrets::text(conn.as_ref(), "uuid");
            for field in &mut prompt.fields {
                if field.password {
                    if flags & 2 != 0 {
                        field.value = Secret::default();
                    } else if let Some(key) = field.key.as_deref() {
                        if let Some(stored) = network_secrets::lookup(&uuid, &setting, key).await {
                            field.value = stored;
                        }
                    }
                }
            }
            if agent.generation.get() != generation {
                return;
            }
            let complete = prompt.fields.iter().all(|f| f.valid(f.value.expose()));
            {
                let mut request = agent.pending.borrow_mut();
                let Some(pending) = request.as_mut() else {
                    return;
                };
                pending.fields = prompt.fields;
                pending.values = prompt.values;
            }
            // Interaction requested: show even prefilled fields, as GNOME does.
            if flags & ALLOW_INTERACTION == 0 {
                if complete {
                    agent.reply_values();
                } else {
                    agent.fail("no stored secrets, and no prompting allowed");
                }
            } else if agent
                .pending
                .borrow()
                .as_ref()
                .is_some_and(|p| p.fields.is_empty())
            {
                agent.reply_values();
            } else {
                agent.show(generation, &prompt.title, &prompt.message);
            }
        });
    }
    fn show(&self, request: u64, title: &str, message: &str) {
        let Some(fields) = self.pending.borrow().as_ref().map(|p| {
            p.fields
                .iter()
                .map(|f| ViewField {
                    label: f.label.clone(),
                    password: f.password,
                    editable: f.key.is_some(),
                    stored: !f.value.expose().is_empty(),
                    pin: f.key.as_deref() == Some("pin"),
                    validator: f.validator.clone(),
                })
                .collect()
        }) else {
            return;
        };
        // No borrow is held here: the shell calls back while it draws.
        self.surface.show(&View {
            request,
            title: title.to_owned(),
            message: message.to_owned(),
            fields,
        });
    }

    fn is_current(&self, request: u64) -> bool {
        self.generation.get() == request && self.pending.borrow().is_some()
    }

    /// Move a field's stored value out, once: the request then holds none
    /// while the dialog is open.
    pub fn take_value(&self, request: u64, field: usize) -> Secret {
        if !self.is_current(request) {
            return Secret::default();
        }
        self.pending
            .borrow_mut()
            .as_mut()
            .and_then(|p| p.fields.get_mut(field))
            .map(|f| std::mem::take(&mut f.value))
            .unwrap_or_default()
    }

    /// Whether `values`, one per field, can be submitted.
    pub fn valid(&self, request: u64, values: &[&str]) -> bool {
        self.generation.get() == request
            && self.pending.borrow().as_ref().is_some_and(|p| {
                p.fields.len() == values.len()
                    && p.fields.iter().zip(values).all(|(f, v)| f.valid(v))
            })
    }

    /// The user's answer, one value per field. Values that do not pass
    /// [`Self::valid`] are not sent.
    pub fn submit(self: &Rc<Self>, request: u64, values: Vec<Secret>) {
        let typed: Vec<&str> = values.iter().map(Secret::expose).collect();
        if !self.valid(request, &typed) {
            return;
        }
        if let Some(pending) = self.pending.borrow_mut().as_mut() {
            for (field, value) in pending.fields.iter_mut().zip(values) {
                field.value = value;
            }
        }
        self.reply_values();
    }

    /// The user refused, or the shell cannot show the request. This also
    /// cancels a reply that is still in flight; once it has been sent, or
    /// for an older request, it does nothing.
    pub fn cancel(&self, request: u64) {
        let open = self.pending.borrow().is_some() || self.replying.borrow().is_some();
        if self.generation.get() == request && open {
            self.dismiss();
        }
    }

    /// Cancel whatever is in progress and close the dialog.
    fn dismiss(&self) {
        self.generation.set(self.generation.get() + 1);
        self.replying.borrow_mut().take();
        let pending = self.pending.borrow_mut().take();
        if let Some(p) = pending {
            p.invocation
                .return_dbus_error(USER_CANCELED, "the user cancelled");
        }
        self.surface.close();
    }

    fn fail(&self, error: &str) {
        if let Some(p) = self.pending.borrow_mut().take() {
            p.invocation.return_dbus_error(NO_SECRETS, error);
        }
        self.surface.close();
    }
    fn reply_values(self: &Rc<Self>) {
        let Some(mut p) = self.pending.borrow_mut().take() else {
            return;
        };
        self.surface.close();
        for f in p.fields {
            if let Some(key) = f.key {
                p.values.insert(key, f.value);
            }
        }
        let generation = self.generation.get();
        *self.replying.borrow_mut() = Some((p.connection_path.clone(), p.setting.clone()));
        let weak = Rc::downgrade(self);
        glib::MainContext::ref_thread_default().spawn_local(async move {
            let conn = network_secrets::section(&p.connection, "connection");
            let uuid = network_secrets::text(conn.as_ref(), "uuid");
            let id = network_secrets::text(conn.as_ref(), "id");
            for (key, value) in &p.values {
                if network_secrets::agent_owned(&p.connection, &p.setting, key) {
                    let stored = network_secrets::store(&uuid, &id, &p.setting, key, value).await;
                    if weak
                        .upgrade()
                        .is_none_or(|a| a.generation.get() != generation)
                    {
                        p.invocation
                            .return_dbus_error(USER_CANCELED, "the request was cancelled");
                        return;
                    }
                    if let Err(error) = stored {
                        if let Some(agent) = weak.upgrade() {
                            agent.replying.borrow_mut().take();
                        }
                        p.invocation.return_dbus_error(NO_SECRETS, &error);
                        return;
                    }
                }
            }
            if let Some(agent) = weak.upgrade() {
                if agent.generation.get() != generation {
                    p.invocation
                        .return_dbus_error(USER_CANCELED, "the request was cancelled");
                    return;
                }
                agent.replying.borrow_mut().take();
            } else {
                p.invocation
                    .return_dbus_error(USER_CANCELED, "the agent stopped");
                return;
            }
            let settings = reply_settings(&p.setting, &p.values);
            let entry = glib::Variant::from_dict_entry(&p.setting.to_variant(), &settings);
            let dict = glib::Variant::array_from_iter_with_type(
                glib::VariantTy::new("{sa{sv}}").expect("valid type"),
                [entry],
            );
            p.invocation
                .return_value(Some(&glib::Variant::tuple_from_iter([dict])));
        });
    }
    /// NetworkManager's CancelGetSecrets.
    fn cancel_get_secrets(&self, connection_path: &str, setting: &str) {
        if self
            .pending
            .borrow()
            .as_ref()
            .is_some_and(|p| p.connection_path == connection_path && p.setting == setting)
            || self
                .replying
                .borrow()
                .as_ref()
                .is_some_and(|(path, name)| path == connection_path && name == setting)
        {
            self.dismiss();
        }
    }

    /// One call on the SecretAgent object, its sender already checked.
    fn method_call(
        self: &Rc<Self>,
        method: &str,
        params: glib::Variant,
        invocation: gio::DBusMethodInvocation,
    ) {
        match method {
            "GetSecrets" => {
                let path = params.child_value(1).str().unwrap_or_default().to_owned();
                let setting = params.child_value(2).str().unwrap_or_default().to_owned();
                let flags = params.child_value(4).get::<u32>().unwrap_or(0);
                let hints = params
                    .child_value(3)
                    .get::<Vec<String>>()
                    .unwrap_or_default();
                self.get_secrets(
                    params.child_value(0),
                    path,
                    setting,
                    hints,
                    flags,
                    invocation,
                );
            }
            "CancelGetSecrets" => {
                let path = params.child_value(0).str().unwrap_or_default().to_owned();
                let setting = params.child_value(1).str().unwrap_or_default().to_owned();
                self.cancel_get_secrets(&path, &setting);
                invocation.return_value(None);
            }
            "SaveSecrets" | "DeleteSecrets" => {
                keyring_method(params.child_value(0), method == "DeleteSecrets", invocation)
            }
            _ => invocation.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method),
        }
    }
}

/// Save/DeleteSecrets use the same libsecret attributes as GNOME's agent.
fn keyring_method(connection: glib::Variant, delete: bool, invocation: gio::DBusMethodInvocation) {
    glib::MainContext::ref_thread_default().spawn_local(async move {
        let conn = network_secrets::section(&connection, "connection");
        let uuid = network_secrets::text(conn.as_ref(), "uuid");
        let id = network_secrets::text(conn.as_ref(), "id");
        for entry in connection.iter() {
            let setting = entry.child_value(0).str().unwrap_or_default().to_owned();
            if delete {
                if let Err(error) = network_secrets::delete(&uuid, &setting).await {
                    invocation.return_dbus_error(NO_SECRETS, &error);
                    return;
                }
                continue;
            }
            let values = if setting == "vpn" {
                let dict = glib::VariantDict::new(Some(&entry.child_value(1)));
                network_secrets::secret_map(&dict, "secrets")
            } else {
                entry
                    .child_value(1)
                    .iter()
                    .filter_map(|e| {
                        Some((
                            e.child_value(0).str()?.to_owned(),
                            Secret::new(e.child_value(1).as_variant()?.get::<String>()?),
                        ))
                    })
                    .collect()
            };
            for (key, value) in values {
                if network_secrets::agent_owned(&connection, &setting, &key) {
                    if let Err(error) =
                        network_secrets::store(&uuid, &id, &setting, &key, &value).await
                    {
                        invocation.return_dbus_error(NO_SECRETS, &error);
                        return;
                    }
                }
            }
        }
        invocation.return_value(None);
    });
}

/// Serve the agent on the system bus and register it with
/// NetworkManager, again whenever NetworkManager (re)starts.
pub fn start(surface: Rc<dyn Surface>) -> Rc<NetworkAgent> {
    let agent = NetworkAgent::new(surface);
    agent.start();
    agent
}

impl NetworkAgent {
    /// Serve the agent on the system bus and register it with
    /// NetworkManager, again whenever NetworkManager (re)starts.
    pub fn start(self: &Rc<Self>) {
        let served = self.clone();
        let node = match gio::DBusNodeInfo::for_xml(XML) {
            Ok(n) => n,
            Err(e) => {
                log!("network agent interface: {e}");
                return;
            }
        };
        gio::bus_get(gio::BusType::System, gio::Cancellable::NONE, move |conn| {
            let Ok(conn) = conn else {
                return;
            };
            let Some(info) = node.lookup_interface("org.freedesktop.NetworkManager.SecretAgent")
            else {
                return;
            };
            let calls = served.clone();
            let registered = conn
                .register_object(AGENT_PATH, &info)
                .method_call(move |_, sender, _, _, method, params, invocation| {
                    // Only NetworkManager may ask.
                    if !sender_is_nm(sender) {
                        invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "only NetworkManager may ask for secrets",
                        );
                        return;
                    }
                    calls.method_call(method, params, invocation);
                })
                .build();
            if let Err(e) = registered {
                log!("network agent object: {e}");
                return;
            }
            let conn2 = conn.clone();
            let owner = NM_OWNER.with(|o| o.clone());
            crate::watch_name(&conn, NM, move |owned| {
                if !owned {
                    owner.borrow_mut().take();
                    return;
                }
                register(&conn2, owner.clone());
            });
        });
    }
}

thread_local! {
    /// NetworkManager's unique name while it runs: the only sender the
    /// agent answers.
    static NM_OWNER: Rc<RefCell<Option<String>>> = Rc::default();
}

fn sender_is_nm(sender: Option<&str>) -> bool {
    NM_OWNER.with(|o| o.borrow().as_deref().is_some_and(|nm| Some(nm) == sender))
}

fn register(conn: &gio::DBusConnection, owner: Rc<RefCell<Option<String>>>) {
    conn.call(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "GetNameOwner",
        Some(&(NM,).to_variant()),
        glib::VariantTy::new("(s)").ok(),
        gio::DBusCallFlags::NONE,
        5000,
        gio::Cancellable::NONE,
        move |reply| {
            *owner.borrow_mut() = reply.ok().and_then(|v| v.child_value(0).get::<String>());
        },
    );
    conn.call(
        Some(NM),
        AGENT_MANAGER_PATH,
        AGENT_MANAGER,
        "Register",
        Some(&(AGENT_ID,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        10_000,
        gio::Cancellable::NONE,
        |res| match res {
            Ok(_) => log!("network agent registered"),
            Err(e) => log!("network agent not registered: {e}"),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    #[test]
    fn secrets_follow_key_management_like_gnome() {
        assert_eq!(
            WifiSecret::for_key_mgmt("wpa-psk", 0, 0),
            Some(WifiSecret::Psk)
        );
        assert_eq!(WifiSecret::for_key_mgmt("sae", 0, 0), Some(WifiSecret::Psk));
        assert_eq!(
            WifiSecret::for_key_mgmt("none", 2, 1).map(|s| s.key()),
            Some("wep-key2".to_owned())
        );
        assert_eq!(WifiSecret::for_key_mgmt("wpa-eap", 0, 0), None);
        assert_eq!(WifiSecret::Psk.label(), "Password");
    }

    #[test]
    fn validators_follow_gnome() {
        let psk = WifiSecret::Psk;
        assert!(!psk.valid("short"));
        assert!(psk.valid("eight ch"));
        assert!(psk.valid(&"a".repeat(63)));
        assert!(psk.valid(&"0123456789abcdef".repeat(4)));
        assert!(!psk.valid(&"g".repeat(64)));
        let wep = WifiSecret::Wep {
            index: 0,
            key_type: 1,
        };
        assert!(wep.valid("0123456789"));
        assert!(wep.valid("abcde"));
        assert!(!wep.valid("abc12"));
        assert!(!wep.valid("0123"));
    }

    #[test]
    fn message_quotes_the_network_like_gnome() {
        assert_eq!(
            wifi_message("Home"),
            "Passwords or encryption keys are required to access the wireless network \u{201c}Home\u{201d}"
        );
    }

    #[test]
    fn reply_types_match_what_networkmanager_expects() {
        let values = BTreeMap::from([("password".to_owned(), Secret::new("typed".into()))]);
        let plain = glib::VariantDict::new(Some(&reply_settings("802-1x", &values)));
        let password = plain.lookup_value("password", None).unwrap();
        assert_eq!(password.type_().as_str(), "s");
        assert_eq!(password.str(), Some("typed"));
        let vpn = glib::VariantDict::new(Some(&reply_settings("vpn", &values)));
        let secrets = vpn.lookup_value("secrets", None).unwrap();
        assert_eq!(secrets.type_().as_str(), "a{ss}");
        assert_eq!(
            secrets.get::<BTreeMap<String, String>>().unwrap()["password"],
            "typed"
        );
    }

    /// Records what the shell's dialog is told.
    #[derive(Default)]
    struct Recording {
        shown: RefCell<Vec<View>>,
        closed: Cell<u32>,
    }
    impl Surface for Recording {
        fn show(&self, view: &View) {
            self.shown.borrow_mut().push(view.clone());
        }
        fn close(&self) {
            self.closed.set(self.closed.get() + 1);
        }
    }

    type Reply = glib::JoinHandle<Result<glib::Variant, glib::Error>>;

    async fn peer(socket: UnixStream, server: bool) -> gio::DBusConnection {
        let stream = gio::Socket::from_fd(OwnedFd::from(socket))
            .unwrap()
            .connection_factory_create_connection();
        let guid = server.then(gio::dbus_generate_guid);
        let flags = if server {
            gio::DBusConnectionFlags::AUTHENTICATION_SERVER
        } else {
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
        };
        gio::DBusConnection::new_future(&stream, guid.as_deref(), flags, None)
            .await
            .unwrap()
    }

    /// Run `test` against an agent served on a peer-to-peer connection.
    fn served<F: std::future::Future<Output = ()>>(
        test: impl FnOnce(Rc<NetworkAgent>, Rc<Recording>, gio::DBusConnection) -> F,
    ) {
        let _dispatch = crate::test_dispatch_guard();
        // A context of its own: the registration closure is thread-local,
        // and sharing the default context let another test's block_on
        // finalize it on the wrong thread and abort the suite.
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let (near, far) = UnixStream::pair().unwrap();
                    let server =
                        glib::MainContext::ref_thread_default().spawn_local(peer(near, true));
                    let client = peer(far, false).await;
                    let server = server.await.unwrap();
                    let surface = Rc::new(Recording::default());
                    let agent = NetworkAgent::new(surface.clone());
                    let calls = agent.clone();
                    let info = gio::DBusNodeInfo::for_xml(XML)
                        .unwrap()
                        .lookup_interface("org.freedesktop.NetworkManager.SecretAgent")
                        .unwrap();
                    let registration = server
                        .register_object(AGENT_PATH, &info)
                        .method_call(move |_, _, _, _, method, params, invocation| {
                            calls.method_call(method, params, invocation);
                        })
                        .build()
                        .unwrap();
                    test(agent, surface, client).await;
                    // Unregister on this thread before the connections drop,
                    // so the thread-local closure is finalized here.
                    let _ = server.unregister_object(registration);
                });
            })
            .unwrap();
    }

    fn call(client: &gio::DBusConnection, method: &str, params: glib::Variant) -> Reply {
        let client = client.clone();
        let method = method.to_owned();
        glib::MainContext::ref_thread_default().spawn_local(async move {
            client
                .call_future(
                    None,
                    AGENT_PATH,
                    "org.freedesktop.NetworkManager.SecretAgent",
                    &method,
                    Some(&params),
                    None,
                    gio::DBusCallFlags::NONE,
                    10_000,
                )
                .await
        })
    }

    /// GetSecrets for a WPA network with a password already in the request.
    fn get_secrets(client: &gio::DBusConnection, flags: u32) -> Reply {
        let text = |key: &str, value: &str| (key.to_owned(), value.to_variant());
        let connection = HashMap::from([
            ("connection".to_owned(), HashMap::from([text("id", "Home")])),
            (
                "802-11-wireless-security".to_owned(),
                HashMap::from([text("key-mgmt", "wpa-psk"), text("psk", "stored-secret")]),
            ),
        ]);
        let params = (
            connection,
            glib::variant::ObjectPath::try_from("/connection/1".to_owned()).unwrap(),
            "802-11-wireless-security",
            Vec::<String>::new(),
            flags,
        )
            .to_variant();
        call(client, "GetSecrets", params)
    }

    async fn view(surface: &Recording, count: usize) -> View {
        for _ in 0..1000 {
            if surface.shown.borrow().len() >= count {
                return surface.shown.borrow()[count - 1].clone();
            }
            glib::timeout_future(std::time::Duration::from_millis(5)).await;
        }
        panic!("no prompt was shown");
    }

    fn psk(reply: glib::Variant) -> String {
        type Settings = HashMap<String, HashMap<String, glib::Variant>>;
        let settings = reply.child_value(0).get::<Settings>().unwrap();
        settings["802-11-wireless-security"]["psk"].get().unwrap()
    }

    async fn error(reply: Reply) -> String {
        let error = reply.await.unwrap().unwrap_err();
        gio::DBusError::remote_error(&error).unwrap().to_string()
    }

    #[test]
    fn a_view_field_takes_what_the_agent_takes() {
        let field = |editable, pin, validator| ViewField {
            label: String::new(),
            password: true,
            editable,
            stored: false,
            pin,
            validator,
        };
        let psk = field(true, false, Some(WifiSecret::Psk));
        assert!(psk.valid("eight ch") && !psk.valid("short") && !psk.valid(""));
        let pin = field(true, true, None);
        assert!(pin.valid("1234") && !pin.valid("123") && !pin.valid("abcd"));
        assert!(field(true, false, None).valid("x") && !field(true, false, None).valid(""));
        assert!(field(false, false, None).valid(""));
    }

    #[test]
    fn a_view_holds_no_secret_and_a_stored_one_moves_out_once() {
        served(|agent, surface, client| async move {
            let reply = get_secrets(&client, ALLOW_INTERACTION);
            let view = view(&surface, 1).await;
            assert!(!format!("{view:?}").contains("stored-secret"));
            assert!(view.fields[0].stored && view.fields[0].password);
            let request = view.request;
            assert_eq!(agent.take_value(request + 1, 0).expose(), "");
            assert_eq!(agent.take_value(request, 0).expose(), "stored-secret");
            assert_eq!(agent.take_value(request, 0).expose(), "");

            // Neither an invalid answer nor one for another request is sent.
            assert!(!agent.valid(request, &["short"]));
            assert!(!agent.valid(request, &[]));
            agent.submit(request, vec![Secret::new("short".into())]);
            agent.submit(request + 1, vec![Secret::new("other-password".into())]);
            agent.submit(request, vec![Secret::new("typed-password".into())]);
            assert_eq!(psk(reply.await.unwrap().unwrap()), "typed-password");
            assert!(!agent.valid(request, &["typed-password"]));
        });
    }

    #[test]
    fn a_newer_request_or_a_cancel_ends_the_older_one() {
        served(|agent, surface, client| async move {
            let first = get_secrets(&client, ALLOW_INTERACTION);
            let old = view(&surface, 1).await.request;
            let second = get_secrets(&client, ALLOW_INTERACTION);
            let new = view(&surface, 2).await.request;
            assert_eq!(error(first).await, USER_CANCELED);

            // Answers to the request that is over do nothing.
            let closed = surface.closed.get();
            agent.cancel(old);
            agent.submit(old, vec![Secret::new("typed-password".into())]);
            assert_eq!(surface.closed.get(), closed);
            assert!(agent.valid(new, &["typed-password"]));

            agent.cancel(new);
            assert_eq!(surface.closed.get(), closed + 1);
            assert_eq!(error(second).await, USER_CANCELED);

            let third = get_secrets(&client, ALLOW_INTERACTION);
            view(&surface, 3).await;
            let params = (
                glib::variant::ObjectPath::try_from("/connection/1".to_owned()).unwrap(),
                "802-11-wireless-security",
            )
                .to_variant();
            call(&client, "CancelGetSecrets", params)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(error(third).await, USER_CANCELED);
        });
    }

    #[test]
    fn a_cancel_while_the_reply_is_in_flight_still_cancels() {
        served(|agent, surface, client| async move {
            let reply = get_secrets(&client, ALLOW_INTERACTION);
            let request = view(&surface, 1).await.request;
            // No yield between the two: the reply has not been sent yet.
            agent.submit(request, vec![Secret::new("typed-password".into())]);
            agent.cancel(request);
            assert_eq!(error(reply).await, USER_CANCELED);

            // Once a reply has been sent, a cancel does nothing.
            let reply = get_secrets(&client, ALLOW_INTERACTION);
            let request = view(&surface, 2).await.request;
            agent.submit(request, vec![Secret::new("typed-password".into())]);
            assert_eq!(psk(reply.await.unwrap().unwrap()), "typed-password");
            let closed = surface.closed.get();
            agent.cancel(request);
            assert_eq!(surface.closed.get(), closed);
        });
    }

    #[test]
    fn without_interaction_the_stored_secret_is_sent_unseen() {
        served(|_agent, surface, client| async move {
            let reply = get_secrets(&client, 0);
            assert_eq!(psk(reply.await.unwrap().unwrap()), "stored-secret");
            assert!(surface.shown.borrow().is_empty());
        });
    }
}
