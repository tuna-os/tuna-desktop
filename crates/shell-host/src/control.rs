//! Shell-side control client for the versioned shell control protocol.
//!
//! 001 spec R3 + ADR 0002: the shell host talks to the compositor over a
//! dedicated Unix socket whose frames are `u32-LE length + postcard body`
//! (see `tuna-shell-control`). This client owns the shell side of that
//! conversation: the `Hello` handshake, full-`Snapshot` application into
//! [`ShellModel`], ordered `Changes` application with revision-gap
//! resnapshot, and activation commands carrying compositor-minted tokens.
//!
//! Transport behavior mirrors the server side: the stream is put in
//! nonblocking mode at construction and `WouldBlock` is always surfaced
//! to the caller (as [`ControlError::Io`]), never hidden behind a retry
//! loop, so the panel event loop stays responsive. The socket is
//! exposed through [`AsFd`] so the caller can watch it for readability
//! and drain [`ControlClient::poll`] only when bytes arrive; frames
//! already read into the buffer show in
//! [`ControlClient::has_buffered_frame`], and a dead connection in
//! [`ControlClient::is_closed`].
//!
//! Resnapshot rule (ADR 0002): the protocol has no dedicated
//! snapshot-request opcode, so re-sending `Hello` via
//! [`ControlClient::request_snapshot`] is the resync signal. Any revision
//! gap — a `Changes.from_revision` that does not match the held revision,
//! or a typed [`ErrorKind::RevisionGap`] frame — sets
//! [`ControlClient::needs_snapshot`]; the caller re-hellos and the next
//! `Snapshot` clears the flag. A fresh client (or a reconnected one)
//! starts with no revision and the flag set: it must handshake, then wait
//! for its first full snapshot before trusting any delta.
//!
//! Activation (GNOME overview parallel: activating a window from the
//! overview dismisses it) stops at the wire here on purpose: this client
//! sends the token-bearing `Command` and hands the caller the request id
//! for `CommandResult` correlation. Mapping the result back into
//! [`ShellModel::select_window`] and overview dismissal is later UI
//! wiring, not transport.

use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use tuna_shell_control::features::floating_windows::FloatingWindows;
use tuna_shell_control::features::overview_preview_glide::{OverviewPreviewGlide, PreviewGlide};
use tuna_shell_control::features::overview_preview_opacities::OverviewPreviewOpacities;
use tuna_shell_control::{
    features, framing, ActivationToken, CommandKind, CommandStatus, ErrorKind, Feature, Message,
    OutputInfo, PadOsd, PadOsdEvent, PadOsdLabels, PadOsdTarget, PeerFeatures, SwitcherAction,
    WindowInfo, WorkspaceInfo, CURRENT_VERSION, FEATURES_MINOR,
};

/// Transport and protocol failures, shared with the compositor endpoint.
///
/// Defined in [`tuna_shell_control`] so both endpoints name the same type;
/// re-exported here because `crate::control::ControlError` is the path the
/// rest of this crate (and its tests) use.
pub use tuna_shell_control::ControlError;

use crate::model::{ShellModel, SnapshotView, WindowEntry};

/// First shell-chosen command request id.
pub const INITIAL_REQUEST_ID: u64 = 1;

/// The least time between two redials [`ControlClient::poll`] makes
/// while the compositor is unavailable.
pub const REDIAL_INTERVAL: Duration = Duration::from_millis(250);

/// What one handled inbound message meant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handled {
    ScreenReader(tuna_shell_control::ScreenReaderState),
    /// Compositor greeted back (e.g. after a resnapshot re-hello); the
    /// awaited full snapshot still follows.
    Hello,
    /// Full state replaced the model; [`ControlClient::needs_snapshot`]
    /// is now clear.
    Snapshot {
        /// Revision now held.
        revision: u64,
    },
    /// Ordered deltas applied on top of the held revision.
    Changes {
        /// Revision now held.
        to_revision: u64,
    },
    /// A workspace key switched workspaces: show GNOME's popup.
    WorkspacePopup {
        /// The active workspace's position.
        index: u32,
        /// How many workspaces there are.
        count: u32,
    },
    /// A finger-following workspace swipe moved (or released) the strip:
    /// the Activities dots follow it.
    WorkspaceProgress {
        /// Workspace index in `WORKSPACE_PROGRESS_SCALE`ths.
        position: u32,
        /// 0 while held; the settle time on release, in microseconds.
        duration_us: u32,
    },
    /// A client asked for GNOME's window menu.
    WindowMenu(WindowMenuRequest),
    /// Connector under the compositor pointer changed.
    PointerOutput,
    /// The scroll-mode strip's columns changed (`None`: no strip).
    StripLayout(Option<tuna_shell_control::StripLayout>),
    /// Show or dismiss the shortcut consent dialog.
    ShortcutConsent(Option<(u64, String)>),
    /// Show or dismiss the clipboard-history access consent dialog (#1651).
    ClipboardConsent(Option<(u64, String)>),
    /// An XKB group toggle made this layout of the keymap the active one
    /// (#346).
    InputSourceChanged(u32),
    /// An `InputSourceChanged` that a later
    /// [`ControlClient::set_input_source`] has already replaced: ignore it.
    InputSourceOvertaken,
    /// Show GNOME's display-change confirmation with this countdown in
    /// seconds; a newer one replaces an open dialog.
    ConfirmDisplayChange(u32),
    /// A step of a lock-screen authentication conversation this client
    /// started with [`ControlClient::begin_verification`] (request id).
    AuthEvent {
        request: u64,
        service: tuna_shell_control::AuthService,
        event: tuna_shell_control::AuthEvent,
    },
    /// Show mutter's `meta_display_show_osd` icon-and-label OSD on the
    /// monitor with this connector (`None` = the current monitor).
    ShowOsd {
        connector: Option<String>,
        icon: String,
        label: String,
    },
    /// Open gnome-shell's pad OSD (`show-pad-osd`), replacing an open one.
    ShowPadOsd(Box<PadOsd>),
    /// The shown pad's labels changed (padOsd.js `_updateActionLabels`).
    PadOsdLabels {
        pad: u32,
        labels: PadOsdLabels,
    },
    /// A pad event the shown OSD captures (`vfunc_captured_event`).
    PadOsdInput {
        pad: u32,
        event: PadOsdEvent,
    },
    /// The shown pad was unplugged: close its OSD.
    ClosePadOsd {
        pad: u32,
    },
    /// Mutter's seat touch-mode changed (the unlock dialog's hint).
    SeatTouchMode(bool),
    /// A touchpad swipe holds (`settle_us: None`) or settles GNOME's
    /// overview controls state: the app grid follows it.
    OverviewSwipe {
        /// `ControlsState` in `OVERVIEW_STATE_SCALE`ths.
        state: u32,
        /// The release's settle time, in microseconds.
        settle_us: Option<u32>,
    },
    /// A window stopped answering pings: show (or move) gnome-shell's
    /// close dialog over its frame (0.50).
    ShowCloseDialog(CloseDialogRequest),
    /// Hide this window's close dialog (it answered, went away or left
    /// the screen, or the session locked).
    HideCloseDialog(u64),
    /// A right click or long press on the bare wallpaper: show GNOME's
    /// background menu there (0.105).
    BackgroundMenu(BackgroundMenuRequest),
    /// Whether the lock screen is shown: the curtain has landed on the
    /// locked session (0.51). Read it back through
    /// [`ControlClient::lock_screen_shown`].
    LockScreenShown(bool),
    /// Every active remote access grant, whole (0.54, #1162 F2): GNOME's
    /// screen sharing and recording indicators follow it.
    RemoteAccess(Vec<tuna_shell_control::RemoteAccessHandle>),
    /// What the switch-monitor popup reads from the compositor (0.77):
    /// whether the monitors can be switched, whether there is a built-in
    /// panel (Built-in Only and External Only), and the choice in effect.
    MonitorSwitch {
        can_switch: bool,
        has_builtin: bool,
        current: Option<tuna_shell_control::MonitorSwitchConfig>,
    },
    /// What the resize popup shows (0.104): the size of the X11 window being
    /// resized, `None` once the resize ends.
    ResizePopup(Option<tuna_shell_control::ResizePopup>),
    /// The compositor listed the named features it understands.
    Features,
    /// A named feature's payload: [`features::decode`] it when `name` is one
    /// the caller has a use for, and ignore it otherwise.
    ///
    /// [`features::decode`]: tuna_shell_control::features::decode
    Feature {
        name: String,
        body: tuna_shell_control::FeatureBody,
    },
    /// The keyboard switched Sticky or Slow Keys: save and confirm.
    KeyboardAidToggled {
        aid: tuna_shell_control::KeyboardAid,
        enabled: bool,
    },
    /// The click the next hover click makes.
    DwellClickType(tuna_shell_control::DwellClick),
    /// What GNOME's on-screen keyboard follows: input-method focus, the
    /// input-panel ON request and touch-mode auto-show (0.43).
    OnScreenKeyboard {
        focus: Option<tuna_shell_control::TextFieldFocus>,
        show: bool,
        touch_auto: bool,
    },
    /// The touchscreen bottom-edge OSK drag (0.61): gnome-shell's
    /// `KeyboardManager` bottom drag gesture progress, end or cancel.
    OskGesture(tuna_shell_control::OskGesturePhase),
    /// The focused text input asked to hide the input panel (0.62,
    /// mutter's input-panel OFF); follows the `OnScreenKeyboard` update it
    /// belongs to.
    HideInputPanel,
    /// The on-screen keyboard's shift level from the focused field's
    /// surrounding text (0.68, `_updateLevelFromHints`); follows the
    /// `OnScreenKeyboard` update it belongs to.
    OskAutoShift(Option<bool>),
    /// Whether a window reaches the GTK top bar (0.63): the opt-in shell
    /// blur turns the bar opaque while it holds.
    WindowNearPanel(bool),
    /// Where scroll mode's view is in the strip (0.93), for the top bar's
    /// position bar; `None` while there is no strip to show.
    StripView(Option<tuna_shell_control::StripView>),
    /// Which windows come from a Flatpak or Snap changed (0.102); read back
    /// through [`ShellModel::window_app`].
    WindowSandboxes,
    /// The strip in small while Super is held in a strip navigation (0.106);
    /// `None` hides the minimap.
    StripMinimap(Option<tuna_shell_control::StripMinimap>),
    /// An overview window drag started or ended (0.67): the dash fades.
    OverviewWindowDrag(bool),
    /// A window's attention flags changed (0.64): mutter's
    /// `demands-attention` and `urgent`, for gnome-shell's "“%s” is
    /// ready" notification.
    WindowAttention {
        window: u64,
        demands_attention: bool,
        urgent: bool,
    },
    /// Which windows reach the dock on `output` (0.70), for Dash to
    /// Dock's intellihide.
    DockOverlap {
        output: String,
        any: bool,
        focused_app: bool,
        maximized: bool,
        fullscreen: bool,
    },
    /// A push past the hidden dock's edge on `output` reveals it (0.73).
    DockPressure {
        output: String,
    },
    /// The clipboard and its history, newest first (0.75, #1556).
    ClipboardHistory {
        current: Option<tuna_shell_control::ClipItem>,
        items: Vec<tuna_shell_control::ClipItem>,
    },
    /// A sensitive clipboard entry's text, as asked for (0.75, #1556).
    ClipboardRevealed {
        id: u64,
        text: tuna_shell_control::Secret,
    },
    /// A pointer accessibility timeout started or stopped (pie timer).
    PointerTimeout {
        kind: tuna_shell_control::PointerTimeoutKind,
        duration_ms: Option<u32>,
        clicked: bool,
        x: i32,
        y: i32,
    },
    /// A grabbed accelerator was pressed (org.gnome.Shell).
    Accelerator {
        /// The grab's action id.
        action: u32,
        /// The key event's time in milliseconds.
        time: u32,
        /// The action mode it fired in.
        mode: u32,
    },
    /// A `GRAB_TRIGGER_RELEASE` grab's key was released (org.gnome.Shell
    /// AcceleratorDeactivated).
    AcceleratorDeactivated {
        /// The grab's action id.
        action: u32,
        /// The release event's time in milliseconds.
        time: u32,
        /// The action mode of the original press.
        mode: u32,
    },
    /// Compositor answered one command; match `id` against the value
    /// [`ControlClient::send_activation`] returned.
    CommandResult {
        /// Echo of the command's request id.
        id: u64,
        /// Outcome.
        status: CommandStatus,
    },
    /// Typed compositor error that is not a revision gap (logged/counted
    /// by the caller; the connection stays usable).
    ServerError {
        /// Category.
        kind: ErrorKind,
        /// Diagnostics.
        message: String,
    },
    /// Held state is stale: discard nothing yet, but re-request a full
    /// snapshot before trusting further deltas. The offending delta was
    /// not applied.
    Gap {
        /// Revision held when the gap was detected (`None` = no snapshot
        /// received yet on this connection).
        have: Option<u64>,
    },
    /// Compositor overview intent (002 R1): the shell-facing open state.
    /// Carries no revision — UI state, not model truth.
    Overview {
        /// Whether the overview should be open.
        open: bool,
    },
    /// Compositor Alt-Tab drive applied to the shell switcher (002
    /// workspaces). `selection` is the switcher selection after
    /// applying (the commit target, or `None` when closed/empty).
    /// Carries no revision — UI state, not model truth.
    Switcher {
        /// Drive event that was applied.
        action: SwitcherAction,
        /// Current switcher selection, if any.
        selection: Option<u64>,
    },
    /// Compositor output inventory (multi-monitor): the full list the
    /// shell reconciles its per-output surfaces against. Carries no
    /// revision — structural state, not model truth.
    Outputs {
        /// Output count now held.
        count: usize,
    },
    /// Session environment for launched apps (#59), already applied to
    /// [`crate::apps::launch`].
    Environment {
        /// Variable count now held.
        count: usize,
    },
    /// Where the overview's previews sit (UI state, not model truth).
    OverviewPreviews {
        /// Preview count now held.
        count: usize,
    },
}

/// Write errors that mean the peer is gone for good (evicted,
/// crashed, restarted): the session must redial rather than retry on
/// the dead stream. `WouldBlock` is deliberately absent — transient
/// backpressure keeps surfacing to the caller per the nonblocking
/// contract, and a refused redial reports its own error normally.
fn is_dead_peer(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::NotConnected
    )
}

/// Admission for input-method UI actions on this connection only. A compatible
/// greeting and a subsequent snapshot are both required; this is protocol
/// compatibility, not authentication of a Unix peer's process identity.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InputMethodAdmission {
    AwaitHello,
    AwaitSnapshot,
    Ready,
}

/// Shell-side control client over a connected Unix socket.
pub struct ControlClient {
    stream: UnixStream,
    /// Socket path for redial, kept by [`ControlClient::connect`]
    /// (`None` for a caller-supplied stream, which has no redial path).
    socket_path: Option<std::path::PathBuf>,
    /// Bound idle redial attempts while the compositor is unavailable.
    next_poll_reconnect: Option<Instant>,
    read_buf: Vec<u8>,
    model: ShellModel,
    revision: Option<u64>,
    needs_snapshot: bool,
    next_request_id: u64,
    shadow_windows: Vec<WindowInfo>,
    shadow_workspaces: Vec<WorkspaceInfo>,
    /// Compositor-owned session-lock display value from the latest
    /// snapshot. Read-only here: the flag lives in the compositor,
    /// never the shell.
    locked: bool,
    /// The compositor's latest `LockScreenShown`, cleared by an unlocked
    /// snapshot so a new lock waits for its own curtain.
    lock_shown: bool,
    /// Output inventory from the latest `Outputs` message (empty
    /// before the first one): name, size, and dock anchor per output.
    /// Read-only here; the shell reconciles its surfaces against it
    /// and never edits it.
    outputs: Vec<OutputInfo>,
    native_outputs: Vec<tuna_output::NativeOutputInfo>,
    pointer_output: Option<String>,
    /// Session environment from the compositor (#59).
    environment: Vec<(String, String)>,
    /// Overview previews and the hovered one, from the compositor.
    overview_previews: (Vec<tuna_shell_control::PreviewInfo>, Option<u64>),
    overview_preview_opacities: Vec<(u64, u8)>,
    overview_preview_glide: Option<PreviewGlide>,
    connection_generation: u64,
    /// The minor the compositor's compatible `Hello` offered on this
    /// connection; `None` until it arrives.
    peer_minor: Option<u16>,
    /// The named features the compositor listed on this connection; `None`
    /// until its list arrives. A resync `Hello` keeps them.
    peer_features: Option<PeerFeatures>,
    /// Our own list went out on this connection.
    features_sent: bool,
    auth_needs_snapshot: bool,
    input_method_admission: InputMethodAdmission,
    wellbeing_applied: Option<(bool, bool)>,
    wellbeing_pending: Option<(u64, (bool, bool), Instant)>,
    parental_applied: Option<bool>,
    parental_pending: Option<(u64, bool, Instant)>,
    /// The read half reached end-of-file or failed: nothing more will
    /// arrive on this connection.
    closed: bool,
    /// A frame failed to decode on the current stream, which a redial
    /// alone replaces. The peer has not hung up.
    desynchronised: bool,
    /// The session-bus unique name declared with
    /// [`declare_bus_name`](Self::declare_bus_name), declared again on
    /// every redial: the compositor forgets it with the old session.
    bus_name: Option<String>,
    /// The latest `SetInputSource` without a result yet: a layout change
    /// read before that result predates the command.
    input_source_pending: Option<u64>,
}

impl ControlClient {
    /// Connect to the compositor's control socket and wrap the stream.
    /// Sends nothing: call [`hello`](Self::hello) first, then await the
    /// full snapshot before trusting any delta.
    ///
    /// The path is kept for redial: if the hub later evicts and closes
    /// this session, the next send reconnects and resends instead of
    /// failing forever (spec R6 keeps the hub's side drop-happy).
    pub fn connect(path: &std::path::Path) -> io::Result<Self> {
        let mut client = Self::new(UnixStream::connect(path)?)?;
        client.socket_path = Some(path.to_path_buf());
        Ok(client)
    }

    /// Wrap a connected stream, switching it to nonblocking mode.
    ///
    /// Starts with no revision and [`ControlClient::needs_snapshot`] set:
    /// handshake first, then await the initial full snapshot. A stream
    /// wrapped here has no redial path ([`ControlClient::connect`] keeps
    /// the socket path for that).
    pub fn new(stream: UnixStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            socket_path: None,
            next_poll_reconnect: None,
            read_buf: Vec::new(),
            model: ShellModel::new(),
            revision: None,
            needs_snapshot: true,
            next_request_id: INITIAL_REQUEST_ID,
            shadow_windows: Vec::new(),
            shadow_workspaces: Vec::new(),
            locked: false,
            lock_shown: false,
            outputs: Vec::new(),
            native_outputs: Vec::new(),
            pointer_output: None,
            environment: Vec::new(),
            overview_previews: (Vec::new(), None),
            overview_preview_opacities: Vec::new(),
            overview_preview_glide: None,
            connection_generation: 0,
            peer_minor: None,
            peer_features: None,
            features_sent: false,
            auth_needs_snapshot: true,
            input_method_admission: InputMethodAdmission::AwaitHello,
            wellbeing_applied: None,
            wellbeing_pending: None,
            parental_applied: None,
            parental_pending: None,
            closed: false,
            desynchronised: false,
            bus_name: None,
            input_source_pending: None,
        })
    }

    /// Shell-side view state (window list, overview flag).
    pub fn model(&self) -> &ShellModel {
        &self.model
    }

    /// Which desktop entry a window belongs to (see
    /// [`ShellModel::set_app_resolver`]).
    pub fn set_app_resolver(
        &mut self,
        resolve: impl Fn(Option<&str>, Option<&str>) -> Option<String> + 'static,
    ) {
        self.model.set_app_resolver(resolve);
    }

    /// `org.tuna.shell.strip switcher-floating-separately`.
    pub fn set_switcher_floating_separately(&mut self, on: bool) {
        self.model.set_switcher_floating_separately(on);
    }

    pub fn set_switcher_workspace_policy(&mut self, policy: crate::model::SwitcherWorkspacePolicy) {
        self.model.set_switcher_workspace_policy(policy);
    }

    /// Revision of the last applied snapshot or delta (`None` before the
    /// first snapshot).
    pub fn revision(&self) -> Option<u64> {
        self.revision
    }

    /// Whether a full snapshot must be (re)requested before deltas can be
    /// trusted. Set at construction, on every gap signal, and never
    /// cleared except by applying a `Snapshot`.
    pub fn needs_snapshot(&self) -> bool {
        self.needs_snapshot
    }

    /// Whether the read half ended (the compositor closed the socket)
    /// or failed with something other than `WouldBlock`. A closed client
    /// keeps its last state; [`ControlClient::poll`] only errors from
    /// here on, unless it can redial ([`ControlClient::connect`]): a
    /// successful redial opens a fresh stream (a new
    /// [`connection_generation`](Self::connection_generation) and file
    /// descriptor) that is not closed.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Whether the client is closed because a frame failed to decode, not
    /// because the peer hung up: the compositor is still there and a redial
    /// is worth retrying.
    pub fn is_desynchronised(&self) -> bool {
        self.closed && self.desynchronised
    }

    /// Whether a complete frame (or an oversize prefix, which
    /// [`ControlClient::poll`] rejects) already sits in the read buffer.
    /// The socket does not report these as readable, so a caller that
    /// waits for readability drains them first.
    pub fn has_buffered_frame(&self) -> bool {
        !matches!(framing::complete_frame_len(&self.read_buf), Ok(None))
    }

    /// The workspaces as the compositor last described them (names
    /// included), in its order.
    pub fn workspace_infos(&self) -> &[WorkspaceInfo] {
        &self.shadow_workspaces
    }

    /// Session-lock display value from the latest snapshot (false before
    /// the first one). Mirrors the compositor-owned flag; the shell
    /// renders from it and never flips it.
    pub fn locked(&self) -> bool {
        self.locked
    }

    /// Whether the lock screen is shown: the session is locked and the
    /// compositor says its curtain has landed (screenShield.js
    /// `_lockScreenShown`). GNOME reports the screen saver active only
    /// from here, because gnome-settings-daemon blanks the screen then.
    pub fn lock_screen_shown(&self) -> bool {
        self.locked && self.lock_shown
    }

    /// Whether an input-method menu may dispatch an action. The current peer
    /// must have supplied a compatible Hello followed by a snapshot, that
    /// snapshot must still be current, and its session must be unlocked.
    pub fn input_method_actions_allowed(&self) -> bool {
        self.input_method_admission == InputMethodAdmission::Ready
            && !self.needs_snapshot
            && !self.locked
    }

    /// Session environment from the latest `Environment` message
    /// (empty before the first one), already applied to app launches.
    pub fn environment(&self) -> &[(String, String)] {
        &self.environment
    }

    /// The overview's window previews and the hovered one.
    pub fn overview_previews(&self) -> (&[tuna_shell_control::PreviewInfo], Option<u64>) {
        (&self.overview_previews.0, self.overview_previews.1)
    }

    /// The previews drawn less than opaque, as `(window id, of 255)`; empty
    /// with a compositor that does not send `overview_preview_opacities`.
    pub fn overview_preview_opacities(&self) -> &[(u64, u8)] {
        &self.overview_preview_opacities
    }

    /// Where the preview gliding back to its slot is drawn; `None` with a
    /// compositor that does not send `overview_preview_glide`.
    pub fn overview_preview_glide(&self) -> Option<PreviewGlide> {
        self.overview_preview_glide
    }

    /// Output inventory from the latest `Outputs` message (empty
    /// before the first one). The shell reconciles its per-output
    /// surfaces against this and never edits it.
    pub fn pointer_output(&self) -> Option<&str> {
        self.pointer_output.as_deref()
    }

    pub fn native_outputs(&self) -> &[tuna_output::NativeOutputInfo] {
        &self.native_outputs
    }

    pub fn outputs(&self) -> &[OutputInfo] {
        &self.outputs
    }

    /// Send our `Hello`. Pair with [`ControlClient::await_hello`], or use
    /// [`ControlClient::hello`] for both halves at once.
    pub fn send_hello(&mut self) -> Result<(), ControlError> {
        self.write_message(&Message::Hello {
            version: CURRENT_VERSION,
        })
    }

    /// Read one frame and require it to be a compatible `Hello` reply (or
    /// fail on the compositor's typed `Error`).
    ///
    /// A stale-major `Hello` never arrives as a message: schema decoding
    /// rejects it first, surfacing [`ControlError::Decode`].
    pub fn await_hello(&mut self) -> Result<(), ControlError> {
        self.input_method_admission = InputMethodAdmission::AwaitHello;
        self.native_outputs.clear();
        match self.read_frame()? {
            Message::Hello { version } => {
                if version.is_compatible_with(&CURRENT_VERSION) {
                    self.greeted(version.minor);
                    self.input_method_admission = InputMethodAdmission::AwaitSnapshot;
                    Ok(())
                } else {
                    Err(ControlError::Remote {
                        kind: ErrorKind::IncompatibleVersion,
                        message: format!(
                            "peer {}.{} is newer than ours {}.{}",
                            version.major,
                            version.minor,
                            CURRENT_VERSION.major,
                            CURRENT_VERSION.minor
                        ),
                    })
                }
            }
            Message::Error { kind, message } => Err(ControlError::Remote { kind, message }),
            other => Err(ControlError::Unexpected(format!(
                "expected Hello reply, got {}",
                message_label(&other)
            ))),
        }
    }

    /// Keep the minor of the compositor's compatible `Hello` and, the first
    /// time on this connection, list our named features to one that knows
    /// them (even when there are none).
    fn greeted(&mut self, minor: u16) {
        self.peer_minor = Some(minor);
        if self.features_sent || minor < FEATURES_MINOR {
            return;
        }
        self.features_sent = true;
        let frame = tuna_shell_control::encode_frame(&Message::Features {
            names: features::ours(),
        });
        // Not `write_message`: its redial would greet a new peer from inside
        // the old one's `Hello`. After a failure part of the frame may be
        // out, so end the connection: the reader still gets what has
        // arrived, then the end of the stream, and redials.
        if self.stream.write_all(&frame).is_err() {
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        }
    }

    /// Whether the compositor listed the named feature `F`; `None` until
    /// this connection says so.
    pub fn peer_supports<F: Feature>(&self) -> Option<bool> {
        match &self.peer_features {
            Some(features) => Some(features.supports::<F>()),
            // An older compositor never sends a list.
            None => (self.peer_minor? < FEATURES_MINOR).then_some(false),
        }
    }

    /// Send a named feature's payload as a command. Returns the request id,
    /// or `None`, with nothing sent, for a compositor without `F`.
    /// `WouldBlock` until it says which it is: send again after
    /// [`Handled::Features`].
    pub fn send_feature<F: Feature>(&mut self, value: &F) -> Result<Option<u64>, ControlError> {
        if !self.peer_supports::<F>().ok_or(ControlError::WouldBlock)? {
            return Ok(None);
        }
        let body = features::encode(value)?;
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::Feature {
                name: F::NAME.to_owned(),
                body,
            },
        })?;
        Ok(Some(id))
    }

    /// Handshake: send `Hello`, expect a compatible `Hello` reply.
    ///
    /// On a blocking stream (or a peer that already replied) this
    /// completes in one call; on a nonblocking stream with no reply
    /// waiting it surfaces `WouldBlock` from the read half — retry
    /// [`ControlClient::await_hello`] once the socket is readable.
    pub fn hello(&mut self) -> Result<(), ControlError> {
        self.send_hello()?;
        self.await_hello()
    }

    /// Ask for a full snapshot: re-send `Hello`, the resync signal (the
    /// protocol has no dedicated snapshot-request opcode). The flag stays
    /// set until the answering `Snapshot` is applied.
    pub fn request_snapshot(&mut self) -> Result<(), ControlError> {
        self.send_hello()
    }

    /// Activate one window by id with its latest token (002 T2).
    ///
    /// Selects in the shadow model first, so the activation target is
    /// explicit — callers holding their own view state (the host model)
    /// must not assume the shadow shares their selection. Unknown ids
    /// fail before anything is sent. Returns the request id for
    /// `CommandResult` correlation.
    pub fn activate_window(&mut self, window: u64) -> Result<u64, ControlError> {
        if !self.model.select_window(window) {
            return Err(ControlError::Unexpected(format!(
                "window {window} not in snapshot"
            )));
        }
        self.activate_selected()
    }

    /// Activate the currently selected window with its latest token.
    ///
    /// Overview flow: [`select_window`](crate::model::ShellModel::select_window)
    /// first, then this. The token comes from the shadow `WindowInfo` of
    /// the last snapshot or delta — never cached across resyncs, since
    /// every snapshot mints fresh one-use tokens. Returns the request id
    /// for `CommandResult` correlation.
    pub fn activate_selected(&mut self) -> Result<u64, ControlError> {
        let window = self
            .model
            .selected()
            .ok_or_else(|| ControlError::AppConstraint("no selected window to activate".into()))?;
        let token = self
            .shadow_windows
            .iter()
            .find(|w| w.id == window)
            .map(|w| ActivationToken::new(w.activation_token.clone()))
            .ok_or_else(|| {
                ControlError::Unexpected(format!("no activation token for window {window}"))
            })?;
        self.send_activation(token)
    }

    /// Ask the compositor to flip the overview intent (002 T2).
    ///
    /// The overview answers Enter-on-empty and post-activation dismissal
    /// through this: the shell never flips its flag locally and waits
    /// for the compositor's `Overview` broadcast instead. Returns the
    /// request id for `CommandResult` correlation.
    pub fn toggle_overview(&mut self) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::ToggleOverview,
        })?;
        Ok(id)
    }

    /// The hover-click chooser's pick for the next dwell.
    pub fn set_dwell_click_type(
        &mut self,
        click: tuna_shell_control::DwellClick,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetDwellClickType { click },
        })?;
        Ok(id)
    }

    /// Publish the Screen Reader preference to the owning compositor.
    pub fn set_screen_reader(&mut self, enabled: bool) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetScreenReader { enabled },
        })?;
        Ok(id)
    }

    /// Type one on-screen keyboard action into the focused client.
    pub fn osk_input(&mut self, input: tuna_shell_control::OskInput) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::OskInput { input },
        })?;
        Ok(id)
    }

    /// Move the cursor within the screenshot overlay after keyboard selection.
    pub fn move_screenshot_pointer(&mut self, x: f64, y: f64) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::MoveScreenshotPointer {
                x: x.floor() as i32,
                y: y.floor() as i32,
            },
        })?;
        Ok(id)
    }

    /// Send GNOME's input settings (#60). Returns the request id.
    pub fn set_input_settings(
        &mut self,
        settings: tuna_shell_control::InputSettings,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        let fixed_count =
            (!settings.workspace_policy.dynamic).then_some(settings.workspace_policy.fixed_count);
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetInputSettings(Box::new(settings)),
        })?;
        self.model.set_fixed_workspace_count(fixed_count);
        Ok(id)
    }

    /// Name the windows the compositor blurs behind as a whole (Blur my
    /// Shell's applications). Returns the request id.
    pub fn set_blur_windows(
        &mut self,
        apps: Vec<String>,
        all: bool,
        except: Vec<String>,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetBlurWindows { apps, all, except },
        })?;
        Ok(id)
    }

    /// `org.tuna.shell.clipboard`'s history settings (#1556). Returns
    /// the request id.
    pub fn set_clipboard_history(
        &mut self,
        enabled: bool,
        max_items: u32,
        max_age_secs: u32,
        sensitive_max_age_secs: u32,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetClipboardHistory {
                enabled,
                max_items,
                max_age_secs,
                sensitive_max_age_secs,
            },
        })?;
        Ok(id)
    }

    /// Act on the clipboard history (#1556). Returns the request id.
    pub fn clipboard_history(
        &mut self,
        action: tuna_shell_control::ClipboardHistoryAction,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::ClipboardHistory { action },
        })?;
        Ok(id)
    }

    /// Update `org.tuna.shell.launcher` `clipboard-history-allowed-clients` and
    /// `clipboard-history-denied-clients` in the compositor (#1651). Returns the request id.
    pub fn set_clipboard_history_clients(
        &mut self,
        allowed: Vec<String>,
        denied: Vec<String>,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetClipboardHistoryClients { allowed, denied },
        })?;
        Ok(id)
    }

    /// Answer the compositor's pending clipboard-history consent request (#1651).
    /// `allow` is `None` when the prompt was closed unanswered.
    pub fn clipboard_consent(
        &mut self,
        request: u64,
        allow: Option<bool>,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::ClipboardConsent { request, allow },
        })?;
        Ok(id)
    }

    /// Dash to Dock's pressure threshold for the hidden dock's edge (0:
    /// off). Returns the request id.
    pub fn set_dock_pressure(&mut self, threshold: u32) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetDockPressure { threshold },
        })?;
        Ok(id)
    }

    /// Where Activities is on the primary panel, in logical pixels from
    /// its leading edge. Returns the request id.
    pub fn set_activities_bounds(&mut self, start: u32, width: u32) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetActivitiesBounds { start, width },
        })?;
        Ok(id)
    }

    /// Send Blur my Shell's sigma and brightness (thousandths). Returns
    /// the request id.
    pub fn set_blur_style(
        &mut self,
        sigma: u32,
        brightness_milli: u32,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetBlurStyle {
                sigma,
                brightness_milli,
            },
        })?;
        Ok(id)
    }

    /// Send the effects of Blur my Shell's pipeline. A compositor older
    /// than 0.91 cannot decode the refraction and gets the rest.
    /// `WouldBlock` until the compositor's `Hello` says which it is: send
    /// again after it. Returns the request id.
    pub fn set_blur_effects(
        &mut self,
        effects: tuna_shell_control::BlurEffects,
    ) -> Result<u64, ControlError> {
        let kind = if self.peer_draws_refraction()? {
            CommandKind::SetRefractedBlurEffects { effects }
        } else {
            CommandKind::SetBlurEffects {
                effects: effects.without_refraction(),
            }
        };
        let id = self.alloc_request_id();
        self.write_message(&Message::Command { id, kind })?;
        Ok(id)
    }

    /// Send one shell part's blur style, as
    /// [`set_blur_effects`](Self::set_blur_effects) sends the effects.
    /// Returns the request id.
    pub fn set_blur_part_style(
        &mut self,
        style: tuna_shell_control::BlurPartStyle,
    ) -> Result<u64, ControlError> {
        let kind = if self.peer_draws_refraction()? {
            CommandKind::SetRefractedBlurPartStyle { style }
        } else {
            CommandKind::SetBlurPartStyle {
                style: style.without_refraction(),
            }
        };
        let id = self.alloc_request_id();
        self.write_message(&Message::Command { id, kind })?;
        Ok(id)
    }

    /// Whether the compositor takes the refracted blur commands (0.91);
    /// `WouldBlock` while its minor is unknown.
    fn peer_draws_refraction(&self) -> Result<bool, ControlError> {
        self.peer_minor
            .map(|minor| minor >= 91)
            .ok_or(ControlError::WouldBlock)
    }

    /// Blur my Shell's overview: the wallpaper blurred with `sigma` and
    /// dimmed to `brightness_milli` behind the overview, or GNOME's flat
    /// backdrop (`None`). Returns the request id.
    pub fn set_overview_blur(&mut self, blur: Option<(u32, u32)>) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        let (sigma, brightness_milli) = blur.unwrap_or((0, 1000));
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetOverviewBlur {
                enabled: blur.is_some(),
                sigma,
                brightness_milli,
            },
        })?;
        Ok(id)
    }

    /// Blur my Shell's lockscreen: the lock background blurred with
    /// `sigma` and dimmed to `brightness_milli`, or GNOME's own look
    /// (`None`). Returns the request id.
    pub fn set_lock_blur(&mut self, blur: Option<(u32, u32)>) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        let (sigma, brightness_milli) = blur.unwrap_or((0, 0));
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetLockBlur {
                enabled: blur.is_some(),
                sigma,
                brightness_milli,
            },
        })?;
        Ok(id)
    }

    /// Send the wellbeing grayscale/fade pair in one protocol command.
    pub fn set_wellbeing_effects(
        &mut self,
        grayscale: bool,
        fade: bool,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetWellbeingEffects { grayscale, fade },
        })?;
        Ok(id)
    }

    /// Reconcile desired effects with a correlated Applied result in this
    /// connection generation. One pending request bounds wire traffic; a lost
    /// reply expires after five seconds. Superseded results cannot acknowledge
    /// the current desired pair. Reconnect invalidates both caches.
    pub fn reconcile_wellbeing_effects(
        &mut self,
        grayscale: bool,
        fade: bool,
    ) -> Result<bool, ControlError> {
        let pair = (grayscale, fade);
        if let Some((_, pending_pair, deadline)) = self.wellbeing_pending {
            if pending_pair == pair && Instant::now() < deadline {
                return Ok(false);
            }
            self.wellbeing_pending = None;
        }
        if self.wellbeing_applied == Some(pair) {
            return Ok(true);
        }
        let id = self.set_wellbeing_effects(grayscale, fade)?;
        self.wellbeing_applied = None;
        self.wellbeing_pending = Some((id, pair, Instant::now() + Duration::from_secs(5)));
        Ok(false)
    }

    /// Tell the compositor whether the parental session limit is reached:
    /// while it is, nothing unlocks the session (#1637). Returns the request
    /// id.
    pub fn set_parental_lock(&mut self, locked: bool) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetParentalLock { locked },
        })?;
        Ok(id)
    }

    /// Reconcile the parental lock as
    /// [`reconcile_wellbeing_effects`](Self::reconcile_wellbeing_effects)
    /// does the effects: `true` once this connection's compositor applied
    /// `locked`. `WouldBlock` until its `Hello`: send again after it. One
    /// older than 0.95 cannot decode the command and is sent nothing; there
    /// is nothing left to do for it, so that is `true` too.
    pub fn reconcile_parental_lock(&mut self, locked: bool) -> Result<bool, ControlError> {
        if self.peer_minor.ok_or(ControlError::WouldBlock)? < 95 {
            return Ok(true);
        }
        if let Some((_, pending, deadline)) = self.parental_pending {
            if pending == locked && Instant::now() < deadline {
                return Ok(false);
            }
            self.parental_pending = None;
        }
        if self.parental_applied == Some(locked) {
            return Ok(true);
        }
        let id = self.set_parental_lock(locked)?;
        self.parental_applied = None;
        self.parental_pending = Some((id, locked, Instant::now() + Duration::from_secs(5)));
        Ok(false)
    }

    /// Local connection identity, advanced when a fresh socket replaces a peer.
    pub fn connection_generation(&self) -> u64 {
        self.connection_generation
    }

    /// Tell the compositor whether the overview shows the app grid, so
    /// it draws the workspaces as thumbnails. Returns the request id.
    pub fn set_overview_app_grid(&mut self, active: bool) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetOverviewAppGrid { active },
        })?;
        Ok(id)
    }

    /// Tell the compositor whether overview search shows results, so
    /// it hides the workspace view meanwhile. Returns the request id.
    pub fn set_overview_search(&mut self, active: bool) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetOverviewSearch { active },
        })?;
        Ok(id)
    }

    /// Lock after `ms` of idle time, `0` for never: GNOME's
    /// `idle-delay`, `lock-enabled` and `lock-delay` as the shell
    /// derives them (#63). Returns the request id.
    pub fn set_idle_timeout(&mut self, ms: u64) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetIdleTimeout { ms },
        })?;
        Ok(id)
    }

    /// Ask the compositor to lock the session at once (manual lock
    /// from the shell).
    ///
    /// The shell trigger surface calls this: like `toggle_overview`
    /// it carries no activation token (the shell is a trusted local
    /// peer and locking hides rather than reveals), it is
    /// idempotent, and the compositor answers with a `CommandResult`
    /// plus a locked, content-free snapshot the [`locked`](Self::locked)
    /// display value mirrors. Returns the request id for
    /// `CommandResult` correlation.
    pub fn lock(&mut self) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::Lock,
        })?;
        Ok(id)
    }

    /// Replace the compositor's accelerator grabs (org.gnome.Shell's
    /// GrabAccelerators) with their GNOME flags, the full set each time.
    /// Returns the request id.
    pub fn set_accelerator_grabs(
        &mut self,
        grabs: Vec<tuna_shell_control::AcceleratorGrab>,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetAcceleratorGrabs { grabs },
        })?;
        Ok(id)
    }

    /// Make `workspace` active (GNOME's workspace keys). Returns the
    /// request id.
    pub fn focus_workspace(&mut self, workspace: u32) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::FocusWorkspace {
                workspace: u64::from(workspace),
            },
        })?;
        Ok(id)
    }

    /// Tell the compositor a workspace key ran into the first (`-1`) or
    /// last (`1`) workspace (0.84). Returns the request id.
    pub fn workspace_edge(&mut self, direction: i32) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::WorkspaceEdge { direction },
        })?;
        Ok(id)
    }

    /// Answer the compositor's pending shortcut consent request.
    pub fn shortcut_consent(&mut self, request: u64, allow: bool) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::ShortcutConsent { request, allow },
        })?;
        Ok(id)
    }

    /// Answer the display-change dialog: Keep Changes (`true`) or Revert
    /// Settings (`false`).
    pub fn complete_display_change(&mut self, keep: bool) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::CompleteDisplayChange { keep },
        })?;
        Ok(id)
    }

    /// GNOME's switch-monitor popup choice (`MonitorManager.switch_config`):
    /// the compositor applies mutter's layout for it. The result is
    /// `Applied` once it accepted the request, not once the monitors
    /// changed; the popup learns the outcome from
    /// [`Handled::MonitorSwitch`].
    pub fn switch_monitor(
        &mut self,
        config: tuna_shell_control::MonitorSwitchConfig,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SwitchMonitor { config },
        })?;
        Ok(id)
    }

    /// Mutter's `rotate-monitor` (`XF86RotateWindows`, #1536): step the
    /// built-in panel to its next transform as a temporary configuration.
    pub fn rotate_monitor(&mut self) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::RotateMonitor,
        })?;
        Ok(id)
    }

    /// Tuna's `power-off-monitors` key (#2031): turn the displays off
    /// until the next input.
    pub fn power_off_monitors(&mut self) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::PowerOffMonitors,
        })?;
        Ok(id)
    }

    /// A wheel step over the top bar in scroll mode (0.97, #2010): focus
    /// the column to the right (`1`) or left (`-1`) of the focused one.
    /// Returns the request id, or `None` for a compositor older than 0.97:
    /// it cannot decode the command and is sent nothing. `WouldBlock` until
    /// the compositor's `Hello` says which it is.
    pub fn focus_strip_column(&mut self, step: i32) -> Result<Option<u64>, ControlError> {
        if self.peer_minor.ok_or(ControlError::WouldBlock)? < 97 {
            return Ok(None);
        }
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::FocusStripColumn { step },
        })?;
        Ok(Some(id))
    }

    /// Ask the compositor to show the pad OSD for `target`
    /// (`org.gnome.Shell.Wacom.PadOsd.Show` or the pad chooser). The
    /// result is `Denied` when the pad is unknown or has no layout.
    pub fn request_pad_osd(
        &mut self,
        target: PadOsdTarget,
        edition_mode: bool,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::RequestPadOsd {
                target,
                edition_mode,
            },
        })?;
        Ok(id)
    }

    /// Tell the compositor the pad OSD for `pad` closed, for any reason.
    pub fn pad_osd_closed(&mut self, pad: u32) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::PadOsdClosed { pad },
        })?;
        Ok(id)
    }

    /// Tell the compositor the panel menu closing now goes unanimated
    /// (`PanelMenu.Button.vfunc_hide`): draw no BoxPointer close for it.
    pub fn close_menu_unanimated(&mut self) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::CloseMenuUnanimated,
        })?;
        Ok(id)
    }

    /// Answer the close dialog over `window`: gnome-shell's Force Quit
    /// (`ForceClose`) or Wait (0.50).
    pub fn respond_close_dialog(
        &mut self,
        window: u64,
        response: tuna_shell_control::CloseDialogResponse,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::RespondCloseDialog { window, response },
        })?;
        Ok(id)
    }

    /// Wake the locked, blanked screen for a lock-screen notification
    /// (screenShield.js `_wakeUpScreen`, #348; 0.55). The compositor
    /// denies it unless the session is locked.
    pub fn wake_up_screen(&mut self) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::WakeUpScreen,
        })?;
        Ok(id)
    }

    /// Name this shell's session-bus connection (its unique name, `:1.N`)
    /// to the compositor, which then admits D-Bus calls as the shell from
    /// that connection only (0.52, ADR 0010). Kept and declared again
    /// after every redial. Returns the request id.
    pub fn declare_bus_name(&mut self, unique_name: String) -> Result<u64, ControlError> {
        self.bus_name = Some(unique_name.clone());
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::DeclareBusName { unique_name },
        })?;
        Ok(id)
    }

    /// The user stopped a remote access grant from the screen sharing
    /// indicator (0.54): the compositor revokes it for good.
    pub fn stop_remote_access(
        &mut self,
        kind: tuna_shell_control::RemoteAccessKind,
        grant: u64,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::StopRemoteAccess { kind, id: grant },
        })?;
        Ok(id)
    }

    /// Carry out one of GNOME's window-menu actions. Returns the request id.
    pub fn window_action(
        &mut self,
        window: u64,
        action: tuna_shell_control::WindowAction,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::WindowAction { window, action },
        })?;
        Ok(id)
    }

    /// Replace global logical minimize targets published by the dash.
    pub fn set_window_icon_geometries(
        &mut self,
        geometries: Vec<tuna_shell_control::WindowIconGeometry>,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetWindowIconGeometries { geometries },
        })?;
        Ok(id)
    }

    /// An app launch's startup sequence (mutter's `MetaLaunchContext`,
    /// #1193): the compositor shows the busy cursor until a window of
    /// `app_id` (the desktop id without `.desktop`) maps or 15 s pass.
    pub fn begin_startup_sequence(&mut self, app_id: &str) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::BeginStartupSequence {
                app_id: app_id.trim_end_matches(".desktop").to_owned(),
                wm_class: None,
            },
        })?;
        Ok(id)
    }

    /// Where the switcher's window thumbnails sit (empty: none).
    pub fn set_switcher_thumbnails(
        &mut self,
        thumbnails: Vec<tuna_shell_control::SwitcherThumbnail>,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetSwitcherThumbnails { thumbnails },
        })?;
        Ok(id)
    }

    /// The switcher's chords (GNOME's rebindable switcher keys).
    pub fn set_switcher_keys(
        &mut self,
        keys: Vec<tuna_shell_control::SwitcherKey>,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetSwitcherKeys { keys },
        })?;
        Ok(id)
    }

    /// Make the keymap's layout `index` the active one, whichever is
    /// active now. Returns the request id.
    pub fn set_input_source(&mut self, index: u32) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::SetInputSource { index },
        })?;
        self.input_source_pending = Some(id);
        Ok(id)
    }

    /// Offer the lock screen's password (ext-session-lock prompt). The
    /// compositor verifies it off its loop through PAM and answers
    /// `Applied` once the session is unlocked or `Denied` when the
    /// password was wrong; the unlocked snapshot follows an `Applied`.
    /// Credentials are never replayed after an uncertain write or reconnect.
    /// An uncertain stream is shut down; after resnapshot only a new explicit
    /// call can send another password. Owned input/frame buffers are wiped.
    /// The password is never logged (`Secret` redacts its `Debug`).
    /// Returns the request id for `CommandResult` correlation.
    pub fn unlock(&mut self, password: String) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        let frame =
            tuna_shell_control::encode_unlock_frame(id, tuna_shell_control::Secret(password))?;
        if self.auth_needs_snapshot {
            return Err(ControlError::Unexpected(
                "authentication requires a fresh snapshot".into(),
            ));
        }
        // No cross-generation resend, including a partial write/WouldBlock.
        self.write_auth_frame(frame.as_bytes())?;
        Ok(id)
    }

    /// Start one lock-screen authentication conversation (GDM's
    /// `BeginVerificationForUser`; the compositor picks the user). Its
    /// steps arrive as [`Handled::AuthEvent`] with the returned id, and one
    /// `CommandResult` for that id ends it (`Applied` unlocked). Like
    /// [`unlock`](Self::unlock), never sent across a reconnect before the
    /// fresh snapshot.
    pub fn begin_verification(
        &mut self,
        service: tuna_shell_control::AuthService,
    ) -> Result<u64, ControlError> {
        if self.auth_needs_snapshot {
            return Err(ControlError::Unexpected(
                "authentication requires a fresh snapshot".into(),
            ));
        }
        let id = self.alloc_request_id();
        let frame = tuna_shell_control::encode_frame(&Message::Command {
            id,
            kind: CommandKind::BeginVerification { service },
        });
        self.write_auth_frame(&frame)?;
        Ok(id)
    }

    /// Answer the outstanding query `sequence` of `service` (GDM's
    /// `AnswerQuery`). Same dedicated, never-replayed writer and wiped
    /// buffer as [`unlock`](Self::unlock); the answer is never logged.
    pub fn answer_query(
        &mut self,
        service: tuna_shell_control::AuthService,
        sequence: u32,
        answer: String,
    ) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        let frame = tuna_shell_control::encode_answer_frame(
            id,
            service,
            sequence,
            tuna_shell_control::Secret(answer),
        )?;
        if self.auth_needs_snapshot {
            return Err(ControlError::Unexpected(
                "authentication requires a fresh snapshot".into(),
            ));
        }
        self.write_auth_frame(frame.as_bytes())?;
        Ok(id)
    }

    /// Stop every conversation this client started (GDM's `Cancel`).
    pub fn cancel_verification(&mut self) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        let frame = tuna_shell_control::encode_frame(&Message::Command {
            id,
            kind: CommandKind::CancelVerification,
        });
        self.write_auth_frame(&frame)?;
        Ok(id)
    }

    /// Authentication frames are never resent: an uncertain write shuts the
    /// stream down and requires a fresh snapshot, like [`unlock`](Self::unlock).
    fn write_auth_frame(&mut self, frame: &[u8]) -> Result<(), ControlError> {
        let written = if self.closed {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "control connection closed",
            ))
        } else {
            self.stream.write_all(frame)
        };
        if let Err(error) = written {
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
            self.auth_needs_snapshot = true;
            self.read_buf.clear();
            self.revision = None;
            self.needs_snapshot = true;
            return Err(error.into());
        }
        Ok(())
    }

    /// Ask the compositor to close a window (dock quit). Like
    /// `toggle_overview` this carries no activation token: closing is
    /// not focus, and unknown ids come back `Denied`. Callers must
    /// already hold the id from their own view state. Returns the
    /// request id for `CommandResult` correlation.
    pub fn close_window(&mut self, window: u64) -> Result<u64, ControlError> {
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::CloseWindow { window },
        })?;
        Ok(id)
    }

    /// Request activation of the currently selected window.
    ///
    /// Builds the schema `Command` carrying the compositor-minted
    /// `token` (a raw Wayland serial is never sufficient) and returns the
    /// request id so the caller can correlate the later `CommandResult`.
    /// The target is the model's selected window — the overview-list
    /// behavior this mirrors always activates out of an explicit
    /// selection. Prefer [`activate_selected`](Self::activate_selected),
    /// which sources the token from the latest shadow state.
    pub fn send_activation(&mut self, token: ActivationToken) -> Result<u64, ControlError> {
        let window = self
            .model
            .selected()
            .ok_or_else(|| ControlError::AppConstraint("no selected window".into()))?;
        let id = self.alloc_request_id();
        self.write_message(&Message::Command {
            id,
            kind: CommandKind::ActivateWindow { window, token },
        })?;
        Ok(id)
    }

    /// Read one frame and apply it, surfacing `WouldBlock` when no
    /// complete frame is available yet. A closed connected peer triggers
    /// a fresh Hello even when the user sends no command. Failed idle
    /// redials are spaced by 250 ms; ordinary reads and sends never wait.
    pub fn poll(&mut self) -> Result<Handled, ControlError> {
        // A closed client never reads its old stream again: after a decode
        // failure that stream is desynchronised yet still open, so a redial
        // that failed or waited out its cooldown must be retried, not skipped.
        let read = if self.closed && self.socket_path.is_some() {
            Err(ControlError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "control connection closed",
            )))
        } else {
            self.read_frame()
        };
        match read {
            Ok(msg) => self.handle_message(msg),
            Err(e)
                if self.socket_path.is_some()
                    && match &e {
                        ControlError::Io(e) => {
                            is_dead_peer(e) || e.kind() == io::ErrorKind::UnexpectedEof
                        }
                        // The stream is desynchronised: only a redial recovers.
                        ControlError::Decode(_) => true,
                        _ => false,
                    } =>
            {
                self.input_method_admission = InputMethodAdmission::AwaitHello;
                self.native_outputs.clear();
                self.wellbeing_applied = None;
                self.wellbeing_pending = None;
                self.parental_applied = None;
                self.parental_pending = None;
                self.read_buf.clear();
                self.revision = None;
                self.needs_snapshot = true;
                self.auth_needs_snapshot = true;
                let now = Instant::now();
                if self
                    .next_poll_reconnect
                    .is_some_and(|deadline| now < deadline)
                {
                    return Err(ControlError::WouldBlock);
                }
                self.next_poll_reconnect = Some(now + REDIAL_INTERVAL);
                self.reconnect()?;
                // The hub must have a turn to accept Hello and produce
                // the snapshot. Do not spin or wait inside the UI loop.
                Err(ControlError::WouldBlock)
            }
            Err(e) => {
                // A nonblocking read commonly exposes the underlying I/O
                // variant. Ordinary EAGAIN or EINTR is transient readiness,
                // not peer loss.
                let transient = matches!(&e, ControlError::WouldBlock)
                    || matches!(&e, ControlError::Io(error)
                        if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted));
                if !transient {
                    self.input_method_admission = InputMethodAdmission::AwaitHello;
                    self.native_outputs.clear();
                }
                Err(e)
            }
        }
    }

    /// Apply one already-decoded message to client state.
    fn handle_message(&mut self, msg: Message) -> Result<Handled, ControlError> {
        match msg {
            Message::Hello { version } => {
                if version.is_compatible_with(&CURRENT_VERSION) {
                    self.greeted(version.minor);
                    self.input_method_admission = InputMethodAdmission::AwaitSnapshot;
                    Ok(Handled::Hello)
                } else {
                    self.input_method_admission = InputMethodAdmission::AwaitHello;
                    self.native_outputs.clear();
                    // Same-major decode already passed, so this is a newer
                    // minor we cannot speak: report it as typed, keep the
                    // model state untouched; input-method admission fails closed.
                    Ok(Handled::ServerError {
                        kind: ErrorKind::IncompatibleVersion,
                        message: format!(
                            "peer {}.{} is newer than ours {}.{}",
                            version.major,
                            version.minor,
                            CURRENT_VERSION.major,
                            CURRENT_VERSION.minor
                        ),
                    })
                }
            }
            Message::Snapshot {
                revision,
                windows,
                workspaces,
                locked,
            } => {
                self.shadow_windows = windows;
                self.shadow_workspaces = workspaces;
                self.locked = locked;
                self.lock_shown &= locked;
                self.model.apply_snapshot_view(snapshot_view(
                    &self.shadow_windows,
                    &self.shadow_workspaces,
                ));
                self.revision = Some(revision);
                self.needs_snapshot = false;
                self.auth_needs_snapshot = false;
                if self.input_method_admission != InputMethodAdmission::AwaitHello {
                    self.input_method_admission = InputMethodAdmission::Ready;
                }
                Ok(Handled::Snapshot { revision })
            }
            Message::Changes {
                from_revision,
                to_revision,
                ops,
            } => {
                if self.revision != Some(from_revision) {
                    // Resnapshot rule: never apply a delta onto the wrong
                    // base. Flag a fresh snapshot; the delta is dropped.
                    self.needs_snapshot = true;
                    return Ok(Handled::Gap {
                        have: self.revision,
                    });
                }
                apply_ops(&mut self.shadow_windows, &mut self.shadow_workspaces, &ops);
                self.model.apply_snapshot_view(snapshot_view(
                    &self.shadow_windows,
                    &self.shadow_workspaces,
                ));
                self.revision = Some(to_revision);
                Ok(Handled::Changes { to_revision })
            }
            Message::CommandResult { id, status } => {
                if self.input_source_pending == Some(id) {
                    self.input_source_pending = None;
                }
                if let Some((pending_id, pair, _)) = self.wellbeing_pending {
                    if pending_id == id {
                        self.wellbeing_pending = None;
                        if matches!(status, tuna_shell_control::CommandStatus::Applied) {
                            self.wellbeing_applied = Some(pair);
                        }
                    }
                }
                if let Some((pending_id, locked, _)) = self.parental_pending {
                    if pending_id == id {
                        self.parental_pending = None;
                        if matches!(status, tuna_shell_control::CommandStatus::Applied) {
                            self.parental_applied = Some(locked);
                        }
                    }
                }
                Ok(Handled::CommandResult { id, status })
            }
            Message::NativeOutputInventory { outputs } => {
                self.native_outputs = outputs;
                Ok(Handled::Outputs {
                    count: self.native_outputs.len(),
                })
            }
            Message::Outputs { outputs } => {
                // Structural state, not model truth — never touches
                // revision, `needs_snapshot`, or the window list. The
                // panel reconciles its per-output surfaces against the
                // stored list on its own tick.
                self.outputs = outputs;
                Ok(Handled::Outputs {
                    count: self.outputs.len(),
                })
            }
            Message::OverviewPreviews { previews, hovered } => {
                // UI state for the shell's preview chrome, like Overview.
                self.overview_previews = (previews, hovered);
                Ok(Handled::OverviewPreviews {
                    count: self.overview_previews.0.len(),
                })
            }
            Message::Environment { vars } => {
                // Apps the shell launches inherit these (DISPLAY once
                // XWayland is up). Not model truth, like Outputs.
                crate::apps::set_launch_environment(vars.clone());
                self.environment = vars;
                Ok(Handled::Environment {
                    count: self.environment.len(),
                })
            }
            Message::WindowMenu {
                window,
                x,
                y,
                maximized,
                above,
                sticky,
                workspace_left,
                workspace_right,
                mosaic_floated,
                mosaic_can_toggle,
                capture_excluded,
                strip_floated,
            } => Ok(Handled::WindowMenu(WindowMenuRequest {
                window,
                x,
                y,
                maximized,
                above,
                sticky,
                workspace_left,
                workspace_right,
                mosaic_floated,
                mosaic_can_toggle,
                capture_excluded,
                strip_floated,
            })),
            Message::PointerOutput { name } => {
                self.pointer_output = name;
                Ok(Handled::PointerOutput)
            }
            Message::StripLayout { layout } => Ok(Handled::StripLayout(layout)),
            Message::ShortcutConsent { request } => Ok(Handled::ShortcutConsent(request)),
            Message::ClipboardConsent { request } => Ok(Handled::ClipboardConsent(request)),
            Message::InputSourceChanged { index } => Ok(if self.input_source_pending.is_some() {
                Handled::InputSourceOvertaken
            } else {
                Handled::InputSourceChanged(index)
            }),
            Message::ConfirmDisplayChange { timeout_secs } => {
                Ok(Handled::ConfirmDisplayChange(timeout_secs))
            }
            Message::AuthEvent {
                request,
                service,
                event,
            } => Ok(Handled::AuthEvent {
                request,
                service,
                event,
            }),
            Message::ShowOsd {
                connector,
                icon,
                label,
            } => Ok(Handled::ShowOsd {
                connector,
                icon,
                label,
            }),
            Message::ShowPadOsd(osd) => Ok(Handled::ShowPadOsd(osd)),
            Message::PadOsdLabels { pad, labels } => Ok(Handled::PadOsdLabels { pad, labels }),
            Message::PadOsdInput { pad, event } => Ok(Handled::PadOsdInput { pad, event }),
            Message::ClosePadOsd { pad } => Ok(Handled::ClosePadOsd { pad }),
            Message::SeatTouchMode { touch_mode } => Ok(Handled::SeatTouchMode(touch_mode)),
            Message::OskGesture { phase } => Ok(Handled::OskGesture(phase)),
            Message::OverviewSwipe { state, settle_us } => {
                Ok(Handled::OverviewSwipe { state, settle_us })
            }
            Message::ShowCloseDialog {
                window,
                app_id,
                connector,
                x,
                y,
                width,
                height,
            } => Ok(Handled::ShowCloseDialog(CloseDialogRequest {
                window,
                app_id,
                connector,
                x,
                y,
                width,
                height,
            })),
            Message::HideCloseDialog { window } => Ok(Handled::HideCloseDialog(window)),
            Message::BackgroundMenu { connector, x, y } => {
                Ok(Handled::BackgroundMenu(BackgroundMenuRequest {
                    connector,
                    x,
                    y,
                }))
            }
            Message::LockScreenShown { shown } => {
                self.lock_shown = shown;
                Ok(Handled::LockScreenShown(shown))
            }
            Message::RemoteAccess { handles } => Ok(Handled::RemoteAccess(handles)),
            Message::MonitorSwitch {
                can_switch,
                has_builtin,
                current,
            } => Ok(Handled::MonitorSwitch {
                can_switch,
                has_builtin,
                current,
            }),
            Message::ResizePopup { popup } => Ok(Handled::ResizePopup(popup)),
            Message::Features { names } => {
                self.peer_features = Some(PeerFeatures::new(names));
                Ok(Handled::Features)
            }
            Message::Feature { name, body } => {
                if name == OverviewPreviewOpacities::NAME {
                    // An undecodable one leaves the previews opaque.
                    self.overview_preview_opacities =
                        features::decode::<OverviewPreviewOpacities>(&body)
                            .map(|value| value.previews)
                            .unwrap_or_default();
                } else if name == FloatingWindows::NAME {
                    // An undecodable one leaves the order to recency.
                    self.model.set_floating_windows(
                        features::decode::<FloatingWindows>(&body)
                            .map(|value| value.windows)
                            .unwrap_or_default(),
                    );
                } else if name == OverviewPreviewGlide::NAME {
                    // An undecodable one leaves the icon in the slot.
                    self.overview_preview_glide = features::decode::<OverviewPreviewGlide>(&body)
                        .ok()
                        .and_then(|value| value.glide);
                }
                Ok(Handled::Feature { name, body })
            }
            Message::KeyboardAidToggled { aid, enabled } => {
                Ok(Handled::KeyboardAidToggled { aid, enabled })
            }
            Message::DwellClickType { click } => Ok(Handled::DwellClickType(click)),
            Message::OnScreenKeyboard {
                focus,
                show,
                touch_auto,
            } => Ok(Handled::OnScreenKeyboard {
                focus,
                show,
                touch_auto,
            }),
            Message::HideInputPanel => Ok(Handled::HideInputPanel),
            Message::OskAutoShift { shift } => Ok(Handled::OskAutoShift(shift)),
            Message::WindowNearPanel { near } => Ok(Handled::WindowNearPanel(near)),
            Message::StripView { view } => Ok(Handled::StripView(view)),
            Message::WindowSandboxes { windows } => {
                self.model.set_sandboxes(windows.into_iter().collect());
                Ok(Handled::WindowSandboxes)
            }
            Message::StripMinimap { map } => Ok(Handled::StripMinimap(map)),
            Message::OverviewWindowDrag { dragging } => Ok(Handled::OverviewWindowDrag(dragging)),
            Message::DockPressure { output } => Ok(Handled::DockPressure { output }),
            Message::ClipboardHistory { current, items } => {
                Ok(Handled::ClipboardHistory { current, items })
            }
            Message::ClipboardRevealed { id, text } => Ok(Handled::ClipboardRevealed { id, text }),
            Message::DockOverlap {
                output,
                any,
                focused_app,
                maximized,
                fullscreen,
            } => Ok(Handled::DockOverlap {
                output,
                any,
                focused_app,
                maximized,
                fullscreen,
            }),
            Message::WindowAttention {
                window,
                demands_attention,
                urgent,
            } => Ok(Handled::WindowAttention {
                window,
                demands_attention,
                urgent,
            }),
            Message::PointerTimeout {
                kind,
                duration_ms,
                clicked,
                x,
                y,
            } => Ok(Handled::PointerTimeout {
                kind,
                duration_ms,
                clicked,
                x,
                y,
            }),
            Message::ScreenReader { state } => Ok(Handled::ScreenReader(state)),
            Message::WorkspacePopup { index, count } => {
                Ok(Handled::WorkspacePopup { index, count })
            }
            Message::WorkspaceProgress {
                position,
                duration_us,
            } => Ok(Handled::WorkspaceProgress {
                position,
                duration_us,
            }),
            Message::AcceleratorDeactivated { action, time, mode } => {
                // A GRAB_TRIGGER_RELEASE grab's release: UI state only.
                Ok(Handled::AcceleratorDeactivated { action, time, mode })
            }
            Message::AcceleratorActivated { action, time, mode } => {
                // A grabbed key combination: the shell signals its D-Bus
                // owner. UI state; never touches the model.
                Ok(Handled::Accelerator { action, time, mode })
            }
            Message::Overview { open } => {
                // 002 R1: overview intent is UI state, not model truth —
                // never touches revision, `needs_snapshot`, or the window
                // list.
                self.model.set_overview_open(open);
                Ok(Handled::Overview { open })
            }
            Message::Switcher { action } => {
                // 002 workspaces: switcher drive is UI state too — never
                // touches revision or `needs_snapshot`. A commit selects
                // and activates through the token path, like the
                // overview's Enter path.
                let selection = match action {
                    SwitcherAction::Step { forward } => self.model.switcher_step(forward),
                    SwitcherAction::StepAllWindows { forward } => {
                        self.model.switcher_step_all_windows(forward)
                    }
                    SwitcherAction::Cycle { forward, group } => {
                        self.model.cycle_window(forward, group)
                    }
                    SwitcherAction::StepWindow { forward } => {
                        self.model.switcher_step_window(forward)
                    }
                    SwitcherAction::Key { keysym } => {
                        match self.model.switcher_key(keysym) {
                            crate::model::SwitcherEffect::None => {}
                            crate::model::SwitcherEffect::CloseWindow(id) => {
                                self.close_window(id)?;
                            }
                            crate::model::SwitcherEffect::QuitApp(ids) => {
                                for id in ids {
                                    self.close_window(id)?;
                                }
                            }
                        }
                        self.model.switcher_selection()
                    }
                    SwitcherAction::Cancel => {
                        self.model.switcher_cancel();
                        None
                    }
                    SwitcherAction::Commit => self.model.switcher_commit(),
                };
                if matches!(
                    action,
                    SwitcherAction::Commit | SwitcherAction::Cycle { .. }
                ) {
                    if let Some(id) = selection {
                        self.activate_window(id)?;
                    }
                }
                Ok(Handled::Switcher { action, selection })
            }
            Message::Error { kind, message } => {
                if kind == ErrorKind::IncompatibleVersion {
                    self.input_method_admission = InputMethodAdmission::AwaitHello;
                    self.native_outputs.clear();
                }
                if kind == ErrorKind::RevisionGap {
                    // Compositor-side gap signal: same handling as a local
                    // `from_revision` mismatch.
                    self.needs_snapshot = true;
                    Ok(Handled::Gap {
                        have: self.revision,
                    })
                } else {
                    Ok(Handled::ServerError { kind, message })
                }
            }
            Message::Command { id, .. } => Err(ControlError::Unexpected(format!(
                "compositor sent shell-side Command id {id}"
            ))),
        }
    }

    /// Encode and write one frame. `WouldBlock` propagates to the caller.
    ///
    /// Existing NONCREDENTIAL recovery resends after one fresh Hello. Its
    /// partial-write semantics need a separate audit. Credentials never use
    /// this path and are explicitly refused before generic serialization.
    fn write_message(&mut self, msg: &Message) -> Result<(), ControlError> {
        if matches!(
            msg,
            Message::Command {
                kind: CommandKind::Unlock { .. } | CommandKind::AnswerQuery { .. },
                ..
            }
        ) {
            return Err(ControlError::Unexpected(
                "credentials require the dedicated writer".into(),
            ));
        }
        let frame = tuna_shell_control::encode_frame(msg);
        // A decode failure closes the client while its stream is still open
        // and desynchronised: redial instead of writing onto it.
        if self.closed && self.socket_path.is_some() {
            self.reconnect()?;
            return self.resend_after_redial(msg, &frame);
        }
        match self.stream.write_all(&frame) {
            Ok(()) => Ok(()),
            Err(e) if is_dead_peer(&e) && self.socket_path.is_some() => {
                self.reconnect()?;
                self.resend_after_redial(msg, &frame)
            }
            Err(e) => Err(e.into()),
        }
    }

    fn resend_after_redial(&mut self, msg: &Message, frame: &[u8]) -> Result<(), ControlError> {
        // Chosen for the old peer's minor; the new one may differ.
        if matches!(
            msg,
            Message::Command {
                kind: CommandKind::SetRefractedBlurEffects { .. }
                    | CommandKind::SetRefractedBlurPartStyle { .. }
                    | CommandKind::SetBlurEffects { .. }
                    | CommandKind::SetBlurPartStyle { .. }
                    | CommandKind::FocusStripColumn { .. }
                    | CommandKind::Feature { .. },
                ..
            }
        ) {
            return Err(ControlError::WouldBlock);
        }
        self.stream.write_all(frame)?;
        Ok(())
    }

    /// Redial the hub after an eviction: fresh stream, cleared buffers
    /// and revision, then `Hello` — the resync signal, which the hub
    /// answers with its own `Hello` plus a full snapshot through the
    /// normal poll path (which already accepts both mid-session). Never
    /// blocks awaiting that answer; the request-id counter keeps
    /// incrementing so no id is ever reused across the boundary.
    ///
    /// Uses a raw write for the greeting, never [`write_message`](Self::write_message):
    /// a redial that is itself dead must surface its error, not recurse.
    fn reconnect(&mut self) -> Result<(), ControlError> {
        self.input_method_admission = InputMethodAdmission::AwaitHello;
        self.native_outputs.clear();
        let path = self.socket_path.clone().ok_or_else(|| {
            ControlError::Unexpected("reconnect without a socket path".to_owned())
        })?;
        let stream = UnixStream::connect(&path)?;
        stream.set_nonblocking(true)?;
        self.stream = stream;
        self.connection_generation = self.connection_generation.wrapping_add(1);
        self.peer_minor = None;
        self.peer_features = None;
        self.overview_preview_opacities.clear();
        self.model.set_floating_windows(Vec::new());
        self.overview_preview_glide = None;
        self.features_sent = false;
        self.closed = false;
        self.desynchronised = false;
        self.auth_needs_snapshot = true;
        self.input_source_pending = None;
        self.wellbeing_applied = None;
        self.wellbeing_pending = None;
        self.parental_applied = None;
        self.parental_pending = None;
        self.read_buf.clear();
        self.revision = None;
        self.needs_snapshot = true;
        let mut frame = tuna_shell_control::encode_frame(&Message::Hello {
            version: CURRENT_VERSION,
        });
        // The new session knows no bus name: declare it right behind Hello.
        if let Some(unique_name) = self.bus_name.clone() {
            let id = self.alloc_request_id();
            frame.extend(tuna_shell_control::encode_frame(&Message::Command {
                id,
                kind: CommandKind::DeclareBusName { unique_name },
            }));
        }
        self.stream.write_all(&frame)?;
        Ok(())
    }

    /// Read one complete frame, buffering partial reads. Returns
    /// `WouldBlock` (as [`ControlError::Io`]) when no complete frame is
    /// available yet; oversize/validation failures surface immediately
    /// without waiting for more bytes.
    fn read_frame(&mut self) -> Result<Message, ControlError> {
        loop {
            let decoded = match framing::complete_frame_len(&self.read_buf) {
                Ok(Some(total)) => Some(
                    tuna_shell_control::decode_frame(&self.read_buf[..total])
                        .map(|m| (m, total))
                        .map_err(ControlError::from),
                ),
                Ok(None) => None,
                Err(e) => Some(Err(ControlError::Decode(e.into()))),
            };
            match decoded {
                Some(Ok((msg, total))) => {
                    self.read_buf.drain(..total);
                    return Ok(msg);
                }
                Some(Err(e)) => {
                    if matches!(e, ControlError::Decode(_)) {
                        // A bad frame never leaves the buffer: the stream
                        // is desynchronised, so only a redial recovers.
                        // Mark it closed only when a redial exists: with
                        // no socket path the peer has not hung up, and
                        // the shell's drain must still see an open but
                        // unusable connection so it restarts on the
                        // undecodable frame instead of redialing a socket
                        // that is not there.
                        if self.socket_path.is_some() {
                            self.closed = true;
                            self.desynchronised = true;
                        }
                    }
                    return Err(e);
                }
                None => {}
            }
            let mut chunk = [0u8; 8192];
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    self.closed = true;
                    self.native_outputs.clear();
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "control connection closed",
                    )
                    .into());
                }
                Ok(n) => self.read_buf.extend_from_slice(&chunk[..n]),
                Err(e) => {
                    if !matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) {
                        self.closed = true;
                        self.native_outputs.clear();
                    }
                    return Err(ControlError::Io(e));
                }
            }
        }
    }

    /// Hand out the next shell-chosen request id (never zero).
    fn alloc_request_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1);
        if self.next_request_id == 0 {
            self.next_request_id = INITIAL_REQUEST_ID;
        }
        id
    }
}

/// The connected socket, for a readability watch in the caller's event
/// loop (the stream stays owned, and nonblocking, here).
impl AsFd for ControlClient {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.stream.as_fd()
    }
}

impl AsRawFd for ControlClient {
    fn as_raw_fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }
}

/// A window-menu request: where to draw GNOME's menu and the window's
/// state for its items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowMenuRequest {
    pub window: u64,
    pub x: i32,
    pub y: i32,
    pub maximized: bool,
    pub above: bool,
    pub sticky: bool,
    pub workspace_left: bool,
    pub workspace_right: bool,
    /// Floated above the Mosaic tiling; `None` outside one.
    pub mosaic_floated: Option<bool>,
    /// Whether it can be floated or tiled again as it is now.
    pub mosaic_can_toggle: bool,
    /// Whether it is left out of screen casts and screenshots; `None`
    /// while the setting is off (#1725).
    pub capture_excluded: Option<bool>,
    /// Floated above scroll mode's strip; `None` when it has no choice.
    pub strip_floated: Option<bool>,
}

/// Where to show gnome-shell's close dialog: over the frame of a window
/// that stopped answering pings, in logical pixels local to the output
/// `connector` (`None`: the primary output).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseDialogRequest {
    pub window: u64,
    /// The window's app id, which names the app in the title.
    pub app_id: Option<String>,
    pub connector: Option<String>,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Where to show gnome-shell's background menu: the pointer's place on the
/// bare wallpaper, in logical pixels local to the output `connector`
/// (`None`: the primary output).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundMenuRequest {
    pub connector: Option<String>,
    pub x: i32,
    pub y: i32,
}

/// Short label for unexpected-message diagnostics.
fn message_label(msg: &Message) -> &'static str {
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
        Message::ScreenReader { .. } => "ScreenReader",
        Message::PointerOutput { .. } => "PointerOutput",
        Message::StripLayout { .. } => "StripLayout",
        Message::ShortcutConsent { .. } => "ShortcutConsent",
        Message::ConfirmDisplayChange { .. } => "ConfirmDisplayChange",
        Message::AuthEvent { .. } => "AuthEvent",
        Message::KeyboardAidToggled { .. } => "KeyboardAidToggled",
        Message::DwellClickType { .. } => "DwellClickType",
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
        Message::StripView { .. } => "StripView",
        Message::WindowSandboxes { .. } => "WindowSandboxes",
        Message::StripMinimap { .. } => "StripMinimap",
        Message::InputSourceChanged { .. } => "InputSourceChanged",
        Message::PointerTimeout { .. } => "PointerTimeout",
        Message::ShowOsd { .. } => "ShowOsd",
        Message::ShowPadOsd(..) => "ShowPadOsd",
        Message::PadOsdLabels { .. } => "PadOsdLabels",
        Message::PadOsdInput { .. } => "PadOsdInput",
        Message::ClosePadOsd { .. } => "ClosePadOsd",
        Message::SeatTouchMode { .. } => "SeatTouchMode",
        Message::OskGesture { .. } => "OskGesture",
        Message::OverviewSwipe { .. } => "OverviewSwipe",
        Message::ShowCloseDialog { .. } => "ShowCloseDialog",
        Message::HideCloseDialog { .. } => "HideCloseDialog",
        Message::BackgroundMenu { .. } => "BackgroundMenu",
        Message::LockScreenShown { .. } => "LockScreenShown",
        Message::RemoteAccess { .. } => "RemoteAccess",
        Message::MonitorSwitch { .. } => "MonitorSwitch",
        Message::ResizePopup { .. } => "ResizePopup",
        Message::Features { .. } => "Features",
        Message::Feature { .. } => "Feature",
    }
}

/// Map authoritative schema state into the plain shell-host view.
///
/// `focused` becomes the list `active` flag (single-selection is
/// re-normalized by the model); workspace ids narrow `u64 -> u32` with
/// saturation to `u32::MAX` on overflow — ids are compositor-opaque, and
/// saturating keeps an absurd id visible-but-harmless instead of silently
/// colliding with a real workspace. Titles pass through byte-for-byte
/// (length already capped at decode); rendering must still treat them as
/// untrusted text.
fn snapshot_view(windows: &[WindowInfo], workspaces: &[WorkspaceInfo]) -> SnapshotView {
    SnapshotView {
        windows: windows
            .iter()
            .map(|w| {
                WindowEntry::new(w.id, w.title.clone(), w.focused)
                    .with_workspace(u32::try_from(w.workspace).unwrap_or(u32::MAX))
                    .with_app_id(w.app_id.clone())
                    .with_all_workspaces(w.on_all_workspaces)
                    .with_icon(w.icon.clone())
            })
            .collect(),
        workspaces: workspaces
            .iter()
            .map(|ws| u32::try_from(ws.id).unwrap_or(u32::MAX))
            .collect(),
        active_workspace: workspaces
            .iter()
            .find(|ws| ws.active)
            .map(|ws| u32::try_from(ws.id).unwrap_or(u32::MAX))
            .unwrap_or(0),
    }
}

/// Apply ordered state ops onto the shadow copies the view is rebuilt
/// from. `WindowOpened` restates (same id replaces, unknown id appends);
/// focus is single; moves retarget the shadow workspace; workspace
/// changes restate by id. `ShellModel` carries no per-window workspace
/// field, so moves surface in the model only via the workspace set — the
/// shadow keeps the full per-window truth for the next rebuild.
fn apply_ops(
    shadow_windows: &mut Vec<WindowInfo>,
    shadow_workspaces: &mut Vec<WorkspaceInfo>,
    ops: &[tuna_shell_control::StateOp],
) {
    use tuna_shell_control::StateOp;
    for op in ops {
        match op {
            StateOp::WindowOpened(info) => {
                if let Some(slot) = shadow_windows.iter_mut().find(|w| w.id == info.id) {
                    *slot = info.clone();
                } else {
                    shadow_windows.push(info.clone());
                }
            }
            StateOp::WindowClosed { id } => {
                shadow_windows.retain(|w| w.id != *id);
            }
            StateOp::WindowFocused { id } => {
                for w in shadow_windows.iter_mut() {
                    w.focused = w.id == *id;
                }
            }
            StateOp::WindowMoved { id, workspace } => {
                if let Some(w) = shadow_windows.iter_mut().find(|w| w.id == *id) {
                    w.workspace = *workspace;
                }
            }
            StateOp::WorkspaceChanged(info) => {
                // Active is exclusive: a newly-active workspace clears
                // the flag everywhere else, so a single op per switch
                // converges the shadow without a resnapshot.
                if info.active {
                    for ws in shadow_workspaces.iter_mut() {
                        ws.active = ws.id == info.id;
                    }
                }
                if let Some(slot) = shadow_workspaces.iter_mut().find(|ws| ws.id == info.id) {
                    *slot = info.clone();
                } else {
                    shadow_workspaces.push(info.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::{
        decode_frame, encode_frame, DecodeError, ProtocolVersion, WindowId, WorkspaceId,
    };

    fn pair() -> (ControlClient, UnixStream) {
        let (ours, peer) = UnixStream::pair().expect("socketpair");
        let client = ControlClient::new(ours).expect("nonblocking client");
        (client, peer)
    }

    /// Blocking one-frame read for the in-test fake server.
    fn server_read(peer: &mut UnixStream) -> Message {
        match server_read_any(peer) {
            // Every shell that was greeted sends it; `feature_tests` covers it.
            Message::Features { .. } => server_read(peer),
            message => message,
        }
    }

    fn server_read_any(peer: &mut UnixStream) -> Message {
        let mut prefix = [0u8; framing::PREFIX_LEN];
        peer.read_exact(&mut prefix).expect("server prefix");
        let len = framing::body_len(&prefix)
            .expect("server prefix within cap")
            .expect("whole prefix");
        let mut body = vec![0u8; len];
        peer.read_exact(&mut body).expect("server body");
        let mut frame = prefix.to_vec();
        frame.extend_from_slice(&body);
        decode_frame(&frame).expect("server decode")
    }

    fn server_write(peer: &mut UnixStream, msg: &Message) {
        peer.write_all(&encode_frame(msg)).expect("server write");
    }

    fn window(id: WindowId, title: &str, workspace: WorkspaceId, focused: bool) -> WindowInfo {
        WindowInfo {
            on_all_workspaces: false,
            icon: None,
            id,
            title: title.to_owned(),
            app_id: Some("org.example.App".to_owned()),
            workspace,
            focused,
            activation_token: format!("token-{id}"),
        }
    }

    fn workspace(id: WorkspaceId, active: bool) -> WorkspaceInfo {
        WorkspaceInfo {
            id,
            name: Some(format!("ws{id}")),
            active,
        }
    }

    /// Handshake against the fake server; returns the client plus the
    /// server end for further scripted traffic.
    fn handshook() -> (ControlClient, UnixStream) {
        let (mut client, mut peer) = pair();
        assert!(client.needs_snapshot());
        assert_eq!(client.revision(), None);
        client.send_hello().expect("send hello");
        assert_eq!(
            server_read(&mut peer),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );
        server_write(
            &mut peer,
            &Message::Hello {
                version: CURRENT_VERSION,
            },
        );
        client.await_hello().expect("hello reply");
        // Read, as a compositor does: a peer that hangs up with it unread
        // resets the connection instead of ending it.
        assert!(matches!(
            server_read_any(&mut peer),
            Message::Features { .. }
        ));
        (client, peer)
    }

    fn snapshot_rev7() -> Message {
        Message::Snapshot {
            revision: 7,
            windows: vec![
                window(7, "Terminal", 1, true),
                window(8, "Browser", 1, false),
            ],
            workspaces: vec![workspace(1, true), workspace(2, false)],
            locked: false,
        }
    }

    #[test]
    fn input_method_admission_requires_current_hello_snapshot_and_unlocked_state() {
        let (mut client, mut peer) = pair();
        assert!(!client.input_method_actions_allowed());
        // A snapshot without a compatible greeting cannot qualify this peer.
        server_write(&mut peer, &snapshot_rev7());
        client.poll().unwrap();
        assert!(!client.input_method_actions_allowed());
        server_write(
            &mut peer,
            &Message::Hello {
                version: CURRENT_VERSION,
            },
        );
        client.poll().unwrap();
        assert!(!client.input_method_actions_allowed());
        server_write(&mut peer, &snapshot_rev7());
        client.poll().unwrap();
        assert!(client.input_method_actions_allowed());
        for _ in 0..3 {
            assert!(matches!(client.poll(), Err(ControlError::Io(error))
                if error.kind() == io::ErrorKind::WouldBlock));
            assert!(client.input_method_actions_allowed());
        }
        let mut locked = snapshot_rev7();
        if let Message::Snapshot { locked, .. } = &mut locked {
            *locked = true;
        }
        server_write(&mut peer, &locked);
        client.poll().unwrap();
        assert!(!client.input_method_actions_allowed());
        server_write(&mut peer, &snapshot_rev7());
        client.poll().unwrap();
        assert!(client.input_method_actions_allowed());
        server_write(
            &mut peer,
            &Message::Changes {
                from_revision: 999,
                to_revision: 1000,
                ops: vec![],
            },
        );
        client.poll().unwrap();
        assert!(client.needs_snapshot());
        assert!(!client.input_method_actions_allowed());
        server_write(&mut peer, &snapshot_rev7());
        client.poll().unwrap();
        assert!(client.input_method_actions_allowed());
        peer.shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(peer);
        assert!(client.poll().is_err());
        assert!(!client.input_method_actions_allowed());
    }

    #[test]
    fn input_method_admission_refuses_incompatible_peer_even_with_snapshot() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        client.poll().unwrap();
        assert!(client.input_method_actions_allowed());
        server_write(
            &mut peer,
            &Message::Hello {
                version: ProtocolVersion::new(CURRENT_VERSION.major, CURRENT_VERSION.minor + 1),
            },
        );
        assert!(matches!(
            client.poll().unwrap(),
            Handled::ServerError { .. }
        ));
        server_write(&mut peer, &snapshot_rev7());
        client.poll().unwrap();
        assert!(!client.input_method_actions_allowed());
        server_write(
            &mut peer,
            &Message::Hello {
                version: CURRENT_VERSION,
            },
        );
        client.poll().unwrap();
        assert!(!client.input_method_actions_allowed());
        server_write(&mut peer, &snapshot_rev7());
        client.poll().unwrap();
        assert!(client.input_method_actions_allowed());
        server_write(
            &mut peer,
            &Message::Error {
                kind: ErrorKind::IncompatibleVersion,
                message: "incompatible controlled peer".into(),
            },
        );
        client.poll().unwrap();
        server_write(&mut peer, &snapshot_rev7());
        client.poll().unwrap();
        assert!(!client.input_method_actions_allowed());
    }

    #[test]
    fn input_method_admission_reconnect_never_reuses_cached_unlocked_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).unwrap();
        let (mut first_peer, _) = listener.accept().unwrap();
        server_write(
            &mut first_peer,
            &Message::Hello {
                version: CURRENT_VERSION,
            },
        );
        client.poll().unwrap();
        server_write(&mut first_peer, &snapshot_rev7());
        client.poll().unwrap();
        assert!(client.input_method_actions_allowed());
        let generation = client.connection_generation();
        first_peer
            .shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(first_peer);
        assert!(client.poll().is_err());
        assert_eq!(client.connection_generation(), generation + 1);
        assert!(!client.input_method_actions_allowed());
        let (mut second_peer, _) = listener.accept().unwrap();
        assert!(matches!(
            server_read(&mut second_peer),
            Message::Hello { .. }
        ));
        server_write(&mut second_peer, &snapshot_rev7());
        client.poll().unwrap();
        assert!(!client.input_method_actions_allowed());
        server_write(
            &mut second_peer,
            &Message::Hello {
                version: CURRENT_VERSION,
            },
        );
        client.poll().unwrap();
        assert!(!client.input_method_actions_allowed());
        server_write(&mut second_peer, &snapshot_rev7());
        client.poll().unwrap();
        assert!(client.input_method_actions_allowed());
    }

    #[test]
    fn hello_roundtrip_against_fake_server() {
        let (client, _peer) = handshook();
        // Handshake alone brings no state: still awaiting first snapshot.
        assert!(client.needs_snapshot());
        assert_eq!(client.revision(), None);
        assert!(client.model().windows().is_empty());
    }

    #[test]
    fn hello_convenience_succeeds_when_reply_is_waiting() {
        let (ours, mut peer) = UnixStream::pair().expect("socketpair");
        // Fake server answers eagerly so one blocking-style call works.
        let mut client = ControlClient::new(ours).expect("client");
        client.send_hello().expect("send");
        assert_eq!(
            server_read(&mut peer),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );
        server_write(
            &mut peer,
            &Message::Hello {
                version: CURRENT_VERSION,
            },
        );
        client.await_hello().expect("await");
    }

    #[test]
    fn hello_stale_major_reports_typed_error() {
        // Typed Error reply carrying the version category.
        let (mut client, mut peer) = pair();
        client.send_hello().expect("send");
        assert!(matches!(server_read(&mut peer), Message::Hello { .. }));
        server_write(
            &mut peer,
            &Message::Error {
                kind: ErrorKind::IncompatibleVersion,
                message: "need major 9".to_owned(),
            },
        );
        match client.await_hello() {
            Err(ControlError::Remote { kind, .. }) => {
                assert_eq!(kind, ErrorKind::IncompatibleVersion);
            }
            other => panic!("expected typed Remote error, got {other:?}"),
        }

        // A stale-major Hello frame itself never decodes: the schema
        // rejects it before any message is produced.
        let (mut client, mut peer) = pair();
        client.send_hello().expect("send");
        let _ = server_read(&mut peer);
        server_write(
            &mut peer,
            &Message::Hello {
                version: ProtocolVersion::new(9, 0),
            },
        );
        match client.await_hello() {
            Err(ControlError::Decode(DecodeError::IncompatibleVersion { got, .. })) => {
                assert_eq!(got, ProtocolVersion::new(9, 0));
            }
            other => panic!("expected decode IncompatibleVersion, got {other:?}"),
        }
    }

    #[test]
    fn snapshot_applies_into_model() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        match client.poll().expect("poll snapshot") {
            Handled::Snapshot { revision } => assert_eq!(revision, 7),
            other => panic!("expected Snapshot, got {other:?}"),
        }
        assert_eq!(client.revision(), Some(7));
        assert!(!client.needs_snapshot());
        let model = client.model();
        assert_eq!(model.windows().len(), 2);
        assert_eq!(model.selected(), Some(7));
        assert_eq!(model.workspaces(), &[1, 2]);
        assert!(!model.is_overview_open(), "snapshot keeps UI flag");
    }

    #[test]
    fn overview_intent_sets_flag_without_touching_revision() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        assert!(matches!(
            client.poll().expect("snapshot"),
            Handled::Snapshot { .. }
        ));
        server_write(&mut peer, &Message::Overview { open: true });
        match client.poll().expect("poll overview") {
            Handled::Overview { open } => assert!(open),
            other => panic!("expected Overview, got {other:?}"),
        }
        let model = client.model();
        assert!(model.is_overview_open());
        assert_eq!(model.selected(), Some(7), "intent keeps selection");
        assert_eq!(model.windows().len(), 2, "intent keeps the list");
        assert_eq!(client.revision(), Some(7), "intent is not model truth");
        assert!(!client.needs_snapshot());

        server_write(&mut peer, &Message::Overview { open: false });
        assert!(matches!(
            client.poll().expect("poll overview close"),
            Handled::Overview { open: false }
        ));
        assert!(!client.model().is_overview_open());
        assert_eq!(client.revision(), Some(7));
    }

    fn pad_labels() -> PadOsdLabels {
        PadOsdLabels {
            buttons: vec![
                tuna_shell_control::PadOsdButton {
                    label: Some("Undo".into()),
                    mode_switch_group: None,
                },
                tuna_shell_control::PadOsdButton {
                    label: None,
                    mode_switch_group: Some(0),
                },
            ],
            rings: vec![[Some("Zoom in".into()), None]],
            strips: vec![],
            ring_modes: vec![1],
            strip_modes: vec![],
        }
    }

    #[test]
    fn tablet_osd_messages_decode_to_handled() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        client.poll().expect("snapshot");
        let osd = PadOsd {
            pad: 3,
            name: "Wacom Intuos Pro M Pad".into(),
            layout_path: "/usr/share/libwacom/layouts/intuos-pro-2-m.svg".into(),
            settings_path: "/org/gnome/desktop/peripherals/tablets/056a:0357/".into(),
            left_handed: true,
            edition_mode: false,
            connector: Some("DP-1".into()),
            group_pads: vec![tuna_shell_control::PadOsdPad {
                pad: 3,
                name: "Pad".into(),
            }],
            labels: pad_labels(),
        };
        let cases = [
            (
                Message::ShowOsd {
                    connector: None,
                    icon: "input-tablet-symbolic".into(),
                    label: "Mode 1\n\n●○".into(),
                },
                Handled::ShowOsd {
                    connector: None,
                    icon: "input-tablet-symbolic".into(),
                    label: "Mode 1\n\n●○".into(),
                },
            ),
            (
                Message::ShowPadOsd(Box::new(osd.clone())),
                Handled::ShowPadOsd(Box::new(osd)),
            ),
            (
                Message::PadOsdLabels {
                    pad: 3,
                    labels: pad_labels(),
                },
                Handled::PadOsdLabels {
                    pad: 3,
                    labels: pad_labels(),
                },
            ),
            (
                Message::PadOsdInput {
                    pad: 4,
                    event: PadOsdEvent::Ring { ring: 0, mode: 2 },
                },
                Handled::PadOsdInput {
                    pad: 4,
                    event: PadOsdEvent::Ring { ring: 0, mode: 2 },
                },
            ),
            (
                Message::ClosePadOsd { pad: 3 },
                Handled::ClosePadOsd { pad: 3 },
            ),
            (
                Message::SeatTouchMode { touch_mode: true },
                Handled::SeatTouchMode(true),
            ),
            (
                Message::OverviewSwipe {
                    state: 15_000,
                    settle_us: None,
                },
                Handled::OverviewSwipe {
                    state: 15_000,
                    settle_us: None,
                },
            ),
            (
                Message::OverviewSwipe {
                    state: 20_000,
                    settle_us: Some(180_000),
                },
                Handled::OverviewSwipe {
                    state: 20_000,
                    settle_us: Some(180_000),
                },
            ),
            (
                Message::OskGesture {
                    phase: tuna_shell_control::OskGesturePhase::Progress { distance: 12.0 },
                },
                Handled::OskGesture(tuna_shell_control::OskGesturePhase::Progress {
                    distance: 12.0,
                }),
            ),
        ];
        for (message, expected) in cases {
            server_write(&mut peer, &message);
            assert_eq!(client.poll().expect("poll"), expected);
        }
        assert_eq!(client.revision(), Some(7), "UI messages keep the revision");
    }

    #[test]
    fn input_panel_off_follows_its_keyboard_update() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        client.poll().expect("snapshot");
        let focus = Some(tuna_shell_control::TextFieldFocus {
            purpose: 0,
            hints: 0,
        });
        server_write(
            &mut peer,
            &Message::OnScreenKeyboard {
                focus,
                show: false,
                touch_auto: false,
            },
        );
        server_write(&mut peer, &Message::HideInputPanel);
        assert_eq!(
            client.poll().expect("update"),
            Handled::OnScreenKeyboard {
                focus,
                show: false,
                touch_auto: false,
            }
        );
        assert_eq!(client.poll().expect("hide"), Handled::HideInputPanel);
        assert_eq!(client.revision(), Some(7), "UI messages keep the revision");
    }

    #[test]
    fn overview_preview_opacities_hold_the_latest_payload() {
        use tuna_shell_control::features::overview_preview_opacities::OverviewPreviewOpacities as O;
        let (mut client, mut peer) = handshook();
        assert_eq!(client.overview_preview_opacities(), []);
        for previews in [vec![(3, 77)], vec![]] {
            let value = O {
                previews: previews.clone(),
            };
            server_write(
                &mut peer,
                &Message::Feature {
                    name: O::NAME.into(),
                    body: features::encode(&value).unwrap(),
                },
            );
            assert!(matches!(client.poll().unwrap(), Handled::Feature { .. }));
            assert_eq!(client.overview_preview_opacities(), previews);
        }
        // An undecodable payload drops the held value.
        for body in [
            features::encode(&O {
                previews: vec![(3, 77)],
            })
            .unwrap(),
            features::FeatureBody::new(vec![1]),
        ] {
            let name = O::NAME.into();
            server_write(&mut peer, &Message::Feature { name, body });
            client.poll().unwrap();
        }
        assert_eq!(client.overview_preview_opacities(), []);
    }

    /// A compositor lost mid-revert: the next one has no opacity to send, so
    /// the redial must not leave the icon dimmed.
    #[test]
    fn overview_preview_opacities_are_dropped_on_reconnect() {
        use tuna_shell_control::features::overview_preview_opacities::OverviewPreviewOpacities as O;
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        let (mut server1, _) = listener.accept().expect("accept one");
        let body = features::encode(&O {
            previews: vec![(3, 77)],
        })
        .unwrap();
        let name = O::NAME.into();
        server_write(&mut server1, &Message::Feature { name, body });
        assert!(matches!(client.poll().unwrap(), Handled::Feature { .. }));
        assert_eq!(client.overview_preview_opacities(), [(3, 77)]);
        server1
            .shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(server1);
        assert!(matches!(client.poll(), Err(ControlError::WouldBlock)));
        let _server2 = listener.accept().expect("idle reconnect");
        assert_eq!(client.overview_preview_opacities(), []);
    }

    /// The gliding preview's place is the latest payload, dropped by an
    /// undecodable one and with the connection.
    #[test]
    fn overview_preview_glide_holds_the_latest_payload_and_is_dropped_on_reconnect() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        let (mut server, _) = listener.accept().expect("accept one");
        assert_eq!(client.overview_preview_glide(), None);
        let glide = PreviewGlide {
            window: 3,
            x: -8.5,
            y: 610.25,
            width: 256.0,
            height: 179.5,
            scale: 0.5,
        };
        let body = |glide| features::encode(&OverviewPreviewGlide { glide }).unwrap();
        for (body, held) in [
            (body(Some(glide)), Some(glide)),
            (body(None), None),
            (body(Some(glide)), Some(glide)),
            (features::FeatureBody::new(vec![1]), None),
            (body(Some(glide)), Some(glide)),
        ] {
            let name = OverviewPreviewGlide::NAME.into();
            server_write(&mut server, &Message::Feature { name, body });
            assert!(matches!(client.poll().unwrap(), Handled::Feature { .. }));
            assert_eq!(client.overview_preview_glide(), held);
        }
        server
            .shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(server);
        assert!(matches!(client.poll(), Err(ControlError::WouldBlock)));
        let _server = listener.accept().expect("idle reconnect");
        assert_eq!(client.overview_preview_glide(), None);
    }

    #[test]
    fn overview_window_drag_reaches_the_shell_without_moving_the_revision() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        client.poll().expect("snapshot");
        server_write(&mut peer, &Message::OverviewWindowDrag { dragging: true });
        server_write(&mut peer, &Message::OverviewWindowDrag { dragging: false });
        assert_eq!(
            client.poll().expect("drag"),
            Handled::OverviewWindowDrag(true)
        );
        assert_eq!(
            client.poll().expect("end"),
            Handled::OverviewWindowDrag(false)
        );
    }

    #[test]
    fn osk_auto_shift_reaches_the_keyboard_without_text() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        client.poll().expect("snapshot");
        for shift in [Some(true), Some(false), None] {
            server_write(&mut peer, &Message::OskAutoShift { shift });
            assert_eq!(client.poll().expect("shift"), Handled::OskAutoShift(shift));
        }
        assert_eq!(client.revision(), Some(7), "UI messages keep the revision");
    }

    #[test]
    fn window_near_panel_reaches_the_shell_without_moving_the_revision() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        client.poll().expect("snapshot");
        server_write(&mut peer, &Message::WindowNearPanel { near: true });
        server_write(&mut peer, &Message::WindowNearPanel { near: false });
        assert_eq!(client.poll().expect("near"), Handled::WindowNearPanel(true));
        assert_eq!(
            client.poll().expect("clear"),
            Handled::WindowNearPanel(false)
        );
        assert_eq!(client.revision(), Some(7), "UI messages keep the revision");
    }

    #[test]
    fn strip_view_reaches_the_shell_without_moving_the_revision() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        client.poll().expect("snapshot");
        let shown = tuna_shell_control::StripView {
            columns: 3,
            focused: Some(1),
            start: 165,
            end: 835,
        };
        for view in [Some(shown), None] {
            server_write(&mut peer, &Message::StripView { view });
            assert_eq!(client.poll().expect("view"), Handled::StripView(view));
        }
        assert_eq!(client.revision(), Some(7), "UI messages keep the revision");
    }

    #[test]
    fn window_sandboxes_reach_the_model_without_moving_the_revision() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        client.poll().expect("snapshot");
        let id = client.model().windows()[0].id;
        client.set_app_resolver(|_, sandbox| sandbox.map(str::to_owned));
        for (windows, app) in [
            (vec![(id, "com.rioterm.Rio".to_owned())], "com.rioterm.Rio"),
            (Vec::new(), "org.example.App"),
        ] {
            server_write(&mut peer, &Message::WindowSandboxes { windows });
            assert_eq!(client.poll().expect("list"), Handled::WindowSandboxes);
            assert_eq!(client.model().window_app(id).as_deref(), Some(app));
        }
        assert_eq!(client.revision(), Some(7), "UI messages keep the revision");
    }

    #[test]
    fn strip_minimap_reaches_the_shell_without_moving_the_revision() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        client.poll().expect("snapshot");
        let shown = tuna_shell_control::StripMinimap {
            view: tuna_shell_control::StripView {
                columns: 1,
                focused: Some(0),
                start: 0,
                end: 1000,
            },
            columns: vec![tuna_shell_control::StripMinimapColumn {
                start: 13,
                end: 494,
                windows: vec![7, 9],
            }],
        };
        for map in [Some(shown), None] {
            server_write(&mut peer, &Message::StripMinimap { map: map.clone() });
            assert_eq!(client.poll().expect("map"), Handled::StripMinimap(map));
        }
        assert_eq!(client.revision(), Some(7), "UI messages keep the revision");
    }

    #[test]
    fn window_attention_reaches_the_shell_without_moving_the_revision() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        client.poll().expect("snapshot");
        server_write(
            &mut peer,
            &Message::WindowAttention {
                window: 9,
                demands_attention: true,
                urgent: false,
            },
        );
        assert_eq!(
            client.poll().expect("attention"),
            Handled::WindowAttention {
                window: 9,
                demands_attention: true,
                urgent: false,
            }
        );
        assert_eq!(client.revision(), Some(7), "UI messages keep the revision");
    }

    #[test]
    fn pad_osd_commands_carry_fresh_request_ids() {
        let (mut client, mut peer) = handshook();
        let first = client
            .request_pad_osd(PadOsdTarget::DeviceNode("/dev/input/event7".into()), true)
            .expect("request");
        assert_eq!(
            server_read(&mut peer),
            Message::Command {
                id: first,
                kind: CommandKind::RequestPadOsd {
                    target: PadOsdTarget::DeviceNode("/dev/input/event7".into()),
                    edition_mode: true,
                },
            }
        );
        let second = client.pad_osd_closed(3).expect("closed");
        assert_ne!(first, second);
        assert_eq!(
            server_read(&mut peer),
            Message::Command {
                id: second,
                kind: CommandKind::PadOsdClosed { pad: 3 },
            }
        );
    }

    #[test]
    fn unanimated_menu_close_reaches_the_compositor() {
        let (mut client, mut peer) = handshook();
        let id = client.close_menu_unanimated().expect("sent");
        assert_eq!(
            server_read(&mut peer),
            Message::Command {
                id,
                kind: CommandKind::CloseMenuUnanimated,
            }
        );
    }

    #[test]
    fn close_dialog_messages_decode_and_answers_reach_the_compositor() {
        let (mut client, mut peer) = handshook();
        server_write(
            &mut peer,
            &Message::ShowCloseDialog {
                window: 4,
                app_id: Some("org.gnome.TextEditor".into()),
                connector: Some("DP-1".into()),
                x: 10,
                y: 42,
                width: 800,
                height: 600,
            },
        );
        assert_eq!(
            client.poll().expect("show"),
            Handled::ShowCloseDialog(CloseDialogRequest {
                window: 4,
                app_id: Some("org.gnome.TextEditor".into()),
                connector: Some("DP-1".into()),
                x: 10,
                y: 42,
                width: 800,
                height: 600,
            })
        );
        server_write(&mut peer, &Message::HideCloseDialog { window: 4 });
        assert_eq!(client.poll().expect("hide"), Handled::HideCloseDialog(4));
        for response in [
            tuna_shell_control::CloseDialogResponse::ForceClose,
            tuna_shell_control::CloseDialogResponse::Wait,
        ] {
            let id = client.respond_close_dialog(4, response).expect("sent");
            assert_eq!(
                server_read(&mut peer),
                Message::Command {
                    id,
                    kind: CommandKind::RespondCloseDialog {
                        window: 4,
                        response
                    },
                }
            );
        }
    }

    #[test]
    fn remote_access_grants_decode_and_stops_reach_the_compositor() {
        use tuna_shell_control::{
            RemoteAccessHandle, RemoteAccessKind, RemoteAccessOwner, RemoteAccessTarget,
        };
        let (mut client, mut peer) = handshook();
        let handles = vec![RemoteAccessHandle {
            kind: RemoteAccessKind::ScreenCast,
            id: 3,
            owner: RemoteAccessOwner::Portal,
            owner_name: ":1.9".into(),
            recording: false,
            targets: vec![RemoteAccessTarget::Monitor {
                connector: "DP-1".into(),
            }],
        }];
        server_write(
            &mut peer,
            &Message::RemoteAccess {
                handles: handles.clone(),
            },
        );
        assert_eq!(
            client.poll().expect("grants"),
            Handled::RemoteAccess(handles)
        );
        let id = client
            .stop_remote_access(RemoteAccessKind::ScreenCast, 3)
            .expect("sent");
        assert_eq!(
            server_read(&mut peer),
            Message::Command {
                id,
                kind: CommandKind::StopRemoteAccess {
                    kind: RemoteAccessKind::ScreenCast,
                    id: 3
                },
            }
        );
    }

    #[test]
    fn wake_up_screen_is_one_command() {
        let (mut client, mut peer) = handshook();
        let id = client.wake_up_screen().expect("wake");
        assert_eq!(
            server_read(&mut peer),
            Message::Command {
                id,
                kind: CommandKind::WakeUpScreen,
            }
        );
    }

    #[test]
    fn background_menu_messages_decode() {
        let (mut client, mut peer) = handshook();
        server_write(
            &mut peer,
            &Message::BackgroundMenu {
                connector: Some("DP-1".into()),
                x: 300,
                y: 200,
            },
        );
        assert_eq!(
            client.poll().expect("menu"),
            Handled::BackgroundMenu(BackgroundMenuRequest {
                connector: Some("DP-1".into()),
                x: 300,
                y: 200,
            })
        );
    }

    #[test]
    fn environment_frame_reaches_app_launches() {
        let (mut client, mut peer) = handshook();
        server_write(
            &mut peer,
            &Message::Environment {
                vars: vec![("DISPLAY".to_owned(), ":7".to_owned())],
            },
        );
        assert!(matches!(
            client.poll().expect("environment"),
            Handled::Environment { count: 1 }
        ));
        assert_eq!(
            client.environment(),
            [("DISPLAY".to_owned(), ":7".to_owned())]
        );
        assert!(
            crate::apps::launch_environment().contains(&("DISPLAY".to_owned(), ":7".to_owned()))
        );
    }

    #[test]
    fn native_owner_inventory_revocation_never_rewrites_legacy_outputs_or_revision() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        client.poll().unwrap();
        let owner = tuna_output::NativeOutputInfo {
            name: "eDP-1".into(),
            drm_device: 226,
            connector_id: 39,
            connector_sysfs: "/sys/owned/connector".into(),
            connector_device: 1,
            connector_inode: 2,
        };
        server_write(
            &mut peer,
            &Message::NativeOutputInventory {
                outputs: vec![owner.clone()],
            },
        );
        assert!(matches!(
            client.poll().unwrap(),
            Handled::Outputs { count: 1 }
        ));
        assert_eq!(client.native_outputs(), &[owner]);
        assert!(client.outputs().is_empty());
        assert_eq!(client.revision(), Some(7));
        server_write(
            &mut peer,
            &Message::NativeOutputInventory { outputs: vec![] },
        );
        assert!(matches!(
            client.poll().unwrap(),
            Handled::Outputs { count: 0 }
        ));
        assert!(client.native_outputs().is_empty());
        assert_eq!(client.revision(), Some(7));
    }

    #[test]
    fn native_outputs_cleared_on_failed_redial_and_transport_loss() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        let (mut server1, _) = listener.accept().expect("accept one");
        let _ = client.send_hello();
        assert_eq!(
            server_read(&mut server1),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );
        server_write(
            &mut server1,
            &Message::Hello {
                version: CURRENT_VERSION,
            },
        );
        client.await_hello().expect("await hello");
        let owner = tuna_output::NativeOutputInfo {
            name: "eDP-1".into(),
            drm_device: 226,
            connector_id: 39,
            connector_sysfs: "/sys/owned/connector".into(),
            connector_device: 1,
            connector_inode: 2,
        };
        server_write(
            &mut server1,
            &Message::NativeOutputInventory {
                outputs: vec![owner.clone()],
            },
        );
        client.poll().unwrap();
        assert_eq!(client.native_outputs(), &[owner]);

        // Transport loss and socket gone: redial fails, native_outputs must be cleared.
        // Match real endpoint teardown even when another test's fork retains
        // a descriptor until exec. Dropping one descriptor alone is not EOF.
        let inherited_peer = server1.try_clone().expect("retained peer descriptor");
        server1
            .shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(server1);
        drop(listener);
        std::fs::remove_file(&path).expect("remove socket");
        assert!(matches!(client.poll(), Err(ControlError::Io(error))
            if !matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)));
        assert!(
            client.native_outputs().is_empty(),
            "failed redial must clear connection-scoped native outputs"
        );
        drop(inherited_peer);
    }

    #[test]
    fn native_outputs_cleared_on_reconnect_without_inventory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        let (mut server1, _) = listener.accept().expect("accept one");
        let _ = client.send_hello();
        assert_eq!(
            server_read(&mut server1),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );
        server_write(
            &mut server1,
            &Message::Hello {
                version: CURRENT_VERSION,
            },
        );
        client.await_hello().expect("await hello");
        let owner = tuna_output::NativeOutputInfo {
            name: "eDP-1".into(),
            drm_device: 226,
            connector_id: 39,
            connector_sysfs: "/sys/owned/connector".into(),
            connector_device: 1,
            connector_inode: 2,
        };
        server_write(
            &mut server1,
            &Message::NativeOutputInventory {
                outputs: vec![owner.clone()],
            },
        );
        client.poll().unwrap();
        assert_eq!(client.native_outputs(), &[owner]);

        // Server 1 drops connection. Server 2 accepts reconnect.
        server1
            .shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(server1);
        // Redial attempt
        let (mut server2, _) = loop {
            let _ = client.poll();
            match listener.accept() {
                Ok(stream) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("accept: {e}"),
            }
        };
        assert_eq!(
            server_read(&mut server2),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );
        // While absent, compositor revoked outputs: server 2 answers with Hello and snapshot only
        server_write(
            &mut server2,
            &Message::Hello {
                version: CURRENT_VERSION,
            },
        );
        server_write(&mut server2, &snapshot_rev7());
        // Handle hello
        client.poll().unwrap();
        // Handle snapshot
        client.poll().unwrap();
        assert!(
            client.native_outputs().is_empty(),
            "reconnect without new native outputs must leave inventory empty"
        );
    }

    #[test]
    fn native_outputs_cleared_immediately_on_eof() {
        let (mut client, mut peer) = handshook();
        let owner = tuna_output::NativeOutputInfo {
            name: "eDP-1".into(),
            drm_device: 226,
            connector_id: 39,
            connector_sysfs: "/sys/owned/connector".into(),
            connector_device: 1,
            connector_inode: 2,
        };
        server_write(
            &mut peer,
            &Message::NativeOutputInventory {
                outputs: vec![owner.clone()],
            },
        );
        client.poll().unwrap();
        assert_eq!(client.native_outputs(), std::slice::from_ref(&owner));

        // A retained duplicate is an open endpoint, not transport loss.
        let inherited_peer = peer.try_clone().expect("retained peer descriptor");
        drop(peer);
        assert!(matches!(client.poll(), Err(ControlError::Io(error))
            if error.kind() == io::ErrorKind::WouldBlock));
        assert_eq!(client.native_outputs(), &[owner]);
        assert!(!client.is_closed());
        inherited_peer
            .shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(inherited_peer);
        assert!(matches!(client.poll(), Err(ControlError::Io(error))
            if error.kind() == io::ErrorKind::UnexpectedEof));
        assert!(
            client.native_outputs().is_empty(),
            "EOF must immediately clear native_outputs"
        );
    }
    #[test]
    fn outputs_frame_stores_inventory_without_touching_revision() {
        let (mut client, mut peer) = handshook();
        assert!(
            client.outputs().is_empty(),
            "no inventory before the first frame"
        );
        server_write(&mut peer, &snapshot_rev7());
        assert!(matches!(
            client.poll().expect("snapshot"),
            Handled::Snapshot { .. }
        ));
        let inventory = vec![
            tuna_shell_control::OutputInfo {
                name: "left".to_owned(),
                width: 1280,
                height: 800,
                primary: true,
            },
            tuna_shell_control::OutputInfo {
                name: "right".to_owned(),
                width: 1920,
                height: 1080,
                primary: false,
            },
        ];
        server_write(
            &mut peer,
            &Message::Outputs {
                outputs: inventory.clone(),
            },
        );
        match client.poll().expect("poll outputs") {
            Handled::Outputs { count } => assert_eq!(count, 2),
            other => panic!("expected Outputs, got {other:?}"),
        }
        assert_eq!(client.outputs(), inventory.as_slice());
        assert_eq!(client.revision(), Some(7), "inventory is not model truth");
        assert!(
            !client.needs_snapshot(),
            "inventory never flags a resnapshot"
        );
        assert_eq!(
            client.model().windows().len(),
            2,
            "inventory keeps the window list"
        );
    }

    #[test]
    fn changes_apply_deltas_and_bump_revision() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        assert!(matches!(
            client.poll().expect("snapshot"),
            Handled::Snapshot { .. }
        ));
        server_write(
            &mut peer,
            &Message::Changes {
                from_revision: 7,
                to_revision: 9,
                ops: vec![
                    tuna_shell_control::StateOp::WindowOpened(window(9, "Editor", 2, false)),
                    tuna_shell_control::StateOp::WindowFocused { id: 9 },
                    tuna_shell_control::StateOp::WindowClosed { id: 7 },
                ],
            },
        );
        match client.poll().expect("poll changes") {
            Handled::Changes { to_revision } => assert_eq!(to_revision, 9),
            other => panic!("expected Changes, got {other:?}"),
        }
        assert_eq!(client.revision(), Some(9));
        let model = client.model();
        assert_eq!(model.selected(), Some(9), "focus delta moves selection");
        assert_eq!(
            model.windows().iter().map(|w| w.id).collect::<Vec<_>>(),
            vec![8, 9],
            "closed window leaves the list, opened one joins"
        );
    }

    #[test]
    fn gap_triggers_resnapshot_request() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        assert!(matches!(
            client.poll().expect("snapshot"),
            Handled::Snapshot { .. }
        ));

        // Stale base: the delta is dropped, state is untouched, and the
        // client flags itself for a fresh snapshot.
        server_write(
            &mut peer,
            &Message::Changes {
                from_revision: 3,
                to_revision: 4,
                ops: vec![tuna_shell_control::StateOp::WindowClosed { id: 8 }],
            },
        );
        match client.poll().expect("poll gap") {
            Handled::Gap { have } => assert_eq!(have, Some(7)),
            other => panic!("expected Gap, got {other:?}"),
        }
        assert!(client.needs_snapshot());
        assert_eq!(client.revision(), Some(7), "gap keeps old revision");
        assert_eq!(client.model().windows().len(), 2, "gap applies nothing");

        // Resnapshot: re-hello goes out on the wire; the answering full
        // snapshot clears the flag.
        client.request_snapshot().expect("re-hello");
        assert_eq!(
            server_read(&mut peer),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );
        server_write(
            &mut peer,
            &Message::Snapshot {
                revision: 10,
                windows: vec![window(8, "Browser", 1, true)],
                workspaces: vec![workspace(1, true)],
                locked: false,
            },
        );
        assert!(matches!(
            client.poll().expect("resnapshot"),
            Handled::Snapshot { revision: 10 }
        ));
        assert!(!client.needs_snapshot());
        assert_eq!(client.model().selected(), Some(8));
    }

    #[test]
    fn compositor_gap_signal_triggers_resnapshot() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        assert!(matches!(
            client.poll().expect("snapshot"),
            Handled::Snapshot { .. }
        ));
        server_write(
            &mut peer,
            &Message::Error {
                kind: ErrorKind::RevisionGap,
                message: "have 7, need 12; resnapshot".to_owned(),
            },
        );
        match client.poll().expect("poll gap signal") {
            Handled::Gap { have } => assert_eq!(have, Some(7)),
            other => panic!("expected Gap, got {other:?}"),
        }
        assert!(client.needs_snapshot());
    }

    #[test]
    fn activation_returns_id_correlated_with_result() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        assert!(matches!(
            client.poll().expect("snapshot"),
            Handled::Snapshot { .. }
        ));

        let token = ActivationToken::new("opaque-token-123".to_owned());
        let id = client.send_activation(token.clone()).expect("activate");
        assert_eq!(id, INITIAL_REQUEST_ID);
        match server_read(&mut peer) {
            Message::Command {
                id: wire_id,
                kind:
                    CommandKind::ActivateWindow {
                        window,
                        token: wire_token,
                    },
            } => {
                assert_eq!(wire_id, id, "wire id matches returned id");
                assert_eq!(window, 7, "selected window is the target");
                assert_eq!(wire_token, token);
            }
            other => panic!("expected ActivateWindow command, got {other:?}"),
        }

        // A second activation takes the next id; results correlate back
        // even when they arrive out of order with other traffic.
        let id2 = client
            .send_activation(ActivationToken::new("second-token".to_owned()))
            .expect("second activate");
        assert_ne!(id, id2);
        let _ = server_read(&mut peer);
        server_write(
            &mut peer,
            &Message::CommandResult {
                id,
                status: CommandStatus::Applied,
            },
        );
        match client.poll().expect("poll result") {
            Handled::CommandResult { id: got, status } => {
                assert_eq!(got, id, "result echoes the request id");
                assert_eq!(status, CommandStatus::Applied);
            }
            other => panic!("expected CommandResult, got {other:?}"),
        }
    }

    #[test]
    fn close_window_sends_id_command_with_fresh_id() {
        let (mut client, mut peer) = handshook();
        let id = client.close_window(9).expect("close");
        assert_eq!(id, INITIAL_REQUEST_ID);
        match server_read(&mut peer) {
            Message::Command {
                id: wire_id,
                kind: CommandKind::CloseWindow { window },
            } => {
                assert_eq!(wire_id, id, "wire id matches returned id");
                assert_eq!(window, 9, "close names the dock's window");
            }
            other => panic!("expected CloseWindow command, got {other:?}"),
        }
        // Close needs no selection: it works on an empty model too.
        assert_eq!(client.model().selected(), None);
    }

    #[test]
    fn snapshot_carries_app_id_into_entries() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        assert!(matches!(
            client.poll().expect("snapshot"),
            Handled::Snapshot { .. }
        ));
        let entry = client
            .model()
            .windows()
            .iter()
            .find(|w| w.id == 7)
            .expect("window 7 in snapshot");
        assert_eq!(entry.app_id.as_deref(), Some("org.example.App"));
    }

    #[test]
    fn snapshot_lock_flag_mirrors_into_display_value() {
        let (mut client, mut peer) = handshook();
        assert!(!client.locked(), "no snapshot yet: unlocked");
        server_write(&mut peer, &snapshot_rev7());
        assert!(matches!(
            client.poll().expect("snapshot"),
            Handled::Snapshot { .. }
        ));
        assert!(!client.locked());
        // A locked snapshot flips the display value and strips content.
        server_write(
            &mut peer,
            &Message::Snapshot {
                revision: 8,
                windows: vec![],
                workspaces: vec![workspace(1, true)],
                locked: true,
            },
        );
        assert!(matches!(
            client.poll().expect("locked snapshot"),
            Handled::Snapshot { revision: 8 }
        ));
        assert!(client.locked());
        assert!(client.model().windows().is_empty());
        // Unlock restores the display value with content.
        server_write(&mut peer, &snapshot_rev7());
        assert!(matches!(
            client.poll().expect("unlocked snapshot"),
            Handled::Snapshot { .. }
        ));
        assert!(!client.locked());
        assert_eq!(client.model().windows().len(), 2);
    }

    /// The screen saver goes active only once the compositor says the
    /// curtain landed, and each lock waits for its own landing.
    #[test]
    fn lock_screen_shown_needs_the_lock_and_its_own_landing() {
        let (mut client, mut peer) = handshook();
        let locked = |revision| Message::Snapshot {
            revision,
            windows: vec![],
            workspaces: vec![workspace(1, true)],
            locked: true,
        };
        server_write(&mut peer, &locked(8));
        client.poll().expect("locked snapshot");
        assert!(client.locked());
        assert!(!client.lock_screen_shown(), "the curtain is still lowering");
        server_write(&mut peer, &Message::LockScreenShown { shown: true });
        assert_eq!(
            client.poll().expect("shown"),
            Handled::LockScreenShown(true)
        );
        assert!(client.lock_screen_shown());
        // Unlocking hides it before the compositor's `false` arrives.
        server_write(&mut peer, &snapshot_rev7());
        client.poll().expect("unlocked snapshot");
        assert!(!client.lock_screen_shown());
        // A new lock does not inherit the last landing.
        server_write(&mut peer, &locked(9));
        client.poll().expect("locked again");
        assert!(!client.lock_screen_shown());
        server_write(&mut peer, &Message::LockScreenShown { shown: true });
        client.poll().expect("shown again");
        assert!(client.lock_screen_shown());
        server_write(&mut peer, &Message::LockScreenShown { shown: false });
        client.poll().expect("hidden");
        assert!(!client.lock_screen_shown());
    }

    #[test]
    fn toggle_overview_sends_unit_command_with_fresh_id() {
        let (mut client, mut peer) = handshook();
        let id = client.toggle_overview().expect("toggle");
        assert_eq!(id, INITIAL_REQUEST_ID);
        match server_read(&mut peer) {
            Message::Command {
                id: wire_id,
                kind: CommandKind::ToggleOverview,
            } => assert_eq!(wire_id, id, "wire id matches returned id"),
            other => panic!("expected ToggleOverview command, got {other:?}"),
        }
        // Toggle needs no selection: it works on an empty model too.
        assert_eq!(client.model().selected(), None);
    }

    #[test]
    fn screenshot_pointer_command_uses_gnome_integer_cursor_positions() {
        let (mut client, mut peer) = handshook();
        let id = client
            .move_screenshot_pointer(475.0, 399.5)
            .expect("pointer");
        assert_eq!(
            server_read(&mut peer),
            Message::Command {
                id,
                kind: CommandKind::MoveScreenshotPointer { x: 475, y: 399 },
            }
        );
    }

    #[test]
    fn lock_sends_unit_command_with_fresh_id() {
        let (mut client, mut peer) = handshook();
        let id = client.lock().expect("lock");
        assert_eq!(id, INITIAL_REQUEST_ID);
        match server_read(&mut peer) {
            Message::Command {
                id: wire_id,
                kind: CommandKind::Lock,
            } => assert_eq!(wire_id, id, "wire id matches returned id"),
            other => panic!("expected Lock command, got {other:?}"),
        }
        // Lock needs no selection: it works on an empty model too.
        assert_eq!(client.model().selected(), None);
    }

    #[test]
    fn activate_window_targets_by_id_not_shadow_selection() {
        let (mut client, mut peer) = handshook();
        server_write(&mut peer, &snapshot_rev7());
        assert!(matches!(
            client.poll().expect("snapshot"),
            Handled::Snapshot { .. }
        ));
        // Shadow selection is window 7; activating 8 must name 8.
        let id = client.activate_window(8).expect("activate by id");
        match server_read(&mut peer) {
            Message::Command {
                id: wire_id,
                kind: CommandKind::ActivateWindow { window, .. },
            } => {
                assert_eq!(wire_id, id);
                assert_eq!(window, 8);
            }
            other => panic!("expected ActivateWindow for 8, got {other:?}"),
        }
        // Unknown ids fail before anything is sent.
        match client.activate_window(99) {
            Err(ControlError::Unexpected(_)) => {}
            other => panic!("expected Unknown-window refusal, got {other:?}"),
        }
    }

    #[test]
    fn activation_without_selection_is_refused_locally() {
        let (mut client, _peer) = handshook();
        assert_eq!(client.model().selected(), None);
        match client.send_activation(ActivationToken::new("token".to_owned())) {
            Err(ControlError::AppConstraint(_)) => {}
            other => panic!("expected AppConstraint, got {other:?}"),
        }
    }

    #[test]
    fn wellbeing_effects_send_one_atomic_pair_with_correlated_request_id() {
        let (mut client, mut peer) = handshook();
        let mut previous = None;
        for (grayscale, fade) in [(false, false), (true, false), (true, true), (false, true)] {
            let id = client
                .set_wellbeing_effects(grayscale, fade)
                .expect("effect send");
            assert_eq!(
                server_read(&mut peer),
                Message::Command {
                    id,
                    kind: CommandKind::SetWellbeingEffects { grayscale, fade },
                }
            );
            if let Some(old) = previous {
                assert_ne!(id, old);
            }
            previous = Some(id);
        }
    }

    fn effect_command_id(peer: &mut UnixStream, pair: (bool, bool)) -> u64 {
        match server_read(peer) {
            Message::Command {
                id,
                kind: CommandKind::SetWellbeingEffects { grayscale, fade },
            } => {
                assert_eq!((grayscale, fade), pair);
                id
            }
            other => panic!("unexpected effect frame {other:?}"),
        }
    }

    #[test]
    fn wellbeing_disable_supersedes_pending_enable_without_waiting_for_timeout() {
        let (mut client, mut peer) = handshook();
        assert!(!client.reconcile_wellbeing_effects(true, true).unwrap());
        let enable = effect_command_id(&mut peer, (true, true));
        assert!(!client.reconcile_wellbeing_effects(false, false).unwrap());
        let disable = effect_command_id(&mut peer, (false, false));
        assert_ne!(enable, disable);
        server_write(
            &mut peer,
            &Message::CommandResult {
                id: enable,
                status: CommandStatus::Applied,
            },
        );
        client.poll().unwrap();
        assert!(client.wellbeing_applied.is_none());
        assert_eq!(client.wellbeing_pending.unwrap().0, disable);
        server_write(
            &mut peer,
            &Message::CommandResult {
                id: disable,
                status: CommandStatus::Applied,
            },
        );
        client.poll().unwrap();
        assert!(client.reconcile_wellbeing_effects(false, false).unwrap());
    }

    #[test]
    fn wellbeing_requires_matching_applied_and_bounds_lost_reply_retry() {
        let (mut client, mut peer) = handshook();
        assert!(!client.reconcile_wellbeing_effects(true, false).unwrap());
        let first = effect_command_id(&mut peer, (true, false));
        let next = client.next_request_id;
        for _ in 0..20 {
            assert!(!client.reconcile_wellbeing_effects(true, false).unwrap());
        }
        assert_eq!(
            client.next_request_id, next,
            "pending request must not flood"
        );
        server_write(
            &mut peer,
            &Message::CommandResult {
                id: first + 100,
                status: CommandStatus::Applied,
            },
        );
        client.poll().unwrap();
        assert!(client.wellbeing_applied.is_none());
        client.wellbeing_pending.as_mut().unwrap().2 = Instant::now();
        assert!(!client.reconcile_wellbeing_effects(true, false).unwrap());
        let second = effect_command_id(&mut peer, (true, false));
        assert_ne!(first, second);
        server_write(
            &mut peer,
            &Message::CommandResult {
                id: first,
                status: CommandStatus::Applied,
            },
        );
        client.poll().unwrap();
        assert!(
            client.wellbeing_applied.is_none(),
            "late result cannot qualify replacement request"
        );
        server_write(
            &mut peer,
            &Message::CommandResult {
                id: second,
                status: CommandStatus::Denied {
                    reason: "denied".into(),
                },
            },
        );
        client.poll().unwrap();
        assert!(!client.reconcile_wellbeing_effects(true, false).unwrap());
        let third = effect_command_id(&mut peer, (true, false));
        server_write(
            &mut peer,
            &Message::CommandResult {
                id: third,
                status: CommandStatus::Applied,
            },
        );
        client.poll().unwrap();
        assert!(client.reconcile_wellbeing_effects(true, false).unwrap());
        assert!(client.wellbeing_pending.is_none());
        let next = client.next_request_id;
        assert!(client.reconcile_wellbeing_effects(true, false).unwrap());
        assert_eq!(
            client.next_request_id, next,
            "acknowledged unchanged pair sends no frames"
        );
    }

    #[test]
    fn wellbeing_replays_unchanged_pair_after_real_idle_reconnect() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).unwrap();
        let (mut first_peer, _) = listener.accept().unwrap();
        assert!(!client.reconcile_wellbeing_effects(true, true).unwrap());
        let first = effect_command_id(&mut first_peer, (true, true));
        server_write(
            &mut first_peer,
            &Message::CommandResult {
                id: first,
                status: CommandStatus::Applied,
            },
        );
        client.poll().unwrap();
        assert!(client.reconcile_wellbeing_effects(true, true).unwrap());
        first_peer
            .shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(first_peer);
        assert!(client.poll().is_err());
        assert_eq!(client.connection_generation(), 1);
        let (mut second_peer, _) = listener.accept().unwrap();
        assert!(matches!(
            server_read(&mut second_peer),
            Message::Hello { .. }
        ));
        assert!(!client.reconcile_wellbeing_effects(true, true).unwrap());
        let second = effect_command_id(&mut second_peer, (true, true));
        assert_ne!(first, second);
        server_write(
            &mut second_peer,
            &Message::CommandResult {
                id: first,
                status: CommandStatus::Applied,
            },
        );
        client.poll().unwrap();
        assert!(client.wellbeing_applied.is_none());
        server_write(
            &mut second_peer,
            &Message::CommandResult {
                id: second,
                status: CommandStatus::Applied,
            },
        );
        client.poll().unwrap();
        assert!(client.reconcile_wellbeing_effects(true, true).unwrap());
    }

    #[test]
    fn wellbeing_failed_redial_invalidates_previous_application() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        assert!(!client.reconcile_wellbeing_effects(false, false).unwrap());
        let id = effect_command_id(&mut peer, (false, false));
        server_write(
            &mut peer,
            &Message::CommandResult {
                id,
                status: CommandStatus::Applied,
            },
        );
        client.poll().unwrap();
        peer.shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(peer);
        drop(listener);
        std::fs::remove_file(&path).unwrap();
        assert!(client.poll().is_err());
        assert!(client.wellbeing_applied.is_none());
        assert!(client.reconcile_wellbeing_effects(false, false).is_err());
        assert!(client.wellbeing_pending.is_none());
    }

    fn parental_command_id(peer: &mut UnixStream, expected: bool) -> u64 {
        match server_read(peer) {
            Message::Command {
                id,
                kind: CommandKind::SetParentalLock { locked },
            } => {
                assert_eq!(locked, expected);
                id
            }
            other => panic!("unexpected parental frame {other:?}"),
        }
    }

    fn hello_from(peer: &mut UnixStream, client: &mut ControlClient, minor: u16) {
        server_write(
            peer,
            &Message::Hello {
                version: ProtocolVersion::new(CURRENT_VERSION.major, minor),
            },
        );
        assert!(matches!(client.poll(), Ok(Handled::Hello)));
    }

    fn command_applied(peer: &mut UnixStream, client: &mut ControlClient, id: u64) {
        server_write(
            peer,
            &Message::CommandResult {
                id,
                status: CommandStatus::Applied,
            },
        );
        client.poll().unwrap();
    }

    #[test]
    fn parental_lock_has_one_correlated_request_and_retries_a_lost_reply() {
        let (mut client, mut peer) = handshook();
        hello_from(&mut peer, &mut client, CURRENT_VERSION.minor);
        assert!(!client.reconcile_parental_lock(true).unwrap());
        let first = parental_command_id(&mut peer, true);
        let next = client.next_request_id;
        assert!(!client.reconcile_parental_lock(true).unwrap());
        assert_eq!(client.next_request_id, next, "one request at a time");

        // No reply for five seconds: the value is sent again, and the late
        // reply does not count for it.
        client.parental_pending.as_mut().unwrap().2 = Instant::now();
        assert!(!client.reconcile_parental_lock(true).unwrap());
        let second = parental_command_id(&mut peer, true);
        command_applied(&mut peer, &mut client, first);
        assert!(!client.reconcile_parental_lock(true).unwrap());
        command_applied(&mut peer, &mut client, second);
        let next = client.next_request_id;
        assert!(client.reconcile_parental_lock(true).unwrap());
        assert_eq!(client.next_request_id, next, "an applied value is quiet");

        // A release does not wait for anything.
        assert!(!client.reconcile_parental_lock(false).unwrap());
        let release = parental_command_id(&mut peer, false);
        command_applied(&mut peer, &mut client, release);
        assert!(client.reconcile_parental_lock(false).unwrap());
    }

    #[test]
    fn parental_lock_is_sent_again_after_a_reconnect() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        assert!(matches!(
            client.reconcile_parental_lock(true),
            Err(ControlError::WouldBlock)
        ));
        hello_from(&mut peer, &mut client, CURRENT_VERSION.minor);
        assert!(!client.reconcile_parental_lock(true).unwrap());
        let id = parental_command_id(&mut peer, true);
        command_applied(&mut peer, &mut client, id);
        assert!(client.reconcile_parental_lock(true).unwrap());

        peer.shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(peer);
        assert!(client.poll().is_err());
        let (mut peer, _) = listener.accept().unwrap();
        assert!(matches!(server_read(&mut peer), Message::Hello { .. }));
        assert!(matches!(
            client.reconcile_parental_lock(true),
            Err(ControlError::WouldBlock)
        ));
        hello_from(&mut peer, &mut client, CURRENT_VERSION.minor);
        assert!(!client.reconcile_parental_lock(true).unwrap());
        parental_command_id(&mut peer, true);
    }

    #[test]
    fn parental_lock_is_not_sent_to_a_compositor_without_it() {
        let (mut client, mut peer) = handshook();
        hello_from(&mut peer, &mut client, 94);
        let next = client.next_request_id;
        assert!(client.reconcile_parental_lock(true).unwrap());
        assert_eq!(client.next_request_id, next, "nothing was sent");
    }

    /// Whether a nonblocking `peer` has nothing to read.
    fn nothing_sent(peer: &mut UnixStream) -> bool {
        let read = peer.read(&mut [0_u8; 1]);
        matches!(read, Err(e) if e.kind() == io::ErrorKind::WouldBlock)
    }

    #[test]
    fn strip_column_steps_are_not_sent_to_a_compositor_without_them() {
        let (mut client, mut peer) = pair();
        peer.set_nonblocking(true).unwrap();
        // Its minor is unknown before its Hello.
        assert!(matches!(
            client.focus_strip_column(1),
            Err(ControlError::WouldBlock)
        ));
        assert!(nothing_sent(&mut peer));
        // 0.96 reports the strip view but cannot decode the command.
        hello_from(&mut peer, &mut client, 96);
        assert_eq!(client.focus_strip_column(1).unwrap(), None);
        assert!(nothing_sent(&mut peer));

        hello_from(&mut peer, &mut client, 97);
        let id = client.focus_strip_column(-1).unwrap().expect("sent");
        assert_eq!(
            server_read(&mut peer),
            Message::Command {
                id,
                kind: CommandKind::FocusStripColumn { step: -1 },
            }
        );
    }

    /// A step chosen for the old compositor is not repeated to the one that
    /// replaced it, whose minor is not known yet.
    #[test]
    fn strip_column_step_is_dropped_when_it_finds_the_compositor_gone() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        hello_from(&mut peer, &mut client, 97);
        // A child forked by a parallel test holds a copy until it execs.
        let _inherited = peer.try_clone().unwrap();
        // Not just a drop: that leaves the connection open while a copy of
        // the socket lives.
        peer.shutdown(std::net::Shutdown::Both).unwrap();

        assert!(matches!(
            client.focus_strip_column(1),
            Err(ControlError::WouldBlock)
        ));
        let (mut peer, _) = listener.accept().unwrap();
        assert!(matches!(server_read(&mut peer), Message::Hello { .. }));
        peer.set_nonblocking(true).unwrap();
        assert!(nothing_sent(&mut peer));
    }

    #[test]
    fn idle_poll_surfaces_would_block() {
        let (mut client, _peer) = handshook();
        match client.poll() {
            Err(ControlError::Io(e)) => {
                assert_eq!(e.kind(), io::ErrorKind::WouldBlock);
            }
            other => panic!("expected WouldBlock, got {other:?}"),
        }
    }

    /// Bound listener for reconnect tests: the client dials the path,
    /// like against the real hub, so a dropped server end exercises
    /// the redial path instead of a dead socketpair.
    fn listener_at(
        dir: &tempfile::TempDir,
    ) -> (std::path::PathBuf, std::os::unix::net::UnixListener) {
        let path = dir.path().join("control.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).expect("bind");
        (path, listener)
    }

    fn initial_auth_snapshot(client: &mut ControlClient, peer: &mut UnixStream) {
        client.send_hello().unwrap();
        assert!(matches!(server_read(peer), Message::Hello { .. }));
        server_write(
            peer,
            &Message::Snapshot {
                revision: 1,
                windows: vec![],
                workspaces: vec![],
                locked: true,
            },
        );
        assert!(matches!(client.poll().unwrap(), Handled::Snapshot { .. }));
    }
    #[test]
    fn initial_authentication_requires_authoritative_snapshot_before_credentials() {
        let (mut client, mut peer) = pair();
        peer.set_nonblocking(true).unwrap();
        assert!(client.unlock("before-initial-snapshot".into()).is_err());
        let mut byte = [0u8; 1];
        assert!(matches!(peer.read(&mut byte),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
        peer.set_nonblocking(false).unwrap();
        initial_auth_snapshot(&mut client, &mut peer);
        let id = client
            .unlock("explicit-after-initial-snapshot".into())
            .unwrap();
        assert_eq!(
            server_read(&mut peer),
            Message::Command {
                id,
                kind: CommandKind::Unlock {
                    password: tuna_shell_control::Secret("explicit-after-initial-snapshot".into())
                }
            }
        );
    }
    fn auth_reconnect_only_hello(
        client: &mut ControlClient,
        listener: &std::os::unix::net::UnixListener,
    ) -> UnixStream {
        assert!(matches!(client.poll(), Err(ControlError::WouldBlock)));
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert!(matches!(server_read(&mut peer), Message::Hello { .. }));
        peer.set_nonblocking(true).unwrap();
        let mut byte = [0u8; 1];
        assert!(
            matches!(peer.read(&mut byte),Err(e) if e.kind()==io::ErrorKind::WouldBlock),
            "no credential replay in new generation"
        );
        assert!(client.unlock("explicit-before-snapshot".into()).is_err());
        assert!(matches!(peer.read(&mut byte),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
        peer.set_nonblocking(false).unwrap();
        server_write(
            &mut peer,
            &Message::Snapshot {
                revision: 1,
                windows: vec![],
                workspaces: vec![],
                locked: true,
            },
        );
        assert!(matches!(client.poll().unwrap(), Handled::Snapshot { .. }));
        peer
    }
    #[test]
    fn authentication_disconnect_never_replays_and_fresh_action_after_snapshot_can_send() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        initial_auth_snapshot(&mut client, &mut peer);
        // Model a concurrent test child's inherited descriptor without forking.
        // Dropping only `peer` leaves the socket writable while this copy lives;
        // shutdown must disconnect every descriptor for the same endpoint.
        let inherited_peer = peer.try_clone().expect("retained peer descriptor");
        peer.shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(peer);
        assert!(client.unlock("old-controlled-secret".into()).is_err());
        assert_eq!(
            client.connection_generation(),
            0,
            "credential failure must not redial/resend"
        );
        let mut new_peer = auth_reconnect_only_hello(&mut client, &listener);
        let id = client
            .unlock("explicit-new-controlled-secret".into())
            .unwrap();
        assert_eq!(
            server_read(&mut new_peer),
            Message::Command {
                id,
                kind: CommandKind::Unlock {
                    password: tuna_shell_control::Secret("explicit-new-controlled-secret".into())
                }
            }
        );
        drop(inherited_peer);
    }
    #[test]
    fn partial_authentication_write_closes_uncertain_stream_and_never_contaminates_next() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).unwrap();
        let (mut old_peer, _) = listener.accept().unwrap();
        initial_auth_snapshot(&mut client, &mut old_peer);
        rustix::net::sockopt::set_socket_send_buffer_size(&client.stream, 1024).unwrap();
        let password = "controlled-p".repeat(8192);
        let expected = tuna_shell_control::encode_unlock_frame(
            1,
            tuna_shell_control::Secret(password.clone()),
        )
        .unwrap();
        assert!(matches!(
            client.unlock(password),
            Err(ControlError::WouldBlock)
        ));
        old_peer
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut partial = Vec::new();
        old_peer.read_to_end(&mut partial).unwrap();
        assert!(
            !partial.is_empty() && partial.len() < expected.as_bytes().len(),
            "real kernel partial write required"
        );
        assert_eq!(partial, expected.as_bytes()[..partial.len()]);
        drop(old_peer);
        let mut new_peer = auth_reconnect_only_hello(&mut client, &listener);
        let id = client.unlock("fresh-input".into()).unwrap();
        assert_eq!(
            server_read(&mut new_peer),
            Message::Command {
                id,
                kind: CommandKind::Unlock {
                    password: tuna_shell_control::Secret("fresh-input".into())
                }
            }
        );
    }
    #[test]
    fn uncertain_caller_stream_without_redial_path_stays_closed() {
        let (mut client, mut peer) = pair();
        initial_auth_snapshot(&mut client, &mut peer);
        // Keep a duplicate alive to exercise the same inherited-fd teardown
        // hazard without a reconnect path.
        let inherited_peer = peer.try_clone().expect("retained peer descriptor");
        peer.shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(peer);
        assert!(client.unlock("controlled-input".into()).is_err());
        assert!(client
            .unlock("new-input-without-new-transport".into())
            .is_err());
        assert!(client.poll().is_err());
        assert_eq!(client.connection_generation(), 0);
        drop(inherited_peer);
    }

    fn is_transient(e: &ControlError) -> bool {
        matches!(e, ControlError::WouldBlock)
            || matches!(e, ControlError::Io(e) if e.kind() == io::ErrorKind::WouldBlock)
    }

    // A length prefix far over the cap: the stream is desynchronised.
    const OVERSIZE_FRAME: [u8; 8] = [0xFA, 0x00, 0x00, 0x7B, 0x00, 0x00, 0x00, 0x00];

    fn poll_until_snapshot(client: &mut ControlClient, revision: u64) {
        for _ in 0..200 {
            match client.poll() {
                Ok(Handled::Snapshot { revision: r }) if r == revision => return,
                Err(e) if is_transient(&e) => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        panic!("no snapshot {revision}");
    }

    #[test]
    fn a_decode_failure_redials_on_the_same_poll() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        let (mut server1, _) = listener.accept().expect("accept one");
        let generation = client.connection_generation();

        server1.write_all(&OVERSIZE_FRAME).expect("server write");
        assert!(matches!(client.poll(), Err(e) if is_transient(&e)));
        assert!(!client.is_closed());
        assert!(!client.has_buffered_frame());
        assert_ne!(client.connection_generation(), generation);
        let (mut server2, _) = listener.accept().expect("accept redial");
        assert_eq!(
            server_read(&mut server2),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );
        server_write(&mut server2, &snapshot_rev7());
        poll_until_snapshot(&mut client, 7);
    }

    #[test]
    fn a_decode_failure_recovers_after_a_failed_redial() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        let (mut server1, _) = listener.accept().expect("accept one");
        let generation = client.connection_generation();

        // The hub is unreachable while the decode failure arrives.
        let away = dir.path().join("away.sock");
        std::fs::rename(&path, &away).expect("hide socket");
        server1.write_all(&OVERSIZE_FRAME).expect("server write");
        assert!(client.poll().is_err());
        assert!(client.is_closed());
        assert!(client.is_desynchronised(), "not a hang-up");
        assert!(!client.has_buffered_frame(), "the bad frame must not spin");
        // Inside the cooldown: still closed, never reading the old stream.
        assert!(matches!(client.poll(), Err(e) if is_transient(&e)));
        assert!(client.is_closed());
        assert!(!client.has_buffered_frame());

        std::fs::rename(&away, &path).expect("restore socket");
        std::thread::sleep(REDIAL_INTERVAL);
        assert!(matches!(client.poll(), Err(e) if is_transient(&e)));
        assert!(!client.is_closed());
        assert!(!client.is_desynchronised());
        assert_ne!(client.connection_generation(), generation);
        let (mut server2, _) = listener.accept().expect("accept redial");
        assert_eq!(
            server_read(&mut server2),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );
        server_write(&mut server2, &snapshot_rev7());
        poll_until_snapshot(&mut client, 7);
    }

    #[test]
    fn a_hang_up_is_not_a_desynchronised_stream() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        let (server1, _) = listener.accept().expect("accept one");
        let away = dir.path().join("away.sock");
        std::fs::rename(&path, &away).expect("hide socket");
        drop(server1);
        assert!(client.poll().is_err());
        assert!(client.is_closed());
        assert!(!client.is_desynchronised());
    }

    #[test]
    fn a_decode_failure_without_a_socket_leaves_the_client_open() {
        // No socket path, so no redial exists: the peer has not hung up,
        // and the shell's drain must still see an open but unusable
        // connection so it restarts on the undecodable frame instead of
        // redialing a socket that is not there.
        let (mut client, mut peer) = pair();
        peer.write_all(&OVERSIZE_FRAME).expect("server write");
        assert!(matches!(client.poll(), Err(ControlError::Decode(_))));
        assert!(!client.is_closed());
        assert!(client.has_buffered_frame());
    }

    #[test]
    fn unlock_never_writes_to_a_stream_a_decode_failure_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        let (mut server1, _) = listener.accept().expect("accept one");
        client.auth_needs_snapshot = false;

        // The redial fails, so the client stays closed on the old stream.
        let away = dir.path().join("away.sock");
        std::fs::rename(&path, &away).expect("hide socket");
        server1.write_all(&OVERSIZE_FRAME).expect("server write");
        assert!(client.poll().is_err());
        assert!(client.is_closed());

        // A poll leaves the snapshot flag set, which stops unlock() before
        // the writer: cancel_verification() reaches it.
        assert!(client.cancel_verification().is_err());
        server1.set_nonblocking(true).expect("nonblocking");
        let mut buf = [0u8; 64];
        assert!(!matches!(server1.read(&mut buf), Ok(n) if n > 0));
    }

    #[test]
    fn a_send_on_a_closed_client_redials_instead_of_writing_to_the_old_stream() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        let (mut server1, _) = listener.accept().expect("accept one");
        client.peer_minor = Some(97);
        let generation = client.connection_generation();

        // The state a decode failure leaves when its redial failed: closed,
        // with the old stream still open.
        client.closed = true;
        assert!(matches!(
            client.focus_strip_column(1),
            Err(ControlError::WouldBlock)
        ));
        assert!(!client.is_closed());
        assert_ne!(client.connection_generation(), generation);
        let (mut server2, _) = listener.accept().expect("accept redial");
        assert_eq!(
            server_read(&mut server2),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );
        // Nothing was written to the old stream.
        server1.set_nonblocking(true).expect("nonblocking");
        let mut buf = [0u8; 64];
        assert!(!matches!(server1.read(&mut buf), Ok(n) if n > 0));
    }

    #[test]
    fn evicted_session_reconnects_and_resends_over_hello() {
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");

        let mut client = ControlClient::connect(&path).expect("connect");
        let (mut server1, _) = listener.accept().expect("accept one");
        client.send_hello().expect("hello");
        assert_eq!(
            server_read(&mut server1),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );

        // The hub evicts and closes our session (spec R6): the shell
        // sees EOF on its next poll, then EPIPE on its next send.
        // A concurrently forked test child can retain a copy until exec;
        // explicitly hang up the socket so that copy cannot delay EPIPE.
        server1
            .shutdown(std::net::Shutdown::Both)
            .expect("evicted peer shutdown");
        drop(server1);
        let id = client.toggle_overview().expect("resend after reconnect");

        // The reconnect redials: Hello (the resync signal), then the
        // original command with its original request id.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut server2 = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "reconnect redial timed out");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("accept: {e}"),
            }
        };
        assert_eq!(
            server_read(&mut server2),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );
        assert_eq!(
            server_read(&mut server2),
            Message::Command {
                id,
                kind: CommandKind::ToggleOverview
            }
        );
        // Fresh-session semantics: no revision until the new snapshot
        // lands through the normal poll path.
        assert!(client.needs_snapshot());
        assert_eq!(client.revision(), None);
    }

    /// A group toggle's report that crossed a newer command on the wire
    /// must not put the shell back on the layout the command replaced.
    #[test]
    fn an_input_source_change_counts_only_with_no_command_outstanding() {
        let (mut client, mut peer) = handshook();
        let changed = |index| Message::InputSourceChanged { index };
        let applied = |id| Message::CommandResult {
            id,
            status: CommandStatus::Applied,
        };
        server_write(&mut peer, &changed(1));
        assert_eq!(client.poll().unwrap(), Handled::InputSourceChanged(1));

        let first = client.set_input_source(2).unwrap();
        let second = client.set_input_source(0).unwrap();
        for (id, index) in [(first, 2), (second, 0)] {
            assert_eq!(
                server_read(&mut peer),
                Message::Command {
                    id,
                    kind: CommandKind::SetInputSource { index }
                }
            );
        }
        server_write(&mut peer, &changed(1));
        assert_eq!(client.poll().unwrap(), Handled::InputSourceOvertaken);
        server_write(&mut peer, &applied(first));
        client.poll().unwrap();
        server_write(&mut peer, &changed(1));
        assert_eq!(client.poll().unwrap(), Handled::InputSourceOvertaken);
        server_write(&mut peer, &applied(second));
        client.poll().unwrap();
        server_write(&mut peer, &changed(1));
        assert_eq!(client.poll().unwrap(), Handled::InputSourceChanged(1));
    }

    /// The shell's bus name reaches the compositor, and a redialed session
    /// (which starts without one) declares it again right behind Hello.
    #[test]
    fn the_bus_name_is_declared_and_declared_again_after_a_redial() {
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let mut client = ControlClient::connect(&path).expect("connect");
        let (mut server1, _) = listener.accept().expect("accept one");
        let id = client.declare_bus_name(":1.42".into()).expect("sent");
        assert_eq!(
            server_read(&mut server1),
            Message::Command {
                id,
                kind: CommandKind::DeclareBusName {
                    unique_name: ":1.42".into()
                },
            }
        );
        server1
            .shutdown(std::net::Shutdown::Both)
            .expect("evicted peer shutdown");
        drop(server1);
        client.toggle_overview().expect("resend after reconnect");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut server2 = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "reconnect redial timed out");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("accept: {e}"),
            }
        };
        assert_eq!(
            server_read(&mut server2),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );
        assert!(matches!(
            server_read(&mut server2),
            Message::Command {
                kind: CommandKind::DeclareBusName { unique_name },
                ..
            } if unique_name == ":1.42"
        ));
    }

    /// #1193: an app launch's startup sequence reaches the compositor as
    /// `BeginStartupSequence` under the bare desktop id (no `.desktop`),
    /// the app id its window will carry; the shell knows no WM class.
    #[test]
    fn a_launch_begins_its_startup_sequence_under_the_bare_desktop_id() {
        let (mut client, mut peer) = handshook();
        for (desktop_id, app_id) in [
            ("org.gnome.TextEditor.desktop", "org.gnome.TextEditor"),
            ("tuna-probe", "tuna-probe"),
        ] {
            let id = client.begin_startup_sequence(desktop_id).expect("sent");
            assert_eq!(
                server_read(&mut peer),
                Message::Command {
                    id,
                    kind: CommandKind::BeginStartupSequence {
                        app_id: app_id.into(),
                        wm_class: None,
                    },
                }
            );
        }
    }

    #[test]
    fn reconnect_failure_returns_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        let (server1, _) = listener.accept().expect("accept one");
        // Hub and socket both gone: the redial must fail cleanly, not
        // hang or recurse.
        server1
            .shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(server1);
        drop(listener);
        std::fs::remove_file(&path).expect("remove socket");
        assert!(client.poll().is_err());
        assert!(
            client.is_closed(),
            "a failed redial leaves the client closed"
        );
        assert!(client.toggle_overview().is_err());
    }

    #[test]
    fn idle_evicted_session_reconnects_and_receives_fresh_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        let (mut server1, _) = listener.accept().expect("accept one");
        server_write(
            &mut server1,
            &Message::Snapshot {
                revision: 7,
                windows: vec![],
                workspaces: vec![],
                locked: false,
            },
        );
        assert!(matches!(
            client.poll(),
            Ok(Handled::Snapshot { revision: 7 })
        ));
        // An incomplete old frame must not contaminate the new stream.
        server1.write_all(&[10, 0, 0, 0, 1]).expect("partial frame");
        let generation = client.connection_generation();
        server1
            .shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(server1);
        assert!(matches!(client.poll(), Err(ControlError::WouldBlock)));
        assert!(client.needs_snapshot());
        assert_eq!(client.revision(), None);
        // The redial is a fresh, open stream a readability watch re-arms on.
        assert!(!client.is_closed());
        assert_eq!(client.connection_generation(), generation.wrapping_add(1));

        let (mut server2, _) = listener.accept().expect("idle reconnect");
        assert_eq!(
            server_read(&mut server2),
            Message::Hello {
                version: CURRENT_VERSION
            }
        );
        server_write(
            &mut server2,
            &Message::Hello {
                version: CURRENT_VERSION,
            },
        );
        server_write(
            &mut server2,
            &Message::Snapshot {
                revision: 12,
                windows: vec![],
                workspaces: vec![],
                locked: true,
            },
        );
        assert!(matches!(client.poll(), Ok(Handled::Hello)));
        assert!(matches!(
            client.poll(),
            Ok(Handled::Snapshot { revision: 12 })
        ));
        assert!(!client.needs_snapshot());
        assert!(client.locked());
        assert_eq!(client.revision(), Some(12));
        assert_eq!(client.next_request_id, INITIAL_REQUEST_ID);
    }

    /// The blur commands follow the compositor's minor: a 0.90 one cannot
    /// decode the refracted ones, and nothing goes out before its `Hello`,
    /// also when the send itself redials.
    #[test]
    fn blur_commands_follow_the_compositors_minor() {
        use tuna_shell_control::{BlurEffects, BlurPart, BlurPartStyle, BlurRefraction};
        let effects = BlurEffects {
            refraction: BlurRefraction {
                strength_milli: 1000,
                edge_size: 32,
                tint_rgba_milli: [714, 714, 714, 100],
            },
            ..BlurEffects::NEUTRAL
        };
        let style = BlurPartStyle {
            part: BlurPart::Applications,
            sigma: 15,
            brightness_milli: 600,
            effects,
        };
        let refracted = [
            CommandKind::SetRefractedBlurEffects { effects },
            CommandKind::SetRefractedBlurPartStyle { style },
        ];
        let plain = [
            CommandKind::SetBlurEffects {
                effects: effects.without_refraction(),
            },
            CommandKind::SetBlurPartStyle {
                style: style.without_refraction(),
            },
        ];

        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        client.send_hello().expect("hello");
        for (minor, expected) in [(91, refracted), (90, plain)] {
            let (mut server, _) = listener.accept().expect("accept");
            assert!(matches!(server_read(&mut server), Message::Hello { .. }));
            assert!(matches!(
                client.set_blur_effects(effects),
                Err(ControlError::WouldBlock)
            ));
            assert!(matches!(
                client.set_blur_part_style(style),
                Err(ControlError::WouldBlock)
            ));
            server_write(
                &mut server,
                &Message::Hello {
                    version: ProtocolVersion::new(CURRENT_VERSION.major, minor),
                },
            );
            assert!(matches!(client.poll(), Ok(Handled::Hello)));
            let ids = [
                client.set_blur_effects(effects).expect("effects"),
                client.set_blur_part_style(style).expect("part style"),
            ];
            for (id, kind) in ids.into_iter().zip(expected) {
                assert_eq!(server_read(&mut server), Message::Command { id, kind });
            }
            // The next send meets a dead peer and redials.
            server
                .shutdown(std::net::Shutdown::Both)
                .expect("peer shutdown");
            drop(server);
            let generation = client.connection_generation();
            assert!(matches!(
                client.set_blur_part_style(style),
                Err(ControlError::WouldBlock)
            ));
            assert_eq!(client.connection_generation(), generation.wrapping_add(1));
        }
    }

    #[test]
    fn unavailable_hub_limits_idle_redials() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, listener) = listener_at(&dir);
        let mut client = ControlClient::connect(&path).expect("connect");
        let (server, _) = listener.accept().expect("accept");
        server
            .shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(server);
        drop(listener);
        std::fs::remove_file(&path).expect("remove socket");
        assert!(matches!(client.poll(), Err(ControlError::Io(_))));
        // Fix the deadline well into the future to make the cooldown
        // assertion independent of a loaded test host's timing.
        let deadline = Instant::now() + Duration::from_secs(60);
        client.next_poll_reconnect = Some(deadline);
        assert!(matches!(client.poll(), Err(ControlError::WouldBlock)));
        assert_eq!(client.next_poll_reconnect, Some(deadline));
        assert!(client.needs_snapshot());
    }

    #[test]
    fn supplied_stream_reports_eof_without_redial() {
        let (mut client, peer) = pair();
        peer.shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(peer);
        assert!(matches!(client.poll(), Err(ControlError::Io(e))
            if e.kind() == io::ErrorKind::UnexpectedEof));
    }

    #[test]
    fn frames_read_ahead_show_as_buffered_until_polled() {
        let (mut client, mut peer) = handshook();
        // Two frames in one write: the first read takes both off the
        // socket, so only the buffer still holds the second.
        let mut both = encode_frame(&snapshot_rev7());
        both.extend_from_slice(&encode_frame(&Message::Overview { open: true }));
        peer.write_all(&both).expect("server write");
        assert!(!client.has_buffered_frame());
        assert_eq!(
            client.poll().expect("snapshot"),
            Handled::Snapshot { revision: 7 }
        );
        assert!(client.has_buffered_frame());
        assert_eq!(
            client.poll().expect("overview"),
            Handled::Overview { open: true }
        );
        assert!(!client.has_buffered_frame());
        // Half a frame is not a frame.
        let frame = encode_frame(&Message::Overview { open: false });
        peer.write_all(&frame[..frame.len() - 1])
            .expect("server write");
        assert!(client.poll().is_err());
        assert!(!client.has_buffered_frame());
        assert!(!client.is_closed());
    }

    #[test]
    fn a_hung_up_peer_marks_the_client_closed() {
        let (mut client, peer) = handshook();
        assert!(client.poll().is_err());
        assert!(!client.is_closed(), "WouldBlock is not a hang-up");
        // Shut the peer down instead of only dropping it: a test thread that
        // forks a child concurrently holds a copy of every fd until exec,
        // which keeps a merely dropped peer open.
        peer.shutdown(std::net::Shutdown::Both)
            .expect("peer shutdown");
        drop(peer);
        assert!(matches!(client.poll(), Err(ControlError::Io(e))
            if e.kind() == io::ErrorKind::UnexpectedEof));
        assert!(client.is_closed());
    }

    #[test]
    fn the_socket_is_exposed_for_a_readability_watch() {
        let (client, _peer) = pair();
        assert_eq!(client.as_fd().as_raw_fd(), client.as_raw_fd());
        assert!(client.as_raw_fd() >= 0);
    }
}

/// The shell's side of the named features (#2662, ADR 0026).
#[cfg(test)]
mod feature_tests {
    use super::*;
    use serde::{Deserialize, Serialize};
    use std::os::unix::net::UnixListener;
    use tuna_shell_control::{decode_frame, encode_frame, ProtocolVersion};

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct Level(u8);

    impl Feature for Level {
        const NAME: &'static str = "test_level";

        fn is_valid(&self) -> bool {
            self.0 <= 100
        }
    }

    fn write(peer: &mut UnixStream, message: &Message) {
        peer.write_all(&encode_frame(message)).unwrap();
    }

    fn hello(minor: u16) -> Message {
        Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, minor),
        }
    }

    fn listing(names: &[&str]) -> Message {
        Message::Features {
            names: names.iter().map(|&name| name.to_owned()).collect(),
        }
    }

    fn ours() -> Message {
        Message::Features {
            names: features::ours(),
        }
    }

    /// Every whole frame waiting for the compositor's end.
    fn waiting(peer: &mut UnixStream) -> Vec<Message> {
        let mut bytes = Vec::new();
        peer.set_nonblocking(true).unwrap();
        let mut chunk = [0u8; 4096];
        while let Ok(n @ 1..) = peer.read(&mut chunk) {
            bytes.extend_from_slice(&chunk[..n]);
        }
        peer.set_nonblocking(false).unwrap();
        let mut frames = Vec::new();
        while let Some(total) = framing::complete_frame_len(&bytes).unwrap() {
            frames.push(decode_frame(&bytes[..total]).unwrap());
            bytes.drain(..total);
        }
        assert!(bytes.is_empty(), "a partial frame");
        frames
    }

    /// A client greeted by a compositor of `minor` through `await_hello`.
    fn greeted(minor: u16) -> (ControlClient, UnixStream) {
        let (ours, mut peer) = UnixStream::pair().unwrap();
        let mut client = ControlClient::new(ours).unwrap();
        client.send_hello().unwrap();
        assert_eq!(waiting(&mut peer), [hello(CURRENT_VERSION.minor)]);
        write(&mut peer, &hello(minor));
        client.await_hello().unwrap();
        (client, peer)
    }

    #[test]
    fn the_list_goes_out_once_after_the_compositors_hello() {
        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        assert_eq!(waiting(&mut peer), [ours()]);
        client.request_snapshot().unwrap();
        write(&mut peer, &hello(CURRENT_VERSION.minor));
        assert_eq!(client.poll().unwrap(), Handled::Hello);
        assert_eq!(waiting(&mut peer), [hello(CURRENT_VERSION.minor)]);
    }

    #[test]
    fn a_compositor_of_the_previous_minor_is_sent_no_feature() {
        let (mut client, mut peer) = greeted(FEATURES_MINOR - 1);
        assert_eq!(client.peer_supports::<Level>(), Some(false));
        assert_eq!(client.send_feature(&Level(1)).unwrap(), None);
        assert_eq!(waiting(&mut peer), []);
        write(
            &mut peer,
            &Message::Snapshot {
                revision: 1,
                windows: Vec::new(),
                workspaces: Vec::new(),
                locked: false,
            },
        );
        assert_eq!(client.poll().unwrap(), Handled::Snapshot { revision: 1 });
        assert!(client.input_method_actions_allowed());
    }

    /// The compositor accepts an older shell, so the refusal is the shell's
    /// (ADR 0026, mixed peers).
    #[test]
    fn a_compositor_of_a_newer_minor_is_refused_and_sent_no_list() {
        let (ours, mut peer) = UnixStream::pair().unwrap();
        let mut client = ControlClient::new(ours).unwrap();
        client.send_hello().unwrap();
        assert_eq!(waiting(&mut peer), [hello(CURRENT_VERSION.minor)]);
        write(&mut peer, &hello(CURRENT_VERSION.minor + 1));
        assert!(matches!(
            client.await_hello(),
            Err(ControlError::Remote {
                kind: ErrorKind::IncompatibleVersion,
                ..
            })
        ));
        assert_eq!(client.peer_supports::<Level>(), None);
        assert_eq!(waiting(&mut peer), []);
        assert!(!client.input_method_actions_allowed());
    }

    #[test]
    fn a_command_goes_only_to_a_compositor_that_lists_the_feature() {
        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        waiting(&mut peer);
        // Its list is still to come: not yet known, and nothing is lost.
        assert_eq!(client.peer_supports::<Level>(), None);
        assert!(matches!(
            client.send_feature(&Level(1)),
            Err(ControlError::WouldBlock)
        ));
        write(&mut peer, &listing(&["test_other"]));
        assert_eq!(client.poll().unwrap(), Handled::Features);
        assert_eq!(client.send_feature(&Level(1)).unwrap(), None);
        assert_eq!(waiting(&mut peer), []);

        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        waiting(&mut peer);
        write(&mut peer, &listing(&[Level::NAME]));
        client.poll().unwrap();
        assert!(client.send_feature(&Level(101)).is_err());
        let id = client.send_feature(&Level(5)).unwrap().unwrap();
        let sent = Message::Command {
            id,
            kind: CommandKind::Feature {
                name: Level::NAME.into(),
                body: features::encode(&Level(5)).unwrap(),
            },
        };
        assert_eq!(waiting(&mut peer), [sent]);
        // A resync `Hello` keeps the names.
        write(&mut peer, &hello(CURRENT_VERSION.minor));
        client.poll().unwrap();
        assert_eq!(client.peer_supports::<Level>(), Some(true));
    }

    /// Blur my Shell's static blur (#1946): without the feature nothing is
    /// sent, and that counts as sent; until the list comes it is asked
    /// again.
    #[test]
    fn a_compositor_without_static_blur_is_sent_nothing() {
        use tuna_shell_control::features::static_blur::StaticBlur;
        let still = StaticBlur {
            panel: true,
            dash_to_dock: true,
        };
        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        waiting(&mut peer);
        assert!(matches!(
            client.send_feature(&still),
            Err(ControlError::WouldBlock)
        ));
        write(&mut peer, &listing(&["test_other"]));
        client.poll().unwrap();
        assert_eq!(client.send_feature(&still).unwrap(), None);
        assert_eq!(waiting(&mut peer), []);

        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        waiting(&mut peer);
        write(&mut peer, &listing(&["static_blur"]));
        client.poll().unwrap();
        assert!(client.send_feature(&still).unwrap().is_some());
        assert_eq!(waiting(&mut peer).len(), 1);
    }

    /// Blur my Shell's refraction sampling (#1946): a compositor without
    /// the feature is sent nothing beyond the 0.91 styles.
    #[test]
    fn a_compositor_without_refraction_sampling_is_sent_nothing() {
        use tuna_shell_control::features::refraction_sampling::RefractionSampling;
        let sampling = RefractionSampling::default();
        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        waiting(&mut peer);
        assert!(matches!(
            client.send_feature(&sampling),
            Err(ControlError::WouldBlock)
        ));
        write(&mut peer, &listing(&["static_blur"]));
        client.poll().unwrap();
        assert_eq!(client.send_feature(&sampling).unwrap(), None);
        assert_eq!(waiting(&mut peer), []);

        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        waiting(&mut peer);
        write(&mut peer, &listing(&["refraction_sampling"]));
        client.poll().unwrap();
        assert!(client.send_feature(&sampling).unwrap().is_some());
        assert_eq!(waiting(&mut peer).len(), 1);
    }

    /// Blur my Shell's refraction shape (#1946): a compositor without the
    /// feature is sent nothing.
    #[test]
    fn a_compositor_without_refraction_shape_is_sent_nothing() {
        use tuna_shell_control::features::refraction_shape::RefractionShape;
        let shape = RefractionShape::default();
        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        waiting(&mut peer);
        assert!(matches!(
            client.send_feature(&shape),
            Err(ControlError::WouldBlock)
        ));
        write(&mut peer, &listing(&["refraction_sampling"]));
        client.poll().unwrap();
        assert_eq!(client.send_feature(&shape).unwrap(), None);
        assert_eq!(waiting(&mut peer), []);

        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        waiting(&mut peer);
        write(&mut peer, &listing(&["refraction_shape"]));
        client.poll().unwrap();
        assert!(client.send_feature(&shape).unwrap().is_some());
        assert_eq!(waiting(&mut peer).len(), 1);
    }

    /// Blur my Shell's refraction lighting (#1946): a compositor without
    /// the feature is sent nothing.
    #[test]
    fn a_compositor_without_refraction_lighting_is_sent_nothing() {
        use tuna_shell_control::features::refraction_lighting::RefractionLighting;
        let lighting = RefractionLighting::default();
        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        waiting(&mut peer);
        assert!(matches!(
            client.send_feature(&lighting),
            Err(ControlError::WouldBlock)
        ));
        write(&mut peer, &listing(&["refraction_sampling"]));
        client.poll().unwrap();
        assert_eq!(client.send_feature(&lighting).unwrap(), None);
        assert_eq!(waiting(&mut peer), []);

        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        waiting(&mut peer);
        write(&mut peer, &listing(&["refraction_lighting"]));
        client.poll().unwrap();
        assert!(client.send_feature(&lighting).unwrap().is_some());
        assert_eq!(waiting(&mut peer).len(), 1);
    }

    /// Blur my Shell's lockscreen effects (#1946): without the feature
    /// nothing is sent, and that counts as sent; until the list comes it is
    /// asked again.
    #[test]
    fn a_compositor_without_lock_effects_is_sent_nothing() {
        use tuna_shell_control::features::lock_effects::LockEffects;
        let tinted = LockEffects {
            color_rgba_milli: [1000, 0, 0, 500],
            ..LockEffects::NEUTRAL
        };
        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        waiting(&mut peer);
        assert!(matches!(
            client.send_feature(&tinted),
            Err(ControlError::WouldBlock)
        ));
        write(&mut peer, &listing(&["test_other"]));
        client.poll().unwrap();
        assert_eq!(client.send_feature(&tinted).unwrap(), None);
        assert_eq!(waiting(&mut peer), []);

        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        waiting(&mut peer);
        write(&mut peer, &listing(&["lock_effects"]));
        client.poll().unwrap();
        assert!(client.send_feature(&tinted).unwrap().is_some());
        assert_eq!(waiting(&mut peer).len(), 1);
    }

    #[test]
    fn a_payload_reaches_the_caller_and_an_unknown_name_keeps_the_connection() {
        let (mut client, mut peer) = greeted(CURRENT_VERSION.minor);
        let body = features::encode(&Level(5)).unwrap();
        for name in ["never_heard_of", Level::NAME] {
            write(
                &mut peer,
                &Message::Feature {
                    name: name.into(),
                    body: body.clone(),
                },
            );
            let Handled::Feature { name: got, body } = client.poll().unwrap() else {
                panic!("expected the feature frame");
            };
            assert_eq!(got, name);
            assert_eq!(features::decode::<Level>(&body), Ok(Level(5)));
        }
        write(&mut peer, &Message::Overview { open: true });
        assert_eq!(client.poll().unwrap(), Handled::Overview { open: true });
        assert!(!client.is_closed());
    }

    #[test]
    fn the_names_do_not_survive_a_reconnect() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control");
        let listener = UnixListener::bind(&path).unwrap();
        let mut client = ControlClient::connect(&path).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        // The poll path learns the minor here, not `await_hello`.
        write(&mut peer, &hello(CURRENT_VERSION.minor));
        write(&mut peer, &listing(&[Level::NAME]));
        client.poll().unwrap();
        client.poll().unwrap();
        assert_eq!(waiting(&mut peer), [ours()]);
        assert_eq!(client.peer_supports::<Level>(), Some(true));

        // A child forked by a parallel test holds a copy until it execs.
        let _inherited = peer.try_clone().unwrap();
        // Not just a drop: that leaves the connection open while a copy of
        // the socket lives.
        peer.shutdown(std::net::Shutdown::Both).unwrap();
        // Chosen for the old peer: not replayed to the new one.
        assert!(matches!(
            client.send_feature(&Level(5)),
            Err(ControlError::WouldBlock)
        ));
        let (mut peer, _) = listener.accept().unwrap();
        assert_eq!(client.peer_supports::<Level>(), None);
        assert_eq!(waiting(&mut peer), [hello(CURRENT_VERSION.minor)]);
        // The new compositor is older: no list, no command.
        write(&mut peer, &hello(FEATURES_MINOR - 1));
        client.poll().unwrap();
        assert_eq!(client.send_feature(&Level(5)).unwrap(), None);
        assert_eq!(waiting(&mut peer), []);

        // And back to a current one: our list goes out again.
        peer.shutdown(std::net::Shutdown::Both).unwrap();
        assert!(client.poll().is_err());
        let (mut peer, _) = listener.accept().unwrap();
        write(&mut peer, &hello(CURRENT_VERSION.minor));
        client.poll().unwrap();
        assert_eq!(waiting(&mut peer), [hello(CURRENT_VERSION.minor), ours()]);
    }
}
