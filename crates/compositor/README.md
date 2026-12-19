# tuna-compositor

The long-lived Smithay compositor: owns the Wayland display, windows,
workspaces, input, outputs, the session lock, and the supervised shell
child. Runs nested (winit, GLES over EGL) or as a DRM/KMS hardware session.

## Binaries

- `tuna-compositor` (`src/main.rs`): one session on a private socket;
  `--help` lists the flags (`--backend auto|winit|drm`, `--socket`,
  `--shell-bin`, `--xwayland`, `--startup-overview`).
- `tuna-session` (`src/bin/tuna-session.rs`): what GDM and
  `wayland-sessions/tuna.desktop` run; execs the sibling compositor.

## Public API (`src/lib.rs`)

- `State` (the protocol-handler state) and `TestCompositor`, a harness that
  drives the display by hand so integration tests run without an event loop
  or GPU; `SEAT_NAME`.
- Modules: `runtime` (session runtime, backend choice, shell binary
  resolution), `windows`, `overview`, `popup`, `layer`, `protocols`,
  `control` and `state` (control channel and revisioned state model),
  `supervise` and `overlay` (shell supervision and recovery overlay),
  `lock`, `session_lock`, `unlock`, `pam`, `drm` (feature `drm`),
  `xwayland`, `monitors`, `wallpaper`, and GNOME D-Bus services
  (`mutter`, `screencast`, `screenshot`, `introspect`, `idle_monitor`).

Features: `drm` and `xwayland`, both on by default.

## Depends on / dependents

Uses `tuna-shell-control` and `tuna-wallpaper`. `tuna-shell-host` (shared shell
support library and `tuna-ibus-bridge`) uses it as a dev-dependency for its
live tests. Integration tests are in `tests/`.

## Docs

[Architecture](../../docs/architecture.md),
[ADR 0001](../../docs/adr/0001-nested-backend-smithay-pin.md) (Smithay pin),
[ADR 0002](../../docs/adr/0002-shell-control-ipc-envelope.md),
[ADR 0003](../../docs/adr/0003-nested-supervision-and-recovery.md),
[ADR 0005](../../docs/adr/0005-control-socket-peer-authentication.md),
[nested session](../../docs/nested-session.md),
[protocols](../../docs/protocols.md), [keymap](../../docs/keymap.md).

Stability: internal, not published, no SemVer promise — see the
[API stability policy](../../docs/api-stability.md). Security boundaries:
[security model](../../docs/security-model.md).
