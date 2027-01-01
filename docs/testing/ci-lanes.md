# CI lanes and local checks

Lane selection, the `just` recipes, the pull request checklist, and reading a
failed run.
Part of [running tests locally](../testing.md).

## Which lanes a pull request runs

Every push to `main`, the nightly schedule and `workflow_dispatch` run
every proof lane but the merge queue's `gtk-shell-smoke` (see
[Merge queue](#merge-queue)), except that a push within 3 hours of a full push
run is light (`check` and `gtk-shell-smoke` only;
[`CI_PUSH_BATTERY_WINDOW_HOURS`](../ci-runners.md#proof-lanes-in-the-merge-group-ci_proof_lanes_at)
sets the hours); a `core_apps_only` or `sound_gates_only`
dispatch (below) does not.
`select-lanes` and `check` always run, except that the nightly
(05:07 UTC) skips `check` and every proof lane when a push,
nightly or dispatch already passed the full battery on the same commit; only
`gate`, `select-lanes` and `ci-gate` run then. The `gate` job
(tuna-os/ci's shared schedule gate) looks for a successful `ci` run, and
`select-lanes` then requires one whose `parity-ledger` passed, since a merge
group and a batched light push run only the fast battery. No other event is
ever skipped, whatever the shared gate says, and a `gate` that fails skips
nothing: each job below it names its own needs' results in `if:`, since the
implicit `success()` would also require `gate`. A new job there must do the
same (`scripts/lib/ci-select-lanes-tests.py` checks it). Such a skipped
nightly also misses drift in the base images and the native Core consumer,
which pushes do not run; dispatch `ci` to check those.

To measure only the native Core consumer, dispatch `ci` with one input:
`gh workflow run ci.yml --ref main -f core_apps_only=true`. That runs the
Core image, its legs and their join, plus `check` and the packages they need
(`scripts/ci-select-lanes --core-apps-only`), and skips the VM lifecycle
matrix. It is a measurement, not a full run: its gate reports as
`core-apps-gate`, never `ci-gate`, and its `parity-ledger` is skipped, so
neither the beta plan nor the nightly counts it as a passed battery. While it
runs, or if it fails, `scripts/tuna-beta-plan` does hold back a beta of that
commit, as for any `ci` run. A dispatch without either input runs every lane.

To measure only the installed-VM sound gates (V-SOUND-FEEDBACK,
V-SOUND-PROFILE, V-SOUND-BALANCE and V-SOUND-PROFILE-RESTART), dispatch
`gh workflow run ci.yml --ref main -f sound_gates_only=true`. That runs the
`marlin-vm` lifecycle leg alone, plus `check` and the packages it needs
(`scripts/ci-select-lanes --sound-gates-only`). V-SETTINGS-USERS,
V-SETTINGS-REGION, V-SETTINGS-PRINTER-ADD, V-SETTINGS-UPDATES,
V-SETTINGS-SHARING, V-SETTINGS-ONLINE-ACCOUNTS, V-SETTINGS-BLUETOOTH and
V-SETTINGS-NETWORK are blocking gates: they run in the same leg, and a
failure there fails it.
The four sound gates are blocking too: their results show in the `marlin-vm`
job itself. The dispatch is a measurement: its gate reports as
`sound-gates-gate`, never `ci-gate`, `parity-ledger` is skipped, and a run that
fails holds back a beta of its commit in the same way. The two inputs cannot
be combined: `select-lanes` fails.

`check` is three jobs side by side: `check` (the Rust tests), `check-scripts`
(the scripts' own tests) and `check-lint` (formatting, clippy, the vendored
crates and the dependency audit). The required gate needs all three; elsewhere
in this file `check` means the three together.
The lightweight `select-lanes` job runs `scripts/ci-select-lanes`, diffs
the PR against its base, and picks the proof lanes the change can affect.
The `portal-security`, `remote-security`, `niri-parity`, `blur-parity` and
`session-restore-gtk` lanes run one after another in a single job,
`package-proofs`: each selected lane is a step with its own time limit and
artifact, and runs even when an earlier one failed. An edit to that job
selects all five. The selection:

`check-scripts` runs its slowest suites at the same time, one per CPU, with
`scripts/ci-side-by-side`. A pull request into `main` leaves the four slowest
to its merge group. A suite listed there must not share fixed paths or
ports with another one; each one's output is its own log group.

- `ci.yml`, `.github/actions/ci-tool/`, `scripts/ci-*`, `Cargo.toml`,
  `Cargo.lock`, `third-party/` (excluding `*.md`) or `scripts/tuna-nested`:
  every lane, `gtk-shell-smoke` included.
- most documentation, other workflows, `fuzz/`, the script self-tests and
  the crate layering rules (`.crate-boundaries.toml`,
  `scripts/tuna-crate-boundaries`, which `check` runs): no
  proof lanes. The selector-owned documentation exceptions are
  `docs/nested-session.md` (`arch-package`), `docs/walkthrough*`
  (`gtk-shell`) and `docs/parity/*` (`parity-ledger`), each plus the
  lanes whose artifacts it needs. `scripts/ci-select-lanes` (`OWNED` and
  `NO_LANE`) is the authoritative, ordered mapping.
- a lane's own proof script, reference fixtures or packaging: that lane
  (plus the lanes whose artifacts it needs). A `scripts/tests/` file edit
  selects the lane whose job runs that file (for example `gtk-shell` for
  `test_notify_callback_contract.py`); a test only `check` runs selects none.
  `WorkflowSync.test_lane_run_tests_select_their_lane` fails when a lane job
  runs a test the selector does not map.
- a packaged conffile (`share/pam.d/`, installed as `/etc/pam.d/tuna-lock`
  and `/etc/pam.d/tuna-lock-fingerprint`): `journey`, whose disposable Debian
  lifecycle fails when `tuna-lock`'s bytes drift from the released package's,
  plus the core lanes and every package consumer.
- anything else (crates, `share/`, other scripts): `gtk-shell` and
  `desktop-proofs` plus a round-robin slice of the other end-to-end lanes,
  rotated by run number.
  The slice size is the repository variable `CI_ROUND_ROBIN_SIZE`
  (default 2); each push to a PR covers a different slice and `main` runs
  them all after merge.
- the native Core consumer inside `marlin-vm` (`core-apps-image`, every
  `core-apps-leg` and the `native-core-apps` join) is selected as one by the
  selector's second output, `core_apps`: on a pull request only when
  `marlin-vm` is selected and the change touches `CORE_APPS_SOURCES` (the
  host driver, native observer, guest agent, image admission or the Core
  image layer); on every other event whenever `marlin-vm` runs.

The step summary of `select-lanes` names the chosen lanes and why.
Independent lanes start after selection, without waiting for workspace
tests. GTK (`gtk-shell`) and grid-cancel comparison
(`grid-cancel-comparison`, in the `desktop-proofs` lane) admission still
require the successful current-run `check`, so those two jobs need it;
the ledger also consumes its test list, and image publication waits for
it. Package and screenshot consumers still wait for their producing proof
jobs. On a pull request, `marlin-vm` and the native Core consumer
(`core-apps-image` and its legs) start only after the three check jobs
(`check`, `check-scripts` and `check-lint`) pass; on other events they wait
for those jobs but run whatever the result.

The `ci-gate` job requires both infrastructure jobs to succeed and fails
when any selected job fails or is cancelled. Only unselected proof lanes may
be skipped, and `check` only on a [skipped nightly](#which-lanes-a-pull-request-runs);
the `native-core-apps` join in particular must succeed whenever
its consumer was selected, so a skipped join fails the gate too. To run
every lane on a branch, dispatch `ci` on it without either input.

On push, schedule and dispatch that job reports as the check `ci-gate`, except
that a `core_apps_only` dispatch reports it as `core-apps-gate` and a
`sound_gates_only` one as `sound-gates-gate`. On a
pull request or merge group it reports as `proof-lanes`, and the check named
`ci-gate` that the ruleset requires comes from `pr-gate`. `pr-gate` waits
only for `select-lanes`, `check`, `ratchet` and, in a merge group, for
`gtk-shell-smoke` when selected and, if it touches Runa, [`runa-tests`](#runas-unit-tests-in-the-merge-group). A pull request therefore merges on
`pr-gate` without waiting on
the proof lanes in GitHub's hosted queue. A red `proof-lanes` still shows on
the pull request. See [ci-runners.md](../ci-runners.md#the-required-ci-gate).

A dispatch on a pull request's head commit therefore reports its all-lanes
verdict as a check named `ci-gate`, the same name as the pull request's
required check from `pr-gate`. A red lane in that run can make the required
check look red on the commit although `pr-gate` passed. To tell the two apart,
open the check's log: `pr-gate` lists seven jobs, the all-lanes job lists every
lane. A new push gives the pull request a new head with its own `ci-gate`.

### Merge queue

`ci` also runs on `merge_group`, the event GitHub raises for each merge
queue entry: a temporary branch holding `main` plus the queued pull
requests ahead of that entry. A merge group is not a `pull_request`; it
runs a fixed fast battery: `scripts/ci-select-lanes` selects only
`gtk-shell-smoke` (its `MERGE_QUEUE`), so the group runs `select-lanes` and
that one GTK session, `check`, and `ratchet`, because two pull requests can
exceed a budget together, plus `coverage` and `visual-capture` when the diff
selects them ([why](#where-coverage-and-visual-capture-run)), and
`runa-tests` when it touches Runa
([below](#runas-unit-tests-in-the-merge-group)). `gtk-shell-smoke` runs `scripts/tuna-gtk-shell-proof
--smoke-only`: session start, the bar (`G-PANEL`, `A11Y-PANEL`), three app
windows (`G-WINDOWS`), the overview (`G-OV-OPEN`, `G-OV-PICK`), locking
over the bar's menus and unlocking through PAM (`G-LOCK-WITH-MENU-OPEN`)
and `G-SHELL-STABLE`. Every other lane runs on the push to `main` the group
becomes and nightly. The merge queue rule requires the group's `ci-gate` (from
`pr-gate`), which waits for the smoke. A pull request into `main` does not run
it, nor the four slowest tests in `check-scripts`
([why](../ci-runners.md#what-a-pull-request-runs)).

Two things to keep in mind:

- A group takes about as long as `check`, so a group size of one is
  affordable; see [ci-runners.md](../ci-runners.md#what-a-merge-group-runs).
  A regression only the full battery catches shows on `main` after the
  merge, not in the queue.
- Only `ci` and `actions-security` report on a merge group. Of the workflows
  `ci` calls (below), the group runs `ratchet`, `coverage` and
  `visual-capture`; requiring one of the others from the queue without
  running it on `merge_group` holds every queued pull request forever.

`WorkflowSync.test_the_merge_queue_gets_its_required_check` in
`scripts/lib/ci-select-lanes-tests.py` fails if the trigger is removed.

### Workflows `ci` calls on a pull request

A pull request starts one workflow run, `ci`, and its `proof-lanes` check
(the `ci-gate` job) covers everything. The other PR-time workflows are reusable (`workflow_call`) and
`ci` calls each one as a job of its own when the change touches its paths,
on the pull request unless the table says otherwise:

| `ci` job | Workflow | Runs when the change touches |
|---|---|---|
| `ratchet` | `ratchet.yml` | every pull request and merge group |
| `coverage` | `measured-coverage.yml` | `crates/`, `Cargo.*`, the coverage scripts and floors; merge group only |
| `visual-capture` | `visual-capture.yml` | the capture scripts, `docs/visual-capture-*`; merge group only |
| `site` | `pages.yml` | `site/` |
| `vm-release` | `vm-release.yml` | the VM release scripts |
| `perf-baseline` | `performance-baseline.yml` | performance scripts and budgets |
| `stress` | `stress.yml` | the stress harness |
| `fuzz` | `fuzz.yml` | `fuzz/`, the schema crates, the extension API, `crates/ipp` and the shell lifecycle registry |
| `bench` | `bench-vs-gnome.yml` | the GNOME-against-Tuna benchmark; one short pass, or the full run with the `bench-full` label |
| `corral-tools` | `corral-visual-tools.yml` | the corral capture tools |
| `runa` | `runa-gpu.yml` | `runa/`, `crates/`, `Cargo.lock`; merge group, and with `parity-ledger` on `main`; its `gpu` job is by hand only |

The exact paths are in `scripts/ci-select-workflows`, which `select-lanes`
runs on the pull request's or merge group's diff. Editing that script
selects every workflow.
On push, schedule and dispatch each workflow keeps its own triggers and runs
as before. `baseline.yml` (the GNOME baseline capture) runs on schedule and
dispatch only.

A called workflow's checks appear under the caller's job name, for example
`ci / coverage / measured-coverage`. Inside it `github.workflow` is the
caller's name (`ci`), so its `concurrency` group uses a literal prefix, and
the caller job grants every permission the called jobs declare.
`scripts/lib/ci-select-workflows-tests.py` checks both, and which workflows
trigger on `pull_request`.

`actions-security.yml` is not called by `ci`. It triggers itself on every
pull request and merge group, with no paths filter, because the organization
ruleset requires its checks by their exact names, `lockfile` and `zizmor`.

`zizmor` also runs `scripts/check-workflow-size`. GitHub starts no job of a
workflow file above about 512,000 bytes and shows no error, so `ci-gate` would
never report. The check fails at 480,000 bytes. To make room, move a long
`run:` body into a script under `scripts/`, as
`scripts/tuna-clouddrive-mount-proof` does.

### Where coverage and visual-capture run

Decided in [#3670](https://github.com/tuna-os/tuna-desktop/issues/3670):
**in the merge group**. In a CI minutes audit (December 2026) `coverage` was
about 10% and `visual-capture` about 3% of pull request `ci` minutes, and no
ruleset requires either.

| Option | Cost | Effect |
|---|---|---|
| Every push (before) | about 13% of pull request `ci` minutes | result on each push |
| Merge group (chosen) | once per queued pull request; a branch is pushed about four times ([ci-runners.md](../ci-runners.md#proof-lanes-in-the-merge-group-ci_proof_lanes_at)) | result at queue time |
| Label | least | runs only when someone remembers to add it |

The cost of the choice: a pull request no longer shows a coverage floor or a
capture failure before it is queued. Neither blocks the merge, as before.
Coverage also runs on the push to `main`; visual capture has no push trigger,
so look at the group's `proof-lanes` or dispatch `visual-capture.yml`.

`runa` runs in the merge group for the same reason: it was about 47% of the
runner minutes of pull request `ci` runs in a sample from 27 to 29 December
2026. On `main` it runs wherever `parity-ledger` does (a full push battery, the
nightly and a dispatch), which cites its session checks as `S-RUNA-*`
(`runa/checked` records them) and waits for them.

### Runa's unit tests in the merge group

`runa-tests` runs all of Runa's unit tests (`cargo test --locked` in `runa/`)
in each merge group that touches `runa/`, `crates/` or the other paths
`scripts/ci-select-workflows` lists for `runa`. The required `ci-gate` waits
for it, so a red test keeps the change out of `main`. A pull request runs
none of them. The group's `runa` job runs a few on a release build, but the
required `ci-gate` does not wait for that job. `runa.yml` runs them all too,
but on the push to `main`, after the merge, and not when only
`crates/shell-gtk` changed, whose rules Runa builds in.

It took 2 minutes with a current build cache and 7 with an older one
(30 December 2026), beside `check`, which takes 12 to 15 minutes in a merge
group, so the queue does not wait longer. The build cache is the one
`runa.yml` saves on `main`; the longer times are for a dependency change
that main has not built yet.

It also runs wherever `parity-ledger` does (a full push battery, the nightly
and a dispatch), and hands it the list of tests that passed, for the ledger's
`runa:<name>` references ([parity-ledger.md](../parity-ledger.md#tests-column)).

## Before opening a PR

Run the workspace checks locally before opening a PR (`just check`):

```sh
cargo fmt --all -- --check
scripts/tuna-crate-boundaries
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The SVG helper checks a bounded inventory of raw directory names twice through
the same open descriptor. A membership change rejects the receipt even when
directory timestamps do not change. This is not an atomic filesystem snapshot.

Clippy runs with `-D warnings`, so any warning fails CI.

`scripts/tuna-crate-boundaries` checks the workspace crate layering in
`.crate-boundaries.toml` ([crate layers](../architecture.md#crate-layers)):
for example, `tuna-output` must never reach Wayland, GTK, GLib or the
shell-control wire schema, directly or transitively. It reads `cargo
metadata` and builds nothing (under a second), so `check` runs it right
after the Rust toolchain is installed. A failure prints the crate, the
forbidden package, the dependency path that pulls it in and the rule's
reason; `python3 scripts/tests/test_crate_boundaries.py` is its self-test.

`cargo test --workspace` includes the 100-run shell fault harness
(`hundred_fault_runs_keep_apps_alive_and_resync` in
`crates/compositor/tests/recovery.rs`) and needs no display or GPU.

After rendering, every backend flushes queued Wayland events before sleeping.
A frame callback must not wait for an unrelated client request or another loop
wake to reach its client. This delivery flush does not schedule another render;
actual presentation and animation cadence still require graphical proof.

The real Wayland-wire pointer tests in `crates/compositor/tests/move_resize.rs`
cover a window mapping beneath a stationary pointer (#425). The scene repick
must send `wl_pointer.enter` before any press, the first click must arrive
without replay, and closing the window must re-enter the window beneath.
The existing press-time refresh remains a separate regression; releases
keep Smithay's implicit grab ownership.

The lock-screen PAM test (`crates/compositor/tests/pam_unlock.rs`) needs
`pam_wrapper` (`libpam-wrapper` on Ubuntu). Without it the test prints
`pam_unlock: pam_wrapper not installed, skipped` and passes. CI sets
`TUNA_REQUIRE_PAM_WRAPPER=1`, which turns that skip into a failure; set it
locally to be sure the test really ran:

```sh
TUNA_REQUIRE_PAM_WRAPPER=1 cargo test --workspace
```

`scripts/tuna-auth-owner-ci-proof <artifact-directory>` runs the actual
native ownership and private PAM retirement cases. Its PID readiness
markers are published only after complete PID contents are written.
The PAM services come from a preloaded `pam_start`
(`crates/compositor/tests/fixtures/pam_confdir.c`), not `libpam_wrapper`: its
processes race for shared `/tmp/pam.X` directories, and a helper that loses
exits before its module runs (#2305). An attempt that never reaches its
module is reported as refused or as never answered.
Artifacts retain supervised test-client panics and early compositor exit
status; a compiled test or cache hit is not a substitute for these cases.
The native probe keeps a libc `getenv` reader running across launch and
teardown and asserts the compositor's `WAYLAND_DISPLAY` never changes.
The real supervised control client still receives the private display.
This guards the startup race seen in #919: changing process environment
after GIO workers start can free the `environ` array while native
`getenv` traverses it. Child commands, including the bell player, receive
their display explicitly; no startup or teardown environment rewrite is safe.

The focused private-helper proof is
`TUNA_REQUIRE_PAM_WRAPPER=1 cargo test -p tuna-compositor --test pam_helper`.
An authenticated reply is provisional until the helper exits, its process
group has no live members, and its leader is reaped. The bounded `/proc`
scan tolerates only process disappearance (`ENOENT`; `ESRCH` when a
process is reaped between opening and reading its `stat` file; or the
process group `-1` the kernel prints for one released during that read);
other scan failures keep retirement quarantined. Its 500 ms cleanup budget
is separate from the conversation deadline and is not extended on a race.

Run one crate with `cargo test -p <package>` (package names are in each
crate's `README.md`, for example `cargo test -p tuna-compositor`).

Native resource observation regressions live in
`crates/wallpaper-svg/src/resource.rs`. Select `resource::tests::` in the native
test invocation when checking these cases separately.

The concurrent membership regression adds `new.conf` after the first directory
inventory and must reject that observation without sleeps or timestamp advances:
directory size, mtime and ctime can all remain equal across a member addition.
The observer compares two bounded, sorted raw-name inventories through the same
opened directory, then retains the descriptor/pathname identity guards. The
rescan-bound regression also requires an over-limit second inventory to fail.
These are nonrecursive observations, not atomic filesystem snapshots or proof
against mutations after the final guard; native file hashing and symlink
following retain their separate coverage.

Desktop-entry launch coverage lives in `tuna-shell-host`:
`cargo test --locked -p tuna-shell-host --lib apps::`.
It checks quoted multiword and empty arguments, field-code expansion after
argument grouping, and literal `$HOME` handling. Desktop `Exec` commands are
parsed as an argument vector, never evaluated by a shell.

`scripts/lib/tuna-perf-repeatability-tests.py` uses POSIX-shell logging-only
stubs for `sudo`, `truncate`, and `rm`, avoiding 96 unnecessary Python startups
per full paired scenario; its arity-prefixed NUL argv journal preserves empty
arguments, newlines, and non-UTF-8 bytes without shell re-parsing.
The Python VM stub still exercises real `Popen`/`Handoff` termination and
reaping rather than creating guests.
This fixture optimization does not replace the twelve real guest acquisitions
or change production measurement windows.

## Local iteration with `just`

Iterate locally before pushing; a local loop is much faster than a CI
round trip. The [`justfile`](../../justfile) wraps the commands below with the
settings local builds need (`just` lists the recipes):

| Recipe | Runs |
|---|---|
| `just check` | `fmt-check`, `crate-boundaries`, `rerun-policy`, `clippy` and `test`, like the `check` job's core |
| `just test [cargo args]` | `cargo test --workspace`, or e.g. `just test -p tuna-compositor --lib orca::` |
| `just clippy` / `just fmt` / `just build [args]` | the matching cargo command |
| `just doc-refs [base]` | `scripts/tuna-doc-refs --base <base>` (default `origin/main`, also the fallback when `base` is missing): relative links and backticked repository paths in the Markdown changed since `base` must resolve, as in the `check` job |
| `just proof <name> [args]` | `scripts/tuna-<name> --artifacts <tmp>`, e.g. `just proof gtk-shell-proof` |
| `just ci-artifacts <run> [name]` | downloads a CI run's artifacts and prints the directory |
| `just clean` / `just gc` | deletes this worktree's target / frees disk (below) |
| `just dev-box [--name N] [--replace]` | builds [`packaging/dev/Containerfile`](../../packaging/dev/Containerfile) (Fedora 44 with the build and proof dependencies) and creates the `tuna-dev` distrobox from it; run recipes inside with `distrobox enter tuna-dev -- just …` |
| `just disk-guard [--watch [s]]` | frees disk now, or keeps checking every `s` seconds (below) |

The real-client native DnD regressions in
`crates/compositor/tests/data_device.rs` run with
`cargo test -p tuna-compositor --test data_device native_`. They cover a valid
press serial followed by held-button motion to another client before
`start_drag`, plus same-surface and source-less starts. With no subsequent input
motion, protocol barriers must already deliver target-local Enter/Motion and,
when a source exists, its MIME offer and actions. Wrong-client events, invalid
serial acceptance, and cross-client source-less offers are rejected; the initial
offer must still negotiate a valid drop and Finish. Existing cancellation,
source/icon lifetime, and touch controls remain in the same test target.
This matches Mutter 51's initial-focus path:
[attaching the drag handler immediately invalidates focus](https://github.com/GNOME/mutter/blob/51.0/src/wayland/meta-wayland-input.c#L288-L325),
and [drag focus sends the destination its offer while restricting source-less drags to the origin client](https://github.com/GNOME/mutter/blob/51.0/src/wayland/meta-wayland-data-device.c#L337-L397).

`scripts/tuna-gtk-shell-proof --app-menu-only --artifacts DIR` runs
G-FAVORITES-IMPORT, G-APP-MENU, G-SCROLL-NEW-WINDOW, G-APP-MENU-FLATPAK,
G-UPDATES, G-DASH-PIN-DND and G-FAVORITES-LIVE (#1182, #1183, #1708, #1713, #2019): the old `tuna-shell/favorites.json` pins, seeded before the shell
starts with `favorite-apps` unset, imported once into the key and shown in the
dash; the app-icon
menu from a right click, a long press and Shift+F10 or Menu (rows pressed
through AT-SPI, GPU rows from a switcheroo-control stub on the private system
bus, App Details from a GNOME Software stub), pinning by dragging from the
grid, reordering and unpinning on Show Apps with real pointer drags,
`gsettings set favorite-apps` reaching the dash without a restart, and
Super+Return opening one window of the focused app in scroll mode only.

The GTK proof's focused slices (`--*-only`) run one at a time. A new slice
adds its usage line above `# end of --help` in the script's header (`--help`
prints up to that line) and one case arm that calls `only_mode` with its flag
and the traits it needs: `source-build` refuses `--installed-package`, and
`no-media-source`, `no-examples` and `no-camera-policy` skip the full run's
media-source receipt, example-client build and camera policy. No other
slice's checks change.

`scripts/tuna-gtk-shell-proof --window-attention-only --artifacts DIR` runs
G-WINDOW-ATTENTION (#1185): a libadwaita window presents itself
(`TUNA_TEST_REQUESTS` `present`) while another app's window has focus. Focus
must stay, the compositor state must flag it (`demands_attention`), the
shell's banner must read "“Attention Window” is ready" under the app's name,
a click on the banner must focus the window and withdraw the notification, and
after a second refusal a click on the window itself must withdraw it too.
`window-attention.png` in DIR shows the banner.

`scripts/tuna-gtk-shell-proof --keyring-prompter-only --artifacts DIR` runs
the keyring prompter gates (#1188) with a fixture that speaks gcr's prompter
protocol (`scripts/lib/tuna-keyring-prompter-probe.py`). G-KEYRING-PROMPTER
answers a password, a new password with a mismatch first, and confirm prompts
in the real dialog and checks what the client receives and that the screen is
dimmed. G-KEYRING-ISOLATION has a second client try to perform, stop and take
over the first one's prompt while `dbus-monitor` watches the bus.
`keyring-password.png` and `keyring-new.png` in DIR show the dialog.
G-KEYRING-CAPS-LOCK (#2736) presses Caps Lock on a new-password, a confirm and
an unlock prompt: the password prompts must warn under their entries only while
the lock is on, and the confirm prompts never (`keyring-caps-lock.png`).
Then the real clients use the same dialog (#2572). G-KEYRING-GNOME-KEYRING:
gnome-keyring-daemon unlocks a locked login keyring for `secret-tool`, after a
wrong password, and creates a new keyring and opens it again.
G-KEYRING-SSH-AGENT: gcr-ssh-agent signs with a passphrase-protected key.
G-KEYRING-PINENTRY: pinentry-gnome3 returns the typed passphrase. They need
`gnome-keyring`, `secret-tool`, gcr 4's `/usr/libexec/gcr-ssh-agent` (`gcr4` on
Ubuntu) and `pinentry-gnome3`; `keyring-real-*.png` in DIR show their prompts.

`scripts/tuna-gtk-shell-proof --background-menu-only --artifacts DIR` runs
G-BACKGROUND-MENU (#1184): a right click, then a primary press held past
500 ms, on the wallpaper must open "Change Background…", "Display Settings"
and "Settings". Each row must run a stand-in `gnome-control-center` with its
panel, Escape must close the menu, and a short click must open nothing.
`background-menu.png` in DIR shows the menu.

`scripts/tuna-gtk-shell-proof --clipboard-only --artifacts DIR` runs the
clipboard history gates (#1556, `docs/design/clipboard-history.md`) with a
GTK client (`scripts/lib/tuna-clipboard-client.py`) that copies and pastes
on request. G-CLIPBOARD-OFF: at the default (off, as GNOME 51 has no
history) a copy shows no indicator and Super+Shift+V opens nothing.
G-CLIPBOARD-HISTORY: with `org.tuna.shell.clipboard enabled` on, three
copies show and flash the indicator, Super+Shift+V lists them newest first, typing
narrows the list and Enter makes the pick the clipboard the client then
pastes. G-CLIPBOARD-SENSITIVE: a copy offering
`application/x-nspasteboard-concealed-type` still pastes and is kept masked
(current row and history row read "Password, copied …, hidden"); pressing
"Show password" shows its text, closing the history hides it again, and the
nested log never holds it. G-CLIPBOARD-EDIT: pressing Edit on Current Clipboard
opens the Edit sub-view with the full text, auto-saves typed edits after the
debounce, updates Current Clipboard, and serves the edited text to a pasting
client. G-CLIPBOARD-IMAGE: copying an image renders a thumbnail, matches
search by "Picture", and activating it serves the original 37x23 image back
to the client. G-CLIPBOARD-LOCK: Super+Shift+V is ignored on the lock screen,
copies attempted while locked are not recorded, ordinary history entries
survive lock, and sensitive entries are dropped on lock. G-CLIPBOARD-CLEAR:
Clear All empties History while keeping the current clipboard, and Clear
clipboard hides the indicator and leaves nothing to paste. With `org.tuna.shell.clipboard
toggle-clipboard-history` set to Super+V, the clipboard history takes that
chord from GNOME's notification list (unit-tested in `crates/shell-common/src/keybindings.rs`). G-CLIPBOARD-DBUS: `org.tuna.Shell.ClipboardHistory1` serves its public metadata without a grant, rejects unidentified callers (`NotAllowed`), prompts `"Allow “org.tuna.ClipboardDbusProof” to see and paste your clipboard history?"` on first call from a bubblewrap `/.flatpak-info` caller (`scripts/lib/tuna-clipboard-dbus-client.py`), persists `Allow` in `org.tuna.shell.launcher clipboard-history-allowed-clients`, withholds concealed entries from `List`/`Get`, delivers `Paste` (`Ctrl+V`, and `Ctrl+Shift+V` when the focused window matches `shift_app_ids`), honours `Delete` and `Clear`, refuses every method while locked (`Locked` for the granted app, `NotAllowed` with no prompt for another, during and after the lock), and persists `Deny` in `clipboard-history-denied-clients` without re-prompting. `clipboard-history.png` in DIR shows the open history.
The same run then executes G-CLIPBOARD-PERSIST (#1207, P-SY-11) with real
GTK apps (`scripts/lib/tuna-clipboard-proof.sh`, and
`scripts/lib/tuna-test-window.py` clipboard requests on `Gdk.Clipboard`):
one copies text and exits by being killed, another copies an image and
closes its window; a separate reader app must paste the same text and a
37x23 image after each owner is gone, and a new owner's copy replaces the
retained one. The full run, which the `journey` job runs against the
installed package, makes the same assertion.

`scripts/tuna-gtk-shell-proof --gtk-notifications-only --artifacts DIR` runs
the org.gtk.Notifications gates (#1531, GNOME 51's GtkNotificationDaemon).
The shell must own the name (G-GTK-NOTIFY-OWNER) and refuse an app id with
no `.desktop` file with `org.gtk.Notifications.Error.InvalidApp`
(G-GTK-NOTIFY-INVALID). A host GApplication's `g_application_send_notification`
must show under the app's name, and a pointer click on the banner must reach
the app as `app.open(42)` with an activation token (G-GTK-NOTIFY-GAPP). A
sandboxed app (bubblewrap with `/.flatpak-info`, as Flatpak runs it; on
Ubuntu 24.04 through Flatpak's AppArmor profile) sends through the installed
xdg-desktop-portal, whose GTK backend forwards it to org.gtk.Notifications;
a pointer click on its Reply button must reach the app as
`app.reply("thread-7")` (G-GTK-NOTIFY-PORTAL). What
xdg-desktop-portal-gnome 51 forwards, a button naming no `app.` action, must
come back as `ActionInvoked`, and `RemoveNotification` must take a
notification away (G-GTK-NOTIFY-INVOKED). A button with the purpose
`im.reply-with-text` must open the banner's reply field, and the text typed
there must come back as `ActionInvoked` with the target, the platform data and
the text (G-GTK-NOTIFY-REPLY, #1981); its client calls org.gtk.Notifications
directly, not through the portal. An `app.` action whose app owns no
bus name and has no `.service` activation fails with `ServiceUnknown` and
must fall back to opening the app once without replaying arguments
(G-GTK-NOTIFY-NO-OWNER-OPEN, #1855). Needs `bubblewrap` and `flatpak`.
`gtk-notify-portal.png` in DIR shows the expanded portal banner.

`scripts/tuna-gtk-shell-proof --window-leak-only --artifacts DIR` runs
G-WINDOW-LEAK (#1088): after five warm-up windows, 100 libadwaita windows
(`TUNA_WINDOW_LEAK_WINDOWS` sets the count) are opened and closed, odd ones
with Alt+F4 (the app destroys its window; the close effect plays) and even
ones by killing the app (its connection closes with every object alive).
The compositor's `Pss_Anon` must stay within 8 MiB, and its open
descriptors within two, of the warm state, a bound independent of the
number of windows; each window used to keep about 1.65 MB.
`scripts/lib/tuna-resource-sample.py` reads them from `/proc` and leaves
`window-leak-{before,after}.json` and `window-leak-diff.txt` in the
artifacts. The compositor side is `cargo test -p tuna-compositor --test
window_teardown`: a toplevel with and without an `xdg_dialog_v1`, a
subsurface, a grabbing popup and uploaded shm buffers, closed by destroying
every object or by disconnecting, must drop every surface's server-side
data, and the window manager must name the window nowhere.

`scripts/tuna-gtk-shell-proof --protocols-only --artifacts DIR` runs
G-WAYLAND-INFO and the Mutter 51 protocol gates (#364, #588), each driven by
a real client, `crates/compositor/examples/protocol-probe.rs`, that exits
with a `FAIL` line when the session answers otherwise than Mutter 51 does.
G-XDG-WM-BASE-7: a version 7 bind sees a maximized window tiled and
constrained on every edge, a version 6 bind the tiled states alone.
G-XDG-FOREIGN-V1: a GTK 3 `zxdg_exporter_v1` handle imported through
`zxdg_importer_v2` parents the dialog (the compositor state's
`parent_window_id`), revoking the export destroys the import and unparents,
a v2 handle imports through v1 and an unknown v1 handle is destroyed.
G-WL-FIXES: `wl_fixes` 1 destroys a second registry and the connection
carries on. G-WL-SEAT-10: with a real key held for two seconds, a version 10
`wl_keyboard` is told repeat rate 0 and hears `repeated` keys until the
release and none after it, while a version 9 one is told the seat's rate and
hears the press and release alone. G-BACKGROUND-BLUR: `ext_background_effect_manager_v1` offers
blur, and a clear window whose surface is a blur region smooths the
one-pixel stripes of a maximized window behind it (mean step between
neighbouring pixels below 16) while beside it they stay sharp (above 128),
from `background-blur.png` (the rounded regions GTK 4.24 sends, at
fractional scales and against GNOME 51 itself, are the `blur-parity`
lane's: [Rounded background blur parity](parity-and-performance.md#rounded-background-blur-parity)).
G-BACKGROUND-BLUR-CLONE: the overview preview of a clear window over bars (a
subsurface below it), its left half a blur region, smooths the bars inside
the region (contrast along a row below 40) and keeps them sharp beside it
(above 150), from `background-blur-clone.png`.
G-SYNCOBJ: the nested session's software
renderer has no timeline syncobjs, so the compositor logs Mutter's reason
(`explicit sync disabled: …`, one of `meta-wayland-linux-drm-syncobj.c`'s
messages) and no client finds `wp_linux_drm_syncobj_manager_v1`.
G-XWAYLAND-GRAB: an X11 probe on the session's
Xwayland takes `XGrabKeyboard`; as WM_CLASS `remote-viewer` (Mutter's
built-in list) its grab is granted, a real Super tap reaches it and the
overview stays shut until Super+Escape gives the shortcuts back, while as
`XTerm` its grab is refused and Super opens the overview.
G-TOPLEVEL-DRAG: a real button press in the probe's window starts a drag-and-drop with a new, unmapped toplevel
attached through `xdg_toplevel_drag_v1` at offset (30, 15); as xdotool
moves the pointer the window's origin is the pointer less that offset,
and releasing over nothing sends `dnd_drop_performed` then `cancelled`
and leaves the window where it fell.
G-TOPLEVEL-DRAG-SHAKE: the probe's window, shown and maximized, is attached
to a drag from a real press in it (`toplevel-drag --maximized`); 40 px down
and 250 px across the state file still reports it `Maximized` with the same
rectangle, past 48 px down it is `Floating` at its old size with the pointer
at the same proportion of its frame, and it follows the pointer and stays
where it is dropped.
G-VIEWPORTER: the green right half of a red and green buffer fills a window
of the viewport's size, and `viewport_exists`, `bad_value` and
`out_of_buffer` are raised. G-FRAME-PACING: five updates committed at once
behind `wp_fifo_v1` barriers are each presented in turn, while without
barriers only the last is. G-IDLE-INHIBITOR: with a one second
`ext_idle_notifier_v1` timeout, a shown window's inhibitor holds idleness off,
and lapses while the window is minimized. G-XDG-DIALOG: a modal dialog dims
its parent and keeps the focus the parent asks for until `unset_modal`.
G-XDG-ACTIVATION: a focused client's token focuses another client's window
once; one without a serial or focus only demands attention.
CI runs the slice in the `gtk-shell`
job; its `protocols/assertions.txt` feeds the ledger.

`scripts/tuna-toplevel-drag-proof` (#1742) is the real-client counterpart:
inside an already isolated nested session it drives a Chromium build with
`WaylandXdgToplevelDrag` using xdotool input only, and asserts from the
client's `WAYLAND_DEBUG` trace that `get_xdg_toplevel_drag` and `attach`
were actually sent, a tab torn out of the strip follows the pointer, a
release sends `dnd_drop_performed`, a drop over the original window's strip
reattaches it, Escape sends `cancelled`, and the owner's exit releases the
grab. After each move it waits until the state file reports the pointer
there, so no check reads a snapshot from before the move. CI runs it as
G-TOPLEVEL-DRAG-BROWSER in the `blur-parity` lane, whose Fedora 45 image holds
Fedora's Chromium: `tests/blur-reference/run-toplevel-drag.sh` starts the
packaged compositor on an Xvfb and session bus of its own and runs the proof
with `--browser-no-sandbox` (the container runs as root; `manifest.json`
records it as `no_sandbox`). `scripts/tuna-blur-parity` runs it whether or not
the background-effect capture passed, for eight minutes at most, and records
one pass or fail line; a missing request, an incomplete manifest or a timeout
fails the lane. The manifest, browser log, state snapshots and screenshots are
in the artifact's `toplevel-drag/`. The proof's parsing, geometry and option
checks run in the `check` job (`scripts/tests/test_toplevel_drag_proof.py`). It
qualifies nested Chromium, not native hardware.

G-TOPLEVEL-DRAG-SCROLL is the same Chromium journey in scroll mode
(`run-toplevel-drag.sh ... scroll`, the proof's `--scroll`; artifact
`toplevel-drag-scroll/`). A real Super+Shift+T enters scroll mode, checked in
the compositor's state; the tab leaves its column by the side, follows the
pointer, and dropped over the left of the original column must become the
column left of it. Reattach, Escape (which brings the column back) and the
browser exiting mid-drag are checked too.

`scripts/tuna-toplevel-drag-firefox-proof` is its Firefox sibling,
G-TOPLEVEL-DRAG-FIREFOX, run the same way (`run-toplevel-drag.sh ... firefox`)
with Fedora's Firefox from the same image, a throwaway profile without
first-run pages, no `DISPLAY` (so it can only be a Wayland client) and no
content sandbox (`manifest.json` records it as `no_sandbox`). With pointer and
keyboard input alone it drags a tab of a two-tab window onto the empty desktop,
checks that a second window appears and stays mapped, and drags that tab back
onto the first window's strip. It then presses Escape with the button still
held in another drag and checks that the drag ends and that clicks and keys
switch tabs, and does the same after killing Firefox mid-drag and starting it
again. Each window's tab is read from the titles Firefox sets on its toplevels
and from captured pixels. The packaged Firefox is not expected to use
`xdg_toplevel_drag` (162.0.2's libraries do not name it), so the observed
`trace_counts` are recorded in the pass line and `manifest.json`, not
required, and no window is expected to follow the pointer. A Wayland client
sees Escape and a drop on nothing alike (`wl_data_source.cancelled`), so how
many windows Firefox has after Escape is recorded too, not asserted (162.0.2
tears the tab off). Its evidence is in the artifact's `toplevel-drag-firefox/`,
and its parser checks are in
`scripts/tests/test_toplevel_drag_firefox_proof.py`. It qualifies nested
Firefox, not native hardware.

G-OSK-INPUT-PANEL, in the same slice: with `screen-keyboard-enabled` on, a
`zwp_text_input_manager_v3` version 2 field (`protocol-probe text-input-v2`)
enabled alone opens no keyboard; `show_input_panel` and commit open the
shell's keyboard (its `tuna-osk` layer in the state file, slid in within
2 s), `hide_input_panel` and commit close it while the field keeps keyboard
and input-method focus, `show_input_panel` opens it again, and
`set_available_actions` with `none` raises `invalid_action`, as Mutter 51's
`text_input_commit_state` and GNOME's keyboard do.

`scripts/tuna-gtk-shell-proof --inhibit-portal-only --artifacts DIR` runs
G-INHIBIT-PORTAL (#1532): the installed xdg-desktop-portal-gtk, started
once org.gnome.SessionManager and org.gnome.ScreenSaver have owners, takes
a logout and suspend inhibit for an app with an id
(`scripts/lib/tuna-inhibit-portal-client.py`, as the portal frontend calls
it). The inhibit must reach the session manager (`InhibitedActions` 5, the
app's inhibitor listed), take a weak logind `shutdown:sleep` inhibitor from
the logind stub, be listed by the logout and power-off dialogs, and go away,
weak inhibitor included, when the app closes its request.

`scripts/tuna-gtk-shell-proof --preview-close-only --artifacts DIR` runs
G-OV-CLOSE (#1530): with a Wayland window, an XWayland `xev` and a window
with unsaved changes (`scripts/lib/tuna-test-window.py` with
`TUNA_TEST_CONFIRM_CLOSE=LOG`, whose close request asks "Save changes?" in
a modal `Gtk.AlertDialog`) in the overview, a real pointer hovers each
preview, moves onto its close button and clicks it. The Wayland and X11
windows close (xdg_toplevel.close, WM_DELETE_WINDOW) with the overview still
open and the window never activated; the third app is asked, keeps its
window and shows its dialog, and the overview leaves for it, as GNOME 51's
`windowPreview.js` (`_deleteAll`, `addDialog`) does.

`scripts/tuna-gtk-shell-proof --dnd-overview-only --artifacts DIR` runs
G-DND-OVERVIEW (#1189), the same function the full GTK proof calls after
G-OV-DND: a client drag through the overview as GNOME 51 handles it
(`overview.js` `_onDragBegin`/`_onDragMotion`/`_onDragEnd`, `panel.js`
`ActivitiesButton.handleDragOver`, `layout.js` `HotCorner.handleDragOver`,
`workspaceThumbnail.js` `handleDragOverInternal`). The drags are real:
`scripts/lib/tuna-test-window.py` with `TUNA_TEST_DRAG=LOG` is a GTK 4 window
whose label starts a `Gtk.DragSource` drag and takes its drop, and every
button and move is X11 input through the nested window. Gates:
G-DND-HOT-CORNER (the pointer to the corner opens the overview and the drag
survives it), G-DND-WINDOW-SWITCH (a drag resting on the target window's
preview activates and raises it no sooner than 750 ms after the last motion,
and the drop lands in it), G-DND-ACTIVITIES (resting on the Activities button
opens the overview no sooner than 250 ms after the last motion),
G-DND-ACTIVITIES-CLOSE (the same rest closes an overview that is showing),
G-DND-CANCEL-RETURNS and G-DND-DROP-RETURNS (a workspace activated by
hovering a thumbnail is left for the starting workspace, the overview
closing, when Escape cancels the drag or the button is released), and
G-DND-TOUCH (real GTK 4 touch drags through `TUNA_PROOF_SWIPE_INPUT` open
the overview from the hot corner and Activities, activate a window preview
after 750 ms for a stationary drop, switch thumbnails, and return to the
starting workspace on drop, while plain touch motion across the corner does
not open the overview). Elapsed
times are lower bounds from just before the last motion: the compositor's
timer cannot fire sooner, and the state file is polled, so nothing tighter
is claimed. The nested session opens its corner by hover (a native seat by
barrier pressure), so G-DND-HOT-CORNER guards the end-to-end path and the
hover-under-pressure rule is tested by `cargo test -p tuna-compositor --test
data_device` (`a_client_drag_opens_the_hot_corner_even_where_only_pressure_does`,
driving real `wl_data_device` drags between two clients, as the other rules
are: the Activities and window-preview timers, the thumbnail switch, the
return on cancel and on drop, and the supervised shell's own drags
being left alone).

`scripts/tuna-gtk-shell-proof --grid-hover-only --artifacts DIR` runs the same
held-button hover and persisted reorder assertions as the full GTK proof,
without the unrelated earlier gates. It adds no target motion or timing
relaxation. CI runs this slice with its freshly built compositor and shell;
the no-post-start-motion wire tests establish the precise protocol ordering.

`scripts/tuna-gtk-shell-proof --x11-frames-only --artifacts DIR` runs the X11
frame gates of the full GTK proof alone (`G-X11-FRAME`,
`G-X11-FRAME-ACTIONS`, `G-X11-FRAME-CSD`, `G-X11-FRAME-RECOVERY`; P-WM-10)
and `G-SCROLL-X11` (P-WM-07: the framed window as a scroll-mode column,
every edge free so its frame keeps its rounded corners and shadow, with
PaperWM's selection around it):
real X11 clients on the session's own Xwayland, the frames client
`tuna-x11-frames` beside the compositor, and the real pointer on the title
bar. After them it runs `G-X11-MENU` and `G-X11-TOOLTIP` (P-SY-04: a GTK3
program's menus and tooltip, override-redirect windows, drawn and driven
with the real pointer) and `G-RESIZE-BORDER` (P-WM-04: a GTK4 window resized
from the invisible border outside its edge). It needs `xclock`, `xeyes`,
`xev` (x11-apps), `xprop` and `xwininfo` (x11-utils), GTK 3 for Python
(gir1.2-gtk-3.0) and the distribution `gsd-xsettings`
(gnome-settings-daemon), which publishes `button-layout` and the title-bar
click actions to the header bars: the window manager never owns
XSETTINGS, as Mutter does not. CI runs this slice too, with its freshly
built binaries.

`scripts/tuna-gtk-shell-proof --datemenu-only --artifacts DIR` runs the date
menu's gates alone, the same functions the full GTK proof calls
(`scripts/lib/tuna-datemenu-proof.sh`): `G-CAL-OPEN`, `G-CAL-EVENTS`,
`G-CAL-PREFS`, `G-CAL-LAUNCH`, `G-DATEMENU-WORLD-CLOCKS` and
`G-DATEMENU-WEATHER`, then the calendar tree's accessibility golden and
`G-SHELL-STABLE`. It takes about two minutes, one of them waiting for the
wall clock's next minute to see the world clocks tick. The Weather card is
fed from `TUNA_WEATHER_FIXTURE`, so the slice needs no network.

`scripts/tuna-gtk-shell-proof --blur-apps-only --artifacts DIR` maps a
window of one-pixel stripes and over it a 15%-white translucent window
under Blueshell's app id that asks for no blur region, then measures the
mean step between neighbouring pixels inside and beside it
(`scripts/lib/tuna-blur-apps-proof.sh`): G-BLUR-APPS-OFF (sharp with the
shell blur off), G-BLUR-APPS (blurred, under 16, once
`org.tuna.shell.blur enabled` is set, and sharp beside it),
G-BLUR-APPS-LIST (sharp off the whitelist, blurred with `enable-all`,
sharp again when blacklisted), G-BLUR-APPS-OVERVIEW (over a striped
wallpaper, the window's overview preview keeps a contrast over 150 by
default, under 60 with `blur-on-overview` set live, and over 150 again off
the whitelist) and G-BLUR-STYLE (Blur my Shell's
`brightness` 0.5 darkens the blurred backdrop by more than 30 grey levels;
`sigma` 30 blurs with radius 60). G-BLUR-APPS-PIPELINE gives the
applications part a half-red pipeline of its own, live: red leads green by
more than 60 behind the window, and by under 10 before it and with a
pipeline that does not exist. G-BLUR-APPS-REFRACTION gives it a pipeline of
refraction alone and raises its strength from 0 to 1, live: the 12 pixels
inside the window's left edge at mid-height change by more than 40 grey
levels on average, its centre (60 px or more from every edge) by under 4,
and the stripes stay sharp. Then `backdrop_zoom` 2, set live, changes the
centre by more than 40. Last `fresnel_angle` -90 with `fresnel_width` 6, set
live, changes the left edge by more than 3 and the centre by under 4. Then
`reach` 200, set live, changes the left edge by more than 10.

`scripts/tuna-gtk-shell-proof --color-filter-only --artifacts DIR` maps a
window of three bands (red, green, blue) and reads them back from the
nested framebuffer (`scripts/lib/tuna-color-filter-proof.sh`) against the
independent reference in `scripts/lib/tuna-color-filter-check.py`, which
also checks the matrix the compositor publishes in its state:
G-COLOR-FILTER-OFF (no filter by default), G-COLOR-FILTER-MENU (the
Accessibility menu's Color Filter turns on deuteranopia correction),
G-COLOR-FILTER-PIXELS (every other filter, within three levels),
G-COLOR-FILTER-CAPTURE (a screenshot carries the filter) and
G-COLOR-FILTER-RESET (off restores the bands).
`scripts/tuna-gtk-shell-proof --shake-only --artifacts DIR` shakes the
pointer over the bare desktop with the proof cursor theme on a frozen
animation clock (`scripts/lib/tuna-shake-proof.sh`) and reads the drawn
cursor's actual pixels with `scripts/lib/cursor-pixels.py`: G-SHAKE-OFF
(nothing by default), G-SHAKE-GROW (`org.tuna.shell.pointer
shake-to-find` on: 24 px, 48 px halfway through 200 ms, 72 px, held 2 s,
back to 24 px), G-SHAKE-DRAG (no shake with a button held) and
G-SHAKE-REDUCED (animations off: 72 px at once).
`scripts/tuna-gtk-shell-proof --extension-broker-only --artifacts DIR`
runs a session with `TUNA_EXTENSION_BROKER=1`
(`scripts/lib/tuna-extension-broker-proof.sh`) and kills its shell:
G-EXTENSION-BROKER-SHELL (the broker and the sample extension keep their
PIDs, the restarted shell shows and drives the extension again and, like
the first one, lists its sandbox status, Restart and then a replaced
executable each restart only the extension, and the Search sample is sent nothing without its prefix, lists
its row in the overview with it and hears the row chosen; last,
`tuna-extensions dev` runs its extension under the shell, not the broker,
through a rebuild and until the command ends).
`scripts/tuna-gtk-shell-proof --airplane-kbd-only --artifacts DIR` proves
GNOME 51's Airplane Mode and Keyboard tiles (P-PN-05) against emulated
daemons: `scripts/lib/tuna-gsd-rfkill-kbd-stub.py` stands in for gsd-rfkill
and for gsd-power's keyboard interface, which fronts the UPower
`KbdBacklight` (three levels) that `tuna-service-stubs.py` serves, as
gsd-power does. Every press is a real pointer click at the control's
on-screen centre (`scripts/lib/tuna-airplane-kbd-proof.sh` pins the
popover's accessible bounds to the screen by its card), and every write is
read back from the stand-in's log with `tuna-shell-gtk` as its writer:
G-QS-AIRPLANE (AirplaneMode true and false, the tile and the panel icon
follow, `ShouldShowAirplaneMode` false hides the tile), G-QS-KBD-BACKLIGHT
(Brightness 100 and 0 from the tile, UPower levels 2 and 0; the level
buttons draw the checked level in the accent colour and Low writes 50;
off and on again restores 50, GNOME's saved brightness) and
G-QS-AIRPLANE-KBD-ABSENT (both tiles hide when the daemons leave). No
radio or keyboard backlight is touched; hardware qualification is #1049.
`scripts/tuna-gtk-shell-proof --cloud-drives-only --artifacts DIR` proves
Tuna's Cloud Drives tile and notifications (P-EX-CLOUDDRIVE) with real clicks
(`scripts/lib/tuna-cloud-drives-proof.sh`) against an emulated service,
`scripts/lib/tuna-clouddrive-stub.py`: G-QS-CLOUD-DRIVES (the tile tells the
service's state, two clicks send SetPaused true and false, and the menu
opens the folder in a recording handler), G-QS-CLOUD-DRIVES-REASON (the tile
names a metered connection or power saver as the reason for a pause, and a click
overrides it with one SetPaused false), G-QS-CLOUD-DRIVES-ABSENT (no
tile without the service, without a folder, or after the service leaves) and
G-CLOUD-DRIVES-NOTIFY (a conflict's banner, whose Show Conflict calls the
stand-in file manager with both escaped URIs; none for a conflict outside the
drive's folder; two conflicts in one notification; error, syncing, error told
once and taken back at up to date).

`scripts/tuna-dock-monitors-proof --out DIR` (hotplug lane; Linux 6.19+
vkms configfs, sudo) runs the dock on real DRM outputs with the hotplug
lane's hardware: D-DOCK-PRIMARY, D-DOCK-PREFERRED, D-DOCK-MULTI and
D-DOCK-PRESSURE (a uinput relative mouse pushes 16 px, which leaves the
dock hidden, then past the 100 px threshold, which reveals it through the
compositor's barrier). Then, with the dock off, D-TOPLEVEL-DRAG-MONITOR:
`protocol-probe toplevel-drag --maximized` (build it with `cargo build -p
tuna-compositor --example protocol-probe`) attaches its maximized window to a
drag by the uinput mouse. Moved to the other output near the top, the window is
maximized there; 100 px further down it floats at 480x320, and it stays there
when dropped.

`scripts/tuna-gtk-shell-proof --dock-only --artifacts DIR` runs Tuna's
built-in Dash to Dock gates (`scripts/lib/tuna-dock-proof.sh`,
[dock-and-blur.md](../dock-and-blur.md)), each step a live `gsettings` change
with a frame saved as `dock-<step>.png`: G-DOCK-OFF (no dash outside the
overview by default, and none once disabled again), G-DOCK-VISIBLE (the
dock flush with the bottom edge and centred, naming the running app and
Show Apps to screen readers), G-DOCK-INTELLIHIDE (the focused app's
maximized window hides it, the bottom edge reveals it, leaving hides it,
restoring the window shows it), G-DOCK-STRUT (with `dock-fixed` the
maximized window ends at the dock's top), G-DOCK-POSITION (left, right and
panel mode), G-DOCK-ICON-SIZE (32 and 64 px icons differ by 32 px of
thickness), G-DOCK-CLICK (with two windows of one app, `cycle-windows`
moves the focus between them and `minimize` minimizes both, the next click
raising one), G-DOCK-PREVIEWS (`previews` opens a menu of live window
images above the dock, or right of a left one, that activates and closes
windows and dismisses on Escape, an outside click or a second click),
G-DOCK-SCROLL (`switch-workspace` over the dock),
G-DOCK-INDICATOR (`DOTS` marks two windows), G-DOCK-BADGE (an app's Unity
LauncherEntry count and progress on its icon, named to screen readers, and
gone once the app leaves the bus) and G-DOCK-PLACES (Trash, and
Show Apps first) and G-DOCK-ANIMATION (with animations on, a dodging
window fades the dock out over `animation-time` 0.4 s with intermediate
frames and back in; off, it hides at once).

`scripts/tuna-gtk-shell-proof --panel-dash-only --artifacts DIR` runs
GNOME 51's top bar and dash checks (`scripts/lib/tuna-panel-dash-proof.sh`,
measured by `scripts/lib/tuna-panel-dash-check.py`). G-PANEL-LAYOUT (#1199)
reads Activities, Date and Time and System from the bar's accessible tree,
in the reading direction, with the clock's centre within one physical pixel
of the output's; then it hovers each control and measures its drawn pill:
Activities starts and the system menu ends within GNOME's 3px panel-button
border of the output's edges, and the clock's pill is centred to a physical
pixel. GTK reports a padded button's accessible origin at its content box, so
the edges come from pixels. G-DASH-FAVORITES-RUNNING (#1198) sets
`org.gnome.shell favorite-apps` (two apps and a missing one between them)
before the shell starts, with no Tuna pins, runs one favourite and one other
app, and opens the overview: the dash's accessible tree must list the
favourites in schema order, then the running app after a separator, then
Show Apps, along the reading direction, with the running dot (in the tree
and as near-white pixels under the tile) under exactly the two running apps.
The slice runs at `TUNA_SCALE` in the proof's locale: a scale other than 1
adds `-FRACTIONAL` and a right-to-left locale `-RTL` to both gate names. CI
runs it at 100%, at 125% and under `he_IL.UTF-8`, mirrored as GNOME mirrors
it; the locale must be generated, or the slice fails.

`scripts/tuna-gtk-shell-proof --search-leak-only --artifacts DIR` runs
G-SEARCH-LEAK (#1084): after five warm-up searches, 50 overview searches
with results (`TUNA_SEARCH_LEAK_SEARCHES` sets the count), each typed with
real keys, cleared with Escape and closed with a second Escape, must leave the shell's
`memfd:gdk-wayland` mappings and the shell's and compositor's open
descriptors exactly where they were. `scripts/lib/tuna-resource-sample.py`
reads them from `/proc` and leaves `search-leak-{before,after}.json` in the
artifacts. The compositor side is `cargo test -p tuna-compositor --test
buffer_release`: an uploaded `wl_shm` buffer comes back with
`wl_buffer.release` at once, as Mutter's do, and its pool closes once the
client destroys it and the surface moves on to another buffer.

`scripts/tuna-gtk-shell-proof --search-keynav-only --artifacts DIR` runs
G-SEARCH-KEYNAV (#1516), GNOME 51's search keyboard navigation with real
keys: "report" lists three apps and the stub provider's document. While
typing, the entry keeps the keys and the first result alone has the
accessible SELECTED state and a highlight in the screenshot. Right moves
the focus, and the one highlight, to the next tile, and Right again to the
third; past the row's end the focus stays. Left goes back, Down reaches
the provider's section and Up returns to the row. Typing returns to the
entry with the first result selected again. A hovered tile leaves no
highlight once the pointer goes. Enter on the focused third tile launches
it and closes the overview. Escape clears the search with the overview
still open, and a second Escape closes it. The steps and pixel samples are
in `search-keynav-{steps,pixels}.txt`. The navigation itself is St's
`navigate_focus`, unit-tested in `crates/shell-gtk/src/search_nav.rs`.

`scripts/tuna-gtk-shell-proof --close-dialog-only --artifacts DIR` runs
G-CLOSE-DIALOG (#1035, P-WM-11), GNOME 51's "not responding" dialog for a
Wayland app. A libadwaita window must answer its pings for 8 s of pointer
motion with no dialog. Held with SIGSTOP, it must get the dialog with Force
Quit and Wait, its card and buttons the sizes measured on GNOME 51
(`tests/gnome-reference/close-dialog-reference.json`). Escape with no click
first, then a pointer click on Wait, must fade the dialog out over 150 ms and
leave the app running, and the dialog must come back while the app is still
hung. A window maximized over the hung one must cover the dialog and get the
click on its Wait button. A click on Force Quit must end the app with SIGKILL
and close its window, and so must Enter, with no click, for a second hung app.
`close-dialog-{wait,covered,force-quit}.png` in DIR show the dialog each time.
The slice takes about a minute; CI runs the gate in the full proof (part 1),
from the source build and from the installed `.deb`. G-X11-PING, also in
part 1, covers an X11 app's `_NET_WM_PING`.

`scripts/tuna-gtk-shell-proof --subsurface-only --artifacts DIR` runs
G-SUBSURFACE-STACKING: `tuna-subsurface-client` (a compositor example)
maps an opaque red 400x300 window with an opaque green subsurface placed
above it and an opaque blue one placed below it, half past its right
edge. On the desktop, in the overview's preview and in its Alt+Print
window screenshot the green one must show over the parent and the parent
over the blue one, which shows past the parent's edge only; every sampled
pixel is kept in `subsurface-pixels.txt` with `subsurface-desktop.png`,
`subsurface-overview.png` and `subsurface-window-capture.png`. It takes
under a minute. The compositor side is `cargo test -p tuna-compositor --lib
surface_order_tests`: windows, popups and layer surfaces append their
trees bottom to top, a drag icon keeps Smithay's front-to-back order.

Every build uses its own checkout's `target/` (an inherited
`CARGO_TARGET_DIR` is ignored; set `TUNA_TARGET_DIR` to choose one) and no
incremental state, with half the host's CPUs as jobs. Builds from every
worktree share two machine-wide build slots (one per 8 GiB of RAM, at most
two: `/tmp/tuna-local-build.slot.N`, `TUNA_BUILD_SLOTS`), so two run at
once and the rest queue instead of exhausting memory; a cold
`cargo test --workspace` build at six jobs peaks at 6.4 GiB.

Nothing waits forever. These defaults bound every recipe:

| What | Default | Knob |
|---|---|---|
| `just build`, `test`, `clippy` | stopped after 60 min: TERM to cargo's process group (every `rustc` and test binary), KILL 30 s later, slot freed, exit 124 with `TIMED OUT` | `TUNA_BUILD_TIMEOUT` (minutes) |
| `just proof <name>` | stopped the same way after the largest `timeout-minutes` of the CI jobs that run `scripts/tuna-<name>`, at least 45 min; leftovers it started are reaped | `TUNA_PROOF_TIMEOUT` (minutes) |
| waiting for a build or proof slot | gives up after 120 min with exit 75 | `TUNA_SLOT_WAIT` (minutes) |
| a slot held past its timeout + 15 min | `scripts/tuna-reaper` reports it and kills the holder, the processes below it with the process groups they lead, and everything carrying its `TUNA_PROOF_RUN` marker | run by `scripts/tuna-disk-guard` on every pass |

Each slot file's mtime records when it was taken, and its contents the
command's timeout in minutes (`scripts/lib/tuna-semaphore`),
which is what the reaper measures. `scripts/lib/tuna-timeout MINUTES LABEL
COMMAND...` is the wrapper the recipes use; Ctrl-C still reaches the
command's group.

The reaper checks each holder's `/proc/PID/fdinfo` for the actual flock.
It does not require a `/proc/locks` entry: PID namespaces can hide a live
inherited lock after the short-lived `flock` utility exits. Merely opening an
old slot file does not make a process eligible for retirement.

When `sccache` is installed (`cargo install --locked sccache`, or a
release binary on `PATH`) every recipe compiles through it, so a fresh
worktree reuses the dependencies any other worktree already compiled from
`~/.cache/sccache` (40 GiB cap): a cold `just build` in a fresh worktree
takes about 39 s instead of 65 s once another worktree has filled the
cache. The recipes start its server with no idle timeout;
`sccache --show-stats` shows the hit rate. The workspace's own crates
miss, since their paths differ per worktree, and the justfile exports no
per-worktree `CARGO_*` variable, which would make every crate miss. A bare
`cargo` in the same worktree reuses the recipes' build without the cache.
See [environment](../environment.md#justfile) for every knob.

The polkit unit tests can be run with
`timeout 15m just test -p tuna-shell-gtk polkit`. Their fake executable
helpers are written and made executable by a dedicated child process,
which exits before the helper is launched. Do not write those executables
in the multithreaded test process: a concurrent fork can inherit the
writable file descriptor and make execution fail with `ETXTBSY`, even
after the parent closes it or renames the file. A parallel fixture test
also checks immediate execution, literal script bytes and exit status;
the existing session tests still assert socket fallback and password
handling.

The compositor's `control_readiness::tests::` cases run their socket fixtures
in exact-test child processes. Concurrent tests can fork between socket
creation and close, temporarily retaining the socket and its epoll interest
until exec. Isolation preserves the strict wake/drain/no-wake-after-close
contract without serializing the suite or allowing extra callbacks. The
tests inspect only the owned epoll instance's `/proc/self/fdinfo` registrations
and observe peer closure, not process-wide descriptor counts. A retained
socket-duplicate negative control must keep both the registration and peer
alive until the last reference closes.

Cleanup is automatic where it is safe:

- `just proof` runs each proof with a fresh `HOME`, XDG directories and
  `XDG_RUNTIME_DIR`, and without your `DISPLAY`, `WAYLAND_DISPLAY` or
  session bus, as on a CI runner, so desktop state in your own session
  can't leak in. Nested proofs start their own Xvfb through
  `scripts/lib/tuna-xvfb`, which locks the first free display from `:120`
  up (plain `Xvfb -displayfd` takes no lock and lands on the low numbers
  every nested compositor's XWayland claims by lock file, which breaks
  it), with per-run Wayland sockets, buses and runtime directories. One
  runs at a time by default; `TUNA_PROOF_SLOTS=N` lets N run at once
  (`/tmp/tuna-local-proof.slot.N`), but under that load the gtk-shell
  proof's timing-sensitive stages fail intermittently. Proofs that touch
  machine-wide state (vkms, seatd, uinput, `sudo` or apt, like
  `drm-smoke`), and scripts that don't start an Xvfb, run one at a time
  (`/tmp/tuna-local-proof.lock.0`). A proof's own `cargo build` waits for a
  build slot. A proof still running past its timeout (above) is stopped
  and its slot freed. Proofs that need
  another proof's prebuilt binaries (`--bin-dir`) are refused with the
  name of their caller. When the proof ends, pass or fail, any process it
  started is stopped, including daemons that detached from it
  (`ibus-daemon --daemonize`, `dbus-daemon --fork`): each carries a
  `TUNA_PROOF_RUN` marker in its environment. A passing proof deletes its
  artifacts; a failing one keeps them and prints the path;
- `just gc` deletes the targets of worktrees whose pull request is merged
  or closed, removes those worktrees when they have no uncommitted
  changes, and expires `just ci-artifacts` downloads after six hours. It
  never touches the main checkout or the worktree it runs from;
- `just disk-guard` (`scripts/tuna-disk-guard`), when less than 40 GiB
  is free on the repository's filesystem (`TUNA_MIN_FREE_GB`), deletes
  the `target/` of each of this repository's worktrees that no running
  process references (by working directory, executable, arguments or
  environment) and that nothing touched for 45 minutes
  (`TUNA_IDLE_MINUTES`), plus `/tmp/tuna-proof-*` and `just ci-artifacts`
  entries older than 90 minutes. It logs each removal and leaves the main
  checkout's target alone unless given `--include-main`. `--watch
  [seconds]` repeats it (default every 600 s); on a shared host run it
  that way from a clean checkout of `main`;
- any build recipe runs `just disk-guard` first (it only removes anything
  below `TUNA_MIN_FREE_GB`, 40 GiB); automatic cleanup never calls `gc`,
  whose merged-PR cleanup is not process-aware.

VM lanes need KVM, so they run in CI's `marlin-vm` jobs or on a Corral
VM, not through these recipes.

The portal file-picker's blocked-parent probe retains a `*.parent-probe.json`
receipt on success **and failure**. Its baseline is read after the sole real
click; ten further caller GLib heartbeat callbacks must arrive within the
unchanged two-second bound, without parent click/key delivery or loss of dialog
focus. Each caller receipt includes monotonic and process-CPU timestamps.
Progress before injection cannot satisfy this boundary. A missed heartbeat
deadline remains a proof failure, not evidence by itself of a compositor focus
bug or permission to increase the deadline; inspect the retained baseline and
observations before attributing it to scheduling or blocked client work.

## Dependency caches

Rust caches remain job-specific; no cache hit skips Cargo, executable
admission or a proof. Only non-PR runs on `refs/heads/main` may save them.
PRs and branch dispatches restore main's compatible caches without
creating competing branch copies. New keys need a successful main job
to seed them; the first run after a key change can be cold.

The `ci` and measured-coverage workflows also cache isolated installations
of cargo-audit 0.22.2, cargo-llvm-cov 0.9.1 and the pinned gtk4-layer-shell
source revision through `.github/actions/ci-tool`. Exact-key restores have
no fallback: tool version, installer/action content, Rust compiler and host,
native distro/architecture and the installed package inventory must match.
Cold paths build the exact locked Cargo tools or revision-checked GTK source;
warm paths activate those installations without recompiling. Only non-PR
main runs publish tool caches, using the same trust boundary as Rust targets.
The audit and instrumented tests still execute and all coverage reports keep
their existing paths. GTK caches contain only its staged `/usr/local` install,
not system packages, Rust targets or proof artifacts.
The staged files stay runner-owned so the cache action can archive and restore
them without sudo. Activation copies GTK into `/usr/local` as root without
preserving the staged ownership; it never changes ownership inside the cache.

Tool consumers sparsely check out `.ci-workflow-tools` at the immutable
`github.workflow_sha`, separate from the candidate source checkout. The
action invokes its paired installer through `GITHUB_ACTION_PATH` and hashes
those actual workflow-owned files, not similarly named candidate files.
Older PR heads need not contain the cache action or staged installer.
The required `check` job tests the PR merge ref and exports its actual
`tested_sha`, which is the workflow event commit; GTK authentication and
grid comparison proofs check out that same revision without waiting on
`check`, and wait for its success only at admission. Admission separately validates the workflow
event commit, checked output, clean checkout/tree and API triggering head,
so a green job's `head_sha` is never mistaken for its tested merge tree.
The tooling checkout remains separate and is never presented as tested source.
Before source scans, the action appends only `/.ci-workflow-tools/` to the
candidate repository's local Git excludes, preserving existing rules. This
also works on older heads with no matching `.gitignore` entry; genuinely
untracked candidate source remains visible to Git-based source checks.

The same writer policy and native-platform separation apply to measured
coverage, fuzzing, nested stress and visual capture. Workflows without a
main-push trigger seed on their existing scheduled or manual main runs;
their branch runs remain restore-only. The fuzz targets retain their shared
nightly dependency cache, separate from other jobs and profiles.

Ubuntu keys include the native distro ID/version in addition to the
pinned cache action's compiler, architecture, environment and dependency
identity. `check` includes the standalone `third-party/reis` and
`third-party/smithay` targets. Grid comparison has separate cached
old/fixed targets under `target/ci-grid`, keyed to its reviewed old source.
Setting `CARGO_TARGET_DIR` opts its proof script into persistent build
targets; without it, local runs keep isolated targets inside their fresh
artifact directory. Receipts,
admissions and verdicts are always freshly produced outside the cache.

The Arch job shares an explicit Cargo home between cache restoration and
the unprivileged package builder. Its key includes the installed native
package inventory, and its target is never shared with Ubuntu. Restoration
precedes the existing builder ownership change; package build, installation
and version checks still run.
Both paths are derived inside the container and published through
`GITHUB_ENV`, rather than using the host-side `github.workspace` expression.
The target stays under `GITHUB_WORKSPACE`; Cargo home lives under
`RUNNER_TEMP`, outside the workspace. The pinned cache action excludes
dependency manifests inside the workspace by default, so putting Cargo
home there would prune registry crates and their compiled dependencies.
After restoration, both the workspace and Cargo home become builder-owned.

When diagnosing misses, inspect the cache action's primary/restore keys,
hit status, archive size and transfer times before increasing storage.
Job/profile/native-environment caches are deliberately separate; a single
shared key can retain an incomplete first-writer snapshot. OCI/ORAS or
resumed VM sessions do not replace fresh source/package/runtime proofs.

## Proof shards

The two longest lanes run as matrices of five jobs each, and a job named
after the lane merges what they wrote:

- `gtk-shell-shard` 1 to 4 each start their own nested session and run one
  part of `scripts/tuna-gtk-shell-proof` (`--shard N` sources
  `scripts/lib/tuna-gtk-shell-proof-part-1.sh` to `-part-4.sh` alone);
  shard 5 runs no part. A failed gate is also reported as a GitHub error
  annotation titled with the gate id. The job's other steps (the slices, the
  native and standalone proofs, the Python suites) are spread over the five
  so each takes about the same time. The `gtk-shell` job downloads the five
  `gtk-shell-shard-N` artifacts, merges them into one `gtk-shell` artifact laid out as the
  single job's was, seals the walkthrough and exposes the same
  `proof_artifact_id`, so `parity-ledger` and `docs-shots` read it
  unchanged. It also builds the admitted GTK test executable
  (`a11y/bin/gtk-tests`) and runs the proofs that read its admission:
  the authentication transport proof admits only a job named `gtk-shell`
  in this run (`scripts/lib/auth_proof_identity.py`), after waiting for
  this run's `check`. The shards, like every proof lane, start beside
  `check`.
- `journey-package` builds and checks the `.deb` once (with the companion
  fixtures and `tuna-journey`); `journey-shard` 1 to 4 install it and run
  one part of `--installed-package --shard N` each, and shard 5 the
  installed greeter. The `journey` job merges their `journey-artifacts` and
  `package-artifacts/installed` into `journey-shots` and
  `tuna-deb-installed-proof`.

A part run alone first recreates the state the earlier parts leave behind
that its gates rely on (`shard_enter_N` in the proof: the app windows with
Beta focused, XWayland's XEyes and the GL window placed and stacked as
the full run leaves them, the column order scroll mode saved when part 1
last left it, the cursor client, the settings and audio fixture values
part 1 ends on, the stubs part 3 restarts), then ends with the checks the full run makes at its end over
its own session: `G-SHELL-STABLE`, the panic check and the session log's
`G-IME-VARIANT-TYPES` and `G-IME-TRACE-PRIVATE` (shard 1 also checks the
accessible trees `A11Y-GOLDEN` compares, which part 1 dumps). Without `--shard` the proof
runs every part in sequence, as before; `--shard` combines with
`--installed-package` but not with the `--*-only` slices.

A gate whose outcome depends on the session's history stays in the part
that history is in: `G-TRANSIENT-CLOSE-CLOCK` reopens a menu on the frozen
animation clock, which in a fresh session never stepped past its first
frame in CI (two runs of 2026-12-17), while the full run passes, so part 1
runs through it. Run one part locally with

    just proof gtk-shell-proof --shard 2

When a gate starts relying on something an earlier part leaves behind (a
window, a setting, a stub, a variable), the shard that runs it fails while
the full run passes. To see what differs, compare the session at the
part's start in a full run and in the shard run: the processes of the
session, `gsettings list-recursively`, the compositor state
(`$CSTATE`) and the shell variables (`set`). Then extend that part's
`shard_enter_N`; never weaken the gate.

The merge (`scripts/lib/tuna-proof-shards.py merge`) copies every shard's
files into one tree. `assertions.txt` files at the same path are
concatenated in shard order; files several shards wrote with different
contents (each session's `nested.log`, for instance) are kept once per
shard under `shards/<shard>/`. The aggregator then requires that together
the shards passed exactly the gates of a full unsharded run:

    python3 scripts/lib/tuna-proof-shards.py check \
      --manifest scripts/lib/tuna-proof-shards.manifest gtk-shell=gtk-shell-artifacts

fails, listing every `MISSING`, `UNEXPECTED` or `FAILED` gate, unless the
(assertions file, gate) pairs passed match the manifest's lines for that
artifact. The manifest is checked in: one `ARTIFACT<TAB>FILE<TAB>GATE` line
per gate a full run passes, for the `gtk-shell` artifact (the main proof
and every slice and standalone proof writing an `assertions.txt` under
it), `journey-shots` and `tuna-deb-installed-proof`. A pull request that
adds, renames or moves a gate regenerates it from a green full run, which
a `workflow_dispatch` of `ci` produces:

    gh run download RUN -n gtk-shell -D full/gtk-shell
    gh run download RUN -n journey-shots -D full/journey-shots
    gh run download RUN -n tuna-deb-installed-proof -D full/installed
    python3 scripts/lib/tuna-proof-shards.py manifest gtk-shell=full/gtk-shell \
      journey-shots=full/journey-shots tuna-deb-installed-proof=full/installed \
      > scripts/lib/tuna-proof-shards.manifest

A sharded run is as good as a full one for this: the aggregators upload
the merged artifacts under the same names. Review the diff: every removed
line is a gate CI no longer passes.

Pull requests do not run the full proofs, so the `check-scripts` job reads the
gate names instead, from the scripts and from the `gtk-shell` and journey jobs
of `ci.yml`. It sees a literal name that is passed, failed or asserted
(`pass G`, `fail G`, `assert_state G`), assigned or passed as a gate
(`gate = "G"`, `x_gate=G`, `gate("G", …)`), written as an assertions line or
marker (`G pass …`), or mentioned anywhere outside a comment line with a `G-`,
`WL-`, `MD-` or `MP-` prefix. Each needs a manifest line, or an entry in
`scripts/lib/tuna-proof-gates-elsewhere.txt` if no `gtk-shell` or `journey`
artifact holds it. The failure prints the lines to add; add them by hand, in
the same pull request. Run it locally with

    python3 scripts/lib/tuna-proof-shards.py names \
      --manifest scripts/lib/tuna-proof-shards.manifest \
      --elsewhere scripts/lib/tuna-proof-gates-elsewhere.txt

It does not see a name built from a variable, or a listed gate that a second
run (the installed package) or a second assertions file also passes: the full
run still checks those. `scripts/lib/tuna-proof-shards-tests.py` covers the
merge and the check, `scripts/lib/tuna-proof-gate-names-tests.py` the names.

## Parity ledger check

The `parity-ledger` job runs `scripts/tuna-ledger` against the test list
from `check` and the `assertions.txt` files from the proofs. Those include
the installed-package journey's (`tuna-deb-installed-proof`,
`controls/assertions.txt`). Both it and `gtk-shell` run `G-LOCK-POWER-MENU`: a
schema overlay supplies `restart-enabled` on older hosts. They also include
the marlin-vm legs it cites: `marlin-vm` (its lifecycle carries the
V-ORCA-* gates on the image's own Arch Orca 51), `marlin-vm-integration`
(`app-integration/assertions.txt`, the app-integration gates),
`marlin-vm-autotz` (V-AUTOTZ, and V-NIGHT-LIGHT-GEOCLUE: the packaged GeoClue
daemon's fix reaching Night Light's coordinates), `marlin-vm-smartcard`
(V-LOCK-SMARTCARD-UNLOCK), `native-colour` (the P-DS-03 native colour
capture gates), `native-explicit-sync` (V-SYNCOBJ on the second
virtio-bound compositor), `marlin-vm-runa` (`runa/vm/drive`, the V-RUNA-*
gates) and `marlin-vm-smartcard-runa` (`runa/vm/drive --smartcard`,
V-RUNA-LOCK-SMARTCARD-UNLOCK). The two Runa legs drive the package's default
shell, the other marlin-vm legs the deprecated GTK shell. A pull request that runs `parity-ledger` adds no VM leg
(`vm_matrix` in `scripts/ci-select-lanes`). The `nested stress`
workflow's `hotplug` H-* results are a separate workflow and not a ledger
input. Reproduce it after running the [nested proofs](nested-proofs.md#nested-proofs):

```sh
cargo test --workspace -q -- --list --format terse > test-list.txt
scripts/tuna-ledger check --tests test-list.txt \
  --assertions journey-artifacts/assertions.txt \
  --assertions package-artifacts/installed/controls/assertions.txt \
  --assertions gtk-shell-artifacts/assertions.txt \
  --assertions gtk-shell-artifacts/scale/assertions.txt \
  --assertions drm-smoke-artifacts/assertions.txt \
  --assertions hotplug-artifacts/assertions.txt \
  --assertions vm-lane-artifacts/assertions.txt
```

`scripts/tuna-ledger summary` prints status counts only, and
`scripts/tuna-ledger table` prints every row as one table.

The rule, from [the parity ledger](../parity-ledger.md): a row is `pass` only
when a test or recorded review compares Tuna Desktop against GNOME 51 baseline
evidence, and `untested` is not a pass. The check fails when a row whose
status starts with `pass` cites no test, when a cited `cargo:` test does
not exist in the test list, when a cited `journey:` or `proof:` assertion
is not recorded as passing, or when a row file is malformed. If your change
renames or removes a test, update every ledger row that cites it in the same PR.

## When a run fails

Read `nested.log` in the artifacts directory first (`compositor.log` for
`tuna-drm-smoke`); see
[nested session troubleshooting](../nested-session.md#troubleshooting). Do not
retry a deterministic test until it passes: the timing rule in the
[development guide](../development.md#writing-a-test) applies. CI itself
reruns a failed run at most once, and only for an infrastructure failure or a
job listed in [`.github/flaky-jobs.yml`](../../.github/flaky-jobs.yml); see
[Reruns](../ci-runners.md#reruns-classify-first-then-once).

### Why ci-gate looked flaky

The rerun audit of the 7 days to 2026-12-20 (#2112) counted `ci-gate`
recovering by rerun 10 times, more than any other job. The gate has no flake
of its own to fix: its one step runs `jq` over the results of the jobs it
needs, with no checkout, network or timing. The same results always give the
same verdict, so it can recover only when a job it needs recovers, or when
its runner is lost. For nearly all of that week (until #2110 on 2026-12-19)
the check named `ci-gate` on a pull request needed every proof lane, so each
lane's flake was also counted against it.

The [report of 2026-12-22](https://github.com/tuna-os/tuna-desktop/actions/runs/51197235103)
agrees. It found 11 recovered `ci-gate` attempts (the audit counted 10), and
each had another red or cancelled job in the same attempt:

| Run | Attempt | Other jobs in the attempt |
| --- | --- | --- |
| 49053672419 | 1 | `coverage / coverage` failed |
| 49835691196 | 1 | `check` failed |
| 50168988702 | 1 | `marlin-vm` failed |
| 50179591369 | 1 | `journey` and `gtk-shell` failed |
| 50211527310 | 1 | `colour-native` failed |
| 50295284234 | 1 | `colour-native` failed |
| 50310821490 | 1 | `gtk-shell-shard (3)` failed |
| 50345069301 | 2 | `journey-shard (3)` failed |
| 50413931112 | 1 | `journey-package` failed |
| 50423486775 | 1 | `ratchet / Ratchet` failed |
| 50430590448 | 1 | none failed; `marlin-vm` was cancelled |

So no recovery shows a flake of `ci-gate` itself. Being red in the same
attempt does not by itself prove that a job caused the gate's failure: which
jobs the gate needs changed in #2110.

The report mode of
[`scripts/tuna-ci-rerun`](../../scripts/tuna-ci-rerun) lists, for every rerun of
the `ci` runs created on the given UTC dates (both included, at most 14 days),
each job that failed or was cancelled, the first step that did, and its
outcome in the next attempt. It marks as consequences the same jobs the sweep
does ([Reruns](../ci-runners.md#reruns-classify-first-then-once)): gates, joins red
because of a shard, and matrix legs stopped by fail-fast.

Its totals come last. Per job, they count the failures that recovered or
failed again, and how many of those were consequences. Cancelled jobs are
listed apart, since a cancelled job did not fail and so cannot recover. For
every recovered `ci-gate`, the totals name the jobs that failed in the same
attempt, with their conclusions and without the consequences. A cancelled job
that no failed job explains follows as `cancelled:`, and `none red` means no
other job was red. The `native-core-apps` join and legs are not recognised as
consequences, so they can appear beside the leg that failed.

The report only reads. To compare two periods, use ranges of equal length:
`2026-12-13..2026-12-20` is 8 days. Run it from the workflow, whose run
summary holds the totals, or locally:

```sh
gh workflow run rerun-failed-ci.yml --ref main -f report=2026-12-13..2026-12-20
# Or locally:
GH_TOKEN=$(gh auth token) GITHUB_REPOSITORY=tuna-os/tuna-desktop \
  python3 scripts/tuna-ci-rerun --report 2026-12-13..2026-12-20
```

Since then a pull request's `ci-gate` needs only `select-lanes` and the three
`check` jobs, and the lanes report as `proof-lanes`, so a lane's flake no
longer reaches the required check. When `ci-gate` is red, look for the red job
it lists. The gate is not in the quarantine list: a flake belongs to the job
that failed.

If the compositor cannot start the shell at all, for example because
`--shell-bin` or `TUNA_PROOF_BIN_DIR` names a missing binary, `nested.log`
says `shell supervision: SpawnFailed { kind: NotFound }` and has no
`tuna-shell-gtk:` lines. Every gate that waits for the shell then times out,
usually first as A11Y-PANEL. In CI, the `gtk-shell` slices that use
`TUNA_PROOF_BIN_DIR` run only after the `proof-binaries` build step
succeeds.
