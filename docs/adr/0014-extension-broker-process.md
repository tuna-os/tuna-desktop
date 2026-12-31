# ADR 0014: Run the extension broker outside the shell

- Status: Accepted for an opt-in prototype (#1902); default unchanged
- Date: 2026-12-20
- Owner: project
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

**Who starts and supervises it.** The compositor starts the broker next
to the shell it supervises, so a shell restart does not touch it. The
broker is supervised with the extension restart policy: three restarts
in 4 minutes with 1, 2, 4 s backoff, then off for the session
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
  `Available`, `Upsert`, `Removed`, `Unavailable`, `Failed` and `Forgotten` deltas,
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
  `Available` carries the sandbox status the extension was launched with,
  which the Extensions window shows until the extension goes down.
  `Forgotten` follows when the extension is no longer enabled, and the
  shell then drops the extension itself.
  When the extension's restart budget is spent, `Failed` follows with the
  last fault as the user reads it, and takes the place of `Unavailable` in
  later snapshots. The shell shows the extension as failed with that
  reason and keeps listing it in `SetExtensions`, so the broker keeps it
  off across shell restarts too.
  `Failed` also says whether to announce the failure. The broker asks
  until a frame about that failure is queued to a shell; a delta it drops
  does not count, so the next snapshot asks instead. The shell then posts
  the same "was turned off" notice as without the broker, unless it holds
  the extension back. So a restarted shell repeats no notice, but posts
  one for a failure that happened while no shell was connected. A failure
  after a manual restart is a new one.
  `SearchResults` carries an extension's answer to an overview search,
  under the shell's own serial for that search. It is transient, like a
  notification, but is worth nothing late: it is in no snapshot, and the
  broker drops it when the first snapshot has not been sent yet or the
  shell has fallen behind.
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
  `Restart` names one extension the user asked to restart. The broker ends
  its process, if any, and launches it at once with a fresh budget,
  whether it was running, waiting to restart or turned off. An extension
  held back after a shell crash is not in the broker's set; restarting it
  adds it to `SetExtensions`, which starts it. With no link the request is
  logged and dropped.
  `Search` says what an extension is now searched for, with a serial that
  rises with every change of the text; an empty query ends its search. The
  shell sends it only to a running extension that holds
  `add-search-provider` and whose manifest prefix the text starts with, so
  nothing else typed crosses the link. The extension's session in the
  broker checks the grant and the prefix again, with the same matcher
  (`broker::search_terms`), and sends on only the words after the prefix.
  `ActivateResult` names a chosen row and the search it answered; the
  broker drops it unless that is the extension's newest search and the
  extension sent the row. A new shell link ends every search. The shell
  draws an answer only if it asked that extension in its newest search. It
  removes the rows at once when the extension stops or may no longer be
  asked, and when the link drops: the grace period keeps no search rows. It
  asks again only when the text changes.
- Extension processes and their sockets stay owned by the broker; they
  see no change.

**Development extensions stay with the shell.** The shell itself runs an
extension under development (`tuna-extensions dev`), with its in-process
broker, also when the standalone broker runs every installed one. Such a
session belongs to a terminal command whose socket the shell holds: it is
the extension's stderr, carries the shell's reports, and ends the session
when it closes. Nothing needs it to outlive the shell, so it ends with the
shell, as it does without the broker. The broker never hears of it: it is
in no `SetExtensions`, and no file descriptor crosses the link.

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
  must be added to the link before the switch becomes the default.
- The in-shell broker is not removed, even if the switch becomes the
  default: the shell still runs development extensions with it.
- A same-UID process that can reach the reconnect socket can press rows;
  the private directory keeps other users out.

## Status of the work

The toolkit-free `tuna-extension-broker` binary now lives in
`crates/extension/src/bin/broker.rs`. It launches and supervises
extensions, owns their sessions, sends a snapshot and deltas over its
initial shell link inherited on stdin, and accepts a fresh shell endpoint
at `TUNA_EXTENSION_BROKER_SOCKET` with a fresh snapshot.

It is off by default: without the switch the shell runs its in-process
broker as before. With `TUNA_EXTENSION_BROKER=1` in the session's
environment, and never on the login screen, the compositor
(`crates/compositor/src/extension_broker.rs`) finds the binary beside its
own or on `PATH`, creates the private directory
`$XDG_RUNTIME_DIR/tuna-extension-broker-$WAYLAND_DISPLAY`, supervises the
broker from the turn that supervises the shell, and passes the socket to
every shell. If the binary or the directory cannot be prepared it logs why
and passes nothing. The broker ends with the compositor, even one that was
killed: it is given the compositor's pid in
`TUNA_EXTENSION_BROKER_OWNER_PID`, asks the kernel to be killed with it, and
exits at once if it is already gone.

A shell given the socket (`crates/shell-common/src/extensions/remote.rs`)
launches no installed extension itself. It reads and writes the link on threads,
waits up to 3 s for the socket before it counts a loss, and draws the
broker's contributions with the same code as its own: panel indicators and
menus, Quick Settings toggles and indicators, decorations and
notifications. Extensions the crash guard holds back are left out of
`SetExtensions`, and never drawn even if a snapshot still has them. `G-EXTENSION-BROKER-SHELL`
(`scripts/lib/tuna-extension-broker-proof.sh`) kills a real shell and
checks that the broker and extension PIDs stay, the contribution returns
and a press still reaches the extension, that both shells list its sandbox
status, then restarts that extension and replaces its executable, which
restarts it again. It then searches: text without the
sample's prefix never reaches it, its row is listed, and choosing the row
reports back. Then it runs `tuna-extensions dev`: the extension is the
shell's child, its stderr and the shell's welcome reach the command, a
rebuild replaces it, and it goes when the command ends, with the broker
untouched.

Evidence for the broker itself:
`crates/extension/tests/broker.rs` (the real binary keeps the broker and
hello extension PIDs stable across a fresh shell connection, restores
the toggle contribution, and routes a press back to that process),
`crates/extension/tests/link.rs`, and the unit tests in `link.rs`
(grace, finite budget).

The binary withholds revoked capabilities, as the in-shell broker does
(the `SetRevoked` tests in `crates/extension/tests/broker.rs`). It restarts
one extension on request and reports one whose budget is spent
(`a_manual_restart_replaces_only_that_extension` and
`a_spent_budget_is_reported_with_its_reason_until_a_manual_restart`
there; the latter also checks when a notice is asked for). It reports each
extension's sandbox status
(`the_sandbox_status_is_reported_at_launch_and_after_a_reconnect`). It passes
searches on and their answers back
(`a_search_crosses_the_link_and_its_row_reports_back`).

A running extension is restarted when its executable is replaced. The shell
watches the files and asks (`CheckExecutable`); the broker compares the file
with the image it launched (`crates/extension/src/image.rs`) and restarts
the extension only if they differ, at no cost to its restart budget. The
shell also asks about every extension it lists on each new connection, so
a replacement made while no shell was connected is found
(`a_replaced_executable_relaunches_only_its_extension`,
`a_replaced_executable_leaves_the_restart_budget_as_it_is` and, for the
shell, `remote_checks_only_brokered_executables_and_only_on_connecting`).
The broker itself watches no file and has no timer for this.

The binary also follows extensions being enabled, disabled and updated at
run time (the `SetExtensions` tests there) and refuses a reconnect socket
outside a private directory
(`the_reconnect_socket_needs_a_private_directory`).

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
is unavailable and draws nothing.

The reconnect socket sits on a filesystem path because a new shell process
needs a way to reach a broker that outlived the old one. The broker
enforces the 0700 directory rule; the compositor chooses the path.

Development extensions run in the shell beside the broker
(`a_development_extension_is_not_the_brokers` in
`crates/shell-common/src/extensions/registry.rs` and the broker-mode scenarios
of the headless host test in `mod.rs`).

What remains is turning the switch on by default, a separate decision.
