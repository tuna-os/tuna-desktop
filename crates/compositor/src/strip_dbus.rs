//! `org.tuna.Shell.Strip1` D-Bus API: scripts drive the scroll-mode strip
//! (#2014, `docs/niri-parity.md` "Control protocol").
//!
//! Focuses, moves and resizes columns and reads their layout, as the shell
//! control protocol does for the desktop's own shell, whose socket stays
//! closed to everyone else. Off until the user sets
//! `org.tuna.shell.strip scripting`, refused while the session is locked and
//! to other users, Flatpak and Snap apps. The user's native processes are
//! trusted (ADR 0010). Window ids and widths only: no titles, no app ids.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tuna_shell_control::{StripAction, StripLayout};
use zbus::message::Header;
use zbus::{interface, Connection};

use crate::clipboard_dbus::{oneshot, OneshotSender, RateLimiter};
use crate::sandbox_identity::Confinement;

pub(crate) const NAME: &str = "org.tuna.Shell.Strip";
const PATH: &str = "/org/tuna/Shell/Strip";

const LOOP_TIMEOUT: Duration = Duration::from_secs(5);
const IDENTITY_TIMEOUT: Duration = Duration::from_millis(500);

/// Why the event loop refuses a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    Disabled,
    Locked,
    /// `RunAction` names a schema or key that has no action.
    UnknownAction,
    /// `RunAction` names a binding of a layout the session is not in.
    WrongLayout,
    /// `RunAction` names an action only a shell can run, and none that can
    /// is connected.
    Unavailable,
}

/// The schema whose keys `RunAction` runs as scroll mode's bindings.
pub(crate) const STRIP_BINDINGS_SCHEMA: &str = "org.tuna.shell.strip.keybindings";
/// Pseudo-schema of Mosaic's fixed chords, which have no GSettings keys.
pub(crate) const MOSAIC_ACTIONS_SCHEMA: &str = "org.tuna.shell.mosaic.actions";
/// Tuna's own shortcuts: some run here, the rest in the shell.
pub(crate) const SHELL_KEYBINDINGS_SCHEMA: &str = "org.tuna.shell.keybindings";
/// Tuna's clipboard history shortcut, run by the shell.
pub(crate) const CLIPBOARD_SCHEMA: &str = "org.tuna.shell.clipboard";
/// Pseudo-schema of the layout switch.
pub(crate) const WM_ACTIONS_SCHEMA: &str = "org.tuna.shell.wm.actions";

/// The action the shell runs for `key` of `schema`, if it is one of those.
pub(crate) fn shell_action(
    schema: &str,
    key: &str,
) -> Option<tuna_shell_control::features::shell_action::ShellAction> {
    use tuna_shell_control::features::shell_action::ShellAction;
    Some(match (schema, key) {
        (SHELL_KEYBINDINGS_SCHEMA, "show-keyboard-shortcuts") => ShellAction::ShowKeyboardShortcuts,
        (SHELL_KEYBINDINGS_SCHEMA, "speak-selection") => ShellAction::SpeakSelection,
        (SHELL_KEYBINDINGS_SCHEMA, "read-window") => ShellAction::ReadWindow,
        (SHELL_KEYBINDINGS_SCHEMA, "dictate") => ShellAction::Dictate,
        (SHELL_KEYBINDINGS_SCHEMA, "open-agent") => ShellAction::OpenAgent,
        (CLIPBOARD_SCHEMA, "toggle-clipboard-history") => ShellAction::ToggleClipboardHistory,
        _ => return None,
    })
}

/// Whether a call may run: `scripting` is on and the session is unlocked.
pub(crate) fn admit(scripting: bool, locked: bool) -> Result<(), Refusal> {
    if !scripting {
        Err(Refusal::Disabled)
    } else if locked {
        Err(Refusal::Locked)
    } else {
        Ok(())
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.tuna.Shell.Strip.Error")]
pub(crate) enum StripDbusError {
    #[zbus(error)]
    ZBus(zbus::Error),
    NotAllowed(String),
    Disabled(String),
    Locked(String),
    UnknownAction(String),
    WrongLayout(String),
    TooBusy(String),
    Unavailable(String),
}

impl From<Refusal> for StripDbusError {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Disabled => Self::Disabled("org.tuna.shell.strip scripting is off".into()),
            Refusal::Locked => Self::Locked("session is locked".into()),
            Refusal::UnknownAction => {
                Self::UnknownAction("no action has that schema and key".into())
            }
            Refusal::WrongLayout => Self::WrongLayout("that action is for another layout".into()),
            Refusal::Unavailable => Self::Unavailable("no shell is connected to run that".into()),
        }
    }
}

/// A call routed from D-Bus to the compositor event loop.
pub(crate) enum Method {
    Action {
        action: StripAction,
        /// Whether it changed anything.
        reply: OneshotSender<Result<bool, Refusal>>,
    },
    GetLayout {
        reply: OneshotSender<Result<Option<StripLayout>, Refusal>>,
    },
    /// A binding by its schema and key name, as its chord would run it.
    RunAction {
        schema: String,
        key: String,
        reply: OneshotSender<Result<(), Refusal>>,
    },
}

/// `GetLayout`'s reply. Field by field, so that what the control protocol
/// adds to its layout does not reach scripts unnoticed.
fn layout_json(layout: Option<&StripLayout>) -> String {
    layout
        .map_or(serde_json::Value::Null, |layout| {
            let columns: Vec<_> = layout
                .columns
                .iter()
                .map(|column| {
                    serde_json::json!({ "windows": column.windows, "width": column.width })
                })
                .collect();
            serde_json::json!({
                "workspace": layout.workspace,
                "columns": columns,
                "focused_column": layout.focused_column,
            })
        })
        .to_string()
}

/// What the bus and `/proc` say about a caller.
#[derive(Debug, Clone, Copy)]
struct Caller {
    uid: Option<u32>,
    confinement: Confinement,
}

impl Caller {
    const UNKNOWN: Self = Self {
        uid: None,
        confinement: Confinement::Unknown,
    };

    /// A native process of the user, in whatever systemd scope it runs.
    fn allowed(self) -> bool {
        self.uid == Some(rustix::process::geteuid().as_raw())
            && self.confinement == Confinement::Native
    }
}

/// A test's stand-in for caller discovery, by unique bus name.
#[cfg(test)]
type MockLookup = Arc<dyn Fn(&str) -> Caller + Send + Sync>;

/// How D-Bus callers are identified.
enum CallerLookup {
    Real,
    #[cfg(test)]
    Mock(MockLookup),
}

impl CallerLookup {
    /// The caller, unknown when the answer does not arrive in time.
    async fn resolve(&self, conn: &Connection, sender: &str) -> Caller {
        match self {
            Self::Real => futures_lite::future::or(
                async { resolve_real_caller(conn, sender).await.ok() },
                async {
                    async_io::Timer::after(IDENTITY_TIMEOUT).await;
                    None
                },
            )
            .await
            .unwrap_or(Caller::UNKNOWN),
            #[cfg(test)]
            Self::Mock(lookup) => lookup(sender),
        }
    }
}

async fn resolve_real_caller(conn: &Connection, sender: &str) -> zbus::Result<Caller> {
    let unique = zbus::names::UniqueName::try_from(sender)?;
    let credentials = zbus::fdo::DBusProxy::new(conn)
        .await?
        .get_connection_credentials(unique.into())
        .await?;
    let uid = credentials.unix_user_id();
    let cell = crate::sandbox_identity::confinement_async(Arc::new(credentials));
    loop {
        if let Some(confinement) = cell.get() {
            return Ok(Caller {
                uid,
                confinement: *confinement,
            });
        }
        async_io::Timer::after(Duration::from_millis(1)).await;
    }
}

struct Service {
    to_loop: calloop::channel::Sender<Method>,
    rate_limiter: Mutex<RateLimiter>,
    lookup: CallerLookup,
}

impl Service {
    async fn dispatch<T>(
        &self,
        conn: &Connection,
        header: &Header<'_>,
        build: impl FnOnce(OneshotSender<Result<T, Refusal>>) -> Method,
    ) -> Result<T, StripDbusError> {
        let not_allowed =
            || StripDbusError::NotAllowed("only your own unsandboxed programs may call".into());
        let sender = header.sender().ok_or_else(not_allowed)?.as_str();
        let in_rate = self
            .rate_limiter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .allow(sender, Instant::now());
        if !in_rate {
            return Err(StripDbusError::TooBusy("rate limit exceeded".into()));
        }
        if !self.lookup.resolve(conn, sender).await.allowed() {
            return Err(not_allowed());
        }
        let (tx, rx) = oneshot();
        let unavailable =
            || StripDbusError::Unavailable("the compositor did not answer in time".into());
        self.to_loop.send(build(tx)).map_err(|_| unavailable())?;
        let answer = futures_lite::future::or(rx, async {
            async_io::Timer::after(LOOP_TIMEOUT).await;
            None
        })
        .await;
        Ok(answer.ok_or_else(unavailable)??)
    }

    async fn act(
        &self,
        conn: &Connection,
        header: &Header<'_>,
        action: StripAction,
    ) -> Result<bool, StripDbusError> {
        self.dispatch(conn, header, |reply| Method::Action { action, reply })
            .await
    }
}

/// Each action answers whether it changed the focus, the order of the
/// columns or a width: false at the strip's end, for a width the column
/// already has, and when no column has the focus
/// ([`strip_action`](crate::windows::WindowManager::strip_action)).
#[interface(name = "org.tuna.Shell.Strip1")]
impl Service {
    #[zbus(property)]
    async fn version(&self) -> u32 {
        1
    }

    async fn focus_column_left(
        &self,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<bool, StripDbusError> {
        self.act(conn, &header, StripAction::FocusColumnLeft).await
    }

    async fn focus_column_right(
        &self,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<bool, StripDbusError> {
        self.act(conn, &header, StripAction::FocusColumnRight).await
    }

    async fn move_column_left(
        &self,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<bool, StripDbusError> {
        self.act(conn, &header, StripAction::MoveColumnLeft).await
    }

    async fn move_column_right(
        &self,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<bool, StripDbusError> {
        self.act(conn, &header, StripAction::MoveColumnRight).await
    }

    /// `width` in logical pixels.
    async fn set_column_width(
        &self,
        width: u32,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<bool, StripDbusError> {
        self.act(conn, &header, StripAction::SetColumnWidth { width })
            .await
    }

    /// Run the binding `key` of `schema` as its chord would, wherever the
    /// user has bound it: `org.tuna.shell.strip.keybindings` (scrolling
    /// layout), `org.tuna.shell.mosaic.actions` (mosaic layout),
    /// `org.tuna.shell.wm.actions` (the layout switch, in any layout),
    /// `org.tuna.shell.keybindings` or `org.tuna.shell.clipboard`
    /// (`toggle-clipboard-history`). Fails with `UnknownAction` for a name
    /// that has no action, with `WrongLayout` in a layout the action is not
    /// for and with `Unavailable` when it needs a shell and none is connected.
    async fn run_action(
        &self,
        schema: String,
        key: String,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), StripDbusError> {
        self.dispatch(conn, &header, |reply| Method::RunAction {
            schema,
            key,
            reply,
        })
        .await
    }

    /// The active workspace's strip as JSON, `null` outside scroll mode.
    async fn get_layout(
        &self,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, StripDbusError> {
        let layout = self
            .dispatch(conn, &header, |reply| Method::GetLayout { reply })
            .await?;
        Ok(layout_json(layout.as_ref()))
    }
}

/// Serve the interface; `None` when another process owns the name.
fn serve(
    builder: zbus::connection::Builder<'_>,
    to_loop: calloop::channel::Sender<Method>,
    lookup: CallerLookup,
) -> zbus::Result<Option<Connection>> {
    let service = Service {
        to_loop,
        rate_limiter: Mutex::new(RateLimiter::default()),
        lookup,
    };
    let conn = zbus::block_on(builder.serve_at(PATH, service).build())?;
    let flags = zbus::fdo::RequestNameFlags::DO_NOT_QUEUE;
    let reply = zbus::block_on(conn.request_name_with_flags(NAME, flags))?;
    Ok((reply == zbus::fdo::RequestNameReply::PrimaryOwner).then_some(conn))
}

/// Start `org.tuna.Shell.Strip` on the session bus.
pub(crate) fn start() -> calloop::channel::Channel<Method> {
    let (to_loop, from_dbus) = calloop::channel::channel();
    let _ = std::thread::Builder::new()
        .name("tuna-strip-dbus".into())
        .spawn(move || {
            match serve(
                zbus::connection::Builder::session(),
                to_loop,
                CallerLookup::Real,
            ) {
                Ok(Some(_conn)) => {
                    eprintln!("tuna-compositor: serving {NAME}");
                    loop {
                        std::thread::park();
                    }
                }
                Ok(None) => eprintln!("tuna-compositor: {NAME} is taken; strip D-Bus off"),
                Err(e) => eprintln!("tuna-compositor: strip D-Bus: no session bus: {e}"),
            }
        });
    from_dbus
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tuna_shell_control::StripColumn;

    const INTERFACE: &str = "org.tuna.Shell.Strip1";
    const METHODS: [&str; 7] = [
        "FocusColumnLeft",
        "FocusColumnRight",
        "MoveColumnLeft",
        "MoveColumnRight",
        "SetColumnWidth",
        "GetLayout",
        "RunAction",
    ];

    struct Bus(Child, String);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn private_bus() -> Bus {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("private test bus starts");
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Bus(child, address.trim().to_owned())
    }

    /// The service on a private bus, with a thread as the event loop: it
    /// admits calls as the runtime does, records the actions that ran and
    /// answers `changed` to them. What the window manager really answers is
    /// `strip_protocol_actions_focus_move_and_resize_columns`'s to test.
    struct Fixture {
        bus: Bus,
        _server: Connection,
        scripting: Arc<AtomicBool>,
        locked: Arc<AtomicBool>,
        layout: Arc<Mutex<Option<StripLayout>>>,
        ran: Arc<Mutex<Vec<StripAction>>>,
        changed: Arc<AtomicBool>,
        /// The `(schema, key)` of each `RunAction` that ran, and how the
        /// event loop answers it.
        named: Arc<Mutex<Vec<(String, String)>>>,
        run_answer: Arc<Mutex<Result<(), Refusal>>>,
    }

    fn fixture(lookup: CallerLookup) -> Fixture {
        let bus = private_bus();
        let (to_loop, from_dbus) = calloop::channel::channel();
        let server = serve(
            zbus::connection::Builder::address(bus.1.as_str()),
            to_loop,
            lookup,
        )
        .unwrap()
        .expect("the private bus has no other owner");
        let fixture = Fixture {
            bus,
            _server: server,
            scripting: Arc::new(AtomicBool::new(true)),
            locked: Arc::default(),
            layout: Arc::default(),
            ran: Arc::default(),
            changed: Arc::default(),
            named: Arc::default(),
            run_answer: Arc::new(Mutex::new(Ok(()))),
        };
        let (scripting, locked) = (fixture.scripting.clone(), fixture.locked.clone());
        let (layout, ran) = (fixture.layout.clone(), fixture.ran.clone());
        let changed = fixture.changed.clone();
        let (named, run_answer) = (fixture.named.clone(), fixture.run_answer.clone());
        std::thread::spawn(move || {
            while let Ok(method) = from_dbus.recv() {
                let admitted = admit(
                    scripting.load(Ordering::SeqCst),
                    locked.load(Ordering::SeqCst),
                );
                match method {
                    Method::Action { action, reply } => reply.send(admitted.map(|()| {
                        ran.lock().unwrap().push(action);
                        changed.load(Ordering::SeqCst)
                    })),
                    Method::GetLayout { reply } => {
                        reply.send(admitted.map(|()| layout.lock().unwrap().clone()));
                    }
                    Method::RunAction { schema, key, reply } => {
                        reply.send(admitted.and_then(|()| {
                            named.lock().unwrap().push((schema, key));
                            *run_answer.lock().unwrap()
                        }));
                    }
                }
            }
        });
        fixture
    }

    impl Fixture {
        fn client(&self) -> Connection {
            zbus::block_on(
                zbus::connection::Builder::address(self.bus.1.as_str())
                    .method_timeout(Duration::from_secs(10))
                    .build(),
            )
            .unwrap()
        }
    }

    fn call(client: &Connection, method: &str) -> zbus::Result<zbus::Message> {
        zbus::block_on(async {
            let (name, path, interface) = (Some(NAME), PATH, Some(INTERFACE));
            if method == "SetColumnWidth" {
                client
                    .call_method(name, path, interface, method, &(640u32,))
                    .await
            } else if method == "RunAction" {
                let args = (STRIP_BINDINGS_SCHEMA, "focus-column-left");
                client
                    .call_method(name, path, interface, method, &args)
                    .await
            } else {
                client.call_method(name, path, interface, method, &()).await
            }
        })
    }

    fn assert_refused(client: &Connection, error: &str) {
        for method in METHODS {
            match call(client, method) {
                Err(zbus::Error::MethodError(name, _, _)) => assert_eq!(
                    name.as_str(),
                    format!("org.tuna.Shell.Strip.Error.{error}"),
                    "{method}"
                ),
                other => panic!("{method}: expected {error}, got {other:?}"),
            }
        }
    }

    fn two_columns() -> StripLayout {
        StripLayout {
            workspace: 2,
            columns: vec![
                StripColumn {
                    windows: vec![7, 9],
                    width: 640,
                },
                StripColumn {
                    windows: vec![11],
                    width: 480,
                },
            ],
            focused_column: Some(1),
        }
    }

    #[test]
    fn calls_need_the_switch_on_and_an_unlocked_session() {
        assert_eq!(admit(true, false), Ok(()));
        assert_eq!(admit(true, true), Err(Refusal::Locked));
        assert_eq!(admit(false, false), Err(Refusal::Disabled));
        assert_eq!(admit(false, true), Err(Refusal::Disabled));
    }

    #[test]
    fn only_native_processes_of_the_user_are_allowed() {
        let own = rustix::process::geteuid().as_raw();
        let allowed = |uid, confinement| Caller { uid, confinement }.allowed();
        assert!(allowed(Some(own), Confinement::Native));
        assert!(!allowed(Some(own), Confinement::Sandboxed));
        assert!(!allowed(Some(own), Confinement::Unknown));
        assert!(!allowed(Some(own.wrapping_add(1)), Confinement::Native));
        assert!(!allowed(None, Confinement::Native));
        assert!(!Caller::UNKNOWN.allowed());
    }

    #[test]
    fn layout_json_has_ids_and_widths_only() {
        let json = |layout: Option<&StripLayout>| -> serde_json::Value {
            serde_json::from_str(&layout_json(layout)).unwrap()
        };
        let mut layout = two_columns();
        assert_eq!(
            json(Some(&layout)),
            serde_json::json!({
                "workspace": 2,
                "columns": [
                    { "windows": [7, 9], "width": 640 },
                    { "windows": [11], "width": 480 },
                ],
                "focused_column": 1,
            })
        );
        layout.columns.clear();
        layout.focused_column = None;
        assert_eq!(
            json(Some(&layout)),
            serde_json::json!({ "workspace": 2, "columns": [], "focused_column": null })
        );
        assert_eq!(layout_json(None), "null");
    }

    /// Real caller lookup: this test process is a native one of the user.
    #[test]
    fn a_native_caller_runs_every_method_on_a_private_bus() {
        let f = fixture(CallerLookup::Real);
        let client = f.client();
        for (method, action) in [
            ("FocusColumnLeft", StripAction::FocusColumnLeft),
            ("FocusColumnRight", StripAction::FocusColumnRight),
            ("MoveColumnLeft", StripAction::MoveColumnLeft),
            ("MoveColumnRight", StripAction::MoveColumnRight),
            ("SetColumnWidth", StripAction::SetColumnWidth { width: 640 }),
        ] {
            // Either answer of the event loop reaches the caller.
            for changed in [true, false] {
                f.changed.store(changed, Ordering::SeqCst);
                let reply: bool = call(&client, method).unwrap().body().deserialize().unwrap();
                assert_eq!(reply, changed, "{method}");
                assert_eq!(std::mem::take(&mut *f.ran.lock().unwrap()), [action]);
            }
        }
        let layout = || -> String {
            let reply = call(&client, "GetLayout").unwrap();
            reply.body().deserialize().unwrap()
        };
        assert_eq!(layout(), "null");
        *f.layout.lock().unwrap() = Some(two_columns());
        assert_eq!(layout(), layout_json(Some(&two_columns())));
    }

    #[test]
    fn a_named_action_reaches_the_event_loop_and_its_refusals_reach_the_caller() {
        let f = fixture(CallerLookup::Real);
        let client = f.client();
        call(&client, "RunAction").unwrap();
        assert_eq!(
            std::mem::take(&mut *f.named.lock().unwrap()),
            [(
                STRIP_BINDINGS_SCHEMA.to_owned(),
                "focus-column-left".to_owned()
            )]
        );
        for (schema, key) in [
            (MOSAIC_ACTIONS_SCHEMA, "swap-left"),
            (WM_ACTIONS_SCHEMA, "toggle-scrolling"),
            (SHELL_KEYBINDINGS_SCHEMA, "toggle-tiled-top-left"),
            (CLIPBOARD_SCHEMA, "toggle-clipboard-history"),
        ] {
            zbus::block_on(client.call_method(
                Some(NAME),
                PATH,
                Some(INTERFACE),
                "RunAction",
                &(schema, key),
            ))
            .unwrap();
            assert_eq!(
                std::mem::take(&mut *f.named.lock().unwrap()),
                [(schema.to_owned(), key.to_owned())]
            );
        }
        for (refusal, error) in [
            (Refusal::UnknownAction, "UnknownAction"),
            (Refusal::WrongLayout, "WrongLayout"),
            (Refusal::Unavailable, "Unavailable"),
        ] {
            *f.run_answer.lock().unwrap() = Err(refusal);
            match call(&client, "RunAction") {
                Err(zbus::Error::MethodError(name, _, _)) => {
                    assert_eq!(name.as_str(), format!("org.tuna.Shell.Strip.Error.{error}"))
                }
                other => panic!("expected {error}, got {other:?}"),
            }
        }
    }

    const MANIFEST: &str = include_str!("../../../share/switchblade/providers.d/tuna-desktop.toml");
    const SCHEMAS: &str =
        include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");

    /// The `as` keys of the schema `id`, which are its bindings.
    fn binding_keys(id: &str) -> Vec<String> {
        let mut in_schema = false;
        let mut keys = Vec::new();
        for line in SCHEMAS.lines().map(str::trim) {
            if line.starts_with("<schema ") {
                in_schema = line.contains(&format!("id=\"{id}\""));
            } else if in_schema && line.starts_with("<key name=\"") && line.contains("type=\"as\"")
            {
                keys.push(
                    line["<key name=\"".len()..]
                        .split('"')
                        .next()
                        .unwrap()
                        .to_owned(),
                );
            }
        }
        keys
    }

    /// Whether `RunAction` knows the action: the lookups `run_named_action`
    /// makes, and `power-off-monitors`, which it runs itself.
    fn accepted(schema: &str, key: &str) -> bool {
        use crate::windows::{is_strip_key, LAYOUT_ACTIONS, MOSAIC_ACTIONS, SHELL_WINDOW_BINDINGS};
        shell_action(schema, key).is_some()
            || match schema {
                STRIP_BINDINGS_SCHEMA => is_strip_key(key),
                MOSAIC_ACTIONS_SCHEMA => MOSAIC_ACTIONS.iter().any(|(name, ..)| *name == key),
                WM_ACTIONS_SCHEMA => LAYOUT_ACTIONS.contains(&key),
                SHELL_KEYBINDINGS_SCHEMA => {
                    key == "power-off-monitors" || SHELL_WINDOW_BINDINGS.contains(&key)
                }
                _ => false,
            }
    }

    #[test]
    fn the_switchblade_pack_has_a_command_for_every_action_and_no_other() {
        use crate::windows::{LAYOUT_ACTIONS, MOSAIC_ACTIONS};
        let quoted = |line: &str| -> Vec<String> {
            line.split('"')
                .skip(1)
                .step_by(2)
                .map(str::to_owned)
                .collect()
        };
        let mut commands: Vec<(String, String)> = Vec::new();
        let mut names = Vec::new();
        for line in MANIFEST.lines() {
            if let Some(name) = line.strip_prefix("name = ") {
                names.push(quoted(name).remove(0));
            } else if let Some(argv) = line.strip_prefix("argv = ") {
                let argv = quoted(argv);
                assert_eq!(
                    argv[..argv.len() - 2],
                    [
                        "busctl",
                        "--user",
                        "call",
                        NAME,
                        PATH,
                        "org.tuna.Shell.Strip1",
                        "RunAction",
                        "ss"
                    ],
                    "{argv:?}"
                );
                commands.push((argv[argv.len() - 2].clone(), argv[argv.len() - 1].clone()));
            }
        }
        assert_eq!(names.len(), commands.len());
        for ((schema, key), name) in commands.iter().zip(&names) {
            assert!(accepted(schema, key), "{schema} {key} is no action");
            let group = match schema.as_str() {
                SHELL_KEYBINDINGS_SCHEMA => "shell",
                CLIPBOARD_SCHEMA => "clipboard",
                STRIP_BINDINGS_SCHEMA => "scrolling",
                MOSAIC_ACTIONS_SCHEMA => "mosaic",
                WM_ACTIONS_SCHEMA => "layout",
                other => panic!("{other} is no schema of RunAction"),
            };
            assert_eq!(name, &format!("{group}-{key}"));
        }

        let mut wanted = Vec::new();
        for schema in [
            SHELL_KEYBINDINGS_SCHEMA,
            CLIPBOARD_SCHEMA,
            STRIP_BINDINGS_SCHEMA,
        ] {
            let keys = binding_keys(schema);
            assert!(!keys.is_empty(), "{schema} has no keys");
            wanted.extend(keys.into_iter().map(|key| (schema.to_owned(), key)));
        }
        wanted.extend(
            MOSAIC_ACTIONS
                .iter()
                .map(|(key, ..)| (MOSAIC_ACTIONS_SCHEMA.to_owned(), (*key).to_owned())),
        );
        wanted.extend(
            LAYOUT_ACTIONS
                .iter()
                .map(|key| (WM_ACTIONS_SCHEMA.to_owned(), (*key).to_owned())),
        );
        commands.sort();
        wanted.sort();
        assert_eq!(commands, wanted);
    }

    #[test]
    fn the_shell_keys_are_the_shells_to_run() {
        use tuna_shell_control::features::shell_action::ShellAction as A;
        for (schema, key, action) in [
            (
                SHELL_KEYBINDINGS_SCHEMA,
                "show-keyboard-shortcuts",
                A::ShowKeyboardShortcuts,
            ),
            (
                SHELL_KEYBINDINGS_SCHEMA,
                "speak-selection",
                A::SpeakSelection,
            ),
            (SHELL_KEYBINDINGS_SCHEMA, "read-window", A::ReadWindow),
            (SHELL_KEYBINDINGS_SCHEMA, "dictate", A::Dictate),
            (SHELL_KEYBINDINGS_SCHEMA, "open-agent", A::OpenAgent),
            (
                CLIPBOARD_SCHEMA,
                "toggle-clipboard-history",
                A::ToggleClipboardHistory,
            ),
        ] {
            assert_eq!(shell_action(schema, key), Some(action), "{key}");
        }
        for (schema, key) in [
            (SHELL_KEYBINDINGS_SCHEMA, "power-off-monitors"),
            (SHELL_KEYBINDINGS_SCHEMA, "toggle-mosaic-float"),
            (SHELL_KEYBINDINGS_SCHEMA, "toggle-clipboard-history"),
            (CLIPBOARD_SCHEMA, "dictate"),
            (STRIP_BINDINGS_SCHEMA, "dictate"),
        ] {
            assert_eq!(shell_action(schema, key), None, "{schema} {key}");
        }
    }

    #[test]
    fn disabled_and_locked_refuse_every_method_but_not_version() {
        let f = fixture(CallerLookup::Real);
        f.scripting.store(false, Ordering::SeqCst);
        let client = f.client();
        assert_refused(&client, "Disabled");
        f.scripting.store(true, Ordering::SeqCst);
        f.locked.store(true, Ordering::SeqCst);
        assert_refused(&client, "Locked");
        assert_eq!(*f.ran.lock().unwrap(), []);
        let version: zbus::OwnedVariant = zbus::block_on(client.call_method(
            Some(NAME),
            PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(INTERFACE, "Version"),
        ))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
        assert_eq!(u32::try_from(&version).unwrap(), 1);
    }

    #[test]
    fn sandboxed_foreign_and_unidentified_callers_are_not_allowed() {
        let own = rustix::process::geteuid().as_raw();
        let caller = Arc::new(Mutex::new(Caller::UNKNOWN));
        let looked_up = caller.clone();
        let f = fixture(CallerLookup::Mock(Arc::new(move |_| {
            *looked_up.lock().unwrap()
        })));
        for (uid, confinement) in [
            (Some(own), Confinement::Sandboxed),
            (Some(own), Confinement::Unknown),
            (Some(own.wrapping_add(1)), Confinement::Native),
            (None, Confinement::Unknown),
        ] {
            *caller.lock().unwrap() = Caller { uid, confinement };
            // A client each, below the rate limit.
            assert_refused(&f.client(), "NotAllowed");
        }
        assert_eq!(*f.ran.lock().unwrap(), []);
    }

    #[test]
    fn calls_over_the_rate_limit_are_too_busy() {
        let f = fixture(CallerLookup::Real);
        let client = f.client();
        let busy = (0..100).any(|_| {
            matches!(
                call(&client, "GetLayout"),
                Err(zbus::Error::MethodError(name, _, _))
                    if name.as_str() == "org.tuna.Shell.Strip.Error.TooBusy"
            )
        });
        assert!(busy, "over 20 calls within a second must be refused");
    }
}
