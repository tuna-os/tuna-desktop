# tuna-shell-host

Toolkit-free shared shell logic used by `tuna-shell-gtk` (app discovery,
shell control client, notifications store and D-Bus intake, StatusNotifier
watcher, settings/lockdown snapshots, XDG helpers), plus the standalone
`tuna-ibus-bridge` helper binary.

The legacy self-drawn `tuna-shell-host` painter binary was retired per
[ADR 0006](../../docs/adr/0006-gtk4-libadwaita-shell.md).

## Binary

- `tuna-ibus-bridge` (`src/bin/tuna-ibus-bridge.rs`): Wayland text-input /
  input-method bridge to `ibus-daemon`, spawned by the compositor on a private
  socket when IBus is installed.

## Public API (`src/lib.rs`)

- `model`: shared shell presentation model (window lists, workspaces, switcher
  items, dock/overview filters).
- `control`: client for the shell control protocol (hello, snapshot,
  ordered changes with gap resnapshot, token activation).
- `apps`, `fuzzy`, `search`, `favorites`: desktop entries, fuzzy matching,
  search, launching, pinned favorites.
- `gtk_notifications`, `intake`, `notifications`, `notification_policy`:
  freedesktop notifications D-Bus intake, resident store and policy.
- `watcher`: StatusNotifier (AppIndicator) D-Bus watcher (`org.kde.StatusNotifierWatcher`)
  and MenuImporter helpers, including the replaceable early watcher hosted by
  `tuna-shell-gtk --status-notifier-watcher`.
- `settings`, `lockdown`, `xdg`, `error`: GNOME settings snapshot, Tuna portal
  lockdown/access D-Bus backend, fail-closed XDG directories, shared errors.

## Dependents

`tuna-shell-gtk` uses these modules directly (`apps`, `control`, `favorites`,
`gtk_notifications`, `intake`, `lockdown`, `model`, `notification_policy`,
`notifications`, `search`, `settings`, `watcher`, `xdg`). Live integration tests
in `crates/shell-host/tests/live_roundtrip.rs` run against `tuna-compositor`.

## Docs

[ADR 0003](../../docs/adr/0003-nested-supervision-and-recovery.md),
[ADR 0006](../../docs/adr/0006-gtk4-libadwaita-shell.md),
[settings map](../../docs/settings-map.md),
[nested session](../../docs/nested-session.md).

Stability: internal, not published, no SemVer promise — see the
[API stability policy](../../docs/api-stability.md).
