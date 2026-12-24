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
- Versioning: `ProtocolVersion`, `CURRENT_VERSION`. `MINORS` in
  `src/minors.rs` is the only list of the minors and what each one added; the
  current version is its last entry. The wire-change rules are in the
  [API stability policy](../../docs/api-stability.md#shell-control-protocol-tuna-shell-control).
- Named features (`src/features.rs`): how a new message, command or field is
  added. Each file in `src/features/` is one, and the build finds it.
  `Feature`, `FeatureBody`, `PeerFeatures`, `FEATURES`, `features::encode` and
  `features::decode`; on the wire `Message::Features`, `Message::Feature` and
  `CommandKind::Feature`.
- Dash targets: `WindowIconGeometry`, `MAX_WINDOW_ICON_GEOMETRIES`, and
  appended `CommandKind::SetWindowIconGeometries` full replacements. Unknown
  windows are ignored by the compositor; an empty list selects monitor fallback.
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
- Tokens and secrets: `ActivationToken`, `TokenMeta`, `Secret`.
- Switcher and keybindings: `SwitcherAction`, `SwitcherKey`,
  `SwitcherThumbnail`, `WindowAction`, `Accelerator`, and the `MOD_*` and
  `MODE_*` constants.

Its dependencies are `postcard`, `serde` and `tuna-output`. `build.rs` uses
only the standard library. Schema tests are inline in `src/lib.rs` and in
`crates/shell-control-schema/tests/protocol_schema_tests.rs`; the features'
are in `feature_wire_tests.rs` and `feature_merge_tests.rs` there; the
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
[ADR 0026](../../docs/adr/0026-shell-control-named-features.md) (named
features),
[architecture](../../docs/architecture.md),
[API stability and wire versioning](../../docs/api-stability.md) (this crate
is internal; its wire format is the cross-process contract).
