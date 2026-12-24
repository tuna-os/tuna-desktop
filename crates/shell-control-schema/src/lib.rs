//! Versioned shell control protocol (Wave 2 stream 1).
//!
//! Private local IPC between the compositor (authoritative) and the shell
//! host: explicit major/minor negotiation, full snapshots on (re)connect,
//! ordered incremental changes, request-ID-bearing commands, and
//! compositor-issued activation tokens.
//!
//! Wire format per ADR 0002: each frame is a u32 little-endian length prefix
//! followed by a postcard body. Frames larger than [`MAX_FRAME_BYTES`] are
//! rejected before any postcard decoding happens.
//!
//! Stability: internal. This crate is not published and makes no SemVer
//! promise for its Rust API. The wire format is versioned by
//! [`ProtocolVersion`]; the rules for changing it are in
//! `docs/api-stability.md` in the repository.

pub mod app_grid;
pub mod framing;
pub mod gl;
#[cfg(feature = "gio")]
pub mod gsettings;
pub mod introspect;
pub mod motion;
pub mod screenshot_ui;
pub mod scroll_chords;
pub use motion::{MotionLevel, MotionPolicy};

use serde::{Deserialize, Serialize};

use framing::FrameError;
/// Maximum accepted frame body size in bytes (1 MiB, per ADR 0002).
///
/// Defined by the message-agnostic [`framing`] codec and enforced in
/// [`decode_frame`] before postcard decoding, so a hostile or buggy peer
/// cannot force a large allocation.
pub use framing::MAX_FRAME_BYTES;

/// Maximum window title length in bytes.
///
/// Titles are untrusted text (spec 001); over-long titles are rejected in
/// [`decode_frame`] with [`DecodeError::TitleTooLong`].
pub const MAX_TITLE_LEN: usize = 512;

pub mod layer_namespaces;
pub use layer_namespaces::{
    close_dialog_namespace, close_dialog_window, APP_GRID_NAMESPACE, BANNER_NAMESPACE,
    CLIPBOARD_CONSENT_NAMESPACE, CLOSE_DIALOG_NAMESPACE, CTRL_ALT_TAB_NAMESPACE, DASH_NAMESPACE,
    DISPLAY_CHANGE_NAMESPACE, DOCK_EDGE_NAMESPACE, DOCK_NAMESPACE, END_SESSION_NAMESPACE,
    FOLDER_DIALOG_NAMESPACE, GTK_BANNERS_NAMESPACE, GTK_PANEL_NAMESPACE, IBUS_CANDIDATES_NAMESPACE,
    INITIAL_SETUP_PANEL_NAMESPACE, KBD_A11Y_NAMESPACE, KEYRING_PROMPT_NAMESPACE,
    MOUNT_OPERATION_NAMESPACE, NETWORK_AGENT_NAMESPACE, OSD_NAMESPACE, OSK_NAMESPACE,
    OVERVIEW_NAMESPACE, PAD_OSD_NAMESPACE, PANEL_NAMESPACE, POINTER_A11Y_NAMESPACE,
    POLKIT_NAMESPACE, PREVIEW_CHROME_NAMESPACE, RESIZE_POPUP_NAMESPACE, SCREENSHOT_NAMESPACE,
    SHORTCUT_CONSENT_NAMESPACE, STRIP_MINIMAP_NAMESPACE, SWITCHER_ICONS_NAMESPACE,
    SWITCHER_NAMESPACE, SWITCHER_THUMBNAILS_NAMESPACE, WELCOME_NAMESPACE, WINDOW_MENU_NAMESPACE,
    WORKSPACE_POPUP_NAMESPACE,
};

/// Panel height in pixels (compositor ↔ shell contract).
///
/// The shell renders the panel at this height; the compositor uses this to inset
/// the work area and position the Activities trigger strip. Must stay in sync
/// across both implementations.
pub const PANEL_HEIGHT: u32 = 32;

/// The shell's exit status asking the compositor to start it again at
/// once: GNOME's Alt+F2 `r` / `restart`. The compositor respawns it with
/// no backoff and without spending the crash budget, so windows and the
/// session stay up while the panel, dock and overlays come back fresh.
/// `EX_TEMPFAIL` ("try again"), which no crash produces.
pub const SHELL_RESTART_EXIT_CODE: i32 = 75;

/// Set for the supervised shell when the session starts in the overview
/// (`--startup-overview`, as a real login does). It is absent when the
/// session starts on the desktop, so GNOME's one-shot login startup
/// animation (`runStartupAnimation`) is not replayed on the first overview
/// the user opens by hand.
pub const STARTUP_OVERVIEW_ENV: &str = "TUNA_STARTUP_OVERVIEW";
/// The only value [`STARTUP_OVERVIEW_ENV`] carries when the session starts
/// in the overview. Absent otherwise: inherited values cannot enable the
/// login animation in a desktop-first session.
pub const STARTUP_OVERVIEW_ENV_VALUE: &str = "1";

/// How close, in logical pixels, a window's top edge may come to the
/// bottom of the top bar before [`Message::WindowNearPanel`] holds: Blur
/// my Shell's `5 * scale_factor` margin (`window_proximity.js`), in
/// logical pixels.
pub const PANEL_PROXIMITY_MARGIN: i32 = 5;

/// Opaque window identifier minted by the compositor.
///
/// Never reused during a compositor session (spec 001); the shell must treat
/// it as an opaque key, never as a pointer, index, or capability.
pub type WindowId = u64;

/// Opaque workspace identifier minted by the compositor.
pub type WorkspaceId = u64;

/// Protocol version with explicit major/minor negotiation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolVersion {
    /// Incompatible change counter. Any mismatch is a hard error.
    pub major: u16,
    /// Backwards-compatible extension counter within a major version.
    pub minor: u16,
}

impl ProtocolVersion {
    /// Version spoken by this crate.
    ///
    /// `0.2` adds a per-window `activation_token` to `WindowInfo`. The
    /// postcard body is positional, so the field addition is
    /// wire-incompatible with `0.1` despite the minor bump; both sides
    /// always ship from this workspace, and a mixed pair fails closed at
    /// decode time.
    ///
    /// `0.3` appends the compositor-to-shell `Overview` message (002
    /// overview triggers). Enum variants serialize by index and the new
    /// variant sits last, so earlier discriminants are untouched.
    ///
    /// `0.4` appends the compositor-to-shell `Switcher` message (002
    /// Alt-Tab drive), again last for the same reason.
    ///
    /// `0.5` appends the shell-to-compositor `CloseWindow` command
    /// (dock quit), again last for the same reason.
    ///
    /// `0.6` appends `locked` to the compositor-to-shell `Snapshot` and
    /// the shell-to-compositor `Lock` command (session-lock). The struct
    /// field sits last and the enum variant sits last, so earlier
    /// positions are untouched; like `0.2`, the body is still
    /// wire-incompatible with older peers despite the minor bump, and
    /// both sides always ship from this workspace.
    ///
    /// `0.7` appends the compositor-to-shell `Outputs` message
    /// (multi-monitor inventory), again last for the same reason.
    ///
    /// `0.8` appends the compositor-to-shell `Environment` message
    /// (session variables such as `DISPLAY` once XWayland is up), again
    /// last for the same reason.
    ///
    /// `0.9` appends the shell-to-compositor `SetIdleTimeout` command
    /// (GNOME's idle and lock settings, #63), again last.
    ///
    /// `0.10` appends the shell-to-compositor `SetOverviewSearch`
    /// command (search hides the workspace view, as in GNOME), again last.
    ///
    /// `0.11` appends the shell-to-compositor `SetInputSettings` command
    /// (GNOME's keyboard, touchpad and mouse settings), again last.
    ///
    /// `0.12` appends the shell-to-compositor `SetOverviewAppGrid`
    /// command (the app grid shrinks the workspaces to thumbnails along
    /// the top, as in GNOME), again last.
    ///
    /// `0.13` appends the compositor-to-shell `OverviewPreviews` message
    /// (where each window preview sits, so the shell can draw GNOME's
    /// app icons, captions and close buttons on them), again last.
    ///
    /// `0.14` appends the shell-to-compositor `Unlock` command (the lock
    /// screen's password, verified by the compositor), again last.
    ///
    /// `0.15` appends the shell-to-compositor `SetAccelerators` command
    /// and the compositor-to-shell `AcceleratorActivated` message
    /// (org.gnome.Shell's GrabAccelerators for gnome-settings-daemon's
    /// media keys), again last.
    ///
    /// `0.16` appends the compositor-to-shell `WindowMenu` message and
    /// the shell-to-compositor `WindowAction` command (GNOME's window
    /// menu), again last.
    ///
    /// `0.17` appends the compositor-to-shell `WorkspacePopup` message
    /// (GNOME's workspace switcher popup), again last.
    ///
    /// `0.18` appends `Maximize`, `ToggleTiledLeft` and `ToggleTiledRight`
    /// to `WindowAction` and the shell-to-compositor `SwitchInputSource`
    /// command (GNOME's rebindable window-manager keys), again last.
    ///
    /// `0.19` appends `StepWindow` and `Key` to `SwitcherAction` and the
    /// shell-to-compositor `SetSwitcherThumbnails` command (GNOME's
    /// window thumbnails in the Alt+Tab switcher), again last.
    ///
    /// `0.20` appends the shell-to-compositor `SetSwitcherKeys` command
    /// (GNOME's rebindable switcher keys), again last.
    ///
    /// `0.21` appends `enable_animations` to `InputSettings`. Like earlier
    /// positional struct extensions, the postcard body changes and both
    /// sides ship together from this workspace.
    ///
    /// `0.22` appends shortcut inhibition consent requests and responses.
    ///
    /// `0.23` appends window/cycle switcher actions and pointer output.
    ///
    /// `0.24` appends window-backed icon metadata to WindowInfo.
    /// Postcard positional structs require peers to upgrade together.
    ///
    /// `0.25` appends mouse/touchpad handedness to InputSettings.
    /// Both peers ship together because the postcard body is positional.
    /// `0.26` appends the shell text direction to InputSettings.
    /// Both positional postcard peers ship together.
    /// `0.27` appends hardware Screen Reader preference/status messages.
    ///
    /// `0.28` replaces `InputSettings::enable_animations` with `motion`,
    /// GNOME's three-state motion policy plus its slow-down factor.
    /// The positional postcard body changes, so both peers ship together.
    /// `0.29` appends private screenshot selection pointer movement.
    /// `0.30` appends live sound/bell and attached-modal brightness preferences.
    /// `0.31` appends workspace and edge-tiling preferences.
    /// `0.32` appends trusted dash icon targets for minimize/restore.
    /// `0.33` appends cursor theme, size, locate-pointer and its keysym preference.
    /// `0.34` appends keyboard accessibility aids and toggle notifications.
    /// `0.35` appends atomic wellbeing scene effects.
    /// `0.36` appends GNOME's pointer accessibility aids to
    /// `InputSettings`, the shell-to-compositor `SetDwellClickType`
    /// command and the compositor-to-shell `DwellClickType` and
    /// `PointerTimeout` messages (hover click's chooser and GNOME's pie
    /// timer). Positional: both peers ship together.
    /// `0.37` appends NativeOutputInventory without altering OutputInfo.
    /// `0.38` appends typed accelerator grabs
    /// (`SetAcceleratorGrabs`) and `AcceleratorDeactivated`.
    /// `0.39` appends the mouse acceleration profile to InputSettings.
    /// Positional postcard peers must ship together.
    /// `0.40` appends GNOME's per-device-class touchpad, mouse, trackball
    /// and pointing-stick settings to InputSettings (send-events, click
    /// method, scroll methods, tap options, middle-click emulation,
    /// scroll-wheel emulation and per-class acceleration).
    /// `MouseAccelProfile` becomes `PointerAccelProfile`; positional
    /// postcard peers must ship together.
    /// `0.41` appends mutter's `center-new-windows` to InputSettings;
    /// positional postcard peers must ship together.
    /// `0.42` appends GNOME's display-change confirmation: compositor-to-shell
    /// `ConfirmDisplayChange` and shell-to-compositor `CompleteDisplayChange`.
    /// `0.43` appends GNOME's on-screen keyboard (#349): the
    /// shell-to-compositor `OskInput` command (typing into the focused
    /// client) and the compositor-to-shell `OnScreenKeyboard` message
    /// (input-method focus, the input-panel request and touch-mode
    /// auto-show); positional postcard peers must ship together.
    /// `0.44` appends the lock screen's authentication conversation (GDM's
    /// UserVerifier shape): shell-to-compositor `BeginVerification`,
    /// `AnswerQuery` and `CancelVerification`, and compositor-to-shell
    /// `AuthEvent`. Positional postcard peers must ship together.
    /// `0.45` appends drawing-tablet shell UI (P-IN-05): compositor-to-shell
    /// `ShowOsd`, `ShowPadOsd`, `PadOsdLabels`, `PadOsdInput`, `ClosePadOsd`
    /// and shell-to-compositor `RequestPadOsd`, `PadOsdClosed`.
    /// Positional postcard peers must ship together.
    /// `0.46` appends compositor-to-shell `SeatTouchMode` (the seat's
    /// touch-mode, which picks the unlock dialog's hint text, #502).
    /// Positional postcard peers must ship together.
    /// `0.47` appends `opacity` to `SwitcherThumbnail` (the switcher's
    /// window images fade with their GTK frame, altTab.js 51
    /// THUMBNAIL_FADE_TIME and switcherPopup.js POPUP_FADE_OUT_TIME) and
    /// the shell-to-compositor `CloseMenuUnanimated` command (panelMenu.js
    /// 51 `vfunc_hide`: a hidden panel button's menu closes without
    /// BoxPointer's close). Positional postcard peers must ship together.
    /// `0.48` appends the compositor-to-shell `WorkspaceProgress` message
    /// (a finger-following workspace swipe's position, for the Activities
    /// dots, #596). Positional postcard peers must ship together.
    /// `0.49` appends the compositor-to-shell `OverviewSwipe` message (the
    /// overview controls state a touchpad swipe holds or settles, so the
    /// shell's app grid follows it, #593). Positional postcard peers must
    /// ship together.
    /// `0.50` appends mutter's close dialog for windows that stopped
    /// answering pings (#1035): compositor-to-shell `ShowCloseDialog` and
    /// `HideCloseDialog`, and the shell-to-compositor `RespondCloseDialog`
    /// (gnome-shell's Force Quit / Wait). Positional postcard peers must
    /// ship together.
    /// `0.51` appends the compositor-to-shell `LockScreenShown` message
    /// (the lock curtain has landed, screenShield.js `_lockScreenShown`):
    /// the shell reports the screen saver active only then, because
    /// gnome-settings-daemon blanks the screen on `ActiveChanged(true)`.
    /// Positional postcard peers must ship together.
    /// `0.52` appends the shell-to-compositor `DeclareBusName` command: the
    /// supervised shell names its session-bus connection over this
    /// pidfd-pinned socket, and the compositor recognises the shell on
    /// D-Bus by that unique name only (ADR 0010). Positional postcard peers
    /// must ship together.
    /// `0.53` appends mutter's `auto-maximize` and `overlay-key` to
    /// InputSettings and the shell-to-compositor `BeginStartupSequence`
    /// (an app launch's startup sequence: the busy cursor until its window
    /// maps). Positional postcard peers must ship together.
    /// `0.54` appends the active remote access grants (GNOME 51
    /// `status/remoteAccess.js` over mutter's `MetaRemoteAccessHandle`s):
    /// compositor-to-shell `RemoteAccess` and the shell-to-compositor
    /// `StopRemoteAccess` (#1162 F2). Positional postcard peers must ship together.
    /// `0.55` appends the shell-to-compositor `WakeUpScreen` command (a
    /// notification wakes the locked, blanked screen, #348). Positional
    /// postcard peers must ship together.
    /// `0.56` appends GNOME's per-class `custom-accel-config` curves and the
    /// touchpad `disable-while-typing-timeout` to InputSettings (#343).
    /// `0.61` (provisional: 0.57-0.60 are reserved for other open
    /// changes) appends GNOME's bottom-edge OSK drag: compositor-to-shell
    /// `OskGesture` (`ShellEdgeDragGesture` progress, activate, cancel).
    /// Positional postcard peers must ship together.
    /// `0.62` appends text-input-v3 version 2's input-panel OFF request:
    /// compositor-to-shell `HideInputPanel`, sent after the
    /// `OnScreenKeyboard` update it belongs to. Positional postcard peers
    /// must ship together.
    /// `0.63` appends compositor-to-shell `WindowNearPanel`: whether a
    /// window reaches the GTK shell's top bar, which the opt-in shell
    /// blur makes opaque again (Blur my Shell's window proximity).
    /// Positional postcard peers must ship together.
    /// `0.64` appends compositor-to-shell `WindowAttention`: a window's
    /// mutter `demands-attention` and `urgent` flags, for gnome-shell's
    /// "“%s” is ready" notification (`windowAttentionHandler.js`).
    /// Positional postcard peers must ship together.
    /// `0.65` appends `xkb_model` (`org.gnome.desktop.input-sources
    /// xkb-model`) to InputSettings (#346). Positional postcard peers must
    /// ship together.
    /// `0.66` appends the `Smartcard` lock-screen authentication service
    /// (GDM's `gdm-smartcard`, #366): a new `AuthService` variant.
    /// Positional postcard peers must ship together.
    /// `0.67` appends compositor-to-shell `OverviewWindowDrag`: whether a
    /// window preview is being dragged in the overview, for the dash's
    /// drag fade (#499). Positional postcard peers must ship together.
    /// `0.68` appends GNOME's on-screen keyboard surrounding-text features
    /// (#1201): compositor-to-shell `OskAutoShift` (the Shift decision of
    /// `_updateLevelFromHints` for an auto-capitalised field, never the
    /// text) and the `OskInput::Delete` variant (`toggleDelete`: the
    /// compositor deletes character by character, then word by word).
    /// Positional postcard peers must ship together.
    /// `0.69` appends GNOME's
    /// remaining window-manager key actions to `WindowAction`
    /// (`ToggleFullscreen`, `Raise`, `Lower`, `RaiseOrLower`,
    /// `MaximizeVertically`, `MaximizeHorizontally`, `MoveToMonitor`,
    /// `MoveTo` and `ToggleShowDesktop`). Positional postcard peers must
    /// ship together.
    /// `0.70` appends compositor-to-shell `DockOverlap`: which windows reach the
    /// shell's dock on one output, for Dash to Dock's intellihide.
    /// Positional postcard peers must ship together.
    /// `0.71` appends the shell-to-compositor `SetBlurWindows` command:
    /// the windows blurred behind as a whole (Blur my Shell's
    /// applications). Positional postcard peers must ship together.
    /// `0.72` appends `SetBlurStyle` (Blur my Shell's sigma and
    /// brightness). Positional postcard peers must ship together.
    /// `0.73` appends `SetDockPressure` and compositor-to-shell
    /// `DockPressure` (Dash to Dock's pressure reveal). Positional
    /// postcard peers must ship together.
    /// `0.74` appends `color_filter` to InputSettings: Tuna's colour-vision
    /// filter (`org.tuna.shell.color-filter`, #1643). Positional postcard
    /// peers must ship together.
    /// `0.75` appends `SetClipboardHistory` and `ClipboardHistory`
    /// commands and the compositor-to-shell `ClipboardHistory` and
    /// `ClipboardRevealed` messages (clipboard history, #1556). Positional postcard peers must ship
    /// together.
    /// `0.76` appends `shake_to_find` to InputSettings: Tuna's shake to
    /// find the pointer (`org.tuna.shell.pointer shake-to-find`, #1647).
    /// Positional postcard peers must ship together.
    /// `0.77` appends GNOME's switch-monitor popup (#1195): the
    /// shell-to-compositor `SwitchMonitor` command and the
    /// compositor-to-shell `MonitorSwitch` state (can switch, built-in
    /// panel present, switch configuration in effect). Positional
    /// postcard peers must ship together.
    /// `0.78` appends `SetActivitiesBounds`: where the shell drew
    /// Activities, so the compositor's Activities press follows it when an
    /// extension's menu sits ahead of it. Positional postcard peers must
    /// ship together.
    /// `0.79` appends `CommandKind::RotateMonitor`: Mutter's `rotate-monitor`
    /// (`XF86RotateWindows`, #1536), rotating the built-in panel to its next
    /// transform as a temporary display configuration. Positional postcard
    /// peers must ship together.
    /// `0.80` appends `ClipboardHistoryAction::PrepareEdit`,
    /// `ClipboardHistoryAction::Edit`, and `ClipItem::thumbnail`
    /// (`Option<ClipThumbnail>`, <= 96x96 RGBA8) and raises
    /// `MAX_CLIP_REVEAL` to 64 KiB so the Edit sub-view can load and
    /// save full text (#1556). Positional postcard peers must ship
    /// together.
    /// `0.81` appends `CommandKind::SetOverviewBlur`: Blur my Shell's
    /// overview component, the wallpaper blurred behind the overview.
    /// Positional postcard peers must ship together.
    /// `0.82` appends `SetClipboardHistoryClients` and `ClipboardConsent`
    /// commands and the compositor-to-shell `ClipboardConsent` message
    /// (`org.tuna.Shell.ClipboardHistory1` client grants, #1651).
    /// Positional postcard peers must ship together.
    /// `0.83` appends `CommandKind::SetBlurEffects`: the colour, noise and
    /// saturation effects of Blur my Shell's pipeline (#1945).
    /// Positional postcard peers must ship together.
    /// `0.84` appends `CommandKind::WorkspaceEdge`: a workspace key the
    /// shell resolved to the first or last workspace (#1726).
    /// Positional postcard peers must ship together.
    /// `0.85` appends the opt-in `corner_tiling` preference to
    /// `WorkspacePolicy` (`org.tuna.shell.wm corner-tiling`).
    /// Positional postcard peers must ship together.
    /// `0.86` appends `CommandKind::SetBlurPartStyle`: one blur style per
    /// shell part (#1945). Positional postcard peers must ship together.
    /// `0.87` appends `ToggleTiledTopLeft`, `ToggleTiledTopRight`,
    /// `ToggleTiledBottomLeft` and `ToggleTiledBottomRight` to
    /// `WindowAction` (the optional quarter-tiling keys, #1644).
    /// Positional postcard peers must ship together.
    /// `0.88` appends `AuthEvent::ChoiceQuery`: a list a PAM module offers
    /// through GDM (which certificate of a smart card), answered with
    /// `AnswerQuery` carrying the chosen key (#366).
    /// Positional postcard peers must ship together.
    /// `0.89` appends `ToggleMosaicFloat` to `WindowAction` and
    /// `mosaic_floated` and `mosaic_can_toggle` to `WindowMenu` (Mosaic's
    /// float/tile toggle, #2038).
    /// Positional postcard peers must ship together.
    /// `0.90` appends `CommandKind::SetLockBlur`: Blur my Shell's
    /// lockscreen component, the lock background's blur and brightness
    /// (#1946). Positional postcard peers must ship together.
    /// `0.91` appends `CommandKind::SetRefractedBlurEffects` and
    /// `CommandKind::SetRefractedBlurPartStyle`: the 0.83 and 0.86 blur
    /// commands with the lens and tint of Blur my Shell's refraction effect
    /// (#2244). The older two keep their bytes, for 0.90 peers.
    /// `0.92` appends `AuthService::WebLogin` and `AuthEvent::WebLogin`:
    /// logging in online from the lock screen through GDM (SSSD's `eidp`),
    /// answered with an empty `AnswerQuery` (#366).
    /// Positional postcard peers must ship together.
    /// `0.93` appends `CommandKind::PowerOffMonitors`: Tuna's optional
    /// `power-off-monitors` key (#2031), turning the displays off until the
    /// next input. Positional postcard peers must ship together.
    /// `0.94` appends compositor-to-shell `StripView`: where scroll mode's
    /// view is in the active workspace's strip, for the top bar's position
    /// bar (#2010). Positional postcard peers must ship together.
    /// `0.95` appends `CommandKind::SetParentalLock`: the parental session
    /// limit is reached, so the compositor refuses to unlock (#1637).
    /// Positional postcard peers must ship together.
    /// `0.96` appends `CommandKind::SetInputSource` and
    /// `Message::InputSourceChanged`: the keyboard layout by index, both
    /// ways, so the shell and the compositor cannot drift apart (#346).
    /// `SwitchInputSource` keeps its bytes, for the greeter.
    /// Positional postcard peers must ship together.
    /// `0.97` appends `CommandKind::FocusStripColumn`: a wheel step over the
    /// top bar moves between scroll mode's columns (#2010). Positional
    /// postcard peers must ship together.
    /// `0.98` appends `AuthService::Passkey` and `AuthEvent::Passkey`: SSSD's
    /// passkey on the lock screen through GDM, on web login's conversation
    /// (#366). Positional postcard peers must ship together.
    /// `0.99` appends `CommandKind::StripAction` and compositor-to-shell
    /// `StripLayout`: focus, move and resize scroll-mode columns, and read
    /// the column layout (#2014). Positional postcard peers must ship
    /// together.
    /// `0.100` appends `WorkspacePolicy::capture_exclusion`,
    /// `ToggleCaptureExclusion` to `WindowAction` and `capture_excluded` to
    /// `WindowMenu`: Hide from Screen Sharing (#1725). Positional postcard
    /// peers must ship together.
    /// `0.101` appends `ToggleStripFloat` to `WindowAction` and
    /// `strip_floated` to `WindowMenu` (scroll mode's floating layer,
    /// #1668). Positional postcard peers must ship together.
    /// `0.102` appends compositor-to-shell `WindowSandboxes`: the Flatpak or
    /// Snap each sandboxed window comes from, so the shell can tell which
    /// app a window belongs to. Positional postcard peers must ship
    /// together.
    /// `0.103` appends `AuthService::SssdSmartcard` and
    /// `AuthEvent::SssdSmartcard`: SSSD's smart card on the lock screen
    /// through GDM, on web login's conversation (#366). Positional postcard
    /// peers must ship together.
    /// `0.104` appends the compositor-to-shell `ResizePopup` message: the
    /// size gnome-shell's resize popup shows while an X11 window with
    /// resize increments is resized (#1946). Positional postcard peers
    /// must ship together.
    /// `0.105` appends compositor-to-shell `StripMinimap`: the columns and
    /// windows of the active workspace's strip while Super is held in a
    /// strip navigation (#2010). Positional postcard peers must ship
    /// together.
    pub const CURRENT: Self = Self {
        major: 0,
        minor: 105,
    };

    /// Build a version explicitly (handy for `Hello` probes in tests).
    pub const fn new(major: u16, minor: u16) -> Self {
        Self { major, minor }
    }

    /// Compatibility of a peer version against ours: same major line and a
    /// minor no newer than ours. A newer minor means the peer speaks
    /// messages we may not understand; a different major is always an
    /// error (acceptance criterion A6).
    pub fn is_compatible_with(&self, ours: &ProtocolVersion) -> bool {
        self.major == ours.major && self.minor <= ours.minor
    }
}

/// Version spoken by this crate.
pub const CURRENT_VERSION: ProtocolVersion = ProtocolVersion::CURRENT;

/// Window state owned by the compositor and mirrored to the shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    /// Opaque compositor-minted id.
    pub id: WindowId,
    /// Untrusted client-supplied text, capped at [`MAX_TITLE_LEN`] bytes.
    pub title: String,
    /// Client-supplied application id, if known.
    pub app_id: Option<String>,
    /// Workspace currently containing the window.
    pub workspace: WorkspaceId,
    /// Whether the window currently holds keyboard focus.
    pub focused: bool,
    /// Fresh one-use [`ActivationToken`] for this window, minted with the
    /// snapshot or delta that carries it. The shell presents it back in
    /// `ActivateWindow`; presenting it consumes it. Several live tokens
    /// for one window may coexist (each snapshot/delta mints anew); each
    /// allows exactly one activation and expires after 30 s. Never logged
    /// (redacted `Debug` on [`ActivationToken`]).
    pub activation_token: String,
    /// Compositor-owned PNG cache path or sanitized theme icon name.
    pub icon: Option<String>,
    /// Sticky windows and windows outside the primary monitor's workspace set.
    #[serde(default)]
    pub on_all_workspaces: bool,
}

/// Workspace state owned by the compositor and mirrored to the shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    /// Opaque compositor-minted id.
    pub id: WorkspaceId,
    /// Human-readable name, if the compositor assigns one.
    pub name: Option<String>,
    /// Whether this workspace is currently active.
    pub active: bool,
}

/// One compositor-tracked output: name, size, and dock anchor. The
/// inventory crosses to the shell as these records; window migration
/// stays compositor-internal, so no other wire types change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputInfo {
    /// Output name, e.g. `tuna-0`.
    pub name: String,
    /// Output width in physical pixels.
    pub width: i32,
    /// Output height in physical pixels.
    pub height: i32,
    /// Whether the dock anchors here.
    pub primary: bool,
}

/// Actual selected native DRM output authority, owned by `tuna-output` so
/// hardware-facing crates need not depend on this wire protocol (#784).
/// Re-exported here because `Message::NativeOutputInventory` carries it.
pub use tuna_output::NativeOutputInfo;

/// One ordered state mutation between two snapshot revisions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StateOp {
    /// A window appeared (or its full state is restated).
    WindowOpened(WindowInfo),
    /// A window is gone; its id may never be reused this session.
    WindowClosed {
        /// Id of the removed window.
        id: WindowId,
    },
    /// Keyboard focus moved to this window.
    WindowFocused {
        /// Id of the newly focused window.
        id: WindowId,
    },
    /// A window moved to another workspace.
    WindowMoved {
        /// Id of the moved window.
        id: WindowId,
        /// Destination workspace.
        workspace: WorkspaceId,
    },
    /// A workspace was added, removed, renamed, or (de)activated.
    WorkspaceChanged(WorkspaceInfo),
}

/// Shell-to-compositor command payload. Every command carries the shell's
/// request id (`Message::Command.id`); the compositor answers with
/// `Message::CommandResult` bearing the same id. Commands never block
/// compositor input/frame paths (spec R6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandKind {
    /// Focus and raise a window. Requires a compositor-issued activation
    /// token: a raw Wayland serial is not sufficient (spec 001, ADR 0002).
    ActivateWindow {
        /// Window to activate.
        window: WindowId,
        /// Compositor-minted [`ActivationToken`] proving a recent user interaction.
        token: ActivationToken,
    },
    /// Make a workspace active.
    FocusWorkspace {
        /// Workspace to activate.
        workspace: WorkspaceId,
    },
    /// Toggle the shell overview open or closed.
    ToggleOverview,
    /// Ask a window's client to close (polite close request; the
    /// client unmaps itself and the compositor drops it on reconcile).
    /// No activation token: closing is not focus, and unknown ids are
    /// per-request denials like every other command.
    CloseWindow {
        /// Window to close.
        window: WindowId,
    },
    /// Lock the session immediately (manual lock from the shell).
    /// Idempotent and tokenless like `ToggleOverview`: the shell is a
    /// trusted local peer, and locking hides rather than reveals.
    /// Unlocking is never granted on request: see `Unlock`, which
    /// carries a password the compositor verifies through session auth.
    Lock,
    /// Lock after this much idle time; `0` never locks on idle (#63).
    /// The shell derives it from GNOME's `idle-delay`, `lock-enabled`
    /// and `lock-delay` keys and resends it on every change. Tokenless:
    /// it only changes when the session locks itself, never unlocks.
    SetIdleTimeout {
        /// Idle milliseconds before locking, `0` for never.
        ms: u64,
    },
    /// The overview's search is showing results (or not): while it is,
    /// the compositor hides the workspace card and window previews, as
    /// GNOME does. UI state; it resets whenever the overview closes.
    SetOverviewSearch {
        /// Whether search results are showing.
        active: bool,
    },
    /// GNOME's input settings, as the shell reads them from GSettings
    /// (#60): keymap, key repeat, pointer devices, hot corner. Sent at
    /// start and on every change; the compositor applies them live.
    SetInputSettings(Box<InputSettings>),
    /// The overview shows the app grid (or not): while it does, the
    /// compositor draws the workspaces as thumbnails along the top, as
    /// GNOME's app grid state does. UI state; it resets whenever the
    /// overview closes.
    SetOverviewAppGrid {
        /// Whether the app grid is showing.
        active: bool,
    },
    /// The lock screen's password: the compositor verifies it through
    /// session auth (PAM) off its event loop and
    /// unlocks only on success. The result comes back as this command's
    /// `CommandResult` (`Applied` unlocked, `Denied` wrong password).
    Unlock {
        /// The typed password; never logged (`Debug` is redacted).
        password: Secret,
    },
    /// Every key combination grabbed through org.gnome.Shell's
    /// GrabAccelerators, the full set each time it changes. The
    /// compositor keeps matching presses from clients and reports them
    /// with `AcceleratorActivated`.
    SetAccelerators {
        /// The grabs, at most [`MAX_ACCELERATORS`].
        accelerators: Vec<Accelerator>,
    },
    /// One of GNOME's window-menu actions on a window. Unknown windows
    /// are denied, like every per-window command.
    WindowAction {
        /// The window.
        window: WindowId,
        /// What to do.
        action: WindowAction,
    },
    /// Switch to the next (or previous) keyboard input source (GNOME's
    /// `switch-input-source` keys). Tokenless: it only changes the
    /// keymap.
    SwitchInputSource {
        /// The previous source instead of the next.
        backward: bool,
    },
    /// Where the open switcher shows window thumbnails (GNOME's
    /// ThumbnailSwitcher): the compositor draws each window, fitted,
    /// into its frame above everything. Empty when none show. At most
    /// [`MAX_SWITCHER_THUMBNAILS`].
    SetSwitcherThumbnails {
        /// The frames, in order.
        thumbnails: Vec<SwitcherThumbnail>,
    },
    /// The switcher's keys (GNOME's `switch-applications`,
    /// `switch-group` and their backward keys), the full set each time
    /// they change. Once sent they replace the compositor's built-in
    /// Alt/Super+Tab and Above_Tab; an empty list unbinds the switcher.
    /// At most [`MAX_SWITCHER_KEYS`].
    SetSwitcherKeys {
        /// Every bound chord.
        keys: Vec<SwitcherKey>,
    },
    /// Trusted shell response to a compositor-issued consent request.
    ShortcutConsent {
        /// The pending request, never a window id.
        request: u64,
        /// Explicit Allow (or a remembered grant), otherwise Deny.
        allow: bool,
    },
    /// Preference from the authenticated supervised shell. Nested runtimes
    /// ignore it; the hardware compositor owns the actual Orca child.
    SetScreenReader { enabled: bool },
    /// GNOME screenshot keyboard selection cursor feedback. Coordinates are
    /// local to the mapped exclusive screenshot overlay in logical pixels,
    /// never global input.
    MoveScreenshotPointer { x: i32, y: i32 },
    /// Trusted shell dash icon bounds in global logical coordinates. Full replacement.
    SetWindowIconGeometries { geometries: Vec<WindowIconGeometry> },
    /// Atomic scene effects from the authenticated shell; cursor excluded.
    SetWellbeingEffects { grayscale: bool, fade: bool },
    /// The hover-click chooser picked the click the next dwell makes.
    SetDwellClickType { click: DwellClick },
    /// Since 0.38: atomic full accelerator replacement with GNOME grab
    /// flags, at most [`MAX_ACCELERATORS`]; supersedes `SetAccelerators`.
    SetAcceleratorGrabs { grabs: Vec<AcceleratorGrab> },
    /// Since 0.42: the display-change dialog's answer (GNOME's
    /// `complete_display_change`): Keep Changes = true, Revert Settings = false.
    CompleteDisplayChange { keep: bool },
    /// Since 0.43: GNOME's on-screen keyboard typing into the client with
    /// keyboard focus (`KeyboardController`, #349). Denied while the
    /// session is locked: the lock screen's keyboard edits only its own
    /// prompt and never reaches the compositor.
    OskInput { input: OskInput },
    /// Since 0.44: start one lock-screen authentication conversation for the
    /// session's own user (GDM's `BeginVerificationForUser`; the user is
    /// never taken from the shell). Its prompts and messages arrive as
    /// [`Message::AuthEvent`]s carrying this command's id. Exactly one
    /// `CommandResult` ends it: `Applied` once this service verified the
    /// user and the session is unlocked, `Denied` when the conversation
    /// stopped without unlocking (failure, cancellation, timeout, an
    /// unavailable service, or the other service winning).
    BeginVerification { service: AuthService },
    /// Since 0.44: the answer to the outstanding [`AuthEvent::Query`] with
    /// this `sequence` (GDM's `AnswerQuery`). Never replayed; `Debug` is
    /// redacted. `Denied` when no such query is outstanding.
    AnswerQuery {
        service: AuthService,
        sequence: u32,
        answer: Secret,
    },
    /// Since 0.44: stop every conversation this connection started (GDM's
    /// `Cancel`); each pending `BeginVerification` is then `Denied`.
    CancelVerification,
    /// Since 0.45: show the pad OSD (`meta_display_request_pad_osd`), from
    /// `org.gnome.Shell.Wacom.PadOsd.Show` or the OSD's pad chooser. Denied
    /// when no such pad exists, it has no libwacom layout, or an OSD is
    /// already shown.
    RequestPadOsd {
        target: PadOsdTarget,
        edition_mode: bool,
    },
    /// Since 0.45: the shown pad OSD closed; the compositor stops routing
    /// pad events to the shell.
    PadOsdClosed { pad: u32 },
    /// Since 0.47: the panel menu closing now closes without animation
    /// (`PanelMenu.Button.vfunc_hide` calls `menu.close({animate:
    /// false})`, gnome-shell 51 `js/ui/panelMenu.js:149-154`): its button
    /// was hidden under it. Sent before the menu's popup goes; the
    /// compositor draws no BoxPointer close for the panel popup that goes
    /// next (or drops the one it just started).
    CloseMenuUnanimated,
    /// Since 0.50: the answer of the close dialog shown for `window`
    /// (`meta_close_dialog_response`, gnome-shell 51 `closeDialog.js`
    /// `_onClose`/`_onWait`). Denied for an unknown window or while
    /// locked; ignored for a window whose dialog is no longer shown.
    RespondCloseDialog {
        window: WindowId,
        response: CloseDialogResponse,
    },
    /// Since 0.52: the unique name (`:1.N`) of the shell's session-bus
    /// connection. The compositor admits D-Bus calls as the shell only
    /// from the names its supervised, pidfd-pinned control session
    /// declared, and forgets them when that session or process ends. A
    /// session that is not the supervised shell is denied. A later
    /// declaration replaces the earlier one.
    DeclareBusName { unique_name: String },
    /// Since 0.53: the shell launched an app (mutter's `MetaLaunchContext`
    /// startup sequence, `meta-launch-context.c:129-189`). The compositor
    /// shows the busy cursor until a window of `app_id` (the desktop id
    /// without `.desktop`) or of `wm_class` (its `StartupWMClass`) maps, or
    /// the sequence times out (`STARTUP_TIMEOUT_MS`, 15 s). Both strings are
    /// at most [`MAX_TITLE_LEN`] bytes; longer ones are denied.
    BeginStartupSequence {
        app_id: String,
        wm_class: Option<String>,
    },
    /// Since 0.54: the user stopped this remote access grant
    /// (`meta_remote_access_handle_stop`, from GNOME 51
    /// `ScreenSharingIndicator._stopSharing`). The compositor revokes the
    /// grant permanently: its owner can use it no further and must ask
    /// anew. Denied for a grant the compositor does not publish (already
    /// gone, or never active).
    StopRemoteAccess { kind: RemoteAccessKind, id: u64 },
    /// Since 0.55: a notification reached the lock screen's list
    /// (unlockDialog.js `_wakeUpScreenForSource`): undo the idle shield's
    /// fade as screenShield.js `_wakeUpScreen` turns its lightbox off,
    /// without counting as user activity and without unlocking. Denied
    /// while the session is unlocked (`_wakeUpScreen` returns unless the
    /// shield is active).
    WakeUpScreen,
    /// Since 0.71: which windows the compositor blurs behind as a whole,
    /// though their clients ask for no blur region (Blur my Shell's
    /// `applications` component): windows whose app id is in `apps`, or
    /// every window with `all`, but never one in `except`. Matching is
    /// case-insensitive on the whole app id or its last dot-separated
    /// part. A window with its own ext-background-effect region keeps it.
    /// Empty `apps` without `all` blurs no window. At most
    /// [`MAX_BLUR_APPS`] names each.
    SetBlurWindows {
        apps: Vec<String>,
        all: bool,
        except: Vec<String>,
    },
    /// Since 0.72: Blur my Shell's `sigma` (logical pixels; the blur
    /// radius is twice it, clamped to 200) and `brightness` (thousandths,
    /// clamped to 2000) for the shell's own surfaces and the windows of
    /// `SetBlurWindows`; other clients' blur regions keep Mutter's look.
    SetBlurStyle { sigma: u32, brightness_milli: u32 },
    /// Since 0.73: Dash to Dock's `require-pressure-to-show`: a hidden
    /// dock's edge strip (the `tuna-shell-dock-edge` layer surface) is a
    /// pointer barrier that reveals the dock once the pointer pushes this
    /// many logical pixels past it within a second (GNOME's
    /// `PressureBarrier`, 1000 ms); 0 turns the barrier off. A backend
    /// without relative pointer motion (nested) reports the push at once.
    SetDockPressure { threshold: u32 },
    /// Since 0.75: `org.tuna.shell.clipboard`: keep a history of the
    /// clipboard's text in the compositor's memory, at most `max_items`
    /// entries (clamped to [`MAX_CLIP_ITEMS`]), each dropped
    /// `max_age_secs` after it was copied (0: kept until pushed out), a
    /// sensitive one after `sensitive_max_age_secs` (at least 1 s).
    /// Turning it off drops every entry at once.
    SetClipboardHistory {
        enabled: bool,
        max_items: u32,
        max_age_secs: u32,
        sensitive_max_age_secs: u32,
    },
    /// Since 0.75: act on the clipboard history.
    ClipboardHistory { action: ClipboardHistoryAction },
    /// Since 0.77: the switch-monitor popup's choice
    /// (`MonitorManager.switch_config`, gnome-shell 51
    /// `switchMonitor.js _finish`): the compositor builds and applies
    /// mutter's layout for it as a temporary display configuration.
    /// Denied while locked or when the monitors cannot be switched.
    SwitchMonitor { config: MonitorSwitchConfig },
    /// Since 0.78: where the primary panel's Activities button is, in
    /// logical pixels from the panel's leading edge (left, or right in
    /// right-to-left): `start` and `width`. Presses there toggle the
    /// overview and a drag held there opens it (panel.js
    /// `ActivitiesButton`); elsewhere on the bar they belong to the shell.
    /// Until a shell sends it the compositor uses the strip's left end.
    SetActivitiesBounds { start: u32, width: u32 },
    /// Since 0.79: Mutter's `rotate-monitor` (`XF86RotateWindows`, #1536):
    /// step the built-in panel to its next transform as a temporary display
    /// configuration. Denied while locked.
    RotateMonitor,
    /// Since 0.80: Blur my Shell's overview component. With `enabled`, the
    /// overview's backdrop is the wallpaper blurred with a gaussian of
    /// `sigma` logical pixels (clamped to 100) and multiplied by
    /// `brightness_milli` thousandths (clamped to 1000), fading in with
    /// the overview, instead of GNOME's flat `#overviewGroup` grey.
    SetOverviewBlur {
        enabled: bool,
        sigma: u32,
        brightness_milli: u32,
    },
    /// Since 0.82: `org.tuna.shell.launcher` `clipboard-history-allowed-clients` and
    /// `clipboard-history-denied-clients`, sent on connect and on any change (#1651). At
    /// most [`MAX_CLIP_CLIENTS`] entries each.
    SetClipboardHistoryClients {
        allowed: Vec<String>,
        denied: Vec<String>,
    },
    /// Since 0.82: trusted shell decision for a pending
    /// [`Message::ClipboardConsent`] grant prompt (#1651): `Some(allow)`
    /// for Allow or Deny, `None` when the prompt was closed unanswered
    /// (nothing is granted or denied, and the app is asked again on its
    /// next call).
    ClipboardConsent { request: u64, allow: Option<bool> },
    /// Since 0.83: the non-blur effects of Blur my Shell's pipeline, drawn
    /// after the blur of the surfaces `SetBlurStyle` styles (#1945). A
    /// colour with `color_rgba_milli` (thousandths, each at most 1000;
    /// alpha 0 draws none) blended by `blend_mode` (Blur my Shell's
    /// dropdown order, below 32; an unsupported mode draws as Normal),
    /// `noise_milli` of grain (at most 1000) and `saturation_milli`
    /// (1000 leaves colours as they are, at most 4000). Out-of-range values
    /// are rejected, see [`BlurEffects::is_valid`]. It draws no refraction:
    /// 0.91 peers send `SetRefractedBlurEffects`.
    SetBlurEffects { effects: PlainBlurEffects },
    /// Since 0.84: a workspace key ran into the first (`-1`) or last (`1`)
    /// workspace. The shell owns those keys in its own session and only
    /// sends `FocusWorkspace` for a real switch; this lets the compositor
    /// bump the strip when `org.tuna.shell.workspaces edge-feedback` is
    /// on. Denied for `0`; only the sign is read.
    WorkspaceEdge { direction: i32 },
    /// Since 0.86: the blur style of one shell part (Blur my Shell's
    /// per-component pipeline, #1945). The compositor draws surfaces of
    /// that part, and for [`BlurPart::Applications`] the windows blurred
    /// behind as a whole, with it; a part never sent keeps the style of
    /// `SetBlurStyle` and `SetBlurEffects`. `sigma` is at most 100,
    /// `brightness_milli` at most 2000; out-of-range values are rejected,
    /// see [`BlurPartStyle::is_valid`]. It draws no refraction: 0.91 peers
    /// send `SetRefractedBlurPartStyle`.
    SetBlurPartStyle { style: PlainBlurPartStyle },
    /// Since 0.90: Blur my Shell's lockscreen component (#1946). With
    /// `enabled`, the lock background is the wallpaper blurred with a
    /// gaussian of `sigma` logical pixels (clamped to 100) and multiplied
    /// by `brightness_milli` thousandths (clamped to GNOME's 650, so the
    /// lock screen is never brighter than GNOME's); without, GNOME 51's
    /// own look (sigma 20, brightness 0.65). Applied while locked too: it
    /// changes only how the background is drawn.
    SetLockBlur {
        enabled: bool,
        sigma: u32,
        brightness_milli: u32,
    },
    /// Since 0.91: `SetBlurEffects` with a [`BlurRefraction`] (#2244).
    /// Each of the two replaces what the other set.
    SetRefractedBlurEffects { effects: BlurEffects },
    /// Since 0.91: `SetBlurPartStyle` with a [`BlurRefraction`] (#2244).
    /// Each of the two replaces what the other set for that part.
    SetRefractedBlurPartStyle { style: BlurPartStyle },
    /// Since 0.93: Tuna's `power-off-monitors` key
    /// (`org.tuna.shell.keybindings`, unbound by default, #2031): turn the
    /// displays off, as niri's action does, until the next input. Denied
    /// while locked.
    PowerOffMonitors,
    /// Since 0.95: whether the parental session limit is reached (#1637).
    /// While `locked`, the compositor refuses to unlock the session, after
    /// a successful authentication and on logind's `Unlock` alike. It
    /// neither locks nor unlocks by itself, and outlives the shell that
    /// sent it: only an explicit `locked: false` clears it.
    SetParentalLock { locked: bool },
    /// Since 0.96: make the keyboard layout at `index` of the keymap (the
    /// XKB `sources` in settings order) the locked one, whichever is active
    /// now (#346). An index outside the keymap changes nothing. Tokenless,
    /// like `SwitchInputSource`.
    SetInputSource { index: u32 },
    /// Since 0.97: a wheel step over the top bar (#2010). In scroll mode,
    /// with the overview closed, focus the column to the right (positive
    /// `step`) or left (negative) of the focused one; only the sign is
    /// read. Applied without effect elsewhere and past the strip's ends.
    /// Denied for 0 and while locked.
    FocusStripColumn { step: i32 },
    /// Since 0.99: act on the focused column of the scroll-mode strip
    /// (#2014). Denied while locked and with no focused column (always so
    /// outside scroll mode). The effect shows in [`Message::StripLayout`].
    StripAction { action: StripAction },
}

/// Since 0.99: what [`CommandKind::StripAction`] does, as niri's actions of
/// the same names. Focus and moves stop at the strip's ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StripAction {
    /// Focus the column to the left, on its window focused last.
    FocusColumnLeft,
    /// Focus the column to the right, on its window focused last.
    FocusColumnRight,
    /// Swap the focused column with the one to its left.
    MoveColumnLeft,
    /// Swap the focused column with the one to its right.
    MoveColumnRight,
    /// Make the focused column `width` logical pixels wide, clamped to what
    /// Super+Minus and Super+Equal allow and to its windows' size limits.
    SetColumnWidth { width: u32 },
}

/// Since 0.99: the active workspace's scroll-mode strip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StripLayout {
    /// The workspace the strip belongs to.
    pub workspace: WorkspaceId,
    /// Its columns, left to right.
    pub columns: Vec<StripColumn>,
    /// Index into `columns` of the one holding the focus, itself or through
    /// a dialog of one of its windows.
    pub focused_column: Option<u32>,
}

/// One column of a [`StripLayout`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StripColumn {
    /// Its windows, top to bottom.
    pub windows: Vec<WindowId>,
    /// Its width in logical pixels.
    pub width: u32,
}

/// Most windows, and so most columns, a [`StripLayout`] carries.
pub const MAX_STRIP_WINDOWS: usize = 4096;

impl StripLayout {
    /// Whether it is within [`MAX_STRIP_WINDOWS`], has no empty column and
    /// `focused_column` names one of its columns.
    pub fn is_valid(&self) -> bool {
        self.columns.iter().all(|column| !column.windows.is_empty())
            && self.columns.iter().map(|c| c.windows.len()).sum::<usize>() <= MAX_STRIP_WINDOWS
            && self
                .focused_column
                .is_none_or(|index| (index as usize) < self.columns.len())
    }
}

/// Since 0.86: the shell parts that take a blur style of their own, as
/// Blur my Shell's components do. The compositor classes layer surfaces by
/// namespace: the bar is `Panel`, the dash and dock `DashToDock`, the app
/// folder dialog `AppFolder`, every other shell surface and the pop-ups of
/// the bar `Popup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BlurPart {
    Panel,
    DashToDock,
    Popup,
    AppFolder,
    Applications,
}

impl BlurPart {
    /// The part a shell layer surface of `namespace` belongs to.
    pub fn of_namespace(namespace: &str) -> Self {
        match namespace {
            PANEL_NAMESPACE | GTK_PANEL_NAMESPACE => Self::Panel,
            DOCK_NAMESPACE | DASH_NAMESPACE => Self::DashToDock,
            FOLDER_DIALOG_NAMESPACE => Self::AppFolder,
            _ => Self::Popup,
        }
    }
}

/// The body of the 0.86 [`CommandKind::SetBlurPartStyle`]: a
/// [`BlurPartStyle`] without refraction. Its wire shape is frozen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlainBlurPartStyle {
    pub part: BlurPart,
    pub sigma: u32,
    pub brightness_milli: u32,
    pub effects: PlainBlurEffects,
}

impl From<PlainBlurPartStyle> for BlurPartStyle {
    fn from(plain: PlainBlurPartStyle) -> Self {
        Self {
            part: plain.part,
            sigma: plain.sigma,
            brightness_milli: plain.brightness_milli,
            effects: plain.effects.into(),
        }
    }
}

/// The blur style of one shell part, see
/// [`CommandKind::SetRefractedBlurPartStyle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlurPartStyle {
    pub part: BlurPart,
    /// As `SetBlurStyle`'s sigma, at most 100.
    pub sigma: u32,
    /// As `SetBlurStyle`'s brightness, thousandths, at most 2000.
    pub brightness_milli: u32,
    pub effects: BlurEffects,
}

impl BlurPartStyle {
    pub const MAX_SIGMA: u32 = 100;
    pub const MAX_BRIGHTNESS_MILLI: u32 = 2000;

    /// The style without its refraction, for a peer older than 0.91.
    pub fn without_refraction(&self) -> PlainBlurPartStyle {
        PlainBlurPartStyle {
            part: self.part,
            sigma: self.sigma,
            brightness_milli: self.brightness_milli,
            effects: self.effects.without_refraction(),
        }
    }

    /// Whether every field is within its bound.
    pub fn is_valid(&self) -> bool {
        self.sigma <= Self::MAX_SIGMA
            && self.brightness_milli <= Self::MAX_BRIGHTNESS_MILLI
            && self.effects.is_valid()
    }
}

/// The body of the 0.83 [`CommandKind::SetBlurEffects`]: [`BlurEffects`]
/// without refraction. Its wire shape is frozen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlainBlurEffects {
    pub color_rgba_milli: [u32; 4],
    pub blend_mode: u32,
    pub noise_milli: u32,
    pub saturation_milli: u32,
}

impl From<PlainBlurEffects> for BlurEffects {
    fn from(plain: PlainBlurEffects) -> Self {
        Self {
            color_rgba_milli: plain.color_rgba_milli,
            blend_mode: plain.blend_mode,
            noise_milli: plain.noise_milli,
            saturation_milli: plain.saturation_milli,
            refraction: BlurRefraction::NEUTRAL,
        }
    }
}

/// The non-blur effects of a Blur my Shell pipeline, see
/// [`CommandKind::SetRefractedBlurEffects`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlurEffects {
    pub color_rgba_milli: [u32; 4],
    pub blend_mode: u32,
    pub noise_milli: u32,
    pub saturation_milli: u32,
    pub refraction: BlurRefraction,
}

/// Since 0.91: Blur my Shell's refraction effect, as Tuna draws it: a lens
/// along the inner edge of the blurred shape, and a tint over all of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlurRefraction {
    /// How far the lens bends, thousandths, at most 1000; 0 draws none.
    pub strength_milli: u32,
    /// Width of the lens from the edge inward, logical pixels, at most 500.
    pub edge_size: u32,
    /// The tint, RGBA thousandths, each at most 1000. Its alpha already
    /// holds the effect's tint strength; 0 draws none.
    pub tint_rgba_milli: [u32; 4],
}

impl BlurRefraction {
    /// Largest lens width, logical pixels.
    pub const MAX_EDGE_SIZE: u32 = 500;
    /// Draws nothing.
    pub const NEUTRAL: Self = Self {
        strength_milli: 0,
        edge_size: 0,
        tint_rgba_milli: [0; 4],
    };

    /// Whether every field is within its bound.
    pub fn is_valid(&self) -> bool {
        self.strength_milli <= BlurEffects::MAX_UNIT_MILLI
            && self.edge_size <= Self::MAX_EDGE_SIZE
            && self
                .tint_rgba_milli
                .iter()
                .all(|c| *c <= BlurEffects::MAX_UNIT_MILLI)
    }
}

impl Default for BlurRefraction {
    fn default() -> Self {
        Self::NEUTRAL
    }
}

impl BlurEffects {
    /// Largest colour component or noise amount, in thousandths.
    pub const MAX_UNIT_MILLI: u32 = 1000;
    /// Blend modes are numbered below this.
    pub const MAX_BLEND_MODES: u32 = 32;
    /// Largest saturation multiplier, in thousandths.
    pub const MAX_SATURATION_MILLI: u32 = 4000;
    /// Draws nothing: no colour, no grain, saturation as it is, no lens.
    pub const NEUTRAL: Self = Self {
        color_rgba_milli: [0; 4],
        blend_mode: 0,
        noise_milli: 0,
        saturation_milli: 1000,
        refraction: BlurRefraction::NEUTRAL,
    };

    /// The effects without their refraction, for a peer older than 0.91.
    pub fn without_refraction(&self) -> PlainBlurEffects {
        PlainBlurEffects {
            color_rgba_milli: self.color_rgba_milli,
            blend_mode: self.blend_mode,
            noise_milli: self.noise_milli,
            saturation_milli: self.saturation_milli,
        }
    }

    /// Whether every field is within its bound.
    pub fn is_valid(&self) -> bool {
        self.color_rgba_milli
            .iter()
            .all(|c| *c <= Self::MAX_UNIT_MILLI)
            && self.blend_mode < Self::MAX_BLEND_MODES
            && self.noise_milli <= Self::MAX_UNIT_MILLI
            && self.saturation_milli <= Self::MAX_SATURATION_MILLI
            && self.refraction.is_valid()
    }
}

impl Default for BlurEffects {
    fn default() -> Self {
        Self::NEUTRAL
    }
}

/// mutter 51 `MetaMonitorSwitchConfigType`, in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MonitorSwitchConfig {
    /// `ALL_MIRROR`: every monitor shows the same picture.
    AllMirror,
    /// `ALL_LINEAR`: every monitor side by side.
    AllLinear,
    /// `EXTERNAL`: only the external monitors, side by side.
    External,
    /// `BUILTIN`: only the built-in panel.
    Builtin,
}

/// Since 0.75: what [`CommandKind::ClipboardHistory`] does. Its `Debug`
/// shows the edited text's length, never its text.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipboardHistoryAction {
    /// Make the entry the clipboard again.
    Activate { id: u64 },
    /// Drop one entry.
    Remove { id: u64 },
    /// Drop every entry; the clipboard itself is kept.
    Clear,
    /// Empty the clipboard itself.
    ClearCurrent,
    /// Show a sensitive entry's text once: the compositor answers with
    /// [`Message::ClipboardRevealed`].
    Reveal { id: u64 },
    /// Since 0.80: ask for a non-sensitive text entry's full text to
    /// open the Edit sub-view (#1556); the compositor answers with
    /// [`Message::ClipboardRevealed`].
    PrepareEdit { id: u64 },
    /// Since 0.80: replace an entry's text from the Edit sub-view
    /// (#1556); if it is the current clipboard, the compositor re-sets
    /// the selection.
    Edit { id: u64, text: String },
}

impl std::fmt::Debug for ClipboardHistoryAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Activate { id } => f.debug_struct("Activate").field("id", id).finish(),
            Self::Remove { id } => f.debug_struct("Remove").field("id", id).finish(),
            Self::Clear => f.write_str("Clear"),
            Self::ClearCurrent => f.write_str("ClearCurrent"),
            Self::Reveal { id } => f.debug_struct("Reveal").field("id", id).finish(),
            Self::PrepareEdit { id } => f.debug_struct("PrepareEdit").field("id", id).finish(),
            Self::Edit { id, text } => f
                .debug_struct("Edit")
                .field("id", id)
                .field("text_len", &text.len())
                .finish(),
        }
    }
}

/// Since 0.75: what a clipboard item holds, as far as the shell may know.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipKind {
    /// Text; `preview` holds its start.
    Text,
    /// An image; `thumbnail` holds a small RGBA preview when decoded.
    Image,
    /// Content its app marked sensitive (a password manager's hint): no
    /// preview is ever sent; the history keeps it masked for a few
    /// minutes, and only [`ClipboardHistoryAction::Reveal`] shows it.
    Sensitive,
    /// Content of a type the history does not keep.
    Other,
}

/// Since 0.80: an image clipboard entry's decoded thumbnail, up to
/// [`MAX_CLIP_THUMB_SIDE`] x [`MAX_CLIP_THUMB_SIDE`] straight RGBA8.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipThumbnail {
    pub width: u16,
    pub height: u16,
    pub rgba: Vec<u8>,
}

impl ClipThumbnail {
    /// Build a thumbnail when `width`, `height` and `rgba` fit the
    /// protocol bounds and dimensions match `width * height * 4`.
    pub fn new(width: u16, height: u16, rgba: Vec<u8>) -> Option<Self> {
        let thumb = Self {
            width,
            height,
            rgba,
        };
        thumb.is_valid().then_some(thumb)
    }

    /// Whether dimensions are non-zero, within [`MAX_CLIP_THUMB_SIDE`],
    /// and match `rgba.len() == width * height * 4`.
    pub fn is_valid(&self) -> bool {
        self.width >= 1
            && self.height >= 1
            && self.width <= MAX_CLIP_THUMB_SIDE
            && self.height <= MAX_CLIP_THUMB_SIDE
            && usize::from(self.width)
                .checked_mul(usize::from(self.height))
                .and_then(|pixels| pixels.checked_mul(4))
                == Some(self.rgba.len())
    }
}

impl std::fmt::Debug for ClipThumbnail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipThumbnail")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("rgba_len", &self.rgba.len())
            .finish()
    }
}

/// Since 0.75: one clipboard item as the shell shows it. Its `Debug`
/// shows the preview's length, never its text, so no log line carries
/// clipboard content.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipItem {
    /// The history entry's id; 0 for a current clipboard that is not in
    /// the history.
    pub id: u64,
    pub kind: ClipKind,
    /// The start of the text, at most [`MAX_CLIP_PREVIEW`] bytes, cut at
    /// a character boundary; empty unless `kind` is `Text`.
    pub preview: String,
    /// When it was copied, in seconds since the Unix epoch.
    pub copied_at: i64,
    /// Since 0.80: thumbnail for [`ClipKind::Image`] entries, at most
    /// [`MAX_CLIP_THUMB_SIDE`] pixels per side.
    pub thumbnail: Option<ClipThumbnail>,
}

impl std::fmt::Debug for ClipItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipItem")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("preview_len", &self.preview.len())
            .field("copied_at", &self.copied_at)
            .field(
                "thumbnail",
                &self.thumbnail.as_ref().map(|t| (t.width, t.height)),
            )
            .finish()
    }
}

/// The most entries a [`Message::ClipboardHistory`] carries.
pub const MAX_CLIP_ITEMS: usize = 100;
/// The longest [`ClipItem::preview`], in bytes.
pub const MAX_CLIP_PREVIEW: usize = 1024;
/// The longest [`Message::ClipboardRevealed`] text, in bytes.
pub const MAX_CLIP_REVEAL: usize = 64 * 1024;
/// The longest [`ClipboardHistoryAction::Edit`] text, in bytes.
pub const MAX_CLIP_EDIT: usize = MAX_CLIP_REVEAL;
/// The largest side of a [`ClipThumbnail`], in pixels.
pub const MAX_CLIP_THUMB_SIDE: u16 = 96;
/// Total thumbnail bytes a single [`Message::ClipboardHistory`] carries
/// so a full list stays safely below [`MAX_FRAME_BYTES`].
pub const MAX_CLIP_FRAME_THUMB_BYTES: usize = 768 * 1024;
/// The most client app ids in [`CommandKind::SetClipboardHistoryClients`].
pub const MAX_CLIP_CLIENTS: usize = 256;

/// The longest [`CommandKind::SetBlurWindows`] lists.
pub const MAX_BLUR_APPS: usize = 64;

/// Since 0.54: what a remote access grant is: the subclass of mutter 51's
/// `MetaRemoteAccessHandle` its session announces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RemoteAccessKind {
    /// `MetaScreenCastSessionHandle`: a started ScreenCast session, plain
    /// or linked to a RemoteDesktop session.
    ScreenCast,
    /// `MetaRemoteDesktopSessionHandle`: a started RemoteDesktop session
    /// (keyboard and pointer input).
    RemoteDesktop,
    /// `MetaInputCaptureSessionHandle`: an InputCapture session while it
    /// captures the seat's input.
    InputCapture,
}

/// Since 0.54: the authenticated desktop service holding a grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteAccessOwner {
    /// The supervised shell (GNOME Shell's in-process screen recorder).
    Shell,
    /// The installed xdg-desktop-portal-gnome backend, for an app the
    /// user consented to.
    Portal,
    /// The installed gnome-remote-desktop daemon.
    RemoteDesktopDaemon,
}

/// Since 0.54: what a grant reaches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteAccessTarget {
    /// A whole monitor's stream.
    Monitor { connector: String },
    /// One window's stream (the compositor's window id).
    Window { window: WindowId },
    /// Part of the screen, in global logical pixels.
    Area {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    /// The seat's input: a RemoteDesktop session's keyboard and pointer,
    /// or the input an InputCapture session captures.
    Input,
}

/// Since 0.54: one active remote access grant (mutter 51's
/// `MetaRemoteAccessHandle`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteAccessHandle {
    pub kind: RemoteAccessKind,
    /// The session's id, unique within `kind`; `StopRemoteAccess` names
    /// the grant by both.
    pub id: u64,
    pub owner: RemoteAccessOwner,
    /// The owner's unique D-Bus name.
    pub owner_name: String,
    /// The handle's `is-recording`: every stream of the ScreenCast
    /// session was recorded with `is-recording` (screen recordings, which
    /// GNOME shows with its record icon rather than the sharing button).
    pub recording: bool,
    /// At most [`MAX_REMOTE_ACCESS_TARGETS`].
    pub targets: Vec<RemoteAccessTarget>,
}

/// Most handles one [`Message::RemoteAccess`] carries.
pub const MAX_REMOTE_ACCESS_HANDLES: usize = 1024;
/// Most targets one [`RemoteAccessHandle`] carries (mutter's per-session
/// stream bound).
pub const MAX_REMOTE_ACCESS_TARGETS: usize = 64;

/// mutter 51 `MetaCloseDialogResponse`: what the user chose in the dialog
/// shown for a window that stopped answering pings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloseDialogResponse {
    /// `META_CLOSE_DIALOG_RESPONSE_WAIT`: hide the dialog and show it
    /// again after `check-alive-timeout` unless the window answered.
    Wait,
    /// `META_CLOSE_DIALOG_RESPONSE_FORCE_CLOSE`: `meta_window_kill`.
    ForceClose,
}

/// Largest window rectangle side a [`Message::ShowCloseDialog`] carries.
pub const MAX_CLOSE_DIALOG_SIDE: i32 = 16384;

/// One on-screen keyboard action (gnome-shell 51 `KeyboardController`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OskInput {
    /// `commit(str, modifiers)`: a key's string. With input-method focus
    /// and no latched modifiers the compositor commits it to the focused
    /// text input; otherwise it presses and releases each character's
    /// keysym from the active layout, holding the latched modifier
    /// keysyms around them (X11 clients, terminals, shortcuts). At most
    /// [`MAX_OSK_TEXT`] bytes and [`MAX_OSK_MODIFIERS`] modifiers.
    Commit { text: String, modifiers: Vec<u32> },
    /// `keyvalPress` / `keyvalRelease`: one keysym (Return, BackSpace)
    /// pressed or released through the active layout.
    Keyval { keysym: u32, pressed: bool },
    /// Since 0.68: `toggleDelete(enabled)`, the delete key going down
    /// (`true`) or up. The compositor deletes from the focused field's
    /// surrounding text as GNOME does: one character, and while held one
    /// more after each text update and a 50 ms pause, then whole words
    /// after 50 deletions. Without input-method focus, during preedit,
    /// in a terminal or without surrounding text it holds BackSpace.
    Delete { enabled: bool },
}

/// Bytes one [`OskInput::Commit`] may carry (an emoji ZWJ sequence fits).
pub const MAX_OSK_TEXT: usize = 256;

/// Modifier keysyms one [`OskInput::Commit`] may hold.
pub const MAX_OSK_MODIFIERS: usize = 8;

/// The text field holding input-method focus (mutter's
/// `ClutterInputFocus`), with its text-input-v3 content type: raw
/// `zwp_text_input_v3` purpose and hint values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextFieldFocus {
    pub purpose: u32,
    pub hints: u32,
}

/// Since 0.44: a lock-screen authentication service, GDM's conversation
/// services (`gdm-password`, `gdm-fingerprint`) as GNOME Shell 51's
/// `authServicesLegacy.js` runs them side by side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AuthService {
    /// The PAM conversation of the lock service: password, then whatever
    /// else the installed stack asks (a code, a PIN).
    Password,
    /// fprintd verification of an enrolled print.
    Fingerprint,
    /// Since 0.66: smart-card login (`pam_sss`, GDM's `gdm-smartcard`): the
    /// card's PIN, asked by the PAM conversation. Shares the password
    /// conversation's relay and its Slot, so it excludes the password
    /// service while it runs.
    Smartcard,
    /// Since 0.92: web login through an identity provider (SSSD's `eidp` on
    /// GDM's `gdm-switchable-auth`), only in a session GDM started. It runs
    /// beside the password, as the fingerprint does.
    WebLogin,
    /// Since 0.98: SSSD's passkey, offered by the conversation that
    /// [`Self::WebLogin`] begins (GDM has one for all of SSSD's mechanisms).
    /// It names the offer, its answer and the choice in Login Options; a
    /// [`CommandKind::BeginVerification`] of it is refused.
    Passkey,
    /// Since 0.103: SSSD's smart card, offered by the conversation that
    /// [`Self::WebLogin`] begins, as [`Self::Passkey`] is; not GDM's own
    /// `gdm-smartcard`, which is [`Self::Smartcard`]. A
    /// [`CommandKind::BeginVerification`] of it is refused.
    SssdSmartcard,
}

/// Longest PAM prompt, message or answer text on the wire.
pub const MAX_AUTH_TEXT_LEN: usize = 4096;

/// Most choices one [`AuthEvent::ChoiceQuery`] may offer.
pub const MAX_AUTH_CHOICES: usize = 64;

/// Longest key or label of one [`AuthEvent::ChoiceQuery`] choice, bytes.
pub const MAX_AUTH_CHOICE_LEN: usize = 1024;

/// Whether a choice list may be asked: at least one choice, everything
/// within its bound, and no key twice (a selection names one choice).
pub fn auth_choices_valid(prompt: &str, choices: &[(String, String)]) -> bool {
    prompt.len() <= MAX_AUTH_TEXT_LEN
        && (1..=MAX_AUTH_CHOICES).contains(&choices.len())
        && choices.iter().enumerate().all(|(index, (key, label))| {
            key.len() <= MAX_AUTH_CHOICE_LEN
                && label.len() <= MAX_AUTH_CHOICE_LEN
                && !choices[..index].iter().any(|(other, _)| other == key)
        })
}

/// Longest button label or login code of [`AuthEvent::WebLogin`], bytes.
pub const MAX_WEB_LOGIN_LABEL_LEN: usize = 256;

/// Longest URL of [`AuthEvent::WebLogin`], bytes: it still fits a QR code.
pub const MAX_WEB_LOGIN_URL_LEN: usize = 2048;

/// Whether a web login may be shown: every text within its bound, and an
/// http or https URL without spaces or control characters.
pub fn web_login_valid(button: Option<&str>, message: &str, url: &str, code: Option<&str>) -> bool {
    let web = ["https://", "http://"].iter().any(|scheme| {
        url.len() > scheme.len()
            && url
                .get(..scheme.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    });
    web && url.len() <= MAX_WEB_LOGIN_URL_LEN
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
        && message.len() <= MAX_AUTH_TEXT_LEN
        && [button, code]
            .into_iter()
            .flatten()
            .all(|text| text.len() <= MAX_WEB_LOGIN_LABEL_LEN)
}

/// Whether a passkey may be shown: every text within its bound, and the one
/// the prompt starts with (the PIN's question, or without the key the
/// instruction to insert it) not empty.
pub fn passkey_valid(
    key_connected: bool,
    init_instruction: &str,
    pin_prompt: &str,
    touch_instruction: &str,
) -> bool {
    let first = if key_connected {
        pin_prompt
    } else {
        init_instruction
    };
    !first.is_empty()
        && [init_instruction, pin_prompt, touch_instruction]
            .iter()
            .all(|text| text.len() <= MAX_AUTH_TEXT_LEN)
}

/// One certificate of [`AuthEvent::SssdSmartcard`], as the prompt shows it.
/// What SSSD needs to find it again stays with the compositor.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartcardCertificate {
    /// Names this certificate in [`CommandKind::AnswerQuery`].
    pub sequence: u32,
    pub title: String,
    pub subtitle: Option<String>,
    /// The PIN's question, or with `uses_keypad` the instruction to type it
    /// on the reader.
    pub pin_prompt: String,
    /// The reader takes the PIN: the answer is empty.
    pub uses_keypad: bool,
}

/// Never whose certificate it is.
impl std::fmt::Debug for SmartcardCertificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmartcardCertificate")
            .field("sequence", &self.sequence)
            .field("uses_keypad", &self.uses_keypad)
            .finish_non_exhaustive()
    }
}

/// Whether SSSD's smart card may be shown: at most [`MAX_AUTH_CHOICES`]
/// certificates (none asks for the card), every text within its bound, a PIN
/// prompt for each, and no sequence twice (an answer names one certificate).
pub fn sssd_smartcard_valid(certificates: &[SmartcardCertificate]) -> bool {
    certificates.len() <= MAX_AUTH_CHOICES
        && certificates.iter().enumerate().all(|(index, cert)| {
            !cert.pin_prompt.is_empty()
                && cert.pin_prompt.len() <= MAX_AUTH_TEXT_LEN
                && cert.title.len() <= MAX_AUTH_CHOICE_LEN
                && cert
                    .subtitle
                    .as_ref()
                    .is_none_or(|text| text.len() <= MAX_AUTH_CHOICE_LEN)
                && !certificates[..index]
                    .iter()
                    .any(|other| other.sequence == cert.sequence)
        })
}

/// Since 0.44: one step of an authentication conversation (GDM's
/// UserVerifier signals). `Debug` leaves out the texts of [`Self::WebLogin`],
/// [`Self::Passkey`] and [`Self::SssdSmartcard`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthEvent {
    /// An informational message (`PAM_TEXT_INFO`, GDM `Info`).
    Info { text: String },
    /// An error message (`PAM_ERROR_MSG`, or the verifier's own failure
    /// text; GDM `Problem`).
    Problem { text: String },
    /// A question to answer with [`CommandKind::AnswerQuery`]: hidden input
    /// when `secret` (`PAM_PROMPT_ECHO_OFF`, GDM `SecretInfoQuery`), else
    /// visible (`PAM_PROMPT_ECHO_ON`, GDM `InfoQuery`).
    Query {
        sequence: u32,
        question: String,
        secret: bool,
    },
    /// The fingerprint reader is waiting for a finger: `swipe` when it is a
    /// swipe sensor (fprintd's `scan-type`).
    FingerprintScan { swipe: bool },
    /// This service cannot run for this user (GDM `ServiceUnavailable`):
    /// no reader, no enrolled print, or no conversation backend.
    Unavailable,
    /// Since 0.88: a list to choose from (GDM's `ChoiceList.ChoiceQuery`),
    /// as (key, label) pairs in the module's order, answered with
    /// [`CommandKind::AnswerQuery`] carrying the chosen key. Always
    /// [`auth_choices_valid`].
    ChoiceQuery {
        sequence: u32,
        prompt: String,
        choices: Vec<(String, String)>,
    },
    /// Since 0.92: a web login is offered: `button`'s label when a button
    /// comes before the dialog, then the message, the URL to open on
    /// another device and the code to enter there. "Done" answers it with
    /// [`CommandKind::AnswerQuery`] and an empty answer; it carries no
    /// credential and unlocks nothing by itself. Always
    /// [`web_login_valid`].
    WebLogin {
        sequence: u32,
        button: Option<String>,
        message: String,
        url: String,
        code: Option<String>,
    },
    /// Since 0.98: a passkey is offered, on web login's request. Without the
    /// key (`key_connected` false) there is only `init_instruction` to show
    /// and nothing to answer. With it `pin_prompt` asks for the PIN, which
    /// goes back once with [`CommandKind::AnswerQuery`] of
    /// [`AuthService::Passkey`]; then `touch_instruction` stands until the
    /// result. `pin_attempts` is how many tries are left, 0 when unknown.
    /// Always [`passkey_valid`].
    Passkey {
        sequence: u32,
        key_connected: bool,
        init_instruction: String,
        pin_prompt: String,
        pin_attempts: u32,
        touch_instruction: String,
    },
    /// Since 0.103: SSSD's smart card is offered, on web login's request.
    /// Without a certificate there is no card to use and nothing to answer.
    /// Else one certificate is answered, once, with
    /// [`CommandKind::AnswerQuery`] of [`AuthService::SssdSmartcard`] naming
    /// its sequence: the PIN, or nothing when it `uses_keypad`. Always
    /// [`sssd_smartcard_valid`].
    SssdSmartcard {
        certificates: Vec<SmartcardCertificate>,
    },
}

/// The derived form, but a web login's texts are the login: they never
/// reach a log.
impl std::fmt::Debug for AuthEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Info { text } => f.debug_struct("Info").field("text", text).finish(),
            Self::Problem { text } => f.debug_struct("Problem").field("text", text).finish(),
            Self::Query {
                sequence,
                question,
                secret,
            } => f
                .debug_struct("Query")
                .field("sequence", sequence)
                .field("question", question)
                .field("secret", secret)
                .finish(),
            Self::FingerprintScan { swipe } => f
                .debug_struct("FingerprintScan")
                .field("swipe", swipe)
                .finish(),
            Self::Unavailable => f.write_str("Unavailable"),
            Self::ChoiceQuery {
                sequence,
                prompt,
                choices,
            } => f
                .debug_struct("ChoiceQuery")
                .field("sequence", sequence)
                .field("prompt", prompt)
                .field("choices", choices)
                .finish(),
            Self::WebLogin { sequence, .. } => f
                .debug_struct("WebLogin")
                .field("sequence", sequence)
                .finish_non_exhaustive(),
            Self::Passkey {
                sequence,
                key_connected,
                ..
            } => f
                .debug_struct("Passkey")
                .field("sequence", sequence)
                .field("key_connected", key_connected)
                .finish_non_exhaustive(),
            Self::SssdSmartcard { certificates } => f
                .debug_struct("SssdSmartcard")
                .field("certificates", certificates)
                .finish(),
        }
    }
}

/// Most buttons, rings, strips or grouped pads one pad OSD message carries.
pub const MAX_PAD_FEATURES: usize = 64;

/// Which pad a [`CommandKind::RequestPadOsd`] names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PadOsdTarget {
    /// The pad's evdev node (`/dev/input/eventN`), as GNOME Settings passes it.
    DeviceNode(String),
    /// A compositor pad id from [`PadOsd::group_pads`].
    Pad(u32),
}

/// One pad in a pad OSD's device group (gnome-shell's PadChooser).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PadOsdPad {
    pub pad: u32,
    pub name: String,
}

/// One pad button as the OSD shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PadOsdButton {
    /// `meta_display_get_pad_button_label`; `None` shows GNOME's "None".
    pub label: Option<String>,
    /// The mode group this button switches, if it is a mode-switch button
    /// (not editable; its release refreshes the labels).
    pub mode_switch_group: Option<u32>,
}

/// Every label of one pad (`meta_display_get_pad_feature_label` for
/// rings and strips, in the current mode).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PadOsdLabels {
    /// Indexed by button number.
    pub buttons: Vec<PadOsdButton>,
    /// Indexed by ring: `[cw, ccw]`.
    pub rings: Vec<[Option<String>; 2]>,
    /// Indexed by strip: `[up, down]`.
    pub strips: Vec<[Option<String>; 2]>,
    /// Current mode of each ring (index = ring), for edition settings paths.
    pub ring_modes: Vec<u32>,
    /// Current mode of each strip (index = strip).
    pub strip_modes: Vec<u32>,
}

/// gnome-shell's `show-pad-osd` arguments (`windowManager.js` `_showPadOsd`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PadOsd {
    /// Compositor pad id, echoed in [`CommandKind::PadOsdClosed`].
    pub pad: u32,
    /// `clutter_input_device_get_device_name`: the OSD title.
    pub name: String,
    /// The libwacom layout SVG (`libwacom_get_layout_filename`).
    pub layout_path: String,
    /// The pad's `org.gnome.desktop.peripherals.tablet` path; edition
    /// writes `org.gnome.desktop.peripherals.tablet.pad-button` below it
    /// (`buttonA/`, `ringA-ccw-mode-0/`, `stripA-up-mode-0/`).
    pub settings_path: String,
    pub left_handed: bool,
    pub edition_mode: bool,
    /// The connector of the tablet's monitor, else the current one.
    pub connector: Option<String>,
    /// Pads in this pad's device group, itself included.
    pub group_pads: Vec<PadOsdPad>,
    pub labels: PadOsdLabels,
}

/// A pad event the shown pad OSD captures (`vfunc_captured_event`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PadOsdEvent {
    Button { button: u32, pressed: bool },
    Ring { ring: u32, mode: u32 },
    Strip { strip: u32, mode: u32 },
}

/// A running window's dash icon target; empty replacement selects monitor fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowIconGeometry {
    pub window: u64,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}
pub const MAX_WINDOW_ICON_GEOMETRIES: usize = 256;

/// Screen Reader process lifecycle, not proof of spoken usability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenReaderState {
    Disabled,
    Starting,
    Active,
    Unavailable,
    Conflict,
}

/// Switcher thumbnails held at once.
pub const MAX_SWITCHER_THUMBNAILS: usize = 64;

/// Switcher keys held at once.
pub const MAX_SWITCHER_KEYS: usize = 64;

/// Keysyms carried by [`SwitcherAction::Key`] and consumed by both shell
/// switcher frontends. These are XKB keysyms, not evdev keycodes.
///
/// Preserve the numeric values and the legacy shell-host public re-export.
pub mod switcher_keys {
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const F4: u32 = 0xffc1;
    pub const Q: u32 = 0x71;
    pub const Q_UPPER: u32 = 0x51;
    pub const W: u32 = 0x77;
    pub const W_UPPER: u32 = 0x57;
}

/// Mutter's `Above_Tab` in [`SwitcherKey::keysym`]: the key above Tab,
/// whatever it types in the active layout.
pub const KEYSYM_ABOVE_TAB: u32 = 0x2000_0000;

/// One switcher chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitcherKey {
    /// The key's base-level xkb keysym (lower case for letters), or
    /// [`KEYSYM_ABOVE_TAB`].
    pub keysym: u32,
    /// Exact modifiers: a combination of the `MOD_*` bits. Released,
    /// all but Shift commit the switcher.
    pub mods: u32,
    pub kind: SwitcherKeyKind,
}

/// What a switcher chord does (GNOME's keybinding names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwitcherKeyKind {
    /// `switch-applications`: the next app.
    Applications,
    /// `switch-applications-backward`.
    ApplicationsBackward,
    /// `switch-group`: the selected app's next window.
    Group,
    /// `switch-group-backward`.
    GroupBackward,
    /// WindowSwitcherPopup: one item for each window.
    Windows,
    WindowsBackward,
    /// Immediate cycling, without showing a popup.
    CycleWindows,
    CycleWindowsBackward,
    CycleGroup,
    CycleGroupBackward,
}

/// One switcher thumbnail frame, in global logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitcherThumbnail {
    /// The window drawn in it.
    pub window: WindowId,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// Since 0.47: how opaque the window image is drawn, as Clutter's
    /// 0–255 actor opacity: the thumbnail's frame and its window clone
    /// fade together (altTab.js THUMBNAIL_FADE_TIME, switcherPopup.js
    /// POPUP_FADE_OUT_TIME). Older JSON peers mean fully opaque.
    #[serde(default = "opaque")]
    pub opacity: u8,
}

fn opaque() -> u8 {
    u8::MAX
}

/// GNOME's window-menu actions (windowMenu.js) the compositor carries out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowAction {
    /// Hide (minimize).
    Minimize,
    /// Maximize, or Restore when maximized.
    ToggleMaximize,
    /// Move with the pointer until a click.
    Move,
    /// Resize from the bottom-right corner with the pointer until a click.
    Resize,
    /// Move to the workspace on the left.
    MoveToWorkspaceLeft,
    /// Move to the workspace on the right.
    MoveToWorkspaceRight,
    /// Always on Top, on or off.
    ToggleAbove,
    /// Always on Visible Workspace (on every workspace), on or off.
    ToggleSticky,
    /// Open the window menu at the window's corner (Alt+Space).
    ShowMenu,
    /// Leave maximized (Alt+F5).
    Unmaximize,
    /// Move to this workspace (GNOME's move-to-workspace keys).
    MoveToWorkspace {
        /// The workspace.
        workspace: u32,
    },
    /// Maximize (GNOME's `maximize` key, Super+Up).
    Maximize,
    /// Tile the left half, or untile (Mutter's `toggle-tiled-left`).
    ToggleTiledLeft,
    /// Tile the right half, or untile (`toggle-tiled-right`).
    ToggleTiledRight,
    /// Fullscreen, or leave fullscreen (`toggle-fullscreen`).
    ToggleFullscreen,
    /// Raise above the other windows (`raise`).
    Raise,
    /// Lower below the other windows (`lower`).
    Lower,
    /// Lower when nothing overlapping is above it, else raise
    /// (`raise-or-lower`).
    RaiseOrLower,
    /// Fill the work area's height, or go back (`maximize-vertically`).
    MaximizeVertically,
    /// Fill the work area's width, or go back (`maximize-horizontally`).
    MaximizeHorizontally,
    /// Move to the neighbouring monitor that way (`move-to-monitor-*`).
    MoveToMonitor {
        /// Which way.
        direction: Direction,
    },
    /// Move to a corner, side or the centre of the work area
    /// (`move-to-corner-*`, `move-to-side-*`, `move-to-center`).
    MoveTo {
        /// Where.
        place: WindowPlace,
    },
    /// Show the desktop, or bring back what that hid (`show-desktop`).
    /// Not per window: the window id is ignored, and it applies with no
    /// window at all.
    ToggleShowDesktop,
    /// Tile the top left quarter, or untile (Tuna's
    /// `toggle-tiled-top-left`).
    ToggleTiledTopLeft,
    /// Tile the top right quarter, or untile (Tuna's
    /// `toggle-tiled-top-right`).
    ToggleTiledTopRight,
    /// Tile the bottom left quarter, or untile (Tuna's
    /// `toggle-tiled-bottom-left`).
    ToggleTiledBottomLeft,
    /// Tile the bottom right quarter, or untile (Tuna's
    /// `toggle-tiled-bottom-right`).
    ToggleTiledBottomRight,
    /// Take the window out of the Mosaic tiling, to float above it, or put
    /// it back (Tuna's `toggle-mosaic-float`). Does nothing while Mosaic is
    /// not arranging windows.
    ToggleMosaicFloat,
    /// Leave the window and its dialogs out of screen casts and screenshots,
    /// or put them back; on a dialog, the window it belongs to. Does nothing while
    /// `org.tuna.shell.privacy capture-exclusion` is off. Since 0.100.
    ToggleCaptureExclusion,
    /// Move the window from scroll mode's strip to the floating layer above
    /// it, or back. Does nothing outside scroll mode and for a dialog.
    /// Since 0.101.
    ToggleStripFloat,
}

/// A direction on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Where `move-to-corner-*`, `move-to-side-*` and `move-to-center` put a
/// window in its work area (mutter's `handle_move_to_corner_*`,
/// `handle_move_to_side_*` and `handle_move_to_center`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowPlace {
    NorthWest,
    NorthEast,
    SouthWest,
    SouthEast,
    North,
    South,
    East,
    West,
    Center,
}

/// Grabbed accelerators held at once.
pub const MAX_ACCELERATORS: usize = 512;

/// Modifier bits in [`Accelerator::mods`] (X11's masks).
pub const MOD_SHIFT: u32 = 1;
pub const MOD_CTRL: u32 = 4;
pub const MOD_ALT: u32 = 8;
pub const MOD_LOGO: u32 = 64;

/// GNOME Shell's action modes (Shell.ActionMode) in [`Accelerator::modes`]:
/// where a grab applies.
pub const MODE_NORMAL: u32 = 1;
pub const MODE_OVERVIEW: u32 = 2;
pub const MODE_LOCK_SCREEN: u32 = 4;
pub const MODE_UNLOCK_SCREEN: u32 = 8;
/// GNOME Shell 51 ActionMode.POPUP, used by its screenshot grab.
pub const MODE_POPUP: u32 = 1 << 7;

/// One grabbed key combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accelerator {
    /// The shell's action id, echoed in `AcceleratorActivated`.
    pub action: u32,
    /// The xkb keysym (lower case for letters).
    pub keysym: u32,
    /// Exact modifiers: a combination of the `MOD_*` bits.
    pub mods: u32,
    /// Action modes it applies in: a combination of the `MODE_*` bits.
    pub modes: u32,
}

/// GNOME MetaKeyBindingFlags supported for external accelerator grabs:
/// duplicate key-downs of a held grab do not activate again.
pub const GRAB_IGNORE_AUTOREPEAT: u32 = 1 << 4;
/// GNOME MetaKeyBindingFlags: the release of the grabbed press is
/// reported as `AcceleratorDeactivated`.
pub const GRAB_TRIGGER_RELEASE: u32 = 1 << 7;
/// Every flag [`AcceleratorGrab::flags`] may carry.
pub const SUPPORTED_GRAB_FLAGS: u32 = GRAB_IGNORE_AUTOREPEAT | GRAB_TRIGGER_RELEASE;

/// One grab with its GNOME flags. A separate type, so the legacy
/// [`Accelerator`] wire body stays unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceleratorGrab {
    pub accelerator: Accelerator,
    /// A combination of [`SUPPORTED_GRAB_FLAGS`].
    pub flags: u32,
}

/// A secret on the wire (the lock screen's password). `Debug` never
/// shows it, so a logged message cannot leak it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// Outcome of one shell command, matched by request id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandStatus {
    /// The compositor applied the command.
    Applied,
    /// The compositor refused the command; `reason` is diagnostics only.
    Denied {
        /// Human-readable denial reason (never sensitive content).
        reason: String,
    },
}

/// Machine-readable control-plane error category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorKind {
    /// A frame failed length, encoding, or validation checks.
    MalformedFrame,
    /// Peer speaks an incompatible major version.
    IncompatibleVersion,
    /// A frame exceeded [`MAX_FRAME_BYTES`].
    OversizeFrame,
    /// The activation token was unknown, expired, or already used.
    StaleToken,
    /// `Changes.from_revision` does not match the shell's revision; the
    /// shell must discard state and await a fresh `Snapshot`.
    RevisionGap,
    /// The command id/kind was not understood.
    UnknownCommand,
}

/// Top-level protocol message. This enum is the postcard body of one frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// Version handshake; the first message in both directions.
    Hello {
        /// Peer's protocol version.
        version: ProtocolVersion,
    },
    /// Complete authoritative state. Always sent on (re)connect and after
    /// any revision gap; the shell renders from this, never from
    /// pre-crash assumptions.
    Snapshot {
        /// Monotonic revision of this state.
        revision: u64,
        /// All mapped windows.
        windows: Vec<WindowInfo>,
        /// All workspaces.
        workspaces: Vec<WorkspaceInfo>,
        /// Whether the session is locked. While set, `windows` carries
        /// no content (empty): the lock screen shows no titles, and a
        /// restartable shell must not retain any. The flag is the only
        /// lock state on the wire — never credentials.
        locked: bool,
    },
    /// Ordered incremental updates from `from_revision` to `to_revision`.
    /// A gap against the shell's revision forces a resnapshot.
    Changes {
        /// Revision the shell must currently hold.
        from_revision: u64,
        /// Revision the shell holds after applying `ops` in order.
        to_revision: u64,
        /// Mutations to apply in order.
        ops: Vec<StateOp>,
    },
    /// Shell request; answered by `CommandResult` with the same `id`.
    Command {
        /// Shell-chosen request id, echoed in the result.
        id: u64,
        /// Command payload.
        kind: CommandKind,
    },
    /// Compositor answer to one `Command`, matched by `id`.
    CommandResult {
        /// Echo of `Command.id`.
        id: u64,
        /// Outcome.
        status: CommandStatus,
    },
    /// Typed observable error (ADR 0002); the offending frame is dropped.
    Error {
        /// Category.
        kind: ErrorKind,
        /// Diagnostics; never sensitive application content.
        message: String,
    },
    /// Compositor-to-shell overview intent (002 R1). The compositor
    /// detects Super, Activities-strip, and hot-corner triggers — the
    /// shell never sees global input — and broadcasts the resulting
    /// open state; the shell renders from its model and answers with
    /// intent commands. Carries no revision: it is UI state, not model
    /// truth, and never replaces snapshot resync.
    Overview {
        /// Whether the overview should be open.
        open: bool,
    },
    /// Compositor-to-shell Alt-Tab switcher drive (002 workspaces).
    /// The compositor owns global key state (Alt held, Tab taps,
    /// Alt release, Escape) and the shell owns MRU order and
    /// rendering: each Tab tap broadcasts one `Step`, Alt release
    /// broadcasts `Commit`, Escape broadcasts `Cancel`. The shell
    /// answers a commit with `ActivateWindow` for its selected id.
    /// Carries no revision: UI state, like `Overview`.
    Switcher {
        /// What the switcher should do.
        action: SwitcherAction,
    },
    /// Compositor-to-shell output inventory (multi-monitor). The
    /// compositor broadcasts the full list whenever it changes and
    /// right after each handshake snapshot; the shell reconciles its
    /// per-output surfaces against it. Carries no revision: structural
    /// state, like `Overview` — and it sits last so earlier variant
    /// positions are untouched.
    Outputs {
        /// Every tracked output, primary first.
        outputs: Vec<OutputInfo>,
    },
    /// Compositor-to-shell session environment: variables apps launched
    /// from the shell must inherit, such as `DISPLAY` once XWayland's
    /// window manager is up (#59). The full set each time; sent after
    /// every handshake and whenever it changes. Sits last so earlier
    /// variant positions are untouched.
    Environment {
        /// `(name, value)` pairs, sorted by name.
        vars: Vec<(String, String)>,
    },
    /// Compositor-to-shell overview previews: where each window preview
    /// on the active workspace sits and which one the pointer is over,
    /// so the shell draws GNOME's preview chrome (app icon always;
    /// caption and close button on hover). Empty when the overview is
    /// closed. Sent whenever it changes. Sits last.
    OverviewPreviews {
        /// Previews in drawing order, bottom first.
        previews: Vec<PreviewInfo>,
        /// The preview under the pointer, if any.
        hovered: Option<u64>,
    },
    /// Compositor-to-shell: a grabbed accelerator was pressed (the
    /// press and its release never reached a client). Sits last.
    AcceleratorActivated {
        /// The grab's action id.
        action: u32,
        /// The key event's time, in milliseconds.
        time: u32,
        /// The action mode it fired in (one `MODE_*` bit).
        mode: u32,
    },
    /// Compositor-to-shell: a client asked for its window menu (a header
    /// bar right click); the shell draws GNOME's menu at `x`, `y`
    /// (logical pixels of the output). Sits last.
    WindowMenu {
        /// The window.
        window: WindowId,
        /// Where, in logical output pixels.
        x: i32,
        y: i32,
        /// Whether it is maximized (Restore rather than Maximize).
        maximized: bool,
        /// Whether it is kept above other windows (Always on Top).
        above: bool,
        /// Whether it shows on every workspace (Always on Visible
        /// Workspace).
        sticky: bool,
        /// Whether there is a workspace to its left, and to its right.
        workspace_left: bool,
        workspace_right: bool,
        /// Whether the user floated it above the Mosaic tiling; `None`
        /// when it has no part in one (Mosaic off, a dialog). Since 0.89.
        mosaic_floated: Option<bool>,
        /// Whether `ToggleMosaicFloat` would act on it now: not while it is
        /// maximized, fullscreen or tiled to an edge. Since 0.89.
        mosaic_can_toggle: bool,
        /// Whether it is left out of screen casts and screenshots; `None`
        /// while `org.tuna.shell.privacy capture-exclusion` is off.
        /// Since 0.100.
        capture_excluded: Option<bool>,
        /// Whether the user floated it above scroll mode's strip; `None`
        /// when it has no choice (another mode, a dialog). Since 0.101.
        strip_floated: Option<bool>,
    },
    /// Compositor-to-shell: a workspace key switched workspaces outside
    /// the overview; the shell shows GNOME's switcher popup. Sits last.
    WorkspacePopup {
        /// The active workspace's position.
        index: u32,
        /// How many workspaces there are (GNOME's dynamic count).
        count: u32,
    },
    /// Show consent for this inhibitor; `None` dismisses a stale dialog.
    ShortcutConsent {
        /// Request id and stable application id (empty for unknown apps).
        request: Option<(u64, String)>,
    },
    /// The connector under the pointer, used by per-monitor brightness keys.
    PointerOutput { name: Option<String> },
    /// Actual compositor-owned Screen Reader child status.
    ScreenReader { state: ScreenReaderState },
    /// A keyboard shortcut (Shift five times, Shift held eight seconds,
    /// two modifiers at once) switched an aid; the shell saves the
    /// setting and confirms it as GNOME does.
    KeyboardAidToggled { aid: KeyboardAid, enabled: bool },
    /// The click the next dwell makes, whenever it changes (a one-shot
    /// type returns to a single click once used).
    DwellClickType { click: DwellClick },
    /// A pointer accessibility timeout started (`duration_ms` set) at
    /// the pointer, or stopped (`clicked` when it ran out and acted).
    /// The shell draws GNOME's pie timer around the pointer.
    PointerTimeout {
        kind: PointerTimeoutKind,
        duration_ms: Option<u32>,
        clicked: bool,
        x: i32,
        y: i32,
    },
    /// Full actual native authority; empty explicitly revokes prior authority.
    /// Append-only, sent only to peers advertising minor >=37.
    NativeOutputInventory { outputs: Vec<NativeOutputInfo> },
    /// Since 0.38: release of an originally admitted press of a grab
    /// carrying [`GRAB_TRIGGER_RELEASE`] (GNOME's AcceleratorDeactivated).
    AcceleratorDeactivated { action: u32, time: u32, mode: u32 },
    /// Since 0.42: show GNOME's "Keep these display settings?" dialog with
    /// this countdown; a newer one replaces an open dialog and restarts it.
    /// Sent only to peers advertising minor >=41.
    ConfirmDisplayChange { timeout_secs: u32 },
    /// Since 0.43: what GNOME's on-screen keyboard follows (#349).
    /// `focus` is the enabled text input of the client holding keyboard
    /// focus (none while locked); `show` marks an update carrying the
    /// input-panel ON request (a focused version-1 text input enabled
    /// again, GTK's click into its field, or version 2's
    /// `show_input_panel`, as mutter's text_input_commit_state);
    /// `touch_auto` is `KeyboardManager`'s auto-enable: seat touch-mode
    /// with a touchscreen as the last pointing device. Sent on change and
    /// after each handshake snapshot, only to peers advertising minor >= 43.
    OnScreenKeyboard {
        focus: Option<TextFieldFocus>,
        show: bool,
        touch_auto: bool,
    },
    /// Since 0.44: a step of the conversation the shell started with the
    /// `BeginVerification` command `request`. Sent only to peers advertising
    /// minor >=44.
    AuthEvent {
        request: u64,
        service: AuthService,
        event: AuthEvent,
    },
    /// Since 0.45: `meta_display_show_osd`, an icon and label OSD on a
    /// monitor (the tablet mapping notification and pad mode switches).
    /// `connector` `None` is the current monitor. Sent only to peers
    /// advertising minor >=45.
    ShowOsd {
        connector: Option<String>,
        icon: String,
        label: String,
    },
    /// Since 0.45: show gnome-shell's pad OSD (`show-pad-osd`).
    ShowPadOsd(Box<PadOsd>),
    /// Since 0.45: the shown pad's labels changed (mode switch, settings).
    PadOsdLabels { pad: u32, labels: PadOsdLabels },
    /// Since 0.45: a pad event while the OSD is shown, from `pad` (the
    /// shown pad or another pad of its group).
    PadOsdInput { pad: u32, event: PadOsdEvent },
    /// Since 0.45: the shown pad was unplugged; close its OSD.
    ClosePadOsd { pad: u32 },
    /// Since 0.46: mutter's seat `touch-mode` (a touchscreen and no
    /// laptop switch, or one folded into a tablet), which the unlock
    /// dialog's hint follows (`unlockDialog.js:388-440`). Sent on change
    /// and in each handshake snapshot, only to peers advertising
    /// minor >= 46.
    SeatTouchMode { touch_mode: bool },
    /// Since 0.48: where a finger-following workspace swipe holds the
    /// workspace strip, so the Activities dots follow it (GNOME 51
    /// `workspaceAnimation.js:255-268` binds the primary monitor's swipe
    /// progress to the shared workspaces adjustment that `panel.js`
    /// `WorkspaceIndicators` reads). `position` is a fractional workspace
    /// index in [`WORKSPACE_PROGRESS_SCALE`]ths; `duration_us` is 0 while
    /// the fingers hold it and, on release, how long the strip takes to
    /// settle there (ease-out-cubic, already scaled by the motion policy).
    /// Sent only on swipe begin, update and release, to peers advertising
    /// minor >= 48.
    WorkspaceProgress { position: u32, duration_us: u32 },
    /// Since 0.49: where a touchpad swipe holds GNOME 51's overview
    /// controls state (`ControlsState`: 0 hidden, 1 window picker, 2 app
    /// grid; overviewControls.js:33-37), in [`OVERVIEW_STATE_SCALE`]ths.
    /// The swipe spans all three states (overviewControls.js:757-797,
    /// overview.js:355-397), so above the window picker the shell's app
    /// grid follows the fingers. `settle_us` is `None` while the fingers
    /// hold it; on release `state` is where it settles and `settle_us`
    /// how long the ease-out-cubic takes (already scaled by the motion
    /// policy, 0 with animations off). Sent on every overview swipe
    /// phase, only to peers advertising minor >= 49.
    OverviewSwipe { state: u32, settle_us: Option<u32> },
    /// Since 0.50: `window` stopped answering pings for
    /// `org.gnome.mutter check-alive-timeout` (mutter 51
    /// `meta_display_ping_timeout` → `meta_window_show_close_dialog`):
    /// show gnome-shell's close dialog ("“%s” Is Not Responding", Force
    /// Quit / Wait) over it. `app_id` names the app (Shell.WindowTracker
    /// resolves its desktop entry, else the window-backed app's name).
    /// The rectangle is the window's frame in logical pixels local to
    /// the output `connector` (`None`: the primary output); it is sent
    /// again whenever the window moves, so the dialog follows it, as a
    /// child of the window actor does in GNOME. Bounded by
    /// [`MAX_TITLE_LEN`] and [`MAX_CLOSE_DIALOG_SIDE`]. Sent only to
    /// peers advertising minor >= 50, never while locked.
    ShowCloseDialog {
        window: WindowId,
        app_id: Option<String>,
        connector: Option<String>,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    /// Since 0.50: hide `window`'s close dialog: it answered a ping
    /// (`meta_window_set_alive (TRUE)`), went away, left the screen, or
    /// the session locked. Sent only to peers advertising minor >= 50.
    HideCloseDialog { window: WindowId },
    /// Since 0.51: whether the lock screen is shown: the session is
    /// locked and the lock curtain has landed over it (GNOME 51
    /// `screenShield.js` `_lockScreenShown`, after the
    /// `Overview.ANIMATION_TIME` lowering). The shell reports the screen
    /// saver active (`GetActive`, `ActiveChanged(true)`) only from here,
    /// as gnome-shell does: gnome-settings-daemon blanks the screen on
    /// `ActiveChanged(true)`, and blanking mid-slide freezes the curtain
    /// off screen. `false` once the session unlocks. Sent on change and in
    /// each handshake snapshot while shown, only to peers advertising
    /// minor >= 51.
    LockScreenShown { shown: bool },
    /// Since 0.54: every active remote access grant, whole, whenever the
    /// set changes (mutter 51's remote access controller `new-handle` and
    /// each handle's `stopped`); an empty list says none is left. Sent in
    /// each handshake while any is active, only to peers advertising
    /// minor >= 54. At most [`MAX_REMOTE_ACCESS_HANDLES`].
    RemoteAccess { handles: Vec<RemoteAccessHandle> },
    /// Since 0.61: the touchscreen bottom-edge drag (gnome-shell's
    /// `KeyboardManager` bottom drag gesture) progressed, completed or
    /// was cancelled. Sent only to peers advertising minor >= 61.
    OskGesture { phase: OskGesturePhase },
    /// Since 0.62: the focused text input asked to hide the input panel
    /// (text-input-v3 version 2 `hide_input_panel`; mutter's
    /// `clutter_input_focus_set_input_panel_state (OFF)`). Follows the
    /// `OnScreenKeyboard` update it belongs to; GNOME's keyboard closes at
    /// once (`_onKeyboardStateChanged`). Sent only to peers advertising
    /// minor >= 62.
    HideInputPanel,
    /// Since 0.63: whether a normal window or dialog shown on the active
    /// workspace reaches the GTK shell's top bar: its frame's top edge
    /// comes within [`PANEL_PROXIMITY_MARGIN`] logical pixels of the
    /// bar's bottom edge on the bar's output (a maximized window always
    /// does). Blur my Shell's `window_proximity.js` rule; the shell's
    /// opt-in blur turns the bar opaque while it holds. Sent on change
    /// and in each handshake while set, only to peers advertising
    /// minor >= 63.
    WindowNearPanel { near: bool },
    /// Since 0.64: `window`'s attention flags changed: mutter 51's
    /// `demands-attention` (`wm_state_demands_attention`: an activation
    /// it refused, `meta-wayland-activation.c` `maybe_activate`, or an
    /// X11 client's `_NET_WM_STATE_DEMANDS_ATTENTION`; cleared when the
    /// window takes focus) and `urgent` (the X11 `WM_HINTS` urgency
    /// hint). The shell posts gnome-shell's "“%s” is ready" notification
    /// when either turns on for an unfocused window
    /// (`windowAttentionHandler.js`) and withdraws it when both are off.
    /// Windows the taskbar skips (`meta_window_is_skip_taskbar`) are not
    /// reported. Sent on change and in each handshake for every flagged
    /// window, only to peers advertising minor >= 64.
    WindowAttention {
        window: WindowId,
        demands_attention: bool,
        urgent: bool,
    },
    /// Since 0.67: whether a window preview is being dragged in the
    /// overview (the press has moved past the drag threshold and the
    /// button is still down). gnome-shell's dash fades to opacity 128
    /// while a window drag runs and back to 255 when it ends or is
    /// cancelled (`dash.js` `_onWindowDragBegin`/`_onWindowDragEnd`, 125 ms
    /// ease-out-quad). Sent on change, and in a handshake only while a
    /// drag is running, to peers advertising minor >= 67.
    OverviewWindowDrag { dragging: bool },
    /// Since 0.68: the shift level GNOME's on-screen keyboard picks from
    /// the focused field's surrounding text (`_updateLevelFromHints`,
    /// #1201): `Some(true)` at the start of a sentence (or of a word in a
    /// `titlecase` field), `Some(false)` elsewhere, `None` when the field
    /// does not ask for `auto_capitalization` or `titlecase`, or is a
    /// password, PIN, email, URL or terminal field. Only the decision
    /// leaves the compositor, never the text. Sent after each change to
    /// the field (text, cursor or content type), so the keyboard looks
    /// again as GNOME's does when the cursor moves; follows the
    /// `OnScreenKeyboard` update it belongs to. Sent only to peers
    /// advertising minor >= 68.
    OskAutoShift { shift: Option<bool> },
    /// Since 0.70: which windows reach the shell's dock (the dash layer
    /// surface while it stays out of the overview, Dash to Dock) on
    /// `output`: normal windows and dialogs shown on the active workspace
    /// whose frames intersect the dock surface's rectangle. `any` counts
    /// every such window, `focused_app` only the focused window's app
    /// (Dash to Dock's `FOCUS_APPLICATION_WINDOWS`), `maximized` only
    /// maximized or fullscreen ones (`MAXIMIZED_WINDOWS`), and
    /// `fullscreen` whether a fullscreen window is shown on the output.
    /// Sent on change and in each handshake for every dock surface,
    /// only to peers advertising minor >= 70.
    DockOverlap {
        output: String,
        any: bool,
        focused_app: bool,
        maximized: bool,
        fullscreen: bool,
    },
    /// Since 0.73: the pointer pushed past the hidden dock's edge strip on
    /// `output` by the `SetDockPressure` threshold: the dock shows. Sent
    /// once per push, only to peers advertising minor >= 73.
    DockPressure { output: String },
    /// Since 0.75 (extended in 0.80 with [`ClipItem::thumbnail`]): the
    /// clipboard and its history, newest first, sent whole on every
    /// change and in each handshake, only to peers advertising minor >=
    /// 80. `current` is `None` when the clipboard is empty; `items` is
    /// empty while the history is off. At most [`MAX_CLIP_ITEMS`] items.
    ClipboardHistory {
        current: Option<ClipItem>,
        items: Vec<ClipItem>,
    },
    /// Since 0.75: a sensitive entry's text, answering
    /// [`ClipboardHistoryAction::Reveal`]; at most [`MAX_CLIP_REVEAL`]
    /// bytes, cut at a character boundary. Its `Debug` never shows it.
    ClipboardRevealed { id: u64, text: Secret },
    /// Since 0.77: what GNOME's switch-monitor popup (`switchMonitor.js`)
    /// reads from mutter's monitor manager: `can_switch`
    /// (`meta_monitor_manager_can_switch_config`: more than one available
    /// monitor), `has_builtin` (`has_builtin_panel`, which adds External
    /// Only and Built-in Only) and `current` (`get_switch_config`: the
    /// switch configuration in effect, `None` for any other). Sent on
    /// connect and whenever it changes, only to peers advertising minor
    /// >= 77.
    MonitorSwitch {
        can_switch: bool,
        has_builtin: bool,
        current: Option<MonitorSwitchConfig>,
    },
    /// Since 0.82: ask the shell to prompt the user for
    /// `read-clipboard-history` access for `app_id`, or dismiss (`None`).
    /// Sent only to peers advertising minor >= 82 (#1651).
    ClipboardConsent { request: Option<(u64, String)> },
    /// Since 0.94: where scroll mode's view is in the active workspace's
    /// strip (#2010), `None` outside scroll mode, on an empty strip and
    /// while the session is locked. It is where the view is going: a moving
    /// view is one message, not one per frame. Sent on change and in each
    /// handshake while set, only to peers advertising minor >= 94.
    StripView { view: Option<StripView> },
    /// Since 0.96: the seat keymap's locked layout became `index` without
    /// the shell asking: an XKB group toggle such as `grp:caps_toggle`
    /// (#346). Never sent for the shell's own commands, a keymap reload or
    /// a momentary group switch; only to peers advertising minor >= 96.
    /// One read before the result of a later `SetInputSource` is overtaken
    /// by that command.
    InputSourceChanged { index: u32 },
    /// Since 0.99: the scroll-mode strip's columns, whole on every change
    /// and in each handshake while there is one (#2014). `None` outside
    /// scroll mode, while locked, and past [`MAX_STRIP_WINDOWS`]. Sent only
    /// to peers advertising minor >= 99.
    StripLayout { layout: Option<StripLayout> },
    /// Since 0.102: every window whose client runs in a Flatpak or Snap, with
    /// the sandbox's app id: the start of its desktop files' names, whatever
    /// app id the client claims. Replaces the previous list. Sent on change
    /// and in each handshake while not empty, only to peers advertising
    /// minor >= 102.
    WindowSandboxes { windows: Vec<(WindowId, String)> },
    /// Since 0.104: what gnome-shell's resize popup (`resizePopup.js`) shows
    /// while an interactive resize runs on an X11 window with resize
    /// increments, `None` once none does (mutter's `show-resize-popup`
    /// signal). Sent whenever it changes and to a newcomer while it shows,
    /// only to peers advertising minor >= 104.
    ResizePopup { popup: Option<ResizePopup> },
    /// Since 0.105: the active workspace's strip while a strip navigation is
    /// under way with Super held (#2010, PaperWM's minimap), `None`
    /// otherwise: also for fewer than two columns, in the overview, while
    /// the session is locked and for a strip over the bounds of
    /// [`StripMinimap`]. Sent on change and in each handshake while set,
    /// only to peers advertising minor >= 105.
    StripMinimap { map: Option<StripMinimap> },
}

/// Windows one [`Message::WindowSandboxes`] names at most.
pub const MAX_SANDBOXED_WINDOWS: usize = 1024;

/// [`StripView`] positions are fractions of the strip times this.
pub const STRIP_VIEW_SCALE: u32 = 1000;

/// Where scroll mode's view is in a workspace's strip of columns
/// ([`Message::StripView`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StripView {
    /// How many columns the strip has; at least one.
    pub columns: u32,
    /// The focused column's index, from the left; `None` when the focus is
    /// on no column.
    pub focused: Option<u32>,
    /// The view's left edge, in [`STRIP_VIEW_SCALE`] parts of the strip.
    pub start: u32,
    /// The view's right edge, past `start`; [`STRIP_VIEW_SCALE`] at the
    /// strip's end, and when the whole strip is in view.
    pub end: u32,
}

impl StripView {
    /// Whether the view names a column and a range the strip has.
    pub fn is_valid(&self) -> bool {
        self.columns > 0
            && self.focused.is_none_or(|focused| focused < self.columns)
            && self.start < self.end
            && self.end <= STRIP_VIEW_SCALE
    }
}

/// The size shown over a window being resized ([`Message::ResizePopup`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResizePopup {
    /// The output the window overlaps most.
    pub connector: Option<String>,
    /// The window's client area, local to `connector`'s output, in logical
    /// pixels; each side is 1 to [`MAX_CLOSE_DIALOG_SIDE`].
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// The client area in the window's resize increments: a terminal's
    /// columns and rows.
    pub columns: i32,
    pub rows: i32,
}

/// The most columns a [`StripMinimap`] carries.
pub const MAX_STRIP_MINIMAP_COLUMNS: usize = 256;
/// The most windows one [`StripMinimapColumn`] carries.
pub const MAX_STRIP_MINIMAP_WINDOWS: usize = 64;

/// A workspace's strip in small ([`Message::StripMinimap`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StripMinimap {
    /// The part in view, and the selected column as the focused one.
    pub view: StripView,
    /// Every column, from the left; `view.columns` of them, at most
    /// [`MAX_STRIP_MINIMAP_COLUMNS`].
    pub columns: Vec<StripMinimapColumn>,
}

/// One column of a [`StripMinimap`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StripMinimapColumn {
    /// The column's left edge, in [`STRIP_VIEW_SCALE`] parts of the strip.
    pub start: u32,
    /// Its right edge, past `start`.
    pub end: u32,
    /// Its windows from the top, or its tabs in order; at least one and at
    /// most [`MAX_STRIP_MINIMAP_WINDOWS`].
    pub windows: Vec<WindowId>,
}

impl StripMinimap {
    /// Whether the view is valid, its columns are the ones listed, they run
    /// left to right inside the strip, and none is empty or over a bound.
    pub fn is_valid(&self) -> bool {
        let mut edge = 0;
        self.view.is_valid()
            && self.columns.len() <= MAX_STRIP_MINIMAP_COLUMNS
            && self.columns.len() == self.view.columns as usize
            && self.columns.iter().all(|column| {
                let ordered = edge <= column.start && column.start < column.end;
                edge = column.end;
                ordered
                    && column.end <= STRIP_VIEW_SCALE
                    && (1..=MAX_STRIP_MINIMAP_WINDOWS).contains(&column.windows.len())
            })
    }
}

/// [`Message::WorkspaceProgress`] positions are workspace indices times
/// this.
pub const WORKSPACE_PROGRESS_SCALE: u32 = 10_000;
/// The highest [`Message::WorkspaceProgress`] position: workspace 1024.
pub const MAX_WORKSPACE_PROGRESS: u32 = 1024 * WORKSPACE_PROGRESS_SCALE;
/// The longest [`Message::WorkspaceProgress`] settle: a minute, far past
/// GNOME's 400 ms swipe ceiling times any sane slow-down factor.
pub const MAX_WORKSPACE_PROGRESS_US: u32 = 60_000_000;

/// [`Message::OverviewSwipe`] states are `ControlsState` values times this.
pub const OVERVIEW_STATE_SCALE: u32 = 10_000;
/// The highest [`Message::OverviewSwipe`] state: `ControlsState.APP_GRID`.
pub const MAX_OVERVIEW_STATE: u32 = 2 * OVERVIEW_STATE_SCALE;
/// The longest [`Message::OverviewSwipe`] settle: a minute, far past
/// GNOME's swipe ceiling times any sane slow-down factor.
pub const MAX_OVERVIEW_SETTLE_US: u32 = 60_000_000;

/// A phase of the bottom-edge OSK drag (`ShellEdgeDragGesture`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum OskGesturePhase {
    /// `progress`: vertical distance in logical pixels from the begin point.
    Progress { distance: f64 },
    /// `end`: dragged past the threshold; open the keyboard.
    Activate,
    /// `cancel`: the drag ended early.
    Cancel,
}

// `Message` is `Eq`; decoding rejects a non-finite `distance` as
// malformed, so reflexivity holds for every decoded message.
impl Eq for OskGesturePhase {}

/// The click a hover (dwell) makes: GNOME's dwell click types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DwellClick {
    #[default]
    Primary,
    Double,
    /// First dwell presses, the next releases.
    Drag,
    Secondary,
}

/// Which pointer accessibility timeout runs (Clutter's timeout types).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointerTimeoutKind {
    /// Simulated secondary click: a held primary button.
    SecondaryClick,
    /// Hover click waiting to click.
    Dwell,
    /// Hover click waiting for a direction gesture.
    Gesture,
}

/// A hover-click gesture direction (`GDesktopMouseDwellDirection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DwellDirection {
    Left,
    Right,
    Up,
    Down,
}

/// The keyboard aids GNOME lets the keyboard itself switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyboardAid {
    /// `stickykeys-enable`.
    StickyKeys,
    /// `slowkeys-enable`.
    SlowKeys,
}

/// GNOME's dynamic workspace count: one empty workspace always follows
/// the last occupied one, and the active one counts too.
pub fn dynamic_workspace_count(max_occupied: Option<u32>, active: u32) -> u32 {
    max_occupied.map_or(1, |m| m + 2).max(active + 1)
}

/// One window preview in the overview, in output logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewInfo {
    /// The window's model id.
    pub window: u64,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// The hovered preview's close button (windowPreview.js `.window-close`,
/// 32px), centred on the preview's top-right corner.
pub const PREVIEW_CLOSE_SIZE: i32 = 32;

impl PreviewInfo {
    /// Where the shell's preview chrome puts this preview's close button,
    /// `(x, y, width, height)`. The compositor keeps the preview hovered
    /// while the pointer is on it, as GNOME's close button is a child of
    /// the preview it closes.
    pub fn close_button(&self) -> (i32, i32, i32, i32) {
        (
            self.x + self.width - PREVIEW_CLOSE_SIZE / 2,
            self.y - PREVIEW_CLOSE_SIZE / 2,
            PREVIEW_CLOSE_SIZE,
            PREVIEW_CLOSE_SIZE,
        )
    }
}

/// GNOME sound and window-manager bell preferences, consumed by the compositor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BellPolicy {
    pub audible: bool,
    pub visual: bool,
    pub frame_flash: bool,
    pub event_sounds: bool,
    pub theme: String,
}
impl Default for BellPolicy {
    fn default() -> Self {
        Self {
            audible: true,
            visual: false,
            frame_flash: false,
            event_sounds: true,
            theme: "freedesktop".into(),
        }
    }
}

/// GNOME Shell's workspace and edge-tiling preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspacePolicy {
    pub dynamic: bool,
    pub fixed_count: u32,
    pub only_on_primary: bool,
    pub edge_tiling: bool,
    /// Tuna's opt-in quarter tiling (`org.tuna.shell.wm corner-tiling`).
    pub corner_tiling: bool,
    /// Tuna's opt-in Hide from Screen Sharing window-menu item
    /// (`org.tuna.shell.privacy capture-exclusion`). Since 0.100.
    pub capture_exclusion: bool,
}

impl Default for WorkspacePolicy {
    fn default() -> Self {
        Self {
            dynamic: true,
            fixed_count: 4,
            only_on_primary: true,
            edge_tiling: true,
            corner_tiling: false,
            capture_exclusion: false,
        }
    }
}

/// GNOME input and bell preferences, flattened for the compositor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputSettings {
    /// xkb layouts, comma separated, in input-source order (`us,de`).
    pub xkb_layout: String,
    /// xkb variants, one per layout (`,nodeadkeys`).
    pub xkb_variant: String,
    /// xkb options, comma separated (`compose:ralt`).
    pub xkb_options: String,
    /// Key repeat on, its delay and interval in milliseconds.
    pub repeat: bool,
    pub repeat_delay_ms: u32,
    pub repeat_interval_ms: u32,
    /// Touchpad.
    pub tap_to_click: bool,
    pub touchpad_natural_scroll: bool,
    /// Pointer speed in thousandths, -1000..=1000 (GNOME's -1..1).
    pub touchpad_speed_milli: i32,
    pub disable_while_typing: bool,
    /// Mouse.
    pub mouse_natural_scroll: bool,
    pub mouse_speed_milli: i32,
    /// `org.gnome.desktop.interface enable-hot-corners`.
    pub hot_corners: bool,
    /// GNOME's motion policy: `enable-animations`, `reduced-motion` and
    /// the slow-down factor, derived by the shell (default full motion).
    #[serde(default)]
    pub motion: MotionPolicy,
    /// GNOME mouse primary button and resolved touchpad orientation.
    #[serde(default)]
    pub mouse_left_handed: bool,
    #[serde(default)]
    pub touchpad_left_handed: bool,
    /// GTK shell default text direction; corners and Activities follow it.
    #[serde(default)]
    pub right_to_left: bool,
    #[serde(default)]
    pub bell: BellPolicy,
    /// Enable the attached-modal parent brightness effect (Mutter preference).
    #[serde(default = "default_attach_modal_dialogs")]
    pub attach_modal_dialogs: bool,
    #[serde(default)]
    pub workspace_policy: WorkspacePolicy,
    /// `orientation-lock` from `org.gnome.settings-daemon.peripherals.touchscreen`
    /// (#345): the shell reads the key, the compositor stops sensor-driven
    /// rotation while set. Appended last: the postcard body is positional.
    /// UNION: this field addition needs the Wave2 minor version bump.
    #[serde(default)]
    pub orientation_lock: bool,
    /// Cursor preferences appended in 0.33; both peers ship together.
    #[serde(default)]
    pub cursor_theme: String,
    #[serde(default)]
    pub cursor_size: u32,
    #[serde(default)]
    pub locate_pointer: bool,
    #[serde(default = "default_locate_pointer_key")]
    pub locate_pointer_key: String,
    /// GNOME keyboard accessibility input aids.
    #[serde(default)]
    pub keyboard_aids: KeyboardAids,
    /// GNOME's pointer accessibility aids.
    #[serde(default)]
    pub pointer_aids: PointerAids,
    /// GNOME mouse acceleration profile; trackballs and pointing sticks have
    /// separate settings and must not inherit this value.
    #[serde(default)]
    pub mouse_accel_profile: PointerAccelProfile,
    /// `org.gnome.desktop.peripherals.touchpad` beyond the keys above.
    #[serde(default)]
    pub touchpad: TouchpadSettings,
    /// `org.gnome.desktop.peripherals.mouse` beyond the keys above.
    #[serde(default)]
    pub mouse: MouseSettings,
    /// `org.gnome.desktop.peripherals.trackball`.
    #[serde(default)]
    pub trackball: TrackballSettings,
    /// `org.gnome.desktop.peripherals.pointingstick`.
    #[serde(default)]
    pub pointing_stick: PointingStickSettings,
    /// `org.gnome.mutter center-new-windows` (0.41): centered automatic
    /// placement, else mutter's first-fit from the work area's corner.
    #[serde(default = "default_center_new_windows")]
    pub center_new_windows: bool,
    /// `org.gnome.mutter auto-maximize` (0.53): a window first mapping
    /// larger than 80% of the work area opens maximized.
    #[serde(default = "default_auto_maximize")]
    pub auto_maximize: bool,
    /// `org.gnome.mutter overlay-key` (0.53): the lone key that toggles the
    /// overview, as mutter parses it (`Super` means `Super_L` and
    /// `Super_R`; empty disables it).
    #[serde(default = "default_overlay_key")]
    pub overlay_key: String,
    /// Since 0.56: each pointer class's `custom-accel-config`, used when
    /// that class's `accel-profile` is `custom`.
    #[serde(default)]
    pub custom_accel: CustomAccelConfigs,
    /// Since 0.56: touchpad `disable-while-typing-timeout`, milliseconds.
    #[serde(default = "default_disable_while_typing_timeout_ms")]
    pub disable_while_typing_timeout_ms: u32,
    /// Since 0.65: `org.gnome.desktop.input-sources xkb-model`, the keyboard
    /// model gnome-shell passes into the keymap; empty keeps xkbcommon's
    /// default.
    #[serde(default)]
    pub xkb_model: String,
    /// Since 0.74: Tuna's colour-vision filter (`org.tuna.shell.color-filter`,
    /// #1643), a screen-wide colour transform the compositor applies. GNOME
    /// 51 has none; `None` (the default) reproduces it.
    #[serde(default)]
    pub color_filter: ColorFilter,
    /// Since 0.76: Tuna's shake to find the pointer (`org.tuna.shell.pointer
    /// shake-to-find`, #1647): a quick back-and-forth shake briefly enlarges
    /// the cursor. GNOME 51 has none; off (the default) reproduces it.
    #[serde(default)]
    pub shake_to_find: bool,
}

/// Tuna's colour-vision filters (#1643): `org.tuna.shell.color-filter`'s
/// `filter` nicks while its `enabled` key is on, else [`ColorFilter::None`].
/// A Tuna extension beyond GNOME 51, which has no such filter
/// (gnome-shell#6569 and gnome-control-center#2416 are requests only).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColorFilter {
    /// No filter: GNOME 51's picture.
    #[default]
    None,
    /// Daltonize for protanopia (missing L cones).
    ProtanopiaCorrection,
    /// Daltonize for deuteranopia (missing M cones).
    DeuteranopiaCorrection,
    /// Daltonize for tritanopia (missing S cones).
    TritanopiaCorrection,
    /// Show what someone with protanopia sees.
    ProtanopiaSimulation,
    /// Show what someone with deuteranopia sees.
    DeuteranopiaSimulation,
    /// Show what someone with tritanopia sees.
    TritanopiaSimulation,
    /// Luminance only.
    Grayscale,
}

impl ColorFilter {
    /// Every filter, in the schema's enum order (`None` first).
    pub const ALL: [ColorFilter; 8] = [
        ColorFilter::None,
        ColorFilter::ProtanopiaCorrection,
        ColorFilter::DeuteranopiaCorrection,
        ColorFilter::TritanopiaCorrection,
        ColorFilter::ProtanopiaSimulation,
        ColorFilter::DeuteranopiaSimulation,
        ColorFilter::TritanopiaSimulation,
        ColorFilter::Grayscale,
    ];

    /// The `org.tuna.shell.ColorFilter` nick (`None` has none: it is
    /// the `enabled` key turned off).
    pub fn nick(self) -> &'static str {
        match self {
            ColorFilter::None => "none",
            ColorFilter::ProtanopiaCorrection => "protanopia-correction",
            ColorFilter::DeuteranopiaCorrection => "deuteranopia-correction",
            ColorFilter::TritanopiaCorrection => "tritanopia-correction",
            ColorFilter::ProtanopiaSimulation => "protanopia-simulation",
            ColorFilter::DeuteranopiaSimulation => "deuteranopia-simulation",
            ColorFilter::TritanopiaSimulation => "tritanopia-simulation",
            ColorFilter::Grayscale => "grayscale",
        }
    }

    /// `enabled` and `filter` as read from `org.tuna.shell.color-filter`.
    /// Off, or an unknown nick, is no filter.
    pub fn from_gsettings(enabled: bool, filter: &str) -> Self {
        if !enabled {
            return ColorFilter::None;
        }
        Self::ALL
            .into_iter()
            .find(|f| *f != ColorFilter::None && f.nick() == filter)
            .unwrap_or(ColorFilter::None)
    }
}

/// GNOME's `GDesktopPointerAccelProfile`, shared by the mouse, touchpad,
/// trackball and pointing-stick schemas.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointerAccelProfile {
    #[default]
    Default,
    Flat,
    Adaptive,
    /// The class's [`CustomAccelCurve`].
    Custom,
}

/// One GNOME `custom-accel-config` (`a{sv}`): its `pointer-step` (`d`) and
/// `pointer-speeds` (`ad`) as read. A missing or mistyped entry arrives as
/// step 0 with no speeds, which [`CustomAccelCurve::or_mutter_fallback`]
/// replaces like any other invalid curve. Doubles compare by bit pattern,
/// so the settings stay `Eq`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomAccelCurve {
    pub step: f64,
    pub speeds: Vec<f64>,
}

impl CustomAccelCurve {
    /// Mutter 51 `update_pointer_accel_profile`: a step that is not above
    /// zero or fewer than two speeds fall back to step 1.0 and speeds
    /// `[0.0, 1.0]`; anything else goes to libinput as is.
    pub fn or_mutter_fallback(&self) -> Self {
        if self.step <= 0.0 || self.speeds.len() < 2 {
            Self::default()
        } else {
            self.clone()
        }
    }
}

impl Default for CustomAccelCurve {
    /// GNOME 51's `custom-accel-config` default (and Mutter's fallback).
    fn default() -> Self {
        Self {
            step: 1.0,
            speeds: vec![0.0, 1.0],
        }
    }
}

impl PartialEq for CustomAccelCurve {
    fn eq(&self, other: &Self) -> bool {
        self.step.to_bits() == other.step.to_bits()
            && self.speeds.len() == other.speeds.len()
            && self
                .speeds
                .iter()
                .zip(&other.speeds)
                .all(|(a, b)| a.to_bits() == b.to_bits())
    }
}

impl Eq for CustomAccelCurve {}

/// `custom-accel-config` of the mouse, touchpad, trackball and
/// pointing-stick schemas.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomAccelConfigs {
    pub mouse: CustomAccelCurve,
    pub touchpad: CustomAccelCurve,
    pub trackball: CustomAccelCurve,
    pub pointing_stick: CustomAccelCurve,
}

impl PointerAccelProfile {
    /// Decode the GSettings enum nick, falling back to the device default.
    pub fn from_gsettings(value: &str) -> Self {
        match value {
            "flat" => Self::Flat,
            "adaptive" => Self::Adaptive,
            "custom" => Self::Custom,
            _ => Self::Default,
        }
    }
}

/// GNOME's `GDesktopDeviceSendEvents` (touchpad `send-events`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendEvents {
    #[default]
    Enabled,
    Disabled,
    /// libinput suspends the touchpad while an external mouse is plugged.
    DisabledOnExternalMouse,
}

impl SendEvents {
    /// Decode the GSettings enum nick; unknown nicks keep GNOME's default.
    pub fn from_gsettings(value: &str) -> Self {
        match value {
            "disabled" => Self::Disabled,
            "disabled-on-external-mouse" => Self::DisabledOnExternalMouse,
            _ => Self::Enabled,
        }
    }
}

/// GNOME's `GDesktopTouchpadClickMethod` (touchpad `click-method`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TouchpadClickMethod {
    /// The device's own default method.
    Default,
    None,
    /// Software button areas.
    Areas,
    /// Clickfinger: the finger count picks the button (GNOME's default).
    #[default]
    Fingers,
}

impl TouchpadClickMethod {
    /// Decode the GSettings enum nick; unknown nicks keep GNOME's default.
    pub fn from_gsettings(value: &str) -> Self {
        match value {
            "default" => Self::Default,
            "none" => Self::None,
            "areas" => Self::Areas,
            _ => Self::Fingers,
        }
    }
}

/// GNOME's `GDesktopTouchpadTapButtonMap` (touchpad `tap-button-map`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TapButtonMap {
    #[default]
    Default,
    /// One, two, three fingers: left, right, middle.
    Lrm,
    /// One, two, three fingers: left, middle, right.
    Lmr,
}

impl TapButtonMap {
    /// Decode the GSettings enum nick; unknown nicks keep GNOME's default.
    pub fn from_gsettings(value: &str) -> Self {
        match value {
            "lrm" => Self::Lrm,
            "lmr" => Self::Lmr,
            _ => Self::Default,
        }
    }
}

/// GNOME's `GDesktopPointingStickScrollMethod` (pointing-stick
/// `scroll-method`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointingStickScrollMethod {
    #[default]
    Default,
    None,
    OnButtonDown,
}

impl PointingStickScrollMethod {
    /// Decode the GSettings enum nick; unknown nicks keep GNOME's default.
    pub fn from_gsettings(value: &str) -> Self {
        match value {
            "none" => Self::None,
            "on-button-down" => Self::OnButtonDown,
            _ => Self::Default,
        }
    }
}

/// GNOME's `scroll-wheel-emulation-button` and `-lock` (mouse and
/// trackball schemas). `button` is GNOME's button number, 0 for off.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrollWheelEmulation {
    pub button: u32,
    pub lock: bool,
}

/// GNOME 51 `org.gnome.desktop.peripherals.touchpad` keys not carried by
/// the flat touchpad fields of [`InputSettings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TouchpadSettings {
    pub send_events: SendEvents,
    pub click_method: TouchpadClickMethod,
    pub edge_scrolling: bool,
    pub two_finger_scrolling: bool,
    pub tap_and_drag: bool,
    pub tap_and_drag_lock: bool,
    pub tap_button_map: TapButtonMap,
    pub middle_click_emulation: bool,
    pub accel_profile: PointerAccelProfile,
}

impl Default for TouchpadSettings {
    /// GNOME 51's defaults.
    fn default() -> Self {
        Self {
            send_events: SendEvents::Enabled,
            click_method: TouchpadClickMethod::Fingers,
            edge_scrolling: false,
            two_finger_scrolling: true,
            tap_and_drag: true,
            tap_and_drag_lock: false,
            tap_button_map: TapButtonMap::Default,
            middle_click_emulation: false,
            accel_profile: PointerAccelProfile::Default,
        }
    }
}

/// GNOME 51 `org.gnome.desktop.peripherals.mouse` keys not carried by the
/// flat mouse fields of [`InputSettings`]. Defaults are GNOME 51's.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseSettings {
    pub middle_click_emulation: bool,
    pub scroll_wheel_emulation: ScrollWheelEmulation,
}

/// GNOME 51 `org.gnome.desktop.peripherals.trackball`. Defaults are GNOME
/// 51's.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackballSettings {
    pub accel_profile: PointerAccelProfile,
    pub middle_click_emulation: bool,
    pub scroll_wheel_emulation: ScrollWheelEmulation,
}

/// GNOME 51 `org.gnome.desktop.peripherals.pointingstick`. Defaults are
/// GNOME 51's.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointingStickSettings {
    /// Pointer speed in thousandths, -1000..=1000 (GNOME's -1..1).
    pub speed_milli: i32,
    pub accel_profile: PointerAccelProfile,
    pub scroll_method: PointingStickScrollMethod,
}

/// GNOME's `org.gnome.desktop.a11y.mouse`, flattened for the compositor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointerAids {
    /// `secondary-click-enabled` and `secondary-click-time` (ms).
    pub secondary_click: bool,
    pub secondary_click_ms: u32,
    /// `dwell-click-enabled`, `dwell-time` (ms) and `dwell-threshold`
    /// (pixels).
    pub dwell_click: bool,
    pub dwell_ms: u32,
    pub dwell_threshold: u32,
    /// `dwell-mode`: a direction gesture picks the click, instead of the
    /// panel chooser (`window`).
    pub dwell_gesture: bool,
    /// `dwell-gesture-single`, `-double`, `-drag` and `-secondary`
    /// (`None` for GNOME's `none`).
    pub gesture_single: Option<DwellDirection>,
    pub gesture_double: Option<DwellDirection>,
    pub gesture_drag: Option<DwellDirection>,
    pub gesture_secondary: Option<DwellDirection>,
}

impl Default for PointerAids {
    /// GNOME 51's defaults.
    fn default() -> Self {
        Self {
            secondary_click: false,
            secondary_click_ms: 1200,
            dwell_click: false,
            dwell_ms: 1200,
            dwell_threshold: 10,
            dwell_gesture: false,
            gesture_single: Some(DwellDirection::Left),
            gesture_double: Some(DwellDirection::Up),
            gesture_drag: Some(DwellDirection::Down),
            gesture_secondary: Some(DwellDirection::Right),
        }
    }
}

/// GNOME's `org.gnome.desktop.a11y.keyboard`, flattened for the
/// compositor's input pipeline. Delays are milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyboardAids {
    /// `enable`: the keyboard may switch Sticky and Slow Keys.
    pub shortcuts: bool,
    /// `feature-state-change-beep`.
    pub feature_beep: bool,
    /// `stickykeys-enable`, `stickykeys-two-key-off`, `stickykeys-modifier-beep`.
    pub sticky: bool,
    pub sticky_two_key_off: bool,
    pub sticky_beep: bool,
    /// `slowkeys-enable`, `slowkeys-delay` and its three beeps.
    pub slow: bool,
    pub slow_delay_ms: u32,
    pub slow_beep_press: bool,
    pub slow_beep_accept: bool,
    pub slow_beep_reject: bool,
    /// `bouncekeys-enable`, `bouncekeys-delay`, `bouncekeys-beep-reject`.
    pub bounce: bool,
    pub bounce_delay_ms: u32,
    pub bounce_beep_reject: bool,
    /// `togglekeys-enable`.
    pub toggle_beep: bool,
    /// `mousekeys-enable`, `mousekeys-max-speed` (pixels per second),
    /// `mousekeys-accel-time` and `mousekeys-init-delay`.
    pub mouse: bool,
    pub mouse_max_speed: u32,
    pub mouse_accel_ms: u32,
    pub mouse_init_delay_ms: u32,
}

impl Default for KeyboardAids {
    /// GNOME 51's defaults: every aid off.
    fn default() -> Self {
        Self {
            shortcuts: false,
            feature_beep: false,
            sticky: false,
            sticky_two_key_off: false,
            sticky_beep: false,
            slow: false,
            slow_delay_ms: 300,
            slow_beep_press: false,
            slow_beep_accept: false,
            slow_beep_reject: false,
            bounce: false,
            bounce_delay_ms: 300,
            bounce_beep_reject: false,
            toggle_beep: false,
            mouse: false,
            mouse_max_speed: 10,
            mouse_accel_ms: 300,
            mouse_init_delay_ms: 300,
        }
    }
}

fn default_locate_pointer_key() -> String {
    "Control_L".into()
}

fn default_attach_modal_dialogs() -> bool {
    true
}

/// Mutter 51's `center-new-windows` default.
fn default_center_new_windows() -> bool {
    true
}

/// Mutter 51's `auto-maximize` default.
fn default_auto_maximize() -> bool {
    true
}

/// Mutter 51's `overlay-key` default.
fn default_overlay_key() -> String {
    "Super".into()
}

/// GNOME 51's touchpad `disable-while-typing-timeout` default.
fn default_disable_while_typing_timeout_ms() -> u32 {
    500
}

impl Default for InputSettings {
    /// GNOME 51's defaults.
    fn default() -> Self {
        Self {
            xkb_layout: "us".into(),
            xkb_variant: String::new(),
            xkb_options: String::new(),
            xkb_model: String::new(),
            color_filter: ColorFilter::None,
            shake_to_find: false,
            repeat: true,
            repeat_delay_ms: 500,
            repeat_interval_ms: 30,
            // GNOME 51.0 enables touchpad tap by default
            // (org.gnome.desktop.peripherals.touchpad tap-to-click).
            tap_to_click: true,
            touchpad_natural_scroll: true,
            touchpad_speed_milli: 0,
            disable_while_typing: true,
            mouse_natural_scroll: false,
            mouse_speed_milli: 0,
            hot_corners: true,
            motion: MotionPolicy::default(),
            mouse_left_handed: false,
            touchpad_left_handed: false,
            right_to_left: false,
            bell: BellPolicy::default(),
            attach_modal_dialogs: true,
            workspace_policy: WorkspacePolicy::default(),
            // GNOME default: convertibles auto-rotate out of the box.
            orientation_lock: false,
            keyboard_aids: KeyboardAids::default(),
            cursor_theme: "Adwaita".into(),
            cursor_size: 24,
            locate_pointer: false,
            locate_pointer_key: default_locate_pointer_key(),
            pointer_aids: PointerAids::default(),
            mouse_accel_profile: PointerAccelProfile::Default,
            touchpad: TouchpadSettings::default(),
            mouse: MouseSettings::default(),
            trackball: TrackballSettings::default(),
            pointing_stick: PointingStickSettings::default(),
            center_new_windows: true,
            auto_maximize: true,
            overlay_key: default_overlay_key(),
            custom_accel: CustomAccelConfigs::default(),
            disable_while_typing_timeout_ms: default_disable_while_typing_timeout_ms(),
        }
    }
}

/// One Alt-Tab switcher drive event (compositor to shell).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwitcherAction {
    /// Advance the switcher selection (`forward`: Tab vs Shift+Tab).
    /// Opens the switcher when closed.
    Step {
        /// True for Tab, false for Shift+Tab.
        forward: bool,
    },
    /// Activate the current selection; closes the switcher.
    Commit,
    /// Close the switcher without activating.
    Cancel,
    /// GNOME's `switch-group` (Alt+Above_Tab): step through the selected
    /// app's windows, showing their thumbnails. Opens the switcher when
    /// closed.
    StepWindow {
        /// True for Above_Tab, false with Shift.
        forward: bool,
    },
    /// Another key pressed while the switcher is open (its keysym): the
    /// switcher holds the keyboard, as GNOME's does (arrows, Q, W, F4).
    Key {
        /// The xkb keysym.
        keysym: u32,
    },
    /// Window switcher: every window is a separate entry.
    StepAllWindows { forward: bool },
    /// Cycle immediately without a popup, optionally within the focused app.
    Cycle { forward: bool, group: bool },
}

/// Unified error type for the control protocol, spoken by both compositor
/// and shell-host endpoints.
///
/// This type spans wire-level failures (Io, Decode, Unexpected), semantic
/// protocol violations (Remote, WouldBlock), and application-level failures
/// (NoActiveWindow). Both peers use this type so errors are consistently
/// named across the channel boundary and callers can handle either side's
/// failures uniformly.
///
/// Nonblocking contract (spec R6): `WouldBlock` surfaces immediately when
/// a socket is not ready; on write backpressure, the connection should be
/// dropped rather than retried (a partial frame may remain buffered).
/// Not `Clone`/`PartialEq`: the `Io` variant carries [`std::io::Error`],
/// which implements neither. Match on `Io(e) if e.kind() == ...` instead of
/// comparing errors for equality.
#[derive(Debug)]
pub enum ControlError {
    /// Underlying socket I/O failure.
    Io(std::io::Error),
    /// Frame failed schema validation (oversize, malformed, stale major,
    /// over-long title). The offending frame is dropped.
    Decode(DecodeError),
    /// Nonblocking socket not ready (spec R6). On a write that returns
    /// this, the connection holds a partial frame and must be dropped.
    WouldBlock,
    /// Peer closed the connection or sent a message the current step
    /// cannot use (unexpected or out-of-order).
    Unexpected(String),
    /// The peer (compositor when called from shell-host) answered with a
    /// typed [`Message::Error`] where a response was required.
    Remote {
        /// Machine-readable category.
        kind: ErrorKind,
        /// Compositor diagnostics (never sensitive content).
        message: String,
    },
    /// Application-level constraint violated: e.g., a shell-host command
    /// like `send_activation` needs a selected window but none exists.
    AppConstraint(String),
}

impl std::fmt::Display for ControlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "control socket I/O: {e}"),
            Self::Decode(e) => write!(f, "control decode: {e}"),
            Self::WouldBlock => write!(f, "control socket not ready"),
            Self::Unexpected(e) => write!(f, "unexpected message or state: {e}"),
            Self::Remote { kind, message } => {
                write!(f, "remote error ({kind:?}): {message}")
            }
            Self::AppConstraint(e) => write!(f, "constraint: {e}"),
        }
    }
}

impl std::error::Error for ControlError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Decode(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ControlError {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::WouldBlock {
            Self::WouldBlock
        } else {
            Self::Io(e)
        }
    }
}

impl From<DecodeError> for ControlError {
    fn from(e: DecodeError) -> Self {
        Self::Decode(e)
    }
}

/// Compositor-minted activation token authorizing one privileged window action.
///
/// Opaque to the shell: minting, expiry (30 s), one-use removal, seat
/// binding, and `app_id` matching are compositor policy (ADR 0002), not
/// protocol behavior. `Debug` is redacted so tokens never land in logs
/// (spec R7).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivationToken(pub String);

impl ActivationToken {
    /// Wrap a compositor-minted token string.
    pub fn new(token: String) -> Self {
        Self(token)
    }
}

impl std::fmt::Debug for ActivationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ActivationToken([redacted])")
    }
}

/// Compositor-side bookkeeping attached to a minted token (ADR 0002).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenMeta {
    /// Why the token was minted (e.g. `"activate-window"`).
    pub purpose: String,
    /// Expected client `app_id`; activation is denied on mismatch.
    pub app_id: Option<String>,
    /// Mint time in milliseconds since the Unix epoch; expiry is 30 s.
    pub issued_at_ms: u64,
}

/// Framing/decoding failure. Every variant is observable and typed so both
/// sides can log, count, and drop the offending frame (ADR 0002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// A typed collection exceeds its admission bound.
    CollectionTooLong { len: usize, max: usize },
    /// Fewer than 4 prefix bytes, or a body shorter than the prefix claims.
    Truncated {
        /// Bytes required.
        expected: usize,
        /// Bytes present.
        actual: usize,
    },
    /// Declared body length exceeds [`MAX_FRAME_BYTES`]. Checked before any
    /// postcard decoding, so the declared length alone triggers it.
    Oversize {
        /// Declared body length.
        len: usize,
        /// The cap ([`MAX_FRAME_BYTES`]).
        max: usize,
    },
    /// postcard decode failure or trailing bytes after the declared body.
    Malformed(postcard::Error),
    /// `Hello` major differs from [`CURRENT_VERSION`].major.
    IncompatibleVersion {
        /// Version the peer offered.
        got: ProtocolVersion,
        /// Version we speak.
        current: ProtocolVersion,
    },
    /// A window title exceeded [`MAX_TITLE_LEN`] bytes.
    TitleTooLong {
        /// Title length in bytes.
        len: usize,
        /// The cap ([`MAX_TITLE_LEN`]).
        max: usize,
    },
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CollectionTooLong { len, max } => {
                write!(f, "collection of {len} records exceeds {max}")
            }
            Self::Truncated { expected, actual } => {
                write!(f, "truncated frame: need {expected} bytes, have {actual}")
            }
            Self::Oversize { len, max } => {
                write!(f, "frame of {len} bytes exceeds cap of {max} bytes")
            }
            Self::Malformed(e) => write!(f, "malformed frame body: {e}"),
            Self::IncompatibleVersion { got, current } => write!(
                f,
                "incompatible peer major {}.{} (ours {}.{})",
                got.major, got.minor, current.major, current.minor
            ),
            Self::TitleTooLong { len, max } => {
                write!(f, "title of {len} bytes exceeds cap of {max} bytes")
            }
        }
    }
}

impl std::error::Error for DecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Malformed(e) => Some(e),
            _ => None,
        }
    }
}

impl From<postcard::Error> for DecodeError {
    fn from(e: postcard::Error) -> Self {
        Self::Malformed(e)
    }
}

impl From<FrameError> for DecodeError {
    fn from(e: FrameError) -> Self {
        match e {
            FrameError::Truncated { expected, actual } => Self::Truncated { expected, actual },
            FrameError::Oversize { len, max } => Self::Oversize { len, max },
            FrameError::Malformed(e) => Self::Malformed(e),
        }
    }
}

/// Encode one message as a length-prefixed frame: u32-LE body length
/// followed by the postcard body.
///
/// Panics only if the message cannot be encoded or exceeds
/// [`MAX_FRAME_BYTES`]; both indicate a local programming error, since the
/// cap bounds every message this crate can legally emit.
pub fn encode_frame(msg: &Message) -> Vec<u8> {
    framing::encode(msg)
}

/// Owned credential frame. Drop wipes this encoder's sole allocation; this is
/// not a claim about caller/GTK/decoded/kernel copies or generic encode_frame.
pub struct SensitiveFrame(Vec<u8>);
impl SensitiveFrame {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
    fn wipe(&mut self) {
        wipe_auth_bytes(&mut self.0);
    }
}
impl Drop for SensitiveFrame {
    fn drop(&mut self) {
        self.wipe();
    }
}
impl std::fmt::Debug for SensitiveFrame {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("SensitiveFrame(<redacted>)")
    }
}
struct OwnedUnlock(Message);
impl OwnedUnlock {
    fn wipe(&mut self) {
        if let Message::Command {
            kind:
                CommandKind::Unlock { password }
                | CommandKind::AnswerQuery {
                    answer: password, ..
                },
            ..
        } = &mut self.0
        {
            // SAFETY: exclusively owned string bytes become valid UTF-8 NULs.
            unsafe {
                wipe_auth_bytes(password.0.as_mut_vec());
            }
        }
    }
    /// One wiped buffer sized from the secret: no growth scratch or copy.
    fn encode(&self, secret: &Secret) -> Result<SensitiveFrame, ControlError> {
        if secret.0.len() > MAX_FRAME_BYTES {
            return Err(ControlError::Unexpected(
                "authentication frame exceeds bound".into(),
            ));
        }
        let cap = secret.0.len().saturating_add(64).min(MAX_FRAME_BYTES);
        let mut frame = SensitiveFrame(vec![0u8; cap + 4]);
        let used = postcard::to_slice(&self.0, &mut frame.0[4..])
            .map_err(|_| ControlError::Unexpected("authentication frame encoding refused".into()))?
            .len();
        frame.0[..4].copy_from_slice(&(used as u32).to_le_bytes());
        frame.0.truncate(used + 4);
        Ok(frame)
    }
}
impl Drop for OwnedUnlock {
    fn drop(&mut self) {
        self.wipe();
    }
}
fn wipe_auth_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
}
/// Encode the unchanged Unlock wire shape with one wiped buffer, no growth
/// scratch or copied frame. Ownership includes input on errors/early denial.
pub fn encode_unlock_frame(id: u64, password: Secret) -> Result<SensitiveFrame, ControlError> {
    let message = OwnedUnlock(Message::Command {
        id,
        kind: CommandKind::Unlock { password },
    });
    let Message::Command {
        kind: CommandKind::Unlock { password },
        ..
    } = &message.0
    else {
        unreachable!()
    };
    message.encode(password)
}

/// Encode an `AnswerQuery` with the same single wiped buffer as
/// [`encode_unlock_frame`]; the owned answer is wiped on every path.
pub fn encode_answer_frame(
    id: u64,
    service: AuthService,
    sequence: u32,
    answer: Secret,
) -> Result<SensitiveFrame, ControlError> {
    let message = OwnedUnlock(Message::Command {
        id,
        kind: CommandKind::AnswerQuery {
            service,
            sequence,
            answer,
        },
    });
    let Message::Command {
        kind: CommandKind::AnswerQuery { answer, .. },
        ..
    } = &message.0
    else {
        unreachable!()
    };
    message.encode(answer)
}

/// Decode one length-prefixed frame into a message.
///
/// Checks run in wire order: prefix present, declared length within
/// [`MAX_FRAME_BYTES`] (before any postcard work), body complete, body
/// well-formed with no trailing bytes, titles within [`MAX_TITLE_LEN`],
/// and `Hello` major matching [`CURRENT_VERSION`].major.
pub fn decode_frame(bytes: &[u8]) -> Result<Message, DecodeError> {
    let msg: Message = framing::decode(bytes)?;
    validate_titles(&msg)?;
    if let Message::Hello { version } = &msg {
        if version.major != CURRENT_VERSION.major {
            return Err(DecodeError::IncompatibleVersion {
                got: *version,
                current: CURRENT_VERSION,
            });
        }
    }
    Ok(msg)
}

/// A window's rectangle as sent to the shell: each side 1 to
/// [`MAX_CLOSE_DIALOG_SIDE`], its far corner within `i32`.
fn check_window_rect(x: i32, y: i32, width: i32, height: i32) -> Result<(), DecodeError> {
    let side = 1..=MAX_CLOSE_DIALOG_SIDE;
    if side.contains(&width)
        && side.contains(&height)
        && x.checked_add(width).is_some()
        && y.checked_add(height).is_some()
    {
        return Ok(());
    }
    Err(DecodeError::Malformed(
        postcard::Error::DeserializeBadEncoding,
    ))
}

/// Reject messages carrying titles over [`MAX_TITLE_LEN`] bytes.
fn validate_titles(msg: &Message) -> Result<(), DecodeError> {
    fn check_len(len: usize) -> Result<(), DecodeError> {
        if len > MAX_PAD_FEATURES {
            return Err(DecodeError::CollectionTooLong {
                len,
                max: MAX_PAD_FEATURES,
            });
        }
        Ok(())
    }
    fn check_pad_labels(labels: &PadOsdLabels) -> Result<(), DecodeError> {
        for len in [
            labels.buttons.len(),
            labels.rings.len(),
            labels.strips.len(),
            labels.ring_modes.len(),
            labels.strip_modes.len(),
        ] {
            check_len(len)?;
        }
        let texts = labels
            .buttons
            .iter()
            .filter_map(|b| b.label.as_deref())
            .chain(
                labels
                    .rings
                    .iter()
                    .chain(&labels.strips)
                    .flatten()
                    .flatten()
                    .map(String::as_str),
            );
        for text in texts {
            check_title(text)?;
        }
        Ok(())
    }
    fn check_title(title: &str) -> Result<(), DecodeError> {
        if title.len() > MAX_TITLE_LEN {
            return Err(DecodeError::TitleTooLong {
                len: title.len(),
                max: MAX_TITLE_LEN,
            });
        }
        Ok(())
    }

    fn check_window(w: &WindowInfo) -> Result<(), DecodeError> {
        check_title(&w.title)
    }

    match msg {
        Message::Snapshot { windows, .. } => {
            for w in windows {
                check_window(w)?;
            }
        }
        Message::Changes { ops, .. } => {
            for op in ops {
                if let StateOp::WindowOpened(w) = op {
                    check_window(w)?;
                }
            }
        }
        Message::Command {
            kind: CommandKind::SetInputSettings(settings),
            ..
        } => {
            check_title(&settings.xkb_layout)?;
            check_title(&settings.xkb_variant)?;
            check_title(&settings.xkb_options)?;
            check_title(&settings.xkb_model)?;
            check_title(&settings.cursor_theme)?;
            check_title(&settings.locate_pointer_key)?;
        }
        Message::Command {
            kind: CommandKind::SetWindowIconGeometries { geometries },
            ..
        } if geometries.len() > MAX_WINDOW_ICON_GEOMETRIES
            || geometries.iter().any(|g| {
                g.width <= 0
                    || g.height <= 0
                    || g.width > 16384
                    || g.height > 16384
                    || g.x.checked_add(g.width).is_none()
                    || g.y.checked_add(g.height).is_none()
            }) =>
        {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::Command {
            kind: CommandKind::SetClipboardHistoryClients { allowed, denied },
            ..
        } => {
            for list in [allowed, denied] {
                if list.len() > MAX_CLIP_CLIENTS {
                    return Err(DecodeError::CollectionTooLong {
                        len: list.len(),
                        max: MAX_CLIP_CLIENTS,
                    });
                }
                for app_id in list {
                    check_title(app_id)?;
                }
            }
        }
        Message::Command {
            kind: CommandKind::SetBlurWindows { apps, except, .. },
            ..
        } => {
            for list in [apps, except] {
                if list.len() > MAX_BLUR_APPS {
                    return Err(DecodeError::CollectionTooLong {
                        len: list.len(),
                        max: MAX_BLUR_APPS,
                    });
                }
                for name in list {
                    check_title(name)?;
                }
            }
        }
        Message::Command {
            kind: CommandKind::SetSwitcherThumbnails { thumbnails },
            ..
        } if thumbnails.len() > MAX_SWITCHER_THUMBNAILS => {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::Command {
            kind: CommandKind::SetSwitcherKeys { keys },
            ..
        } if keys.len() > MAX_SWITCHER_KEYS => {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::Command {
            kind:
                CommandKind::OskInput {
                    input: OskInput::Commit { text, modifiers },
                },
            ..
        } if text.len() > MAX_OSK_TEXT || modifiers.len() > MAX_OSK_MODIFIERS => {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::Command {
            kind: CommandKind::SetAccelerators { accelerators },
            ..
        } if accelerators.len() > MAX_ACCELERATORS => {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::Command {
            kind: CommandKind::AnswerQuery { answer, .. },
            ..
        } if answer.0.len() > MAX_AUTH_TEXT_LEN => {
            return Err(DecodeError::TitleTooLong {
                len: answer.0.len(),
                max: MAX_AUTH_TEXT_LEN,
            });
        }
        Message::AuthEvent {
            event: AuthEvent::ChoiceQuery {
                prompt, choices, ..
            },
            ..
        } if !auth_choices_valid(prompt, choices) => {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::AuthEvent {
            event:
                AuthEvent::WebLogin {
                    button,
                    message,
                    url,
                    code,
                    ..
                },
            ..
        } if !web_login_valid(button.as_deref(), message, url, code.as_deref()) => {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::AuthEvent {
            event:
                AuthEvent::Passkey {
                    key_connected,
                    init_instruction,
                    pin_prompt,
                    touch_instruction,
                    ..
                },
            ..
        } if !passkey_valid(
            *key_connected,
            init_instruction,
            pin_prompt,
            touch_instruction,
        ) =>
        {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::AuthEvent {
            event: AuthEvent::SssdSmartcard { certificates },
            ..
        } if !sssd_smartcard_valid(certificates) => {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::AuthEvent { event, .. } => {
            let text = match event {
                AuthEvent::Passkey { pin_prompt, .. } => pin_prompt.as_str(),
                AuthEvent::WebLogin { message, .. } => message.as_str(),
                AuthEvent::ChoiceQuery { prompt, .. } => prompt.as_str(),
                AuthEvent::Info { text } | AuthEvent::Problem { text } => text.as_str(),
                AuthEvent::Query { question, .. } => question.as_str(),
                AuthEvent::FingerprintScan { .. }
                | AuthEvent::Unavailable
                | AuthEvent::SssdSmartcard { .. } => "",
            };
            if text.len() > MAX_AUTH_TEXT_LEN {
                return Err(DecodeError::TitleTooLong {
                    len: text.len(),
                    max: MAX_AUTH_TEXT_LEN,
                });
            }
        }
        Message::Command {
            kind: CommandKind::SetAcceleratorGrabs { grabs },
            ..
        } if grabs.len() > MAX_ACCELERATORS
            || grabs.iter().any(|g| g.flags & !SUPPORTED_GRAB_FLAGS != 0) =>
        {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::Command {
            kind:
                CommandKind::RequestPadOsd {
                    target: PadOsdTarget::DeviceNode(node),
                    ..
                },
            ..
        } => check_title(node)?,
        Message::Command {
            kind:
                CommandKind::ClipboardHistory {
                    action: ClipboardHistoryAction::Edit { text, .. },
                },
            ..
        } if text.len() > MAX_CLIP_EDIT => {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::Hello { .. }
        | Message::AcceleratorActivated { .. }
        | Message::AcceleratorDeactivated { .. }
        | Message::ConfirmDisplayChange { .. }
        | Message::WindowMenu { .. }
        | Message::WorkspacePopup { .. }
        | Message::PointerOutput { .. }
        | Message::ScreenReader { .. }
        | Message::KeyboardAidToggled { .. }
        | Message::DwellClickType { .. }
        | Message::PointerTimeout { .. }
        | Message::OnScreenKeyboard { .. }
        | Message::HideInputPanel
        | Message::OskAutoShift { .. }
        | Message::WindowNearPanel { .. }
        | Message::WindowAttention { .. }
        | Message::OverviewWindowDrag { .. }
        | Message::ShortcutConsent { .. }
        | Message::Command { .. }
        | Message::CommandResult { .. }
        | Message::Error { .. }
        | Message::Overview { .. }
        | Message::Switcher { .. }
        | Message::Outputs { .. }
        | Message::OverviewPreviews { .. } => {}
        // Bounded native authority: at most 64 lit outputs, short names.
        Message::NativeOutputInventory { outputs } => {
            if outputs.len() > 64 {
                return Err(DecodeError::CollectionTooLong {
                    len: outputs.len(),
                    max: 64,
                });
            }
            for output in outputs {
                check_title(&output.name)?;
                check_title(&output.connector_sysfs)?;
            }
        }
        Message::DockOverlap { output, .. } | Message::DockPressure { output } => {
            check_title(output)?
        }
        Message::StripLayout { layout } => {
            if layout.as_ref().is_some_and(|layout| !layout.is_valid()) {
                return Err(DecodeError::Malformed(
                    postcard::Error::DeserializeBadEncoding,
                ));
            }
        }
        Message::ClipboardHistory { current, items } => {
            if items.len() > MAX_CLIP_ITEMS {
                return Err(DecodeError::CollectionTooLong {
                    len: items.len(),
                    max: MAX_CLIP_ITEMS,
                });
            }
            if current.iter().chain(items).any(|item| {
                item.preview.len() > MAX_CLIP_PREVIEW
                    || item
                        .thumbnail
                        .as_ref()
                        .is_some_and(|thumb| !thumb.is_valid())
            }) {
                return Err(DecodeError::Malformed(
                    postcard::Error::DeserializeBadEncoding,
                ));
            }
        }
        Message::ClipboardRevealed { text, .. } => {
            if text.0.len() > MAX_CLIP_REVEAL {
                return Err(DecodeError::Malformed(
                    postcard::Error::DeserializeBadEncoding,
                ));
            }
        }
        // Names and values share the title bound: short by nature.
        Message::Environment { vars } => {
            for (name, value) in vars {
                check_title(name)?;
                check_title(value)?;
            }
        }
        Message::ShowOsd {
            connector,
            icon,
            label,
        } => {
            check_title(icon)?;
            check_title(label)?;
            if let Some(connector) = connector {
                check_title(connector)?;
            }
        }
        Message::ShowPadOsd(osd) => {
            check_title(&osd.name)?;
            check_title(&osd.layout_path)?;
            check_title(&osd.settings_path)?;
            if let Some(connector) = &osd.connector {
                check_title(connector)?;
            }
            check_len(osd.group_pads.len())?;
            for pad in &osd.group_pads {
                check_title(&pad.name)?;
            }
            check_pad_labels(&osd.labels)?;
        }
        Message::PadOsdLabels { labels, .. } => check_pad_labels(labels)?,
        Message::PadOsdInput { .. }
        | Message::ClosePadOsd { .. }
        | Message::SeatTouchMode { .. } => {}
        Message::WorkspaceProgress {
            position,
            duration_us,
        } if *position > MAX_WORKSPACE_PROGRESS || *duration_us > MAX_WORKSPACE_PROGRESS_US => {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::OverviewSwipe { state, settle_us }
            if *state > MAX_OVERVIEW_STATE
                || settle_us.is_some_and(|us| us > MAX_OVERVIEW_SETTLE_US) =>
        {
            return Err(DecodeError::Malformed(
                postcard::Error::DeserializeBadEncoding,
            ));
        }
        Message::WorkspaceProgress { .. } => {}
        Message::OverviewSwipe { .. } => {}
        Message::ShowCloseDialog {
            app_id,
            connector,
            x,
            y,
            width,
            height,
            ..
        } => {
            for text in [app_id, connector].into_iter().flatten() {
                check_title(text)?;
            }
            check_window_rect(*x, *y, *width, *height)?;
        }
        Message::HideCloseDialog { .. } | Message::LockScreenShown { .. } => {}
        Message::RemoteAccess { handles } => {
            if handles.len() > MAX_REMOTE_ACCESS_HANDLES {
                return Err(DecodeError::CollectionTooLong {
                    len: handles.len(),
                    max: MAX_REMOTE_ACCESS_HANDLES,
                });
            }
            for handle in handles {
                check_title(&handle.owner_name)?;
                if handle.targets.len() > MAX_REMOTE_ACCESS_TARGETS {
                    return Err(DecodeError::CollectionTooLong {
                        len: handle.targets.len(),
                        max: MAX_REMOTE_ACCESS_TARGETS,
                    });
                }
                for target in &handle.targets {
                    if let RemoteAccessTarget::Monitor { connector } = target {
                        check_title(connector)?;
                    }
                }
            }
        }
        Message::OskGesture {
            phase: OskGesturePhase::Progress { distance },
        } if !distance.is_finite() => {
            return Err(DecodeError::Malformed(postcard::Error::SerdeDeCustom));
        }
        Message::OskGesture { .. } => {}
        Message::MonitorSwitch { .. } => {}
        Message::ClipboardConsent {
            request: Some((_, app_id)),
        } => check_title(app_id)?,
        Message::ClipboardConsent { request: None } => {}
        Message::StripView { view } => {
            if view.is_some_and(|view| !view.is_valid()) {
                return Err(DecodeError::Malformed(
                    postcard::Error::DeserializeBadEncoding,
                ));
            }
        }
        Message::InputSourceChanged { .. } => {}
        Message::WindowSandboxes { windows } => {
            if windows.len() > MAX_SANDBOXED_WINDOWS {
                return Err(DecodeError::CollectionTooLong {
                    len: windows.len(),
                    max: MAX_SANDBOXED_WINDOWS,
                });
            }
            for (_, app_id) in windows {
                check_title(app_id)?;
            }
        }
        Message::ResizePopup { popup: Some(popup) } => {
            if let Some(connector) = &popup.connector {
                check_title(connector)?;
            }
            check_window_rect(popup.x, popup.y, popup.width, popup.height)?;
            if popup.columns < 0 || popup.rows < 0 {
                return Err(DecodeError::Malformed(
                    postcard::Error::DeserializeBadEncoding,
                ));
            }
        }
        Message::ResizePopup { popup: None } => {}
        Message::StripMinimap { map } => {
            if map.as_ref().is_some_and(|map| !map.is_valid()) {
                return Err(DecodeError::Malformed(
                    postcard::Error::DeserializeBadEncoding,
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_window(id: WindowId) -> WindowInfo {
        WindowInfo {
            on_all_workspaces: false,
            icon: None,
            id,
            title: format!("Terminal {id}"),
            app_id: Some("org.example.Terminal".to_owned()),
            workspace: 1,
            focused: id == 7,
            activation_token: format!("token-{id}"),
        }
    }

    fn sample_workspace(id: WorkspaceId) -> WorkspaceInfo {
        WorkspaceInfo {
            id,
            name: Some(format!("ws{id}")),
            active: id == 1,
        }
    }

    #[test]
    fn native_inventory_is_appended_and_bounds_authority_collection() {
        let legacy = Message::Outputs {
            outputs: vec![OutputInfo {
                name: "n".into(),
                width: 1,
                height: 1,
                primary: true,
            }],
        };
        // Existing Outputs index8 and unchanged positional OutputInfo body.
        assert_eq!(&encode_frame(&legacy)[4..], &[8, 1, 1, b'n', 2, 2, 1]);
        let owner = NativeOutputInfo {
            name: "eDP-1".into(),
            drm_device: 226,
            connector_id: 39,
            connector_sysfs: "/sys/owned/connector".into(),
            connector_device: 1,
            connector_inode: 2,
        };
        roundtrip(&Message::NativeOutputInventory {
            outputs: vec![owner.clone()],
        });
        assert!(matches!(
            decode_frame(&encode_frame(&Message::NativeOutputInventory {
                outputs: vec![owner; 65]
            })),
            Err(DecodeError::CollectionTooLong { len: 65, max: 64 })
        ));
    }

    fn sample_token() -> ActivationToken {
        ActivationToken::new("opaque-token-123".to_owned())
    }

    fn roundtrip(msg: &Message) {
        let frame = encode_frame(msg);
        let back = decode_frame(&frame).expect("roundtrip must decode");
        assert_eq!(&back, msg);
    }

    #[test]
    fn boxed_input_settings_preserve_inline_positional_wire_and_strict_decode() {
        // The old inline SetInputSettings is variant7. Box serializes
        // transparently; allocation changes must not change protocol0.34.
        struct InlineSettings<'a>(&'a InputSettings);
        impl Serialize for InlineSettings<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_newtype_variant("CommandKind", 7, "SetInputSettings", self.0)
            }
        }
        struct InlineCommand<'a>(&'a InputSettings);
        impl Serialize for InlineCommand<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                use serde::ser::SerializeStructVariant;
                let mut command =
                    serializer.serialize_struct_variant("Message", 3, "Command", 2)?;
                command.serialize_field("id", &42u64)?;
                command.serialize_field("kind", &InlineSettings(self.0))?;
                command.end()
            }
        }
        let settings = InputSettings {
            xkb_layout: "de".into(),
            keyboard_aids: KeyboardAids {
                sticky: true,
                toggle_beep: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let kind = CommandKind::SetInputSettings(Box::new(settings.clone()));
        let mut old = vec![0; MAX_FRAME_BYTES];
        let mut new = vec![0; MAX_FRAME_BYTES];
        assert_eq!(
            postcard::to_slice(&InlineSettings(&settings), &mut old).unwrap(),
            postcard::to_slice(&kind, &mut new).unwrap()
        );
        let message = Message::Command { id: 42, kind };
        let legacy_body = postcard::to_slice(&InlineCommand(&settings), &mut old).unwrap();
        let mut legacy_frame = (legacy_body.len() as u32).to_le_bytes().to_vec();
        legacy_frame.extend_from_slice(legacy_body);
        assert_eq!(encode_frame(&message), legacy_frame);
        assert_eq!(decode_frame(&legacy_frame).unwrap(), message);
        roundtrip(&message);
        let mut trailing = legacy_frame;
        trailing.push(0);
        let length = (trailing.len() - 4) as u32;
        trailing[..4].copy_from_slice(&length.to_le_bytes());
        assert!(matches!(
            decode_frame(&trailing),
            Err(DecodeError::Malformed(_))
        ));
    }

    #[test]
    fn combined_bell_and_modal_preferences_survive_positional_wire() {
        for attach in [false, true] {
            roundtrip(&Message::Command {
                id: 1,
                kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                    attach_modal_dialogs: attach,
                    bell: BellPolicy {
                        audible: false,
                        visual: true,
                        frame_flash: true,
                        event_sounds: false,
                        theme: "custom".into(),
                    },
                    ..Default::default()
                })),
            });
        }
    }

    #[test]
    fn multitasking_preferences_survive_positional_wire() {
        for fixed_count in [1, 4, 36] {
            for enabled in [false, true] {
                roundtrip(&Message::Command {
                    id: 90,
                    kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                        workspace_policy: WorkspacePolicy {
                            dynamic: enabled,
                            fixed_count,
                            only_on_primary: !enabled,
                            edge_tiling: enabled,
                            corner_tiling: !enabled,
                            capture_exclusion: enabled,
                        },
                        ..Default::default()
                    })),
                });
            }
        }
        assert!(!WorkspacePolicy::default().corner_tiling);
        assert!(!WorkspacePolicy::default().capture_exclusion);
    }

    #[test]
    fn all_workspace_window_state_survives_delta_wire() {
        for enabled in [false, true] {
            let mut window = sample_window(7);
            window.on_all_workspaces = enabled;
            roundtrip(&Message::Changes {
                from_revision: 1,
                to_revision: 2,
                ops: vec![StateOp::WindowOpened(window)],
            });
        }
    }

    #[test]
    fn attach_modal_dialogs_survives_positional_control_wire() {
        for enabled in [true, false] {
            let settings = InputSettings {
                attach_modal_dialogs: enabled,
                ..Default::default()
            };
            let mut buffer = [0u8; 256];
            let body = postcard::to_slice(&settings, &mut buffer).unwrap();
            let decoded: InputSettings = postcard::from_bytes(body).unwrap();
            assert_eq!(decoded, settings);
        }
        assert!(InputSettings::default().attach_modal_dialogs);
    }

    #[test]
    fn center_new_windows_survives_positional_control_wire() {
        for enabled in [true, false] {
            let settings = InputSettings {
                center_new_windows: enabled,
                ..Default::default()
            };
            let mut buffer = [0u8; 512];
            let body = postcard::to_slice(&settings, &mut buffer).unwrap();
            let decoded: InputSettings = postcard::from_bytes(body).unwrap();
            assert_eq!(decoded.center_new_windows, enabled);
            assert_eq!(decoded, settings);
        }
        assert!(InputSettings::default().center_new_windows);
    }

    /// mutter 51 `prefs.c:380,423`: `auto-maximize` defaults on and
    /// `overlay-key` to `Super`; both survive the positional wire, and the
    /// startup-sequence command round-trips.
    #[test]
    fn auto_maximize_overlay_key_and_startup_sequence_survive_the_wire() {
        let defaults = InputSettings::default();
        assert!(defaults.auto_maximize);
        assert_eq!(defaults.overlay_key, "Super");
        for (auto_maximize, overlay_key) in [(false, "Super_R"), (true, "")] {
            let settings = InputSettings {
                auto_maximize,
                overlay_key: overlay_key.into(),
                ..Default::default()
            };
            let mut buffer = [0u8; 512];
            let body = postcard::to_slice(&settings, &mut buffer).unwrap();
            let decoded: InputSettings = postcard::from_bytes(body).unwrap();
            assert_eq!(decoded, settings);
        }
        let kind = CommandKind::BeginStartupSequence {
            app_id: "org.gnome.TextEditor".into(),
            wm_class: Some("gnome-text-editor".into()),
        };
        let mut buffer = [0u8; 256];
        let body = postcard::to_slice(&kind, &mut buffer).unwrap();
        assert_eq!(postcard::from_bytes::<CommandKind>(body).unwrap(), kind);
    }

    #[test]
    fn custom_accel_curves_and_dwt_timeout_survive_positional_control_wire() {
        let curve = |step: f64, speeds: &[f64]| CustomAccelCurve {
            step,
            speeds: speeds.to_vec(),
        };
        let settings = InputSettings {
            custom_accel: CustomAccelConfigs {
                mouse: curve(0.5, &[0.0, 0.25, 1.5]),
                touchpad: curve(2.0, &[0.0, 3.0]),
                trackball: curve(0.0, &[]),
                pointing_stick: curve(f64::NAN, &[1.0, f64::INFINITY]),
            },
            disable_while_typing_timeout_ms: 1700,
            ..Default::default()
        };
        let mut buffer = [0u8; 1024];
        let body = postcard::to_slice(&settings, &mut buffer).unwrap();
        let decoded: InputSettings = postcard::from_bytes(body).unwrap();
        assert_eq!(decoded, settings);
        assert_eq!(decoded.disable_while_typing_timeout_ms, 1700);
        assert_ne!(
            decoded.custom_accel.mouse,
            curve(0.5, &[0.0, 0.25, 1.25]),
            "every speed takes part in equality"
        );
        // GNOME 51's defaults.
        let defaults = InputSettings::default();
        assert_eq!(defaults.disable_while_typing_timeout_ms, 500);
        assert_eq!(defaults.custom_accel.touchpad, curve(1.0, &[0.0, 1.0]));
    }

    #[test]
    fn custom_accel_falls_back_like_mutter_51() {
        let curve = |step: f64, speeds: &[f64]| CustomAccelCurve {
            step,
            speeds: speeds.to_vec(),
        };
        let fallback = curve(1.0, &[0.0, 1.0]);
        // `pointer-step` must be above zero and `pointer-speeds` needs two points.
        for invalid in [
            curve(0.0, &[0.0, 1.0, 2.0]),
            curve(-1.0, &[0.0, 1.0]),
            curve(0.5, &[3.0]),
            curve(0.0, &[]),
        ] {
            assert_eq!(invalid.or_mutter_fallback(), fallback, "{invalid:?}");
        }
        // Anything else is passed through for libinput to judge.
        for valid in [curve(0.5, &[0.0, 0.5]), curve(f64::NAN, &[0.0, 1.0])] {
            assert_eq!(valid.or_mutter_fallback(), valid);
        }
    }
    #[test]
    fn secrets_never_reach_debug_output() {
        let kind = CommandKind::Unlock {
            password: Secret("hunter2".into()),
        };
        let shown = format!("{kind:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("redacted"));
    }

    #[test]
    fn current_version_is_0_105() {
        assert_eq!(CURRENT_VERSION, ProtocolVersion::new(0, 105));
        // A 0.104 shell still negotiates; a newer minor does not.
        assert!(ProtocolVersion::new(0, 104).is_compatible_with(&CURRENT_VERSION));
        assert!(!ProtocolVersion::new(0, 106).is_compatible_with(&CURRENT_VERSION));
    }

    #[test]
    fn input_source_by_index_is_appended_and_round_trips() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 512];
        // 0.96 sits after 0.95's command and 0.94's message.
        let parental = CommandKind::SetParentalLock { locked: true };
        let last = tag(postcard::to_slice(&parental, &mut buffer).unwrap());
        let set = CommandKind::SetInputSource { index: 2 };
        let bytes = postcard::to_slice(&set, &mut buffer).unwrap();
        assert_eq!(bytes, [last + 1, 2]);
        let strip = Message::StripView { view: None };
        let last = tag(postcard::to_slice(&strip, &mut buffer).unwrap());
        let changed = Message::InputSourceChanged { index: 1 };
        let bytes = postcard::to_slice(&changed, &mut buffer).unwrap();
        assert_eq!(bytes, [last + 1, 1]);
        for message in [changed, Message::Command { id: 7, kind: set }] {
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
    }

    #[test]
    fn color_filter_reads_tuna_keys_and_defaults_off() {
        assert_eq!(InputSettings::default().color_filter, ColorFilter::None);
        for filter in ColorFilter::ALL {
            assert_eq!(
                ColorFilter::from_gsettings(false, filter.nick()),
                ColorFilter::None
            );
            assert_eq!(ColorFilter::from_gsettings(true, filter.nick()), filter);
        }
        assert_eq!(
            ColorFilter::from_gsettings(true, "bogus"),
            ColorFilter::None
        );
        let settings = InputSettings {
            color_filter: ColorFilter::TritanopiaSimulation,
            ..InputSettings::default()
        };
        let mut buffer = [0u8; 4096];
        let bytes = postcard::to_slice(&settings, &mut buffer).unwrap();
        let back: InputSettings = postcard::from_bytes(bytes).unwrap();
        assert_eq!(back, settings);
    }

    #[test]
    fn shake_to_find_defaults_off_and_round_trips() {
        assert!(!InputSettings::default().shake_to_find);
        let settings = InputSettings {
            shake_to_find: true,
            ..InputSettings::default()
        };
        let mut buffer = [0u8; 4096];
        let bytes = postcard::to_slice(&settings, &mut buffer).unwrap();
        let back: InputSettings = postcard::from_bytes(bytes).unwrap();
        assert_eq!(back, settings);
    }

    fn remote_access_handle(targets: Vec<RemoteAccessTarget>) -> RemoteAccessHandle {
        RemoteAccessHandle {
            kind: RemoteAccessKind::ScreenCast,
            id: 4,
            owner: RemoteAccessOwner::Portal,
            owner_name: ":1.42".into(),
            recording: false,
            targets,
        }
    }

    #[test]
    fn remote_access_follows_lock_screen_shown_and_is_bounded() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 512];
        let lock = tag(
            postcard::to_slice(&Message::LockScreenShown { shown: true }, &mut buffer).unwrap(),
        );
        let message = Message::RemoteAccess {
            handles: vec![
                remote_access_handle(vec![
                    RemoteAccessTarget::Monitor {
                        connector: "Virtual-1".into(),
                    },
                    RemoteAccessTarget::Window { window: 9 },
                    RemoteAccessTarget::Area {
                        x: 1,
                        y: 2,
                        width: 3,
                        height: 4,
                    },
                ]),
                RemoteAccessHandle {
                    kind: RemoteAccessKind::RemoteDesktop,
                    owner: RemoteAccessOwner::RemoteDesktopDaemon,
                    targets: vec![RemoteAccessTarget::Input],
                    ..remote_access_handle(Vec::new())
                },
            ],
        };
        assert_eq!(
            tag(postcard::to_slice(&message, &mut buffer).unwrap()),
            lock + 1
        );
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        let empty = Message::RemoteAccess {
            handles: Vec::new(),
        };
        assert_eq!(decode_frame(&encode_frame(&empty)).unwrap(), empty);
        let too_many = Message::RemoteAccess {
            handles: vec![remote_access_handle(Vec::new()); MAX_REMOTE_ACCESS_HANDLES + 1],
        };
        assert!(matches!(
            decode_frame(&encode_frame(&too_many)),
            Err(DecodeError::CollectionTooLong { .. })
        ));
        let streams = Message::RemoteAccess {
            handles: vec![remote_access_handle(vec![
                RemoteAccessTarget::Input;
                MAX_REMOTE_ACCESS_TARGETS + 1
            ])],
        };
        assert!(matches!(
            decode_frame(&encode_frame(&streams)),
            Err(DecodeError::CollectionTooLong { .. })
        ));
        for long in [
            RemoteAccessHandle {
                owner_name: "n".repeat(MAX_TITLE_LEN + 1),
                ..remote_access_handle(Vec::new())
            },
            remote_access_handle(vec![RemoteAccessTarget::Monitor {
                connector: "c".repeat(MAX_TITLE_LEN + 1),
            }]),
        ] {
            let message = Message::RemoteAccess {
                handles: vec![long],
            };
            assert!(matches!(
                decode_frame(&encode_frame(&message)),
                Err(DecodeError::TitleTooLong { .. })
            ));
        }
    }

    #[test]
    fn stop_remote_access_follows_begin_startup_sequence() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 64];
        let respond = tag(postcard::to_slice(
            &CommandKind::RespondCloseDialog {
                window: 3,
                response: CloseDialogResponse::Wait,
            },
            &mut buffer,
        )
        .unwrap());
        let declare = tag(postcard::to_slice(
            &CommandKind::DeclareBusName {
                unique_name: ":1.2".into(),
            },
            &mut buffer,
        )
        .unwrap());
        assert_eq!(declare, respond + 1);
        let startup = tag(postcard::to_slice(
            &CommandKind::BeginStartupSequence {
                app_id: "org.gnome.TextEditor".into(),
                wm_class: None,
            },
            &mut buffer,
        )
        .unwrap());
        assert_eq!(startup, declare + 1);
        for kind in [
            RemoteAccessKind::ScreenCast,
            RemoteAccessKind::RemoteDesktop,
            RemoteAccessKind::InputCapture,
        ] {
            let stop = CommandKind::StopRemoteAccess { kind, id: 12 };
            assert_eq!(
                tag(postcard::to_slice(&stop, &mut buffer).unwrap()),
                startup + 1
            );
            let command = Message::Command { id: 5, kind: stop };
            assert_eq!(decode_frame(&encode_frame(&command)).unwrap(), command);
        }
    }

    #[test]
    fn pointer_acceleration_nicks_and_wire_roundtrip() {
        for (nick, profile) in [
            ("default", PointerAccelProfile::Default),
            ("flat", PointerAccelProfile::Flat),
            ("adaptive", PointerAccelProfile::Adaptive),
            ("custom", PointerAccelProfile::Custom),
            ("unknown", PointerAccelProfile::Default),
        ] {
            assert_eq!(PointerAccelProfile::from_gsettings(nick), profile);
            roundtrip(&Message::Command {
                id: 1,
                kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                    mouse_accel_profile: profile,
                    touchpad: TouchpadSettings {
                        accel_profile: profile,
                        ..TouchpadSettings::default()
                    },
                    trackball: TrackballSettings {
                        accel_profile: profile,
                        ..TrackballSettings::default()
                    },
                    pointing_stick: PointingStickSettings {
                        accel_profile: profile,
                        ..PointingStickSettings::default()
                    },
                    ..InputSettings::default()
                })),
            });
        }
    }

    #[test]
    fn device_setting_nicks_follow_gsettings_desktop_schemas_51() {
        // gdesktop-enums.h 51.0 nicks; unknown values keep the schema default.
        assert_eq!(SendEvents::from_gsettings("enabled"), SendEvents::Enabled);
        assert_eq!(SendEvents::from_gsettings("disabled"), SendEvents::Disabled);
        assert_eq!(
            SendEvents::from_gsettings("disabled-on-external-mouse"),
            SendEvents::DisabledOnExternalMouse
        );
        assert_eq!(SendEvents::from_gsettings("bogus"), SendEvents::Enabled);
        for (nick, method) in [
            ("default", TouchpadClickMethod::Default),
            ("none", TouchpadClickMethod::None),
            ("areas", TouchpadClickMethod::Areas),
            ("fingers", TouchpadClickMethod::Fingers),
            ("bogus", TouchpadClickMethod::Fingers),
        ] {
            assert_eq!(TouchpadClickMethod::from_gsettings(nick), method);
        }
        for (nick, map) in [
            ("default", TapButtonMap::Default),
            ("lrm", TapButtonMap::Lrm),
            ("lmr", TapButtonMap::Lmr),
            ("bogus", TapButtonMap::Default),
        ] {
            assert_eq!(TapButtonMap::from_gsettings(nick), map);
        }
        for (nick, method) in [
            ("default", PointingStickScrollMethod::Default),
            ("none", PointingStickScrollMethod::None),
            ("on-button-down", PointingStickScrollMethod::OnButtonDown),
            ("bogus", PointingStickScrollMethod::Default),
        ] {
            assert_eq!(PointingStickScrollMethod::from_gsettings(nick), method);
        }
    }

    #[test]
    fn device_settings_default_to_gnome_51_and_survive_the_positional_wire() {
        let defaults = InputSettings::default();
        assert_eq!(
            defaults.touchpad,
            TouchpadSettings {
                send_events: SendEvents::Enabled,
                click_method: TouchpadClickMethod::Fingers,
                edge_scrolling: false,
                two_finger_scrolling: true,
                tap_and_drag: true,
                tap_and_drag_lock: false,
                tap_button_map: TapButtonMap::Default,
                middle_click_emulation: false,
                accel_profile: PointerAccelProfile::Default,
            }
        );
        assert_eq!(
            defaults.mouse,
            MouseSettings {
                middle_click_emulation: false,
                scroll_wheel_emulation: ScrollWheelEmulation {
                    button: 0,
                    lock: false
                },
            }
        );
        assert_eq!(defaults.trackball, TrackballSettings::default());
        assert_eq!(defaults.pointing_stick, PointingStickSettings::default());
        roundtrip(&Message::Command {
            id: 3,
            kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                touchpad: TouchpadSettings {
                    send_events: SendEvents::DisabledOnExternalMouse,
                    click_method: TouchpadClickMethod::None,
                    edge_scrolling: true,
                    two_finger_scrolling: false,
                    tap_and_drag: false,
                    tap_and_drag_lock: true,
                    tap_button_map: TapButtonMap::Lmr,
                    middle_click_emulation: true,
                    accel_profile: PointerAccelProfile::Flat,
                },
                mouse: MouseSettings {
                    middle_click_emulation: true,
                    scroll_wheel_emulation: ScrollWheelEmulation {
                        button: 2,
                        lock: true,
                    },
                },
                trackball: TrackballSettings {
                    accel_profile: PointerAccelProfile::Adaptive,
                    middle_click_emulation: true,
                    scroll_wheel_emulation: ScrollWheelEmulation {
                        button: 8,
                        lock: false,
                    },
                },
                pointing_stick: PointingStickSettings {
                    speed_milli: -750,
                    accel_profile: PointerAccelProfile::Flat,
                    scroll_method: PointingStickScrollMethod::None,
                },
                ..defaults.clone()
            })),
        });
        // Positional: the four device classes append 19 bytes at their
        // defaults after the 0.39 body, so a 0.39 peer's frame (which ends
        // at `mouse_accel_profile`) is rejected instead of misread.
        let current = encode_frame(&Message::Command {
            id: 3,
            kind: CommandKind::SetInputSettings(Box::new(defaults)),
        });
        let mut old = current[..current.len() - 19].to_vec();
        let body = u32::try_from(old.len() - 4).unwrap();
        old[..4].copy_from_slice(&body.to_le_bytes());
        assert!(decode_frame(&old).is_err());
        assert!(decode_frame(&current).is_ok());
    }

    #[test]
    fn wellbeing_effects_are_atomic_bounded_and_strictly_decoded() {
        for grayscale in [false, true] {
            for fade in [false, true] {
                let msg = Message::Command {
                    id: 71,
                    kind: CommandKind::SetWellbeingEffects { grayscale, fade },
                };
                roundtrip(&msg);
                let mut frame = encode_frame(&msg);
                let n = frame.len();
                frame[n - 1] = 2; // postcard bool accepts only 0/1
                assert!(decode_frame(&frame).is_err());
                let mut frame = encode_frame(&msg);
                frame.push(0);
                let body_len = (frame.len() - 4) as u32;
                frame[..4].copy_from_slice(&body_len.to_le_bytes());
                assert!(
                    decode_frame(&frame).is_err(),
                    "trailing fields must not be silently accepted"
                );
            }
        }
    }

    #[test]
    fn dash_icon_targets_roundtrip_and_reject_oversize_invalid_bounds() {
        let icon = WindowIconGeometry {
            window: 4,
            x: -900,
            y: 700,
            width: 64,
            height: 64,
        };
        roundtrip(&Message::Command {
            id: 77,
            kind: CommandKind::SetWindowIconGeometries {
                geometries: vec![icon],
            },
        });
        for geometries in [
            vec![icon; MAX_WINDOW_ICON_GEOMETRIES + 1],
            vec![WindowIconGeometry { width: 0, ..icon }],
            vec![WindowIconGeometry { height: -1, ..icon }],
            vec![WindowIconGeometry {
                width: 16385,
                ..icon
            }],
            vec![WindowIconGeometry {
                height: 16385,
                ..icon
            }],
            vec![WindowIconGeometry {
                x: i32::MAX,
                ..icon
            }],
            vec![WindowIconGeometry {
                y: i32::MAX,
                ..icon
            }],
        ] {
            let bytes = encode_frame(&Message::Command {
                id: 77,
                kind: CommandKind::SetWindowIconGeometries { geometries },
            });
            assert!(decode_frame(&bytes).is_err());
        }
    }

    #[test]
    fn dash_icon_targets_accept_empty_and_maximum_replacements_but_no_trailing_fields() {
        let icon = WindowIconGeometry {
            window: 4,
            x: i32::MIN,
            y: -500,
            width: 16384,
            height: 16384,
        };
        for geometries in [Vec::new(), vec![icon; MAX_WINDOW_ICON_GEOMETRIES]] {
            let message = Message::Command {
                id: 77,
                kind: CommandKind::SetWindowIconGeometries { geometries },
            };
            roundtrip(&message);
            let mut bytes = encode_frame(&message);
            bytes.push(0);
            let size = (bytes.len() - 4) as u32;
            bytes[..4].copy_from_slice(&size.to_le_bytes());
            assert!(decode_frame(&bytes).is_err(), "undeclared postcard fields");
        }
    }

    #[test]
    fn dash_icon_targets_reject_unknown_fields_and_command_variants() {
        use serde::de::value::{Error, MapDeserializer, StrDeserializer};
        let fields = [
            ("window", 4_u64),
            ("x", 10),
            ("y", 20),
            ("width", 64),
            ("height", 64),
        ];
        let valid = MapDeserializer::<_, Error>::new(fields.into_iter());
        assert!(WindowIconGeometry::deserialize(valid).is_ok());
        let invalid =
            MapDeserializer::<_, Error>::new(fields.into_iter().chain([("unexpected", 1)]));
        assert!(WindowIconGeometry::deserialize(invalid).is_err());
        assert!(CommandKind::deserialize(StrDeserializer::<Error>::new(
            "SetUnrecognizedIconGeometries"
        ))
        .is_err());
    }

    #[test]
    fn cursor_settings_survive_the_positional_control_wire() {
        for (theme, size, locate_pointer) in [("Adwaita", 24, false), ("DMZ-White", 48, true)] {
            roundtrip(&Message::Command {
                id: 1,
                kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                    cursor_theme: theme.into(),
                    cursor_size: size,
                    locate_pointer,
                    right_to_left: true,
                    ..InputSettings::default()
                })),
            });
        }
    }

    #[test]
    fn locate_key_defaults_roundtrips_and_bounds() {
        assert_eq!(InputSettings::default().locate_pointer_key, "Control_L");
        for name in ["Control_L", "Control_R", "Super_L", "", "NoSuchKeysym"] {
            roundtrip(&Message::Command {
                id: 1,
                kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                    locate_pointer_key: name.into(),
                    ..InputSettings::default()
                })),
            });
        }
        let frame = encode_frame(&Message::Command {
            id: 1,
            kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                locate_pointer_key: "x".repeat(MAX_TITLE_LEN + 1),
                ..InputSettings::default()
            })),
        });
        assert!(matches!(
            decode_frame(&frame),
            Err(DecodeError::TitleTooLong { .. })
        ));
    }

    #[test]
    fn oversized_cursor_theme_names_are_rejected() {
        let frame = encode_frame(&Message::Command {
            id: 1,
            kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                cursor_theme: "x".repeat(MAX_TITLE_LEN + 1),
                ..InputSettings::default()
            })),
        });
        assert!(matches!(
            decode_frame(&frame),
            Err(DecodeError::TitleTooLong { .. })
        ));
    }

    #[test]
    fn screen_reader_lifecycle_survives_control_wire() {
        for enabled in [false, true] {
            roundtrip(&Message::Command {
                id: 73,
                kind: CommandKind::SetScreenReader { enabled },
            });
        }
        for state in [
            ScreenReaderState::Disabled,
            ScreenReaderState::Starting,
            ScreenReaderState::Active,
            ScreenReaderState::Unavailable,
            ScreenReaderState::Conflict,
        ] {
            roundtrip(&Message::ScreenReader { state });
        }
    }

    #[test]
    fn live_bell_policy_survives_the_positional_control_wire() {
        roundtrip(&Message::Command {
            id: 1,
            kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                bell: BellPolicy {
                    audible: false,
                    visual: true,
                    frame_flash: true,
                    event_sounds: false,
                    theme: "custom".into(),
                },
                ..InputSettings::default()
            })),
        });
    }

    #[test]
    fn shell_text_direction_survives_the_positional_control_wire() {
        for right_to_left in [false, true] {
            roundtrip(&Message::Command {
                id: 1,
                kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                    right_to_left,
                    ..InputSettings::default()
                })),
            });
        }
    }

    #[test]
    fn keyboard_aids_survive_the_positional_control_wire() {
        roundtrip(&Message::Command {
            id: 1,
            kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                keyboard_aids: KeyboardAids {
                    shortcuts: true,
                    sticky: true,
                    sticky_two_key_off: true,
                    slow: true,
                    slow_delay_ms: 450,
                    bounce: true,
                    bounce_delay_ms: 120,
                    mouse: true,
                    mouse_max_speed: 900,
                    ..KeyboardAids::default()
                },
                right_to_left: true,
                ..InputSettings::default()
            })),
        });
        for aid in [KeyboardAid::StickyKeys, KeyboardAid::SlowKeys] {
            for enabled in [false, true] {
                roundtrip(&Message::KeyboardAidToggled { aid, enabled });
            }
        }
    }

    #[test]
    fn pointer_aids_survive_the_positional_control_wire() {
        roundtrip(&Message::Command {
            id: 1,
            kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                pointer_aids: PointerAids {
                    secondary_click: true,
                    secondary_click_ms: 700,
                    dwell_click: true,
                    dwell_ms: 900,
                    dwell_threshold: 4,
                    dwell_gesture: true,
                    gesture_drag: None,
                    ..PointerAids::default()
                },
                keyboard_aids: KeyboardAids {
                    sticky: true,
                    ..KeyboardAids::default()
                },
                ..InputSettings::default()
            })),
        });
        for click in [
            DwellClick::Primary,
            DwellClick::Double,
            DwellClick::Drag,
            DwellClick::Secondary,
        ] {
            roundtrip(&Message::Command {
                id: 2,
                kind: CommandKind::SetDwellClickType { click },
            });
            roundtrip(&Message::DwellClickType { click });
        }
        for kind in [
            PointerTimeoutKind::SecondaryClick,
            PointerTimeoutKind::Dwell,
            PointerTimeoutKind::Gesture,
        ] {
            roundtrip(&Message::PointerTimeout {
                kind,
                duration_ms: Some(1200),
                clicked: false,
                x: 10,
                y: -3,
            });
            roundtrip(&Message::PointerTimeout {
                kind,
                duration_ms: None,
                clicked: true,
                x: 0,
                y: 0,
            });
        }
    }

    #[test]
    fn motion_policy_survives_the_positional_control_wire() {
        for level in [MotionLevel::Full, MotionLevel::FadeOnly, MotionLevel::Off] {
            for slowdown in [0.5, 1.0, 4.0] {
                roundtrip(&Message::Command {
                    id: 1,
                    kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                        motion: MotionPolicy::new(level, slowdown),
                        right_to_left: true,
                        ..InputSettings::default()
                    })),
                });
            }
        }
    }

    #[test]
    fn input_handedness_survives_the_positional_control_wire() {
        for mouse in [false, true] {
            for touchpad in [false, true] {
                roundtrip(&Message::Command {
                    id: 1,
                    kind: CommandKind::SetInputSettings(Box::new(InputSettings {
                        mouse_left_handed: mouse,
                        touchpad_left_handed: touchpad,
                        ..InputSettings::default()
                    })),
                });
            }
        }
    }

    #[test]
    fn version_compat_same_major_minor_not_newer() {
        let ours = ProtocolVersion::CURRENT;
        assert!(ours.is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 0).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 1).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 2).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 3).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 4).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 5).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 6).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 7).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 8).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 9).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 10).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 11).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 12).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 13).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 14).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 15).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 16).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 17).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 18).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 19).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 20).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 21).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 22).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 23).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 24).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 25).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 26).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 27).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 28).is_compatible_with(&ours));
        assert!(ProtocolVersion::new(0, 29).is_compatible_with(&ours));
        assert!(!ProtocolVersion::new(ours.major, ours.minor + 1).is_compatible_with(&ours));
        assert!(!ProtocolVersion::new(1, 4).is_compatible_with(&ours));
        assert!(!ProtocolVersion::new(1, 0).is_compatible_with(&ours));
    }

    #[test]
    fn dynamic_workspaces_end_with_one_empty() {
        assert_eq!(dynamic_workspace_count(None, 0), 1);
        assert_eq!(dynamic_workspace_count(Some(0), 0), 2);
        assert_eq!(dynamic_workspace_count(Some(0), 1), 2);
        assert_eq!(dynamic_workspace_count(Some(2), 0), 4);
    }

    #[test]
    fn roundtrip_environment() {
        roundtrip(&Message::Environment {
            vars: vec![("DISPLAY".to_owned(), ":0".to_owned())],
        });
        roundtrip(&Message::Environment { vars: Vec::new() });
    }

    #[test]
    fn oversize_environment_values_are_rejected() {
        let frame = encode_frame(&Message::Environment {
            vars: vec![("DISPLAY".to_owned(), "x".repeat(MAX_TITLE_LEN + 1))],
        });
        assert!(matches!(
            decode_frame(&frame),
            Err(DecodeError::TitleTooLong { .. })
        ));
    }

    #[test]
    fn roundtrip_switcher() {
        for action in [
            SwitcherAction::Step { forward: true },
            SwitcherAction::Step { forward: false },
            SwitcherAction::Commit,
            SwitcherAction::Cancel,
        ] {
            roundtrip(&Message::Switcher { action });
        }
    }

    #[test]
    fn roundtrip_hello() {
        roundtrip(&Message::Hello {
            version: ProtocolVersion::CURRENT,
        });
    }

    #[test]
    fn roundtrip_snapshot() {
        roundtrip(&Message::Snapshot {
            revision: 42,
            windows: vec![sample_window(7), sample_window(8)],
            workspaces: vec![sample_workspace(1), sample_workspace(2)],
            locked: false,
        });
        // Locked snapshots carry the flag with no window content.
        roundtrip(&Message::Snapshot {
            revision: 43,
            windows: vec![],
            workspaces: vec![sample_workspace(1)],
            locked: true,
        });
    }

    #[test]
    fn roundtrip_changes() {
        roundtrip(&Message::Changes {
            from_revision: 42,
            to_revision: 45,
            ops: vec![
                StateOp::WindowOpened(sample_window(9)),
                StateOp::WindowFocused { id: 9 },
                StateOp::WindowMoved {
                    id: 7,
                    workspace: 2,
                },
                StateOp::WindowClosed { id: 8 },
                StateOp::WorkspaceChanged(sample_workspace(2)),
            ],
        });
    }

    #[test]
    fn roundtrip_command() {
        for kind in [
            CommandKind::ActivateWindow {
                window: 7,
                token: sample_token(),
            },
            CommandKind::FocusWorkspace { workspace: 2 },
            CommandKind::WorkspaceEdge { direction: -1 },
            CommandKind::WorkspaceEdge { direction: 1 },
            CommandKind::ToggleOverview,
            CommandKind::CloseWindow { window: 7 },
            CommandKind::MoveScreenshotPointer { x: 475, y: 399 },
            CommandKind::Lock,
        ] {
            roundtrip(&Message::Command { id: 99, kind });
        }
    }

    #[test]
    fn roundtrip_command_result() {
        roundtrip(&Message::CommandResult {
            id: 99,
            status: CommandStatus::Applied,
        });
        roundtrip(&Message::CommandResult {
            id: 100,
            status: CommandStatus::Denied {
                reason: "stale token".to_owned(),
            },
        });
    }

    #[test]
    fn roundtrip_error() {
        roundtrip(&Message::Error {
            kind: ErrorKind::RevisionGap,
            message: "have 3, need 5; resnapshot".to_owned(),
        });
    }

    #[test]
    fn rejects_oversize_before_decode() {
        // Declared length over the cap with no body at all: must still be
        // Oversize (never Truncated or Malformed), proving the cap runs
        // before postcard decoding.
        let mut bytes = ((MAX_FRAME_BYTES + 1) as u32).to_le_bytes().to_vec();
        assert!(matches!(
            decode_frame(&bytes),
            Err(DecodeError::Oversize { .. })
        ));
        // Garbage body under a huge declared length: still Oversize.
        bytes.extend_from_slice(&[0xFF; 8]);
        assert!(matches!(
            decode_frame(&bytes),
            Err(DecodeError::Oversize { .. })
        ));
    }

    #[test]
    fn rejects_truncated_frames() {
        let frame = encode_frame(&Message::Hello {
            version: ProtocolVersion::CURRENT,
        });
        assert!(frame.len() > 4);
        // Short prefix.
        assert!(matches!(
            decode_frame(&frame[..2]),
            Err(DecodeError::Truncated { .. })
        ));
        // Empty input.
        assert!(matches!(
            decode_frame(&[]),
            Err(DecodeError::Truncated { .. })
        ));
        // Body cut short.
        assert!(matches!(
            decode_frame(&frame[..frame.len() - 1]),
            Err(DecodeError::Truncated { .. })
        ));
    }

    #[test]
    fn rejects_trailing_bytes_as_malformed() {
        let mut frame = encode_frame(&Message::Command {
            id: 1,
            kind: CommandKind::ToggleOverview,
        });
        frame.push(0x00);
        assert!(matches!(
            decode_frame(&frame),
            Err(DecodeError::Malformed(_))
        ));
    }

    #[test]
    fn rejects_stale_major() {
        for version in [ProtocolVersion::new(1, 1), ProtocolVersion::new(9, 0)] {
            let frame = encode_frame(&Message::Hello { version });
            match decode_frame(&frame) {
                Err(DecodeError::IncompatibleVersion { got, current }) => {
                    assert_eq!(got, version);
                    assert_eq!(current, CURRENT_VERSION);
                }
                other => panic!("expected IncompatibleVersion, got {other:?}"),
            }
        }
    }

    #[test]
    fn rejects_overlong_title_at_decode() {
        let mut window = sample_window(7);
        window.title = "x".repeat(MAX_TITLE_LEN + 1);
        let msg = Message::Snapshot {
            revision: 1,
            windows: vec![window],
            workspaces: vec![],
            locked: false,
        };
        let frame = encode_frame(&msg);
        match decode_frame(&frame) {
            Err(DecodeError::TitleTooLong { len, max }) => {
                assert_eq!(len, MAX_TITLE_LEN + 1);
                assert_eq!(max, MAX_TITLE_LEN);
            }
            other => panic!("expected TitleTooLong, got {other:?}"),
        }
    }

    #[test]
    fn accepts_title_at_exact_cap() {
        let mut window = sample_window(7);
        window.title = "x".repeat(MAX_TITLE_LEN);
        let msg = Message::Snapshot {
            revision: 1,
            windows: vec![window],
            workspaces: vec![],
            locked: false,
        };
        roundtrip(&msg);
    }

    #[test]
    fn rejects_overlong_title_in_changes_op() {
        let mut window = sample_window(7);
        window.title = "y".repeat(MAX_TITLE_LEN + 64);
        let msg = Message::Changes {
            from_revision: 1,
            to_revision: 2,
            ops: vec![StateOp::WindowOpened(window)],
        };
        let frame = encode_frame(&msg);
        assert!(matches!(
            decode_frame(&frame),
            Err(DecodeError::TitleTooLong { .. })
        ));
    }

    #[test]
    fn token_debug_is_redacted() {
        let shown = format!("{:?}", sample_token());
        assert!(!shown.contains("opaque-token-123"), "token leaked: {shown}");
    }

    #[test]
    fn control_error_display_io() {
        let err = ControlError::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "connection refused",
        ));
        let shown = format!("{err}");
        assert!(shown.contains("control socket I/O"));
    }

    #[test]
    fn control_error_display_decode() {
        let decode_err = DecodeError::Truncated {
            expected: 100,
            actual: 50,
        };
        let err = ControlError::Decode(decode_err);
        let shown = format!("{err}");
        assert!(shown.contains("control decode"));
    }

    #[test]
    fn control_error_display_would_block() {
        let err = ControlError::WouldBlock;
        let shown = format!("{err}");
        assert!(shown.contains("control socket not ready"));
    }

    #[test]
    fn control_error_display_unexpected() {
        let err = ControlError::Unexpected("out of order".to_owned());
        let shown = format!("{err}");
        assert!(shown.contains("unexpected message or state"));
        assert!(shown.contains("out of order"));
    }

    #[test]
    fn control_error_display_remote() {
        let err = ControlError::Remote {
            kind: ErrorKind::RevisionGap,
            message: "revision 5 needed".to_owned(),
        };
        let shown = format!("{err}");
        assert!(shown.contains("remote error"));
        assert!(shown.contains("revision 5 needed"));
    }

    #[test]
    fn control_error_display_app_constraint() {
        let err = ControlError::AppConstraint("no active window".to_owned());
        let shown = format!("{err}");
        assert!(shown.contains("constraint"));
        assert!(shown.contains("no active window"));
    }

    #[test]
    fn control_error_from_io_error() {
        let io_err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "permission denied");
        let err: ControlError = io_err.into();
        assert!(matches!(err, ControlError::Io(_)));
    }

    #[test]
    fn control_error_from_would_block_error() {
        let io_err = std::io::Error::new(std::io::ErrorKind::WouldBlock, "would block");
        let err: ControlError = io_err.into();
        assert!(matches!(err, ControlError::WouldBlock));
    }

    #[test]
    fn control_error_from_decode_error() {
        let decode_err = DecodeError::Oversize {
            len: 2_000_000,
            max: MAX_FRAME_BYTES,
        };
        let err: ControlError = decode_err.into();
        assert!(matches!(err, ControlError::Decode(_)));
    }

    #[test]
    fn control_error_source_io() {
        use std::error::Error;
        let io_err = std::io::Error::new(std::io::ErrorKind::BrokenPipe, "broken pipe");
        let err = ControlError::Io(io_err);
        assert!(err.source().is_some());
    }

    #[test]
    fn control_error_source_decode() {
        use std::error::Error;
        let decode_err = DecodeError::Malformed(postcard::Error::DeserializeBadEncoding);
        let err = ControlError::Decode(decode_err);
        assert!(err.source().is_some());
    }

    #[test]
    fn control_error_source_other_variants() {
        use std::error::Error;
        let err = ControlError::WouldBlock;
        assert!(err.source().is_none());
        let err = ControlError::Unexpected("test".to_owned());
        assert!(err.source().is_none());
        let err = ControlError::AppConstraint("test".to_owned());
        assert!(err.source().is_none());
    }

    #[test]
    fn activation_token_debug_is_redacted() {
        let token = ActivationToken::new("secret-token-xyz".to_owned());
        let shown = format!("{:?}", token);
        assert!(!shown.contains("secret-token-xyz"), "token leaked: {shown}");
        assert!(shown.contains("redacted"));
    }

    #[test]
    fn activation_token_equality() {
        let token1 = ActivationToken::new("token123".to_owned());
        let token2 = ActivationToken::new("token123".to_owned());
        let token3 = ActivationToken::new("other".to_owned());
        assert_eq!(token1, token2);
        assert_ne!(token1, token3);
    }
}

#[cfg(test)]
mod sensitive_frame_tests {
    use super::*;
    #[test]
    fn dedicated_unlock_encoder_is_legacy_wire_equivalent() {
        for text in [
            String::new(),
            "owned-test-password".into(),
            "語".repeat(4096),
        ] {
            let expected = encode_frame(&Message::Command {
                id: u64::MAX,
                kind: CommandKind::Unlock {
                    password: Secret(text.clone()),
                },
            });
            let frame = encode_unlock_frame(u64::MAX, Secret(text)).unwrap();
            assert_eq!(frame.as_bytes(), expected);
        }
    }
    #[test]
    fn sensitive_frame_and_input_drop_wipe_their_owned_buffers() {
        let mut message = OwnedUnlock(Message::Command {
            id: 1,
            kind: CommandKind::Unlock {
                password: Secret("owned-test-password".into()),
            },
        });
        message.wipe();
        let Message::Command {
            kind: CommandKind::Unlock { password },
            ..
        } = &message.0
        else {
            panic!()
        };
        assert!(password.0.as_bytes().iter().all(|b| *b == 0));
        let mut frame = encode_unlock_frame(1, Secret("owned-test-password".into())).unwrap();
        frame.wipe();
        assert!(frame.as_bytes().iter().all(|b| *b == 0));
        // Calls the SAME wipe method used by Drop; never inspect freed memory.
        assert!(!format!("{frame:?}").contains("owned-test-password"));
    }
    #[test]
    fn oversize_input_and_body_overhead_fail_closed_without_panic() {
        assert!(encode_unlock_frame(1, Secret("p".repeat(MAX_FRAME_BYTES + 1))).is_err());
        assert!(encode_unlock_frame(u64::MAX, Secret("p".repeat(MAX_FRAME_BYTES))).is_err());
    }
}

#[cfg(test)]
mod accelerator_release_wire_tests {
    use super::*;
    fn grab(flags: u32) -> AcceleratorGrab {
        AcceleratorGrab {
            accelerator: Accelerator {
                action: 7,
                keysym: 114,
                mods: 0,
                modes: MODE_NORMAL,
            },
            flags,
        }
    }
    #[test]
    fn typed_grab_and_release_roundtrip_without_changing_legacy() {
        for message in [
            Message::Command {
                id: 9,
                kind: CommandKind::SetAcceleratorGrabs {
                    grabs: vec![grab(GRAB_TRIGGER_RELEASE | GRAB_IGNORE_AUTOREPEAT)],
                },
            },
            Message::AcceleratorDeactivated {
                action: 7,
                time: 200,
                mode: MODE_NORMAL,
            },
            Message::Command {
                id: 10,
                kind: CommandKind::SetAccelerators {
                    accelerators: vec![grab(0).accelerator],
                },
            },
        ] {
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
    }
    #[test]
    fn typed_grab_decode_rejects_unknown_flags_and_oversized_lists() {
        for grabs in [vec![grab(1 << 3)], vec![grab(0); MAX_ACCELERATORS + 1]] {
            assert!(decode_frame(&encode_frame(&Message::Command {
                id: 11,
                kind: CommandKind::SetAcceleratorGrabs { grabs }
            }))
            .is_err());
        }
    }
    #[test]
    fn appended_variants_follow_the_0_36_positions() {
        let index = |message: &Message| encode_frame(message)[4];
        let last = index(&Message::PointerTimeout {
            kind: PointerTimeoutKind::Dwell,
            duration_ms: None,
            clicked: false,
            x: 0,
            y: 0,
        });
        for (offset, message) in [
            Message::NativeOutputInventory {
                outputs: Vec::new(),
            },
            Message::AcceleratorDeactivated {
                action: 7,
                time: 200,
                mode: MODE_NORMAL,
            },
            Message::ConfirmDisplayChange { timeout_secs: 20 },
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(index(message), last + 1 + offset as u8);
        }
        let command = |kind: CommandKind| {
            let mut buffer = [0_u8; 64];
            postcard::to_slice(&kind, &mut buffer).unwrap()[0]
        };
        assert_eq!(
            command(CommandKind::SetAcceleratorGrabs { grabs: Vec::new() }),
            command(CommandKind::SetDwellClickType {
                click: DwellClick::Primary,
            }) + 1
        );
        assert_eq!(
            command(CommandKind::CompleteDisplayChange { keep: true }),
            command(CommandKind::SetAcceleratorGrabs { grabs: Vec::new() }) + 1
        );
        for message in [
            Message::ConfirmDisplayChange { timeout_secs: 20 },
            Message::Command {
                id: 12,
                kind: CommandKind::CompleteDisplayChange { keep: false },
            },
        ] {
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
    }
}

#[cfg(test)]
mod on_screen_keyboard_wire_tests {
    use super::*;

    #[test]
    fn osk_messages_roundtrip_and_sit_last() {
        for message in [
            Message::Command {
                id: 3,
                kind: CommandKind::OskInput {
                    input: OskInput::Commit {
                        text: "é".into(),
                        modifiers: vec![0xffe3],
                    },
                },
            },
            Message::Command {
                id: 4,
                kind: CommandKind::OskInput {
                    input: OskInput::Keyval {
                        keysym: 0xff0d,
                        pressed: true,
                    },
                },
            },
            Message::OnScreenKeyboard {
                focus: Some(TextFieldFocus {
                    purpose: 8,
                    hints: 0x200,
                }),
                show: true,
                touch_auto: false,
            },
            Message::OnScreenKeyboard {
                focus: None,
                show: false,
                touch_auto: true,
            },
        ] {
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
        let index = |message: &Message| encode_frame(message)[4];
        assert_eq!(
            index(&Message::OnScreenKeyboard {
                focus: None,
                show: false,
                touch_auto: false,
            }),
            index(&Message::ConfirmDisplayChange { timeout_secs: 0 }) + 1
        );
        let command = |kind: CommandKind| {
            let mut buffer = [0_u8; 64];
            postcard::to_slice(&kind, &mut buffer).unwrap()[0]
        };
        assert_eq!(
            command(CommandKind::OskInput {
                input: OskInput::Keyval {
                    keysym: 0,
                    pressed: false,
                },
            }),
            command(CommandKind::CompleteDisplayChange { keep: false }) + 1
        );
    }

    #[test]
    fn osk_gesture_roundtrips_and_sits_last() {
        for phase in [
            OskGesturePhase::Progress { distance: 42.5 },
            OskGesturePhase::Activate,
            OskGesturePhase::Cancel,
        ] {
            let message = Message::OskGesture { phase };
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
        let nan = Message::OskGesture {
            phase: OskGesturePhase::Progress { distance: f64::NAN },
        };
        assert!(matches!(
            decode_frame(&encode_frame(&nan)),
            Err(DecodeError::Malformed(_))
        ));
        let index = |message: &Message| encode_frame(message)[4];
        assert_eq!(
            index(&Message::OskGesture {
                phase: OskGesturePhase::Cancel,
            }),
            index(&Message::RemoteAccess {
                handles: Vec::new(),
            }) + 1
        );
    }

    #[test]
    fn osk_commit_decode_rejects_oversized_text_and_modifiers() {
        for input in [
            OskInput::Commit {
                text: "x".repeat(MAX_OSK_TEXT + 1),
                modifiers: Vec::new(),
            },
            OskInput::Commit {
                text: "x".into(),
                modifiers: vec![0xffe1; MAX_OSK_MODIFIERS + 1],
            },
        ] {
            assert!(decode_frame(&encode_frame(&Message::Command {
                id: 5,
                kind: CommandKind::OskInput { input },
            }))
            .is_err());
        }
        let at_cap = Message::Command {
            id: 6,
            kind: CommandKind::OskInput {
                input: OskInput::Commit {
                    text: "x".repeat(MAX_OSK_TEXT),
                    modifiers: vec![0xffe1; MAX_OSK_MODIFIERS],
                },
            },
        };
        assert_eq!(decode_frame(&encode_frame(&at_cap)).unwrap(), at_cap);
    }
}

#[cfg(test)]
mod auth_conversation_wire_tests {
    use super::*;

    #[test]
    fn smartcard_service_is_appended_after_fingerprint() {
        // 0.66 appends the variant: the older two keep their wire index.
        let index = |service: AuthService| {
            let mut buffer = [0_u8; 8];
            postcard::to_slice(&service, &mut buffer).unwrap()[0]
        };
        assert_eq!(index(AuthService::Password), 0);
        assert_eq!(index(AuthService::Fingerprint), 1);
        assert_eq!(index(AuthService::Smartcard), 2);
        // 0.92 appends web login.
        assert_eq!(index(AuthService::WebLogin), 3);
        // 0.98 appends the passkey.
        assert_eq!(index(AuthService::Passkey), 4);
        // 0.103 appends SSSD's smart card.
        assert_eq!(index(AuthService::SssdSmartcard), 5);
    }

    #[test]
    fn auth_conversation_is_appended_and_round_trips() {
        let command = |kind: &CommandKind| {
            let mut buffer = [0_u8; 256];
            postcard::to_slice(kind, &mut buffer).unwrap()[0]
        };
        // 0.44 sits after 0.43's on-screen keyboard.
        let osk = command(&CommandKind::OskInput {
            input: OskInput::Keyval {
                keysym: 0,
                pressed: false,
            },
        });
        let begin = CommandKind::BeginVerification {
            service: AuthService::Password,
        };
        let answer = CommandKind::AnswerQuery {
            service: AuthService::Password,
            sequence: 2,
            answer: Secret("one-time-code".into()),
        };
        assert_eq!(command(&begin), osk + 1);
        assert_eq!(command(&answer), osk + 2);
        assert_eq!(command(&CommandKind::CancelVerification), osk + 3);
        let message_index = |message: &Message| {
            let mut buffer = [0_u8; 256];
            postcard::to_slice(message, &mut buffer).unwrap()[0]
        };
        let event = Message::AuthEvent {
            request: 9,
            service: AuthService::Fingerprint,
            event: AuthEvent::FingerprintScan { swipe: true },
        };
        assert_eq!(
            message_index(&event),
            message_index(&Message::OnScreenKeyboard {
                focus: None,
                show: false,
                touch_auto: false,
            }) + 1
        );
        for message in [
            event,
            Message::AuthEvent {
                request: 9,
                service: AuthService::Password,
                event: AuthEvent::Query {
                    sequence: 1,
                    question: "Verification code:".into(),
                    secret: false,
                },
            },
            Message::AuthEvent {
                request: 9,
                service: AuthService::Password,
                event: AuthEvent::Info {
                    text: "A code was sent".into(),
                },
            },
            Message::AuthEvent {
                request: 9,
                service: AuthService::Password,
                event: AuthEvent::Problem {
                    text: "Failed".into(),
                },
            },
            Message::AuthEvent {
                request: 9,
                service: AuthService::Fingerprint,
                event: AuthEvent::Unavailable,
            },
            Message::Command { id: 3, kind: begin },
            Message::Command {
                id: 4,
                kind: answer,
            },
            Message::Command {
                id: 5,
                kind: CommandKind::CancelVerification,
            },
        ] {
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
    }

    fn choice_query(prompt: &str, choices: Vec<(String, String)>) -> Message {
        Message::AuthEvent {
            request: 9,
            service: AuthService::Smartcard,
            event: AuthEvent::ChoiceQuery {
                sequence: 4,
                prompt: prompt.into(),
                choices,
            },
        }
    }

    #[test]
    fn choice_queries_are_appended_keep_their_order_and_round_trip() {
        let index = |event: &AuthEvent| {
            let mut buffer = [0_u8; 64];
            postcard::to_slice(event, &mut buffer).unwrap()[0]
        };
        let pair = |key: &str, label: &str| (key.to_owned(), label.to_owned());
        // 0.88 sits after 0.44's last step.
        assert_eq!(
            index(&AuthEvent::ChoiceQuery {
                sequence: 1,
                prompt: String::new(),
                choices: vec![pair("k", "l")],
            }),
            index(&AuthEvent::Unavailable) + 1
        );
        let message = choice_query(
            "Select a certificate",
            vec![
                pair("z", "Signing"),
                pair("a", "Authentication"),
                pair("m", "Signing"),
            ],
        );
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
    }

    #[test]
    fn choice_queries_out_of_bounds_are_refused_on_decode() {
        let list = |count: usize| -> Vec<(String, String)> {
            (0..count).map(|i| (i.to_string(), "x".into())).collect()
        };
        let long = "x".repeat(MAX_AUTH_CHOICE_LEN + 1);
        for (what, message) in [
            ("empty", choice_query("p", Vec::new())),
            ("too many", choice_query("p", list(MAX_AUTH_CHOICES + 1))),
            ("key", choice_query("p", vec![(long.clone(), "l".into())])),
            ("label", choice_query("p", vec![("k".into(), long)])),
            (
                "prompt",
                choice_query(&"x".repeat(MAX_AUTH_TEXT_LEN + 1), list(1)),
            ),
            (
                "key twice",
                choice_query(
                    "p",
                    vec![("k".into(), "a".into()), ("k".into(), "b".into())],
                ),
            ),
        ] {
            assert!(decode_frame(&encode_frame(&message)).is_err(), "{what}");
        }
        let exact = "x".repeat(MAX_AUTH_CHOICE_LEN - 2);
        let full = (10..10 + MAX_AUTH_CHOICES)
            .map(|i| (format!("{i}{exact}"), format!("{i}{exact}")))
            .collect();
        let fits = choice_query(&"x".repeat(MAX_AUTH_TEXT_LEN), full);
        assert_eq!(decode_frame(&encode_frame(&fits)).unwrap(), fits);
    }

    fn web_login(button: Option<&str>, message: &str, url: &str, code: Option<&str>) -> Message {
        Message::AuthEvent {
            request: 9,
            service: AuthService::WebLogin,
            event: AuthEvent::WebLogin {
                sequence: 2,
                button: button.map(str::to_owned),
                message: message.into(),
                url: url.into(),
                code: code.map(str::to_owned),
            },
        }
    }

    #[test]
    fn web_logins_are_appended_round_trip_and_never_debug_their_texts() {
        let index = |message: &Message| {
            let Message::AuthEvent { event, .. } = message else {
                unreachable!()
            };
            let mut buffer = [0_u8; 256];
            postcard::to_slice(event, &mut buffer).unwrap()[0]
        };
        let url = "https://idp.example/device";
        let message = web_login(Some("Log In"), "Log in online", url, Some("1234-5678"));
        // 0.92 sits after 0.88's choice list.
        let list = choice_query("p", vec![("k".into(), "l".into())]);
        assert_eq!(index(&message), index(&list) + 1);
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        let bare = web_login(None, "", "http://a", None);
        assert_eq!(decode_frame(&encode_frame(&bare)).unwrap(), bare);
        let debug = format!("{message:?}");
        assert!(debug.contains("WebLogin"));
        for text in ["idp.example", "1234-5678", "Log in online"] {
            assert!(!debug.contains(text), "{debug}");
        }
    }

    #[test]
    fn web_logins_out_of_bounds_are_refused_on_decode() {
        let url = "https://idp.example/device";
        let label = "x".repeat(MAX_WEB_LOGIN_LABEL_LEN + 1);
        let text = "x".repeat(MAX_AUTH_TEXT_LEN + 1);
        let long_url = format!("https://{}", "x".repeat(MAX_WEB_LOGIN_URL_LEN - 7));
        for (what, message) in [
            ("button", web_login(Some(&label), "m", url, None)),
            ("message", web_login(None, &text, url, None)),
            ("url", web_login(None, "m", &long_url, None)),
            ("code", web_login(None, "m", url, Some(&label))),
            ("scheme", web_login(None, "m", "file:///etc/passwd", None)),
            ("no address", web_login(None, "m", "https://", None)),
            (
                "control",
                web_login(None, "m", "https://a.example/\nb", None),
            ),
        ] {
            assert!(decode_frame(&encode_frame(&message)).is_err(), "{what}");
        }
        let fits = web_login(
            Some(&label[1..]),
            &text[1..],
            &long_url[..MAX_WEB_LOGIN_URL_LEN],
            Some(&label[1..]),
        );
        assert_eq!(decode_frame(&encode_frame(&fits)).unwrap(), fits);
    }

    fn passkey(key_connected: bool, texts: [&str; 3]) -> Message {
        let [init_instruction, pin_prompt, touch_instruction] = texts.map(str::to_owned);
        Message::AuthEvent {
            request: 9,
            service: AuthService::Passkey,
            event: AuthEvent::Passkey {
                sequence: 2,
                key_connected,
                init_instruction,
                pin_prompt,
                pin_attempts: 3,
                touch_instruction,
            },
        }
    }

    #[test]
    fn passkeys_are_appended_and_round_trip() {
        let index = |message: &Message| {
            let Message::AuthEvent { event, .. } = message else {
                unreachable!()
            };
            let mut buffer = [0_u8; 256];
            postcard::to_slice(event, &mut buffer).unwrap()[0]
        };
        // 0.98 sits after 0.92's web login.
        let web = web_login(None, "", "http://a", None);
        for connected in [false, true] {
            let message = passkey(connected, ["Insert it", "PIN", "Touch it"]);
            assert_eq!(index(&message), index(&web) + 1);
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
    }

    #[test]
    fn passkeys_out_of_bounds_are_refused_on_decode() {
        let text = "x".repeat(MAX_AUTH_TEXT_LEN + 1);
        for (what, message) in [
            ("instruction", passkey(false, [&text, "PIN", "t"])),
            ("prompt", passkey(true, ["i", &text, "t"])),
            ("touch", passkey(true, ["i", "PIN", &text])),
            // Whatever the prompt would show first must be there.
            ("no instruction", passkey(false, ["", "PIN", "t"])),
            ("no prompt", passkey(true, ["i", "", "t"])),
        ] {
            assert!(decode_frame(&encode_frame(&message)).is_err(), "{what}");
        }
        for fits in [
            passkey(true, [&text[1..]; 3]),
            passkey(false, ["i", "", ""]),
            passkey(true, ["", "PIN", ""]),
        ] {
            assert_eq!(decode_frame(&encode_frame(&fits)).unwrap(), fits);
        }
    }

    fn certificate(sequence: u32, texts: [&str; 3], uses_keypad: bool) -> SmartcardCertificate {
        let [title, subtitle, pin_prompt] = texts.map(str::to_owned);
        SmartcardCertificate {
            sequence,
            title,
            subtitle: Some(subtitle).filter(|text| !text.is_empty()),
            pin_prompt,
            uses_keypad,
        }
    }

    fn sssd_smartcard(certificates: Vec<SmartcardCertificate>) -> Message {
        Message::AuthEvent {
            request: 9,
            service: AuthService::SssdSmartcard,
            event: AuthEvent::SssdSmartcard { certificates },
        }
    }

    #[test]
    fn sssd_smartcards_are_appended_round_trip_and_never_debug_their_texts() {
        let index = |message: &Message| {
            let Message::AuthEvent { event, .. } = message else {
                unreachable!()
            };
            let mut buffer = [0_u8; 256];
            postcard::to_slice(event, &mut buffer).unwrap()[0]
        };
        // 0.103 sits after 0.98's passkey.
        let key = passkey(true, ["i", "PIN", "t"]);
        for certificates in [
            vec![],
            vec![certificate(2, ["Ada", "", "PIN"], false)],
            vec![
                certificate(2, ["Ada", "Login", "PIN"], false),
                certificate(3, ["Ada", "Signing", "Use the keypad"], true),
            ],
        ] {
            let message = sssd_smartcard(certificates);
            assert_eq!(index(&message), index(&key) + 1);
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
            let debug = format!("{message:?}");
            assert!(!debug.contains("Ada") && !debug.contains("Signing"));
        }
    }

    #[test]
    fn sssd_smartcards_out_of_bounds_are_refused_on_decode() {
        let text = "x".repeat(MAX_AUTH_TEXT_LEN + 1);
        let label = "x".repeat(MAX_AUTH_CHOICE_LEN + 1);
        let many = |count: usize| {
            (0..count)
                .map(|i| certificate(i as u32, ["Ada", "", "PIN"], false))
                .collect()
        };
        let one = |texts| vec![certificate(1, texts, false)];
        for (what, certificates) in [
            ("too many", many(MAX_AUTH_CHOICES + 1)),
            ("title", one([&label, "", "PIN"])),
            ("subtitle", one(["Ada", &label, "PIN"])),
            ("prompt", one(["Ada", "", &text])),
            ("no prompt", one(["Ada", "", ""])),
            (
                "sequence twice",
                vec![
                    certificate(1, ["Ada", "", "PIN"], false),
                    certificate(1, ["Bob", "", "PIN"], false),
                ],
            ),
        ] {
            let message = sssd_smartcard(certificates);
            assert!(decode_frame(&encode_frame(&message)).is_err(), "{what}");
        }
        for certificates in [
            many(MAX_AUTH_CHOICES),
            one([&label[1..], &label[1..], &text[1..]]),
        ] {
            let fits = sssd_smartcard(certificates);
            assert_eq!(decode_frame(&encode_frame(&fits)).unwrap(), fits);
        }
    }

    #[test]
    fn answer_frames_match_the_generic_encoding_and_never_debug_the_answer() {
        let expected = encode_frame(&Message::Command {
            id: 77,
            kind: CommandKind::AnswerQuery {
                service: AuthService::Password,
                sequence: 3,
                answer: Secret("owned-code".into()),
            },
        });
        let frame =
            encode_answer_frame(77, AuthService::Password, 3, Secret("owned-code".into())).unwrap();
        assert_eq!(frame.as_bytes(), expected);
        let kind = CommandKind::AnswerQuery {
            service: AuthService::Password,
            sequence: 3,
            answer: Secret("owned-code".into()),
        };
        assert!(!format!("{kind:?}").contains("owned-code"));
        let mut owned = OwnedUnlock(Message::Command { id: 1, kind });
        owned.wipe();
        let Message::Command {
            kind: CommandKind::AnswerQuery { answer, .. },
            ..
        } = &owned.0
        else {
            unreachable!()
        };
        assert!(answer.0.bytes().all(|byte| byte == 0));
    }

    #[test]
    fn oversized_auth_texts_are_refused_on_decode() {
        let long = "x".repeat(MAX_AUTH_TEXT_LEN + 1);
        for message in [
            Message::AuthEvent {
                request: 1,
                service: AuthService::Password,
                event: AuthEvent::Info { text: long.clone() },
            },
            Message::AuthEvent {
                request: 1,
                service: AuthService::Password,
                event: AuthEvent::Query {
                    sequence: 1,
                    question: long.clone(),
                    secret: true,
                },
            },
            Message::Command {
                id: 1,
                kind: CommandKind::AnswerQuery {
                    service: AuthService::Password,
                    sequence: 1,
                    answer: Secret(long.clone()),
                },
            },
        ] {
            assert!(matches!(
                decode_frame(&encode_frame(&message)),
                Err(DecodeError::TitleTooLong { .. })
            ));
        }
        let exact = "x".repeat(MAX_AUTH_TEXT_LEN);
        let fits = Message::AuthEvent {
            request: 1,
            service: AuthService::Password,
            event: AuthEvent::Problem { text: exact },
        };
        assert_eq!(decode_frame(&encode_frame(&fits)).unwrap(), fits);
    }
}

#[cfg(test)]
mod tablet_osd_wire_order_tests {
    use super::*;

    #[test]
    fn tablet_osd_variants_follow_the_0_44_auth_conversation() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 256];
        let cancel =
            tag(postcard::to_slice(&CommandKind::CancelVerification, &mut buffer).unwrap());
        let request = CommandKind::RequestPadOsd {
            target: PadOsdTarget::Pad(1),
            edition_mode: false,
        };
        assert_eq!(
            tag(postcard::to_slice(&request, &mut buffer).unwrap()),
            cancel + 1
        );
        let closed = CommandKind::PadOsdClosed { pad: 1 };
        assert_eq!(
            tag(postcard::to_slice(&closed, &mut buffer).unwrap()),
            cancel + 2
        );
        let auth = Message::AuthEvent {
            request: 1,
            service: AuthService::Password,
            event: AuthEvent::Unavailable,
        };
        let auth = tag(postcard::to_slice(&auth, &mut buffer).unwrap());
        let show = Message::ShowOsd {
            connector: None,
            icon: String::new(),
            label: String::new(),
        };
        assert_eq!(
            tag(postcard::to_slice(&show, &mut buffer).unwrap()),
            auth + 1
        );
        let close = Message::ClosePadOsd { pad: 1 };
        assert_eq!(
            tag(postcard::to_slice(&close, &mut buffer).unwrap()),
            auth + 5
        );
        // 0.46 appends the seat's touch-mode after them.
        let touch = Message::SeatTouchMode { touch_mode: true };
        assert_eq!(
            tag(postcard::to_slice(&touch, &mut buffer).unwrap()),
            auth + 6
        );
        let bytes = postcard::to_slice(&touch, &mut buffer).unwrap();
        assert_eq!(postcard::from_bytes::<Message>(bytes).unwrap(), touch);
    }

    #[test]
    fn wake_up_screen_follows_the_0_54_stop_remote_access() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 64];
        let stop = tag(postcard::to_slice(
            &CommandKind::StopRemoteAccess {
                kind: RemoteAccessKind::ScreenCast,
                id: 12,
            },
            &mut buffer,
        )
        .unwrap());
        let wake = postcard::to_slice(&CommandKind::WakeUpScreen, &mut buffer).unwrap();
        assert_eq!(wake, [stop + 1]);
        let back: CommandKind = postcard::from_bytes(&[stop + 1]).unwrap();
        assert_eq!(back, CommandKind::WakeUpScreen);
    }
}

#[cfg(test)]
mod switcher_fade_and_menu_close_wire_tests {
    use super::*;

    #[test]
    fn switcher_thumbnail_opacity_rides_last_and_round_trips() {
        let mut buffer = [0_u8; 128];
        for opacity in [0, 128, u8::MAX] {
            let thumbnail = SwitcherThumbnail {
                window: 7,
                x: 10,
                y: 20,
                width: 256,
                height: 160,
                opacity,
            };
            let body = postcard::to_slice(&thumbnail, &mut buffer).unwrap();
            // Appended after the 0.19 fields: the old prefix is untouched.
            assert_eq!(body.last(), Some(&opacity));
            let decoded: SwitcherThumbnail = postcard::from_bytes(body).unwrap();
            assert_eq!(decoded, thumbnail);
            let command = Message::Command {
                id: 1,
                kind: CommandKind::SetSwitcherThumbnails {
                    thumbnails: vec![thumbnail],
                },
            };
            let frame = encode_frame(&command);
            assert_eq!(decode_frame(&frame).unwrap(), command);
        }
        assert_eq!(opaque(), 255);
    }

    #[test]
    fn close_menu_unanimated_follows_pad_osd_closed() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 64];
        let closed =
            tag(postcard::to_slice(&CommandKind::PadOsdClosed { pad: 1 }, &mut buffer).unwrap());
        assert_eq!(
            tag(postcard::to_slice(&CommandKind::CloseMenuUnanimated, &mut buffer).unwrap()),
            closed + 1
        );
        let command = Message::Command {
            id: 9,
            kind: CommandKind::CloseMenuUnanimated,
        };
        let frame = encode_frame(&command);
        assert_eq!(decode_frame(&frame).unwrap(), command);
    }

    #[test]
    fn workspace_progress_follows_seat_touch_mode_and_is_bounded() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 256];
        let touch = tag(postcard::to_slice(
            &Message::SeatTouchMode { touch_mode: true },
            &mut buffer,
        )
        .unwrap());
        let progress = Message::WorkspaceProgress {
            position: 12_500,
            duration_us: 0,
        };
        assert_eq!(
            tag(postcard::to_slice(&progress, &mut buffer).unwrap()),
            touch + 1
        );
        assert_eq!(decode_frame(&encode_frame(&progress)).unwrap(), progress);
        for (position, duration_us) in [
            (MAX_WORKSPACE_PROGRESS + 1, 0),
            (10_000, MAX_WORKSPACE_PROGRESS_US + 1),
        ] {
            let bad = Message::WorkspaceProgress {
                position,
                duration_us,
            };
            assert!(
                decode_frame(&encode_frame(&bad)).is_err(),
                "{position} {duration_us}"
            );
        }
    }

    #[test]
    fn overview_swipe_follows_workspace_progress_and_is_bounded() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 256];
        let progress = tag(postcard::to_slice(
            &Message::WorkspaceProgress {
                position: 0,
                duration_us: 0,
            },
            &mut buffer,
        )
        .unwrap());
        for settle_us in [None, Some(0), Some(180_000)] {
            let swipe = Message::OverviewSwipe {
                state: 15_000,
                settle_us,
            };
            assert_eq!(
                tag(postcard::to_slice(&swipe, &mut buffer).unwrap()),
                progress + 1
            );
            assert_eq!(decode_frame(&encode_frame(&swipe)).unwrap(), swipe);
        }
        for (state, settle_us) in [
            (MAX_OVERVIEW_STATE + 1, None),
            (OVERVIEW_STATE_SCALE, Some(MAX_OVERVIEW_SETTLE_US + 1)),
        ] {
            let bad = Message::OverviewSwipe { state, settle_us };
            assert!(
                decode_frame(&encode_frame(&bad)).is_err(),
                "{state} {settle_us:?}"
            );
        }
    }
}

#[cfg(test)]
mod close_dialog_wire_tests {
    use super::*;

    fn show(width: i32, height: i32) -> Message {
        Message::ShowCloseDialog {
            window: 7,
            app_id: Some("org.gnome.TextEditor".into()),
            connector: Some("DP-1".into()),
            x: 40,
            y: 80,
            width,
            height,
        }
    }

    #[test]
    fn close_dialog_messages_follow_overview_swipe_and_are_bounded() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 256];
        let swipe = tag(postcard::to_slice(
            &Message::OverviewSwipe {
                state: 0,
                settle_us: None,
            },
            &mut buffer,
        )
        .unwrap());
        let shown = show(800, 600);
        assert_eq!(
            tag(postcard::to_slice(&shown, &mut buffer).unwrap()),
            swipe + 1
        );
        let hidden = Message::HideCloseDialog { window: 7 };
        assert_eq!(
            tag(postcard::to_slice(&hidden, &mut buffer).unwrap()),
            swipe + 2
        );
        for message in [shown, hidden] {
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
        for bad in [
            show(0, 600),
            show(800, -1),
            show(MAX_CLOSE_DIALOG_SIDE + 1, 600),
            Message::ShowCloseDialog {
                window: 7,
                app_id: None,
                connector: None,
                x: i32::MAX,
                y: 0,
                width: 10,
                height: 10,
            },
        ] {
            assert!(decode_frame(&encode_frame(&bad)).is_err(), "{bad:?}");
        }
        let long = Message::ShowCloseDialog {
            window: 7,
            app_id: Some("a".repeat(MAX_TITLE_LEN + 1)),
            connector: None,
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        };
        assert!(matches!(
            decode_frame(&encode_frame(&long)),
            Err(DecodeError::TitleTooLong { .. })
        ));
    }

    #[test]
    fn respond_close_dialog_follows_close_menu_unanimated() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 64];
        let menu = tag(postcard::to_slice(&CommandKind::CloseMenuUnanimated, &mut buffer).unwrap());
        for response in [CloseDialogResponse::Wait, CloseDialogResponse::ForceClose] {
            let kind = CommandKind::RespondCloseDialog {
                window: 3,
                response,
            };
            assert_eq!(
                tag(postcard::to_slice(&kind, &mut buffer).unwrap()),
                menu + 1
            );
            let command = Message::Command { id: 11, kind };
            assert_eq!(decode_frame(&encode_frame(&command)).unwrap(), command);
        }
    }

    #[test]
    fn lock_screen_shown_follows_hide_close_dialog() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 64];
        let hide =
            tag(postcard::to_slice(&Message::HideCloseDialog { window: 7 }, &mut buffer).unwrap());
        for shown in [true, false] {
            let message = Message::LockScreenShown { shown };
            assert_eq!(
                tag(postcard::to_slice(&message, &mut buffer).unwrap()),
                hide + 1
            );
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
    }

    #[test]
    fn declare_bus_name_follows_respond_close_dialog() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 64];
        let respond = tag(postcard::to_slice(
            &CommandKind::RespondCloseDialog {
                window: 3,
                response: CloseDialogResponse::Wait,
            },
            &mut buffer,
        )
        .unwrap());
        let kind = CommandKind::DeclareBusName {
            unique_name: ":1.42".into(),
        };
        assert_eq!(
            tag(postcard::to_slice(&kind, &mut buffer).unwrap()),
            respond + 1
        );
        let command = Message::Command { id: 12, kind };
        assert_eq!(decode_frame(&encode_frame(&command)).unwrap(), command);
    }

    #[test]
    fn begin_startup_sequence_follows_declare_bus_name() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 64];
        let declare = tag(postcard::to_slice(
            &CommandKind::DeclareBusName {
                unique_name: ":1.42".into(),
            },
            &mut buffer,
        )
        .unwrap());
        for wm_class in [None, Some("gnome-text-editor".to_owned())] {
            let kind = CommandKind::BeginStartupSequence {
                app_id: "org.gnome.TextEditor".into(),
                wm_class,
            };
            assert_eq!(
                tag(postcard::to_slice(&kind, &mut buffer).unwrap()),
                declare + 1
            );
            let command = Message::Command { id: 13, kind };
            assert_eq!(decode_frame(&encode_frame(&command)).unwrap(), command);
        }
    }
}

#[cfg(test)]
mod input_panel_wire_tests {
    use super::*;

    #[test]
    fn hide_input_panel_follows_the_0_61_osk_gesture_and_round_trips() {
        let gesture = encode_frame(&Message::OskGesture {
            phase: OskGesturePhase::Cancel,
        })[4];
        let frame = encode_frame(&Message::HideInputPanel);
        // A bare variant tag after the length prefix: nothing else rides.
        assert_eq!(&frame[4..], &[gesture + 1]);
        assert_eq!(decode_frame(&frame).unwrap(), Message::HideInputPanel);
        // The 0.43 update keeps its positional shape for older shells.
        let update = Message::OnScreenKeyboard {
            focus: Some(TextFieldFocus {
                purpose: 8,
                hints: 0x400,
            }),
            show: false,
            touch_auto: true,
        };
        assert_eq!(decode_frame(&encode_frame(&update)).unwrap(), update);
    }

    #[test]
    fn window_near_panel_follows_the_0_62_hide_input_panel_and_round_trips() {
        let hide = encode_frame(&Message::HideInputPanel)[4];
        for near in [false, true] {
            let message = Message::WindowNearPanel { near };
            let frame = encode_frame(&message);
            // The variant tag, then the flag: nothing else rides.
            assert_eq!(&frame[4..], &[hide + 1, u8::from(near)]);
            assert_eq!(decode_frame(&frame).unwrap(), message);
        }
    }

    #[test]
    fn window_attention_follows_the_0_63_window_near_panel_and_round_trips() {
        let near = encode_frame(&Message::WindowNearPanel { near: false })[4];
        let message = Message::WindowAttention {
            window: 300,
            demands_attention: true,
            urgent: false,
        };
        let frame = encode_frame(&message);
        // The variant tag, the varint window id, then both flags.
        assert_eq!(&frame[4..], &[near + 1, 0xac, 0x02, 1, 0]);
        assert_eq!(decode_frame(&frame).unwrap(), message);
    }

    #[test]
    fn overview_window_drag_follows_window_attention_and_round_trips() {
        let attention = encode_frame(&Message::WindowAttention {
            window: 0,
            demands_attention: false,
            urgent: false,
        })[4];
        let message = Message::OverviewWindowDrag { dragging: true };
        let frame = encode_frame(&message);
        // The variant tag, then the flag: nothing else rides.
        assert_eq!(&frame[4..], &[attention + 1, 1]);
        assert_eq!(decode_frame(&frame).unwrap(), message);
    }

    #[test]
    fn osk_auto_shift_and_delete_follow_0_67_and_round_trip() {
        let drag = encode_frame(&Message::OverviewWindowDrag { dragging: false })[4];
        for (shift, body) in [
            (None, vec![0]),
            (Some(false), vec![1, 0]),
            (Some(true), vec![1, 1]),
        ] {
            let message = Message::OskAutoShift { shift };
            let frame = encode_frame(&message);
            // The variant tag, then the option: never any text.
            let mut expected = vec![drag + 1];
            expected.extend(body);
            assert_eq!(&frame[4..], &expected[..]);
            assert_eq!(decode_frame(&frame).unwrap(), message);
        }
        // `Delete` is OskInput's third variant, after `Keyval`.
        let mut buffer = [0_u8; 16];
        let keyval = postcard::to_slice(
            &OskInput::Keyval {
                keysym: 0,
                pressed: false,
            },
            &mut buffer,
        )
        .unwrap()[0];
        for enabled in [true, false] {
            let input = OskInput::Delete { enabled };
            let bytes = postcard::to_slice(&input, &mut buffer).unwrap().to_vec();
            assert_eq!(bytes, vec![keyval + 1, u8::from(enabled)]);
            let command = Message::Command {
                id: 9,
                kind: CommandKind::OskInput { input },
            };
            assert_eq!(decode_frame(&encode_frame(&command)).unwrap(), command);
        }
    }

    #[test]
    fn dock_overlap_follows_the_osk_auto_shift_and_round_trips() {
        let previous = encode_frame(&Message::OskAutoShift { shift: None })[4];
        let message = Message::DockOverlap {
            output: "eDP-1".into(),
            any: true,
            focused_app: false,
            maximized: true,
            fullscreen: false,
        };
        let frame = encode_frame(&message);
        // The variant tag, the name, then the four flags.
        assert_eq!(frame[4], previous + 1);
        assert_eq!(&frame[5..11], &[5, b'e', b'D', b'P', b'-', b'1']);
        assert_eq!(&frame[11..], &[1, 0, 1, 0]);
        assert_eq!(decode_frame(&frame).unwrap(), message);
    }

    #[test]
    fn dock_overlap_names_are_bounded_like_titles() {
        let message = Message::DockOverlap {
            output: "x".repeat(MAX_TITLE_LEN + 1),
            any: false,
            focused_app: false,
            maximized: false,
            fullscreen: false,
        };
        assert!(decode_frame(&encode_frame(&message)).is_err());
    }

    #[test]
    fn set_blur_windows_follows_wake_up_screen_and_is_bounded() {
        let mut buffer = [0u8; 256];
        let wake = postcard::to_slice(&CommandKind::WakeUpScreen, &mut buffer).unwrap()[0];
        let kind = CommandKind::SetBlurWindows {
            apps: vec!["org.tunaos.blueshell".into()],
            all: false,
            except: vec!["Plank".into()],
        };
        let mut buffer = [0u8; 256];
        let bytes = postcard::to_slice(&kind, &mut buffer).unwrap();
        assert_eq!(bytes[0], wake + 1);
        let message = Message::Command { id: 3, kind };
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        let too_many = Message::Command {
            id: 4,
            kind: CommandKind::SetBlurWindows {
                apps: vec!["a".into(); MAX_BLUR_APPS + 1],
                all: false,
                except: Vec::new(),
            },
        };
        assert!(decode_frame(&encode_frame(&too_many)).is_err());
    }

    #[test]
    fn set_blur_style_follows_set_blur_windows() {
        let mut buffer = [0u8; 256];
        let windows = postcard::to_slice(
            &CommandKind::SetBlurWindows {
                apps: Vec::new(),
                all: false,
                except: Vec::new(),
            },
            &mut buffer,
        )
        .unwrap()[0];
        let kind = CommandKind::SetBlurStyle {
            sigma: 30,
            brightness_milli: 600,
        };
        let mut buffer = [0u8; 256];
        assert_eq!(
            postcard::to_slice(&kind, &mut buffer).unwrap()[0],
            windows + 1
        );
        let message = Message::Command { id: 9, kind };
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
    }

    #[test]
    fn dock_pressure_follows_dock_overlap_and_set_dock_pressure_set_blur_style() {
        let overlap = encode_frame(&Message::DockOverlap {
            output: String::new(),
            any: false,
            focused_app: false,
            maximized: false,
            fullscreen: false,
        })[4];
        let message = Message::DockPressure {
            output: "DP-1".into(),
        };
        let frame = encode_frame(&message);
        assert_eq!(frame[4], overlap + 1);
        assert_eq!(decode_frame(&frame).unwrap(), message);
        let mut buffer = [0u8; 64];
        let style = postcard::to_slice(
            &CommandKind::SetBlurStyle {
                sigma: 0,
                brightness_milli: 0,
            },
            &mut buffer,
        )
        .unwrap()[0];
        let mut buffer = [0u8; 64];
        let kind = CommandKind::SetDockPressure { threshold: 100 };
        assert_eq!(
            postcard::to_slice(&kind, &mut buffer).unwrap()[0],
            style + 1
        );
    }

    fn clip(id: u64, preview: &str) -> ClipItem {
        ClipItem {
            id,
            kind: ClipKind::Text,
            preview: preview.into(),
            copied_at: 1_765_000_000,
            thumbnail: None,
        }
    }

    #[test]
    fn clipboard_history_follows_dock_pressure_and_round_trips() {
        let pressure = encode_frame(&Message::DockPressure {
            output: String::new(),
        })[4];
        let message = Message::ClipboardHistory {
            current: Some(clip(3, "gamma")),
            items: vec![clip(3, "gamma"), clip(1, "alpha")],
        };
        let frame = encode_frame(&message);
        assert_eq!(frame[4], pressure + 1);
        assert_eq!(decode_frame(&frame).unwrap(), message);

        let mut buffer = [0u8; 64];
        let dock = postcard::to_slice(&CommandKind::SetDockPressure { threshold: 0 }, &mut buffer)
            .unwrap()[0];
        let set = CommandKind::SetClipboardHistory {
            enabled: true,
            max_items: 25,
            max_age_secs: 3 * 3600,
            sensitive_max_age_secs: 300,
        };
        let mut buffer = [0u8; 64];
        assert_eq!(postcard::to_slice(&set, &mut buffer).unwrap()[0], dock + 1);
        let act = CommandKind::ClipboardHistory {
            action: ClipboardHistoryAction::Activate { id: 7 },
        };
        let mut buffer = [0u8; 64];
        assert_eq!(postcard::to_slice(&act, &mut buffer).unwrap()[0], dock + 2);
        for kind in [set, act] {
            let message = Message::Command { id: 5, kind };
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
    }

    #[test]
    fn clipboard_item_debug_never_shows_the_text() {
        let shown = format!(
            "{:?}",
            Message::ClipboardHistory {
                current: Some(clip(1, "hunter2")),
                items: vec![clip(1, "hunter2")],
            }
        );
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("preview_len: 7"), "{shown}");
        let revealed = Message::ClipboardRevealed {
            id: 1,
            text: Secret("hunter2".into()),
        };
        assert!(!format!("{revealed:?}").contains("hunter2"));
        let history = encode_frame(&Message::ClipboardHistory {
            current: None,
            items: Vec::new(),
        })[4];
        let frame = encode_frame(&revealed);
        assert_eq!(frame[4], history + 1);
        assert_eq!(decode_frame(&frame).unwrap(), revealed);
        let too_long = Message::ClipboardRevealed {
            id: 1,
            text: Secret("x".repeat(MAX_CLIP_REVEAL + 1)),
        };
        assert!(decode_frame(&encode_frame(&too_long)).is_err());
    }

    #[test]
    fn clipboard_history_is_bounded() {
        let too_many = Message::ClipboardHistory {
            current: None,
            items: (0..=MAX_CLIP_ITEMS as u64)
                .map(|id| clip(id, "x"))
                .collect(),
        };
        assert!(decode_frame(&encode_frame(&too_many)).is_err());
        let long = "x".repeat(MAX_CLIP_PREVIEW + 1);
        let too_long = Message::ClipboardHistory {
            current: Some(clip(1, &long)),
            items: Vec::new(),
        };
        assert!(decode_frame(&encode_frame(&too_long)).is_err());
        let full = Message::ClipboardHistory {
            current: None,
            items: (0..MAX_CLIP_ITEMS as u64)
                .map(|id| clip(id, &"x".repeat(MAX_CLIP_PREVIEW)))
                .collect(),
        };
        assert_eq!(decode_frame(&encode_frame(&full)).unwrap(), full);

        let edit = Message::Command {
            id: 9,
            kind: CommandKind::ClipboardHistory {
                action: ClipboardHistoryAction::Edit {
                    id: 7,
                    text: "edited".into(),
                },
            },
        };
        assert_eq!(decode_frame(&encode_frame(&edit)).unwrap(), edit);
        assert!(!format!("{edit:?}").contains("edited"));
        let too_long_edit = Message::Command {
            id: 10,
            kind: CommandKind::ClipboardHistory {
                action: ClipboardHistoryAction::Edit {
                    id: 7,
                    text: "x".repeat(MAX_CLIP_EDIT + 1),
                },
            },
        };
        assert!(decode_frame(&encode_frame(&too_long_edit)).is_err());

        let thumb = ClipThumbnail::new(2, 2, vec![255; 16]).unwrap();
        let with_thumb = Message::ClipboardHistory {
            current: Some(ClipItem {
                id: 4,
                kind: ClipKind::Image,
                preview: String::new(),
                copied_at: 1_765_000_000,
                thumbnail: Some(thumb),
            }),
            items: Vec::new(),
        };
        assert_eq!(
            decode_frame(&encode_frame(&with_thumb)).unwrap(),
            with_thumb
        );
        let bad_thumb = Message::ClipboardHistory {
            current: Some(ClipItem {
                id: 5,
                kind: ClipKind::Image,
                preview: String::new(),
                copied_at: 1_765_000_000,
                thumbnail: Some(ClipThumbnail {
                    width: 2,
                    height: 2,
                    rgba: vec![0; 12],
                }),
            }),
            items: Vec::new(),
        };
        assert!(decode_frame(&encode_frame(&bad_thumb)).is_err());
        assert!(ClipThumbnail::new(MAX_CLIP_THUMB_SIDE + 1, 1, vec![0; 400]).is_none());
    }

    #[test]
    fn set_activities_bounds_follows_switch_monitor() {
        let mut buffer = [0u8; 64];
        let act = postcard::to_slice(
            &CommandKind::SwitchMonitor {
                config: MonitorSwitchConfig::AllLinear,
            },
            &mut buffer,
        )
        .unwrap()[0];
        let kind = CommandKind::SetActivitiesBounds {
            start: 40,
            width: 90,
        };
        let mut buffer = [0u8; 64];
        assert_eq!(postcard::to_slice(&kind, &mut buffer).unwrap()[0], act + 1);
        let message = Message::Command { id: 3, kind };
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
    }

    #[test]
    fn rotate_monitor_follows_set_activities_bounds_and_roundtrips() {
        let mut buffer = [0u8; 64];
        let act = postcard::to_slice(
            &CommandKind::SetActivitiesBounds {
                start: 40,
                width: 90,
            },
            &mut buffer,
        )
        .unwrap()[0];
        let kind = CommandKind::RotateMonitor;
        let mut buffer = [0u8; 64];
        assert_eq!(postcard::to_slice(&kind, &mut buffer).unwrap()[0], act + 1);
        let message = Message::Command { id: 4, kind };
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
    }

    #[test]
    fn set_overview_blur_follows_rotate_monitor_and_roundtrips() {
        let mut buffer = [0u8; 64];
        let rotate = postcard::to_slice(&CommandKind::RotateMonitor, &mut buffer).unwrap()[0];
        let kind = CommandKind::SetOverviewBlur {
            enabled: true,
            sigma: 15,
            brightness_milli: 600,
        };
        let mut buffer = [0u8; 64];
        assert_eq!(
            postcard::to_slice(&kind, &mut buffer).unwrap()[0],
            rotate + 1
        );
        let message = Message::Command { id: 5, kind };
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
    }
}

#[cfg(test)]
mod resize_popup_wire_tests {
    use super::*;

    fn popup() -> ResizePopup {
        ResizePopup {
            connector: Some("DP-1".into()),
            x: -40,
            y: 80,
            width: 800,
            height: 480,
            columns: 80,
            rows: 24,
        }
    }

    #[test]
    fn resize_popup_follows_window_sandboxes_and_bounds_the_window() {
        let tag = |message: &Message| {
            let mut buffer = [0_u8; 64];
            postcard::to_slice(message, &mut buffer).unwrap()[0]
        };
        // 0.104 appends after 0.102's WindowSandboxes.
        let sandboxes = tag(&Message::WindowSandboxes {
            windows: Vec::new(),
        });
        for popup in [Some(popup()), None] {
            let message = Message::ResizePopup { popup };
            assert_eq!(tag(&message), sandboxes + 1);
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
        let mut bad = vec![popup(); 5];
        bad[0].width = 0;
        bad[1].height = MAX_CLOSE_DIALOG_SIDE + 1;
        bad[2].x = i32::MAX;
        bad[3].rows = -1;
        bad[4].connector = Some("x".repeat(MAX_TITLE_LEN + 1));
        for popup in bad {
            let message = Message::ResizePopup { popup: Some(popup) };
            assert!(
                decode_frame(&encode_frame(&message)).is_err(),
                "{message:?}"
            );
        }
    }
}

#[cfg(test)]
mod monitor_switch_wire_tests {
    use super::*;

    #[test]
    fn monitor_switch_follows_the_0_75_clipboard_and_roundtrips() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 64];
        // 0.77 appends after 0.75's ClipboardHistory and
        // ClipboardRevealed messages.
        let clipboard = tag(postcard::to_slice(
            &Message::ClipboardHistory {
                current: None,
                items: Vec::new(),
            },
            &mut buffer,
        )
        .unwrap());
        let state = Message::MonitorSwitch {
            can_switch: true,
            has_builtin: true,
            current: Some(MonitorSwitchConfig::External),
        };
        assert_eq!(
            tag(postcard::to_slice(&state, &mut buffer).unwrap()),
            clipboard + 2
        );
        let wake = tag(postcard::to_slice(
            &CommandKind::ClipboardHistory {
                action: ClipboardHistoryAction::Clear,
            },
            &mut buffer,
        )
        .unwrap());
        for config in [
            MonitorSwitchConfig::AllMirror,
            MonitorSwitchConfig::AllLinear,
            MonitorSwitchConfig::External,
            MonitorSwitchConfig::Builtin,
        ] {
            let kind = CommandKind::SwitchMonitor { config };
            assert_eq!(
                tag(postcard::to_slice(&kind, &mut buffer).unwrap()),
                wake + 1
            );
            let command = Message::Command { id: 3, kind };
            assert_eq!(decode_frame(&encode_frame(&command)).unwrap(), command);
        }
        for message in [
            state,
            Message::MonitorSwitch {
                can_switch: false,
                has_builtin: false,
                current: None,
            },
        ] {
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
    }
}

#[cfg(test)]
mod clipboard_consent_wire_tests {
    use super::*;

    #[test]
    fn clipboard_consent_follows_set_overview_blur_and_bounds_clients() {
        let tag = |bytes: &[u8]| bytes[0];
        let mut buffer = [0_u8; 64];
        // 0.82 appends after 0.81's SetOverviewBlur.
        let blur = tag(postcard::to_slice(
            &CommandKind::SetOverviewBlur {
                enabled: true,
                sigma: 15,
                brightness_milli: 600,
            },
            &mut buffer,
        )
        .unwrap());
        let clients = CommandKind::SetClipboardHistoryClients {
            allowed: vec!["org.tunaos.compass".into()],
            denied: vec!["org.example.Denied".into()],
        };
        assert_eq!(
            tag(postcard::to_slice(&clients, &mut buffer).unwrap()),
            blur + 1
        );
        let consent_cmd = CommandKind::ClipboardConsent {
            request: 42,
            allow: Some(true),
        };
        assert_eq!(
            tag(postcard::to_slice(&consent_cmd, &mut buffer).unwrap()),
            blur + 2
        );
        for kind in [clients, consent_cmd] {
            let message = Message::Command { id: 9, kind };
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }

        let switch = tag(postcard::to_slice(
            &Message::MonitorSwitch {
                can_switch: false,
                has_builtin: false,
                current: None,
            },
            &mut buffer,
        )
        .unwrap());
        for req in [Some((7, "org.tunaos.compass".into())), None] {
            let msg = Message::ClipboardConsent { request: req };
            assert_eq!(
                tag(postcard::to_slice(&msg, &mut buffer).unwrap()),
                switch + 1
            );
            assert_eq!(decode_frame(&encode_frame(&msg)).unwrap(), msg);
        }

        let too_many = Message::Command {
            id: 1,
            kind: CommandKind::SetClipboardHistoryClients {
                allowed: (0..=MAX_CLIP_CLIENTS)
                    .map(|i| format!("org.app.{i}"))
                    .collect(),
                denied: Vec::new(),
            },
        };
        assert!(matches!(
            decode_frame(&encode_frame(&too_many)),
            Err(DecodeError::CollectionTooLong { .. })
        ));
        let too_long = Message::ClipboardConsent {
            request: Some((1, "a".repeat(MAX_TITLE_LEN + 1))),
        };
        assert!(matches!(
            decode_frame(&encode_frame(&too_long)),
            Err(DecodeError::TitleTooLong { .. })
        ));
    }
}

#[cfg(test)]
mod blur_effects_wire_tests {
    use super::*;

    #[test]
    fn set_blur_effects_follows_clipboard_consent_roundtrips_and_is_bounded() {
        let mut buffer = [0_u8; 64];
        let consent = postcard::to_slice(
            &CommandKind::ClipboardConsent {
                request: 1,
                allow: None,
            },
            &mut buffer,
        )
        .unwrap()[0];
        let kind = CommandKind::SetBlurEffects {
            effects: BlurEffects {
                color_rgba_milli: [1000, 500, 0, 350],
                blend_mode: 3,
                noise_milli: 100,
                saturation_milli: 1100,
                ..BlurEffects::NEUTRAL
            }
            .without_refraction(),
        };
        let mut buffer = [0_u8; 64];
        assert_eq!(
            postcard::to_slice(&kind, &mut buffer).unwrap()[0],
            consent + 1
        );
        let message = Message::Command { id: 3, kind };
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);

        assert!(BlurEffects::NEUTRAL.is_valid());
        let ok = BlurEffects {
            color_rgba_milli: [1000; 4],
            blend_mode: 31,
            noise_milli: 1000,
            saturation_milli: 4000,
            refraction: BlurRefraction {
                strength_milli: 1000,
                edge_size: 500,
                tint_rgba_milli: [1000; 4],
            },
        };
        assert!(ok.is_valid());
        // Every field at its largest still fits a frame.
        let message = Message::Command {
            id: 5,
            kind: CommandKind::SetRefractedBlurEffects { effects: ok },
        };
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        let glass = ok.refraction;
        for refraction in [
            BlurRefraction {
                strength_milli: 1001,
                ..glass
            },
            BlurRefraction {
                edge_size: 501,
                ..glass
            },
            BlurRefraction {
                tint_rgba_milli: [0, 1001, 0, 0],
                ..glass
            },
            BlurRefraction {
                tint_rgba_milli: [0, 0, 0, 1001],
                ..glass
            },
        ] {
            let bad = BlurEffects { refraction, ..ok };
            assert!(!bad.is_valid(), "{bad:?}");
        }
        for bad in [
            BlurEffects {
                color_rgba_milli: [0, 0, 1001, 0],
                ..ok
            },
            BlurEffects {
                color_rgba_milli: [0, 0, 0, 1001],
                ..ok
            },
            BlurEffects {
                blend_mode: 32,
                ..ok
            },
            BlurEffects {
                noise_milli: 1001,
                ..ok
            },
            BlurEffects {
                saturation_milli: 4001,
                ..ok
            },
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
    }

    #[test]
    fn set_blur_part_style_appends_roundtrips_and_is_bounded() {
        let effects = BlurEffects::NEUTRAL;
        let style = BlurPartStyle {
            part: BlurPart::DashToDock,
            sigma: 15,
            brightness_milli: 600,
            effects,
        };
        let kind = CommandKind::SetBlurPartStyle {
            style: style.without_refraction(),
        };
        let mut buffer = [0_u8; 64];
        let first = postcard::to_slice(
            &CommandKind::SetBlurEffects {
                effects: effects.without_refraction(),
            },
            &mut buffer,
        )
        .unwrap()[0];
        let mut buffer = [0_u8; 64];
        assert_eq!(
            postcard::to_slice(&kind, &mut buffer).unwrap()[0],
            first + 2
        );
        let message = Message::Command { id: 4, kind };
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);

        assert!(style.is_valid());
        assert!(BlurPartStyle {
            sigma: 100,
            brightness_milli: 2000,
            ..style
        }
        .is_valid());
        for bad in [
            BlurPartStyle {
                sigma: 101,
                ..style
            },
            BlurPartStyle {
                brightness_milli: 2001,
                ..style
            },
            BlurPartStyle {
                effects: BlurEffects {
                    blend_mode: 32,
                    ..effects
                },
                ..style
            },
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
    }

    #[test]
    fn set_lock_blur_follows_set_blur_part_style_and_roundtrips() {
        let mut buffer = [0_u8; 64];
        let style = BlurPartStyle {
            part: BlurPart::Panel,
            sigma: 15,
            brightness_milli: 600,
            effects: BlurEffects::NEUTRAL,
        }
        .without_refraction();
        let part =
            postcard::to_slice(&CommandKind::SetBlurPartStyle { style }, &mut buffer).unwrap()[0];
        let kind = CommandKind::SetLockBlur {
            enabled: true,
            sigma: 15,
            brightness_milli: 300,
        };
        let mut buffer = [0_u8; 64];
        assert_eq!(postcard::to_slice(&kind, &mut buffer).unwrap()[0], part + 1);
        let message = Message::Command { id: 6, kind };
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
    }

    #[test]
    fn refracted_blur_commands_follow_set_lock_blur_and_roundtrip() {
        let effects = BlurEffects {
            noise_milli: 100,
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
        let tag = |kind: &CommandKind| {
            let mut buffer = [0_u8; 64];
            postcard::to_slice(kind, &mut buffer).unwrap()[0]
        };
        let lock = tag(&CommandKind::SetLockBlur {
            enabled: true,
            sigma: 15,
            brightness_milli: 300,
        });
        for (offset, kind) in [
            (1, CommandKind::SetRefractedBlurEffects { effects }),
            (2, CommandKind::SetRefractedBlurPartStyle { style }),
        ] {
            assert_eq!(tag(&kind), lock + offset);
            let message = Message::Command { id: 7, kind };
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }

        // 0.93 appends the power-off-monitors key (#2031).
        let off = CommandKind::PowerOffMonitors;
        assert_eq!(tag(&off), lock + 3);
        let message = Message::Command { id: 8, kind: off };
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);

        // 0.95 appends the parental lock (#1637).
        for locked in [true, false] {
            let parental = CommandKind::SetParentalLock { locked };
            assert_eq!(tag(&parental), lock + 4);
            let message = Message::Command {
                id: 9,
                kind: parental,
            };
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }

        // The older commands carry everything but the refraction.
        let plain = BlurEffects {
            refraction: BlurRefraction::NEUTRAL,
            ..effects
        };
        assert_eq!(BlurEffects::from(effects.without_refraction()), plain);
        assert_eq!(
            BlurPartStyle::from(style.without_refraction()),
            BlurPartStyle {
                effects: plain,
                ..style
            }
        );
    }

    #[test]
    fn layer_namespaces_fall_into_the_blur_parts() {
        assert_eq!(BlurPart::of_namespace(PANEL_NAMESPACE), BlurPart::Panel);
        assert_eq!(BlurPart::of_namespace(GTK_PANEL_NAMESPACE), BlurPart::Panel);
        assert_eq!(BlurPart::of_namespace(DOCK_NAMESPACE), BlurPart::DashToDock);
        assert_eq!(BlurPart::of_namespace(DASH_NAMESPACE), BlurPart::DashToDock);
        assert_eq!(
            BlurPart::of_namespace(FOLDER_DIALOG_NAMESPACE),
            BlurPart::AppFolder
        );
        assert_eq!(BlurPart::of_namespace(OSD_NAMESPACE), BlurPart::Popup);
        assert_eq!(BlurPart::of_namespace(OSK_NAMESPACE), BlurPart::Popup);
        assert_eq!(
            BlurPart::of_namespace(RESIZE_POPUP_NAMESPACE),
            BlurPart::Popup
        );
        assert_eq!(
            BlurPart::of_namespace(IBUS_CANDIDATES_NAMESPACE),
            BlurPart::Popup
        );
        assert_eq!(BlurPart::of_namespace("anything-else"), BlurPart::Popup);
    }
}

#[cfg(test)]
mod workspace_edge_wire_tests {
    use super::*;

    #[test]
    fn workspace_edge_follows_set_blur_effects() {
        let mut buffer = [0_u8; 64];
        let effects = postcard::to_slice(
            &CommandKind::SetBlurEffects {
                effects: BlurEffects::NEUTRAL.without_refraction(),
            },
            &mut buffer,
        )
        .unwrap()[0];
        let edge =
            postcard::to_slice(&CommandKind::WorkspaceEdge { direction: -1 }, &mut buffer).unwrap();
        assert_eq!(edge[0], effects + 1);
    }
}

#[cfg(test)]
mod focus_strip_column_wire_tests {
    use super::*;

    #[test]
    fn focus_strip_column_follows_set_input_source_and_round_trips() {
        let mut buffer = [0_u8; 64];
        let source = CommandKind::SetInputSource { index: 0 };
        let source = postcard::to_slice(&source, &mut buffer).unwrap()[0];
        for step in [-1, 1] {
            let kind = CommandKind::FocusStripColumn { step };
            assert_eq!(
                postcard::to_slice(&kind, &mut buffer).unwrap()[0],
                source + 1
            );
            let message = Message::Command { id: 10, kind };
            assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
        }
    }
}

#[cfg(test)]
mod mosaic_float_wire_tests {
    use super::*;

    #[test]
    fn window_menu_ends_with_the_mosaic_capture_and_strip_fields_and_round_trips() {
        for (mosaic_floated, mosaic_can_toggle, capture_excluded, strip_floated, tail) in [
            (None, false, None, None, &[0, 0, 0, 0][..]),
            (Some(false), true, Some(false), None, &[1, 0, 1, 1, 0, 0]),
            (Some(true), false, Some(true), None, &[1, 1, 0, 1, 1, 0]),
            (None, false, None, Some(false), &[0, 0, 0, 1, 0]),
            (None, false, Some(false), Some(true), &[0, 0, 1, 0, 1, 1]),
        ] {
            let message = Message::WindowMenu {
                window: 300,
                x: 1,
                y: -1,
                maximized: true,
                above: false,
                sticky: true,
                workspace_left: false,
                workspace_right: true,
                mosaic_floated,
                mosaic_can_toggle,
                capture_excluded,
                strip_floated,
            };
            let frame = encode_frame(&message);
            // After the variant tag: the varint window id, the zigzag
            // position and the older flags, then what 0.89, 0.100 and 0.101 appended.
            assert_eq!(&frame[5..15], &[0xac, 0x02, 2, 1, 1, 0, 1, 0, 1, tail[0]]);
            assert_eq!(&frame[14..], tail);
            assert_eq!(decode_frame(&frame).unwrap(), message);
        }
    }

    #[test]
    fn toggle_mosaic_float_follows_the_0_87_quarter_tiling_actions() {
        let tag = |action: WindowAction| {
            let mut buffer = [0_u8; 16];
            postcard::to_slice(&action, &mut buffer).unwrap().to_vec()
        };
        let quarter = tag(WindowAction::ToggleTiledBottomRight)[0];
        assert_eq!(tag(WindowAction::ToggleMosaicFloat), [quarter + 1]);
        // 0.100 follows it (#1725).
        assert_eq!(tag(WindowAction::ToggleCaptureExclusion), [quarter + 2]);
        // 0.101 follows that (#1668).
        assert_eq!(tag(WindowAction::ToggleStripFloat), [quarter + 3]);
        let command = Message::Command {
            id: 1,
            kind: CommandKind::WindowAction {
                window: 300,
                action: WindowAction::ToggleMosaicFloat,
            },
        };
        assert_eq!(decode_frame(&encode_frame(&command)).unwrap(), command);
    }
}

#[cfg(test)]
mod strip_wire_tests {
    use super::*;

    fn layout(columns: Vec<StripColumn>, focused_column: Option<u32>) -> Message {
        Message::StripLayout {
            layout: Some(StripLayout {
                workspace: 1,
                columns,
                focused_column,
            }),
        }
    }

    fn column(windows: Vec<WindowId>) -> StripColumn {
        StripColumn {
            windows,
            width: 616,
        }
    }

    #[test]
    fn strip_actions_and_layout_are_appended_and_round_trip() {
        let command = |action| Message::Command {
            id: 1,
            kind: CommandKind::StripAction { action },
        };
        // Body: the message tag, the id, then the command's tag.
        let last = encode_frame(&Message::Command {
            id: 1,
            kind: CommandKind::FocusStripColumn { step: 1 },
        })[6];
        for (tag, action) in [
            StripAction::FocusColumnLeft,
            StripAction::FocusColumnRight,
            StripAction::MoveColumnLeft,
            StripAction::MoveColumnRight,
            StripAction::SetColumnWidth { width: 800 },
        ]
        .into_iter()
        .enumerate()
        {
            let frame = encode_frame(&command(action));
            assert_eq!(frame[6..8], [last + 1, tag as u8]);
            assert_eq!(decode_frame(&frame).unwrap(), command(action));
        }

        // StripLayout directly follows 0.96's InputSourceChanged.
        let last = encode_frame(&Message::InputSourceChanged { index: 0 })[4];
        for message in [
            Message::StripLayout { layout: None },
            layout(Vec::new(), None),
            layout(vec![column(vec![3, 9]), column(vec![4])], Some(1)),
        ] {
            let frame = encode_frame(&message);
            assert_eq!(frame[4], last + 1);
            assert_eq!(decode_frame(&frame).unwrap(), message);
        }
    }

    #[test]
    fn strip_layouts_out_of_bounds_are_refused_on_decode() {
        let most = layout(vec![column(vec![1; MAX_STRIP_WINDOWS])], Some(0));
        assert_eq!(decode_frame(&encode_frame(&most)).unwrap(), most);
        for (what, message) in [
            (
                "windows",
                layout(
                    vec![column(vec![1; MAX_STRIP_WINDOWS]), column(vec![2])],
                    None,
                ),
            ),
            ("empty column", layout(vec![column(Vec::new())], None)),
            ("focus", layout(vec![column(vec![1])], Some(1))),
        ] {
            assert!(decode_frame(&encode_frame(&message)).is_err(), "{what}");
        }
    }
}

#[cfg(test)]
mod strip_view_wire_tests {
    use super::*;

    const VIEW: StripView = StripView {
        columns: 3,
        focused: Some(2),
        start: 334,
        end: STRIP_VIEW_SCALE,
    };

    #[test]
    fn strip_view_follows_clipboard_consent_and_round_trips() {
        let previous = encode_frame(&Message::ClipboardConsent { request: None })[4];
        for (view, body) in [
            (Some(VIEW), &[1, 3, 1, 2, 0xce, 0x02, 0xe8, 0x07][..]),
            (None, &[0]),
        ] {
            let message = Message::StripView { view };
            let frame = encode_frame(&message);
            assert_eq!(frame[4], previous + 1);
            assert_eq!(&frame[5..], body);
            assert_eq!(decode_frame(&frame).unwrap(), message);
        }
    }

    #[test]
    fn strip_view_outside_its_strip_is_rejected() {
        for view in [
            StripView {
                columns: 0,
                focused: None,
                ..VIEW
            },
            StripView {
                focused: Some(3),
                ..VIEW
            },
            StripView {
                start: STRIP_VIEW_SCALE,
                ..VIEW
            },
            StripView {
                end: STRIP_VIEW_SCALE + 1,
                ..VIEW
            },
        ] {
            let frame = encode_frame(&Message::StripView { view: Some(view) });
            assert!(decode_frame(&frame).is_err(), "{view:?}");
        }
    }
}

#[cfg(test)]
mod window_sandboxes_wire_tests {
    use super::*;

    #[test]
    fn window_sandboxes_follow_strip_layout_and_round_trip() {
        let previous = encode_frame(&Message::StripLayout { layout: None })[4];
        for windows in [Vec::new(), vec![(7, "com.rioterm.Rio".to_owned())]] {
            let message = Message::WindowSandboxes { windows };
            let frame = encode_frame(&message);
            assert_eq!(frame[4], previous + 1);
            assert_eq!(decode_frame(&frame).unwrap(), message);
        }
    }

    #[test]
    fn oversized_window_sandboxes_are_rejected() {
        for windows in [
            vec![(1, "a".to_owned()); MAX_SANDBOXED_WINDOWS + 1],
            vec![(1, "a".repeat(MAX_TITLE_LEN + 1))],
        ] {
            let frame = encode_frame(&Message::WindowSandboxes { windows });
            assert!(decode_frame(&frame).is_err());
        }
    }
}

#[cfg(test)]
mod strip_minimap_wire_tests {
    use super::*;

    fn column(start: u32, end: u32, windows: &[WindowId]) -> StripMinimapColumn {
        StripMinimapColumn {
            start,
            end,
            windows: windows.to_vec(),
        }
    }

    /// Two columns, the second shared and selected.
    fn map() -> StripMinimap {
        StripMinimap {
            view: StripView {
                columns: 2,
                focused: Some(1),
                start: 100,
                end: STRIP_VIEW_SCALE,
            },
            columns: vec![column(8, 500, &[7]), column(508, 992, &[9, 4])],
        }
    }

    #[test]
    fn strip_minimap_follows_resize_popup_and_round_trips() {
        let previous = encode_frame(&Message::ResizePopup { popup: None })[4];
        for (map, body) in [
            (
                Some(map()),
                &[
                    1, 2, 1, 1, 100, 0xe8, 0x07, 2, 8, 0xf4, 0x03, 1, 7, 0xfc, 0x03, 0xe0, 0x07, 2,
                    9, 4,
                ][..],
            ),
            (None, &[0]),
        ] {
            let message = Message::StripMinimap { map };
            let frame = encode_frame(&message);
            assert_eq!(frame[4], previous + 1);
            assert_eq!(&frame[5..], body);
            assert_eq!(decode_frame(&frame).unwrap(), message);
        }
    }

    #[test]
    fn strip_minimap_at_its_bounds_round_trips() {
        let windows = vec![WindowId::MAX; MAX_STRIP_MINIMAP_WINDOWS];
        let count = MAX_STRIP_MINIMAP_COLUMNS as u32;
        let map = StripMinimap {
            view: StripView {
                columns: count,
                ..map().view
            },
            columns: (0..count).map(|i| column(i, i + 1, &windows)).collect(),
        };
        let message = Message::StripMinimap { map: Some(map) };
        assert_eq!(decode_frame(&encode_frame(&message)).unwrap(), message);
    }

    #[test]
    fn malformed_strip_minimaps_are_rejected() {
        let with = |edit: fn(&mut StripMinimap)| {
            let mut map = map();
            edit(&mut map);
            map
        };
        for (what, map) in [
            ("an invalid view", with(|m| m.view.focused = Some(2))),
            ("a column missing", with(|m| m.view.columns = 3)),
            ("a column too many", with(|m| m.view.columns = 1)),
            ("columns that overlap", with(|m| m.columns[1].start = 499)),
            ("columns out of order", with(|m| m.columns.reverse())),
            ("a column of no width", with(|m| m.columns[0].end = 8)),
            (
                "a column past the strip",
                with(|m| m.columns[1].end = STRIP_VIEW_SCALE + 1),
            ),
            ("an empty column", with(|m| m.columns[0].windows.clear())),
            (
                "too many windows",
                with(|m| m.columns[0].windows = vec![1; MAX_STRIP_MINIMAP_WINDOWS + 1]),
            ),
            (
                "too many columns",
                with(|m| {
                    let count = MAX_STRIP_MINIMAP_COLUMNS as u32 + 1;
                    m.view.columns = count;
                    m.columns = (0..count).map(|i| column(i, i + 1, &[1])).collect();
                }),
            ),
        ] {
            let frame = encode_frame(&Message::StripMinimap { map: Some(map) });
            assert!(decode_frame(&frame).is_err(), "{what}");
        }
    }
}
