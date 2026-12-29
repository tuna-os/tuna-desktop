# ADR 0032: Live `tuna-compositor` replacement without dropping clients

- Status: Declined for now ([#3516](https://github.com/tuna-os/tuna-desktop/issues/3516)); may be reopened by a maintainer. The ruling was made by hive-lite, the delegated decision agent, on the maintainer's behalf.
- Date: 2026-12-28
- Owner: project
- Related: [#3516](https://github.com/tuna-os/tuna-desktop/issues/3516),
  [#3517](https://github.com/tuna-os/tuna-desktop/issues/3517),
  [upgrade and crash recovery](../upgrade-recovery.md),
  [session operations](../session-operations.md),
  [nested session](../nested-session.md),
  [session restore design](../design/session-restore.md),
  [ADR 0003](0003-nested-supervision-and-recovery.md),
  [ADR 0005](0005-control-socket-peer-authentication.md),
  [ADR 0010](0010-same-uid-trusted-identity.md),
  [ADR 0025](0025-runa-lock-screen.md)

## Context

Replacing `/usr/bin/tuna-compositor` on disk (for example via `bootc usr-overlay` or a package update) leaves the running compositor on the old unlinked inode, and stopping `tuna-compositor` tears down `wayland-0` and ends the session ([upgrade recovery](../upgrade-recovery.md), [session operations](../session-operations.md)).

In the current architecture:

- `tuna-session` ([`tuna-session.rs`](../../crates/compositor/src/bin/tuna-session.rs)) splits in a display-manager login: a leader stays in logind's `session-<ID>.scope` forwarding `SIGTERM`/`SIGINT`/`SIGHUP` and waiting on child exit (`lead`, lines 281–335), while the child binds `PR_SET_PDEATHSIG` (`bind_to_leader`, lines 104–120), moves into `session.slice/tuna-session-<ID>-<PID>.scope` (`enter_session_slice`, lines 215–253), and `exec`s `tuna-compositor` (lines 385–406).
- `tuna-compositor` ([`runtime.rs`](../../crates/compositor/src/runtime.rs)) creates a fresh Smithay `Display<State>` and `DrmBackend::new()` (`Runtime::launch`, from line 1739), binds the Wayland socket via `client_listener::bind` (lines 1983–1985; [`client_listener.rs`](../../crates/compositor/src/client_listener.rs)) and `ControlHub`, prepares `XWaylandSupervisor`, owns `SessionLock`, and supervises `tuna-shell-gtk` via `ShellDriver` ([ADR 0003](0003-nested-supervision-and-recovery.md)).
- Shell restarts already preserve clients (`ShellDriver`, `pkill -u "$USER" -x tuna-shell-gtk`), whereas compositor exit runs `Drop for Runtime` (`runtime.rs:1677-1717`) and returns the seat to GDM.

## Options compared

1. **In-place `exec` with listening-socket, client-fd, DRM, and libinput fd handoff plus state serialisation.**
   `tuna-compositor` clears `FD_CLOEXEC` on the Wayland listening fd, connected client `UnixStream` fds, control socket, XWayland fds, DRM/libseat fds, and libinput fds, writes a state snapshot, and `execve`s the new binary. Because the PID stays in `tuna-session-<ID>-<PID>.scope`, `lead()` and `PR_SET_PDEATHSIG` (`tuna-session.rs:101, 281-335`) remain intact. However, `third-party/smithay` and `wayland-server` have no API to export or rehydrate live client object-ID tables, protocol versions, serials, `wl_shm` pools, surface state, grabs, or selections, and `DrmBackend::new()` (`runtime.rs:1761`) opens libseat, DRM, GBM, EGL, udev, and libinput from scratch.
2. **`tuna-session` holding the Wayland socket.**
   Either `tuna-session` holds only the listening socket (`wayland-0`) across compositor restarts, or it acts as a full Wayland wire proxy. Holding the listening socket alone does not keep existing apps alive: Wayland clients abort when their connected socket closes, and `lead()` (`tuna-session.rs:281-335`) assumes one compositor lifetime. A full Wayland proxy in `tuna-session` cannot replay client-created object IDs to a fresh compositor without the same full state serialisation as Option 1, adds IPC and `SCM_RIGHTS` overhead to every frame and input event, breaks `tuna-session`'s minimal leader role (`tuna-session.rs:1-19`), and risks starting a replacement compositor unlocked when the screen was locked.
3. **No live compositor replacement (rely on clean logout/restart, the nested session loop, and #3517).**
   Keep compositor exit as a clean session end back to GDM ([upgrade recovery](../upgrade-recovery.md)). Rely on `ShellDriver` for live shell updates, `xdg-session-management-v1` ([`xdg_session.rs`](../../crates/compositor/src/xdg_session.rs), [session restore](../design/session-restore.md)) for opt-in window placement across logout/reboot, the nested session loop (`scripts/tuna-nested run`, `--backend winit`, [nested session](../nested-session.md)) for compositor development, and [#3517](https://github.com/tuna-os/tuna-desktop/issues/3517) for the developer hot-patch workflow.

## Client and protocol survival

| Client / protocol | (1) `exec` + fd handoff + serialisation | (2) `tuna-session` socket holder / proxy | (3) No live replacement (current) |
|---|---|---|---|
| `xdg-session-management` ([`xdg_session.rs`](../../crates/compositor/src/xdg_session.rs)) | Live objects survive only if `xdg_session_v1` / `xdg_toplevel_session_v1` IDs and bindings are serialised; otherwise clients drop or reopen from `window-sessions.json` (`save_window_sessions`, `runtime.rs:1693`). | Listening-socket-only drops all connected clients; proxy still loses protocol state without compositor serialisation. Opt-in apps restore on relaunch from disk. | Connected clients exit; saved state in `window-sessions.json` survives on disk for opt-in apps on relaunch. |
| `Xwayland` ([`xwayland.rs`](../../crates/compositor/src/xwayland.rs), `runtime.rs:1700-1715`) | Survives only if XWayland's Wayland client fd, `XWaylandSockets`, `X11Wm` connection, `tuna-x11-frames` pairing, and X11-to-`wl_surface` mappings are all handed off (`Runtime::drop` currently tears them down). | Does not survive: XWayland is supervised and owned privately by `tuna-compositor`, not via `wayland-0` alone. | Does not survive; X11 apps exit with the session and XWayland respawns on demand in the new session. |
| `dmabuf` ([`protocols.rs`](../../crates/compositor/src/protocols.rs), [`explicit_sync.rs`](../../crates/compositor/src/explicit_sync.rs)) | Live `wl_buffer`s (`protocols.rs`) and `DrmSyncobjState` timelines (`explicit_sync.rs`) are bound to the old `EGLDisplay`/`GlesRenderer`; `exec` destroys them unless raw dmabuf fds, plane metadata, and syncobj fds are retained and re-imported (plus `dmabuf` feedback updates). | Listening-socket-only drops clients; proxy cannot transfer already-imported `EGLImage` handles without replaying every live buffer fd and parameter. | Does not survive; clients exit and allocate fresh buffers in the new session. |
| `session lock` ([`session_lock.rs`](../../crates/compositor/src/session_lock.rs), `runtime.rs:1250, 1574-1579`) | Security-critical: must hand off `SessionLock`, `LockedHint`, and `ext_session_lock_v1` objects, cancel any in-flight PAM `unlock_worker`, and fail closed (never expose app frames on reset, `runtime.rs:1304-1305`, [ADR 0025](0025-runa-lock-screen.md)). | **Unsafe** without compositor lock-state handoff: restarting a fresh `tuna-compositor` risks resetting unlocked and exposing user windows ([security gate](../architecture.md#cross-cutting-release-gates)). | Fail-closed: compositor exit ends the session and returns seat0 to GDM's greeter. |

## Decision

**Option 3 is adopted: live `tuna-compositor` replacement is declined for now**, with no code changes:

- **Option 3 (adopted)**: compositor exit stays a clean session end back to GDM. `ShellDriver` covers live shell updates, `bootc switch` reboots cover upgrades, and the nested loop plus [#3517](https://github.com/tuna-os/tuna-desktop/issues/3517) cover development.
- **Option 2 (rejected)**: a listening-socket holder does not keep clients alive, and a Wayland wire proxy adds hot-path overhead and security risk without avoiding state serialisation.
- **Option 1 (deferred)**: without Smithay/`wayland-server` support for serialising live Wayland object tables, dmabuf/EGL imports, X11WM, and DRM/libinput state, the implementation cost and lock/security regression surface outweigh the benefit.

## Reopening

A maintainer ruling is required before any Option 1 work. Reasons to ask for one: Smithay gains object/display checkpointing, or live compositor patching without logout becomes a release requirement.

## Validity check and trigger design (if Option 1 is reopened)

Any future Option 1 implementation must gate re-exec behind a preflight check and an explicit trigger:

1. **Pre-exec validity check (`--check`)**: before touching live fds or state, spawn the candidate on-disk `tuna-compositor` path (resolved from the install path, never a deleted `/proc/self/exe`) with `--check --reexec-version <N>` (extending [`main.rs`](../../crates/compositor/src/main.rs), without binding sockets, opening DRM/seat, or running `user_upgrade::prepare()`). Verify executable permissions, shared-library resolution (`libEGL`, `libgbm`, `libdrm`, `libinput`, `libseat`, `libpipewire`), and checkpoint-format compatibility within a short bounded timeout; abort cleanly if `--check` fails.
2. **Trigger (`SIGUSR2` / authenticated control)**: register `SIGUSR2` via an atomic flag and `wake::signal_source` (`runtime.rs:16206-16211`, beside the shutdown flags at `runtime.rs:16129-16144`, leaving `SIGTERM`/`SIGINT`/`SIGHUP` for session shutdown; note `tuna-session`'s leader only forwards `SIGTERM`/`SIGINT`/`SIGHUP`, so `SIGUSR2` targets the compositor PID directly), or an authenticated admin control request ([ADR 0005](0005-control-socket-peer-authentication.md), [ADR 0010](0010-same-uid-trusted-identity.md)). Refuse re-exec while a PAM `unlock_worker` (`runtime.rs:1579`) or DRM atomic commit is in flight; clear `FD_CLOEXEC` only on handoff fds, write the sealed snapshot, and `execve` (restoring `FD_CLOEXEC` and continuing if `execve` returns an error, and failing closed back to GDM if the new image fails after `execve`).

## Consequences

- `docs/upgrade-recovery.md` and `docs/session-operations.md` remain accurate without exception: compositor termination ends the session and preserves fail-closed lock semantics.
- Compositor developers continue iterating in the nested loop (`scripts/tuna-nested run`) and through [#3517](https://github.com/tuna-os/tuna-desktop/issues/3517); shell UI developers continue restarting `tuna-shell-gtk` in place.
- No speculative fd-handoff or Wayland state-serialisation code is added to `crates/compositor/`.

## Evidence

- `crates/compositor/src/bin/tuna-session.rs`: `lead`, `bind_to_leader`, `enter_session_slice`, and `exec` into `tuna-compositor`.
- `crates/compositor/src/runtime.rs`: `Drop for Runtime`, `Runtime::launch`, `run_loop` signal registration, `XWaylandSupervisor`, `SessionLock`, and `unlock_worker`.
- `crates/compositor/src/client_listener.rs`, `crates/compositor/src/drm.rs`, `crates/compositor/src/protocols.rs`, `crates/compositor/src/explicit_sync.rs`, `crates/compositor/src/lock.rs`, `crates/compositor/src/session_lock.rs`, `crates/compositor/src/xwayland.rs`, `crates/compositor/src/xdg_session.rs`, `crates/compositor/src/supervise.rs`, and `crates/compositor/src/main.rs`.
