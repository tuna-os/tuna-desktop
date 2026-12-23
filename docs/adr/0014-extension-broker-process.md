# ADR 0014: Run the extension broker outside the shell

- Status: Proposed (#1902); owner decision pending
- Date: 2026-12-20
- Owner: project (decision pending)
- Dependent speks: 005 (extension broker and public API)
- Related: [extensions](../extensions.md),
  [ADR 0002](0002-shell-control-ipc-envelope.md),
  [ADR 0003](0003-nested-supervision-and-recovery.md),
  [ADR 0012](0012-out-of-process-panel-applet-contract.md)

## Context

The broker (`tuna_extension::broker::Session`) and the supervisor
(`supervisor::launch`, `RestartBudget`) run inside `tuna-shell-gtk`, and
the shell holds each extension's socket pair. A shell restart (a crash,
or ADR 0003 recovery) closes every extension connection, so every
extension restarts and the bar flickers. `docs/extensions.md` already
requires that the broker "must survive, or cleanly resynchronize across,
shell restarts".

## Decision

Move the broker and supervisor into a small process,
`tuna-extension-broker`, and keep the policy code in the toolkit-free
`tuna-extension` crate so both processes link it.

**Who starts and supervises it.** The session starts the broker next to
the shell, as a sibling unit, so a shell restart does not touch it. The
compositor's supervisor owns the broker's lifecycle in nested runs. The
broker is supervised with the extension restart policy: three restarts
in 60 s with 1, 2, 4 s backoff, then off for the session
(`RestartBudget`). The broker is not a trusted identity of its own: it
runs as the user, as the shell does ([ADR 0010](0010-same-uid-trusted-identity.md)).

**Link.** The session gives the broker an initial shell socket inherited
on stdin, and configures `TUNA_EXTENSION_BROKER_SOCKET` to a
session-owned Unix socket path. The socket's parent must be a real
directory (not a symlink) owned by the broker's user with no group or
other permissions (mode 0700); otherwise the broker exits with status 2.
It neither creates nor changes that directory. The broker listens there
for a fresh shell endpoint after a shell restart; each accepted connection
receives a full snapshot before deltas. Frames are the existing length-prefixed
JSON (`protocol::write_frame`). Types live in `tuna_extension::link`:

- Broker to shell: a snapshot first on every connection, then
  `Available`, `Upsert`, `Removed`, `Unavailable` and `Forgotten` deltas,
  and notifications with their action buttons. The snapshot is a run of
  frames: `SnapshotBegin`, each extension's availability and one `Upsert`
  per contribution, `SnapshotEnd`. At its end it replaces the shell's
  state, as the control socket's does
  ([ADR 0002](0002-shell-control-ipc-envelope.md)), so a missed delta
  cannot leave the bar wrong. When the shell falls behind,
  the broker drops further state deltas and sends a fresh snapshot once
  the queue drains, so an extension's burst of updates does not cost the
  shell its link.
- No limit on contributions is shared between extensions. Each travels in a
  frame of its own, up to 128 KiB on this link (`MAX_LINK_FRAME`), which
  covers any contribution that fits a 64 KiB request. A snapshot does not
  count against the 1 MiB queue; at most one is queued at a time, and its
  size is bounded by what each extension may draw.
- When an extension goes down, the broker drops its session and
  contributions, and `Unavailable` removes them from the shell at once, as
  [extensions](../extensions.md#limits-and-crash-containment) requires.
  Only a lost shell link leaves contributions drawn insensitive.
  `Forgotten` follows when the extension is no longer enabled, and the
  shell then drops the extension itself.
- Shell to broker: `Press`, `MenuItem` and notification-action responses.
  The broker routes them through the same session checks, so the shell can
  only report rows or notification actions the extension sent.
  `SetRevoked` carries the capabilities the user revoked, by extension id.
  It is always the whole setting; the shell sends it first on every
  connection and again when the setting changes. The broker fails closed:
  it launches no extension until the first one arrives. It remembers the
  setting across shell links, and relaunches a running extension whose set
  changed without charging its restart budget.
  `SetExtensions` carries the absolute manifest paths of every enabled
  extension. It too is the whole set, not a delta; the shell sends it
  after `SetRevoked` on every connection and again when the set or a
  manifest changes. The broker compares it with what it has by manifest
  id. An unchanged extension keeps its process, restart budget and
  disabled state. A running one whose manifest changed is relaunched
  without charging its budget; a pending restart stays pending and a
  disabled one stays disabled. One left out is stopped and forgotten, and
  starts with a fresh budget if it is added again. A new one is launched
  at once, or with the first `SetRevoked` if none has arrived. A path that
  is not absolute, or a manifest that is unreadable or duplicate, is logged
  and skipped. An extension the broker already has is left alone while the
  set still lists it, even if its manifest cannot be read, so replacing
  the file does not stop it. The broker remembers the set across shell
  links. Manifests on its command line are the initial set, which may be
  empty.
- Extension processes and their sockets stay owned by the broker; they
  see no change.

**Grace period.** When the link drops, the shell keeps drawing the
last-known contributions, insensitive, until the next snapshot
(`ShellView`). The shell reconnects with the same finite budget; once it
is spent the shell shows the extensions unavailable and draws none of
their contributions, rather than waiting forever
(`LinkState::Unavailable`).

**Broker crash.** A broker crash does restart the extensions (their
sockets die with it). It is supervised with the budget above; during the
restart the shell is in grace, then shows a fresh snapshot. Broker and
shell each count the crash once, so their budgets run out together,
provided the shell waits for a restarting broker's socket for a moment
before it counts a failed connection as another loss.

## Alternatives

- **Keep the broker in the shell** (today). Simplest, no new process, but
  every shell restart restarts every extension. Rejected by the issue.
- **File-descriptor passing through the compositor** (the shell
  re-requests its extension sockets after a restart). Extensions would
  survive and the broker would stay in the shell, but the session state
  (`Session` quotas, granted caps, contributions, heartbeat) would need to
  be rebuilt from the extension side. Rejected: resynchronisation belongs
  with the state owner.
- **Run the broker as a thread in the compositor.** Ties extension
  failures to the process that must not crash; rejected under ADR 0003.

## Consequences

- One more process in the session, with its own journal identity and
  budget; extension PIDs are stable across shell restarts.
- The shell loses direct access to the extension's `Session`; anything it
  reads from one today (granted capabilities, tray supersession, notices)
  must be added to the link before the in-shell broker is removed.
- A same-UID process that can reach the reconnect socket can press rows;
  the private directory keeps other users out.

## Status of the work

The toolkit-free `tuna-extension-broker` binary now lives in
`crates/extension/src/bin/broker.rs`. It launches and supervises
extensions, owns their sessions, sends a snapshot and deltas over its
initial shell link inherited on stdin, and accepts a fresh shell endpoint
at `TUNA_EXTENSION_BROKER_SOCKET` with a fresh snapshot. It is not wired
into `tuna-shell-gtk`: the shell still uses its in-process broker, so
default behavior is unchanged. Evidence:
`crates/extension/tests/broker.rs` (the real binary keeps the broker and
hello extension PIDs stable across a fresh shell connection, restores
the toggle contribution, and routes a press back to that process),
`crates/extension/tests/link.rs`, and the unit tests in `link.rs`
(grace, finite budget).

The binary withholds revoked capabilities, as the in-shell broker does
(the `SetRevoked` tests in `crates/extension/tests/broker.rs`). It follows
extensions being enabled, disabled and updated at run time (the
`SetExtensions` tests there) and refuses a reconnect socket outside a
private directory (`the_reconnect_socket_needs_a_private_directory`).

After each launch the binary also asks the systemd user manager, through
`busctl`, to put the extension in the same resource-limited scope the
in-shell broker gives it (`crates/extension/src/scope.rs`). This is best
effort and happens only when the broker runs in `session.slice`. The
broker's tests prove the request; `scripts/tuna-extension-memory-proof`
proves the enforced memory limit under a real user manager.

`tuna_extension::broker_process::BrokerProcess` supervises the binary for
whichever process outlives the shell. It starts the broker with an initial
link that is already closed, so every shell connects through the socket.
`a_crashing_broker_is_restarted_a_finite_number_of_times` kills the real
broker until the budget is spent: contributions come back after each of the
three restarts, and after the fourth crash the shell's view (`ShellView`)
is unavailable and draws nothing. No session uses it yet.

The reconnect socket sits on a filesystem path because a new shell process
needs a way to reach a broker that outlived the old one. The broker
enforces the 0700 directory rule; choosing a path under `XDG_RUNTIME_DIR`
is the job of whoever starts it.

What remains, each as follow-up work:

- wiring `tuna-shell-gtk` to the broker behind an opt-in switch
- starting `BrokerProcess` from the session or the compositor
- manual restart of an extension
- development extensions
- broker-reported fault reasons for the Extensions window

The owner must decide this ADR before the shell or the session is wired to
the broker. Until then no session starts it and default behaviour is
unchanged.
