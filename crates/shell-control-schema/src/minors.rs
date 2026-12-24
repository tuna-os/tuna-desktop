//! Every minor of the shell control protocol and what it added.
//!
//! This is the only list: [`ProtocolVersion::CURRENT`] is its last entry, and
//! no test name, test table or README repeats the number. A new message,
//! command or field claims no minor: it is a named feature (`src/features/`).
//! The rules are in `docs/api-stability.md`.
//!
//! [`ProtocolVersion::CURRENT`]: crate::ProtocolVersion::CURRENT

/// The minors of major 0, oldest first. The comment above each one says what
/// it added.
///
/// Postcard is positional: wherever an entry changes a struct, both peers
/// must ship together.
// One entry per line, each under its comment.
#[rustfmt::skip]
pub const MINORS: &[u16] = &[
    // `0.2` adds a per-window `activation_token` to `WindowInfo`. The
    // postcard body is positional, so the field addition is
    // wire-incompatible with `0.1` despite the minor bump; both sides
    // always ship from this workspace, and a mixed pair fails closed at
    // decode time.
    2,
    // `0.3` appends the compositor-to-shell `Overview` message (002
    // overview triggers). Enum variants serialize by index and the new
    // variant sits last, so earlier discriminants are untouched.
    3,
    // `0.4` appends the compositor-to-shell `Switcher` message (002 Alt-Tab
    // drive), again last for the same reason.
    4,
    // `0.5` appends the shell-to-compositor `CloseWindow` command (dock
    // quit), again last for the same reason.
    5,
    // `0.6` appends `locked` to the compositor-to-shell `Snapshot` and the
    // shell-to-compositor `Lock` command (session-lock). The struct field
    // sits last and the enum variant sits last, so earlier positions are
    // untouched; like `0.2`, the body is still wire-incompatible with older
    // peers despite the minor bump, and both sides always ship from this
    // workspace.
    6,
    // `0.7` appends the compositor-to-shell `Outputs` message
    // (multi-monitor inventory), again last for the same reason.
    7,
    // `0.8` appends the compositor-to-shell `Environment` message (session
    // variables such as `DISPLAY` once XWayland is up), again last for the
    // same reason.
    8,
    // `0.9` appends the shell-to-compositor `SetIdleTimeout` command
    // (GNOME's idle and lock settings, #63), again last.
    9,
    // `0.10` appends the shell-to-compositor `SetOverviewSearch` command
    // (search hides the workspace view, as in GNOME), again last.
    10,
    // `0.11` appends the shell-to-compositor `SetInputSettings` command
    // (GNOME's keyboard, touchpad and mouse settings), again last.
    11,
    // `0.12` appends the shell-to-compositor `SetOverviewAppGrid` command
    // (the app grid shrinks the workspaces to thumbnails along the top, as
    // in GNOME), again last.
    12,
    // `0.13` appends the compositor-to-shell `OverviewPreviews` message
    // (where each window preview sits, so the shell can draw GNOME's app
    // icons, captions and close buttons on them), again last.
    13,
    // `0.14` appends the shell-to-compositor `Unlock` command (the lock
    // screen's password, verified by the compositor), again last.
    14,
    // `0.15` appends the shell-to-compositor `SetAccelerators` command and
    // the compositor-to-shell `AcceleratorActivated` message
    // (org.gnome.Shell's GrabAccelerators for gnome-settings-daemon's media
    // keys), again last.
    15,
    // `0.16` appends the compositor-to-shell `WindowMenu` message and the
    // shell-to-compositor `WindowAction` command (GNOME's window menu),
    // again last.
    16,
    // `0.17` appends the compositor-to-shell `WorkspacePopup` message
    // (GNOME's workspace switcher popup), again last.
    17,
    // `0.18` appends `Maximize`, `ToggleTiledLeft` and `ToggleTiledRight`
    // to `WindowAction` and the shell-to-compositor `SwitchInputSource`
    // command (GNOME's rebindable window-manager keys), again last.
    18,
    // `0.19` appends `StepWindow` and `Key` to `SwitcherAction` and the
    // shell-to-compositor `SetSwitcherThumbnails` command (GNOME's window
    // thumbnails in the Alt+Tab switcher), again last.
    19,
    // `0.20` appends the shell-to-compositor `SetSwitcherKeys` command
    // (GNOME's rebindable switcher keys), again last.
    20,
    // `0.21` appends `enable_animations` to `InputSettings`. Like earlier
    // positional struct extensions, the postcard body changes and both
    // sides ship together from this workspace.
    21,
    // `0.22` appends shortcut inhibition consent requests and responses.
    22,
    // `0.23` appends window/cycle switcher actions and pointer output.
    23,
    // `0.24` appends window-backed icon metadata to WindowInfo. Postcard
    // positional structs require peers to upgrade together.
    24,
    // `0.25` appends mouse/touchpad handedness to InputSettings. Both peers
    // ship together because the postcard body is positional.
    25,
    // `0.26` appends the shell text direction to InputSettings. Both
    // positional postcard peers ship together.
    26,
    // `0.27` appends hardware Screen Reader preference/status messages.
    27,
    // `0.28` replaces `InputSettings::enable_animations` with `motion`,
    // GNOME's three-state motion policy plus its slow-down factor. The
    // positional postcard body changes, so both peers ship together.
    28,
    // `0.29` appends private screenshot selection pointer movement.
    29,
    // `0.30` appends live sound/bell and attached-modal brightness
    // preferences.
    30,
    // `0.31` appends workspace and edge-tiling preferences.
    31,
    // `0.32` appends trusted dash icon targets for minimize/restore.
    32,
    // `0.33` appends cursor theme, size, locate-pointer and its keysym
    // preference.
    33,
    // `0.34` appends keyboard accessibility aids and toggle notifications.
    34,
    // `0.35` appends atomic wellbeing scene effects.
    //
    // `CommandKind::SetWellbeingEffects { grayscale: bool, fade: bool }`
    // appends a single atomic command. Earlier command indices, 0.34
    // keyboard/cursor fields, and strict trailing-byte rejection remain
    // intact. Both booleans are required; postcard rejects values other
    // than 0/1. The authenticated shell sends the full pair initially and
    // whenever wellbeing state changes. The compositor owns the
    // three-second entry animation and immediate exit; the cursor is
    // excluded.
    35,
    // `0.36` appends GNOME's pointer accessibility aids to `InputSettings`,
    // the shell-to-compositor `SetDwellClickType` command and the
    // compositor-to-shell `DwellClickType` and `PointerTimeout` messages
    // (hover click's chooser and GNOME's pie timer). Positional: both peers
    // ship together.
    //
    // `InputSettings::pointer_aids` (GNOME's
    // `org.gnome.desktop.a11y.mouse`) is appended after `keyboard_aids`;
    // `CommandKind::SetDwellClickType` is appended for the hover-click
    // chooser, and the compositor reports `Message::DwellClickType` and
    // `Message::PointerTimeout` (pie timer) as the last two message
    // variants. Positional: both peers ship together.
    36,
    // `0.37` appends NativeOutputInventory without altering OutputInfo.
    //
    // `Message::NativeOutputInventory { outputs: Vec<NativeOutputInfo> }`
    // appends the compositor-owned DRM connector identity (char-device
    // rdev, connector object ID and canonical sysfs object) for each lit
    // native output. `OutputInfo` and the `Outputs` message are
    // byte-for-byte unchanged. The compositor sends it only to peers
    // advertising minor 37 or later; an empty list explicitly revokes
    // earlier authority, and nested sessions never send a non-empty one.
    // Decoding rejects more than 64 records
    // (`DecodeError::CollectionTooLong`).
    37,
    // `0.38` appends typed accelerator grabs (`SetAcceleratorGrabs`) and
    // `AcceleratorDeactivated`.
    //
    // `CommandKind::SetAcceleratorGrabs { grabs: Vec<AcceleratorGrab> }`
    // and `Message::AcceleratorDeactivated { action, time, mode }` append
    // in 0.38: atomic grab replacement with GNOME's `IGNORE_AUTOREPEAT` and
    // `TRIGGER_RELEASE` flags (`SUPPORTED_GRAB_FLAGS`; anything else, or
    // more than `MAX_ACCELERATORS`, fails decoding), and the release of a
    // `TRIGGER_RELEASE` grab's press. The legacy `SetAccelerators` body is
    // unchanged.
    //
    // The compositor sends release events only to peers advertising minor
    // 38 or later and rejects typed grabs from older peers.
    // `NativeOutputInventory` stays at its shipped 0.37 position; this
    // slice adds no monitor-identity or brightness journal messages.
    38,
    // `0.39` appends the mouse acceleration profile to InputSettings.
    39,
    // `0.40` appends GNOME's per-device-class touchpad, mouse, trackball
    // and pointing-stick settings to InputSettings (send-events, click
    // method, scroll methods, tap options, middle-click emulation,
    // scroll-wheel emulation and per-class acceleration).
    // `MouseAccelProfile` becomes `PointerAccelProfile`.
    40,
    // `0.41` appends mutter's `center-new-windows` to InputSettings.
    41,
    // `0.42` appends GNOME's display-change confirmation:
    // compositor-to-shell `ConfirmDisplayChange` and shell-to-compositor
    // `CompleteDisplayChange`.
    //
    // Display-change confirmation (0.42): `Message::ConfirmDisplayChange {
    // timeout_secs }` (sent only to peers advertising minor >=42) asks the
    // shell for GNOME's "Keep these display settings?" dialog; the shell
    // answers with `CommandKind::CompleteDisplayChange { keep }`.
    42,
    // `0.43` appends GNOME's on-screen keyboard (#349): the
    // shell-to-compositor `OskInput` command (typing into the focused
    // client) and the compositor-to-shell `OnScreenKeyboard` message
    // (input-method focus, the input-panel request and touch-mode
    // auto-show).
    43,
    // `0.44` appends the lock screen's authentication conversation (GDM's
    // UserVerifier shape): shell-to-compositor `BeginVerification`,
    // `AnswerQuery` and `CancelVerification`, and compositor-to-shell
    // `AuthEvent`.
    //
    // Lock-screen authentication conversation (0.44), GDM's UserVerifier
    // shape: `CommandKind::BeginVerification { service }`
    // (`AuthService::Password` or `Fingerprint`) starts one conversation
    // for the session's own user and is answered once (`Applied` =
    // unlocked, `Denied` = stopped); `Message::AuthEvent { request,
    // service, event }` (peers >=44 only) carries its `Info`, `Problem`,
    // `Query { sequence, question, secret }`, `FingerprintScan { swipe }`
    // and `Unavailable` steps; `CommandKind::AnswerQuery { service,
    // sequence, answer }` answers one query (`encode_answer_frame` wipes
    // its single buffer); `CancelVerification` stops them all. Texts are
    // bounded by `MAX_AUTH_TEXT_LEN`.
    44,
    // `0.45` appends drawing-tablet shell UI (P-IN-05): compositor-to-shell
    // `ShowOsd`, `ShowPadOsd`, `PadOsdLabels`, `PadOsdInput`, `ClosePadOsd`
    // and shell-to-compositor `RequestPadOsd`, `PadOsdClosed`.
    45,
    // `0.46` appends compositor-to-shell `SeatTouchMode` (the seat's
    // touch-mode, which picks the unlock dialog's hint text, #502).
    46,
    // `0.47` appends `opacity` to `SwitcherThumbnail` (the switcher's
    // window images fade with their GTK frame, altTab.js 51
    // THUMBNAIL_FADE_TIME and switcherPopup.js POPUP_FADE_OUT_TIME) and the
    // shell-to-compositor `CloseMenuUnanimated` command (panelMenu.js 51
    // `vfunc_hide`: a hidden panel button's menu closes without
    // BoxPointer's close).
    47,
    // `0.48` appends the compositor-to-shell `WorkspaceProgress` message (a
    // finger-following workspace swipe's position, for the Activities dots,
    // #596).
    //
    // Workspace swipe progress (0.48): `Message::WorkspaceProgress {
    // position, duration_us }` (peers >=48 only) carries a finger-following
    // workspace swipe's position in `WORKSPACE_PROGRESS_SCALE`ths of a
    // workspace on begin, each update and release (with the settle
    // duration), so the shell's Activities dots follow the fingers as GNOME
    // 51's do.
    48,
    // `0.49` appends the compositor-to-shell `OverviewSwipe` message (the
    // overview controls state a touchpad swipe holds or settles, so the
    // shell's app grid follows it, #593).
    //
    // Overview swipe (0.49): `Message::OverviewSwipe { state, settle_us }`
    // (peers >=49 only) carries GNOME's overview controls state while a
    // touchpad swipe holds it (`settle_us: None`) and where and how fast
    // its release settles, in `OVERVIEW_STATE_SCALE`ths up to
    // `MAX_OVERVIEW_STATE` (the app grid); the shell's app grid follows it
    // above the window picker.
    49,
    // `0.50` appends mutter's close dialog for windows that stopped
    // answering pings (#1035): compositor-to-shell `ShowCloseDialog` and
    // `HideCloseDialog`, and the shell-to-compositor `RespondCloseDialog`
    // (gnome-shell's Force Quit / Wait).
    //
    // Close dialog (0.50): `Message::ShowCloseDialog { window, app_id,
    // connector, x, y, width, height }` (peers >=50 only) asks for
    // gnome-shell's "“%s” Is Not Responding" dialog over a window that
    // missed mutter's `check-alive-timeout`, resent as the window moves;
    // `HideCloseDialog { window }` dismisses it (a late pong, the window
    // gone or hidden, the lock). The shell answers
    // `CommandKind::RespondCloseDialog { window, response }` with
    // `CloseDialogResponse::ForceClose` or `Wait`. Texts are bounded by
    // `MAX_TITLE_LEN`, sides by `MAX_CLOSE_DIALOG_SIDE`.
    50,
    // `0.51` appends the compositor-to-shell `LockScreenShown` message (the
    // lock curtain has landed, screenShield.js `_lockScreenShown`): the
    // shell reports the screen saver active only then, because
    // gnome-settings-daemon blanks the screen on `ActiveChanged(true)`.
    //
    // Lock screen shown (0.51): `Message::LockScreenShown { shown }` (peers
    // >=51 only) says the session is locked and the lock curtain has landed
    // (screenShield.js `_lockScreenShown`); `false` once it unlocks. The
    // shell reports `org.gnome.ScreenSaver` active only while it is shown,
    // because gnome-settings-daemon blanks the screen on
    // `ActiveChanged(true)`.
    51,
    // `0.52` appends the shell-to-compositor `DeclareBusName` command: the
    // supervised shell names its session-bus connection over this
    // pidfd-pinned socket, and the compositor recognises the shell on D-Bus
    // by that unique name only (ADR 0010).
    //
    // Shell bus identity (0.52): `CommandKind::DeclareBusName { unique_name
    // }` (peers >=52 only) names the shell's session-bus connection. The
    // compositor admits D-Bus capture and Introspect calls as the shell
    // only from names the supervised shell's pidfd-pinned control session
    // declared, and denies the command from any other session (ADR 0010).
    52,
    // `0.53` appends mutter's `auto-maximize` and `overlay-key` to
    // InputSettings and the shell-to-compositor `BeginStartupSequence` (an
    // app launch's startup sequence: the busy cursor until its window
    // maps).
    //
    // Mutter preferences and launches (0.53):
    // `InputSettings::auto_maximize` and `overlay_key` (mutter's
    // `auto-maximize` and `overlay-key`), and
    // `CommandKind::BeginStartupSequence { app_id, wm_class }` (peers >=53
    // only): an app launch's startup sequence, the busy cursor until a
    // window of the app maps or 15 s pass. Strings are bounded by
    // `MAX_TITLE_LEN`.
    53,
    // `0.54` appends the active remote access grants (GNOME 51
    // `status/remoteAccess.js` over mutter's `MetaRemoteAccessHandle`s):
    // compositor-to-shell `RemoteAccess` and the shell-to-compositor
    // `StopRemoteAccess` (#1162 F2).
    //
    // Remote access (0.54): `Message::RemoteAccess { handles }` (peers >=54
    // only) carries every active grant whole whenever the set changes, as
    // `RemoteAccessHandle { kind, id, owner, owner_name, recording, targets
    // }` (mutter's `MetaRemoteAccessHandle`:
    // `RemoteAccessKind::ScreenCast`, `RemoteDesktop` or `InputCapture`;
    // `RemoteAccessOwner::Shell`, `Portal` or `RemoteDesktopDaemon`;
    // `RemoteAccessTarget::Monitor`, `Window`, `Area` or `Input`). The
    // shell's Stop answers `CommandKind::StopRemoteAccess { kind, id }`,
    // which revokes that grant permanently. Bounded by
    // `MAX_REMOTE_ACCESS_HANDLES`, `MAX_REMOTE_ACCESS_TARGETS` and
    // `MAX_TITLE_LEN`.
    54,
    // `0.55` appends the shell-to-compositor `WakeUpScreen` command (a
    // notification wakes the locked, blanked screen, #348).
    //
    // Screen wake (0.55): `CommandKind::WakeUpScreen` lifts the idle fade
    // off the locked, blanked screen when a notification reaches the lock
    // screen's list (screenShield.js `_wakeUpScreen`); it is `Denied` while
    // unlocked, never unlocks and does not count as user activity.
    55,
    // `0.56` appends GNOME's per-class `custom-accel-config` curves and the
    // touchpad `disable-while-typing-timeout` to InputSettings (#343).
    //
    // Custom acceleration and typing timeout (0.56):
    // `InputSettings::custom_accel` (`CustomAccelConfigs`, one
    // `CustomAccelCurve { step, speeds }` per pointer class, GNOME's
    // `custom-accel-config`) and
    // `InputSettings::disable_while_typing_timeout_ms` are appended after
    // `overlay_key`. A class whose profile is `Custom` gets its curve after
    // `CustomAccelCurve::or_mutter_fallback`; a curve libinput rejects
    // leaves the device default. Positional: both peers ship together.
    56,
    // `0.61` (provisional: 0.57-0.60 are reserved for other open changes)
    // appends GNOME's bottom-edge OSK drag: compositor-to-shell
    // `OskGesture` (`ShellEdgeDragGesture` progress, activate, cancel).
    61,
    // `0.62` appends text-input-v3 version 2's input-panel OFF request:
    // compositor-to-shell `HideInputPanel`, sent after the
    // `OnScreenKeyboard` update it belongs to.
    //
    // Input-panel OFF (0.62): `Message::HideInputPanel` (peers >=62 only)
    // follows the `OnScreenKeyboard` update of a text-input-v3 version 2
    // client's `hide_input_panel`, so the shell's keyboard closes at once.
    62,
    // `0.63` appends compositor-to-shell `WindowNearPanel`: whether a
    // window reaches the GTK shell's top bar, which the opt-in shell blur
    // makes opaque again (Blur my Shell's window proximity).
    //
    // Window near the top bar (0.63): `Message::WindowNearPanel { near }`
    // (peers >=63 only) says whether a normal window or dialog on the
    // active workspace reaches within `PANEL_PROXIMITY_MARGIN` (5) logical
    // pixels of the GTK top bar's bottom edge, Blur my Shell's window
    // proximity rule; the shell's opt-in blur turns the bar opaque while it
    // holds.
    63,
    // `0.64` appends compositor-to-shell `WindowAttention`: a window's
    // mutter `demands-attention` and `urgent` flags, for gnome-shell's
    // "“%s” is ready" notification (`windowAttentionHandler.js`).
    //
    // Window attention (0.64): `Message::WindowAttention { window,
    // demands_attention, urgent }` (peers >=64 only) carries mutter's
    // `demands-attention` (a refused xdg-activation, an X11
    // `_NET_WM_STATE_DEMANDS_ATTENTION`) and `urgent` (the X11 urgency
    // hint) for every flagged window the taskbar does not skip, on change
    // and in each handshake; the shell posts gnome-shell's "“%s” is ready"
    // notification.
    64,
    // `0.65` appends `xkb_model` (`org.gnome.desktop.input-sources
    // xkb-model`) to InputSettings (#346).
    //
    // Keyboard model (0.65): `InputSettings.xkb_model` carries
    // `org.gnome.desktop.input-sources xkb-model`; empty keeps xkbcommon's
    // default, and a model the installed rules lack falls back to it in the
    // compositor.
    65,
    // `0.66` appends the `Smartcard` lock-screen authentication service
    // (GDM's `gdm-smartcard`, #366): a new `AuthService` variant.
    //
    // Smart-card unlock (0.66): `AuthService::Smartcard` (appended) starts
    // the lock screen's PIN conversation on the `tuna-lock-smartcard` PAM
    // service (`pam_sss`). It uses the password conversation's relay and
    // Slot, so it excludes the password service while it runs; the
    // compositor enforces `org.gnome.login-screen
    // enable-smartcard-authentication`.
    66,
    // `0.67` appends compositor-to-shell `OverviewWindowDrag`: whether a
    // window preview is being dragged in the overview, for the dash's drag
    // fade (#499).
    //
    // Overview window drag (0.67): `Message::OverviewWindowDrag { dragging
    // }` (peers >=67 only) says whether a window preview is being dragged
    // in the overview; sent on change and in a handshake only while a drag
    // runs. The shell fades the dash to opacity 128 and back (gnome-shell
    // `dash.js` `_onWindowDragBegin`, 125 ms ease-out-quad).
    67,
    // `0.68` appends GNOME's on-screen keyboard surrounding-text features
    // (#1201): compositor-to-shell `OskAutoShift` (the Shift decision of
    // `_updateLevelFromHints` for an auto-capitalised field, never the
    // text) and the `OskInput::Delete` variant (`toggleDelete`: the
    // compositor deletes character by character, then word by word).
    //
    // OSK text features (0.68, #1201): `Message::OskAutoShift { shift }`
    // (peers >=68 only) carries the shift level of GNOME's
    // `_updateLevelFromHints` for the focused field. `Some(true)` is a
    // sentence start, `Some(false)` is not, and `None` is a field without
    // the hint. The text of the field stays in the compositor. The
    // shell-to-compositor `OskInput::Delete { enabled }` is
    // `KeyboardController.toggleDelete`. The compositor refuses it from a
    // shell with an older minor.
    68,
    // `0.69` appends GNOME's remaining window-manager key actions to
    // `WindowAction` (`ToggleFullscreen`, `Raise`, `Lower`, `RaiseOrLower`,
    // `MaximizeVertically`, `MaximizeHorizontally`, `MoveToMonitor`,
    // `MoveTo` and `ToggleShowDesktop`).
    //
    // Window-manager keys (0.69): `WindowAction` gains `ToggleFullscreen`,
    // `Raise`, `Lower`, `RaiseOrLower`, `MaximizeVertically`,
    // `MaximizeHorizontally`, `MoveToMonitor`, `MoveTo` and
    // `ToggleShowDesktop` (window id ignored), GNOME 51's remaining
    // `org.gnome.desktop.wm.keybindings` actions.
    69,
    // `0.70` appends compositor-to-shell `DockOverlap`: which windows reach
    // the shell's dock on one output, for Dash to Dock's intellihide.
    //
    // Dock overlap (0.70): `Message::DockOverlap { output, any,
    // focused_app, maximized, fullscreen }` (peers >=70 only) says which
    // windows on the active workspace intersect the shell's dock surface on
    // `output`, for Dash to Dock's intellihide modes, on change and in each
    // handshake.
    70,
    // `0.71` appends the shell-to-compositor `SetBlurWindows` command: the
    // windows blurred behind as a whole (Blur my Shell's applications).
    //
    // Blur behind whole windows (0.71): `CommandKind::SetBlurWindows {
    // apps, all, except }` names the windows the compositor blurs behind
    // though their clients ask for no region (Blur my Shell's
    // applications), matched on the app id or its last dot-separated part.
    71,
    // `0.72` appends `SetBlurStyle` (Blur my Shell's sigma and brightness).
    //
    // Blur look (0.72): `CommandKind::SetBlurStyle { sigma,
    // brightness_milli }` carries Blur my Shell's sigma and brightness for
    // the shell's surfaces and the windows of `SetBlurWindows`.
    72,
    // `0.73` appends `SetDockPressure` and compositor-to-shell
    // `DockPressure` (Dash to Dock's pressure reveal).
    //
    // Dock pressure (0.73): `CommandKind::SetDockPressure { threshold }`
    // makes a hidden dock's edge strip a pointer barrier; the compositor
    // answers a push past it with `Message::DockPressure { output }` (peers
    // >=73).
    73,
    // `0.74` appends `color_filter` to InputSettings: Tuna's colour-vision
    // filter (`org.tuna.shell.color-filter`, #1643).
    //
    // Colour filter (0.74): `InputSettings.color_filter` carries Tuna's
    // colour-vision filter (`org.tuna.shell.color-filter`, #1643), drawn by
    // the compositor as a screen-wide colour transform.
    74,
    // `0.75` appends `SetClipboardHistory` and `ClipboardHistory` commands
    // and the compositor-to-shell `ClipboardHistory` and
    // `ClipboardRevealed` messages (clipboard history, #1556).
    //
    // Clipboard history (0.75, extended 0.80):
    // `CommandKind::SetClipboardHistory { enabled, max_items, max_age_secs,
    // sensitive_max_age_secs }` and `CommandKind::ClipboardHistory { action
    // }` (activate, remove, clear, clear the clipboard, reveal, prepare
    // edit, edit); the compositor sends `Message::ClipboardHistory {
    // current, items }`, `ClipItem` previews of at most 1 KiB (never a
    // sensitive item's text) plus optional `ClipThumbnail` RGBA8 thumbnails
    // up to 96x96 for image entries (0.80), and answers a reveal with
    // `Message::ClipboardRevealed { id, text }` (a `Secret`, at most 64
    // KiB) (peers >=80).
    75,
    // `0.76` appends `shake_to_find` to InputSettings: Tuna's shake to find
    // the pointer (`org.tuna.shell.pointer shake-to-find`, #1647).
    //
    // Shake to find the pointer (0.76): `InputSettings.shake_to_find`
    // carries `org.tuna.shell.pointer shake-to-find` (#1647); the
    // compositor detects the shake and enlarges the cursor it draws.
    76,
    // `0.77` appends GNOME's switch-monitor popup (#1195): the
    // shell-to-compositor `SwitchMonitor` command and the
    // compositor-to-shell `MonitorSwitch` state (can switch, built-in panel
    // present, switch configuration in effect).
    //
    // Switch monitor (0.77): `Message::MonitorSwitch { can_switch,
    // has_builtin, current }` (peers >=77 only) is what GNOME's
    // switch-monitor popup reads from mutter (`can_switch_config`,
    // `has_builtin_panel`, `get_switch_config`), sent on connect and on
    // change; the shell answers `CommandKind::SwitchMonitor { config:
    // MonitorSwitchConfig }` and the compositor applies mutter's layout for
    // it as a temporary configuration.
    77,
    // `0.78` appends `SetActivitiesBounds`: where the shell drew
    // Activities, so the compositor's Activities press follows it when an
    // extension's menu sits ahead of it.
    //
    // Activities bounds (0.78): `CommandKind::SetActivitiesBounds { start,
    // width }` tells the compositor where the shell drew Activities, so its
    // overview press follows the button when an extension menu sits first.
    78,
    // `0.79` appends `CommandKind::RotateMonitor`: Mutter's
    // `rotate-monitor` (`XF86RotateWindows`, #1536), rotating the built-in
    // panel to its next transform as a temporary display configuration.
    //
    // Rotate monitor (0.79): `CommandKind::RotateMonitor` (peers >=79)
    // steps the built-in panel to its next transform as a temporary display
    // configuration (`org.gnome.mutter.keybindings rotate-monitor`, #1536).
    79,
    // `0.80` appends `ClipboardHistoryAction::PrepareEdit`,
    // `ClipboardHistoryAction::Edit`, and `ClipItem::thumbnail`
    // (`Option<ClipThumbnail>`, <= 96x96 RGBA8) and raises
    // `MAX_CLIP_REVEAL` to 64 KiB so the Edit sub-view can load and save
    // full text (#1556).
    80,
    // `0.81` appends `CommandKind::SetOverviewBlur`: Blur my Shell's
    // overview component, the wallpaper blurred behind the overview.
    //
    // Overview blur (0.81): `CommandKind::SetOverviewBlur { enabled, sigma,
    // brightness_milli }` (peers >=80) has the compositor draw the
    // wallpaper blurred and dimmed behind the overview, as Blur my Shell's
    // overview component does (`org.tuna.shell.blur overview`).
    81,
    // `0.82` appends `SetClipboardHistoryClients` and `ClipboardConsent`
    // commands and the compositor-to-shell `ClipboardConsent` message
    // (`org.tuna.Shell.ClipboardHistory1` client grants, #1651).
    //
    // Clipboard history D-Bus grants (0.82):
    // `CommandKind::SetClipboardHistoryClients { allowed, denied }` keeps
    // the compositor synced with `org.tuna.shell.launcher`
    // `clipboard-history-allowed-clients` and
    // `clipboard-history-denied-clients`; `Message::ClipboardConsent {
    // request }` asks the shell to prompt for `read-clipboard-history`
    // access (peers >=82), and `CommandKind::ClipboardConsent { request,
    // allow }` answers it (#1651).
    82,
    // `0.83` appends `CommandKind::SetBlurEffects`: the colour, noise and
    // saturation effects of Blur my Shell's pipeline (#1945).
    //
    // Blur effects (0.83): `CommandKind::SetBlurEffects { effects:
    // PlainBlurEffects }` (peers >=83) carries the colour (RGBA thousandths
    // and a blend mode in Blur my Shell's dropdown order), noise and
    // saturation of the bar's pipeline; every field is bounded
    // (`BlurEffects::is_valid`) and `BlurEffects::NEUTRAL` draws nothing
    // (#1945).
    83,
    // `0.84` appends `CommandKind::WorkspaceEdge`: a workspace key the
    // shell resolved to the first or last workspace (#1726).
    //
    // Workspace edge (0.84): `CommandKind::WorkspaceEdge { direction }`
    // (peers >=84) tells the compositor a workspace key ran into the first
    // (-1) or last (1) workspace, so it can bump the strip (#1726).
    84,
    // `0.85` appends the opt-in `corner_tiling` preference to
    // `WorkspacePolicy` (`org.tuna.shell.wm corner-tiling`).
    //
    // Corner tiling (0.85): appends `WorkspacePolicy::corner_tiling` (peers
    // >=85).
    85,
    // `0.86` appends `CommandKind::SetBlurPartStyle`: one blur style per
    // shell part (#1945).
    //
    // Per-part blur (0.86): `CommandKind::SetBlurPartStyle { style:
    // PlainBlurPartStyle }` (peers >=86) gives one shell part (`BlurPart`:
    // panel, dash-to-dock, popup, appfolder, applications) its sigma,
    // brightness and effects; layer surfaces are classed by namespace
    // (`BlurPart::of_namespace`); a part never sent keeps the
    // `SetBlurStyle` look (#1945).
    86,
    // `0.87` appends `ToggleTiledTopLeft`, `ToggleTiledTopRight`,
    // `ToggleTiledBottomLeft` and `ToggleTiledBottomRight` to
    // `WindowAction` (the optional quarter-tiling keys, #1644).
    //
    // Quarter tiling keys (0.87): appends
    // `WindowAction::ToggleTiledTopLeft`, `ToggleTiledTopRight`,
    // `ToggleTiledBottomLeft` and `ToggleTiledBottomRight` (peers >=87,
    // #1644).
    87,
    // `0.88` appends `AuthEvent::ChoiceQuery`: a list a PAM module offers
    // through GDM (which certificate of a smart card), answered with
    // `AnswerQuery` carrying the chosen key (#366).
    //
    // Lock-screen choice list (0.88): `AuthEvent::ChoiceQuery { sequence,
    // prompt, choices }` (appended, peers >=88) offers (key, label) pairs
    // in order, such as the certificates of a smart card (GDM's
    // `ChoiceList` extension); `AnswerQuery` answers it with the chosen
    // key, and the compositor drops a key it did not offer.
    // `auth_choices_valid` bounds it (`MAX_AUTH_CHOICES`,
    // `MAX_AUTH_CHOICE_LEN`, at least one choice, no key twice); decoding
    // refuses anything else (#366).
    88,
    // `0.89` appends `ToggleMosaicFloat` to `WindowAction` and
    // `mosaic_floated` and `mosaic_can_toggle` to `WindowMenu` (Mosaic's
    // float/tile toggle, #2038).
    //
    // Mosaic float toggle (0.89): appends `WindowAction::ToggleMosaicFloat`
    // and `Message::WindowMenu`'s `mosaic_floated` and `mosaic_can_toggle`
    // (peers >=89, #2038).
    89,
    // `0.90` appends `CommandKind::SetLockBlur`: Blur my Shell's lockscreen
    // component, the lock background's blur and brightness (#1946).
    //
    // Lock-screen blur (0.90): `CommandKind::SetLockBlur { enabled, sigma,
    // brightness_milli }` (peers >=90) draws the lock background with Blur
    // my Shell's lockscreen pipeline, never brighter than GNOME's 0.65; not
    // enabled it is GNOME 51's own look (#1946).
    90,
    // `0.91` appends `CommandKind::SetRefractedBlurEffects` and
    // `CommandKind::SetRefractedBlurPartStyle`: the 0.83 and 0.86 blur
    // commands with the lens and tint of Blur my Shell's refraction effect
    // (#2244). The older two keep their bytes, for 0.90 peers.
    //
    // Refraction (0.91): `CommandKind::SetRefractedBlurEffects { effects:
    // BlurEffects }` and `CommandKind::SetRefractedBlurPartStyle { style:
    // BlurPartStyle }` (peers >=91) are the 0.83 and 0.86 commands with a
    // `BlurRefraction { strength_milli, edge_size, tint_rgba_milli }`: the
    // lens along the edge of a blurred shape and its tint, bounded
    // (`BlurRefraction::is_valid`); `BlurRefraction::NEUTRAL` draws
    // nothing. The older two keep their bytes (`PlainBlurEffects`,
    // `PlainBlurPartStyle`): a 0.90 shell's still decode, and the shell
    // sends them to a 0.90 compositor (#2244).
    91,
    // `0.92` appends `AuthService::WebLogin` and `AuthEvent::WebLogin`:
    // logging in online from the lock screen through GDM (SSSD's `eidp`),
    // answered with an empty `AnswerQuery` (#366).
    //
    // Lock-screen web login (0.92): `AuthService::WebLogin` and
    // `AuthEvent::WebLogin { sequence, button, message, url, code }` (both
    // appended, peers >=92) offer SSSD's `eidp` login through GDM.
    // `AnswerQuery` answers it with an empty answer once the user is done;
    // anything else is dropped, and only GDM's result unlocks.
    // `web_login_valid` bounds it (`MAX_WEB_LOGIN_LABEL_LEN`,
    // `MAX_WEB_LOGIN_URL_LEN`, `MAX_AUTH_TEXT_LEN`, an http or https URL);
    // decoding refuses anything else, and `Debug` never shows its texts
    // (#366).
    92,
    // `0.93` appends `CommandKind::PowerOffMonitors`: Tuna's optional
    // `power-off-monitors` key (#2031), turning the displays off until the
    // next input.
    //
    // Power off monitors (0.93): `CommandKind::PowerOffMonitors` (peers
    // >=93) turns the displays off until the next input
    // (`org.tuna.shell.keybindings power-off-monitors`, #2031).
    93,
    // `0.94` appends compositor-to-shell `StripView`: where scroll mode's
    // view is in the active workspace's strip, for the top bar's position
    // bar (#2010).
    //
    // Strip position (0.94): `Message::StripView { view: Option<StripView>
    // }` (compositor to shell, peers >=94) tells the top bar's position bar
    // how many columns the active workspace's scroll-mode strip has, which
    // one is focused and which part of the strip is in view, in thousandths
    // (`STRIP_VIEW_SCALE`). `None` outside scroll mode, on an empty strip
    // and while locked (#2010).
    94,
    // `0.95` appends `CommandKind::SetParentalLock`: the parental session
    // limit is reached, so the compositor refuses to unlock (#1637).
    //
    // Parental lock (0.95): `CommandKind::SetParentalLock { locked }`
    // (peers >=95) says whether the parental session limit is reached.
    // While it is, the compositor refuses to unlock, after a successful
    // authentication and on logind's `Unlock`; only an explicit `locked:
    // false` clears it (#1637).
    95,
    // `0.96` appends `CommandKind::SetInputSource` and
    // `Message::InputSourceChanged`: the keyboard layout by index, both
    // ways, so the shell and the compositor cannot drift apart (#346).
    // `SwitchInputSource` keeps its bytes, for the greeter.
    //
    // Input source by index (0.96): `CommandKind::SetInputSource { index }`
    // locks the keymap's layout `index` (one outside the keymap changes
    // nothing), and `Message::InputSourceChanged { index }` (both appended,
    // peers >=96) reports a layout an XKB group toggle locked, never the
    // shell's own commands or a keymap reload. `SwitchInputSource` keeps
    // its bytes for the greeter (#346).
    96,
    // `0.97` appends `CommandKind::FocusStripColumn`: a wheel step over the
    // top bar moves between scroll mode's columns (#2010).
    //
    // Focus strip column (0.97): `CommandKind::FocusStripColumn { step }`
    // (peers >=97) focuses the column to the right (positive `step`) or
    // left (negative) of the focused one in scroll mode, for a wheel over
    // the top bar. Only the sign is read; 0 is denied, and so is any step
    // while locked (#2010).
    97,
    // `0.98` appends `AuthService::Passkey` and `AuthEvent::Passkey`:
    // SSSD's passkey on the lock screen through GDM, on web login's
    // conversation (#366).
    //
    // Lock-screen passkey (0.98): `AuthService::Passkey` and
    // `AuthEvent::Passkey { sequence, key_connected, init_instruction,
    // pin_prompt, pin_attempts, touch_instruction }` (both appended, peers
    // >=98) offer SSSD's passkey on the conversation `WebLogin` begins;
    // `BeginVerification` of `Passkey` is refused. `AnswerQuery` of
    // `Passkey` carries the PIN once, only when `key_connected`; an answer
    // to the passkey or to the web login of the same request uses up both.
    // `passkey_valid` bounds its texts. SSSD's challenge, kerberos value
    // and mechanism id stay in the compositor (#366).
    98,
    // `0.99` appends `CommandKind::StripAction` and compositor-to-shell
    // `StripLayout`: focus, move and resize scroll-mode columns, and read
    // the column layout (#2014).
    //
    // Scroll-mode strip (0.99): `CommandKind::StripAction { action:
    // StripAction }` focuses or moves the focused column left or right, or
    // sets its width in logical pixels (`FocusColumnLeft`,
    // `FocusColumnRight`, `MoveColumnLeft`, `MoveColumnRight`,
    // `SetColumnWidth { width }`); it is denied while locked and with no
    // focused column. `Message::StripLayout { layout }` (peers >=99) sends
    // the active workspace's columns, left to right, with their windows,
    // width and which one is focused, on every change; `None` outside
    // scroll mode and while locked. `StripLayout::is_valid` bounds it
    // (`MAX_STRIP_WINDOWS`) (#2014).
    99,
    // `0.100` appends `WorkspacePolicy::capture_exclusion`,
    // `ToggleCaptureExclusion` to `WindowAction` and `capture_excluded` to
    // `WindowMenu`: Hide from Screen Sharing (#1725).
    //
    // Hide from Screen Sharing (0.100): appends
    // `WorkspacePolicy::capture_exclusion`,
    // `WindowAction::ToggleCaptureExclusion` and `Message::WindowMenu`'s
    // `capture_excluded`, `None` while the setting is off (peers >=100,
    // #1725).
    100,
    // `0.101` appends `ToggleStripFloat` to `WindowAction` and
    // `strip_floated` to `WindowMenu` (scroll mode's floating layer,
    // #1668).
    //
    // Scroll-mode floating layer (0.101): appends
    // `WindowAction::ToggleStripFloat` and `Message::WindowMenu`'s
    // `strip_floated` (peers >=101, #1668).
    101,
    // `0.102` appends compositor-to-shell `WindowSandboxes`: the Flatpak or
    // Snap each sandboxed window comes from, so the shell can tell which
    // app a window belongs to.
    //
    // Sandboxed windows (0.102): `Message::WindowSandboxes { windows }`
    // (peers >=102) names the Flatpak or Snap app id of every window from
    // one, whole on every change, and none while locked. The shell matches
    // windows to desktop files with it. At most `MAX_SANDBOXED_WINDOWS`.
    102,
    // `0.103` appends `AuthService::SssdSmartcard` and
    // `AuthEvent::SssdSmartcard`: SSSD's smart card on the lock screen
    // through GDM, on web login's conversation (#366).
    //
    // Lock-screen SSSD smart card (0.103): `AuthService::SssdSmartcard` and
    // `AuthEvent::SssdSmartcard { certificates }` (both appended, peers
    // >=103) offer SSSD's smart card on the conversation `WebLogin` begins;
    // `BeginVerification` of `SssdSmartcard` is refused. Each
    // `SmartcardCertificate { sequence, title, subtitle, pin_prompt,
    // uses_keypad }` has a sequence of its own, and `AnswerQuery` of
    // `SssdSmartcard` names one: with the PIN, or empty only when it
    // `uses_keypad`. No certificate means no card. One answer uses up every
    // offer of the request. `sssd_smartcard_valid` bounds the list
    // (`MAX_AUTH_CHOICES`) and its texts. SSSD's token, module, key id,
    // label and mechanism id stay in the compositor (#366).
    103,
    // `0.104` appends the compositor-to-shell `ResizePopup` message: the
    // size gnome-shell's resize popup shows while an X11 window with resize
    // increments is resized (#1946).
    //
    // Resize popup (0.104): `Message::ResizePopup { popup:
    // Option<ResizePopup> }` (appended, peers >=104) carries the client
    // area of an X11 window with resize increments while it is resized, and
    // its size in them (a terminal's columns and rows); `None` once the
    // resize ends. Decoding bounds the rectangle as `ShowCloseDialog`'s and
    // refuses a negative count (#1946).
    104,
    // `0.105` appends the compositor-to-shell `BackgroundMenu` message: a
    // right click or long press on the bare wallpaper opens gnome-shell's
    // background menu (#1184).
    //
    // Background menu (0.105): `Message::BackgroundMenu { connector, x, y }`
    // (appended, peers >=105) asks for gnome-shell's background menu
    // ("Change Background…", "Display Settings", "Settings") after a right
    // click, or a press or touch held 500 ms, on the bare wallpaper.
    // `x`/`y` are logical pixels local to the output `connector` (`None`:
    // the primary output). Never sent while locked (#1184).
    105,
    // `0.106` appends the compositor-to-shell `StripMinimap` message: the
    // columns and windows of the active workspace's strip while Super is
    // held in a strip navigation (#2010).
    //
    // Strip minimap (0.106): `Message::StripMinimap { map:
    // Option<StripMinimap> }` (appended, peers >=106) carries, while a strip
    // navigation is under way with Super held, the `StripView` with the
    // selected column as the focused one, and each column's range in
    // `STRIP_VIEW_SCALE` parts of the strip with its window ids.
    // `StripMinimap::is_valid` bounds it (`MAX_STRIP_MINIMAP_COLUMNS`,
    // `MAX_STRIP_MINIMAP_WINDOWS` in a column); decoding refuses anything
    // else, and the compositor sends `None` for a strip over the bounds.
    // `None` also with fewer than two columns, in the overview and while
    // locked (#2010).
    106,
    // `0.107` appends the envelope of the named features (#2662, ADR 0026):
    // `Message::Features { names }`, sent once per connection by each side
    // to a peer >=107, and `Message::Feature` and `CommandKind::Feature`
    // `{ name, body }`, sent only to a peer that listed the name. A new
    // message, command or field is now a file in `src/features/` and claims
    // no minor: append one here only to change the envelope itself.
    107,
];

/// The newest minor. Does not compile unless [`MINORS`] ascends without a
/// gap (0.57 to 0.60 were reserved and never shipped), so a merge that keeps
/// two entries for the same minor fails to build.
pub(crate) const CURRENT_MINOR: u16 = {
    let mut at = 1;
    while at < MINORS.len() {
        let expected = match MINORS[at - 1] {
            56 => 61,
            previous => previous + 1,
        };
        assert!(MINORS[at] == expected, "MINORS must ascend without a gap");
        at += 1;
    }
    MINORS[MINORS.len() - 1]
};
