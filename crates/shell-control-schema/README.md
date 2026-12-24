# tuna-shell-control

The versioned private IPC protocol between the compositor (authoritative)
and the shell: major/minor version negotiation, a full snapshot on every
(re)connect, ordered incremental changes, request-ID-bearing commands, and
compositor-issued activation tokens.

Wire format (ADR 0002): a `u32` little-endian length prefix followed by a
postcard body. Frames larger than `MAX_FRAME_BYTES` (1 MiB) are rejected
before decoding.

## Public API (`src/lib.rs`)

- Envelope (`src/framing.rs`, ADR 0004 seam 1): `framing::encode`,
  `framing::decode`, `framing::complete_frame_len`, `framing::body_len`,
  `framing::FrameError`, `framing::PREFIX_LEN` and `MAX_FRAME_BYTES` (also
  at the crate root). Generic over any serde type, and imports nothing from
  the message schema; `FrameError` covers only truncated, oversize and
  malformed frames.
- Messages on the wire: `encode_frame`, `decode_frame` and `DecodeError`
  apply the envelope to `Message`, then add the schema checks (title and
  collection bounds, `Hello` major). `DecodeError` keeps the envelope
  variants (`From<FrameError>`) so existing callers match unchanged.
- Versioning: `ProtocolVersion`, `CURRENT_VERSION`. The current number is
  `ProtocolVersion::CURRENT` in `src/lib.rs`, whose doc comment lists every
  minor; the wire-change rules are in the
  [API stability policy](../../docs/api-stability.md#shell-control-protocol-tuna-shell-control).
- Workspace swipe progress (0.48): `Message::WorkspaceProgress { position,
  duration_us }` (peers >=48 only) carries a finger-following workspace
  swipe's position in `WORKSPACE_PROGRESS_SCALE`ths of a workspace on begin,
  each update and release (with the settle duration), so the shell's
  Activities dots follow the fingers as GNOME 51's do.
- Display-change confirmation (0.42): `Message::ConfirmDisplayChange
  { timeout_secs }` (sent only to peers advertising minor >=42) asks the shell
  for GNOME's "Keep these display settings?" dialog; the shell answers with
  `CommandKind::CompleteDisplayChange { keep }`.
- Lock-screen authentication conversation (0.44), GDM's UserVerifier shape:
  `CommandKind::BeginVerification { service }` (`AuthService::Password` or
  `Fingerprint`) starts one conversation for the session's own user and is
  answered once (`Applied` = unlocked, `Denied` = stopped);
  `Message::AuthEvent { request, service, event }` (peers >=44 only) carries
  its `Info`, `Problem`, `Query { sequence, question, secret }`,
  `FingerprintScan { swipe }` and `Unavailable` steps;
  `CommandKind::AnswerQuery { service, sequence, answer }` answers one query
  (`encode_answer_frame` wipes its single buffer); `CancelVerification`
  stops them all. Texts are bounded by `MAX_AUTH_TEXT_LEN`.
- Dash targets: `WindowIconGeometry`, `MAX_WINDOW_ICON_GEOMETRIES`, and
  appended `CommandKind::SetWindowIconGeometries` full replacements. Unknown
  windows are ignored by the compositor; an empty list selects monitor fallback.
- Overview swipe (0.49): `Message::OverviewSwipe { state, settle_us }`
  (peers >=49 only) carries GNOME's overview controls state while a
  touchpad swipe holds it (`settle_us: None`) and where and how fast its
  release settles, in `OVERVIEW_STATE_SCALE`ths up to `MAX_OVERVIEW_STATE`
  (the app grid); the shell's app grid follows it above the window picker.
- Close dialog (0.50): `Message::ShowCloseDialog { window, app_id,
  connector, x, y, width, height }` (peers >=50 only) asks for gnome-shell's
  "“%s” Is Not Responding" dialog over a window that missed mutter's
  `check-alive-timeout`, resent as the window moves; `HideCloseDialog
  { window }` dismisses it (a late pong, the window gone or hidden, the
  lock). The shell answers `CommandKind::RespondCloseDialog { window,
  response }` with `CloseDialogResponse::ForceClose` or `Wait`. Texts are
  bounded by `MAX_TITLE_LEN`, sides by `MAX_CLOSE_DIALOG_SIDE`.
- Lock screen shown (0.51): `Message::LockScreenShown { shown }` (peers
  >=51 only) says the session is locked and the lock curtain has landed
  (screenShield.js `_lockScreenShown`); `false` once it unlocks. The shell
  reports `org.gnome.ScreenSaver` active only while it is shown, because
  gnome-settings-daemon blanks the screen on `ActiveChanged(true)`.
- Shell bus identity (0.52): `CommandKind::DeclareBusName { unique_name }`
  (peers >=52 only) names the shell's session-bus connection. The
  compositor admits D-Bus capture and Introspect calls as the shell only
  from names the supervised shell's pidfd-pinned control session declared,
  and denies the command from any other session (ADR 0010).
- Mutter preferences and launches (0.53): `InputSettings::auto_maximize`
  and `overlay_key` (mutter's `auto-maximize` and `overlay-key`), and
  `CommandKind::BeginStartupSequence { app_id, wm_class }` (peers >=53
  only): an app launch's startup sequence, the busy cursor until a window
  of the app maps or 15 s pass. Strings are bounded by `MAX_TITLE_LEN`.
- Remote access (0.54): `Message::RemoteAccess { handles }` (peers >=54
  only) carries every active grant whole whenever the set changes, as
  `RemoteAccessHandle { kind, id, owner, owner_name, recording, targets }`
  (mutter's `MetaRemoteAccessHandle`: `RemoteAccessKind::ScreenCast`,
  `RemoteDesktop` or `InputCapture`; `RemoteAccessOwner::Shell`, `Portal`
  or `RemoteDesktopDaemon`; `RemoteAccessTarget::Monitor`, `Window`,
  `Area` or `Input`). The shell's Stop answers
  `CommandKind::StopRemoteAccess { kind, id }`, which revokes that grant
  permanently. Bounded by `MAX_REMOTE_ACCESS_HANDLES`,
  `MAX_REMOTE_ACCESS_TARGETS` and `MAX_TITLE_LEN`.
- Screen wake (0.55): `CommandKind::WakeUpScreen` lifts the idle fade off
  the locked, blanked screen when a notification reaches the lock screen's
  list (screenShield.js `_wakeUpScreen`); it is `Denied` while unlocked,
  never unlocks and does not count as user activity.
- Input-panel OFF (0.62): `Message::HideInputPanel` (peers >=62 only)
  follows the `OnScreenKeyboard` update of a text-input-v3 version 2
  client's `hide_input_panel`, so the shell's keyboard closes at once.
- Window near the top bar (0.63): `Message::WindowNearPanel { near }`
  (peers >=63 only) says whether a normal window or dialog on the active
  workspace reaches within `PANEL_PROXIMITY_MARGIN` (5) logical pixels of
  the GTK top bar's bottom edge, Blur my Shell's window proximity rule;
  the shell's opt-in blur turns the bar opaque while it holds.
- Window attention (0.64): `Message::WindowAttention { window,
  demands_attention, urgent }` (peers >=64 only) carries mutter's
  `demands-attention` (a refused xdg-activation, an X11
  `_NET_WM_STATE_DEMANDS_ATTENTION`) and `urgent` (the X11 urgency hint)
  for every flagged window the taskbar does not skip, on change and in each
  handshake; the shell posts gnome-shell's "“%s” is ready" notification.
- Keyboard model (0.65): `InputSettings.xkb_model` carries
  `org.gnome.desktop.input-sources xkb-model`; empty keeps xkbcommon's
  default, and a model the installed rules lack falls back to it in the
  compositor.
- Smart-card unlock (0.66): `AuthService::Smartcard` (appended) starts
  the lock screen's PIN conversation on the `tuna-lock-smartcard` PAM
  service (`pam_sss`). It uses the password conversation's relay and Slot,
  so it excludes the password service while it runs; the compositor
  enforces `org.gnome.login-screen enable-smartcard-authentication`.
- Overview window drag (0.67): `Message::OverviewWindowDrag { dragging }`
  (peers >=67 only) says whether a window preview is being dragged in the
  overview; sent on change and in a handshake only while a drag runs. The
  shell fades the dash to opacity 128 and back (gnome-shell `dash.js`
  `_onWindowDragBegin`, 125 ms ease-out-quad).
- OSK text features (0.68, #1201): `Message::OskAutoShift { shift }`
  (peers >=68 only) carries the shift level of GNOME's
  `_updateLevelFromHints` for the focused field. `Some(true)` is a
  sentence start, `Some(false)` is not, and `None` is a field without the
  hint. The text of the field stays in the compositor. The
  shell-to-compositor `OskInput::Delete { enabled }` is
  `KeyboardController.toggleDelete`. The compositor refuses it from a
  shell with an older minor.
- Window-manager keys (0.69): `WindowAction` gains
  `ToggleFullscreen`, `Raise`, `Lower`, `RaiseOrLower`,
  `MaximizeVertically`, `MaximizeHorizontally`, `MoveToMonitor`,
  `MoveTo` and `ToggleShowDesktop` (window id ignored), GNOME 51's
  remaining `org.gnome.desktop.wm.keybindings` actions.
- Dock overlap (0.70): `Message::DockOverlap { output, any, focused_app,
  maximized, fullscreen }` (peers >=70 only) says which windows on the
  active workspace intersect the shell's dock surface on `output`, for
  Dash to Dock's intellihide modes, on change and in each handshake.
- Blur behind whole windows (0.71): `CommandKind::SetBlurWindows { apps,
  all, except }` names the windows the compositor blurs behind though
  their clients ask for no region (Blur my Shell's applications), matched
  on the app id or its last dot-separated part.
- Blur look (0.72): `CommandKind::SetBlurStyle { sigma, brightness_milli }`
  carries Blur my Shell's sigma and brightness for the shell's surfaces
  and the windows of `SetBlurWindows`.
- Dock pressure (0.73): `CommandKind::SetDockPressure { threshold }` makes
  a hidden dock's edge strip a pointer barrier; the compositor answers a
  push past it with `Message::DockPressure { output }` (peers >=73).
- Colour filter (0.74): `InputSettings.color_filter` carries Tuna's
  colour-vision filter (`org.tuna.shell.color-filter`, #1643), drawn by
  the compositor as a screen-wide colour transform.
- Clipboard history (0.75, extended 0.80): `CommandKind::SetClipboardHistory { enabled,
  max_items, max_age_secs, sensitive_max_age_secs }` and
  `CommandKind::ClipboardHistory { action }` (activate, remove, clear,
  clear the clipboard, reveal, prepare edit, edit); the compositor sends
  `Message::ClipboardHistory { current, items }`, `ClipItem` previews of
  at most 1 KiB (never a sensitive item's text) plus optional `ClipThumbnail`
  RGBA8 thumbnails up to 96x96 for image entries (0.80), and answers a reveal
  with `Message::ClipboardRevealed { id, text }` (a `Secret`, at most
  64 KiB) (peers >=80).
- Shake to find the pointer (0.76): `InputSettings.shake_to_find` carries
  `org.tuna.shell.pointer shake-to-find` (#1647); the compositor detects
  the shake and enlarges the cursor it draws.
- Switch monitor (0.77): `Message::MonitorSwitch { can_switch,
  has_builtin, current }` (peers >=77 only) is what GNOME's switch-monitor
  popup reads from mutter (`can_switch_config`, `has_builtin_panel`,
  `get_switch_config`), sent on connect and on change; the shell answers
  `CommandKind::SwitchMonitor { config: MonitorSwitchConfig }` and the
  compositor applies mutter's layout for it as a temporary configuration.
- Activities bounds (0.78): `CommandKind::SetActivitiesBounds { start,
  width }` tells the compositor where the shell drew Activities, so its
  overview press follows the button when an extension menu sits first.
- Rotate monitor (0.79): `CommandKind::RotateMonitor` (peers >=79) steps
  the built-in panel to its next transform as a temporary display
  configuration (`org.gnome.mutter.keybindings rotate-monitor`, #1536).
- Overview blur (0.81): `CommandKind::SetOverviewBlur { enabled, sigma,
  brightness_milli }` (peers >=80) has the compositor draw the wallpaper
  blurred and dimmed behind the overview, as Blur my Shell's overview
  component does (`org.tuna.shell.blur overview`).
- Clipboard history D-Bus grants (0.82):
  `CommandKind::SetClipboardHistoryClients { allowed, denied }` keeps the
  compositor synced with `org.tuna.shell.launcher` `clipboard-history-allowed-clients` and
  `clipboard-history-denied-clients`; `Message::ClipboardConsent { request }` asks the
  shell to prompt for `read-clipboard-history` access (peers >=82), and
  `CommandKind::ClipboardConsent { request, allow }` answers it (#1651).
- Blur effects (0.83): `CommandKind::SetBlurEffects { effects: PlainBlurEffects }`
  (peers >=83) carries the colour (RGBA thousandths and a blend mode in
  Blur my Shell's dropdown order), noise and saturation of the bar's
  pipeline; every field is bounded (`BlurEffects::is_valid`) and
  `BlurEffects::NEUTRAL` draws nothing (#1945).
- Workspace edge (0.84): `CommandKind::WorkspaceEdge { direction }` (peers >=84)
  tells the compositor a workspace key ran into the first (-1) or last (1)
  workspace, so it can bump the strip (#1726).
- Corner tiling (0.85): appends `WorkspacePolicy::corner_tiling` (peers >=85).
- Per-part blur (0.86): `CommandKind::SetBlurPartStyle { style: PlainBlurPartStyle }`
  (peers >=86) gives one shell part (`BlurPart`: panel, dash-to-dock, popup,
  appfolder, applications) its sigma, brightness and effects; layer
  surfaces are classed by namespace (`BlurPart::of_namespace`); a part never
  sent keeps the `SetBlurStyle` look (#1945).
- Quarter tiling keys (0.87): appends `WindowAction::ToggleTiledTopLeft`,
  `ToggleTiledTopRight`, `ToggleTiledBottomLeft` and `ToggleTiledBottomRight`
  (peers >=87, #1644).
- Lock-screen choice list (0.88): `AuthEvent::ChoiceQuery { sequence, prompt,
  choices }` (appended, peers >=88) offers (key, label) pairs in order, such
  as the certificates of a smart card (GDM's `ChoiceList` extension);
  `AnswerQuery` answers it with the chosen key, and the compositor drops a key
  it did not offer. `auth_choices_valid` bounds it (`MAX_AUTH_CHOICES`,
  `MAX_AUTH_CHOICE_LEN`, at least one choice, no key twice); decoding refuses
  anything else (#366).
- Mosaic float toggle (0.89): appends `WindowAction::ToggleMosaicFloat` and
  `Message::WindowMenu`'s `mosaic_floated` and `mosaic_can_toggle`
  (peers >=89, #2038).
- Lock-screen blur (0.90): `CommandKind::SetLockBlur { enabled, sigma,
  brightness_milli }` (peers >=90) draws the lock background with Blur my
  Shell's lockscreen pipeline, never brighter than GNOME's 0.65; not enabled
  it is GNOME 51's own look (#1946).
- Refraction (0.91): `CommandKind::SetRefractedBlurEffects { effects:
  BlurEffects }` and `CommandKind::SetRefractedBlurPartStyle { style:
  BlurPartStyle }` (peers >=91) are the 0.83 and 0.86 commands with a
  `BlurRefraction { strength_milli, edge_size, tint_rgba_milli }`: the lens
  along the edge of a blurred shape and its tint, bounded
  (`BlurRefraction::is_valid`); `BlurRefraction::NEUTRAL` draws nothing. The
  older two keep their bytes (`PlainBlurEffects`, `PlainBlurPartStyle`): a
  0.90 shell's still decode, and the shell sends them to a 0.90 compositor
  (#2244).
- Lock-screen web login (0.92): `AuthService::WebLogin` and
  `AuthEvent::WebLogin { sequence, button, message, url, code }` (both
  appended, peers >=92) offer SSSD's `eidp` login through GDM. `AnswerQuery`
  answers it with an empty answer once the user is done; anything else is
  dropped, and only GDM's result unlocks. `web_login_valid` bounds it
  (`MAX_WEB_LOGIN_LABEL_LEN`, `MAX_WEB_LOGIN_URL_LEN`, `MAX_AUTH_TEXT_LEN`,
  an http or https URL); decoding refuses anything else, and `Debug` never
  shows its texts (#366).
- Power off monitors (0.93): `CommandKind::PowerOffMonitors` (peers >=93)
  turns the displays off until the next input
  (`org.tuna.shell.keybindings power-off-monitors`, #2031).
- Strip position (0.94): `Message::StripView { view: Option<StripView> }`
  (compositor to shell, peers >=94) tells the top bar's position bar how many
  columns the active workspace's scroll-mode strip has, which one is focused
  and which part of the strip is in view, in thousandths
  (`STRIP_VIEW_SCALE`). `None` outside scroll mode, on an empty strip and
  while locked (#2010).
- Parental lock (0.95): `CommandKind::SetParentalLock { locked }` (peers >=95)
  says whether the parental session limit is reached. While it is, the
  compositor refuses to unlock, after a successful authentication and on
  logind's `Unlock`; only an explicit `locked: false` clears it (#1637).
- Input source by index (0.96): `CommandKind::SetInputSource { index }` locks
  the keymap's layout `index` (one outside the keymap changes nothing), and
  `Message::InputSourceChanged { index }` (both appended, peers >=96) reports
  a layout an XKB group toggle locked, never the shell's own commands or a
  keymap reload. `SwitchInputSource` keeps its bytes for the greeter (#346).
- Focus strip column (0.97): `CommandKind::FocusStripColumn { step }` (peers
  >=97) focuses the column to the right (positive `step`) or left (negative) of
  the focused one in scroll mode, for a wheel over the top bar. Only the sign
  is read; 0 is denied, and so is any step while locked (#2010).
- Lock-screen passkey (0.98): `AuthService::Passkey` and `AuthEvent::Passkey
  { sequence, key_connected, init_instruction, pin_prompt, pin_attempts,
  touch_instruction }` (both appended, peers >=98) offer SSSD's passkey on the
  conversation `WebLogin` begins; `BeginVerification` of `Passkey` is refused.
  `AnswerQuery` of `Passkey` carries the PIN once, only when `key_connected`;
  an answer to the passkey or to the web login of the same request uses up
  both. `passkey_valid` bounds its texts. SSSD's challenge, kerberos value and
  mechanism id stay in the compositor (#366).
- Scroll-mode strip (0.99): `CommandKind::StripAction { action: StripAction }`
  focuses or moves the focused column left or right, or sets its width in
  logical pixels (`FocusColumnLeft`, `FocusColumnRight`, `MoveColumnLeft`,
  `MoveColumnRight`, `SetColumnWidth { width }`); it is denied while locked and
  with no focused column. `Message::StripLayout { layout }` (peers >=99) sends
  the active workspace's columns, left to right, with their windows, width and
  which one is focused, on every change; `None` outside scroll mode and while
  locked. `StripLayout::is_valid` bounds it (`MAX_STRIP_WINDOWS`) (#2014).
- Hide from Screen Sharing (0.100): appends `WorkspacePolicy::capture_exclusion`,
  `WindowAction::ToggleCaptureExclusion` and `Message::WindowMenu`'s
  `capture_excluded`, `None` while the setting is off (peers >=100, #1725).
- Scroll-mode floating layer (0.101): appends `WindowAction::ToggleStripFloat`
  and `Message::WindowMenu`'s `strip_floated` (peers >=101, #1668).
- Sandboxed windows (0.102): `Message::WindowSandboxes { windows }` (peers
  >=102) names the Flatpak or Snap app id of every window from one, whole on
  every change, and none while locked. The shell matches windows to desktop
  files with it. At most `MAX_SANDBOXED_WINDOWS`.
- Lock-screen SSSD smart card (0.103): `AuthService::SssdSmartcard` and
  `AuthEvent::SssdSmartcard { certificates }` (both appended, peers >=103)
  offer SSSD's smart card on the conversation `WebLogin` begins;
  `BeginVerification` of `SssdSmartcard` is refused. Each
  `SmartcardCertificate { sequence, title, subtitle, pin_prompt, uses_keypad }`
  has a sequence of its own, and `AnswerQuery` of `SssdSmartcard` names one:
  with the PIN, or empty only when it `uses_keypad`. No certificate means no
  card. One answer uses up every offer of the request. `sssd_smartcard_valid`
  bounds the list (`MAX_AUTH_CHOICES`) and its texts. SSSD's token, module,
  key id, label and mechanism id stay in the compositor (#366).
- Resize popup (0.104): `Message::ResizePopup { popup: Option<ResizePopup> }`
  (appended, peers >=104) carries the client area of an X11 window with resize
  increments while it is resized, and its size in them (a terminal's columns
  and rows); `None` once the resize ends. Decoding bounds the rectangle as
  `ShowCloseDialog`'s and refuses a negative count (#1946).
- Strip minimap (0.105): `Message::StripMinimap { map: Option<StripMinimap> }`
  (compositor to shell, peers >=105) carries, while a strip navigation is under
  way with Super held, the `StripView` with the selected column as the focused
  one, and each column's range in `STRIP_VIEW_SCALE` parts of the strip with
  its window ids. `StripMinimap::is_valid` bounds it
  (`MAX_STRIP_MINIMAP_COLUMNS`, `MAX_STRIP_MINIMAP_WINDOWS` in a column);
  decoding refuses anything else, and the compositor sends `None` for a strip
  over the bounds. `None` also with fewer than two columns, in the overview
  and while locked (#2010).
- Messages: `Message`, `StateOp`, `CommandKind`, `CommandStatus`,
  `ErrorKind`.
- State types: `WindowInfo`, `WorkspaceInfo`, `OutputInfo`, `PreviewInfo`,
  `NativeOutputInfo` (re-exported from `tuna-output`), `InputSettings`,
  `WindowId`, `WorkspaceId`, `dynamic_workspace_count`.
- Pointer devices: `InputSettings::mouse_accel_profile` plus the appended
  `touchpad`, `mouse`, `trackball` and `pointing_stick` groups
  (`TouchpadSettings`, `MouseSettings`, `TrackballSettings`,
  `PointingStickSettings`) carry GNOME 51's per-device-class peripherals
  keys. Every acceleration key uses `PointerAccelProfile`: default, flat,
  adaptive, and custom.
- Custom acceleration and typing timeout (0.56): `InputSettings::custom_accel`
  (`CustomAccelConfigs`, one `CustomAccelCurve { step, speeds }` per pointer
  class, GNOME's `custom-accel-config`) and
  `InputSettings::disable_while_typing_timeout_ms` are appended after
  `overlay_key`. A class whose profile is `Custom` gets its curve
  after `CustomAccelCurve::or_mutter_fallback`; a curve libinput rejects
  leaves the device default. Positional: both peers ship together.
- Tokens and secrets: `ActivationToken`, `TokenMeta`, `Secret`.
- Switcher and keybindings: `SwitcherAction`, `SwitcherKey`,
  `SwitcherThumbnail`, `WindowAction`, `Accelerator`, and the `MOD_*` and
  `MODE_*` constants.

Its dependencies are `postcard`, `serde` and `tuna-output`. Schema tests
are inline in `src/lib.rs` and in
`crates/shell-control-schema/tests/protocol_schema_tests.rs`; the
envelope's tests, including the check that `src/framing.rs` stays
message-agnostic, are in
`crates/shell-control-schema/tests/framing_tests.rs`.

## Dependents

`tuna-compositor` (server side), `tuna-shell-host` (client in `control`, shared
with `tuna-shell-gtk` and `tuna-ibus-bridge`), and `tuna-shell-gtk`.

## Docs

[ADR 0002](../../docs/adr/0002-shell-control-ipc-envelope.md) (envelope and
activation tokens),
[ADR 0005](../../docs/adr/0005-control-socket-peer-authentication.md)
(control-socket peer authentication),
[architecture](../../docs/architecture.md),
[API stability and wire versioning](../../docs/api-stability.md) (this crate
is internal; its wire format is the cross-process contract).

## Wellbeing scene effects (0.35)

`CommandKind::SetWellbeingEffects { grayscale: bool, fade: bool }` appends a
single atomic command. Earlier command indices, 0.34 keyboard/cursor fields,
and strict trailing-byte rejection remain intact. Both booleans are required;
postcard rejects values other than 0/1. The authenticated shell sends the full
pair initially and whenever wellbeing state changes. The compositor owns the
three-second entry animation and immediate exit; the cursor is excluded.

## Pointer accessibility aids (0.36)

`InputSettings::pointer_aids` (GNOME's `org.gnome.desktop.a11y.mouse`) is
appended after `keyboard_aids`; `CommandKind::SetDwellClickType` is appended
for the hover-click chooser, and the compositor reports
`Message::DwellClickType` and `Message::PointerTimeout` (pie timer) as the
last two message variants. Positional: both peers ship together.

## Native output inventory (0.37)

`Message::NativeOutputInventory { outputs: Vec<NativeOutputInfo> }` appends
the compositor-owned DRM connector identity (char-device rdev, connector
object ID and canonical sysfs object) for each lit native output. `OutputInfo`
and the `Outputs` message are byte-for-byte unchanged. The compositor sends it
only to peers advertising minor 37 or later; an empty list explicitly revokes
earlier authority, and nested sessions never send a non-empty one. Decoding
rejects more than 64 records (`DecodeError::CollectionTooLong`).


## Accelerator grab flags and release (0.38)

`CommandKind::SetAcceleratorGrabs { grabs: Vec<AcceleratorGrab> }` and
`Message::AcceleratorDeactivated { action, time, mode }` append in 0.38:
atomic grab replacement with GNOME's `IGNORE_AUTOREPEAT` and
`TRIGGER_RELEASE` flags (`SUPPORTED_GRAB_FLAGS`; anything else, or more than
`MAX_ACCELERATORS`, fails decoding), and the release of a `TRIGGER_RELEASE`
grab's press. The legacy `SetAccelerators` body is unchanged.

The compositor sends release events only to peers advertising minor 38 or
later and rejects typed grabs from older peers. `NativeOutputInventory` stays
at its shipped 0.37 position; this slice adds no monitor-identity or brightness
journal messages.
