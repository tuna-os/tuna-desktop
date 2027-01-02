//! Compositor-side control channel (001 R4/R6, ADR 0002).
//!
//! Private local IPC between the compositor (authoritative) and the shell
//! host. Wire types and framing live in the `tuna-shell-control` crate
//! (version handshake, length-prefixed frames, 1 MiB cap); this module owns
//! the compositor side: accept, handshake, snapshots, change deltas, and
//! command dispatch over a [`StateModel`].
//!
//! Nonblocking contract (spec R6): every socket here is nonblocking. No
//! method in this module blocks: when a read or write cannot proceed without
//! blocking it returns [`ControlError::WouldBlock`] immediately and the
//! caller is expected to wait for readiness (e.g. via poll) and retry, or —
//! for a peer that stays unready, per ADR 0002 backpressure — drop the
//! connection. A slow shell is disconnected; compositor input/frame paths
//! never wait on it. Note a `WouldBlock` from [`ControlConn::write_frame`]
//! may leave a partial frame behind, so the connection must be dropped
//! rather than retried once backpressure has been observed.
//!
//! Session rules (ADR 0002): full [`Message::Snapshot`] on every (re)connect
//! and after any revision gap (resnapshot rule — the shell discards state
//! and renders from the fresh snapshot); ordered [`Message::Changes`] deltas
//! otherwise; typed [`Message::Error`] for malformed, oversized,
//! stale-version, and unknown-kind frames, with the offending frame dropped.
//!
//! Activation policy: [`Session`] validates `ActivateWindow` commands through
//! a caller-supplied `Fn(&ActivationToken, Option<&str>) -> bool` (token,
//! target window `app_id`) so policy stays injectable. The default
//! ([`deny_all_tokens`]) denies everything (fail-closed); the live policy
//! (30 s expiry, one-use, seat binding, `app_id` match) is the
//! [`TokenStore`](crate::state::TokenStore) per ADR 0002, not protocol
//! behavior.
//!
//! Reference patterns (framing/versioning discipline, snapshot-on-connect)
//! follow the niri survey in `.spektacular/work/wave2/stream1-notes.md`;
//! all code below is original.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use tuna_shell_control::features::floating_windows::FloatingWindows;
use tuna_shell_control::features::overview_preview_glide::{OverviewPreviewGlide, PreviewGlide};
use tuna_shell_control::features::overview_preview_opacities::OverviewPreviewOpacities;

use tuna_shell_control::{
    decode_frame, encode_frame, features, framing, ActivationToken, CommandKind, CommandStatus,
    DecodeError, ErrorKind, Feature, FeatureBody, Message, OutputInfo, PeerFeatures,
    ProtocolVersion, ResizePopup, StateOp, SwitcherAction, WorkspaceInfo, CURRENT_VERSION,
    FEATURES_MINOR,
};
use zeroize::Zeroize;

use crate::lockdown::{LockdownPolicy, RestrictedAction};
use crate::osk::InputPanel;
use crate::state::{StateChange, StateModel, TokenPolicy, TokenStore, WindowEntry};

/// How soon the hub wants another [`ControlHub::poll`] while a handshake
/// is due or a broadcast is owed after backpressure (one display frame).
pub const RETRY: std::time::Duration = std::time::Duration::from_millis(16);

/// How often the hub reissues every window's activation token: half the
/// token lifetime, so the shell always holds one that has not expired.
pub const TOKEN_REISSUE: std::time::Duration =
    std::time::Duration::from_millis(TokenPolicy::MAX_AGE_MS / 2);

/// Transport and protocol failures, shared with the shell-host endpoint.
///
/// Defined in [`tuna_shell_control`] so both endpoints name the same type;
/// re-exported here because `tuna_compositor::control::ControlError` is the
/// path the rest of this crate (and its tests) use.
pub use tuna_shell_control::ControlError;

/// Bound control socket. Wraps an already-bound [`UnixListener`] (tests pass
/// a bound socket or use a socketpair directly with [`ControlConn`]).
pub struct ControlServer {
    listener: UnixListener,
}

impl ControlServer {
    /// Take ownership of an already-bound listener and put it in
    /// nonblocking mode, so [`accept`](Self::accept) is a try-accept.
    pub fn new(listener: UnixListener) -> std::io::Result<Self> {
        listener.set_nonblocking(true)?;
        Ok(Self { listener })
    }

    /// Accept one pending connection. Returns [`ControlError::WouldBlock`]
    /// when no peer is waiting; never blocks.
    pub fn accept(&self) -> Result<ControlConn, ControlError> {
        match self.listener.accept() {
            Ok((stream, _)) => ControlConn::new(stream),
            Err(e) => Err(ControlError::from(e)),
        }
    }
}

/// One control connection: framed, nonblocking, schema-validated transport.
///
/// `read_frame` returns whole [`Message`]s (u32-LE length prefix plus the
/// schema crate's decode, including the 1 MiB cap and stale-major reject);
/// `write_frame` sends one. Both surface [`ControlError::WouldBlock`]
/// instead of blocking (spec R6).
pub struct ControlConn {
    stream: UnixStream,
    rbuf: Vec<u8>,
}

/// Bytes read from a control socket at a time.
const READ_CHUNK: usize = 8192;

impl ControlConn {
    /// Wrap a connected stream and put it in nonblocking mode.
    pub fn new(stream: UnixStream) -> Result<Self, ControlError> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            rbuf: Vec::with_capacity(READ_CHUNK),
        })
    }

    /// Read one complete frame. Buffers short reads internally and returns
    /// [`ControlError::WouldBlock`] until a whole frame has arrived; the
    /// length cap is enforced from the prefix before any body is awaited.
    pub fn read_frame(&mut self) -> Result<Message, ControlError> {
        loop {
            if let Some(total) = framing::complete_frame_len(&self.rbuf)
                .map_err(|e| ControlError::Decode(e.into()))?
            {
                // The frame may hold the lock screen's password: no copy of it stays behind.
                let message = decode_frame(&self.rbuf[..total]).map_err(ControlError::Decode);
                let len = self.rbuf.len();
                self.rbuf.copy_within(total.., 0);
                self.rbuf[len - total..].zeroize();
                self.rbuf.truncate(len - total);
                return message;
            }
            let mut chunk = [0u8; READ_CHUNK];
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    if self.rbuf.is_empty() {
                        return Err(ControlError::Unexpected("peer closed".into()));
                    }
                    return Err(ControlError::Decode(DecodeError::Truncated {
                        expected: self.rbuf.len(),
                        actual: self.rbuf.len(),
                    }));
                }
                Ok(n) => {
                    self.buffer(&chunk[..n]);
                    chunk[..n].zeroize();
                }
                Err(e) => return Err(ControlError::from(e)),
            }
        }
    }

    /// Append to the read buffer. Growing it in place would leave the old allocation's bytes, which
    /// may be part of a password, in freed memory.
    fn buffer(&mut self, bytes: &[u8]) {
        let len = self.rbuf.len() + bytes.len();
        if len > self.rbuf.capacity() {
            let mut grown = Vec::with_capacity(len.next_power_of_two());
            grown.extend_from_slice(&self.rbuf);
            self.rbuf.as_mut_slice().zeroize();
            self.rbuf = grown;
        }
        self.rbuf.extend_from_slice(bytes);
    }

    /// Observe half/full closure without consuming queued command bytes.
    fn peer_live(&self) -> bool {
        use std::os::fd::AsRawFd;
        let fd = self.stream.as_raw_fd();
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLIN | libc::POLLRDHUP,
            revents: 0,
        };
        if unsafe { libc::poll(&mut poll, 1, 0) } < 0
            || poll.revents & (libc::POLLHUP | libc::POLLRDHUP | libc::POLLERR | libc::POLLNVAL)
                != 0
        {
            return false;
        }
        let mut byte = 0u8;
        let count = unsafe {
            libc::recv(
                fd,
                (&mut byte as *mut u8).cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        count > 0
            || (count < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock)
    }

    /// Write one message as a single frame. Returns
    /// [`ControlError::WouldBlock`] on backpressure; per the module docs the
    /// connection must then be dropped (a partial frame may be on the wire).
    pub fn write_frame(&mut self, msg: &Message) -> Result<(), ControlError> {
        let frame = encode_frame(msg);
        let mut written = 0;
        while written < frame.len() {
            match self.stream.write(&frame[written..]) {
                Ok(0) => return Err(ControlError::Unexpected("peer closed on write".into())),
                Ok(n) => written += n,
                Err(e) => return Err(ControlError::from(e)),
            }
        }
        Ok(())
    }

    /// Whether the next [`read_frame`](Self::read_frame) can answer from
    /// the buffer alone: a whole frame (or an oversize prefix, which fails
    /// at once) already arrived. The socket is then not readable, so the
    /// loop must come back without waiting for it.
    pub fn has_buffered_frame(&self) -> bool {
        !matches!(framing::complete_frame_len(&self.rbuf), Ok(None))
    }
}

impl std::os::fd::AsFd for ControlConn {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.stream.as_fd()
    }
}

/// Fail-closed activation-token validator: denies every token.
///
/// This is the [`Session`] default so that forgetting to wire real policy
/// denies rather than allows (ADR 0002 policy: 30 s expiry, one-use, seat
/// binding, `app_id` match — compositor policy code, injected here). The
/// expected `app_id` is the target window's, looked up from the model by
/// [`apply_command`].
pub fn deny_all_tokens(_: &ActivationToken, _: Option<&str>) -> bool {
    false
}

/// Outcome of [`Session::handle_next`]: what one inbound frame produced.
/// Which windows reach one dock surface ([`Message::DockOverlap`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DockOverlap {
    /// Any normal window or dialog on the active workspace.
    pub any: bool,
    /// One of the focused window's app.
    pub focused_app: bool,
    /// A maximized or fullscreen one.
    pub maximized: bool,
    /// A fullscreen window is shown on the dock's output.
    pub fullscreen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handled {
    /// A shell command was answered with `CommandResult`.
    CommandResult {
        /// Echo of the shell's request id.
        id: u64,
        /// Whether the command was applied (false = denied).
        applied: bool,
    },
    /// A typed `Error` was sent for a bad frame or unexpected message kind.
    ErrorSent {
        /// Category that was sent.
        kind: ErrorKind,
    },
    /// A mid-session `Hello` was treated as a reconnect: `Hello` plus a
    /// fresh snapshot were sent.
    HelloResync {
        /// Revision of the snapshot that was sent.
        revision: u64,
    },
    /// The shell listed the named features it understands. Nothing was
    /// sent; feature state held for it can go now.
    Features,
}

/// Outcome of [`Session::emit_deltas`]: how the shell was caught up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Emitted {
    /// Incremental `Changes` were sent.
    Changes {
        /// Shell revision the deltas apply from.
        from: u64,
        /// Revision the shell holds after applying them.
        to: u64,
        /// Number of ops sent.
        ops: usize,
    },
    /// A [`RevisionGap`](crate::state::RevisionGap) forced a fresh snapshot
    /// (resnapshot rule).
    Snapshot {
        /// Revision of the snapshot that was sent.
        revision: u64,
    },
    /// Shell was already current; cursor advanced, nothing sent.
    Idle {
        /// Current revision.
        revision: u64,
    },
}

/// Token-check hook for `ActivateWindow` commands.
pub type TokenValidator<'a> = Box<dyn Fn(&ActivationToken, Option<&str>) -> bool + 'a>;
/// Per-window activation-token minter for snapshots and deltas.
pub type TokenMinter = std::rc::Rc<dyn Fn(Option<&str>) -> String>;

/// Acts on one feature command's payload; the flag is whether the session is
/// locked.
type FeatureHandler = std::rc::Rc<dyn Fn(&FeatureBody, bool) -> CommandStatus>;
/// The handlers by feature name, shared by the hub and its sessions.
type FeatureHandlers =
    std::rc::Rc<std::cell::RefCell<std::collections::BTreeMap<&'static str, FeatureHandler>>>;

/// Current supervised process generation, never supplied by the shell wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthOwner {
    pub pid: u32,
    pub generation: u64,
}
/// A routing lease only: no authentication or physical-retirement authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthLease {
    origin: crate::auth_owner::Origin,
    serial: u64,
    epoch: u64,
    method: crate::auth_owner::MethodKind,
    owner: AuthOwner,
}

/// Authenticated control session over a [`ControlConn`].
///
/// The session owns the connection, the token-check hook, the per-window
/// token minter, and the last revision the shell is known to hold. The
/// [`StateModel`] itself is passed per call (`&mut` where commands may
/// mutate, `&` otherwise) so callers can drive the model between session
/// calls. Build with [`handshake`](Self::handshake) (fail-closed tokens)
/// or [`handshake_with`](Self::handshake_with) (live policy); the
/// handshake sends our `Hello` plus a full snapshot, so every (re)connect
/// starts from complete state.
pub struct Session<'a> {
    connection_id: u64,
    auth_owner: Option<AuthOwner>,
    auth_lease: Option<AuthLease>,
    conn: ControlConn,
    validator: TokenValidator<'a>,
    minter: TokenMinter,
    last_revision: u64,
    /// Shared overview intent with the hub (002 R1): the shell-facing
    /// open state flipped by `ToggleOverview` commands and runtime
    /// triggers, broadcast back as [`Message::Overview`].
    overview: std::rc::Rc<std::cell::Cell<bool>>,
    /// Compositor-owned session-lock flag shared with the hub: the
    /// runtime (idle timeout) and `Lock` commands flip it, and every
    /// snapshot/delta path reads it. The flag lives here in the
    /// compositor, never in the restartable shell.
    locked: std::rc::Rc<std::cell::Cell<bool>>,
    /// Lock value the shell last received. A flip forces a fresh
    /// snapshot (resnapshot rule for lock transitions): locking strips
    /// window content, unlocking restores it.
    locked_sent: bool,
    peer_minor: u16,
    /// The named features the shell listed on this connection; none until
    /// its `Features` arrives. A resync `Hello` keeps them.
    peer_features: PeerFeatures,
    /// The hub's handlers for the feature commands of the shell.
    feature_handlers: FeatureHandlers,
    /// Window ids the shell asked to close this round (`CloseWindow`
    /// commands the mirror applied). Drained by [`ControlHub::poll`]
    /// so the runtime can send the polite client close.
    closed: Vec<u64>,
    /// Latest `SetIdleTimeout` from the shell, drained by the hub.
    idle_timeout: Option<u64>,
    /// Latest `SetParentalLock` from the shell, drained by the hub.
    parental_lock: Option<bool>,
    /// The latest accelerator grabs the shell sent, until drained.
    accelerators: Option<Vec<tuna_shell_control::AcceleratorGrab>>,
    /// Presses and releases (`true`) of the grabs, `(action, time, mode,
    /// released)`, that this shell has not been sent yet.
    accelerator_events: Vec<(u32, u32, u32, bool)>,
    /// Window-menu actions the shell asked for, until drained.
    window_actions: Vec<(u64, tuna_shell_control::WindowAction)>,
    /// Strip actions the shell asked for, until drained.
    strip_actions: Vec<tuna_shell_control::StripAction>,
    /// The hub's strip, which decides whether an action has a column to act
    /// on.
    strip: std::rc::Rc<Option<tuna_shell_control::StripLayout>>,
    shortcut_consent: Vec<(u64, bool)>,
    /// Display-change dialog answers (`true` keeps), drained by the hub.
    display_change: Vec<bool>,
    /// Switch-monitor popup choices, drained by the hub.
    switch_monitor: Vec<tuna_shell_control::MonitorSwitchConfig>,
    /// Pending `rotate-monitor` presses (#1536), drained by the hub.
    rotate_monitor: usize,
    /// A pending `power-off-monitors` press (#2031), drained by the hub.
    power_off_monitors: bool,
    /// Latest `SetOverviewSearch` from the shell, drained by the hub.
    overview_search: Option<bool>,
    /// Latest `SetOverviewAppGrid` from the shell, drained by the hub.
    overview_app_grid: Option<bool>,
    /// A lock-screen password awaiting verification, with its request
    /// id: the reply waits for the result (see `ControlHub::finish_unlock`).
    unlock_request: Option<(u64, tuna_shell_control::Secret)>,
    /// The request id whose `CommandResult` is still owed: a legacy
    /// `Unlock` or a password `BeginVerification` (never both at once).
    unlock_pending: Option<u64>,
    /// The fingerprint `BeginVerification` whose result is still owed.
    fingerprint_pending: Option<u64>,
    /// The web login `BeginVerification` whose result is still owed.
    web_login_pending: Option<u64>,
    /// Conversations the shell started this round, drained by the hub.
    auth_begin: Vec<(u64, tuna_shell_control::AuthService)>,
    /// Query answers the shell sent this round, drained by the hub.
    auth_answers: Vec<(
        tuna_shell_control::AuthService,
        u32,
        tuna_shell_control::Secret,
    )>,
    /// The shell asked to stop its conversations.
    auth_cancel: bool,
    /// Latest `SetInputSettings` from the shell, drained by the hub.
    input_settings: Option<tuna_shell_control::InputSettings>,
    wellbeing_effects: Option<(bool, bool)>,
    blur_windows: Option<crate::background_effect::WindowBlurPolicy>,
    blur_style: Option<(u32, u32)>,
    blur_effects: Option<tuna_shell_control::BlurEffects>,
    blur_part_styles: Vec<tuna_shell_control::BlurPartStyle>,
    /// The last `WorkspaceEdge` direction, drained by the hub (#1726).
    workspace_edge: Option<i32>,
    /// The sum of the `FocusStripColumn` steps, drained by the hub (#2010).
    strip_column_steps: i32,
    /// Blur my Shell's overview blur (sigma, brightness), `Some(None)`
    /// turning it off, when the shell changed it.
    overview_blur: Option<Option<(u32, u32)>>,
    /// Blur my Shell's lock-screen blur, the same way.
    lock_blur: Option<Option<(u32, u32)>>,
    dock_pressure: Option<u32>,
    activities_bounds: Option<(u32, u32)>,
    clipboard_settings: Option<(bool, u32, u32, u32)>,
    clipboard_clients: Option<(Vec<String>, Vec<String>)>,
    clipboard_consent: Vec<(u64, Option<bool>)>,
    clipboard_actions: Vec<tuna_shell_control::ClipboardHistoryAction>,
    icon_geometries: Option<Vec<tuna_shell_control::WindowIconGeometry>>,
    screen_reader: Option<bool>,
    screenshot_pointer: Option<(i32, i32)>,
    /// The hover-click chooser's latest pick, drained by the hub.
    dwell_click: Option<tuna_shell_control::DwellClick>,
    /// On-screen keyboard input the shell typed, drained by the hub (#349).
    osk_inputs: Vec<tuna_shell_control::OskInput>,
    /// Input-source switches the shell asked for (`true` backward).
    input_source_switches: Vec<bool>,
    /// Layouts the shell set by index.
    input_sources: Vec<u32>,
    /// The switcher's thumbnail frames, when the shell sent new ones.
    switcher_thumbnails: Option<Vec<tuna_shell_control::SwitcherThumbnail>>,
    /// The shell's switcher keys, until the runtime drains them.
    switcher_keys: Option<Vec<tuna_shell_control::SwitcherKey>>,
    /// Administrative lockdown (#357): the hub's policy at accept, pushed
    /// onto every session by [`ControlHub::set_lock_screen_disabled`].
    /// `Lock` commands consult it; a restrictive key denies them with
    /// the administrator's reason instead of engaging the lock.
    lockdown: LockdownPolicy,
    /// The hub's pads (id, device node) a `RequestPadOsd` may name.
    pad_targets: std::rc::Rc<Vec<(u32, String)>>,
    /// Admitted `RequestPadOsd`s (pad id, edition mode), drained by the hub.
    pad_osd_requests: Vec<(u32, bool)>,
    /// `PadOsdClosed`s, drained by the hub.
    pad_osd_closed: Vec<u32>,
    /// A `CloseMenuUnanimated` arrived, drained by the hub.
    close_menu_unanimated: bool,
    /// Close-dialog answers `(window, response)`, drained by the hub.
    close_dialog_responses: Vec<(u64, tuna_shell_control::CloseDialogResponse)>,
    /// An admitted `WakeUpScreen`, drained by the hub.
    wake_up_screen: bool,
    /// The session-bus unique name the supervised shell declared over this
    /// session (`DeclareBusName`), read by [`ControlHub::shell_bus_names`].
    bus_name: Option<String>,
    /// Admitted `BeginStartupSequence`s `(app_id, wm_class)`, drained by the hub.
    startup_sequences: Vec<(String, Option<String>)>,
    /// The hub's published remote access grants a `StopRemoteAccess` may
    /// name (#1162 F2).
    remote_access: std::rc::Rc<Vec<tuna_shell_control::RemoteAccessHandle>>,
    /// Grants the shell stopped, drained by the hub.
    remote_access_stops: Vec<(tuna_shell_control::RemoteAccessKind, u64)>,
}

impl std::fmt::Debug for Session<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("last_revision", &self.last_revision)
            .finish_non_exhaustive()
    }
}

impl<'a> Session<'a> {
    /// Whether a whole command frame waits in this session's buffer
    /// (see [`ControlConn::has_buffered_frame`]).
    pub fn has_buffered_frame(&self) -> bool {
        self.conn.has_buffered_frame()
    }

    /// Whether [`emit_deltas`](Self::emit_deltas) has something to send:
    /// the lock flag flipped or the model moved since the last emit.
    pub fn owes_deltas(&self, model: &StateModel) -> bool {
        self.locked.get() != self.locked_sent || model.revision() != self.last_revision
    }

    /// Server-side handshake: expect `Hello` first, reply `Hello` with
    /// [`CURRENT_VERSION`], then send a full snapshot. A stale major gets a
    /// typed `IncompatibleVersion` error and the connection is refused
    /// (caller drops this result's absence — there is no session to use).
    /// Uses [`deny_all_tokens`] (fail-closed).
    pub fn handshake(conn: ControlConn, model: &StateModel) -> Result<Self, ControlError> {
        Self::handshake_with(
            conn,
            model,
            deny_all_tokens,
            std::rc::Rc::new(|_| String::new()),
            std::rc::Rc::new(std::cell::Cell::new(false)),
            std::rc::Rc::new(std::cell::Cell::new(false)),
        )
    }

    /// [`handshake`](Self::handshake) with an injectable activation-token
    /// policy for `ActivateWindow` commands plus the per-window token
    /// minter used for snapshots and deltas. In live sessions both come
    /// from one [`TokenStore`](crate::state::TokenStore)
    /// ([`minter`](crate::state::TokenStore::minter) /
    /// [`validator`](crate::state::TokenStore::validator)); the default
    /// minter issues empty tokens that can never validate. The shared
    /// `overview` cell joins the hub's overview intent so shell
    /// `ToggleOverview` commands flip state the hub broadcasts; the
    /// shared `locked` cell joins the hub's session-lock flag so every
    /// (re)connect snapshot carries the current lock state (a shell
    /// restart while locked stays locked).
    pub fn handshake_with(
        conn: ControlConn,
        model: &StateModel,
        validator: impl Fn(&ActivationToken, Option<&str>) -> bool + 'a,
        minter: TokenMinter,
        overview: std::rc::Rc<std::cell::Cell<bool>>,
        locked: std::rc::Rc<std::cell::Cell<bool>>,
    ) -> Result<Self, ControlError> {
        let locked_sent = locked.get();
        let mut session = Self {
            connection_id: 0,
            auth_owner: None,
            auth_lease: None,
            conn,
            validator: Box::new(validator),
            minter,
            last_revision: 0,
            overview,
            locked,
            locked_sent,
            peer_minor: 0,
            peer_features: PeerFeatures::default(),
            feature_handlers: FeatureHandlers::default(),
            closed: Vec::new(),
            idle_timeout: None,
            parental_lock: None,
            accelerators: None,
            accelerator_events: Vec::new(),
            window_actions: Vec::new(),
            strip_actions: Vec::new(),
            strip: std::rc::Rc::default(),
            shortcut_consent: Vec::new(),
            display_change: Vec::new(),
            switch_monitor: Vec::new(),
            rotate_monitor: 0,
            power_off_monitors: false,
            overview_search: None,
            overview_app_grid: None,
            unlock_request: None,
            unlock_pending: None,
            fingerprint_pending: None,
            web_login_pending: None,
            auth_begin: Vec::new(),
            auth_answers: Vec::new(),
            auth_cancel: false,
            input_settings: None,
            wellbeing_effects: None,
            blur_windows: None,
            blur_style: None,
            blur_effects: None,
            blur_part_styles: Vec::new(),
            workspace_edge: None,
            strip_column_steps: 0,
            overview_blur: None,
            lock_blur: None,
            dock_pressure: None,
            activities_bounds: None,
            clipboard_settings: None,
            clipboard_clients: None,
            clipboard_consent: Vec::new(),
            clipboard_actions: Vec::new(),
            icon_geometries: None,
            screen_reader: None,
            screenshot_pointer: None,
            dwell_click: None,
            osk_inputs: Vec::new(),
            input_source_switches: Vec::new(),
            input_sources: Vec::new(),
            switcher_thumbnails: None,
            switcher_keys: None,
            lockdown: LockdownPolicy::default(),
            pad_targets: std::rc::Rc::default(),
            pad_osd_requests: Vec::new(),
            pad_osd_closed: Vec::new(),
            close_menu_unanimated: false,
            close_dialog_responses: Vec::new(),
            wake_up_screen: false,
            bus_name: None,
            startup_sequences: Vec::new(),
            remote_access: std::rc::Rc::default(),
            remote_access_stops: Vec::new(),
        };
        let msg = match session.conn.read_frame() {
            Ok(msg) => msg,
            Err(ControlError::Decode(e)) => {
                let (kind, text) = decode_error_to_wire(&e);
                let _ = session.conn.write_frame(&Message::Error {
                    kind,
                    message: text,
                });
                return Err(ControlError::Decode(e));
            }
            Err(e) => return Err(e),
        };
        let Message::Hello { version } = msg else {
            let _ = session.conn.write_frame(&Message::Error {
                kind: ErrorKind::UnknownCommand,
                message: "expected Hello as first message".to_owned(),
            });
            return Err(ControlError::Unexpected(
                "first message is not Hello".to_owned(),
            ));
        };
        if version.major != CURRENT_VERSION.major {
            let _ = session.conn.write_frame(&Message::Error {
                kind: ErrorKind::IncompatibleVersion,
                message: format!(
                    "incompatible peer major {}.{} (ours {}.{})",
                    version.major, version.minor, CURRENT_VERSION.major, CURRENT_VERSION.minor
                ),
            });
            return Err(ControlError::Decode(DecodeError::IncompatibleVersion {
                got: version,
                current: CURRENT_VERSION,
            }));
        }
        session.peer_minor = version.minor;
        // Same major line: accept any minor (lenient reader on our side).
        session.conn.write_frame(&Message::Hello {
            version: CURRENT_VERSION,
        })?;
        // Once per connection, and even when empty; not again on a resync.
        if session.peer_minor >= FEATURES_MINOR {
            session.conn.write_frame(&Message::Features {
                names: features::ours(),
            })?;
        }
        session.send_snapshot(model)?;
        Ok(session)
    }

    /// Last revision the shell is known to hold (sent snapshot or deltas).
    pub fn last_revision(&self) -> u64 {
        self.last_revision
    }

    /// Send a full snapshot of `model` (on-request path; the handshake and
    /// gap paths call this internally). Every window carries a freshly
    /// minted activation token from this session's minter. Carries the
    /// session-lock flag (stripping window content while locked) and
    /// records it as sent for the lock-transition resnapshot rule.
    pub fn send_snapshot(&mut self, model: &StateModel) -> Result<u64, ControlError> {
        let revision = model.revision();
        let locked = self.locked.get();
        self.conn
            .write_frame(&snapshot_message(model, &*self.minter, locked))?;
        self.last_revision = revision;
        self.locked_sent = locked;
        Ok(revision)
    }

    /// Send the current overview intent (002 R1). Best-effort like the
    /// rest of the nonblocking plane: a `WouldBlock` caller keeps the
    /// hub dirty flag set and retries next round.
    pub fn send_overview(&mut self, open: bool) -> Result<(), ControlError> {
        self.conn.write_frame(&Message::Overview { open })
    }

    /// Send the current output inventory (multi-monitor). Best-effort
    /// like overview: the hub rebroadcasts until every live session
    /// holds it, and newcomers get it right after the handshake.
    pub fn send_outputs(&mut self, outputs: &[OutputInfo]) -> Result<(), ControlError> {
        self.conn.write_frame(&Message::Outputs {
            outputs: outputs.to_vec(),
        })
    }

    /// Send the native DRM connector authority inventory. Peers older
    /// than 0.37 cannot decode it and receive nothing; an empty list
    /// explicitly revokes authority sent earlier.
    pub fn send_native_outputs(
        &mut self,
        outputs: &[tuna_output::NativeOutputInfo],
    ) -> Result<(), ControlError> {
        if self.peer_minor < 37 {
            return Ok(());
        }
        self.conn.write_frame(&Message::NativeOutputInventory {
            outputs: outputs.to_vec(),
        })
    }

    /// Whether the shell listed the named feature `F` on this connection.
    pub fn peer_supports<F: Feature>(&self) -> bool {
        self.peer_features.supports::<F>()
    }

    /// Send a named feature's payload. `Ok(false)`, with nothing sent, when
    /// the shell did not list `F` (or not yet: see
    /// [`ControlHub::set_feature_state`] for state it must not miss).
    pub fn send_feature<F: Feature>(&mut self, value: &F) -> Result<bool, ControlError> {
        if !self.peer_supports::<F>() {
            return Ok(false);
        }
        self.send_feature_body(F::NAME, &features::encode(value)?)
    }

    fn send_feature_body(&mut self, name: &str, body: &FeatureBody) -> Result<bool, ControlError> {
        if !self.peer_features.contains(name) {
            return Ok(false);
        }
        self.conn.write_frame(&Message::Feature {
            name: name.to_owned(),
            body: body.clone(),
        })?;
        Ok(true)
    }

    /// The latest `SetIdleTimeout` the shell sent, once (#63).
    pub fn take_idle_timeout(&mut self) -> Option<u64> {
        self.idle_timeout.take()
    }

    /// The latest `SetParentalLock` the shell sent, once (#1637).
    pub fn take_parental_lock(&mut self) -> Option<bool> {
        self.parental_lock.take()
    }

    /// The edge (`-1` or `1`) a shell-owned workspace key ran into since
    /// the last call (#1726).
    pub fn take_workspace_edge(&mut self) -> Option<i32> {
        self.workspace_edge.take()
    }

    /// The columns to move the strip's focus by since the last call:
    /// positive to the right (#2010).
    pub fn take_strip_column_steps(&mut self) -> i32 {
        std::mem::take(&mut self.strip_column_steps)
    }

    /// Whether the shell woke the locked screen since the last call.
    pub fn take_wake_up_screen(&mut self) -> bool {
        std::mem::take(&mut self.wake_up_screen)
    }

    /// Replace this session's lockdown policy (#357). The hub pushes
    /// its live policy here on accept and refresh; tests inject a
    /// restrictive policy to prove `Lock` denies under it.
    pub fn set_lockdown_policy(&mut self, policy: LockdownPolicy) {
        self.lockdown = policy;
    }

    /// This session's lockdown policy.
    pub fn lockdown_policy(&self) -> LockdownPolicy {
        self.lockdown
    }

    /// Whether this connection is still owed the result of `request`.
    fn owes_auth(&self, request: u64) -> bool {
        [
            self.unlock_pending,
            self.fingerprint_pending,
            self.web_login_pending,
        ]
        .contains(&Some(request))
    }

    /// Window-menu actions the shell sent since the last call.
    pub fn take_window_actions(&mut self) -> Vec<(u64, tuna_shell_control::WindowAction)> {
        std::mem::take(&mut self.window_actions)
    }

    /// Ask the shell to draw GNOME's window menu.
    /// Peers older than 0.42 cannot decode `ConfirmDisplayChange`, nor
    /// older than 0.45 the tablet OSD messages, nor older than 0.48
    /// `WorkspaceProgress`, nor older than 0.49 `OverviewSwipe`, nor older
    /// than 0.50 the close-dialog messages, nor older than 0.61
    /// `OskGesture`, nor older than 0.105 `BackgroundMenu`, and receive
    /// nothing.
    pub fn send_window_menu(&mut self, menu: &Message) -> Result<(), ControlError> {
        if matches!(menu, Message::ConfirmDisplayChange { .. }) && self.peer_minor < 42 {
            return Ok(());
        }
        if matches!(menu, Message::WorkspaceProgress { .. }) && self.peer_minor < 48 {
            return Ok(());
        }
        if matches!(menu, Message::OverviewSwipe { .. }) && self.peer_minor < 49 {
            return Ok(());
        }
        if matches!(
            menu,
            Message::ShowCloseDialog { .. } | Message::HideCloseDialog { .. }
        ) && self.peer_minor < 50
        {
            return Ok(());
        }
        if matches!(menu, Message::BackgroundMenu { .. }) && self.peer_minor < 105 {
            return Ok(());
        }
        let tablet = matches!(
            menu,
            Message::ShowOsd { .. }
                | Message::ShowPadOsd(_)
                | Message::PadOsdLabels { .. }
                | Message::PadOsdInput { .. }
                | Message::ClosePadOsd { .. }
        );
        if tablet && self.peer_minor < 45 {
            return Ok(());
        }
        if matches!(menu, Message::OskGesture { .. }) && self.peer_minor < 61 {
            return Ok(());
        }
        if matches!(menu, Message::ClipboardConsent { .. }) && self.peer_minor < 82 {
            return Ok(());
        }
        self.conn.write_frame(menu)
    }

    /// The latest accelerator grabs the shell sent (`SetAcceleratorGrabs`,
    /// or legacy `SetAccelerators` without flags), once.
    pub fn take_accelerators(&mut self) -> Option<Vec<tuna_shell_control::AcceleratorGrab>> {
        self.accelerators.take()
    }

    /// Report a grabbed accelerator's press.
    pub fn send_accelerator(
        &mut self,
        action: u32,
        time: u32,
        mode: u32,
    ) -> Result<(), ControlError> {
        self.conn
            .write_frame(&Message::AcceleratorActivated { action, time, mode })
    }

    /// Report a `GRAB_TRIGGER_RELEASE` grab's release. Peers older than
    /// 0.38 cannot decode it and receive nothing.
    pub fn send_accelerator_deactivated(
        &mut self,
        action: u32,
        time: u32,
        mode: u32,
    ) -> Result<(), ControlError> {
        if self.peer_minor < 38 {
            return Ok(());
        }
        self.conn
            .write_frame(&Message::AcceleratorDeactivated { action, time, mode })
    }

    /// Send the presses and releases that wait. Also called before new grabs
    /// are acknowledged: the shell forgets the old ones with that answer, and
    /// would drop a key pressed under them that arrives after it.
    fn send_accelerator_events(&mut self) -> Result<(), ControlError> {
        for (action, time, mode, released) in std::mem::take(&mut self.accelerator_events) {
            if released {
                self.send_accelerator_deactivated(action, time, mode)?;
            } else {
                self.send_accelerator(action, time, mode)?;
            }
        }
        Ok(())
    }

    /// Send what GNOME's on-screen keyboard follows (#349). Peers older
    /// than 0.43 cannot decode it and receive nothing; an input-panel OFF
    /// request follows the update as `HideInputPanel`, only to peers of
    /// 0.62 and newer.
    pub fn send_on_screen_keyboard(&mut self, osk: OskBroadcast) -> Result<(), ControlError> {
        if self.peer_minor < 43 {
            return Ok(());
        }
        self.conn.write_frame(&Message::OnScreenKeyboard {
            focus: osk.focus,
            show: osk.panel == Some(InputPanel::On),
            touch_auto: osk.touch_auto,
        })?;
        if osk.panel == Some(InputPanel::Off) && self.peer_minor >= 62 {
            self.conn.write_frame(&Message::HideInputPanel)?;
        }
        Ok(())
    }

    /// Send the on-screen keyboard's Shift decision from the focused
    /// field's surrounding text (#1201). Peers older than 0.68 cannot
    /// decode it and receive nothing.
    pub fn send_osk_auto_shift(&mut self, shift: Option<bool>) -> Result<(), ControlError> {
        if self.peer_minor < 68 {
            return Ok(());
        }
        self.conn.write_frame(&Message::OskAutoShift { shift })
    }

    /// Send mutter's seat touch-mode (#502), which picks the unlock
    /// dialog's hint. Peers older than 0.46 cannot decode it and
    /// receive nothing.
    pub fn send_seat_touch_mode(&mut self, touch_mode: bool) -> Result<(), ControlError> {
        if self.peer_minor < 46 {
            return Ok(());
        }
        self.conn
            .write_frame(&Message::SeatTouchMode { touch_mode })
    }

    /// Tell the shell a push past the hidden dock's edge on `output`
    /// reveals it. Peers older than 0.73 cannot decode it and receive
    /// nothing.
    pub fn send_dock_pressure(&mut self, output: &str) -> Result<(), ControlError> {
        if self.peer_minor < 73 {
            return Ok(());
        }
        self.conn.write_frame(&Message::DockPressure {
            output: output.to_owned(),
        })
    }

    /// Send the clipboard and its history (#1556). Peers older than 0.80
    /// cannot decode the `ClipItem::thumbnail` field and receive nothing.
    pub fn send_clipboard_history(
        &mut self,
        current: &Option<tuna_shell_control::ClipItem>,
        items: &[tuna_shell_control::ClipItem],
    ) -> Result<(), ControlError> {
        if self.peer_minor < 80 {
            return Ok(());
        }
        self.conn.write_frame(&Message::ClipboardHistory {
            current: current.clone(),
            items: items.to_vec(),
        })
    }

    /// Send a clipboard entry's text the shell asked to show (reveal or
    /// Edit sub-view). Peers older than 0.75 cannot decode it and receive
    /// nothing.
    pub fn send_clipboard_revealed(&mut self, id: u64, text: &str) -> Result<(), ControlError> {
        if self.peer_minor < 75 {
            return Ok(());
        }
        self.conn.write_frame(&Message::ClipboardRevealed {
            id,
            text: tuna_shell_control::Secret(text.to_owned()),
        })
    }

    /// Send whether a window reaches the GTK shell's top bar. Peers older
    /// than 0.63 cannot decode it and receive nothing.
    pub fn send_window_near_panel(&mut self, near: bool) -> Result<(), ControlError> {
        if self.peer_minor < 63 {
            return Ok(());
        }
        self.conn.write_frame(&Message::WindowNearPanel { near })
    }

    /// Send where scroll mode's view is in the strip. Peers older than
    /// 0.94 cannot decode it and receive nothing.
    pub fn send_strip_view(
        &mut self,
        view: Option<tuna_shell_control::StripView>,
    ) -> Result<(), ControlError> {
        if self.peer_minor < 94 {
            return Ok(());
        }
        self.conn.write_frame(&Message::StripView { view })
    }

    /// Send which windows come from a Flatpak or Snap. Peers older than
    /// 0.102 cannot decode it and receive nothing.
    pub fn send_window_sandboxes(
        &mut self,
        windows: &std::collections::BTreeMap<u64, String>,
    ) -> Result<(), ControlError> {
        if self.peer_minor < 102 {
            return Ok(());
        }
        self.conn.write_frame(&Message::WindowSandboxes {
            windows: windows
                .iter()
                .take(tuna_shell_control::MAX_SANDBOXED_WINDOWS)
                .map(|(id, app_id)| (*id, app_id.clone()))
                .collect(),
        })
    }

    /// Send the strip's minimap. Peers older than 0.106 cannot decode it and
    /// receive nothing.
    pub fn send_strip_minimap(
        &mut self,
        map: Option<&tuna_shell_control::StripMinimap>,
    ) -> Result<(), ControlError> {
        if self.peer_minor < 106 {
            return Ok(());
        }
        self.conn
            .write_frame(&Message::StripMinimap { map: map.cloned() })
    }

    /// Send a window's attention flags (gnome-shell's "is ready"
    /// notification). Peers older than 0.64 cannot decode it and receive
    /// nothing.
    pub fn send_window_attention(
        &mut self,
        window: u64,
        (demands_attention, urgent): (bool, bool),
    ) -> Result<(), ControlError> {
        if self.peer_minor < 64 {
            return Ok(());
        }
        self.conn.write_frame(&Message::WindowAttention {
            window,
            demands_attention,
            urgent,
        })
    }

    /// Send whether an overview window drag is running. Peers older than
    /// 0.67 cannot decode it and receive nothing.
    pub fn send_overview_window_drag(&mut self, dragging: bool) -> Result<(), ControlError> {
        if self.peer_minor < 67 {
            return Ok(());
        }
        self.conn
            .write_frame(&Message::OverviewWindowDrag { dragging })
    }

    /// Send which windows reach the shell's dock on `output` (Dash to
    /// Dock's intellihide). Peers older than 0.70 cannot decode it and
    /// receive nothing.
    pub fn send_dock_overlap(
        &mut self,
        output: &str,
        overlap: DockOverlap,
    ) -> Result<(), ControlError> {
        if self.peer_minor < 70 {
            return Ok(());
        }
        self.conn.write_frame(&Message::DockOverlap {
            output: output.to_owned(),
            any: overlap.any,
            focused_app: overlap.focused_app,
            maximized: overlap.maximized,
            fullscreen: overlap.fullscreen,
        })
    }

    /// Send the scroll-mode strip's columns. Peers older than 0.99 cannot
    /// decode it and receive nothing.
    pub fn send_strip_layout(
        &mut self,
        layout: &Option<tuna_shell_control::StripLayout>,
    ) -> Result<(), ControlError> {
        if self.peer_minor < 99 {
            return Ok(());
        }
        self.conn.write_frame(&Message::StripLayout {
            layout: layout.clone(),
        })
    }

    /// Send whether the lock screen is shown (the curtain has landed on
    /// a locked session). Peers older than 0.51 cannot decode it and
    /// receive nothing.
    pub fn send_lock_screen_shown(&mut self, shown: bool) -> Result<(), ControlError> {
        if self.peer_minor < 51 {
            return Ok(());
        }
        self.conn.write_frame(&Message::LockScreenShown { shown })
    }

    /// Send every active remote access grant (#1162 F2). Peers older than
    /// 0.54 cannot decode it and receive nothing.
    pub fn send_remote_access(
        &mut self,
        handles: &[tuna_shell_control::RemoteAccessHandle],
    ) -> Result<(), ControlError> {
        if self.peer_minor < 54 {
            return Ok(());
        }
        self.conn.write_frame(&Message::RemoteAccess {
            handles: handles.to_vec(),
        })
    }

    /// Send what GNOME's switch-monitor popup reads (#1195). Peers older
    /// than 0.77 cannot decode it and receive nothing.
    pub fn send_monitor_switch(&mut self, state: MonitorSwitchState) -> Result<(), ControlError> {
        if self.peer_minor < 77 {
            return Ok(());
        }
        self.conn.write_frame(&Message::MonitorSwitch {
            can_switch: state.can_switch,
            has_builtin: state.has_builtin,
            current: state.current,
        })
    }

    /// Send the layout an XKB group toggle locked (#346). Peers older than
    /// 0.96 cannot decode it and receive nothing.
    pub fn send_input_source_changed(&mut self, index: u32) -> Result<(), ControlError> {
        if self.peer_minor < 96 {
            return Ok(());
        }
        self.conn
            .write_frame(&Message::InputSourceChanged { index })
    }

    /// Send what the resize popup shows (#1946). Peers older than 0.104
    /// cannot decode it and receive nothing.
    pub fn send_resize_popup(&mut self, popup: &Option<ResizePopup>) -> Result<(), ControlError> {
        if self.peer_minor < 104 {
            return Ok(());
        }
        self.conn.write_frame(&Message::ResizePopup {
            popup: popup.clone(),
        })
    }

    /// Send where the overview's window previews sit.
    pub fn send_overview_previews(
        &mut self,
        previews: &[tuna_shell_control::PreviewInfo],
        hovered: Option<u64>,
    ) -> Result<(), ControlError> {
        self.conn.write_frame(&Message::OverviewPreviews {
            previews: previews.to_vec(),
            hovered,
        })
    }

    /// Send the session environment (#59).
    pub fn send_environment(&mut self, vars: &[(String, String)]) -> Result<(), ControlError> {
        self.conn.write_frame(&Message::Environment {
            vars: vars.to_vec(),
        })
    }

    /// Send one Alt-Tab switcher drive event (002 workspaces).
    pub fn send_switcher(&mut self, action: SwitcherAction) -> Result<(), ControlError> {
        self.conn.write_frame(&Message::Switcher { action })
    }

    /// Catch the shell up from [`last_revision`](Self::last_revision):
    /// incremental `Changes` when the change log covers the gap, else a
    /// fresh snapshot (resnapshot rule). New token-bearing entries mint
    /// through this session's minter. A lock transition since the last
    /// send forces a fresh snapshot (locking strips window content,
    /// unlocking restores it); while locked with no transition, deltas
    /// are suppressed (never leak titles) and only the cursor advances.
    pub fn emit_deltas(&mut self, model: &StateModel) -> Result<Emitted, ControlError> {
        if self.locked.get() != self.locked_sent {
            let revision = self.send_snapshot(model)?;
            return Ok(Emitted::Snapshot { revision });
        }
        if self.locked.get() {
            let to = model.revision();
            self.last_revision = to;
            return Ok(Emitted::Idle { revision: to });
        }
        match model.changes_since(self.last_revision) {
            Ok(entries) => {
                if entries
                    .iter()
                    .any(|(_, change)| matches!(change, StateChange::WorkspacesChanged))
                {
                    let revision = self.send_snapshot(model)?;
                    return Ok(Emitted::Snapshot { revision });
                }
                let ops: Vec<StateOp> = entries
                    .iter()
                    .filter_map(|(_, c)| state_op(c, &*self.minter))
                    .collect();
                let to = model.revision();
                let from = self.last_revision;
                if ops.is_empty() {
                    self.last_revision = to;
                    return Ok(Emitted::Idle { revision: to });
                }
                let count = ops.len();
                self.conn.write_frame(&Message::Changes {
                    from_revision: from,
                    to_revision: to,
                    ops,
                })?;
                self.last_revision = to;
                Ok(Emitted::Changes {
                    from,
                    to,
                    ops: count,
                })
            }
            Err(_) => {
                let revision = self.send_snapshot(model)?;
                Ok(Emitted::Snapshot { revision })
            }
        }
    }

    /// Keep the shell's effects for the runtime, or deny them, and answer
    /// command `id`.
    fn set_blur_effects(
        &mut self,
        id: u64,
        effects: tuna_shell_control::BlurEffects,
    ) -> Result<Handled, ControlError> {
        let status = if effects.is_valid() {
            self.blur_effects = Some(effects);
            CommandStatus::Applied
        } else {
            CommandStatus::Denied {
                reason: "blur effects out of range".into(),
            }
        };
        let applied = matches!(status, CommandStatus::Applied);
        self.conn
            .write_frame(&Message::CommandResult { id, status })?;
        Ok(Handled::CommandResult { id, applied })
    }

    /// Keep one part's style for the runtime, or deny it, and answer
    /// command `id`.
    fn set_blur_part_style(
        &mut self,
        id: u64,
        style: tuna_shell_control::BlurPartStyle,
    ) -> Result<Handled, ControlError> {
        let status = if style.is_valid() {
            // A newer style for a part replaces the one waiting.
            self.blur_part_styles.retain(|s| s.part != style.part);
            self.blur_part_styles.push(style);
            CommandStatus::Applied
        } else {
            CommandStatus::Denied {
                reason: "blur part style out of range".into(),
            }
        };
        let applied = matches!(status, CommandStatus::Applied);
        self.conn
            .write_frame(&Message::CommandResult { id, status })?;
        Ok(Handled::CommandResult { id, applied })
    }

    /// Read one inbound frame and act on it:
    /// - `Command` → apply against `model` (activation commands go through
    ///   the token hook) and reply `CommandResult` with the same id. Command
    ///   kinds outside the schema enum cannot decode; they arrive here as
    ///   `MalformedFrame` errors, and message kinds the shell must never
    ///   send (`Snapshot`, `Changes`, `CommandResult`, `Error`) get a typed
    ///   `UnknownCommand` error.
    /// - `Hello` → reconnect on a live connection: resend our `Hello` plus
    ///   a fresh snapshot. The features stay as listed, and ours are not
    ///   sent again.
    /// - `Features` → keep the shell's names for this connection.
    /// - Decode failures → typed `Error` for the offending frame; oversize
    ///   and stale-version failures additionally close the session (an
    ///   `Err` is returned after the `Error` is sent).
    pub fn handle_next(&mut self, model: &mut StateModel) -> Result<Handled, ControlError> {
        let msg = match self.conn.read_frame() {
            Ok(msg) => msg,
            Err(ControlError::Decode(e)) => {
                let (kind, text) = decode_error_to_wire(&e);
                let drop_conn = matches!(
                    e,
                    DecodeError::Oversize { .. } | DecodeError::IncompatibleVersion { .. }
                );
                let _ = self.conn.write_frame(&Message::Error {
                    kind,
                    message: text,
                });
                if drop_conn {
                    return Err(ControlError::Decode(e));
                }
                return Ok(Handled::ErrorSent { kind });
            }
            Err(e) => return Err(e),
        };
        match msg {
            Message::Hello { version } => {
                if version.major != CURRENT_VERSION.major {
                    let _ = self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::IncompatibleVersion,
                        message: format!(
                            "incompatible peer major {}.{} (ours {}.{})",
                            version.major,
                            version.minor,
                            CURRENT_VERSION.major,
                            CURRENT_VERSION.minor
                        ),
                    });
                    return Err(ControlError::Decode(DecodeError::IncompatibleVersion {
                        got: version,
                        current: CURRENT_VERSION,
                    }));
                }
                self.conn.write_frame(&Message::Hello {
                    version: CURRENT_VERSION,
                })?;
                let revision = self.send_snapshot(model)?;
                Ok(Handled::HelloResync { revision })
            }
            Message::Features { names } if self.peer_minor >= FEATURES_MINOR => {
                self.peer_features = PeerFeatures::new(names);
                Ok(Handled::Features)
            }
            Message::Command {
                id,
                kind: CommandKind::Feature { name, body },
            } => {
                // Cloned out, so a handler may use the hub's registry.
                let handler = (self.peer_minor >= FEATURES_MINOR)
                    .then(|| self.feature_handlers.borrow().get(&*name).cloned())
                    .flatten();
                let Some(handler) = handler else {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: format!("unknown feature command {name}"),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                };
                let status = handler(&body, self.locked.get());
                let applied = matches!(status, CommandStatus::Applied);
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::MoveScreenshotPointer { x, y },
            } => {
                let valid = x >= 0 && y >= 0;
                if valid {
                    self.screenshot_pointer = Some((x, y));
                }
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: if valid {
                        CommandStatus::Applied
                    } else {
                        CommandStatus::Denied {
                            reason: "invalid screenshot pointer coordinates".into(),
                        }
                    },
                })?;
                Ok(Handled::CommandResult { id, applied: valid })
            }
            Message::Command {
                id,
                kind: CommandKind::SetDwellClickType { click },
            } => {
                self.dwell_click = Some(click);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::OskInput { input },
            } => {
                if self.peer_minor < 43 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "on-screen keyboard input requires negotiated minor 43".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                if matches!(input, tuna_shell_control::OskInput::Delete { .. })
                    && self.peer_minor < 68
                {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "on-screen keyboard delete requires negotiated minor 68".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                // The lock screen's keyboard edits only its own prompt:
                // nothing typed through the compositor while locked.
                let applied = !self.locked.get();
                let status = if applied {
                    self.osk_inputs.push(input);
                    CommandStatus::Applied
                } else {
                    CommandStatus::Denied {
                        reason: "session locked".into(),
                    }
                };
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::SetScreenReader { enabled },
            } => {
                self.screen_reader = Some(enabled);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind:
                    CommandKind::SetBlurStyle {
                        sigma,
                        brightness_milli,
                    },
            } => {
                self.blur_style = Some((sigma, brightness_milli));
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::WorkspaceEdge { direction },
            } => {
                let status = if direction == 0 {
                    CommandStatus::Denied {
                        reason: "workspace edge needs a direction".into(),
                    }
                } else {
                    self.workspace_edge = Some(direction.signum());
                    CommandStatus::Applied
                };
                let applied = matches!(status, CommandStatus::Applied);
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::FocusStripColumn { step },
            } => {
                if self.peer_minor < 97 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "focus-strip-column requires negotiated minor 97".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                let status = if self.locked.get() {
                    CommandStatus::Denied {
                        reason: "locked".into(),
                    }
                } else if step == 0 {
                    CommandStatus::Denied {
                        reason: "focus strip column needs a direction".into(),
                    }
                } else {
                    self.strip_column_steps = self.strip_column_steps.saturating_add(step.signum());
                    CommandStatus::Applied
                };
                let applied = status == CommandStatus::Applied;
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::StripAction { action },
            } => {
                // Appended in 0.99: an older peer cannot have sent it.
                if self.peer_minor < 99 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "strip actions require negotiated minor 99".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                // The window manager carries it out (drained by the hub).
                let focused = (*self.strip)
                    .as_ref()
                    .and_then(|strip| strip.focused_column);
                let status = if self.locked.get() {
                    CommandStatus::Denied {
                        reason: "locked".into(),
                    }
                } else if focused.is_none() {
                    CommandStatus::Denied {
                        reason: "no focused strip column".into(),
                    }
                } else {
                    self.strip_actions.push(action);
                    CommandStatus::Applied
                };
                let applied = status == CommandStatus::Applied;
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            // Appended in 0.91: an older peer cannot have sent them.
            Message::Command {
                kind:
                    CommandKind::SetRefractedBlurEffects { .. }
                    | CommandKind::SetRefractedBlurPartStyle { .. },
                ..
            } if self.peer_minor < 91 => {
                self.conn.write_frame(&Message::Error {
                    kind: ErrorKind::UnknownCommand,
                    message: "blur refraction requires negotiated minor 91".into(),
                })?;
                Ok(Handled::ErrorSent {
                    kind: ErrorKind::UnknownCommand,
                })
            }
            Message::Command {
                id,
                kind: CommandKind::SetBlurEffects { effects },
            } => self.set_blur_effects(id, effects.into()),
            Message::Command {
                id,
                kind: CommandKind::SetRefractedBlurEffects { effects },
            } => self.set_blur_effects(id, effects),
            Message::Command {
                id,
                kind: CommandKind::SetBlurPartStyle { style },
            } => self.set_blur_part_style(id, style.into()),
            Message::Command {
                id,
                kind: CommandKind::SetRefractedBlurPartStyle { style },
            } => self.set_blur_part_style(id, style),
            Message::Command {
                id,
                kind:
                    CommandKind::SetOverviewBlur {
                        enabled,
                        sigma,
                        brightness_milli,
                    },
            } => {
                self.overview_blur = Some(enabled.then_some((sigma, brightness_milli)));
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            // Applied while locked too: it only restyles the background.
            Message::Command {
                id,
                kind:
                    CommandKind::SetLockBlur {
                        enabled,
                        sigma,
                        brightness_milli,
                    },
            } => {
                self.lock_blur = Some(enabled.then_some((sigma, brightness_milli)));
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetDockPressure { threshold },
            } => {
                self.dock_pressure = Some(threshold);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetActivitiesBounds { start, width },
            } => {
                self.activities_bounds = Some((start, width));
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind:
                    CommandKind::SetClipboardHistory {
                        enabled,
                        max_items,
                        max_age_secs,
                        sensitive_max_age_secs,
                    },
            } => {
                self.clipboard_settings =
                    Some((enabled, max_items, max_age_secs, sensitive_max_age_secs));
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::ClipboardHistory { action },
            } => {
                self.clipboard_actions.push(action);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetClipboardHistoryClients { allowed, denied },
            } => {
                if self.peer_minor < 82 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "clipboard client grants require negotiated minor 82".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                self.clipboard_clients = Some((allowed, denied));
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::ClipboardConsent { request, allow },
            } => {
                if self.peer_minor < 82 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "clipboard consent requires negotiated minor 82".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                if !self.locked.get() {
                    self.clipboard_consent.push((request, allow));
                }
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetBlurWindows { apps, all, except },
            } => {
                self.blur_windows =
                    Some(crate::background_effect::WindowBlurPolicy { apps, all, except });
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetWellbeingEffects { grayscale, fade },
            } => {
                self.wellbeing_effects = Some((grayscale, fade));
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetInputSettings(settings),
            } => {
                // Session-level settings for the runtime (seat, libinput).
                self.input_settings = Some(*settings);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetWindowIconGeometries { geometries },
            } => {
                self.icon_geometries = Some(geometries);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetSwitcherThumbnails { thumbnails },
            } => {
                self.switcher_thumbnails = Some(thumbnails);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetSwitcherKeys { keys },
            } => {
                self.switcher_keys = Some(keys);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SwitchInputSource { backward },
            } => {
                self.input_source_switches.push(backward);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetInputSource { index },
            } => {
                self.input_sources.push(index);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::Unlock { password },
            } => {
                // Verified off the event loop by the runtime; the result
                // goes back as this id's CommandResult.
                if self.unlock_pending.is_some() {
                    self.conn.write_frame(&Message::CommandResult {
                        id,
                        status: CommandStatus::Denied {
                            reason: "authentication failed".into(),
                        },
                    })?;
                    return Ok(Handled::CommandResult { id, applied: false });
                }
                self.unlock_request = Some((id, password));
                self.unlock_pending = Some(id);
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::BeginVerification { service },
            } => {
                // Like `Unlock`, the runtime answers when the conversation
                // ends. One owed result per service; the password service
                // shares the legacy unlock slot, so the two exclude each other.
                let pending = match service {
                    // Smartcard and the passkey added on this computer share
                    // the password conversation's Slot. (SSSD's passkey is
                    // never begun: web login's conversation offers it.)
                    tuna_shell_control::AuthService::Password
                    | tuna_shell_control::AuthService::Passkey
                    | tuna_shell_control::AuthService::Smartcard => &mut self.unlock_pending,
                    tuna_shell_control::AuthService::Fingerprint => &mut self.fingerprint_pending,
                    tuna_shell_control::AuthService::WebLogin
                    | tuna_shell_control::AuthService::SssdSmartcard => &mut self.web_login_pending,
                };
                let since = match service {
                    tuna_shell_control::AuthService::WebLogin => 92,
                    _ => 44,
                };
                // Web login's conversation offers SSSD's smart card, as its
                // passkey: GDM has one for all, so it never begins its own. A
                // passkey is begun only where `local_passkey` offered it.
                let never = match service {
                    tuna_shell_control::AuthService::SssdSmartcard => true,
                    tuna_shell_control::AuthService::Passkey => {
                        !self
                            .peer_features
                            .supports::<features::local_passkey::LocalPasskey>()
                    }
                    _ => false,
                };
                if never || pending.is_some() || self.peer_minor < since {
                    self.conn.write_frame(&Message::CommandResult {
                        id,
                        status: CommandStatus::Denied {
                            reason: "authentication failed".into(),
                        },
                    })?;
                    return Ok(Handled::CommandResult { id, applied: false });
                }
                *pending = Some(id);
                self.auth_begin.push((id, service));
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind:
                    CommandKind::AnswerQuery {
                        service,
                        sequence,
                        answer,
                    },
            } => {
                // Queued for the runtime, which applies it only to the exact
                // outstanding query; a stale or unmatched answer is dropped.
                // Bounded: one answer per outstanding query is all it needs.
                let applied = self.auth_answers.len() < 4;
                if applied {
                    self.auth_answers.push((service, sequence, answer));
                }
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: if applied {
                        CommandStatus::Applied
                    } else {
                        CommandStatus::Denied {
                            reason: "authentication failed".into(),
                        }
                    },
                })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::CancelVerification,
            } => {
                self.auth_cancel = true;
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetOverviewAppGrid { active },
            } => {
                // UI state for the runtime's overview drawing.
                self.overview_app_grid = Some(active);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetOverviewSearch { active },
            } => {
                // UI state for the runtime's overview drawing.
                self.overview_search = Some(active);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::ShortcutConsent { request, allow },
            } => {
                if !self.locked.get() {
                    self.shortcut_consent.push((request, allow));
                }
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::CompleteDisplayChange { keep },
            } => {
                if !self.locked.get() {
                    self.display_change.push(keep);
                }
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SwitchMonitor { config },
            } => {
                if !self.locked.get() {
                    self.switch_monitor.push(config);
                }
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::RotateMonitor,
            } => {
                if self.peer_minor < 79 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "rotate-monitor requires negotiated minor 79".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                let status = if self.locked.get() {
                    CommandStatus::Denied {
                        reason: "locked".into(),
                    }
                } else {
                    self.rotate_monitor += 1;
                    CommandStatus::Applied
                };
                let applied = status == CommandStatus::Applied;
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::PowerOffMonitors,
            } => {
                if self.peer_minor < 93 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "power-off-monitors requires negotiated minor 93".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                let status = if self.locked.get() {
                    CommandStatus::Denied {
                        reason: "locked".into(),
                    }
                } else {
                    self.power_off_monitors = true;
                    CommandStatus::Applied
                };
                let applied = status == CommandStatus::Applied;
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind:
                    CommandKind::RequestPadOsd {
                        target,
                        edition_mode,
                    },
            } => {
                // padOsd.js `ShowAsync`: an unknown pad is "Invalid params";
                // never over the lock screen.
                let pad = self.pad_targets.iter().find(|(pad, node)| match &target {
                    tuna_shell_control::PadOsdTarget::Pad(id) => id == pad,
                    tuna_shell_control::PadOsdTarget::DeviceNode(wanted) => wanted == node,
                });
                let status = match pad {
                    Some((pad, _)) if !self.locked.get() => {
                        self.pad_osd_requests.push((*pad, edition_mode));
                        CommandStatus::Applied
                    }
                    Some(_) => CommandStatus::Denied {
                        reason: "locked".into(),
                    },
                    None => CommandStatus::Denied {
                        reason: "Invalid params".into(),
                    },
                };
                let applied = status == CommandStatus::Applied;
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::PadOsdClosed { pad },
            } => {
                self.pad_osd_closed.push(pad);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::CloseMenuUnanimated,
            } => {
                self.close_menu_unanimated = true;
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::RespondCloseDialog { window, response },
            } => {
                if self.peer_minor < 50 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "close dialog responses require negotiated minor 50".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                // The window manager carries it out (drained by the hub).
                // No dialog shows over the lock screen, so none answers.
                let status = if self.locked.get() {
                    CommandStatus::Denied {
                        reason: "session locked".into(),
                    }
                } else if model.windows().any(|w| w.id == window) {
                    self.close_dialog_responses.push((window, response));
                    CommandStatus::Applied
                } else {
                    CommandStatus::Denied {
                        reason: "unknown window".into(),
                    }
                };
                let applied = status == CommandStatus::Applied;
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::WakeUpScreen,
            } => {
                // screenShield.js `_wakeUpScreen`: only an active shield
                // wakes; it never unlocks.
                let status = if self.locked.get() {
                    self.wake_up_screen = true;
                    CommandStatus::Applied
                } else {
                    CommandStatus::Denied {
                        reason: "not locked".into(),
                    }
                };
                let applied = status == CommandStatus::Applied;
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::DeclareBusName { unique_name },
            } => {
                if self.peer_minor < 52 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "bus name declarations require negotiated minor 52".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                // Only a session the hub bound to the supervised shell
                // child (its pidfd-pinned peer) names the shell on D-Bus.
                let status = if self.auth_owner.is_none() {
                    CommandStatus::Denied {
                        reason: "only the supervised shell declares its bus name".into(),
                    }
                } else if !is_unique_bus_name(&unique_name) {
                    CommandStatus::Denied {
                        reason: "not a unique bus name".into(),
                    }
                } else {
                    self.bus_name = Some(unique_name);
                    CommandStatus::Applied
                };
                let applied = status == CommandStatus::Applied;
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::BeginStartupSequence { app_id, wm_class },
            } => {
                if self.peer_minor < 53 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "startup sequences require negotiated minor 53".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                // Bounded like titles; the compositor holds at most a
                // handful (see `startup::MAX_SEQUENCES`).
                let fits = |s: &str| !s.is_empty() && s.len() <= tuna_shell_control::MAX_TITLE_LEN;
                let status = if fits(&app_id) && wm_class.as_deref().is_none_or(fits) {
                    self.startup_sequences.push((app_id, wm_class));
                    CommandStatus::Applied
                } else {
                    CommandStatus::Denied {
                        reason: "invalid startup sequence".into(),
                    }
                };
                let applied = status == CommandStatus::Applied;
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::StopRemoteAccess { kind, id: grant },
            } => {
                if self.peer_minor < 54 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "remote access stops require negotiated minor 54".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                // The revocation scan carries it out (drained by the hub).
                // Stopping is always allowed, locked or not.
                let status = if self
                    .remote_access
                    .iter()
                    .any(|handle| handle.kind == kind && handle.id == grant)
                {
                    self.remote_access_stops.push((kind, grant));
                    CommandStatus::Applied
                } else {
                    CommandStatus::Denied {
                        reason: "unknown remote access grant".into(),
                    }
                };
                let applied = status == CommandStatus::Applied;
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::WindowAction { window, action },
            } => {
                // The window manager carries it out (drained by the hub);
                // unknown windows are denied here, like CloseWindow.
                let known = model.windows().any(|w| w.id == window)
                    || action == tuna_shell_control::WindowAction::ToggleShowDesktop;
                let status = if known {
                    self.window_actions.push((window, action));
                    CommandStatus::Applied
                } else {
                    CommandStatus::Denied {
                        reason: format!("unknown window {window}"),
                    }
                };
                let applied = matches!(status, CommandStatus::Applied);
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command {
                id,
                kind: CommandKind::SetAccelerators { accelerators },
            } => {
                // Session-level grabs, applied by the window manager's
                // key filter (drained by the hub).
                // Legacy grabs carry no GNOME flags.
                self.accelerators = Some(
                    accelerators
                        .into_iter()
                        .map(|accelerator| tuna_shell_control::AcceleratorGrab {
                            accelerator,
                            flags: 0,
                        })
                        .collect(),
                );
                self.send_accelerator_events()?;
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetAcceleratorGrabs { grabs },
            } => {
                if self.peer_minor < 38 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "accelerator grab flags require negotiated minor 38".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                // Decoding already bounded the list and its flags.
                self.accelerators = Some(grabs);
                self.send_accelerator_events()?;
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetIdleTimeout { ms },
            } => {
                // Session-level setting, not model state: the runtime
                // applies it to the idle lock (drained by the hub).
                self.idle_timeout = Some(ms);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::SetParentalLock { locked },
            } => {
                if self.peer_minor < 95 {
                    self.conn.write_frame(&Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        message: "the parental lock requires negotiated minor 95".into(),
                    })?;
                    return Ok(Handled::ErrorSent {
                        kind: ErrorKind::UnknownCommand,
                    });
                }
                // The runtime keeps it (drained by the hub): it refuses
                // unlocks and never changes the lock flag itself.
                self.parental_lock = Some(locked);
                self.conn.write_frame(&Message::CommandResult {
                    id,
                    status: CommandStatus::Applied,
                })?;
                Ok(Handled::CommandResult { id, applied: true })
            }
            Message::Command {
                id,
                kind: CommandKind::Lock,
            } => {
                // Administrative lockdown (#357): a disabled lock
                // screen denies the command instead of engaging the
                // lock. Denying never weakens verification and never
                // unlocks; it only refuses to lock.
                if !self.lockdown.lock_screen_allowed() {
                    let status = CommandStatus::Denied {
                        reason: RestrictedAction::LockScreen.denial().to_owned(),
                    };
                    self.conn
                        .write_frame(&Message::CommandResult { id, status })?;
                    return Ok(Handled::CommandResult { id, applied: false });
                }
                let (status, closed) = apply_command(
                    model,
                    &self.validator,
                    &self.overview,
                    &self.locked,
                    &CommandKind::Lock,
                );
                if let Some(window) = closed {
                    self.closed.push(window);
                }
                let applied = matches!(status, CommandStatus::Applied);
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Command { id, kind } => {
                let (status, closed) =
                    apply_command(model, &self.validator, &self.overview, &self.locked, &kind);
                if let Some(window) = closed {
                    self.closed.push(window);
                }
                let applied = matches!(status, CommandStatus::Applied);
                self.conn
                    .write_frame(&Message::CommandResult { id, status })?;
                Ok(Handled::CommandResult { id, applied })
            }
            Message::Snapshot { .. }
            | Message::Changes { .. }
            | Message::CommandResult { .. }
            | Message::Overview { .. }
            | Message::Switcher { .. }
            | Message::NativeOutputInventory { .. }
            | Message::Outputs { .. }
            | Message::Environment { .. }
            | Message::OverviewPreviews { .. }
            | Message::AcceleratorActivated { .. }
            | Message::AcceleratorDeactivated { .. }
            | Message::WindowMenu { .. }
            | Message::WorkspacePopup { .. }
            | Message::WorkspaceProgress { .. }
            | Message::PointerOutput { .. }
            | Message::ScreenReader { .. }
            | Message::KeyboardAidToggled { .. }
            | Message::DwellClickType { .. }
            | Message::OnScreenKeyboard { .. }
            | Message::HideInputPanel
            | Message::OskAutoShift { .. }
            | Message::WindowNearPanel { .. }
            | Message::WindowAttention { .. }
            | Message::OverviewWindowDrag { .. }
            | Message::DockOverlap { .. }
            | Message::DockPressure { .. }
            | Message::ClipboardHistory { .. }
            | Message::ClipboardRevealed { .. }
            | Message::ClipboardConsent { .. }
            | Message::StripLayout { .. }
            | Message::StripView { .. }
            | Message::WindowSandboxes { .. }
            | Message::StripMinimap { .. }
            | Message::PointerTimeout { .. }
            | Message::ShortcutConsent { .. }
            | Message::ConfirmDisplayChange { .. }
            | Message::AuthEvent { .. }
            | Message::ShowOsd { .. }
            | Message::ShowPadOsd(_)
            | Message::PadOsdLabels { .. }
            | Message::PadOsdInput { .. }
            | Message::ClosePadOsd { .. }
            | Message::SeatTouchMode { .. }
            | Message::OverviewSwipe { .. }
            | Message::ShowCloseDialog { .. }
            | Message::HideCloseDialog { .. }
            | Message::LockScreenShown { .. }
            | Message::RemoteAccess { .. }
            | Message::OskGesture { .. }
            | Message::MonitorSwitch { .. }
            | Message::InputSourceChanged { .. }
            | Message::ResizePopup { .. }
            | Message::BackgroundMenu { .. }
            | Message::Features { .. }
            | Message::Feature { .. }
            | Message::Error { .. } => {
                let _ = self.conn.write_frame(&Message::Error {
                    kind: ErrorKind::UnknownCommand,
                    message: format!("unexpected {} from shell", message_kind(&msg)),
                });
                Ok(Handled::ErrorSent {
                    kind: ErrorKind::UnknownCommand,
                })
            }
        }
    }
}

/// Map a frame-decoding failure to the typed error sent for it.
fn decode_error_to_wire(e: &DecodeError) -> (ErrorKind, String) {
    match e {
        DecodeError::Oversize { .. } => (ErrorKind::OversizeFrame, e.to_string()),
        DecodeError::IncompatibleVersion { .. } => (ErrorKind::IncompatibleVersion, e.to_string()),
        DecodeError::Truncated { .. }
        | DecodeError::Malformed(_)
        | DecodeError::CollectionTooLong { .. }
        | DecodeError::TitleTooLong { .. } => (ErrorKind::MalformedFrame, e.to_string()),
    }
}

/// Short kind name for diagnostics (never sensitive content).
fn message_kind(msg: &Message) -> &'static str {
    match msg {
        Message::Hello { .. } => "Hello",
        Message::Snapshot { .. } => "Snapshot",
        Message::Changes { .. } => "Changes",
        Message::Command { .. } => "Command",
        Message::CommandResult { .. } => "CommandResult",
        Message::Error { .. } => "Error",
        Message::Overview { .. } => "Overview",
        Message::Switcher { .. } => "Switcher",
        Message::NativeOutputInventory { .. } => "NativeOutputInventory",
        Message::Outputs { .. } => "Outputs",
        Message::Environment { .. } => "Environment",
        Message::OverviewPreviews { .. } => "OverviewPreviews",
        Message::AcceleratorActivated { .. } => "AcceleratorActivated",
        Message::AcceleratorDeactivated { .. } => "AcceleratorDeactivated",
        Message::WindowMenu { .. } => "WindowMenu",
        Message::WorkspacePopup { .. } => "WorkspacePopup",
        Message::WorkspaceProgress { .. } => "WorkspaceProgress",
        Message::PointerOutput { .. } => "PointerOutput",
        Message::ShortcutConsent { .. } => "ShortcutConsent",
        Message::ConfirmDisplayChange { .. } => "ConfirmDisplayChange",
        Message::AuthEvent { .. } => "AuthEvent",
        Message::ScreenReader { .. } => "ScreenReader",
        Message::KeyboardAidToggled { .. } => "KeyboardAidToggled",
        Message::DwellClickType { .. } => "DwellClickType",
        Message::PointerTimeout { .. } => "PointerTimeout",
        Message::OnScreenKeyboard { .. } => "OnScreenKeyboard",
        Message::HideInputPanel => "HideInputPanel",
        Message::OskAutoShift { .. } => "OskAutoShift",
        Message::WindowNearPanel { .. } => "WindowNearPanel",
        Message::WindowAttention { .. } => "WindowAttention",
        Message::OverviewWindowDrag { .. } => "OverviewWindowDrag",
        Message::DockOverlap { .. } => "DockOverlap",
        Message::DockPressure { .. } => "DockPressure",
        Message::ClipboardHistory { .. } => "ClipboardHistory",
        Message::ClipboardRevealed { .. } => "ClipboardRevealed",
        Message::ClipboardConsent { .. } => "ClipboardConsent",
        Message::StripLayout { .. } => "StripLayout",
        Message::StripView { .. } => "StripView",
        Message::WindowSandboxes { .. } => "WindowSandboxes",
        Message::StripMinimap { .. } => "StripMinimap",
        Message::InputSourceChanged { .. } => "InputSourceChanged",
        Message::BackgroundMenu { .. } => "BackgroundMenu",
        Message::ShowOsd { .. } => "ShowOsd",
        Message::ShowPadOsd(_) => "ShowPadOsd",
        Message::PadOsdLabels { .. } => "PadOsdLabels",
        Message::PadOsdInput { .. } => "PadOsdInput",
        Message::ClosePadOsd { .. } => "ClosePadOsd",
        Message::SeatTouchMode { .. } => "SeatTouchMode",
        Message::OverviewSwipe { .. } => "OverviewSwipe",
        Message::ShowCloseDialog { .. } => "ShowCloseDialog",
        Message::HideCloseDialog { .. } => "HideCloseDialog",
        Message::LockScreenShown { .. } => "LockScreenShown",
        Message::RemoteAccess { .. } => "RemoteAccess",
        Message::OskGesture { .. } => "OskGesture",
        Message::MonitorSwitch { .. } => "MonitorSwitch",
        Message::ResizePopup { .. } => "ResizePopup",
        Message::Features { .. } => "Features",
        Message::Feature { .. } => "Feature",
    }
}

/// Build the full-snapshot message for `model`, minting one activation
/// token per window through `mint`. While `locked` the snapshot carries
/// the flag with no window content (empty list): the lock screen shows
/// no titles, and the restartable shell must not retain any.
/// Workspaces are structural ids only and pass through unchanged.
fn snapshot_message(
    model: &StateModel,
    mint: &dyn Fn(Option<&str>) -> String,
    locked: bool,
) -> Message {
    let snap = model.snapshot();
    Message::Snapshot {
        revision: snap.revision,
        windows: if locked {
            Vec::new()
        } else {
            snap.windows
                .iter()
                .filter(|w| !w.skip_taskbar)
                .map(|w| window_to_wire(w, mint))
                .collect()
        },
        workspaces: snap
            .workspaces
            .iter()
            .map(|id| WorkspaceInfo {
                id: *id as u64,
                name: None,
                active: *id == snap.active,
            })
            .collect(),
        locked,
    }
}

/// Map one model window to its wire mirror, minting its activation token
/// through `mint` (bound to the window's `app_id`).
fn window_to_wire(
    w: &WindowEntry,
    mint: &dyn Fn(Option<&str>) -> String,
) -> tuna_shell_control::WindowInfo {
    tuna_shell_control::WindowInfo {
        on_all_workspaces: w.on_all_workspaces,
        icon: w.icon.clone(),
        id: w.id,
        title: w.title.clone(),
        app_id: w.app_id.clone(),
        workspace: w.workspace as u64,
        focused: w.focused,
        activation_token: mint(w.app_id.as_deref()),
    }
}

/// Map one model change to its wire op, minting tokens for restated
/// windows through `mint`. Clearing focus has no wire counterpart (focus
/// is carried on the window entries and the `WindowFocused` op), so it
/// maps to `None` and only advances the cursor.
fn state_op(change: &StateChange, mint: &dyn Fn(Option<&str>) -> String) -> Option<StateOp> {
    match change {
        StateChange::WindowInserted { window } if window.skip_taskbar => None,
        StateChange::WindowInserted { window } => {
            Some(StateOp::WindowOpened(window_to_wire(window, mint)))
        }
        StateChange::WindowRemoved {
            skip_taskbar: true, ..
        } => None,
        StateChange::WindowRemoved { id, .. } => Some(StateOp::WindowClosed { id: *id }),
        StateChange::WindowUpdated { window } if window.skip_taskbar => {
            Some(StateOp::WindowClosed { id: window.id })
        }
        StateChange::WindowUpdated { window } => {
            Some(StateOp::WindowOpened(window_to_wire(window, mint)))
        }
        StateChange::FocusChanged {
            focused: Some(id),
            skip_taskbar: false,
        } => Some(StateOp::WindowFocused { id: *id }),
        StateChange::FocusChanged { .. } | StateChange::WorkspacesChanged => None,
        // Active is exclusive shell-side (applying active:true clears
        // the rest), so one op carries the switch.
        StateChange::ActiveWorkspaceChanged { active, .. } => {
            Some(StateOp::WorkspaceChanged(WorkspaceInfo {
                id: *active as u64,
                name: None,
                active: true,
            }))
        }
    }
}

/// Apply one shell command against `model`, gating `ActivateWindow` on the
/// injected token hook. Unknown ids are per-request denials
/// (`CommandResult::Denied`), not protocol errors. The validator sees the
/// target window's `app_id` from the model, so tokens bind to the window
/// they were minted for.
///
/// Returns the status plus the closed window id when a `CloseWindow`
/// applied: the hub drains those so the runtime can send the polite
/// client close (the mirror keeps the window until the client unmaps).
fn apply_command(
    model: &mut StateModel,
    validator: &dyn Fn(&ActivationToken, Option<&str>) -> bool,
    overview: &std::cell::Cell<bool>,
    locked: &std::cell::Cell<bool>,
    kind: &CommandKind,
) -> (CommandStatus, Option<u64>) {
    match kind {
        CommandKind::ActivateWindow { window, token } => {
            let Some(entry) = model.window(*window) else {
                return (
                    CommandStatus::Denied {
                        reason: "unknown window".to_owned(),
                    },
                    None,
                );
            };
            if !validator(token, entry.app_id.as_deref()) {
                return (
                    CommandStatus::Denied {
                        reason: "activation token rejected".to_owned(),
                    },
                    None,
                );
            }
            // meta_window_activate goes to the window's workspace. Focus
            // left on a hidden one is stranded, and the next tick hands it
            // back to a window of the active workspace (#2840).
            if !entry.on_all_workspaces {
                let workspace = entry.workspace;
                let _ = model.set_active_workspace(workspace);
            }
            let _ = model.set_focused(Some(*window));
            // The token is spent: the next delta carries a fresh one, so
            // the shell can activate this window again (window cycling).
            model.reissue(Some(*window));
            (CommandStatus::Applied, None)
        }
        CommandKind::FocusWorkspace { workspace } => {
            // Dynamic workspaces: any representable id switches
            // (registering if new); focus lands on the tick's reconcile.
            let Ok(workspace) = u32::try_from(*workspace) else {
                return (
                    CommandStatus::Denied {
                        reason: "workspace id out of range".to_owned(),
                    },
                    None,
                );
            };
            if model.set_active_workspace(workspace) {
                // Greppable end-to-end signal for the CI journey, as the
                // compositor's built-in workspace keys emit: the GTK shell
                // owns those keys in its own session, so its FocusWorkspace
                // is the path that actually switches there.
                eprintln!(
                    "tuna-compositor: workspace now {}",
                    model.active_workspace()
                );
                (CommandStatus::Applied, None)
            } else {
                (
                    CommandStatus::Denied {
                        reason: "workspace outside fixed range".to_owned(),
                    },
                    None,
                )
            }
        }
        CommandKind::ToggleOverview => {
            // Flip the hub-shared intent; the hub broadcasts the new
            // state as `Message::Overview` (002 R1).
            overview.set(!overview.get());
            (CommandStatus::Applied, None)
        }
        CommandKind::CloseWindow { window } => {
            if model.window(*window).is_none() {
                return (
                    CommandStatus::Denied {
                        reason: "unknown window".to_owned(),
                    },
                    None,
                );
            }
            (CommandStatus::Applied, Some(*window))
        }
        // Intercepted by the session before it gets here.
        CommandKind::SetIdleTimeout { .. }
        | CommandKind::SetParentalLock { .. }
        | CommandKind::SetOverviewSearch { .. }
        | CommandKind::SetOverviewAppGrid { .. }
        | CommandKind::Unlock { .. }
        | CommandKind::SetAccelerators { .. }
        | CommandKind::SetAcceleratorGrabs { .. }
        | CommandKind::WindowAction { .. }
        | CommandKind::StripAction { .. }
        | CommandKind::ShortcutConsent { .. }
        | CommandKind::CompleteDisplayChange { .. }
        | CommandKind::SwitchMonitor { .. }
        | CommandKind::RotateMonitor
        | CommandKind::PowerOffMonitors
        | CommandKind::BeginVerification { .. }
        | CommandKind::AnswerQuery { .. }
        | CommandKind::CancelVerification
        | CommandKind::RequestPadOsd { .. }
        | CommandKind::PadOsdClosed { .. }
        | CommandKind::CloseMenuUnanimated
        | CommandKind::RespondCloseDialog { .. }
        | CommandKind::WakeUpScreen
        | CommandKind::DeclareBusName { .. }
        | CommandKind::BeginStartupSequence { .. }
        | CommandKind::StopRemoteAccess { .. }
        | CommandKind::SwitchInputSource { .. }
        | CommandKind::SetInputSource { .. }
        | CommandKind::SetWindowIconGeometries { .. }
        | CommandKind::SetWellbeingEffects { .. }
        | CommandKind::SetBlurWindows { .. }
        | CommandKind::SetBlurStyle { .. }
        | CommandKind::SetBlurEffects { .. }
        | CommandKind::SetBlurPartStyle { .. }
        | CommandKind::SetRefractedBlurEffects { .. }
        | CommandKind::SetRefractedBlurPartStyle { .. }
        | CommandKind::WorkspaceEdge { .. }
        | CommandKind::FocusStripColumn { .. }
        | CommandKind::SetOverviewBlur { .. }
        | CommandKind::SetLockBlur { .. }
        | CommandKind::SetDockPressure { .. }
        | CommandKind::SetActivitiesBounds { .. }
        | CommandKind::SetClipboardHistory { .. }
        | CommandKind::SetClipboardHistoryClients { .. }
        | CommandKind::ClipboardConsent { .. }
        | CommandKind::ClipboardHistory { .. }
        | CommandKind::SetSwitcherThumbnails { .. }
        | CommandKind::SetSwitcherKeys { .. }
        | CommandKind::MoveScreenshotPointer { .. }
        | CommandKind::SetScreenReader { .. }
        | CommandKind::OskInput { .. }
        | CommandKind::SetDwellClickType { .. }
        | CommandKind::SetInputSettings(_) => (CommandStatus::Applied, None),
        // `Session::handle_next` runs its handler and never gets here.
        CommandKind::Feature { .. } => (
            CommandStatus::Denied {
                reason: "feature commands need a handler".to_owned(),
            },
            None,
        ),
        CommandKind::Lock => {
            // Manual lock from the shell (session-lock set path):
            // engage the compositor-owned flag; idempotent, always
            // applied. The next poll snapshots the stripped state.
            locked.set(true);
            (CommandStatus::Applied, None)
        }
    }
}

/// Our protocol version, for handshake replies.
pub fn our_version() -> ProtocolVersion {
    CURRENT_VERSION
}

/// Outcome of one [`ControlHub::poll`] round: model ids the shell
/// activated (runtime applies Wayland-side focus) and asked to close
/// (runtime sends the polite client close).
#[derive(Debug, Default)]
pub struct PollOutcome {
    /// Windows to focus and raise.
    pub activated: Vec<u64>,
    /// Windows to ask to close.
    pub closed: Vec<u64>,
    /// Workspaces left by shell focus commands; the window manager keeps
    /// these alive through the next dynamic-workspace reconciliation.
    pub departed_workspaces: Vec<u32>,
    /// Idle-lock timeout the shell asked for (`0` never), if any.
    pub idle_timeout: Option<u64>,
    /// Whether the parental session limit is reached, if the shell said.
    pub parental_lock: Option<bool>,
    /// Whether overview search is showing results, if the shell said.
    pub overview_search: Option<bool>,
    /// Whether the overview shows the app grid, if the shell said.
    pub overview_app_grid: Option<bool>,
    /// A lock-screen password to verify, with its request id.
    pub unlock: Option<(crate::auth_owner::Origin, tuna_shell_control::Secret)>,
    /// Authentication conversations the shell started: the origin is the
    /// `BeginVerification` request whose result is owed.
    pub auth_begin: Vec<(crate::auth_owner::Origin, tuna_shell_control::AuthService)>,
    /// Query answers, by the connection that sent them.
    pub auth_answers: Vec<(
        u64,
        tuna_shell_control::AuthService,
        u32,
        tuna_shell_control::Secret,
    )>,
    /// Connections that asked to stop their conversations.
    pub auth_cancel: Vec<u64>,
    /// GNOME input settings the shell sent, if any.
    pub input_settings: Option<tuna_shell_control::InputSettings>,
    pub wellbeing_effects: Option<(bool, bool)>,
    /// Which windows to blur behind as a whole, when the shell changed it.
    pub blur_windows: Option<crate::background_effect::WindowBlurPolicy>,
    /// Blur my Shell's sigma and brightness (thousandths), when changed.
    pub blur_style: Option<(u32, u32)>,
    /// Blur my Shell's colour, grain and saturation, when changed.
    pub blur_effects: Option<tuna_shell_control::BlurEffects>,
    /// Blur styles of single shell parts, when changed.
    pub blur_part_styles: Vec<tuna_shell_control::BlurPartStyle>,
    /// The edge a shell-owned workspace key ran into (`-1` or `1`).
    pub workspace_edge: Option<i32>,
    /// Columns to move the strip's focus by, positive to the right: wheel
    /// steps over the top bar (#2010).
    pub strip_column_steps: i32,
    /// Blur my Shell's overview blur (sigma, brightness thousandths; `None`:
    /// off), when changed.
    pub overview_blur: Option<Option<(u32, u32)>>,
    /// Blur my Shell's lock-screen blur (sigma, brightness thousandths;
    /// `None`: GNOME's own look), when changed.
    pub lock_blur: Option<Option<(u32, u32)>>,
    /// Dash to Dock's pressure threshold (0: off), when changed.
    pub dock_pressure: Option<u32>,
    /// Where the shell drew Activities (`start`, `width`), when sent.
    pub activities_bounds: Option<(u32, u32)>,
    /// `org.tuna.shell.clipboard`: enabled, max items, max age and
    /// sensitive max age (s), when the shell sent them.
    pub clipboard_settings: Option<(bool, u32, u32, u32)>,
    /// `org.tuna.shell.clipboard` `allowed-clients` and `clipboard-history-denied-clients`,
    /// when sent (#1651).
    pub clipboard_clients: Option<(Vec<String>, Vec<String>)>,
    /// Trusted shell decisions for pending clipboard-history consent
    /// prompts (#1651).
    pub clipboard_consent: Vec<(u64, Option<bool>)>,
    /// What the user did in the clipboard history popover, in order.
    pub clipboard_actions: Vec<tuna_shell_control::ClipboardHistoryAction>,
    pub icon_geometries: Option<Vec<tuna_shell_control::WindowIconGeometry>>,
    pub screen_reader: Option<bool>,
    pub screenshot_pointer: Option<(i32, i32)>,
    /// The hover-click chooser's pick, if the shell sent one.
    pub dwell_click: Option<tuna_shell_control::DwellClick>,
    /// Accelerator grabs the shell sent, if they changed.
    pub accelerators: Option<Vec<tuna_shell_control::AcceleratorGrab>>,
    /// Window-menu actions to carry out.
    pub window_actions: Vec<(u64, tuna_shell_control::WindowAction)>,
    /// Scroll-mode strip actions to carry out, in order.
    pub strip_actions: Vec<tuna_shell_control::StripAction>,
    /// Trusted shell decisions for pending inhibitors.
    pub shortcut_consent: Vec<(u64, bool)>,
    /// Display-change dialog answers (`true` = Keep Changes), in order.
    pub display_change: Vec<bool>,
    /// Switch-monitor choices (#1195), in order.
    pub switch_monitor: Vec<tuna_shell_control::MonitorSwitchConfig>,
    /// Pending `rotate-monitor` presses (#1536).
    pub rotate_monitor: usize,
    /// The `power-off-monitors` key was pressed (#2031).
    pub power_off_monitors: bool,
    /// Admitted pad OSD requests (pad id, edition mode), in order.
    pub pad_osd_requests: Vec<(u32, bool)>,
    /// Pad OSDs the shell closed, in order.
    pub pad_osd_closed: Vec<u32>,
    /// The shell closed a panel menu unanimated (its button was hidden).
    pub close_menu_unanimated: bool,
    /// Close-dialog answers `(window, response)`, in order (#1035).
    pub close_dialog_responses: Vec<(u64, tuna_shell_control::CloseDialogResponse)>,
    /// App launches' startup sequences `(app_id, wm_class)`, in order: the
    /// busy cursor until their windows map (#1193).
    pub startup_sequences: Vec<(String, Option<String>)>,
    /// Remote access grants the shell stopped, in order (#1162 F2).
    pub remote_access_stops: Vec<(tuna_shell_control::RemoteAccessKind, u64)>,
    /// The shell asked to wake the locked screen (a lock-screen
    /// notification, #348).
    pub wake_up_screen: bool,
    /// Input-source switches to make (`true` backward), in order.
    pub input_source_switches: Vec<bool>,
    /// Layouts to lock by index, in order.
    pub input_sources: Vec<u32>,
    /// New switcher thumbnail frames, if the shell sent any.
    pub switcher_thumbnails: Option<Vec<tuna_shell_control::SwitcherThumbnail>>,
    /// The shell's switcher keys, if it sent new ones.
    pub switcher_keys: Option<Vec<tuna_shell_control::SwitcherKey>>,
    /// On-screen keyboard input to type, in order (#349).
    pub osk_inputs: Vec<tuna_shell_control::OskInput>,
    /// Something arrived on the hub's sockets this round: a peer, a frame
    /// or a hang-up. The runtime's idle tick draws only then (#503).
    pub received: bool,
}

/// What GNOME's on-screen keyboard follows, as broadcast to the shell
/// (`Message::OnScreenKeyboard`, #349).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OskBroadcast {
    /// The field holding input-method focus (none while locked).
    pub focus: Option<tuna_shell_control::TextFieldFocus>,
    /// An input-panel request not yet delivered.
    pub panel: Option<InputPanel>,
    /// Touch-mode auto-show.
    pub touch_auto: bool,
}

/// What GNOME's switch-monitor popup reads from mutter's monitor manager
/// (`Message::MonitorSwitch`, #1195). The default is what a shell assumes
/// before any message: nothing to switch.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MonitorSwitchState {
    /// `can_switch_config`: more than one available monitor.
    pub can_switch: bool,
    /// `has_builtin_panel`.
    pub has_builtin: bool,
    /// `get_switch_config`: `None` when any other configuration is in effect.
    pub current: Option<tuna_shell_control::MonitorSwitchConfig>,
}

/// Peers accepted but not yet handshaken are capped so a same-user
/// connection flood cannot grow memory or starve the real shell (#30).
pub const MAX_PENDING_PEERS: usize = 8;

/// Kernel-reported credentials of a connected control peer
/// (`SO_PEERCRED`, plus `SO_PEERPIDFD`): what the peer *is*, not what it
/// claims.
#[derive(Clone, Debug)]
pub struct PeerCred {
    /// Peer process id at connect time.
    pub pid: u32,
    /// Peer effective user id.
    pub uid: u32,
    /// Descriptor pinned to the process that connected (`SO_PEERPIDFD`);
    /// `None` on a kernel without it (before 6.5).
    pub pidfd: Option<std::sync::Arc<std::os::fd::OwnedFd>>,
}

impl PeerCred {
    /// `pid` while the pinned process that connected is still alive. A
    /// numeric PID without a pin, or the pin of an exited process, is no
    /// identity: that number may since have been recycled.
    pub fn pinned_pid(&self) -> Option<u32> {
        use std::os::fd::AsFd;
        let pidfd = self.pidfd.as_deref()?;
        crate::capture_security::pidfd_live(pidfd.as_fd()).then_some(self.pid)
    }
}

/// Who may hold a control session (#30).
///
/// The control socket is a privileged channel: a session can focus and
/// close windows, drive the overview, and engage the lock. Filesystem
/// permissions keep other users out; this gate also keeps other
/// same-user processes out once the compositor supervises its shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerGate {
    /// Any peer running as our user (tests, unsupervised development).
    SameUser,
    /// Only the supervised shell process with this pid, as our user,
    /// pinned by `SO_PEERPIDFD`.
    Pid(u32),
    /// Nobody: no shell is running (between restarts, or none spawned).
    Closed,
}

impl PeerGate {
    /// Whether a peer with `peer` credentials may hold a session.
    /// Unknown credentials are refused: fail closed. The shell's gate
    /// matches only the live pinned process, so a connection made under a
    /// PID that was later recycled onto the shell is refused, and so is
    /// every peer on a kernel without `SO_PEERPIDFD`.
    pub fn admits(self, peer: Option<&PeerCred>, our_uid: u32) -> bool {
        let Some(peer) = peer else {
            return false;
        };
        if peer.uid != our_uid {
            return false;
        }
        match self {
            Self::SameUser => true,
            Self::Pid(pid) => peer.pinned_pid() == Some(pid),
            Self::Closed => false,
        }
    }
}

/// Read the kernel credentials of a connected Unix stream peer.
pub fn peer_cred(stream: &UnixStream) -> Option<PeerCred> {
    let cred = rustix::net::sockopt::socket_peercred(stream).ok()?;
    Some(PeerCred {
        pid: u32::try_from(cred.pid.as_raw_nonzero().get()).ok()?,
        uid: cred.uid.as_raw(),
        pidfd: crate::capture_security::socket_pidfd(stream).map(std::sync::Arc::new),
    })
}

/// Whether `name` is a connection's unique bus name (`:1.N`), the only
/// kind the bus never hands to another connection.
fn is_unique_bus_name(name: &str) -> bool {
    name.starts_with(':') && zbus::names::UniqueName::try_from(name).is_ok()
}

/// Our effective uid, for [`PeerGate::admits`].
pub fn our_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Whether `dir` is a directory owned by us with no group or other
/// permission bits: the only place a privileged socket may live.
pub fn is_private_dir(dir: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(dir)
        .map(|meta| meta.is_dir() && meta.uid() == our_uid() && meta.mode() & 0o077 == 0)
        .unwrap_or(false)
}

/// Live control-plane driver: accepts shell connections, handshakes them
/// into [`Session`]s against one [`TokenStore`], emits deltas, and applies
/// commands — one nonblocking round per [`poll`](Self::poll), so slow or
/// dead shells never stall compositor input/frame paths (spec R6).
///
/// Sessions hold `'static` policy closures over an `Rc<TokenStore>`, so the
/// hub owns the store outright with no borrow of the runtime. Windows the
/// shell activated this round are returned for Wayland-side focus; the hub
/// only mutates the model.
pub struct ControlHub {
    listener: UnixListener,
    readiness: crate::control_readiness::ControlReadiness,
    socket_path: std::path::PathBuf,
    sessions: Vec<Session<'static>>,
    next_connection: Option<u64>,
    /// Peers accepted in an earlier round: their `Hello` is due now.
    pending: Vec<UnixStream>,
    /// Peers accepted this round: handshake next round, once their
    /// `Hello` has had a full tick to arrive.
    fresh: Vec<UnixStream>,
    store: std::rc::Rc<TokenStore>,
    seat: String,
    /// Shell-facing overview intent (002 R1), shared with every live
    /// session: shell `ToggleOverview` commands and runtime triggers
    /// flip it, and [`poll`](Self::poll) broadcasts the result.
    overview: std::rc::Rc<std::cell::Cell<bool>>,
    /// Intent value last broadcast to all sessions; a mismatch means a
    /// flip is still owed (or a newcomer joined mid-state).
    overview_sent: bool,
    /// Compositor-owned session-lock flag (session-lock): flipped by
    /// the runtime (idle timeout) or `Lock` commands, shared with every
    /// live session so snapshots carry it; the shell never owns it.
    locked: std::rc::Rc<std::cell::Cell<bool>>,
    /// Administrative lockdown (#357): read live at bind, then followed
    /// through [`ControlHub::set_lock_screen_disabled`], pushed onto
    /// every session so `Lock` commands deny under a restrictive key.
    /// Only the lock key is live here; the shell owns the rest of the
    /// surface.
    lockdown: LockdownPolicy,
    /// Pads (id, device node) the shell's `RequestPadOsd` may name.
    pad_targets: std::rc::Rc<Vec<(u32, String)>>,
    /// Alt-Tab drive events awaiting broadcast. Unlike the overview
    /// intent (level), steps are discrete events: each one is sent to
    /// every live session exactly once, retained until all sends land.
    switcher_queue: Vec<SwitcherAction>,
    /// Outputs whose hidden dock a push revealed, not yet sent.
    dock_pressure_queue: Vec<String>,
    /// The connection whose switcher thumbnails are drawn. The shell
    /// clears them when its popup's fade ends; a shell that goes away
    /// first takes them with it, as GNOME's clones die with its popup.
    switcher_thumbnails_owner: Option<u64>,
    /// Window-menu requests waiting for the next poll.
    menu_queue: Vec<Message>,
    /// The close dialogs shown now (their latest `ShowCloseDialog`), so a
    /// shell (re)connecting mid-hang gets them with its snapshot.
    close_dialogs: std::collections::BTreeMap<u64, Message>,
    /// What the on-screen keyboard follows, as last set by the runtime,
    /// and the value every live session holds (#349).
    osk: OskBroadcast,
    osk_sent: Option<OskBroadcast>,
    /// The focused field's revision and the keyboard's Shift decision
    /// from its surrounding text, and what every live session holds
    /// (#1201).
    osk_shift: (u64, Option<bool>),
    osk_shift_sent: (u64, Option<bool>),
    /// Mutter's seat touch-mode as last set by the runtime, and the
    /// value every live session holds (#502).
    touch_mode: bool,
    touch_mode_sent: Option<bool>,
    /// Whether a window reaches the GTK top bar, as last set by the
    /// runtime, and the value every live session holds.
    panel_near: bool,
    panel_near_sent: Option<bool>,
    /// Where scroll mode's view is in the strip (0.94), as last set by the
    /// runtime, and the value every live session holds.
    strip_view: Option<tuna_shell_control::StripView>,
    strip_view_sent: Option<tuna_shell_control::StripView>,
    /// The sandboxed windows' app ids (0.102), as last set by the runtime,
    /// and the list every live session holds.
    sandboxes: std::collections::BTreeMap<u64, String>,
    sandboxes_sent: std::collections::BTreeMap<u64, String>,
    /// What the resize popup shows, as last set by the runtime, and the
    /// value every live session holds (#1946).
    resize_popup: Option<ResizePopup>,
    resize_popup_sent: Option<ResizePopup>,
    /// The strip in small during a strip navigation (0.106), likewise.
    strip_minimap: Option<tuna_shell_control::StripMinimap>,
    strip_minimap_sent: Option<tuna_shell_control::StripMinimap>,
    /// A window preview is being dragged in the overview (0.67).
    window_drag: bool,
    window_drag_sent: bool,
    /// Each flagged window's attention flags `(demands_attention,
    /// urgent)`, as last set by the runtime, and what every live session
    /// holds.
    attention: std::collections::BTreeMap<u64, (bool, bool)>,
    attention_sent: std::collections::BTreeMap<u64, (bool, bool)>,
    /// Which windows reach the shell's dock, per output, as last set by
    /// the runtime, and what every live session holds.
    docks: std::collections::BTreeMap<String, DockOverlap>,
    docks_sent: std::collections::BTreeMap<String, DockOverlap>,
    /// The scroll-mode strip as last set by the runtime, and what every
    /// live session holds.
    strip: std::rc::Rc<Option<tuna_shell_control::StripLayout>>,
    strip_sent: std::rc::Rc<Option<tuna_shell_control::StripLayout>>,
    /// Whether the lock screen is shown, as last set by the runtime, and
    /// the value every live session holds.
    lock_shown: bool,
    lock_shown_sent: Option<bool>,
    /// The clipboard and its history (#1556) as last set by the runtime,
    /// and whether every live session has it.
    clipboard: (
        Option<tuna_shell_control::ClipItem>,
        Vec<tuna_shell_control::ClipItem>,
    ),
    clipboard_sent: bool,
    /// Sensitive clipboard texts to show once, not yet sent.
    clipboard_reveals: Vec<(u64, String)>,
    /// The active remote access grants as last set by the runtime, and
    /// the list every live session holds (#1162 F2).
    remote_access: std::rc::Rc<Vec<tuna_shell_control::RemoteAccessHandle>>,
    remote_access_sent: std::rc::Rc<Vec<tuna_shell_control::RemoteAccessHandle>>,
    /// What the switch-monitor popup reads, as last set by the runtime,
    /// and the value every live session holds (#1195).
    monitor_switch: MonitorSwitchState,
    monitor_switch_sent: Option<MonitorSwitchState>,
    /// Output inventory last handed to [`set_outputs`](Self::set_outputs)
    /// (multi-monitor): the runtime refreshes this every tick from the
    /// compositor's tracking, and [`poll`](Self::poll) broadcasts it
    /// whenever it differs from `outputs_sent`.
    outputs: Vec<OutputInfo>,
    native_outputs: Vec<tuna_output::NativeOutputInfo>,
    pointer_output: Option<String>,
    /// Inventory value every live session holds; a mismatch means a
    /// broadcast is still owed (or a newcomer joined mid-state).
    outputs_sent: Vec<OutputInfo>,
    native_outputs_sent: Vec<tuna_output::NativeOutputInfo>,
    /// Session environment for launched apps (#59), and the last value
    /// every live session holds.
    environment: Vec<(String, String)>,
    environment_sent: Vec<(String, String)>,
    /// Overview previews for the shell's chrome, and the last value
    /// every session holds.
    previews: (Vec<tuna_shell_control::PreviewInfo>, Option<u64>),
    previews_sent: (Vec<tuna_shell_control::PreviewInfo>, Option<u64>),
    /// The latest payload of each named feature that is state, and what
    /// every live session that lists the feature holds.
    feature_states: std::collections::BTreeMap<&'static str, FeatureBody>,
    feature_states_sent: std::collections::BTreeMap<&'static str, FeatureBody>,
    preview_opacities: OverviewPreviewOpacities,
    floating_windows: FloatingWindows,
    /// The last [`ControlHub::set_local_passkey`].
    local_passkey: features::local_passkey::LocalPasskey,
    preview_glide: OverviewPreviewGlide,
    /// What acts on each feature command, shared with the sessions.
    feature_handlers: FeatureHandlers,
    /// Peer admission rule (#30); the runtime narrows it to the
    /// supervised shell's pid every tick.
    gate: PeerGate,
    auth_owner: Option<AuthOwner>,
    auth_owner_configured: bool,
    /// Peer pid per live session, index-aligned with `sessions`, so a
    /// gate change evicts sessions the new gate no longer admits.
    session_peers: Vec<Option<PeerCred>>,
    /// Peer credentials of `pending` / `fresh`, index-aligned.
    pending_peers: Vec<Option<PeerCred>>,
    fresh_peers: Vec<Option<PeerCred>>,
    /// Connections refused by the gate or the pending cap, for
    /// diagnostics (a count only; never peer details).
    refused: u64,
    /// When every window's activation token was last reissued; see
    /// [`TOKEN_REISSUE`].
    tokens_reissued: std::time::Instant,
}

impl ControlHub {
    /// Bind `socket_path` (removing a stale file first) and start
    /// nonblocking. Fails fast when the path cannot be bound, or when
    /// its directory is not private to us (#30: never a shared dir such
    /// as `/tmp`). The socket file itself is made owner-only.
    pub fn bind(
        socket_path: std::path::PathBuf,
        store: std::rc::Rc<TokenStore>,
        seat: &str,
    ) -> std::io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let parent = socket_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| std::io::Error::other("control socket path has no directory"))?;
        if !is_private_dir(parent) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "control socket directory is not private to this user",
            ));
        }
        let _ = std::fs::remove_file(&socket_path);
        let listener = UnixListener::bind(&socket_path)?;
        std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let readiness = crate::control_readiness::ControlReadiness::new(&listener)?;
        // Administrative lockdown (#357): constructed from the live
        // key at startup (bounded read); unreadable reads GNOME defaults
        // (allowed).
        let lockdown = LockdownPolicy::from_reader(&|key| {
            if key == crate::lockdown::KEY_DISABLE_LOCK_SCREEN {
                crate::lockdown::read_lock_screen_key()
            } else {
                None
            }
        });
        Ok(Self {
            listener,
            readiness,
            socket_path,
            sessions: Vec::new(),
            next_connection: Some(1),
            pending: Vec::new(),
            fresh: Vec::new(),
            overview: std::rc::Rc::new(std::cell::Cell::new(false)),
            overview_sent: false,
            locked: std::rc::Rc::new(std::cell::Cell::new(false)),
            lockdown,
            pad_targets: std::rc::Rc::default(),
            switcher_queue: Vec::new(),
            dock_pressure_queue: Vec::new(),
            switcher_thumbnails_owner: None,
            menu_queue: Vec::new(),
            close_dialogs: std::collections::BTreeMap::new(),
            osk: OskBroadcast::default(),
            // No focus and no auto-show is what a shell assumes before
            // any message: only a change is owed.
            osk_sent: Some(OskBroadcast::default()),
            // No decision is what a shell assumes before any message.
            osk_shift: (0, None),
            osk_shift_sent: (0, None),
            // No touch-mode is what a shell assumes before any message.
            touch_mode: false,
            touch_mode_sent: Some(false),
            // No window near the bar is what a shell assumes before any
            // message.
            panel_near: false,
            panel_near_sent: Some(false),
            strip_view: None,
            strip_view_sent: None,
            sandboxes: Default::default(),
            sandboxes_sent: Default::default(),
            feature_states: Default::default(),
            feature_states_sent: Default::default(),
            preview_opacities: Default::default(),
            floating_windows: Default::default(),
            local_passkey: Default::default(),
            preview_glide: Default::default(),
            feature_handlers: Default::default(),
            resize_popup: None,
            resize_popup_sent: None,
            strip_minimap: None,
            strip_minimap_sent: None,
            window_drag: false,
            window_drag_sent: false,
            attention: Default::default(),
            attention_sent: Default::default(),
            // No window over a dock is what a shell assumes.
            docks: Default::default(),
            docks_sent: Default::default(),
            // No strip is what a shell assumes.
            strip: Default::default(),
            strip_sent: Default::default(),
            lock_shown: false,
            lock_shown_sent: Some(false),
            clipboard: (None, Vec::new()),
            clipboard_sent: true,
            clipboard_reveals: Vec::new(),
            remote_access: std::rc::Rc::default(),
            remote_access_sent: std::rc::Rc::default(),
            monitor_switch: MonitorSwitchState::default(),
            monitor_switch_sent: Some(MonitorSwitchState::default()),
            outputs: Vec::new(),
            native_outputs: Vec::new(),
            pointer_output: None,
            outputs_sent: Vec::new(),
            native_outputs_sent: Vec::new(),
            environment: Vec::new(),
            environment_sent: Vec::new(),
            previews: (Vec::new(), None),
            previews_sent: (Vec::new(), None),
            store,
            seat: seat.to_owned(),
            gate: PeerGate::SameUser,
            auth_owner: None,
            auth_owner_configured: false,
            session_peers: Vec::new(),
            pending_peers: Vec::new(),
            fresh_peers: Vec::new(),
            refused: 0,
            tokens_reissued: std::time::Instant::now(),
        })
    }

    /// Narrow (or widen) who may hold a session. Live sessions the new
    /// gate refuses are dropped on the next [`poll`](Self::poll).
    pub fn set_peer_gate(&mut self, gate: PeerGate) {
        self.gate = gate;
    }

    /// Auth authority follows the actual nonreused child generation. A change
    /// closes old streams, including pending handshakes; inherited/reused PIDs
    /// cannot continue an old auth lease. Standalone nonruntime hubs retain their
    /// existing peer-gate behavior until this trusted owner API is configured.
    pub fn set_auth_owner(&mut self, owner: Option<AuthOwner>) {
        let owner = owner.filter(|owner| owner.pid != 0 && owner.generation != 0);
        if self.auth_owner_configured && self.auth_owner == owner {
            return;
        }
        self.auth_owner_configured = true;
        self.auth_owner = owner;
        self.sessions.clear();
        self.session_peers.clear();
        self.pending.clear();
        self.pending_peers.clear();
        self.fresh.clear();
        self.fresh_peers.clear();
    }
    /// The trusted runtime must derive these values from its exact matched Slot.
    /// This lease routes a conversation; it cannot grant unlock or free that Slot.
    pub fn bind_auth_lease(
        &mut self,
        origin: crate::auth_owner::Origin,
        serial: u64,
        epoch: u64,
        method: crate::auth_owner::MethodKind,
    ) -> Option<AuthLease> {
        let owner = self.auth_owner?;
        if serial == 0 || epoch == u64::MAX || !self.origin_pending_live(origin) {
            return None;
        }
        let session = self
            .sessions
            .iter_mut()
            .find(|session| session.connection_id == origin.connection)?;
        if session.auth_owner != Some(owner) || session.auth_lease.is_some() {
            return None;
        }
        let lease = AuthLease {
            origin,
            serial,
            epoch,
            method,
            owner,
        };
        session.auth_lease = Some(lease);
        Some(lease)
    }
    /// Reply correlation may end before physical retirement. The routing lease
    /// survives an early denial until explicit verified release or owner loss.
    pub fn auth_lease_live(&self, lease: AuthLease) -> bool {
        self.auth_owner == Some(lease.owner)
            && self.sessions.iter().enumerate().any(|(index, session)| {
                session.connection_id == lease.origin.connection
                    && session.auth_lease == Some(lease)
                    && session.auth_owner == Some(lease.owner)
                    && PeerGate::Pid(lease.owner.pid)
                        .admits(self.session_peers[index].as_ref(), our_uid())
                    && self
                        .gate
                        .admits(self.session_peers[index].as_ref(), our_uid())
                    && session.conn.peer_live()
            })
    }
    pub fn auth_lease_accepts(
        &self,
        lease: AuthLease,
        origin: crate::auth_owner::Origin,
        serial: u64,
        epoch: u64,
        method: crate::auth_owner::MethodKind,
    ) -> bool {
        lease.origin == origin
            && lease.serial == serial
            && lease.epoch == epoch
            && lease.method == method
            && self.auth_lease_live(lease)
    }
    /// A PAM receipt cannot release a fingerprint lease. Missing/old leases
    /// produce no mutation; callers still own their exact method/Slot retirement.
    pub fn retire_pam_auth_lease(
        &mut self,
        lease: AuthLease,
        result: crate::pam_backend::Verification,
    ) -> bool {
        if lease.method == crate::auth_owner::MethodKind::Fingerprint || !result.may_retire() {
            return false;
        }
        let Some(session) = self.sessions.iter_mut().find(|session| {
            session.connection_id == lease.origin.connection && session.auth_lease == Some(lease)
        }) else {
            return false;
        };
        session.auth_lease = None;
        true
    }

    /// Current admission rule.
    pub fn peer_gate(&self) -> PeerGate {
        self.gate
    }

    /// The session-bus unique names the supervised shell declared over its
    /// live control sessions: bound to the current shell child, whose
    /// `SO_PEERPIDFD`-pinned peer is still that child, and still connected.
    /// Empty between restarts, under any other gate, and once the
    /// declaring session or process ended. The bus never reuses a unique
    /// name, so this identity cannot pass to another process.
    pub fn shell_bus_names(&self) -> impl Iterator<Item = &str> + Clone {
        let uid = our_uid();
        let owner = self.auth_owner;
        let gate = self.gate;
        self.sessions
            .iter()
            .zip(&self.session_peers)
            .filter(move |(session, peer)| {
                owner.is_some_and(|owner| {
                    session.auth_owner == Some(owner)
                        && PeerGate::Pid(owner.pid).admits(peer.as_ref(), uid)
                        && gate.admits(peer.as_ref(), uid)
                        && session.conn.peer_live()
                })
            })
            .filter_map(|(session, _)| session.bus_name.as_deref())
    }

    /// Connections refused so far (gate or pending cap).
    pub fn refused_count(&self) -> u64 {
        self.refused
    }

    /// When [`poll`](Self::poll) must run again although no socket is
    /// readable: at once for a command frame already buffered (one is
    /// applied per poll), and after [`RETRY`] while a handshake is due
    /// or a broadcast is still owed after backpressure. `None` when
    /// only new socket input can change anything.
    pub fn next_poll(&self, model: &StateModel) -> Option<std::time::Duration> {
        if self.sessions.iter().any(Session::has_buffered_frame) {
            return Some(std::time::Duration::ZERO);
        }
        self.first_owed(model).is_some().then_some(RETRY)
    }

    /// The first broadcast still owed, or a pending connection.
    pub fn first_owed(&self, model: &StateModel) -> Option<&'static str> {
        macro_rules! first_true {
            ($($name:literal => $cond:expr),+ $(,)?) => {
                $(if $cond {
                    return Some($name);
                })+
            };
        }
        first_true! {
            "overview" => self.overview.get() != self.overview_sent,
            "environment" => self.environment != self.environment_sent,
            "previews" => self.previews != self.previews_sent,
            "outputs" => self.outputs != self.outputs_sent,
            "switcher_queue" => !self.switcher_queue.is_empty(),
            "dock_pressure_queue" => !self.dock_pressure_queue.is_empty(),
            "osk" => self.osk_sent != Some(self.osk),
            "osk_shift" => self.osk_shift != self.osk_shift_sent,
            "touch_mode" => self.touch_mode_sent != Some(self.touch_mode),
            "panel_near" => self.panel_near_sent != Some(self.panel_near),
            "strip_view" => self.strip_view_sent != self.strip_view,
            "sandboxes" => self.sandboxes_sent != *self.visible_sandboxes(),
            "resize_popup" => self.resize_popup_sent != self.resize_popup,
            "strip_minimap" => self.strip_minimap_sent != self.strip_minimap,
            "window_drag" => self.window_drag_sent != self.window_drag,
            "attention" => self.attention != self.attention_sent,
            "docks" => self.docks != self.docks_sent,
            "lock_shown" => self.lock_shown_sent != Some(self.lock_shown),
            "clipboard" => !self.clipboard_sent,
            "clipboard_reveals" => !self.clipboard_reveals.is_empty(),
            "remote_access" => self.remote_access != self.remote_access_sent,
            "monitor_switch" => self.monitor_switch_sent != Some(self.monitor_switch),
            "accelerator_queue" => self
                .sessions
                .iter()
                .any(|session| !session.accelerator_events.is_empty()),
            "menu_queue" => !self.menu_queue.is_empty(),
            "feature_states" => self.feature_states != self.feature_states_sent,
            "session_deltas" => self.sessions.iter().any(|s| s.owes_deltas(model)),
            "pending_connections" => self.pending_count() > 0,
        }
        None
    }

    /// When the windows' activation tokens are due for reissue
    /// ([`TOKEN_REISSUE`]), so an idle loop wakes for it (#1542). `None`
    /// with no window or no shell session: nothing holds a token then.
    pub fn token_deadline(&self, model: &StateModel) -> Option<std::time::Instant> {
        (!self.sessions.is_empty() && model.windows().any(|w| !w.skip_taskbar))
            .then(|| self.tokens_reissued + TOKEN_REISSUE)
    }

    /// Accepted peers still waiting for their handshake round.
    pub fn pending_count(&self) -> usize {
        self.pending.len() + self.fresh.len()
    }

    /// Bound control socket path (hand this to the shell child).
    pub fn socket_path(&self) -> &std::path::Path {
        &self.socket_path
    }

    /// Live session count, for diagnostics (never sensitive content).
    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    /// Shell-facing overview intent (002 R1).
    pub fn overview_open(&self) -> bool {
        self.overview.get()
    }

    /// Set the overview intent; the next [`poll`](Self::poll) broadcasts
    /// the flip to every live session as [`Message::Overview`].
    /// Idempotent: setting the current value sends nothing.
    pub fn set_overview(&self, open: bool) {
        self.overview.set(open);
    }

    /// Refresh the output inventory; the next [`poll`](Self::poll)
    /// broadcasts it to every live session as [`Message::Outputs`]
    /// when it differs from the last broadcast. Idempotent: setting
    /// the current value sends nothing. The runtime calls this every
    /// tick from the compositor's tracking — the single inventory the
    /// spec requires, never a parallel database.
    pub fn set_outputs(&mut self, outputs: Vec<OutputInfo>) {
        self.outputs = outputs;
    }

    /// Refresh the native DRM connector authority; the next
    /// [`poll`](Self::poll) broadcasts a change as
    /// [`Message::NativeOutputInventory`] (empty revokes it). Nested
    /// sessions always set an empty inventory.
    pub fn set_native_outputs(&mut self, outputs: Vec<tuna_output::NativeOutputInfo>) {
        self.native_outputs = outputs;
    }

    /// Refresh what the on-screen keyboard follows (#349); the next
    /// [`poll`](Self::poll) broadcasts a change. `panel` queues one
    /// input-panel request, replacing an undelivered one as mutter's
    /// later `set_input_panel_state` does; it is dropped if focus is gone
    /// by then.
    pub fn set_on_screen_keyboard(
        &mut self,
        focus: Option<tuna_shell_control::TextFieldFocus>,
        panel: Option<InputPanel>,
        touch_auto: bool,
    ) {
        self.osk.focus = focus;
        self.osk.touch_auto = touch_auto;
        self.osk.panel = panel.or(self.osk.panel).filter(|_| focus.is_some());
    }

    /// Refresh the on-screen keyboard's Shift decision for the focused
    /// field at `revision` (#1201); the next [`poll`](Self::poll) sends
    /// it once per revision, and a `None` only to clear a decision.
    pub fn set_osk_auto_shift(&mut self, revision: u64, shift: Option<bool>) {
        self.osk_shift = (revision, shift);
    }

    /// Refresh mutter's seat touch-mode (#502); the next
    /// [`poll`](Self::poll) broadcasts a change.
    pub fn set_seat_touch_mode(&mut self, touch_mode: bool) {
        self.touch_mode = touch_mode;
    }

    /// Refresh whether a window reaches the GTK top bar; the next
    /// [`poll`](Self::poll) broadcasts a change.
    pub fn set_window_near_panel(&mut self, near: bool) {
        self.panel_near = near;
    }

    /// Refresh where scroll mode's view is in the strip; the next
    /// [`poll`](Self::poll) broadcasts a change.
    pub fn set_strip_view(&mut self, view: Option<tuna_shell_control::StripView>) {
        self.strip_view = view;
    }

    /// Refresh which windows come from a Flatpak or Snap; the next
    /// [`poll`](Self::poll) broadcasts a change.
    pub fn set_window_sandboxes(&mut self, windows: std::collections::BTreeMap<u64, String>) {
        self.sandboxes = windows;
    }

    /// The sandboxed windows a shell may see: like the snapshot's windows,
    /// none while locked.
    fn visible_sandboxes(&self) -> std::borrow::Cow<'_, std::collections::BTreeMap<u64, String>> {
        if self.locked.get() {
            Default::default()
        } else {
            std::borrow::Cow::Borrowed(&self.sandboxes)
        }
    }

    /// What the resize popup shows, for the state snapshot.
    pub fn resize_popup(&self) -> Option<&ResizePopup> {
        self.resize_popup.as_ref()
    }

    /// Refresh what the resize popup shows (#1946); the next
    /// [`poll`](Self::poll) broadcasts a change.
    pub fn set_resize_popup(&mut self, popup: Option<ResizePopup>) {
        self.resize_popup = popup;
    }

    /// Refresh the strip's minimap; the next [`poll`](Self::poll)
    /// broadcasts a change.
    pub fn set_strip_minimap(&mut self, map: Option<tuna_shell_control::StripMinimap>) {
        self.strip_minimap = map;
    }

    /// Refresh whether an overview window drag is running; the next
    /// [`poll`](Self::poll) broadcasts a change.
    pub fn set_overview_window_drag(&mut self, dragging: bool) {
        self.window_drag = dragging;
    }

    /// A push past the hidden dock's edge on `output` reveals it: the next
    /// [`poll`](Self::poll) tells the shell.
    pub fn push_dock_pressure(&mut self, output: String) {
        self.dock_pressure_queue.push(output);
    }

    /// Refresh which windows reach each dock surface, keyed by output;
    /// the next [`poll`](Self::poll) broadcasts each change, a dock gone
    /// from an output as nothing over it.
    pub fn set_dock_overlap(&mut self, docks: std::collections::BTreeMap<String, DockOverlap>) {
        self.docks = docks;
    }

    /// Refresh the scroll-mode strip (`None`: there is none); the next
    /// [`poll`](Self::poll) broadcasts a change.
    pub fn set_strip_layout(&mut self, layout: Option<tuna_shell_control::StripLayout>) {
        if *self.strip != layout {
            self.strip = std::rc::Rc::new(layout);
        }
    }

    /// The strip a shell may see: like the snapshot's windows, none while
    /// locked.
    fn visible_strip(&self) -> std::rc::Rc<Option<tuna_shell_control::StripLayout>> {
        if self.locked.get() {
            std::rc::Rc::default()
        } else {
            self.strip.clone()
        }
    }

    /// Refresh the flagged windows' attention flags; the next
    /// [`poll`](Self::poll) broadcasts each change, an unflagged or
    /// departed window as both off.
    pub fn set_window_attention(
        &mut self,
        attention: std::collections::BTreeMap<u64, (bool, bool)>,
    ) {
        self.attention = attention;
    }

    /// Refresh whether the lock screen is shown (the curtain landed on a
    /// locked session); the next [`poll`](Self::poll) broadcasts a change.
    pub fn set_lock_screen_shown(&mut self, shown: bool) {
        self.lock_shown = shown;
    }

    /// The clipboard or its history changed (#1556); the next
    /// [`poll`](Self::poll) broadcasts it.
    pub fn set_clipboard_history(
        &mut self,
        current: Option<tuna_shell_control::ClipItem>,
        items: Vec<tuna_shell_control::ClipItem>,
    ) {
        self.clipboard = (current, items);
        self.clipboard_sent = false;
    }

    /// A sensitive clipboard entry's text the shell asked to show; the
    /// next [`poll`](Self::poll) sends it once to every live session.
    pub fn push_clipboard_reveal(&mut self, id: u64, text: String) {
        self.clipboard_reveals.push((id, text));
    }

    /// Refresh the active remote access grants (#1162 F2); the next
    /// [`poll`](Self::poll) broadcasts a change, and every newcomer gets
    /// them right after the handshake.
    pub fn set_remote_access(&mut self, handles: Vec<tuna_shell_control::RemoteAccessHandle>) {
        self.remote_access = std::rc::Rc::new(handles);
    }

    /// Refresh what the switch-monitor popup reads (#1195); the next
    /// [`poll`](Self::poll) broadcasts a change.
    pub fn set_monitor_switch(&mut self, state: MonitorSwitchState) {
        self.monitor_switch = state;
    }

    /// Set the session environment (#59); the next [`poll`](Self::poll)
    /// broadcasts it when it differs from the last broadcast, and every
    /// newcomer gets it right after the handshake.
    /// Where the overview's previews sit and which one is hovered; sent
    /// to the shell when it changes (empty while the overview is closed).
    pub fn set_overview_previews(
        &mut self,
        previews: Vec<tuna_shell_control::PreviewInfo>,
        hovered: Option<u64>,
    ) {
        self.previews = (previews, hovered);
    }

    /// The previews and hovered preview last handed to the shell's chrome.
    pub fn overview_previews(&self) -> (&[tuna_shell_control::PreviewInfo], Option<u64>) {
        (&self.previews.0, self.previews.1)
    }

    /// Whether `origin`'s authentication result is still owed to a live,
    /// admitted, authenticated shell connection.
    pub fn origin_pending_live(&self, origin: crate::auth_owner::Origin) -> bool {
        self.sessions.iter().enumerate().any(|(i, session)| {
            session.connection_id == origin.connection
                && session.owes_auth(origin.request)
                && self.gate.admits(self.session_peers[i].as_ref(), our_uid())
                && (!self.auth_owner_configured
                    || self.auth_owner.is_some_and(|owner| {
                        session.auth_owner == Some(owner)
                            && PeerGate::Pid(owner.pid)
                                .admits(self.session_peers[i].as_ref(), our_uid())
                    }))
                && session.conn.peer_live()
        })
    }
    /// Answer a lock-screen authentication request (`Unlock` or
    /// `BeginVerification`): `Applied` when it unlocked the session,
    /// `Denied` when it did not.
    pub fn finish_unlock(&mut self, origin: crate::auth_owner::Origin, unlocked: bool) {
        let Some(index) = self
            .sessions
            .iter()
            .position(|s| s.connection_id == origin.connection && s.owes_auth(origin.request))
        else {
            return;
        };
        let session = &mut self.sessions[index];
        if session.unlock_pending == Some(origin.request) {
            session.unlock_pending = None;
        } else if session.web_login_pending == Some(origin.request) {
            session.web_login_pending = None;
        } else {
            session.fingerprint_pending = None;
        }
        let sent = session.conn.write_frame(&Message::CommandResult {
            id: origin.request,
            status: if unlocked {
                CommandStatus::Applied
            } else {
                CommandStatus::Denied {
                    reason: "authentication failed".to_owned(),
                }
            },
        });
        if sent.is_err() {
            self.sessions.swap_remove(index);
            self.session_peers.swap_remove(index);
        }
    }

    /// Whether the shell of `origin` knows the passkey (0.98).
    pub fn takes_passkey(&self, origin: crate::auth_owner::Origin) -> bool {
        self.speaks(origin, 98)
    }

    /// Whether the shell of `origin` knows SSSD's smart card (0.103).
    pub fn takes_sssd_smartcard(&self, origin: crate::auth_owner::Origin) -> bool {
        self.speaks(origin, 103)
    }

    /// Whether the shell of `origin` speaks at least 0.`minor`.
    fn speaks(&self, origin: crate::auth_owner::Origin, minor: u16) -> bool {
        self.sessions
            .iter()
            .any(|s| s.connection_id == origin.connection && s.peer_minor >= minor)
    }

    /// Relay one conversation step to the connection that owns `origin`,
    /// only while that request is still owed to a live admitted shell.
    /// A write failure drops that connection, which ends its conversation.
    pub fn send_auth_event(
        &mut self,
        origin: crate::auth_owner::Origin,
        service: tuna_shell_control::AuthService,
        event: tuna_shell_control::AuthEvent,
    ) -> bool {
        if !self.origin_pending_live(origin) {
            return false;
        }
        let Some(index) = self
            .sessions
            .iter()
            .position(|s| s.connection_id == origin.connection)
        else {
            return false;
        };
        // An older shell cannot decode the choice list or web login: its
        // conversation is cancelled like one whose shell went away. (The
        // runtime asks `takes_passkey` and `takes_sssd_smartcard` before it
        // sends one of those.)
        let since = match (service, &event) {
            (tuna_shell_control::AuthService::SssdSmartcard, _)
            | (_, tuna_shell_control::AuthEvent::SssdSmartcard { .. }) => 103,
            (tuna_shell_control::AuthService::Passkey, _)
            | (_, tuna_shell_control::AuthEvent::Passkey { .. }) => 98,
            (tuna_shell_control::AuthService::WebLogin, _)
            | (_, tuna_shell_control::AuthEvent::WebLogin { .. }) => 92,
            (_, tuna_shell_control::AuthEvent::ChoiceQuery { .. }) => 88,
            _ => 44,
        };
        if self.sessions[index].peer_minor < since {
            return false;
        }
        let sent = self.sessions[index].conn.write_frame(&Message::AuthEvent {
            request: origin.request,
            service,
            event,
        });
        if sent.is_err() {
            self.sessions.swap_remove(index);
            self.session_peers.swap_remove(index);
            return false;
        }
        true
    }

    pub fn set_environment(&mut self, mut vars: Vec<(String, String)>) {
        vars.sort();
        self.environment = vars;
    }

    /// Whether the session is locked (compositor-owned flag).
    pub fn is_locked(&self) -> bool {
        self.locked.get()
    }

    /// Whether the lock screen is currently allowed by policy (#357).
    pub fn lock_screen_allowed(&self) -> bool {
        self.lockdown.lock_screen_allowed()
    }

    /// Replace the hub's lockdown policy and push it onto every live
    /// session; newcomers clone it at accept. Tests inject a
    /// restrictive policy to prove the lock paths deny under it.
    pub fn set_lockdown_policy(&mut self, policy: LockdownPolicy) {
        self.lockdown = policy;
        for session in &mut self.sessions {
            session.set_lockdown_policy(policy);
        }
    }

    /// Apply a live read of `disable-lock-screen` (#357): the hub's policy
    /// and every session's follow it, the other keys keep their values.
    /// The runtime calls this with each value its settings watch delivers
    /// (`lockdown_settings`); an unreadable key delivers nothing, so the
    /// cached policy holds and never resets. The shell enforces its own
    /// surface immediately, so this backstop fails safe.
    pub fn set_lock_screen_disabled(&mut self, disabled: bool) {
        self.set_lockdown_policy(LockdownPolicy {
            disable_lock_screen: disabled,
            ..self.lockdown
        });
    }

    /// The hub's lockdown policy, as its sessions hold it.
    pub fn lockdown_policy(&self) -> LockdownPolicy {
        self.lockdown
    }

    /// The pads a `RequestPadOsd` may name: id and device node.
    pub fn set_pad_targets(&mut self, pads: Vec<(u32, String)>) {
        if *self.pad_targets != pads {
            self.pad_targets = std::rc::Rc::new(pads);
        }
    }

    /// Whether a connected shell renders the 0.45 tablet OSDs.
    pub fn pad_osd_capable(&self) -> bool {
        self.sessions.iter().any(|s| s.peer_minor >= 45)
    }

    /// Set the session-lock flag; the next [`poll`](Self::poll) carries
    /// it to every live session as a (possibly content-stripped)
    /// [`Message::Snapshot`]. Idempotent. Unlock clears through session
    /// auth (see [`crate::unlock`]), never through this path from the
    /// shell.
    pub fn set_locked(&self, locked: bool) {
        self.locked.set(locked);
    }

    /// Send a compositor-to-shell message (window menu, workspace popup)
    /// on the next poll.
    pub fn set_pointer_output(&mut self, name: Option<String>) {
        if self.pointer_output != name {
            self.pointer_output = name.clone();
            self.queue_message(Message::PointerOutput { name });
        }
    }

    /// Tell the shell the layout an XKB group toggle locked (wire 0.96;
    /// older peers receive nothing). Written at once, not queued: the next
    /// poll answers commands before it flushes the queue, and a report
    /// written after the result of a `SetInputSource` it predates would
    /// make the shell adopt the layout that command replaced.
    pub fn send_input_source_changed(&mut self, index: u32) {
        for session in &mut self.sessions {
            let _ = session.send_input_source_changed(index);
        }
    }

    /// Hold a named feature's payload as state: each shell that lists `F`
    /// gets it when it changes, and a newcomer as soon as its feature list
    /// arrives, which is after its first snapshot. An older shell gets
    /// nothing. The hub does not look into it: while the session is locked,
    /// the caller sets a value without window content.
    pub fn set_feature_state<F: Feature>(&mut self, value: &F) -> Result<(), DecodeError> {
        self.feature_states
            .insert(F::NAME, features::encode(value)?);
        Ok(())
    }

    /// The dimmed overview preview, if any, as the shell's state
    /// (`overview_preview_opacities`): encoded only when it changes.
    pub fn set_overview_preview_opacity(&mut self, dimmed: Option<(u64, u8)>) {
        let value = OverviewPreviewOpacities {
            previews: dimmed.into_iter().collect(),
        };
        if value != self.preview_opacities && self.set_feature_state(&value).is_ok() {
            self.preview_opacities = value;
        }
    }

    /// Whether the user added a passkey on this computer, as the shell's
    /// state (`local_passkey`).
    pub fn set_local_passkey(&mut self, available: bool) {
        let value = features::local_passkey::LocalPasskey { available };
        if value != self.local_passkey && self.set_feature_state(&value).is_ok() {
            self.local_passkey = value;
        }
    }

    /// The floating layer's windows as the shell's state
    /// (`floating_windows`): encoded only when they change.
    pub fn set_floating_windows(&mut self, value: FloatingWindows) {
        if value != self.floating_windows && self.set_feature_state(&value).is_ok() {
            self.floating_windows = value;
        }
    }

    /// What [`ControlHub::set_overview_preview_opacity`] last held.
    pub fn overview_preview_opacities(&self) -> &OverviewPreviewOpacities {
        &self.preview_opacities
    }

    /// The overview preview gliding back to its slot, if any, as the
    /// shell's state (`overview_preview_glide`): encoded only when it
    /// changes. One the wire refuses counts as none.
    pub fn set_overview_preview_glide(&mut self, glide: Option<PreviewGlide>) {
        let value = OverviewPreviewGlide { glide };
        let value = if value.is_valid() {
            value
        } else {
            OverviewPreviewGlide::default()
        };
        if value != self.preview_glide && self.set_feature_state(&value).is_ok() {
            self.preview_glide = value;
        }
    }

    /// What [`ControlHub::set_overview_preview_glide`] last held.
    pub fn overview_preview_glide(&self) -> Option<PreviewGlide> {
        self.preview_glide.glide
    }

    /// Send a named feature's payload once, to each shell that lists `F`
    /// now: an event, which a newcomer does not get.
    pub fn send_feature<F: Feature>(&mut self, value: &F) -> Result<(), DecodeError> {
        let body = features::encode(value)?;
        for session in &mut self.sessions {
            let _ = session.send_feature_body(F::NAME, &body);
        }
        Ok(())
    }

    /// Send a named feature's payload once, as [`ControlHub::send_feature`]
    /// does, and say whether at least one shell that lists `F` got it.
    pub fn send_feature_if_supported<F: Feature>(
        &mut self,
        value: &F,
    ) -> Result<bool, DecodeError> {
        let body = features::encode(value)?;
        let mut sent = false;
        for session in &mut self.sessions {
            sent |= session.send_feature_body(F::NAME, &body).unwrap_or(false);
        }
        Ok(sent)
    }

    /// Act on the shell's commands of the named feature `F` with `handler`,
    /// which gets the validated payload and whether the session is locked.
    /// Without a handler the shell is answered `UnknownCommand`; a payload
    /// that does not validate is denied before it reaches `handler`.
    pub fn on_feature<F: Feature>(&mut self, handler: impl Fn(F, bool) -> CommandStatus + 'static) {
        let handler = move |body: &FeatureBody, locked| match features::decode::<F>(body) {
            Ok(value) => handler(value, locked),
            Err(_) => CommandStatus::Denied {
                reason: format!("invalid {} payload", F::NAME),
            },
        };
        self.feature_handlers
            .borrow_mut()
            .insert(F::NAME, std::rc::Rc::new(handler));
    }

    pub fn queue_message(&mut self, message: Message) {
        match &message {
            Message::ShowCloseDialog { window, .. } => {
                self.close_dialogs.insert(*window, message.clone());
            }
            Message::HideCloseDialog { window } => {
                self.close_dialogs.remove(window);
            }
            _ => {}
        }
        self.menu_queue.push(message);
    }

    /// Tell the shell how GNOME's bottom-edge OSK drag goes (wire 0.61;
    /// older peers receive nothing).
    pub fn queue_osk_gesture(&mut self, phase: tuna_shell_control::OskGesturePhase) {
        self.queue_message(Message::OskGesture { phase });
    }

    /// Report a grabbed accelerator's press to the shell on the next poll.
    pub fn queue_accelerator(&mut self, action: u32, time: u32, mode: u32) {
        self.queue_accelerator_event((action, time, mode, false));
    }

    /// Report a `GRAB_TRIGGER_RELEASE` grab's release on the next poll.
    pub fn queue_accelerator_deactivated(&mut self, action: u32, time: u32, mode: u32) {
        self.queue_accelerator_event((action, time, mode, true));
    }

    fn queue_accelerator_event(&mut self, event: (u32, u32, u32, bool)) {
        for session in &mut self.sessions {
            session.accelerator_events.push(event);
        }
    }

    /// Drop queued presses and releases that the shell has not been
    /// sent yet (a lock boundary invalidates them).
    pub fn cancel_pending_accelerators(&mut self) {
        for session in &mut self.sessions {
            session.accelerator_events.clear();
        }
    }

    /// Queue one Alt-Tab drive event; the next [`poll`](Self::poll)
    /// broadcasts it to every live session as [`Message::Switcher`].
    pub fn queue_switcher(&mut self, action: SwitcherAction) {
        self.switcher_queue.push(action);
    }

    /// Drain one session's applied close requests (called by
    /// [`ControlHub::poll`]).
    fn take_closed(session: &mut Session<'_>) -> Vec<u64> {
        std::mem::take(&mut session.closed)
    }

    pub(crate) fn readiness_source(
        &self,
    ) -> std::io::Result<calloop::generic::Generic<std::os::fd::OwnedFd>> {
        self.readiness.source()
    }

    /// One nonblocking round: accept waiting peers, advance pending
    /// handshakes, catch live sessions up, and apply one command frame
    /// per session. Returns the model ids of windows the shell activated
    /// this round (for Wayland-side focus) and asked to close (for the
    /// polite client close), so the runtime can apply both.
    pub fn poll(&mut self, model: &mut StateModel) -> PollOutcome {
        let locked_before = self.locked.get();
        let uid = our_uid();
        let mut received = false;
        while let Ok((stream, _)) = self.listener.accept() {
            received = true;
            let cred = peer_cred(&stream);
            if !self.gate.admits(cred.as_ref(), uid) || self.pending_count() >= MAX_PENDING_PEERS {
                // Dropping the stream closes it: the peer sees EOF
                // before any state crosses the socket.
                self.refused += 1;
                continue;
            }
            if stream.set_nonblocking(true).is_err() || self.readiness.add(&stream).is_err() {
                self.refused += 1;
                continue;
            }
            self.fresh.push(stream);
            self.fresh_peers.push(cred);
        }
        // Tokens expire: reissue every window's before the shell's go
        // stale. Windows that did not change send no delta in between.
        if self.tokens_reissued.elapsed() >= TOKEN_REISSUE {
            model.reissue(None);
            self.tokens_reissued = std::time::Instant::now();
        }
        // A narrowed gate evicts sessions it no longer admits.
        let mut i = 0;
        while i < self.sessions.len() {
            if self.gate.admits(self.session_peers[i].as_ref(), uid) {
                i += 1;
            } else {
                self.sessions.swap_remove(i);
                self.session_peers.swap_remove(i);
            }
        }
        received |= !self.pending.is_empty();
        self.advance_pending(model);
        self.pending = std::mem::take(&mut self.fresh);
        self.pending_peers = std::mem::take(&mut self.fresh_peers);
        let mut outcome = PollOutcome::default();
        let mut i = 0;
        while i < self.sessions.len() {
            let alive = {
                let session = &mut self.sessions[i];
                let before = model.focused();
                let workspace_before = model.active_workspace();
                let deltas_ok = session.emit_deltas(model).is_ok();
                session.pad_targets = self.pad_targets.clone();
                session.remote_access = self.remote_access.clone();
                session.strip = self.strip.clone();
                let cmd_ok = match session.handle_next(model) {
                    Ok(Handled::Features) => {
                        received = true;
                        // The state a newcomer is owed, now that its list
                        // is here (best-effort, as in `advance_pending`).
                        for (name, body) in &self.feature_states {
                            let _ = session.send_feature_body(name, body);
                        }
                        true
                    }
                    Ok(_) => {
                        received = true;
                        true
                    }
                    Err(ControlError::WouldBlock) => true,
                    Err(_) => false,
                };
                if deltas_ok && cmd_ok {
                    let mut reply_ok = true;
                    if model.active_workspace() != workspace_before {
                        // FocusWorkspace changes the model directly; preserve
                        // every departed slot so rapid commands cannot be
                        // compacted into a snap-back.
                        outcome.departed_workspaces.push(workspace_before);
                    }
                    if model.focused() != before {
                        outcome.activated.extend(model.focused());
                    }
                    outcome.closed.extend(Self::take_closed(session));
                    if let Some(ms) = session.take_idle_timeout() {
                        outcome.idle_timeout = Some(ms);
                    }
                    if let Some(locked) = session.take_parental_lock() {
                        outcome.parental_lock = Some(locked);
                    }
                    if let Some(list) = session.take_accelerators() {
                        outcome.accelerators = Some(list);
                    }
                    outcome.window_actions.extend(session.take_window_actions());
                    outcome.strip_actions.append(&mut session.strip_actions);
                    outcome
                        .shortcut_consent
                        .extend(std::mem::take(&mut session.shortcut_consent));
                    outcome
                        .display_change
                        .extend(std::mem::take(&mut session.display_change));
                    outcome
                        .switch_monitor
                        .extend(std::mem::take(&mut session.switch_monitor));
                    outcome.rotate_monitor += std::mem::take(&mut session.rotate_monitor);
                    outcome.power_off_monitors |= std::mem::take(&mut session.power_off_monitors);
                    outcome
                        .pad_osd_requests
                        .extend(std::mem::take(&mut session.pad_osd_requests));
                    outcome
                        .pad_osd_closed
                        .extend(std::mem::take(&mut session.pad_osd_closed));
                    outcome.close_menu_unanimated |=
                        std::mem::take(&mut session.close_menu_unanimated);
                    outcome.wake_up_screen |= session.take_wake_up_screen();
                    outcome
                        .close_dialog_responses
                        .extend(std::mem::take(&mut session.close_dialog_responses));
                    outcome
                        .startup_sequences
                        .extend(std::mem::take(&mut session.startup_sequences));
                    outcome
                        .remote_access_stops
                        .extend(std::mem::take(&mut session.remote_access_stops));
                    outcome
                        .input_source_switches
                        .extend(std::mem::take(&mut session.input_source_switches));
                    outcome
                        .input_sources
                        .extend(std::mem::take(&mut session.input_sources));
                    if let Some(thumbnails) = session.switcher_thumbnails.take() {
                        self.switcher_thumbnails_owner =
                            (!thumbnails.is_empty()).then_some(session.connection_id);
                        outcome.switcher_thumbnails = Some(thumbnails);
                    }
                    if let Some(keys) = session.switcher_keys.take() {
                        outcome.switcher_keys = Some(keys);
                    }
                    if let Some(active) = session.overview_search.take() {
                        outcome.overview_search = Some(active);
                    }
                    if let Some(active) = session.overview_app_grid.take() {
                        outcome.overview_app_grid = Some(active);
                    }
                    if let Some(request) = session.unlock_request.take() {
                        let (request, password) = request;
                        let origin = crate::auth_owner::Origin {
                            connection: session.connection_id,
                            request,
                        };
                        if outcome.unlock.is_none() {
                            outcome.unlock = Some((origin, password));
                        } else {
                            session.unlock_pending = None;
                            reply_ok = session
                                .conn
                                .write_frame(&Message::CommandResult {
                                    id: request,
                                    status: CommandStatus::Denied {
                                        reason: "authentication failed".into(),
                                    },
                                })
                                .is_ok();
                        }
                    }
                    for (request, service) in std::mem::take(&mut session.auth_begin) {
                        outcome.auth_begin.push((
                            crate::auth_owner::Origin {
                                connection: session.connection_id,
                                request,
                            },
                            service,
                        ));
                    }
                    for (service, sequence, answer) in std::mem::take(&mut session.auth_answers) {
                        outcome.auth_answers.push((
                            session.connection_id,
                            service,
                            sequence,
                            answer,
                        ));
                    }
                    if std::mem::take(&mut session.auth_cancel) {
                        outcome.auth_cancel.push(session.connection_id);
                    }
                    if let Some(geometries) = session.icon_geometries.take() {
                        outcome.icon_geometries = Some(geometries);
                    }
                    if let Some(effects) = session.wellbeing_effects.take() {
                        outcome.wellbeing_effects = Some(effects);
                    }
                    if let Some(policy) = session.blur_windows.take() {
                        outcome.blur_windows = Some(policy);
                    }
                    if let Some(style) = session.blur_style.take() {
                        outcome.blur_style = Some(style);
                    }
                    if let Some(edge) = session.take_workspace_edge() {
                        outcome.workspace_edge = Some(edge);
                    }
                    outcome.strip_column_steps = outcome
                        .strip_column_steps
                        .saturating_add(session.take_strip_column_steps());
                    if let Some(effects) = session.blur_effects.take() {
                        outcome.blur_effects = Some(effects);
                    }
                    outcome
                        .blur_part_styles
                        .append(&mut session.blur_part_styles);
                    if let Some(blur) = session.overview_blur.take() {
                        outcome.overview_blur = Some(blur);
                    }
                    if let Some(blur) = session.lock_blur.take() {
                        outcome.lock_blur = Some(blur);
                    }
                    if let Some(threshold) = session.dock_pressure.take() {
                        outcome.dock_pressure = Some(threshold);
                    }
                    if let Some(bounds) = session.activities_bounds.take() {
                        outcome.activities_bounds = Some(bounds);
                    }
                    if let Some(settings) = session.clipboard_settings.take() {
                        outcome.clipboard_settings = Some(settings);
                    }
                    if let Some(clients) = session.clipboard_clients.take() {
                        outcome.clipboard_clients = Some(clients);
                    }
                    outcome
                        .clipboard_consent
                        .extend(std::mem::take(&mut session.clipboard_consent));
                    outcome
                        .clipboard_actions
                        .append(&mut session.clipboard_actions);
                    if let Some(settings) = session.input_settings.take() {
                        outcome.input_settings = Some(settings);
                    }
                    if let Some(pos) = session.screenshot_pointer.take() {
                        outcome.screenshot_pointer = Some(pos);
                    }
                    if let Some(enabled) = session.screen_reader.take() {
                        outcome.screen_reader = Some(enabled);
                    }
                    if let Some(click) = session.dwell_click.take() {
                        outcome.dwell_click = Some(click);
                    }
                    outcome
                        .osk_inputs
                        .extend(std::mem::take(&mut session.osk_inputs));
                    reply_ok
                } else {
                    false
                }
            };
            if alive {
                i += 1;
            } else {
                received = true;
                self.sessions.swap_remove(i);
                self.session_peers.swap_remove(i);
            }
        }
        // The thumbnails' shell disconnected, crashed or was replaced
        // (a narrowed gate evicts the old one) while they were drawn:
        // nobody is left to fade them out.
        if let Some(owner) = self.switcher_thumbnails_owner {
            if !self.sessions.iter().any(|s| s.connection_id == owner) {
                self.switcher_thumbnails_owner = None;
                outcome.switcher_thumbnails = Some(Vec::new());
            }
        }
        // A Lock command changes the logical lock before Runtime::engage_lock
        // runs. Do not broadcast pre-lock presses or releases in that gap.
        if !locked_before && self.locked.get() {
            self.cancel_pending_accelerators();
        }
        self.broadcast();
        outcome.received = received;
        outcome
    }

    /// Send what the runtime queued or changed since the last
    /// [`poll`](Self::poll) without reading commands: model deltas, the
    /// lock flag, and every pending broadcast. The runtime calls this at
    /// the end of each loop iteration so nothing waits for the next wake.
    pub fn flush(&mut self, model: &StateModel) {
        let mut i = 0;
        while i < self.sessions.len() {
            if self.sessions[i].emit_deltas(model).is_ok() {
                i += 1;
            } else {
                self.sessions.swap_remove(i);
                self.session_peers.swap_remove(i);
            }
        }
        self.broadcast();
    }

    fn broadcast(&mut self) {
        // Broadcast overview flips (002 R1): best-effort per session,
        // staying dirty until every live session holds the intent.
        if self.overview.get() != self.overview_sent {
            let open = self.overview.get();
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_overview(open).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.overview_sent = open;
            }
        }
        // Broadcast the output inventory (multi-monitor): best-effort
        // per session like overview, staying dirty until every live
        // session holds it.
        if self.environment != self.environment_sent {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_environment(&self.environment).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.environment_sent = self.environment.clone();
            }
        }
        if self.previews != self.previews_sent {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session
                    .send_overview_previews(&self.previews.0, self.previews.1)
                    .is_err()
                {
                    all_sent = false;
                }
            }
            if all_sent {
                self.previews_sent = self.previews.clone();
            }
        }
        if self.native_outputs != self.native_outputs_sent {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_native_outputs(&self.native_outputs).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.native_outputs_sent = self.native_outputs.clone();
            }
        }
        if self.osk_sent != Some(self.osk) {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_on_screen_keyboard(self.osk).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                // The input-panel request is an edge: sent once.
                self.osk.panel = None;
                self.osk_sent = Some(self.osk);
            }
        }
        // After the update it belongs to; each revision once, and no
        // decision twice in a row.
        if self.osk_shift != self.osk_shift_sent {
            let mut all_sent = true;
            if self.osk_shift.1.is_some() || self.osk_shift_sent.1.is_some() {
                for session in &mut self.sessions {
                    if session.send_osk_auto_shift(self.osk_shift.1).is_err() {
                        all_sent = false;
                    }
                }
            }
            if all_sent {
                self.osk_shift_sent = self.osk_shift;
            }
        }
        if self.touch_mode_sent != Some(self.touch_mode) {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_seat_touch_mode(self.touch_mode).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.touch_mode_sent = Some(self.touch_mode);
            }
        }
        if self.panel_near_sent != Some(self.panel_near) {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_window_near_panel(self.panel_near).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.panel_near_sent = Some(self.panel_near);
            }
        }
        if self.strip_view_sent != self.strip_view {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_strip_view(self.strip_view).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.strip_view_sent = self.strip_view;
            }
        }
        if self.sandboxes_sent != *self.visible_sandboxes() {
            let sandboxes = self.visible_sandboxes().into_owned();
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_window_sandboxes(&sandboxes).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.sandboxes_sent = sandboxes;
            }
        }
        if self.resize_popup_sent != self.resize_popup {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_resize_popup(&self.resize_popup).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.resize_popup_sent = self.resize_popup.clone();
            }
        }
        if self.strip_minimap_sent != self.strip_minimap {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session
                    .send_strip_minimap(self.strip_minimap.as_ref())
                    .is_err()
                {
                    all_sent = false;
                }
            }
            if all_sent {
                self.strip_minimap_sent = self.strip_minimap.clone();
            }
        }
        if self.window_drag_sent != self.window_drag {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_overview_window_drag(self.window_drag).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.window_drag_sent = self.window_drag;
            }
        }
        if self.docks != self.docks_sent {
            let changed: Vec<(String, DockOverlap)> = self
                .docks
                .keys()
                .chain(self.docks_sent.keys())
                .cloned()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .filter_map(|output| {
                    let now = self.docks.get(&output).copied().unwrap_or_default();
                    let sent = self.docks_sent.get(&output).copied().unwrap_or_default();
                    (now != sent).then_some((output, now))
                })
                .collect();
            let mut all_sent = true;
            for session in &mut self.sessions {
                for (output, overlap) in &changed {
                    if session.send_dock_overlap(output, *overlap).is_err() {
                        all_sent = false;
                    }
                }
            }
            if all_sent {
                self.docks_sent = self.docks.clone();
            }
        }
        let strip = self.visible_strip();
        if strip != self.strip_sent {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_strip_layout(&strip).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.strip_sent = strip;
            }
        }
        if self.attention != self.attention_sent {
            let changed: Vec<(u64, (bool, bool))> = self
                .attention
                .keys()
                .chain(self.attention_sent.keys())
                .copied()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .filter_map(|id| {
                    let now = self.attention.get(&id).copied().unwrap_or_default();
                    let sent = self.attention_sent.get(&id).copied().unwrap_or_default();
                    (now != sent).then_some((id, now))
                })
                .collect();
            let mut all_sent = true;
            for session in &mut self.sessions {
                for (id, flags) in &changed {
                    if session.send_window_attention(*id, *flags).is_err() {
                        all_sent = false;
                    }
                }
            }
            if all_sent {
                self.attention_sent = self.attention.clone();
            }
        }
        if !self.clipboard_sent {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session
                    .send_clipboard_history(&self.clipboard.0, &self.clipboard.1)
                    .is_err()
                {
                    all_sent = false;
                }
            }
            self.clipboard_sent = all_sent;
        }
        // Shown once, never retried: a reveal the shell missed is asked
        // for again.
        for (id, text) in std::mem::take(&mut self.clipboard_reveals) {
            for session in &mut self.sessions {
                let _ = session.send_clipboard_revealed(id, &text);
            }
        }
        if self.lock_shown_sent != Some(self.lock_shown) {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_lock_screen_shown(self.lock_shown).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.lock_shown_sent = Some(self.lock_shown);
            }
        }
        if self.remote_access != self.remote_access_sent {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_remote_access(&self.remote_access).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.remote_access_sent = self.remote_access.clone();
            }
        }
        if self.monitor_switch_sent != Some(self.monitor_switch) {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_monitor_switch(self.monitor_switch).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.monitor_switch_sent = Some(self.monitor_switch);
            }
        }
        if self.outputs != self.outputs_sent {
            let mut all_sent = true;
            for session in &mut self.sessions {
                if session.send_outputs(&self.outputs).is_err() {
                    all_sent = false;
                }
            }
            if all_sent {
                self.outputs_sent = self.outputs.clone();
            }
        }
        // Broadcast switcher drive events (002 workspaces): each queued
        // action goes to every live session exactly once; actions that
        // miss a session stay queued for the next poll.
        for output in std::mem::take(&mut self.dock_pressure_queue) {
            for session in &mut self.sessions {
                let _ = session.send_dock_pressure(&output);
            }
        }
        if !self.switcher_queue.is_empty() {
            let pending = std::mem::take(&mut self.switcher_queue);
            let mut unsent = Vec::with_capacity(pending.len());
            for action in pending {
                let mut all_sent = true;
                for session in &mut self.sessions {
                    if session.send_switcher(action).is_err() {
                        all_sent = false;
                    }
                }
                if !all_sent {
                    unsent.push(action);
                }
            }
            self.switcher_queue = unsent;
        }
        // Accelerator presses go to every live session once (the shell
        // signals the grabbing D-Bus caller).
        for session in &mut self.sessions {
            let _ = session.send_accelerator_events();
        }
        if self.feature_states != self.feature_states_sent {
            let mut all_sent = true;
            for (name, body) in &self.feature_states {
                if self.feature_states_sent.get(name) == Some(body) {
                    continue;
                }
                for session in &mut self.sessions {
                    all_sent &= session.send_feature_body(name, body).is_ok();
                }
            }
            if all_sent {
                self.feature_states_sent = self.feature_states.clone();
            }
        }
        for menu in std::mem::take(&mut self.menu_queue) {
            for session in &mut self.sessions {
                let _ = session.send_window_menu(&menu);
            }
        }
    }

    /// Try each aged peer's handshake once. Peers were accepted a full
    /// round ago, so a well-behaved peer's `Hello` is already waiting; a
    /// still-silent peer is dropped and must reconnect. One attempt per
    /// connection (`ControlConn` owns its stream, so a half-open
    /// handshake cannot be resumed) keeps silent peers from pinning slots.
    fn advance_pending(&mut self, model: &StateModel) {
        let pending = std::mem::take(&mut self.pending);
        let peers = std::mem::take(&mut self.pending_peers);
        let uid = our_uid();
        for (stream, peer) in pending.into_iter().zip(peers) {
            // The gate may have narrowed since accept (shell restart).
            if !self.gate.admits(peer.as_ref(), uid) {
                self.refused += 1;
                continue;
            }
            let conn = match ControlConn::new(stream) {
                Ok(conn) => conn,
                Err(_) => continue,
            };
            let validate = self.store.clone().validator(self.seat.clone());
            let validator =
                move |token: &ActivationToken, app_id: Option<&str>| validate(&token.0, app_id);
            let minter = std::rc::Rc::new(self.store.clone().minter(self.seat.clone()));
            let overview = self.overview.clone();
            let locked = self.locked.clone();
            let open = overview.get();
            let Some(connection_id) = self.next_connection else {
                self.refused += 1;
                continue;
            };
            // Reserve before handshake, so failed admissions cannot reuse an ID.
            self.next_connection = connection_id.checked_add(1);
            if let Ok(mut session) =
                Session::handshake_with(conn, model, validator, minter, overview, locked)
            {
                // Newcomers join the hub's live lockdown policy (#357).
                session.set_lockdown_policy(self.lockdown);
                session.feature_handlers = self.feature_handlers.clone();
                // Newcomers join mid-state: tell them the intent and the
                // inventory now (best-effort; the poll broadcast covers
                // the rest). An empty inventory means unknown — never
                // send it; the shell keeps its legacy surfaces until a
                // real one arrives.
                let _ = session.send_overview(open);
                // A newcomer holds no native authority yet, so there is
                // nothing for an empty inventory to revoke.
                if !self.native_outputs.is_empty() {
                    let _ = session.send_native_outputs(&self.native_outputs);
                }
                if !self.outputs.is_empty() {
                    let _ = session.send_outputs(&self.outputs);
                }
                if !self.environment.is_empty() {
                    let _ = session.send_environment(&self.environment);
                    let _ = session.send_overview_previews(&self.previews.0, self.previews.1);
                }
                let osk = OskBroadcast {
                    panel: None,
                    ..self.osk
                };
                if osk != OskBroadcast::default() {
                    let _ = session.send_on_screen_keyboard(osk);
                }
                if self.osk_shift.1.is_some() {
                    let _ = session.send_osk_auto_shift(self.osk_shift.1);
                }
                if self.touch_mode {
                    let _ = session.send_seat_touch_mode(true);
                }
                if self.panel_near {
                    let _ = session.send_window_near_panel(true);
                }
                if self.strip_view.is_some() {
                    let _ = session.send_strip_view(self.strip_view);
                }
                let sandboxes = self.visible_sandboxes();
                if !sandboxes.is_empty() {
                    let _ = session.send_window_sandboxes(&sandboxes);
                }
                if self.resize_popup.is_some() {
                    let _ = session.send_resize_popup(&self.resize_popup);
                }
                if self.strip_minimap.is_some() {
                    let _ = session.send_strip_minimap(self.strip_minimap.as_ref());
                }
                if self.window_drag {
                    let _ = session.send_overview_window_drag(true);
                }
                for (id, flags) in &self.attention {
                    let _ = session.send_window_attention(*id, *flags);
                }
                for (output, overlap) in &self.docks {
                    if *overlap != DockOverlap::default() {
                        let _ = session.send_dock_overlap(output, *overlap);
                    }
                }
                let strip = self.visible_strip();
                if strip.is_some() {
                    let _ = session.send_strip_layout(&strip);
                }
                if self.lock_shown {
                    let _ = session.send_lock_screen_shown(true);
                }
                if !self.remote_access.is_empty() {
                    let _ = session.send_remote_access(&self.remote_access);
                }
                if self.clipboard.0.is_some() || !self.clipboard.1.is_empty() {
                    let _ = session.send_clipboard_history(&self.clipboard.0, &self.clipboard.1);
                }
                if self.monitor_switch != MonitorSwitchState::default() {
                    let _ = session.send_monitor_switch(self.monitor_switch);
                }
                if self.pointer_output.is_some() {
                    let _ = session.send_window_menu(&Message::PointerOutput {
                        name: self.pointer_output.clone(),
                    });
                }
                for shown in self.close_dialogs.values() {
                    let _ = session.send_window_menu(shown);
                }
                session.connection_id = connection_id;
                session.auth_owner = self.auth_owner;
                self.sessions.push(session);
                self.session_peers.push(peer);
            }
        }
    }
}

impl Drop for ControlHub {
    /// Best-effort socket cleanup; a stale file would block the next bind
    /// (which also removes it first).
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    use tuna_shell_control::MAX_FRAME_BYTES;

    #[test]
    fn buffered_complete_frames_require_continuation_but_partial_frames_wait_for_io() {
        let (stream, _peer) = UnixStream::pair().unwrap();
        let mut conn = ControlConn::new(stream).unwrap();
        conn.rbuf = vec![1, 0, 0];
        assert!(!conn.has_buffered_frame());
        conn.rbuf = vec![2, 0, 0, 0, 1];
        assert!(!conn.has_buffered_frame());
        conn.rbuf.push(2);
        assert!(conn.has_buffered_frame());
        conn.rbuf = (MAX_FRAME_BYTES as u32 + 1).to_le_bytes().to_vec();
        assert!(
            conn.has_buffered_frame(),
            "invalid buffered header must be rejected without another socket edge"
        );
    }
    #[test]
    fn a_password_that_was_read_does_not_stay_in_the_buffer() {
        let (receiver, mut sender) = UnixStream::pair().unwrap();
        let mut conn = ControlConn::new(receiver).unwrap();
        let unlock = encode_frame(&Message::Command {
            id: 1,
            kind: CommandKind::Unlock {
                password: tuna_shell_control::Secret("hunter2-hunter2".into()),
            },
        });
        let idle = Message::Command {
            id: 2,
            kind: CommandKind::SetIdleTimeout { ms: 10 },
        };
        let bytes = [unlock.as_slice(), encode_frame(&idle).as_slice()].concat();
        sender.write_all(&bytes).unwrap();
        assert!(matches!(
            conn.read_frame().unwrap(),
            Message::Command { id: 1, .. }
        ));
        assert_eq!(conn.read_frame().unwrap(), idle);
        assert!(conn.rbuf.is_empty() && conn.rbuf.capacity() >= bytes.len());
        // SAFETY: these bytes are allocated, and the read above initialized them.
        let left = unsafe { std::slice::from_raw_parts(conn.rbuf.as_ptr(), bytes.len()) };
        assert!(left.iter().all(|byte| *byte == 0));
    }
    #[test]
    fn partial_buffer_and_unread_kernel_bytes_rewake_without_a_new_write() {
        use std::os::fd::AsRawFd;

        // A sibling test's fork would keep the closed socket's interest alive.
        if crate::control_readiness::tests::isolated(
            "control::readiness_tests::partial_buffer_and_unread_kernel_bytes_rewake_without_a_new_write",
        ) {
            return;
        }

        for old_edge in [true, false] {
            let (receiver, mut sender) = UnixStream::pair().unwrap();
            let mut conn = ControlConn::new(receiver).unwrap();
            let readiness = if old_edge {
                crate::control_readiness::ControlReadiness::old_edge_fixture(&conn.stream)
            } else {
                crate::control_readiness::ControlReadiness::new(&conn.stream)
            }
            .unwrap();
            let mut event_loop = calloop::EventLoop::<usize>::try_new().unwrap();
            event_loop
                .handle()
                .insert_source(readiness.source().unwrap(), |_, fd, wakes| {
                    crate::control_readiness::drain(fd).unwrap();
                    *wakes += 1;
                    Ok(calloop::PostAction::Continue)
                })
                .unwrap();
            let first = Message::Command {
                id: 1,
                kind: CommandKind::SetIdleTimeout { ms: 10 },
            };
            // A valid maximum-count session command with multi-byte postcard
            // integers spans the actual 8192-byte ControlConn read boundary.
            let second = Message::Command {
                id: 2,
                kind: CommandKind::SetAccelerators {
                    accelerators: vec![
                        tuna_shell_control::Accelerator {
                            action: u32::MAX,
                            keysym: u32::MAX,
                            mods: u32::MAX,
                            modes: u32::MAX,
                        };
                        tuna_shell_control::MAX_ACCELERATORS
                    ],
                },
            };
            let first_frame = encode_frame(&first);
            let second_frame = encode_frame(&second);
            assert!(second_frame.len() > 8192 && second_frame.len() < MAX_FRAME_BYTES);
            assert_eq!(decode_frame(&second_frame).unwrap(), second);
            let bytes = [first_frame.as_slice(), second_frame.as_slice()].concat();
            assert_eq!(
                sender.write(&bytes).unwrap(),
                bytes.len(),
                "one bounded socket write"
            );
            let mut wakes = 0;
            event_loop
                .dispatch(Some(Duration::from_secs(1)), &mut wakes)
                .unwrap();
            assert_eq!(wakes, 1);
            assert_eq!(conn.read_frame().unwrap(), first);
            assert_eq!(conn.rbuf.len(), 8192 - first_frame.len());
            assert!(
                !conn.has_buffered_frame(),
                "partial userspace frame does not request continuation"
            );
            let mut unread: libc::c_int = 0;
            assert_eq!(
                unsafe { libc::ioctl(conn.stream.as_raw_fd(), libc::FIONREAD, &mut unread) },
                0
            );
            assert!(
                unread > 0,
                "remaining bytes are already in the kernel, no future write needed"
            );

            // No sender write, external input, animation or runtime timer here.
            event_loop
                .dispatch(Some(Duration::ZERO), &mut wakes)
                .unwrap();
            assert_eq!(
                wakes,
                if old_edge { 1 } else { 2 },
                "old inner edge loses the wake; fixed inner level preserves it"
            );
            let before_close = wakes;
            assert_eq!(
                conn.read_frame().unwrap(),
                second,
                "frame bytes and decode unchanged"
            );
            assert!(matches!(conn.read_frame(), Err(ControlError::WouldBlock)));
            event_loop
                .dispatch(Some(Duration::ZERO), &mut wakes)
                .unwrap();
            assert_eq!(
                wakes, before_close,
                "fully drained idle socket must not spin"
            );

            drop(sender);
            event_loop
                .dispatch(Some(Duration::from_secs(1)), &mut wakes)
                .unwrap();
            assert_eq!(
                wakes,
                before_close + 1,
                "peer closure must wake the registered receiver"
            );
            assert!(matches!(
                conn.read_frame(),
                Err(ControlError::Unexpected(_))
            ));
            drop(conn);
            event_loop
                .dispatch(Some(Duration::ZERO), &mut wakes)
                .unwrap();
            assert_eq!(
                wakes,
                before_close + 1,
                "closed original socket must retire interest without a duplicate"
            );
        }
    }

    #[test]
    fn unsent_broadcast_names_its_field_and_holds_the_poll() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut hub = ControlHub::bind(
            dir.path().join("control.sock"),
            std::rc::Rc::new(TokenStore::new()),
            crate::SEAT_NAME,
        )
        .unwrap();
        let model = StateModel::new();
        assert_eq!(hub.first_owed(&model), None);
        assert_eq!(hub.next_poll(&model), None);
        hub.touch_mode = !hub.touch_mode;
        assert_eq!(hub.first_owed(&model), Some("touch_mode"));
        assert_eq!(hub.next_poll(&model), Some(RETRY));
    }

    #[test]
    fn hub_listener_hello_commands_and_peer_eviction_use_real_readiness() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.path().join("control.sock");
        let mut hub = ControlHub::bind(
            path.clone(),
            std::rc::Rc::new(TokenStore::new()),
            crate::SEAT_NAME,
        )
        .unwrap();
        let mut model = StateModel::new();
        let mut event_loop = calloop::EventLoop::<usize>::try_new().unwrap();
        event_loop
            .handle()
            .insert_source(hub.readiness_source().unwrap(), |_, fd, wakes| {
                crate::control_readiness::drain(fd).unwrap();
                *wakes += 1;
                Ok(calloop::PostAction::Continue)
            })
            .unwrap();
        let mut wakes = 0;
        let mut client = UnixStream::connect(&path).unwrap();
        event_loop
            .dispatch(Some(Duration::from_secs(1)), &mut wakes)
            .unwrap();
        assert_eq!(wakes, 1, "listener must wake before a periodic tick");
        hub.poll(&mut model);
        assert!(
            hub.next_poll(&model).is_some(),
            "accepted Hello phase needs a bounded continuation"
        );
        client
            .write_all(&encode_frame(&Message::Hello {
                version: CURRENT_VERSION,
            }))
            .unwrap();
        event_loop
            .dispatch(Some(Duration::from_secs(1)), &mut wakes)
            .unwrap();
        assert_eq!(wakes, 2, "accepted peer must wake for its Hello");
        hub.poll(&mut model);
        assert_eq!(hub.sessions.len(), 1);
        // #1542: the token reissue is a deadline only while a window
        // holds a token for the shell.
        assert_eq!(hub.token_deadline(&model), None);
        let mut windowed = StateModel::new();
        windowed.insert("a", None, 0);
        let due = hub
            .token_deadline(&windowed)
            .expect("a window's token is due");
        assert!(due <= std::time::Instant::now() + TOKEN_REISSUE);
        event_loop
            .dispatch(Some(Duration::ZERO), &mut wakes)
            .unwrap();
        assert_eq!(wakes, 2, "drained control must not spin");
        client
            .write_all(&encode_frame(&Message::Command {
                id: 1,
                kind: CommandKind::ToggleOverview,
            }))
            .unwrap();
        event_loop
            .dispatch(Some(Duration::from_secs(1)), &mut wakes)
            .unwrap();
        assert_eq!(wakes, 3);
        hub.poll(&mut model);
        assert!(hub.overview_open());
        client
            .write_all(&encode_frame(&Message::Command {
                id: 2,
                kind: CommandKind::FocusWorkspace { workspace: 1 },
            }))
            .unwrap();
        event_loop
            .dispatch(Some(Duration::from_secs(1)), &mut wakes)
            .unwrap();
        assert_eq!(wakes, 4);
        let outcome = hub.poll(&mut model);
        assert_eq!(model.active_workspace(), 1);
        assert_eq!(outcome.departed_workspaces, [0]);
        hub.set_peer_gate(PeerGate::Closed);
        hub.poll(&mut model);
        assert!(hub.sessions.is_empty());
        event_loop
            .dispatch(Some(Duration::ZERO), &mut wakes)
            .unwrap();
        assert_eq!(wakes, 4, "evicted socket interest must retire");
        // Concurrent forked test children may briefly inherit the peer until
        // exec closes it. Still reject a persistent duplicate: WouldBlock is
        // never closure, and queued replies are drained before checking EOF.
        crate::control_readiness::test_peer::wait_for_peer_close(
            &mut client,
            Duration::from_secs(1),
        )
        .expect("readiness source must not retain a duplicate peer socket");
    }
}

#[cfg(test)]
mod auth_origin_tests {
    use super::*;
    use crate::auth_owner::Origin;
    use std::net::Shutdown;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    pub(super) fn setup() -> (tempfile::TempDir, ControlHub, StateModel) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(is_private_dir(dir.path()));
        let hub = ControlHub::bind(
            dir.path().join("control"),
            std::rc::Rc::new(TokenStore::new()),
            crate::SEAT_NAME,
        )
        .unwrap();
        (dir, hub, StateModel::new())
    }
    pub(super) fn connect(hub: &mut ControlHub, model: &mut StateModel) -> ControlConn {
        connect_as(hub, model, CURRENT_VERSION)
    }
    fn connect_as(
        hub: &mut ControlHub,
        model: &mut StateModel,
        version: ProtocolVersion,
    ) -> ControlConn {
        let mut client = ControlConn::new(UnixStream::connect(hub.socket_path()).unwrap()).unwrap();
        client.write_frame(&Message::Hello { version }).unwrap();
        for _ in 0..3 {
            hub.poll(model);
        }
        drain(&mut client);
        client
    }
    pub(super) fn drain(client: &mut ControlConn) -> Vec<(u64, CommandStatus)> {
        let mut out = Vec::new();
        loop {
            match client.read_frame() {
                Ok(Message::CommandResult { id, status }) => out.push((id, status)),
                Ok(_) => {}
                Err(ControlError::WouldBlock) => return out,
                Err(error) => panic!("unexpected control error {error:?}"),
            }
        }
    }
    fn submit(client: &mut ControlConn, id: u64) {
        client
            .write_frame(&Message::Command {
                id,
                kind: CommandKind::Unlock {
                    password: tuna_shell_control::Secret("fixture-only".into()),
                },
            })
            .unwrap();
    }
    /// A group toggle's report is new in 0.96 and is on the wire before the
    /// result of any command the hub reads later.
    #[test]
    fn input_source_changes_reach_only_minor96_ahead_of_later_results() {
        for minor in [95, 96] {
            let (_dir, mut hub, mut model) = setup();
            let mut client = connect_as(&mut hub, &mut model, ProtocolVersion::new(0, minor));
            client
                .write_frame(&Message::Command {
                    id: 5,
                    kind: CommandKind::SetInputSource { index: 2 },
                })
                .unwrap();
            hub.send_input_source_changed(1);
            assert_eq!(hub.poll(&mut model).input_sources, [2]);
            if minor >= 96 {
                assert_eq!(
                    client.read_frame().unwrap(),
                    Message::InputSourceChanged { index: 1 }
                );
            }
            // `drain` would skip a report an older peer must not be sent.
            assert_eq!(
                client.read_frame().unwrap(),
                Message::CommandResult {
                    id: 5,
                    status: CommandStatus::Applied
                }
            );
        }
    }

    /// Web login is new in 0.92: a 0.91 shell cannot begin it and is sent
    /// none of its events, which it could not decode.
    #[test]
    fn web_login_requires_minor92() {
        use tuna_shell_control::{AuthEvent, AuthService};
        let offer = || AuthEvent::WebLogin {
            sequence: 1,
            button: None,
            message: "Log in online".into(),
            url: "https://idp.example/device".into(),
            code: None,
        };
        let begin = |client: &mut ControlConn, id, service| {
            client
                .write_frame(&Message::Command {
                    id,
                    kind: CommandKind::BeginVerification { service },
                })
                .unwrap();
        };
        for minor in [91, 92] {
            let (_dir, mut hub, mut model) = setup();
            let mut client = connect_as(&mut hub, &mut model, ProtocolVersion::new(0, minor));

            begin(&mut client, 1, AuthService::Password);
            let begun = hub.poll(&mut model).auth_begin;
            let [(password, AuthService::Password)] = begun[..] else {
                panic!("0.{minor} begins the password: {begun:?}");
            };
            begin(&mut client, 2, AuthService::WebLogin);
            let begun = hub.poll(&mut model).auth_begin;
            if minor < 92 {
                assert!(begun.is_empty());
                assert!(matches!(
                    drain(&mut client).as_slice(),
                    [(2, CommandStatus::Denied { .. })]
                ));
                // Not even on a conversation it does own.
                for (service, event) in [
                    (AuthService::Password, offer()),
                    (AuthService::WebLogin, AuthEvent::Unavailable),
                ] {
                    assert!(!hub.send_auth_event(password, service, event));
                }
                assert!(matches!(client.read_frame(), Err(ControlError::WouldBlock)));
                assert!(hub.origin_pending_live(password), "the password goes on");
            } else {
                let [(origin, AuthService::WebLogin)] = begun[..] else {
                    panic!("0.92 begins web login: {begun:?}");
                };
                assert!(hub.send_auth_event(origin, AuthService::WebLogin, offer()));
                assert_eq!(
                    client.read_frame().unwrap(),
                    Message::AuthEvent {
                        request: 2,
                        service: AuthService::WebLogin,
                        event: offer(),
                    }
                );
                hub.finish_unlock(origin, false);
                assert!(matches!(
                    drain(&mut client).as_slice(),
                    [(2, CommandStatus::Denied { .. })]
                ));
                assert!(hub.origin_pending_live(password), "the password goes on");
            }
        }
    }
    /// The passkey is new in 0.98: a 0.97 shell is sent nothing of it and
    /// still gets web login, and no shell without `local_passkey` begins it.
    #[test]
    fn passkey_requires_minor98_and_is_never_begun() {
        use tuna_shell_control::{AuthEvent, AuthService};
        let web = || AuthEvent::WebLogin {
            sequence: 1,
            button: None,
            message: "Log in online".into(),
            url: "https://idp.example/device".into(),
            code: None,
        };
        let passkey = || AuthEvent::Passkey {
            sequence: 1,
            key_connected: true,
            init_instruction: String::new(),
            pin_prompt: "PIN".into(),
            pin_attempts: 0,
            touch_instruction: "Touch it".into(),
        };
        for minor in [97, 98] {
            let (_dir, mut hub, mut model) = setup();
            let mut client = connect_as(&mut hub, &mut model, ProtocolVersion::new(0, minor));
            let begin = |client: &mut ControlConn, id, service| {
                client
                    .write_frame(&Message::Command {
                        id,
                        kind: CommandKind::BeginVerification { service },
                    })
                    .unwrap();
            };
            begin(&mut client, 1, AuthService::Passkey);
            assert!(hub.poll(&mut model).auth_begin.is_empty(), "0.{minor}");
            assert!(matches!(
                drain(&mut client).as_slice(),
                [(1, CommandStatus::Denied { .. })]
            ));
            begin(&mut client, 2, AuthService::WebLogin);
            let begun = hub.poll(&mut model).auth_begin;
            let [(origin, AuthService::WebLogin)] = begun[..] else {
                panic!("0.{minor} begins web login: {begun:?}");
            };
            assert_eq!(hub.takes_passkey(origin), minor == 98);
            let sent = hub.send_auth_event(origin, AuthService::Passkey, passkey());
            assert_eq!(sent, minor == 98);
            assert!(hub.send_auth_event(origin, AuthService::WebLogin, web()));
            let mut expected = vec![(AuthService::WebLogin, web())];
            if minor == 98 {
                expected.insert(0, (AuthService::Passkey, passkey()));
            }
            for (service, event) in expected {
                assert_eq!(
                    client.read_frame().unwrap(),
                    Message::AuthEvent {
                        request: 2,
                        service,
                        event,
                    }
                );
            }
        }
    }

    /// A shell that lists `local_passkey` is told of a passkey added on this
    /// computer and may begin it, in the password's place, never beside it.
    #[test]
    fn an_added_passkey_is_begun_only_by_a_shell_that_knows_it() {
        use tuna_shell_control::features::local_passkey::LocalPasskey;
        use tuna_shell_control::AuthService;
        for knows in [false, true] {
            let (_dir, mut hub, mut model) = setup();
            hub.set_local_passkey(true);
            let mut client = connect_as(&mut hub, &mut model, tuna_shell_control::CURRENT_VERSION);
            let names = if knows {
                features::ours()
            } else {
                vec!["something_else".to_owned()]
            };
            client.write_frame(&Message::Features { names }).unwrap();
            hub.poll(&mut model);
            let mut told = None;
            loop {
                match client.read_frame() {
                    Ok(Message::Feature { name, body }) if name == LocalPasskey::NAME => {
                        told = Some(features::decode::<LocalPasskey>(&body).unwrap().available);
                    }
                    Ok(_) => {}
                    Err(ControlError::WouldBlock) => break,
                    Err(error) => panic!("unexpected control error {error:?}"),
                }
            }
            assert_eq!(told, knows.then_some(true));
            let mut begin = |id, service| {
                client
                    .write_frame(&Message::Command {
                        id,
                        kind: CommandKind::BeginVerification { service },
                    })
                    .unwrap();
                hub.poll(&mut model).auth_begin.len()
            };
            assert_eq!(begin(1, AuthService::Passkey), usize::from(knows));
            assert_eq!(begin(2, AuthService::Password), usize::from(!knows));
        }
    }

    /// SSSD's smart card is new in 0.103: a 0.102 shell is sent nothing of it
    /// and still gets the passkey, and no shell begins it by itself.
    #[test]
    fn sssd_smartcard_requires_minor103_and_is_never_begun() {
        use tuna_shell_control::{AuthEvent, AuthService, SmartcardCertificate};
        let card = || AuthEvent::SssdSmartcard {
            certificates: vec![SmartcardCertificate {
                sequence: 2,
                title: "Ada".into(),
                subtitle: None,
                pin_prompt: "PIN".into(),
                uses_keypad: false,
            }],
        };
        for minor in [102, 103] {
            let (_dir, mut hub, mut model) = setup();
            let mut client = connect_as(&mut hub, &mut model, ProtocolVersion::new(0, minor));
            let begin = |client: &mut ControlConn, id, service| {
                client
                    .write_frame(&Message::Command {
                        id,
                        kind: CommandKind::BeginVerification { service },
                    })
                    .unwrap();
            };
            begin(&mut client, 1, AuthService::SssdSmartcard);
            assert!(hub.poll(&mut model).auth_begin.is_empty(), "0.{minor}");
            assert!(matches!(
                drain(&mut client).as_slice(),
                [(1, CommandStatus::Denied { .. })]
            ));
            begin(&mut client, 2, AuthService::WebLogin);
            let begun = hub.poll(&mut model).auth_begin;
            let [(origin, AuthService::WebLogin)] = begun[..] else {
                panic!("0.{minor} begins web login: {begun:?}");
            };
            let known = minor == 103;
            assert_eq!(hub.takes_sssd_smartcard(origin), known);
            assert!(hub.takes_passkey(origin));
            // Neither its event nor its service, whatever the other is.
            for (service, event) in [
                (AuthService::SssdSmartcard, card()),
                (AuthService::WebLogin, card()),
                (AuthService::SssdSmartcard, AuthEvent::Unavailable),
            ] {
                assert_eq!(hub.send_auth_event(origin, service, event.clone()), known);
                if known {
                    assert_eq!(
                        client.read_frame().unwrap(),
                        Message::AuthEvent {
                            request: 2,
                            service,
                            event,
                        }
                    );
                }
            }
            assert!(matches!(client.read_frame(), Err(ControlError::WouldBlock)));
            assert!(hub.origin_pending_live(origin), "the conversation goes on");
        }
    }
    #[test]
    fn set_blur_part_style_reaches_the_outcome_and_out_of_range_is_denied() {
        use tuna_shell_control::{BlurEffects, BlurPart, BlurPartStyle};
        let style = |part, sigma, brightness_milli| BlurPartStyle {
            part,
            sigma,
            brightness_milli,
            effects: BlurEffects::NEUTRAL,
        };
        let send = |client: &mut ControlConn, id, style| {
            client
                .write_frame(&Message::Command {
                    id,
                    kind: CommandKind::SetRefractedBlurPartStyle { style },
                })
                .unwrap();
        };
        let (_dir, mut hub, mut model) = setup();
        let mut client = connect(&mut hub, &mut model);

        let first = style(BlurPart::DashToDock, 20, 600);
        send(&mut client, 1, first);
        let outcome = hub.poll(&mut model);
        assert_eq!(drain(&mut client), [(1, CommandStatus::Applied)]);
        assert_eq!(outcome.blur_part_styles, [first]);

        // Two styles for one part: the later one is the last the outcome carries.
        let early = style(BlurPart::DashToDock, 10, 500);
        let late = style(BlurPart::DashToDock, 30, 700);
        send(&mut client, 2, early);
        send(&mut client, 3, late);
        // One command is applied per poll round; the outcome keeps the later.
        let mut styles = hub.poll(&mut model).blur_part_styles;
        styles.extend(hub.poll(&mut model).blur_part_styles);
        assert_eq!(
            drain(&mut client),
            [(2, CommandStatus::Applied), (3, CommandStatus::Applied)]
        );
        assert_eq!(styles.last(), Some(&late));

        // Out of range is denied and reaches nothing.
        send(&mut client, 4, style(BlurPart::Panel, 101, 600));
        let outcome = hub.poll(&mut model);
        assert!(matches!(
            drain(&mut client).as_slice(),
            [(4, CommandStatus::Denied { .. })]
        ));
        assert!(outcome.blur_part_styles.is_empty());
        let mut bent = style(BlurPart::Panel, 10, 600);
        bent.effects.refraction.strength_milli = 1001;
        send(&mut client, 5, bent);
        let outcome = hub.poll(&mut model);
        assert!(matches!(
            drain(&mut client).as_slice(),
            [(5, CommandStatus::Denied { .. })]
        ));
        assert!(outcome.blur_part_styles.is_empty());
    }
    /// Blur my Shell's settings can change while the lock screen shows.
    #[test]
    fn set_lock_blur_reaches_the_outcome_locked_or_not() {
        let (_dir, mut hub, mut model) = setup();
        let mut client = connect(&mut hub, &mut model);
        let send = |client: &mut ControlConn, id, enabled| {
            client
                .write_frame(&Message::Command {
                    id,
                    kind: CommandKind::SetLockBlur {
                        enabled,
                        sigma: 15,
                        brightness_milli: 300,
                    },
                })
                .unwrap();
        };
        for locked in [false, true] {
            hub.set_locked(locked);
            for (id, enabled) in [(1, true), (2, false)] {
                send(&mut client, id, enabled);
                let outcome = hub.poll(&mut model);
                assert_eq!(drain(&mut client), [(id, CommandStatus::Applied)]);
                assert_eq!(outcome.lock_blur, Some(enabled.then_some((15, 300))));
            }
            assert_eq!(hub.poll(&mut model).lock_blur, None, "sent once");
        }
    }
    #[test]
    fn same_wire_id_routes_only_to_origin_and_all_excess_requests_are_denied() {
        let (_dir, mut hub, mut model) = setup();
        let mut a = connect(&mut hub, &mut model);
        let mut b = connect(&mut hub, &mut model);
        submit(&mut a, 1);
        submit(&mut b, 1);
        let (origin, _) = hub.poll(&mut model).unlock.unwrap();
        assert!(hub.origin_pending_live(origin));
        assert!(drain(&mut a).is_empty());
        assert!(matches!(
            drain(&mut b).as_slice(),
            [(1, CommandStatus::Denied { .. })]
        ));
        hub.finish_unlock(origin, true);
        assert_eq!(drain(&mut a), [(1, CommandStatus::Applied)]);
        assert!(drain(&mut b).is_empty());
        submit(&mut a, 4);
        let (first, _) = hub.poll(&mut model).unlock.unwrap();
        submit(&mut a, 5);
        assert!(hub.poll(&mut model).unlock.is_none());
        assert!(matches!(
            drain(&mut a).as_slice(),
            [(5, CommandStatus::Denied { .. })]
        ));
        assert!(hub.origin_pending_live(first));
        hub.finish_unlock(first, false);
        assert!(matches!(
            drain(&mut a).as_slice(),
            [(4, CommandStatus::Denied { .. })]
        ));
    }
    #[test]
    fn eof_with_unread_bytes_compaction_reconnect_and_reused_ids_do_not_transfer_owner() {
        let (_dir, mut hub, mut model) = setup();
        let mut a = connect(&mut hub, &mut model);
        let mut b = connect(&mut hub, &mut model);
        submit(&mut a, 1);
        let (old, _) = hub.poll(&mut model).unlock.unwrap();
        // Peer half-close must be observed even with unread commands ahead of EOF.
        a.write_frame(&Message::Command {
            id: 9,
            kind: CommandKind::ToggleOverview,
        })
        .unwrap();
        a.stream.shutdown(Shutdown::Write).unwrap();
        assert!(!hub.origin_pending_live(old));
        drop(a);
        hub.poll(&mut model);
        hub.poll(&mut model);
        assert_eq!(hub.sessions.len(), 1);
        submit(&mut b, 1);
        let (other, _) = hub.poll(&mut model).unlock.unwrap();
        assert_ne!(other.connection, old.connection);
        assert!(hub.origin_pending_live(other));
        let mut replacement = connect(&mut hub, &mut model);
        submit(&mut replacement, 1);
        let (fresh, _) = hub.poll(&mut model).unlock.unwrap();
        assert_ne!(fresh.connection, old.connection);
        assert_ne!(fresh.connection, other.connection);
        hub.finish_unlock(old, true);
        assert!(drain(&mut b).is_empty());
        assert!(drain(&mut replacement).is_empty());
        hub.finish_unlock(other, false);
        hub.finish_unlock(fresh, false);
        assert!(matches!(
            drain(&mut b).as_slice(),
            [(1, CommandStatus::Denied { .. })]
        ));
        assert!(matches!(
            drain(&mut replacement).as_slice(),
            [(1, CommandStatus::Denied { .. })]
        ));
    }
    #[test]
    fn changed_gate_and_unknown_connection_cannot_authorize_before_poll() {
        let (_dir, mut hub, mut model) = setup();
        let mut client = connect(&mut hub, &mut model);
        submit(&mut client, 1);
        let (origin, _) = hub.poll(&mut model).unlock.unwrap();
        assert!(hub.origin_pending_live(origin));
        assert!(!hub.origin_pending_live(Origin {
            connection: origin.connection + 1,
            ..origin
        }));
        hub.set_peer_gate(PeerGate::Closed);
        assert!(!hub.origin_pending_live(origin));
    }
    #[test]
    fn auth_lease_binds_socket_child_generation_and_retirement_not_reply() {
        use crate::auth_owner::{MethodKind, Slot};
        use crate::pam_backend::Verification;
        let (_dir, mut hub, mut model) = setup();
        let owner = AuthOwner {
            pid: std::process::id(),
            generation: 1,
        };
        hub.set_peer_gate(PeerGate::Pid(owner.pid));
        hub.set_auth_owner(Some(owner));
        let mut a = connect(&mut hub, &mut model);
        submit(&mut a, 1);
        let (origin, _) = hub.poll(&mut model).unlock.unwrap();
        let mut slot = Slot::default();
        let attempt = slot
            .begin_method(Some(origin), 7, MethodKind::PamConversation)
            .unwrap();
        let lease = hub
            .bind_auth_lease(
                origin,
                attempt.serial,
                attempt.epoch,
                MethodKind::PamConversation,
            )
            .unwrap();
        assert!(hub.auth_lease_accepts(
            lease,
            origin,
            attempt.serial,
            7,
            MethodKind::PamConversation
        ));
        for (wrong_origin, serial, epoch, method) in [
            (
                Origin {
                    connection: origin.connection + 1,
                    ..origin
                },
                attempt.serial,
                7,
                MethodKind::PamConversation,
            ),
            (
                Origin {
                    request: 2,
                    ..origin
                },
                attempt.serial,
                7,
                MethodKind::PamConversation,
            ),
            (origin, attempt.serial + 1, 7, MethodKind::PamConversation),
            (origin, attempt.serial, 8, MethodKind::PamConversation),
            (origin, attempt.serial, 7, MethodKind::Fingerprint),
        ] {
            assert!(!hub.auth_lease_accepts(lease, wrong_origin, serial, epoch, method));
        }
        hub.finish_unlock(origin, false);
        assert!(matches!(
            drain(&mut a).as_slice(),
            [(1, CommandStatus::Denied { .. })]
        ));
        assert!(
            hub.auth_lease_live(lease),
            "early command reply cannot release method ownership"
        );
        assert!(!hub.retire_pam_auth_lease(lease, Verification::Unretired));
        assert!(slot.matches(attempt));
        assert!(hub.retire_pam_auth_lease(
            lease,
            Verification::Retired {
                authenticated: false
            }
        ));
        assert!(slot.retire_pam_method(
            attempt,
            MethodKind::PamConversation,
            Verification::Retired {
                authenticated: false
            }
        ));
        submit(&mut a, 1);
        let (next_origin, _) = hub.poll(&mut model).unlock.unwrap();
        let next = slot
            .begin_method(Some(next_origin), 7, MethodKind::PamConversation)
            .unwrap();
        let next_lease = hub
            .bind_auth_lease(
                next_origin,
                next.serial,
                next.epoch,
                MethodKind::PamConversation,
            )
            .unwrap();
        assert!(!hub.retire_pam_auth_lease(
            lease,
            Verification::Retired {
                authenticated: true
            }
        ));
        assert!(hub.auth_lease_live(next_lease));
        hub.set_auth_owner(Some(AuthOwner {
            generation: 2,
            ..owner
        }));
        assert!(!hub.origin_pending_live(next_origin));
        assert!(!hub.auth_lease_live(next_lease));
        crate::control_readiness::test_peer::wait_for_peer_close(
            &mut a.stream,
            Duration::from_secs(1),
        )
        .unwrap();
        let mut b = connect(&mut hub, &mut model);
        submit(&mut b, 1);
        let (fresh_origin, _) = hub.poll(&mut model).unlock.unwrap();
        assert_ne!(fresh_origin.connection, next_origin.connection);
        // Origin loss is cancellation, not retirement: no newer slot yet.
        assert!(slot
            .begin_method(Some(fresh_origin), 7, MethodKind::Password)
            .is_none());
        assert!(slot.retire_pam_method(
            next,
            MethodKind::PamConversation,
            Verification::Retired {
                authenticated: false
            }
        ));
        let fresh = slot
            .begin_method(Some(fresh_origin), 7, MethodKind::PamConversation)
            .unwrap();
        let fresh_lease = hub
            .bind_auth_lease(fresh_origin, fresh.serial, 7, MethodKind::PamConversation)
            .unwrap();
        assert!(!hub.retire_pam_auth_lease(
            next_lease,
            Verification::Retired {
                authenticated: true
            }
        ));
        assert!(hub.auth_lease_live(fresh_lease));
        b.stream.shutdown(Shutdown::Write).unwrap();
        assert!(!hub.auth_lease_live(fresh_lease));
        hub.set_auth_owner(None);
        assert!(!hub.origin_pending_live(fresh_origin));
        assert!(slot.matches(fresh));
    }
    #[test]
    fn missing_child_identity_cannot_bind_an_auth_lease() {
        let (_dir, mut hub, mut model) = setup();
        let mut client = connect(&mut hub, &mut model);
        submit(&mut client, 1);
        let (origin, _) = hub.poll(&mut model).unlock.unwrap();
        assert!(hub
            .bind_auth_lease(origin, 1, 7, crate::auth_owner::MethodKind::Password)
            .is_none());
        hub.set_auth_owner(Some(AuthOwner {
            pid: std::process::id() + 1,
            generation: 1,
        }));
        let mut wrong_peer = connect(&mut hub, &mut model);
        submit(&mut wrong_peer, 1);
        let (wrong_origin, _) = hub.poll(&mut model).unlock.unwrap();
        assert!(
            !hub.origin_pending_live(wrong_origin),
            "SameUser gate cannot substitute for the current child credentials"
        );
        assert!(hub
            .bind_auth_lease(wrong_origin, 1, 7, crate::auth_owner::MethodKind::Password)
            .is_none());
        hub.set_auth_owner(Some(AuthOwner {
            pid: std::process::id(),
            generation: 0,
        }));
        assert!(!hub.origin_pending_live(origin));
    }
    #[test]
    fn connection_id_overflow_refuses_future_peers_without_reuse() {
        let (_dir, mut hub, mut model) = setup();
        hub.next_connection = Some(u64::MAX);
        let mut a = connect(&mut hub, &mut model);
        submit(&mut a, 1);
        let (origin, _) = hub.poll(&mut model).unlock.unwrap();
        assert_eq!(origin.connection, u64::MAX);
        let mut b = UnixStream::connect(hub.socket_path()).unwrap();
        b.write_all(&encode_frame(&Message::Hello {
            version: CURRENT_VERSION,
        }))
        .unwrap();
        for _ in 0..3 {
            hub.poll(&mut model);
        }
        crate::control_readiness::test_peer::wait_for_peer_close(
            &mut b,
            std::time::Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(hub.sessions.len(), 1);
        assert!(hub.next_connection.is_none());
        assert!(hub.refused_count() > 0);
    }
}

#[cfg(test)]
mod switcher_thumbnail_tests {
    use super::auth_origin_tests::{connect, drain, setup};
    use super::*;

    fn send_thumbnails(client: &mut ControlConn, id: u64, windows: &[u64]) {
        let thumbnails = windows
            .iter()
            .map(|&window| tuna_shell_control::SwitcherThumbnail {
                window,
                x: 0,
                y: 0,
                width: 100,
                height: 80,
                opacity: 128,
            })
            .collect();
        client
            .write_frame(&Message::Command {
                id,
                kind: CommandKind::SetSwitcherThumbnails { thumbnails },
            })
            .unwrap();
    }

    /// Every thumbnail list the runtime is handed over a few rounds,
    /// enough for a closed peer's EOF to be seen.
    fn applied(
        hub: &mut ControlHub,
        model: &mut StateModel,
    ) -> Vec<Vec<tuna_shell_control::SwitcherThumbnail>> {
        (0..3)
            .filter_map(|_| hub.poll(model).switcher_thumbnails)
            .collect()
    }

    /// The peer leaves. Shut the socket down rather than only dropping it:
    /// a concurrently forked test child holds a duplicate of every open
    /// descriptor until it execs, so a bare drop may not reach the hub as
    /// EOF within `applied`'s rounds.
    fn depart(client: ControlConn) {
        client.stream.shutdown(std::net::Shutdown::Both).unwrap();
    }

    #[test]
    fn a_departed_shell_takes_its_switcher_thumbnails_with_it() {
        let (_dir, mut hub, mut model) = setup();
        let mut shell = connect(&mut hub, &mut model);
        let other = connect(&mut hub, &mut model);
        send_thumbnails(&mut shell, 1, &[7, 8]);
        let drawn = applied(&mut hub, &mut model);
        assert_eq!(drawn.len(), 1);
        assert_eq!(drawn[0].len(), 2);
        assert_eq!(drain(&mut shell), [(1, CommandStatus::Applied)]);
        // Another peer leaving changes nothing.
        depart(other);
        assert!(applied(&mut hub, &mut model).is_empty());
        assert_eq!(hub.sessions.len(), 1);
        // The shell dies mid-fade: the hub clears the drawn images once.
        depart(shell);
        assert_eq!(applied(&mut hub, &mut model), [Vec::new()]);
        assert!(hub.sessions.is_empty());
        assert!(applied(&mut hub, &mut model).is_empty());

        // A shell that cleared its own thumbnails owes nothing on exit.
        let mut shell = connect(&mut hub, &mut model);
        send_thumbnails(&mut shell, 2, &[7]);
        assert_eq!(applied(&mut hub, &mut model).len(), 1);
        send_thumbnails(&mut shell, 3, &[]);
        assert_eq!(applied(&mut hub, &mut model), [Vec::new()]);
        depart(shell);
        assert!(applied(&mut hub, &mut model).is_empty());

        // A replaced shell: the gate narrows to the new process and
        // evicts the old session while its thumbnails are drawn.
        let mut shell = connect(&mut hub, &mut model);
        send_thumbnails(&mut shell, 4, &[7]);
        assert_eq!(applied(&mut hub, &mut model).len(), 1);
        hub.set_peer_gate(PeerGate::Closed);
        assert_eq!(applied(&mut hub, &mut model), [Vec::new()]);
        assert!(hub.sessions.is_empty());
    }
}
