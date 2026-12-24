# Running tests locally

How to run, on your own machine, the checks the `ci` workflow
(`.github/workflows/ci.yml`) runs. For what each
verification layer must prove, see [the test strategy](test-strategy.md).
Install the packages listed under [Prerequisites](development.md#prerequisites)
first; each proof below names anything extra it needs.

Most lanes run on self-hosted runners for this repository's own branches
and on GitHub-hosted runners for forks; the steps and assertions are the
same on both. See [CI runners](ci-runners.md) for what runs where and the
switch back to GitHub-hosted runners.

## Slideshow paint identities

`/usr/bin/python3 scripts/tests/test_stock_slideshow_proof.py` exercises the
stock slideshow proof's deadline and receipt boundaries. Paint receipts
carry structured file identities: canonical path, device/inode/size,
mtime/ctime pairs and the cached 32-byte SHA-256 digest. The consumer
checks live regular-file metadata and content, including metadata before
and after reading and the path's final identity. It does not parse Rust
`Debug` output or accept metadata-only identity after the bytes change.

The real `portal-security` slideshow journey remains required: original
session ownership, the independent GNOME reference, naturally advancing
static/blend phases, cycle wrap, restart, and every timing and pixel
threshold are unchanged. Boundary tests are not graphical qualification.


## Which lanes a pull request runs

Every push to `main`, the nightly schedule and `workflow_dispatch` run
every proof lane but the merge queue's `gtk-shell-smoke` (see
[Merge queue](#merge-queue)); a `core_apps_only` or `sound_gates_only`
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
(`scripts/ci-select-lanes --sound-gates-only`), and the four
`sound-*-report` jobs. In this dispatch only, a report whose gate did not pass
fails, and its log ends with the evidence and the verdict line. It is a
measurement too: its gate reports as `sound-gates-gate`, never `ci-gate`, and
does not wait for the reports, `parity-ledger` is skipped, and a run that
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
only for `select-lanes` and `check`. A pull request therefore merges on
`pr-gate` without waiting on
the proof lanes in GitHub's hosted queue. A red `proof-lanes` still shows on
the pull request. See [ci-runners.md](ci-runners.md#the-required-ci-gate).

### Merge queue

`ci` also runs on `merge_group`, the event GitHub raises for each merge
queue entry: a temporary branch holding `main` plus the queued pull
requests ahead of that entry. A merge group is not a `pull_request`; it
runs a fixed fast battery: `scripts/ci-select-lanes` selects only
`gtk-shell-smoke` (its `MERGE_QUEUE`), so the group runs `select-lanes` and
that one GTK session, and `check`. `gtk-shell-smoke` runs `scripts/tuna-gtk-shell-proof
--smoke-only`: session start, the bar (`G-PANEL`, `A11Y-PANEL`), three app
windows (`G-WINDOWS`), the overview (`G-OV-OPEN`, `G-OV-PICK`), locking
over the bar's menus and unlocking through PAM (`G-LOCK-WITH-MENU-OPEN`)
and `G-SHELL-STABLE`. Every other lane runs on the push to `main` the group
becomes and nightly. The merge queue rule requires the group's `ci-gate` (from
`pr-gate`). The smoke reports through
`proof-lanes`.

Two things to keep in mind:

- A group takes about as long as `check`, so a group size of one is
  affordable; see [ci-runners.md](ci-runners.md#what-a-merge-group-runs).
  A regression only the full battery catches shows on `main` after the
  merge, not in the queue.
- Only `ci` reports on a merge group. The workflows `ci` calls on a pull
  request (below) run on pull requests and on `main` only; requiring one of
  them from the queue without adding `merge_group` holds every queued pull
  request forever.

`WorkflowSync.test_the_merge_queue_gets_its_required_check` in
`scripts/lib/ci-select-lanes-tests.py` fails if the trigger is removed.

### Workflows `ci` calls on a pull request

A pull request starts one workflow run, `ci`, and its `proof-lanes` check
(the `ci-gate` job) covers everything. The other PR-time workflows are reusable (`workflow_call`) and
`ci` calls each one as a job of its own when the change touches its paths:

| `ci` job | Workflow | Runs when the change touches |
|---|---|---|
| `actions-security` | `actions-security.yml` | anything under `.github/`, `action.yml` files |
| `ratchet` | `ratchet.yml` | every pull request |
| `coverage` | `measured-coverage.yml` | `crates/`, `Cargo.*`, the coverage scripts and floors |
| `visual-capture` | `visual-capture.yml` | the capture scripts, `docs/visual-capture-*` |
| `site` | `pages.yml` | `site/` |
| `vm-release` | `vm-release.yml` | the VM release scripts |
| `perf-baseline` | `performance-baseline.yml` | performance scripts and budgets |
| `stress` | `stress.yml` | the stress harness |
| `fuzz` | `fuzz.yml` | `fuzz/`, the schema crates, the extension API, `crates/ipp` and the shell lifecycle registry |
| `bench` | `bench-vs-gnome.yml` | the GNOME-against-Tuna benchmark; one short pass, or the full run with the `bench-full` label |
| `corral-tools` | `corral-visual-tools.yml` | the corral capture tools |

The exact paths are in `scripts/ci-select-workflows`, which `select-lanes`
runs on the pull request's diff. Editing that script calls every workflow.
On push, schedule and dispatch each workflow keeps its own triggers and runs
as before. `baseline.yml` (the GNOME baseline capture) runs on schedule and
dispatch only.

A called workflow's checks appear under the caller's job name, for example
`ci / coverage / measured-coverage`. Inside it `github.workflow` is the
caller's name (`ci`), so its `concurrency` group uses a literal prefix, and
the caller job grants every permission the called jobs declare.
`scripts/lib/ci-select-workflows-tests.py` checks both, and that no other
workflow triggers on `pull_request`.

## Native Orca speech proof

The `orca-speech` CI job builds Ubuntu Orca with Tuna's package-owned password
feedback correction before running the unchanged `scripts/tuna-orca-speech-proof`.
It uses the canonical `tuna-os/tunaos-packages` factory at immutable commit
`9883240df2616f88cfc27974087a829b5eb79a43`, in a fresh `RUNNER_TEMP` checkout
with full history for the recipe's `SOURCE_DATE_EPOCH`. Native APT installs the
built `orca_50.3-0ubuntu0.1+tuna1_all.deb`; there is no published-package fallback.
The existing `orca-speech` artifact retains `native-orca-factory.log` and
`native-orca-package.txt` (factory commit, source epoch, DEB SHA-256, installed
version and application-script package ownership). This is nested speech-proof
evidence, not package or image qualification.

`G-ORCA-SPEECH-PANEL-INACTIVE` reads the accessibility bus, not speech: once
Super+S and Super+V each close on Escape, no frame of the shell may keep the
AT-SPI active state and the focused window's frame must have it. A new Orca
starts reading at the active frame.

The proof's last two gates kill Orca (`G-ORCA-SPEECH-CRASH`) and restart the
session (`G-ORCA-SPEECH-RESTART`). Each needs a new Orca without a key press
that reads learn mode and the top bar. It may be asked up to eight times, because Orca
reports active before it listens and can interrupt its own window title. The
proof starts speech-dispatcher itself: one autospawned by Orca dies with it.
Orca refuses to start beside another Orca of the same user, so do not run two
speech proofs at once.

The same job runs `scripts/tuna-greeter-proof --orca-only` (G-GREETER-ORCA,
[greeter.md](greeter.md)) on that Orca with the same speech-dispatcher capture,
into `orca-speech-artifacts/greeter`; the gtk-shell job's Orca 46 cannot run it.

The separate `gnome-orca-reference` workflow records GNOME 51's own Orca with
`scripts/tuna-gnome-reference --orca`. What it said at each step, with the
package versions, is in its `record` job log and check summary. The dash gate
(`G-ORCA-SPEECH-DASH`) takes its string from there, and the calendar gate
(`G-ORCA-SPEECH-CALENDAR`) is compared with it. The recording is a reference
and qualifies nothing by itself.

This factory revision includes the executable-mode fix from
[`tunaos-packages#960`](https://github.com/tuna-os/tunaos-packages/pull/960).
The workflow executes the runner directly through `env`; the factory tracks
that entry point as `100755` and tests direct execution with Bats.
A pin before that fix stopped native builds with exit 126. The pin must also
include [`tunaos-packages#1379`](https://github.com/tuna-os/tunaos-packages/pull/1379):
older factories read package indices from `repo.tunaos.org`, which is gone.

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

## Local iteration with `just`

Iterate locally before pushing; a local loop is much faster than a CI
round trip. The [`justfile`](../justfile) wraps the commands below with the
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
| `just dev-box [--name N] [--replace]` | builds [`packaging/dev/Containerfile`](../packaging/dev/Containerfile) (Fedora 44 with the build and proof dependencies) and creates the `tuna-dev` distrobox from it; run recipes inside with `distrobox enter tuna-dev -- just …` |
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
Then the real clients use the same dialog (#2572). G-KEYRING-GNOME-KEYRING:
gnome-keyring-daemon unlocks a locked login keyring for `secret-tool`, after a
wrong password, and creates a new keyring and opens it again.
G-KEYRING-SSH-AGENT: gcr-ssh-agent signs with a passphrase-protected key.
G-KEYRING-PINENTRY: pinentry-gnome3 returns the typed passphrase. They need
`gnome-keyring`, `secret-tool`, gcr 4's `/usr/libexec/gcr-ssh-agent` (`gcr4` on
Ubuntu) and `pinentry-gnome3`; `keyring-real-*.png` in DIR show their prompts.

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
chord from GNOME's notification list (unit-tested in `crates/shell-gtk/src/keybindings.rs`). G-CLIPBOARD-DBUS: `org.tuna.Shell.ClipboardHistory1` serves its public metadata without a grant, rejects unidentified callers (`NotAllowed`), prompts `"Allow “org.tuna.ClipboardDbusProof” to see and paste your clipboard history?"` on first call from a bubblewrap `/.flatpak-info` caller (`scripts/lib/tuna-clipboard-dbus-client.py`), persists `Allow` in `org.tuna.shell.launcher clipboard-history-allowed-clients`, withholds concealed entries from `List`/`Get`, delivers `Paste` (`Ctrl+V`, and `Ctrl+Shift+V` when the focused window matches `shift_app_ids`), honours `Delete` and `Clear`, refuses every method while locked (`Locked` for the granted app, `NotAllowed` with no prompt for another, during and after the lock), and persists `Deny` in `clipboard-history-denied-clients` without re-prompting. `clipboard-history.png` in DIR shows the open history.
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
lane's: [Rounded background blur parity](#rounded-background-blur-parity)).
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
grab. It is not a CI lane (no Chromium in the lane images); its parsing and
geometry checks run in the `check` job (`scripts/tests/test_toplevel_drag_proof.py`).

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
sharp again when blacklisted) and G-BLUR-STYLE (Blur my Shell's
`brightness` 0.5 darkens the blurred backdrop by more than 30 grey levels;
`sigma` 30 blurs with radius 60). G-BLUR-APPS-PIPELINE gives the
applications part a half-red pipeline of its own, live: red leads green by
more than 60 behind the window, and by under 10 before it and with a
pipeline that does not exist. G-BLUR-APPS-REFRACTION gives it a pipeline of
refraction alone and raises its strength from 0 to 1, live: the 12 pixels
inside the window's left edge at mid-height change by more than 40 grey
levels on average, its centre (60 px or more from every edge) by under 4,
and the stripes stay sharp.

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
PIDs, the restarted shell shows and drives the extension again, and
Restart then replaces only the extension).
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
Tuna's Cloud Drives tile (P-EX-CLOUDDRIVE) with the same real clicks
(`scripts/lib/tuna-cloud-drives-proof.sh`) against an emulated service,
`scripts/lib/tuna-clouddrive-stub.py`: G-QS-CLOUD-DRIVES (the tile tells the
service's state, two clicks send SetPaused true and false, and the menu
opens the folder in a recording handler) and G-QS-CLOUD-DRIVES-ABSENT (no
tile without the service, without a folder, or after the service leaves).

`scripts/tuna-dock-monitors-proof --out DIR` (hotplug lane; Linux 6.19+
vkms configfs, sudo) runs the dock on real DRM outputs with the hotplug
lane's hardware: D-DOCK-PRIMARY, D-DOCK-PREFERRED, D-DOCK-MULTI and
D-DOCK-PRESSURE (a uinput relative mouse pushes 16 px, which leaves the
dock hidden, then past the 100 px threshold, which reveals it through the
compositor's barrier).

`scripts/tuna-gtk-shell-proof --dock-only --artifacts DIR` runs Tuna's
built-in Dash to Dock gates (`scripts/lib/tuna-dock-proof.sh`,
[dock-and-blur.md](dock-and-blur.md)), each step a live `gsettings` change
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
first, then a pointer click on Wait, must hide the dialog and leave the app
running, and the dialog must come back while the app is still hung. A window
maximized over the hung one must cover the dialog and get the click on its
Wait button. A click on Force Quit must end the app with SIGKILL and close its
window, and so must Enter, with no click, for a second hung app.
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
See [environment](environment.md#justfile) for every knob.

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

## Slideshow receipt identity

The naturally advancing GNOME background proof consumes typed
`root_identity` and per-reference `identity` objects from the compositor's
`background_paint` receipt. Each contains `path`, `metadata` (device, inode,
byte length, modified and changed `[seconds, nanoseconds]`) and the 32
SHA256 bytes. Missing identities and non-UTF8 native paths serialize as
unqualified nulls, never lossy path aliases. Rust Debug strings are not an
accepted machine schema.

The consumer binds the exact owned XML/public-frame paths to regular,
no-follow descriptors, checks the producer's 64 MiB source bound, hashes
bounded reads, and rechecks descriptor/path metadata. A matching stat tuple
cannot substitute for matching content. Existing original-process ownership,
natural-reference timing, viewport, two-channel-value pixel tolerance and
85-second phase observation bounds remain unchanged.

In [CI 41390839901](https://github.com/tuna-os/tuna-desktop/actions/runs/41390839901),
the old Debug parser rejected 404 of 448 retained samples for the producer's
new nested metadata/digest representation; no reference phase qualified.
That actual failure is not a passing slideshow proof. The producer and all
machine consumers now share the typed schema without an old-string fallback.
`scripts/tests/test_stock_slideshow_proof.py` exercises typed schema, metadata,
digest, mutation, ownership-path and deadline refusals; the native serializer
regression is `wallpaper::tests::file_identity_receipts_are_typed_metadata_and_content_digest`.
Those checks do not substitute for a new genuine chooser/pixel journey.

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
`.crate-boundaries.toml` ([crate layers](architecture.md#crate-layers)):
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

## Nested proofs

Each proof job builds the workspace, runs the nested compositor on a
private Xvfb (unless `DISPLAY` already works), drives it with real X input,
and writes frames, logs, and usually an `assertions.txt` into the
artifacts directory. A nonzero exit is a failure; the frames are for human
review. CI shellchecks each script before running it. The `scripts/lib/*.sh`
libraries they source run in dash, so `scripts/tests/test_sh_syntax.py`
(`check-scripts`) shellchecks each one as `sh` unless it has a bash shebang;
`.shellcheckrc` allows `local`.

Every nested proof that starts a private bus, AT-SPI bus, IBus, PipeWire,
Xvfb or other helper daemons runs as one owned session in
`scripts/lib/tuna-proof-session` (#1082): the proof re-runs itself under
it (`--bus` gives it the private session bus `dbus-run-session` used to).
The helper is the subreaper of the session and marks every process with
`TUNA_PROOF_SESSION`, so daemons that detach (`ibus-daemon --daemonize`,
`dbus-daemon --fork`) stay findable. When the proof exits, passing,
failing or stopped by INT/TERM/HUP (forwarded to it, with
`TUNA_PROOF_SESSION_GRACE` seconds for its own cleanup), the helper stops
what is left by PID, never over a bus: everything but message buses, then
the remaining buses, then the private session bus, each with TERM, a
bounded wait and KILL. A process still alive after KILL fails the proof.
The gtk-shell proof also checks after its own cleanup
(`tuna-proof-session --check`) that nothing it started escaped it, and
fails naming what did.

Before starting, the helper runs `scripts/lib/tuna-proof-preflight`. It
reports session daemons that earlier proofs left running for this user
(processes whose run has ended, or orphaned buses, IBus, AT-SPI, PipeWire
and X servers carrying a proof's environment) and the user's inotify
instances against `fs.inotify.max_user_instances`. With fewer than
`TUNA_PROOF_INOTIFY_NEED` (32) free it refuses to start (exit 75) and says
what to stop: at the limit GIO has no file monitors, so the shell misses
new `.desktop` files and keyfile settings and gates fail for reasons
unrelated to the change under test.

Magnifier focus checks wait for the probe's focused entry to have allocated
widget bounds before comparing its GTK geometry with the live AT-SPI extent.
The OSK show/hide and lock checks wait for their asynchronous watcher to
record the corresponding transition before using its timestamp for timing or
no-remap assertions. These readiness conditions use the existing gate deadlines;
missing geometry or watcher transitions remain failures, not skipped assertions.

The native grid-drag cancellation proof holds the pointer button until both
the compositor reports cancellation and a fresh, complete, owner-bound AT-SPI
tree restores the normal page arrow without a drag preview. Widget removal
can invalidate a traversal while GTK processes cancellation; that snapshot
is rejected, and the existing five-second polling budget must still obtain
a valid tree. Persistent transport errors, wrong owners and incomplete trees
cannot satisfy the gate.

For folder-drag diagnosis, `just proof gtk-shell-proof --folder-dnd-only`
runs panel readiness and the same `G-FOLDER-DND` journey/assertions as the
full proof, then checks shell stability and exits. It creates a folder by
dragging one app onto another, opens it, and requires dragging the second
app onto the shade to remove exactly that app. This slice does not qualify
the rest of the GTK journey or installed-image behavior.

The three actual-GTK grid cases below are ordinary tests that skip unless
`TUNA_REQUIRE_GRID_ZOOM=1` admits them. The lane runs each one alone with
`--exact --include-ignored` and fails unless its pass marker appears, so a
skip cannot pass there.

The GTK CI lane also runs
`grid_animation::gtk_zoom_tests::actual_gtk_zoom_applies_all_properties_including_terminal_frame`
on its admitted test binary under private Xvfb/D-Bus with
`TUNA_REQUIRE_GRID_ZOOM=1`. It checks combined translation/scale/opacity
updates, including a frame jumping past the 200 ms folder ease, and
combined drag scale/fade updates. Each property is applied before deciding
whether to queue damage: a changed translation must not short-circuit the
scale or opacity writes, including on the last animation tick. This is
widget-state coverage, not a frame-scheduling latency guarantee.

The same admitted GTK binary also runs
`overview::gtk_page_dot_tests::actual_gtk_page_dot_samples_observe_stored_look`
under that admission flag. Its `grid-page-dots` output and receipt cover the
page indicator's actual stored scale/opacity through page, hover and pressed
updates. The per-frame page-dot trace reads these stored drawing properties,
not the requested setter inputs; it emits no sample for a disposed drawing.

The admitted `grid-tick-trace` case runs a real GTK frame clock and reads
Linux main-thread scheduler counters. With `TUNA_GRID_TRACE` only, page
ticks also retain frame-clock and monotonic timestamps, cumulative CPU/runqueue
counters and their deltas, per-thread accounting availability, and time spent
reading the observation. The proc handle is opened once per traced thread;
subsequent reads use a fixed stack buffer. Without tracing, no proc files or
clock observations are read. Unreadable, malformed, unpopulated (zero runtime
or timeslices), or regressing counters are explicitly unavailable, never guessed
zeros. A populated thread's runqueue wait can legitimately remain zero.

The matcher repeats these tick observations from the same log offset.
`run_delta_ns` includes shell work and prior observer/logging overhead.
`wait_delta_ns` measures runnable wait from populated, monotonic per-thread
`/proc/thread-self/schedstat` counters (`schedstat=available`), not the unrelated
`kernel.sched_schedstats` switch for extended scheduler statistics. The kernel's
[per-task proc implementation](https://github.com/torvalds/linux/blob/v6.8/fs/proc/base.c#L479-L495)
reads runtime and `CONFIG_SCHED_INFO` run-delay/timeslice counters; its
[accounting updates](https://github.com/torvalds/linux/blob/v6.8/kernel/sched/stats.h#L208-L292)
do not depend on that switch. No host-wide sysctl is changed for this observer.
Low CPU/runqueue deltas alone cannot identify a compositor, renderer, protocol
or presentation stall. These observations attribute callback gaps only within
their measured scope and do not replace the unchanged frame/dot coverage gate.

With tracing enabled, the grid window also records its GDK before-paint,
update, layout, paint and after-paint phases with monotonic/frame-clock times,
frame counter and native Wayland surface ID (explicitly unavailable on X11).
Handlers are attached only to the traced realized grid and disconnected on
unrealize. These are toolkit phase observations, **not** client protocol issue,
flush, callback receipt or presentation timestamps. Server-side request-arrival,
applied-commit, callback-drain and flush observations must establish those
separate boundaries before attributing a gap to compositor scheduling.
Compositor records use `tuna-grid-compositor:` and the same CLOCK_MONOTONIC
microseconds. `commit_arrival` is the server precommit hook after frame requests
have populated pending state, not their socket or client-issue time;
`commit_applied` reports current state, possibly including older callbacks.
`callback_drained` records actual callback identities removed by the unchanged
Smithay sender with before/after-send times. It establishes `done` queued,
not client receipt. Nested bind, render-finish, submit, no-repaint decisions and
client-flush boundaries retain their real outcomes. `tick_stage` records split
the loop between its pre-dispatch flush and repaint into named stages, each
with the compositor main thread's runtime, runqueue wait and timeslices, so a
stalled stage is classified as compositor CPU, runnable wait or off-CPU time.
Consecutive stage gaps include the preceding observer write, so they alone
cannot distinguish a blocked trace sink from the named operation. Attribution
run 41249875435 therefore bracketed snapshot serialization, write and rename
with direct `operation` clocks and checked scheduler-counter deltas, with no
trace output inside the measured interval. Serialization still has that direct
observer; file operations now belong to the snapshot worker rather than the
compositor thread.

Run 41227591692 (head e39b95b2) retained a real sparse switch: the shell's
callback monotonic gaps were 137.958/226.450 ms with only ~2 ms CPU and almost
no runqueue wait, while the compositor spent 106–112 ms between its client flush and
repaint and then queued `done` without flushing until the next loop wake
(~16 ms). The compositor now flushes the events a render queued on every
backend, as native sessions already did (regression:
`runtime::rendered_event_tests`).
This render-then-flush order also matches
[Niri's `refresh_and_flush_clients`](https://github.com/niri-wm/niri/blob/main/src/niri.rs#L825-L840).
Disabled tracing performs no observer clock reads, allocation or surface walks.

Run 41249875435's merge-source installed evidence
(`4850b19cdc70d3c217dd5e1c3082d090a190ab13`) then isolated the larger delay:
`controls/nested.log:693850` records `state_rename` taking 217.082 ms wall time,
0.510131 ms CPU and zero runnable wait; line 693738 records 209.122 ms wall,
0.460597 ms CPU and zero runnable wait. No logger write occurred inside either
measurement. Across 21,408 samples, write took at most 3.041 ms and serialization
at most 0.200 ms. This is filesystem blocking on the compositor's publication
path, not shell CPU, runnable starvation, or an attributed rendering fence.

`TUNA_COMPOSITOR_STATE` now uses one owned background writer with one replaceable
latest waiting body. It atomically publishes complete producer snapshots without
mixing clocks, geometry or actual `rendered_frames`; intermediate snapshots may
coalesce, but the unchanged frame/evidence floors still apply. Only successful
write-and-rename updates the worker's deduplication baseline. Failure is surfaced
by the worker and an unchanged body remains eligible on the next submission,
without an autonomous retry loop. Graceful shutdown drains the latest body and
joins the writer, so terminal publication does not require another input/tick
and no old writer can publish afterward. Real filesystem, concurrent reader,
failure, bounded-latest and shutdown regressions live in `state_snapshot::tests`;
the VM inventory consumer still fails closed on malformed JSON. No source-text
assertion substitutes for these behaviors.

The installed `journey` qualification intentionally checks out the pull-request
merge commit. Its companion receipt records that actual `git rev-parse HEAD`
alongside the pull-request head SHA, so merge-source installed evidence remains
distinct from the exact-head native GTK proof.
G-TRAY's absence check works the same way. After the probe item is killed,
an AT-SPI child of that item that is already unexported while the walk
reaches it (`No such interface`) means the item is still being torn down,
so the check observes again. The deadline is unchanged: 30 fresh
owner-bound observations, 0.5 s apart. An error anywhere else, or of another
kind, is still refused, and an item still showing or still being torn down
at the deadline fails.

`tuna-gtk-shell-proof` runs the whole session (the script, its private
buses and the nested session) in a fixed-offset `TZ` where it is about
15:00 local time when the proof starts (`scripts/lib/proof-session-tz.py`).
The screen-time day starts at 03:00 local time, as in GNOME. A proof that
crossed that boundary would reset the day's usage in the middle of a
wellbeing gate: a reached daily limit would turn Active and grayscale would
drop mid-bracket. The bracket checks themselves are unchanged.

| CI job | Command | Extra packages | What it asserts |
|---|---|---|---|
| `journey-package` | `scripts/tuna-journey --artifacts journey-artifacts` | `xvfb xdotool x11-apps scrot jq dbus at-spi2-core python3-pyatspi`, Mesa EGL (`libegl1 libgl1-mesa-dri`) | Overview, search, launch from search, Escape, workspace switch, Alt+Tab in `tuna-shell-gtk`; writes `assertions.txt` |
| `journey-package` | `scripts/tuna-release --allow-dirty --out package-artifacts && scripts/check-release-package package-artifacts/*.deb` | as above | The Debian package builds and passes its checks |
| `desktop-proofs` | `scripts/tuna-app-content --artifacts "$RUNNER_TEMP/app-content-artifacts"` | `python3-venv`; the script installs Playwright and Chromium itself | Chromium maps as a Wayland client, tiles with Super+Left, closes with Alt+F4; uploaded as `app-content-shots` |
| `desktop-proofs` | `scripts/tuna-scroll-proof --artifacts "$RUNNER_TEMP/scroll-proof-artifacts"` | `python3-venv` | Scroll-mode strip: Super+Shift+T, Super+R, Super+Shift+wheel column focus, gap geometry; uploaded as `scroll-proof-shots` |
| `desktop-proofs` | `scripts/tuna-agent-proof --bin-dir "$CARGO_TARGET_DIR/debug" --artifacts "$RUNNER_TEMP/agent-proof"` | `python3-gi` | [Agent tools](agent-testing.md) in a live session: controls clicked by role and name, `tuna-mcp` changing the running shell and undoing it, the `tuna-agent` MCP server; writes `assertions.txt`, uploaded as `agent-proof` |
| `desktop-proofs` | `scripts/tuna-accounts-portal-proof --bin-dir "$CARGO_TARGET_DIR/debug" --artifacts "$RUNNER_TEMP/accounts-portal"` | `apparmor bubblewrap dbus flatpak python3-gi xdg-desktop-portal` | The Accounts portal on a private bus with the real permission store, called by a bubblewrap app with a `/.flatpak-info`: consent asked once, refusal remembered, nothing after revocation, `SignIn`'s prefilled URL, no token in any reply; the dialog, identity service and browser launcher are stand-ins; writes `assertions.txt`, uploaded as `accounts-portal` |
| `desktop-proofs` | `cargo test --locked -p tuna-identityd --test contract` | `dbus` | The built `tuna-identityd` on a private bus: its binding is signed by the p2panda key and by the Matrix device key the homeserver publishes, a restart keeps both keys, and a second person's daemon returns no key for a binding tampered with on the server, and with two Matrix accounts the one chosen with `SetAccount` is bound to the same p2panda key and stays bound after a restart; Online Accounts, the Secret Service and the homeserver are stand-ins; the job writes `assertions.txt`, uploaded as `identity` |
| `desktop-proofs` | `scripts/tuna-accounts-flatpak-proof --bin-dir "$CARGO_TARGET_DIR/debug" --artifacts "$RUNNER_TEMP/accounts-flatpak" --browser CHROMIUM` | `apparmor bubblewrap flatpak openssl python3-gi xdg-desktop-portal-gtk`, `python3-venv` for Playwright's Chromium (pinned by hash in `scripts/lib/playwright-requirements.txt`), and what [`scripts/tuna-agent`](agent-testing.md) needs | The Accounts portal in a nested session with an installed Flatpak built on the spot: the real Access dialog names the app and is allowed or denied with the pointer, nothing after revocation, `SignIn` opens Chromium with `login_hint` filled in, no token in any reply; only `org.tunaos.Identity1` is a stand-in; writes `assertions.txt`, uploaded as `accounts-flatpak` |
| `gtk-shell-shard` | `TUNA_REQUIRE_PAM_WRAPPER=1 scripts/tuna-gtk-shell-proof --shard N --artifacts gtk-shell-artifacts`, N = 1 to 4 ([Proof shards](#proof-shards)) | gtk4-layer-shell (`scripts/ci-install-gtk4-layer-shell`), `xwayland pipewire wireplumber at-spi2-core python3-pyatspi fonts-cantarell ffmpeg libpam-wrapper` and the GStreamer PipeWire plugins; see the job for the full list | GTK shell panel, calendar, quick settings, overview, notifications, lock and unlock, AT-SPI trees; writes `assertions.txt` |
| `gtk-shell` | `scripts/tuna-scale-proof --artifacts gtk-shell-artifacts/scale` | as above | The same session at 150 percent scale; writes `assertions.txt` |
| `gtk-shell` | `scripts/tuna-slow-portal-proof --artifacts gtk-shell-artifacts/slow-portal` | as above | On a dbus-daemon bus whose portal activation hangs, the shell owns `org.gnome.Shell` within 15 s (40 s on GTK before 4.17, whose GtkApplication always waits on the inhibit portal) and makes no GDK portal call; writes `assertions.txt` |
| `gtk-shell` | `scripts/tuna-thunderbolt-proof --bin-dir <target>/debug --artifacts <dir>` | `bolt umockdev gir1.2-umockdev-1.0 python3-dbusmock`, as above | GNOME 51's Thunderbolt authorisation against the distribution's boltd over a umockdev Thunderbolt domain (emulated evidence, ADR 0008), with python-dbusmock's polkitd on a private system bus: G-THUNDERBOLT-UNAUTHORIZED, G-THUNDERBOLT-ENROLL (the shell's `EnrollDevice` reaches boltd and the device is authorized) and G-THUNDERBOLT-LOCKED; writes `assertions.txt` |
| `gtk-shell-smoke` | `TUNA_REQUIRE_PAM_WRAPPER=1 scripts/tuna-gtk-shell-proof --smoke-only --artifacts gtk-shell-smoke-artifacts` | as for `gtk-shell` | The merge queue's battery: bar, app windows, overview, lock and unlock through PAM; writes `assertions.txt` |
| `fedora-package` | `TUNA_PROOF_BIN_DIR=/usr/bin TUNA_REQUIRE_PAM_WRAPPER=1 scripts/tuna-gtk-shell-proof --smoke-only --artifacts fedora-package-artifacts`, after `make -f .copr/Makefile srpm outdir="$PWD/fedora-rpms" VERSION=1.0.0-beta.999`, `dnf builddep` + `rpmbuild --rebuild` of the source RPM and `dnf install` of the RPM (see the job) | as for `gtk-shell`, on Fedora 45 | The `gtk-shell-smoke` gates on the installed RPM; writes `assertions.txt` |
| `aur-package` | `TUNA_PROOF_BIN_DIR=/usr/bin TUNA_REQUIRE_PAM_WRAPPER=1 scripts/tuna-gtk-shell-proof --smoke-only --artifacts aur-package-artifacts`, after `scripts/tuna-aur-recipe --source-url "file://$PWD#commit=$(git rev-parse HEAD)" DIR`, `makepkg --syncdeps` in `DIR` and `pacman -U` of the package (see the job) | as for `gtk-shell`, on Arch Linux | The `gtk-shell-smoke` gates on the installed `tuna-desktop-git` package; writes `assertions.txt` |
| `nix-package` | `TUNA_PROOF_BIN_DIR="$PWD/nix-proof-bin" TUNA_REQUIRE_PAM_WRAPPER=1 scripts/tuna-gtk-shell-proof --smoke-only --artifacts nix-package-artifacts`, after `nix build .#nested` (see the job for `nix-proof-bin`) | as for `gtk-shell`, plus Nix with flakes | The `gtk-shell-smoke` gates on the session `nix run .#nested` starts; writes `assertions.txt` |
| `drm-smoke` | `scripts/tuna-drm-smoke --artifacts drm-smoke-artifacts` | `seatd jq ffmpeg kmod python3-evdev python3-gi gir1.2-gtk-4.0 gsettings-desktop-schemas acl`; run `scripts/ci-install-vkms` after `apt-get update` to ensure vkms for the running kernel | Hardware backend on the vkms virtual KMS device; needs `sudo` for `modprobe`, seatd, uinput and the card's seat ACL (`setfacl`, which a logind seat session would grant; the DRM lease device opens its own non-master fd) |
| `drm-smoke` | `scripts/tuna-idle-wakeups-proof --artifacts drm-smoke-artifacts/idle-wakeups --assertions drm-smoke-artifacts/assertions.txt` | as above, after `scripts/tuna-drm-smoke` (its vkms card and debug build) | Idle wakeup budget (#1542): a DRM session with `tuna-shell-gtk` left alone for 90 s, then every thread's voluntary context switches over 60 s; `tuna-compositor` and `tuna-shell-gtk` must each stay under 1 wakeup/s. `threads.txt` names the thread that broke it; appends D-IDLE-WAKEUPS to drm-smoke's `assertions.txt` |
| `drm-smoke` | `scripts/tuna-extension-memory-proof --artifacts drm-smoke-artifacts/extension-memory --assertions drm-smoke-artifacts/assertions.txt` | `jq dbus-user-session` and a running systemd user manager (any desktop login; CI uses `loginctl enable-linger`); needs neither vkms nor `sudo` | An extension's memory limit, enforced by the kernel (#1903): `crates/extension/tests/memory_limit.rs` runs in the user manager's `session.slice`, where the real broker launches an extension that takes 1 GiB; its scope's 512 MiB limit must kill it and the broker must count one failure. Appends D-EXTENSION-MEMORY to drm-smoke's `assertions.txt` |
| `drm-smoke` | `scripts/tuna-drm-dual --artifacts drm-smoke-artifacts/dual --assertions drm-smoke-artifacts/assertions.txt` | as above; Linux 6.19 or newer for vkms configfs (the job pins `ubuntu-26.04`) | Two connectors of a vkms configfs device: mirroring, disabling and kept layouts, workspaces on the primary only, the workspace slide and touchpad swipes per monitor, right-to-left swipes, mixed fractional/integer scale, the screenshot UI's per-monitor screen selectors; appends to drm-smoke's `assertions.txt` |
| `hotplug` | `scripts/tuna-hotplug-stress --rounds 4 --out hotplug-artifacts` | as for `drm-smoke`, plus `libpam-wrapper colord pipewire wireplumber gstreamer1.0-pipewire gstreamer1.0-tools xdg-desktop-portal-gnome`; Linux 6.19+ for vkms configfs (the job pins `ubuntu-26.04`) | Connector hotplug on vkms: outputs, window re-homing, a full unplug, lock, colord, screencast and tablet switch-monitor gates (see [Output hotplug storm](#output-hotplug-storm)); writes `assertions.txt` |

The `desktop-proofs` app content and scroll-mode strip proofs download
Playwright and Chromium into a temporary venv on every run, so they need
network access. In CI they share one build, made by a step before them
(`CARGO_TARGET_DIR`, which both scripts honor).
The scroll-mode proof completes those downloads before launching its
compositor: the normal five-minute idle lock remains enabled, so dependency
latency is not part of the live input journey. Each mode change sends exactly
one physical key chord and waits for the compositor's observed transition;
silence fails rather than resending a toggle that could undo a slow change.

`G-GRID-PAGE-ANIM` keeps the raw frame and page-dot trace in `nested.log`
and the matcher's combined output (including mismatch stderr) in
`grid-anim-samples-{next,off,next-again}.txt`. On mismatch the proof also
prints that output and its actual artifact path to stderr, without changing
the assertion or its exit status. The `gtk-shell` upload retains these files
at its root. In the `journey` job the installed GTK proof writes them under
`package-artifacts/installed/controls` (`tuna-deb-installed-proof`); the
always-run artifact preparation also copies just these diagnostics into
`journey-shots/installed-controls`, including on an early proof failure.

Each animated-switch report also gives the source byte offset, intermediate
page/dot counts against the unchanged minimum of two, the largest logged
frame-clock gap, repeated frame times, and maximum error against GNOME's
curve. This distinguishes missing intermediate samples from wrong sampled
positions; **either still fails**. Two zero-time records are normal:
initialization and the first tick. A sparse callback trace alone cannot
attribute a gap to shell work, compositor delivery, runner scheduling or
presentation. Correct sampled endpoints are not proof of smooth presentation.
The shared `Zoom::set_look` setter does control page-dot drawing, so its
combined scale/opacity fix is required for accurate indicators; it does not
control the pager's frame callback cadence.

**Start `tuna-gtk-shell-proof` from a fresh artifacts directory.** The
script points `XDG_STATE_HOME` at `gtk-shell-artifacts/state`, and the
shell keeps its state, notification history included, under
`$XDG_STATE_HOME/tuna-shell`. A reused directory carries the previous
run's history into the next one, so the notification stages no longer
start from an empty list. Remove it first:

```sh
rm -rf gtk-shell-artifacts
TUNA_REQUIRE_PAM_WRAPPER=1 scripts/tuna-gtk-shell-proof --artifacts gtk-shell-artifacts
```

`--notify-lock-only` stops after panel readiness and runs just the
lock-screen notification, screen wake, media player, notification sound,
disabled-app restore, banner expansion and date-menu media gates
(G-NOTIFY-LOCK, G-NOTIFY-LOCK-PIXELS, G-NOTIFY-LOCK-PUSH,
G-NOTIFY-LOCK-LIVE, G-NOTIFY-WAKE, G-NOTIFY-LOCK-MEDIA, G-NOTIFY-SOUND,
G-NOTIFY-RESTORE, G-NOTIFY-EXPANDED, G-NOTIFY-CALENDAR-MEDIA); it needs
pam_wrapper to unlock. The proof's `canberra-gtk-play` stand-in records
every event sound the shell asks for in `canberra-calls`, and
`tuna-mpris-player-stub.py` is the media player.
The restore gate opens the real message-tray binding after retaining the
long-word redaction-test notifications in history. Card text must wrap at
character boundaries when needed, and collapsed groups must measure only
their visible page horizontally, so hidden expanded content cannot force
the date popup wider than the nested output.
The full proof expands wellbeing banners with the real Super+N binding
before pressing Take, Delay or Skip: non-critical notices open collapsed
and keep their action rows hidden until the user expands them.

The full GTK proof's media callback barrier waits at most 25 seconds:
one key can execute four serialized `wpctl` subprocesses with five-second
production timeouts, plus callback dispatch. It still requires accepted
tokens to finish successfully and the actual scheduler to be idle; a
fixture volume write alone never proves completion.
The power-save proof admits both dim and undim after live idle-brightness
writes finish: only the explicit pending-transaction reply waits, for at
most ten seconds. Other errors still fail immediately, and exact backlight
readbacks remain required before blanking and fixture teardown.

`--sound-alerts-only` runs just the bell and sound-feedback gates after the
session starts (`just proof gtk-shell-proof --sound-alerts-only`):
G-VISUAL-BELL (a real xdg-system-bell client; host pixels of the frame and
whole-output flashes, none with `visual-bell` off, the original pixels after
every case; `bell-window-system` only with `audible-bell` and
`event-sounds`), G-X11-BELL (an X11 client's `XkbBell` through Xwayland, the
same policy, Mutter's 100 ms repeat drop), G-XSETTINGS-SOUNDS (the
distribution gsd-xsettings owns XSETTINGS and publishes
`input-feedback-sounds` as `Net/EnableInputFeedbackSounds`),
G-QS-VOLUME-FEEDBACK (a real drag of the quick-settings volume slider sounds
once at its end, a scroll once, a playing sink or `event-sounds` off never),
G-QS-MIC-FEEDBACK (a real drag of the microphone slider sounds once at its end
over an idle default source, even with the sink playing; an app recording from
that source or `event-sounds` off never; zero mutes the source and raising it
unmutes)
and G-SOUND-ALERT-THEME (the `__custom` sound theme GNOME Settings writes for
a chosen alert is what the next bell and the shell's own player ask for,
nothing plays with `audible-bell` off, and a reset returns to `freedesktop`).
Only this focused run restarts the shell in G-SOUND-ALERT-THEME, to show the
choice persists: the full proof's G-SHELL-STABLE and the installed run's
G-INSTALLED-STABLE do not admit that restart.
The feedback gate first makes the built-in sink, the one the fixture can
idle, the default again: the full proof's G-QS-SOUND-MENU leaves the HDMI
output selected. Its scroll is one wheel notch through the compositor's proof
input, because the nested winit backend turns an `xdotool click 5` into two
notches (button press and release).
The microphone gate shows the slider with a fixture recording stream and sets
the default source's state through the fixture's `source-state` file
(`running` when absent); it restores every fixture file it changes.
A `canberra-gtk-play` stand-in logs every event sound to `canberra-calls`;
none of these gates plays or captures audio.
The `gtk-shell` CI job runs this focused slice before the full shell proof,
so an unrelated earlier full-shell gate cannot prevent sound qualification.
Its `sound-alerts/` artifacts and the retained `bin/examples/tuna-bell-client`
belong to the same exact PR head as the compositor and shell binaries.

The bell timeline presents each 50 ms leg's endpoint before reversing,
including when a frame arrives late, as Mutter's Clutter timeline does.
Deterministic bell tests cover delayed samples and a first frame after the
nominal flash lifetime; the host-pixel coverage and intensity gates remain
unchanged.

The full GTK proof's media callback barrier waits at most 25 seconds:
one key can execute four serialized `wpctl` subprocesses with five-second
production timeouts, plus callback dispatch. It still requires accepted
tokens to finish successfully and the actual scheduler to be idle; a
fixture volume write alone never proves completion.

`scripts/tuna-drm-smoke` loads a kernel module and starts seatd as root.
Run it in a VM or a disposable machine rather than your desktop session.
The Ubuntu setup helper first checks whether vkms is already installed for
`uname -r`, then checks the matching `linux-modules-extra` and `linux-modules`
package candidates if needed. For example, Ubuntu's
[7.0.0-1017 Azure modules package](https://packages.ubuntu.com/noble-updates/amd64/linux-modules-7.0.0-1017-azure/filelist)
includes vkms without a separate extra-modules package. No usable candidate
or a still-missing module fails setup, and package installation errors are
fatal. Module loading and the real vkms device and presentation assertions
remain mandatory in the smoke test.

`D-INPUT-AT-STARTUP` (P-IN-04) creates a uinput mouse before the main
session's compositor starts (`scripts/lib/drm_input_startup.py hold`) and
requires it among the compositor state's `input_devices` within 10 s of
the launch, while nothing produces input. libinput queues the devices
already present when the compositor assigns its seat without making its
fd readable; the compositor drains that queue on the loop's first
dispatch and after every session resume
(`crates/compositor/src/drm/input_drain.rs`). Before that, devices present
at login were added, and got their settings, only at the first input or
hotplug: drm-smoke's sessions without input hotplug reported
`input_devices` `[]` throughout.

The smoke test also drives real libinput with uinput devices (ADR 0008),
so it needs `python3-evdev` and the GTK 4 PyGObject client packages the
CI job installs. `D-TABLET` emulates a Wacom Cintiq 22HD
(`scripts/lib/tuna-uinput-tablet.py`). `D-TOUCHPAD-SWIPE` (P-IN-02)
emulates a Synaptics TM3053-004 clickpad as the kernel's rmi4 driver
creates it (`scripts/lib/tuna-uinput-touchpad.py`, the capabilities of
libinput's `litest-device-synaptics-rmi4.c`). The kernel timestamps its
finger motion and libinput classifies it as a touchpad and turns it into
pointer motion, two-finger scrolling, `LIBINPUT_EVENT_GESTURE_SWIPE_*`,
pinches and holds.
The phase then checks GNOME 51's swipe trackers against the compositor
state: up and down open and close the overview, which follows the held
fingers; left and right switch workspace; a slow half swipe settles
back; a short fast flick completes; a long swipe from the desktop stops
at the window picker, and from the picker the swipe follows into the app
grid (the shell's grid surface maps and eases on release) and back; in
the open overview, with four fixed workspaces (mutter's schema is
compiled in when the host lacks it), a sideways swipe scrolls the
workspaces under the fingers and a fast flick settles two or more on;
four fingers are the shell's too; scrolling, and no swipe, reaches a GTK
4 client; turning natural-scroll off reverses the gestures; and the
swipe follows under reduced motion and with animations off. At the end of
the session it interrupts held swipes. Unplugging the clickpad under a
vertical and then a sideways swipe held short of half way settles the
overview and the workspaces back where they began, and the replugged
clickpad opens and closes the overview again. Locking under a held swipe
closes the overview, and the same fingers moving on and lifting start
nothing.
`D-TOUCHPAD-PINCH-HOLD` uses the same session: two resting fingers reach
the GTK 4 client as a hold, and two- and three-finger pinches reach it
with their finger count and a growing scale. The shell takes neither, as
in GNOME 51. A second client (`scripts/lib/tuna-touchpad-client.py
--effects`) then shows what they do in a toolkit widget. A fast two-finger
scroll leaves its `GtkScrolledWindow` coasting; the same scroll with two
fingers put back down must stop within 50 ms of the hold's begin, while the
first, the control, was still moving at that time after its lift
(`scripts/lib/drm_touchpad_fling.py`, tested by
`scripts/tests/test_drm_input_startup.py`). Its `GtkGestureZoom` must pass
a scale of 1.2 as the fingers spread and fall below 0.8 as they close. The
emulator also runs on its own and reads commands
(`down N`, `move DX DY MS`, `spread D MS`, `hold MS`, `up`,
`swipe N DX DY MS [PAUSE]`, `scroll`, `pinch N D MS`, `tap`, `click`)
on stdin, in millimetres and milliseconds. Other phases can import `create_touchpad()` from it.

After the smoke test the drm-smoke job runs `G-SCROLL-PARITY`
(`scripts/tuna-scroll-parity-proof`): through uinput, the FTCS0038 I2C
clickpad of the owner's laptop, a wheel mouse and a high-resolution wheel
mouse (`scripts/lib/tuna-uinput-scroll.py`) scroll a fullscreen probe
window (`scripts/lib/tuna-axis-probe.c`) that logs every `wl_pointer`
scroll frame. The run is compared with Mutter 51 given the same devices
and scrolling, `tests/gnome-reference/scroll-reference.json`: sources,
value120, distance per value120, `axis_stop`, relative direction, one
frame per libinput event, and the touchpad distance as a gain over what
`libinput debug-events` reports, which keeps it independent of the host's
libinput version. To capture the reference again, with podman and the GNOME
51 reference image: `scripts/tuna-scroll-parity-proof --compositor mutter
--write-reference tests/gnome-reference/scroll-reference.json` (Mutter runs
as a native display server on the vkms card through
`tests/gnome-reference/scroll-logind.py`).

`D-POINTER-SETTINGS` retains its uinput mouse, trackball, pointing stick and
touchpad across a native compositor restart, then reads every device's
libinput configuration again without motion or another hotplug. In
[CI run 41175449190](https://github.com/tuna-os/tuna-desktop/actions/runs/41175449190/job/124476667615),
defaults, live changes and replug passed with libinput 1.25, but the restarted
session published an empty device list. Seat assignment queues startup device
additions before the polling fd necessarily becomes readable; native setup
now consumes those additions through the same configuration path as hotplug,
without dispatching input or consuming a pending non-addition event. See
[libinput's event queue API](https://wayland.freedesktop.org/libinput/doc/latest/api/group__base.html).
The pointer launcher also closes the inherited emulator FIFO writer (FD 7),
so a running restarted compositor cannot prevent emulator EOF during cleanup.
`scripts/tests/test_ci_install_vkms.py` contains launcher descriptor and
coldplug/restart contract regressions; these do not qualify native device
behavior. [CI run 41193585314](https://github.com/tuna-os/tuna-desktop/actions/runs/41193585314/job/124520435500)
passed the unchanged arrival, live, replug, restart and reset gates with
libinput 1.25. The subsequent hot-corner proof requires
`gsettings-desktop-schemas` for `org.gnome.desktop.interface`; the DRM lane
installs that package explicitly alongside the Hebrew locale and GTK translations.

At source `cabda3ce35683a093603278e37c96b3c254ec9fd`,
[native CI run 41212048699](https://github.com/tuna-os/tuna-desktop/actions/runs/41212048699/job/124573106333)
again passes defaults, live keys, replug, restart and reset on libinput 1.25.
That library qualifies custom acceleration and the timeout drag-lock fallback,
not sticky drag lock or the configurable typing timeout.

A separate **headless production-consumer** receipt at that source qualifies
the newer calls against privately staged
[libinput 1.31.0](https://gitlab.freedesktop.org/libinput/libinput/-/tree/1.31.0),
commit `659967488e1e66d7fb7210c6b86860c8e1e5bed4`. A small Rust consumer includes
the production `crates/compositor/src/drm/libinput.rs` unchanged (SHA256
`e46829cf007bced49018b9b67e746c5b31a5b1df18392215acbab33488aad6b2`) and calls
`apply` and `device_state` on a private libinput path context with ephemeral
uinput mouse and RMI4 touchpad devices. Both devices accept a custom curve,
fall back to the device profile when libinput rejects negative speeds, accept
Mutter's step-zero fallback curve, and restore their original profiles on
reset. The touchpad reads back **sticky** drag lock and typing timeouts
**500 → 1500 → 500 ms**, with availability required rather than skipped.
The consumer exits 0 and retains `/proc/self/maps`, confirming the loaded
private `libinput.so.10.13.0` (SHA256
`262a263bb6f9347fd4766fdc9ef0aea6425d70c6a32538135a37c7b548332f29`).
The source/binary identities, consumer source and lockfile, observations and
stderr are retained in
`tuna-915-cabda3ce-libinput131-headless-evidence.tar.gz` (SHA256
`1f74b79e4bf631101e4f1dbca0d2996ae68eec3e011cd9bd68a5df8e5c146311`).
Only generated Python caches dirtied the checkout during this receipt; tracked
sources were unchanged. Devices are closed in `finally`; no host library,
kernel or udev policy is installed or changed. This is an emulated,
headless consumer test, **not** a new native graphical session, installed-image
qualification, physical-device test or timing measurement.

The next [native run 41202327855](https://github.com/tuna-os/tuna-desktop/actions/runs/41202327855/job/124540485483)
again passed all pointer-settings gates, then failed `D-HOT-CORNER` parking:
all six relative-motion events arrived, but the final pointer was
`[400.0,460.0]` instead of `[60,60]`. The native input callback was copying
the window manager's stale position back into DRM after each event while
per-frame motion was still queued, losing accumulated relative motion.
Like the tick path, the callback now reconciles DRM to the manager only
after the queue drains; until then DRM retains the accumulated position.
The six uinput commands, exact parking assertion, and pressure gates remain
unchanged, without a timing delay workaround. The native script regressions
cover the callback/tick ownership guards and preserve that parking sequence.
[Native run 41207208893](https://github.com/tuna-os/tuna-desktop/actions/runs/41207208893/job/124563361107)
then passed the exact parking assertion and the full left-to-right
`D-HOT-CORNER` pressure, sliding, held-barrier and fullscreen checks at scale 1.25.

That run next exposed an RTL-only fixture error after its opposite-corner
negative control. The pointer reached `[758,55]`, with 132 relative-motion
events delivered, RTL enabled, the overview closed and two prior successful
pressure ripples. The negative control starts at y=5, but pushing upward
against the unguarded top-left clamps to y=0. Its return route incorrectly
added only 55 px while requiring y=60. The route now explicitly checks y=0
after pressure and moves 60 px down; the exact final-position assertion,
negative control and remaining pressure gates are retained. A shell-route
regression covers this mirrored/clamped arithmetic without timing sleeps.
Fresh native evidence is still required for that RTL route correction and
the remainder of the DRM lane.

`D-INPUT-THREAD` (P-IN-03, #1931, [ADR 0015](adr/0015-off-main-loop-hardware-cursor.md))
runs in the `TUNA_HW_CURSOR=1` session below, before its other gates. It
requires a thread named `tuna-input` in the compositor
(`/proc/PID/task/*/comm`), which owns libinput there
(`crates/compositor/src/drm/input_thread.rs`). Turning on the mouse's
`natural-scroll` key must reach the emulated mouse's libinput state in
`input_devices`, unplugging the mouse must drop it there, and plugging it in
again must bring it back with the current keys. The key is then reset, so the
exact motion of the next gates is unchanged. The hot-corner sessions, which
run without the flag, must have no such thread. The gate says nothing about
the cursor during a stall.

`D-CURSOR-PLANE` (P-IN-03, #1931, [ADR 0015](adr/0015-off-main-loop-hardware-cursor.md))
runs its own session with `TUNA_HW_CURSOR=1` at scale 1 and moves the
uinput mouse. `scripts/lib/drm_cursor_plane.py` finds the card's cursor
plane by its KMS `type` and reads it from debugfs
(`/sys/kernel/debug/dri/N/state`, as root; the script mounts debugfs when it
is missing). The gate requires a framebuffer on that plane, the same
position there as in the compositor state's `cursor_planes`, and 140,100 px
of motion to move it by exactly that much. Twenty moves may draw at most ten
frames, where the composited cursor repaints for each. A card without a
cursor plane fails the gate. The plane is still moved from the main loop, so
this does not prove that the cursor survives a stall.

`D-CURSOR-STALL-CONTROL` measures that in the same session. It is a control:
it passes because the cursor still freezes. The script writes `3000` to the
session's `TUNA_PROOF_STALL_FILE`, and the compositor's main thread sleeps
that long, between a `main loop stall begin` and a `main loop stall end` log
line. The gate injects 40,30 px of motion during the sleep and requires the
kernel's plane not to move. It fails if the stall ended before the plane was
read. After the stall the pointer and the plane must reach the exact final
position, so no motion was lost. The kernel's state during and after the
stall is kept as `cursor-stall-kernel-during.txt` and
`cursor-stall-kernel-after.txt`. Once the input thread also moves the plane
(the rest of ADR 0015 slice (b2)), `D-CURSOR-STALL` replaces this gate and
requires the plane to follow during the stall.

`D-DIRECT-SCANOUT` (P-SY-09, #1045) runs in the same session, which also sets
`TUNA_DIRECT_SCANOUT=1`. A fullscreen client
(`crates/compositor/examples/tuna-scanout-client.rs`) hides the pointer and
draws into dumb buffers of the card, passed through linux-dmabuf, whose rows
are longer than they show. `scripts/lib/drm_primary_plane.py` reads the pitch
of the framebuffer on the card's primary plane from debugfs, so the kernel
says whose buffer is on screen: the client's while it is fullscreen, for at
least 60 frames, and the compositor's before and after. The client draws only
into released buffers, so it also proves that it gets them back. vkms shows
no GPU saving; that needs a measurement on hardware.

`D-OVERVIEW-EXIT` starts a session in the overview, as a GDM login does,
and presses Escape once on an emulated USB keyboard
(`scripts/lib/tuna-uinput-keyboard.py`, `tap KEY...` on stdin). After
that it sends no input. `GNOME_SHELL_SLOWDOWN_FACTOR=4` stretches the
250 ms exit to one second, past the 500 ms that display-rate ticks
outlive an input event. The exit must therefore draw its own frames until
it settles. The frame counter must then hold still, and the kernel's
scanout, read with ffmpeg `kmsgrab`, must be the settled desktop: one
colour below the top bar, with no workspace card and no overview
backdrop. This rules out a DRM-side stall behind the part-way card in the
VM journeys' frame 06. Those frames come from the QEMU VNC console, which
can keep stale pixels for page-flipping virtio-gpu guests (QEMU's
"ui/vnc: recover a job dropped by vnc_abort_display_jobs()").

`D-KEYBOARD-LEDS` (P-IN-09, #1619) uses the same session's emulated
keyboard. The keyboard declares Num, Caps and Scroll Lock LEDs, and the
emulator's `leds` command reads them back from the kernel (`EVIOCGLED`).
The gate presses Caps Lock and requires the LED to light: libinput's
`led_update` from the compositor is the only writer. It then plugs in a
second keyboard (`plug`), which must arrive with Caps Lock lit while the
first stays lit. When a keyboard connects, the kernel's console handler
resets every keyboard's LEDs to the text console's state, so the
compositor relights all of them. Caps Lock pressed on the second keyboard
(`tap2`) must then darken both, because one seat XKB state is shared.
While it runs, the emulator turns the text console's keyboard off
(`K_OFF` on `/dev/tty0`), as logind does for a graphical session's VT.
Otherwise the console would also take the emulated keys and light the LEDs
itself through the `kbd-*` LED triggers. Without the fix, the first step
fails with the LED dark, as on himachal.

`scripts/tuna-drm-dual` is the two-output leg the `drm-smoke` job runs
after the smoke test. It creates a vkms configfs device (`tuna-dual`,
Linux 6.19 or newer) with two connected CRTC/connector pipes, A and B,
and runs `tuna-compositor --backend drm` on it with the GTK shell, a
uinput keyboard and mouse and undecorated GTK 4 clients that report
their frames, surface scale and pointer motion. The kernel side is read
with KMS GET ioctls by `scripts/lib/drm_kms_readback.py` (each
connector's CRTC, mode, `ACTIVE` and framebuffer), never from the
compositor. Its checks live in `scripts/lib/drm_dual.py`, whose unit
tests (`scripts/tests/test_drm_dual.py`) also feed each check what the
old behaviour produces:

- `D-MIRROR-DISABLE` (P-DS-02): A and B enumerate side by side on their
  own CRTCs; `ApplyMonitorsConfig` mirroring them lights both CRTCs in
  one mode, disabling B leaves it connected but on no enabled CRTC while
  A scans out, and extending again relights B;
- `D-LAYOUT-KEEP` (P-DS-02): a persistent mirror, then a persistent
  disable, each kept with Enter on the shell's "Keep these display
  settings?" dialog, land in `tuna/monitors.xml`, and the next session
  starts mirrored, then with B off, in the kernel;
- `D-WORKSPACES-PRIMARY` (P-WM-08): with `workspaces-only-on-primary`,
  Super+Page_Down hides A's window (throttled frame callbacks) while B's
  stays on the active workspace and keeps drawing; with the key false
  both hide; a window Alt-dragged from B onto A stays on the workspace
  it was carried on. Client frame rates (a shown window at least 10/s,
  a hidden one at most 3/s against the compositor's 995 ms hidden-frame
  interval) are counted from the clients' heartbeats over 3 s starting
  1.5 s after each switch ends, past the callbacks owed from the slide;
- `D-WORKSPACE-SLIDE-MULTI` (P-AN-05): with the pointer on B,
  Super+Page_Down slides A alone. `drm_kms_readback.py --sample` reads
  each CRTC's scanned-out framebuffer every 4 ms, so page flips are the
  kernel's frame clock: A flips through the slide while B keeps its
  framebuffer (nothing repainted or bled onto it), the compositor's
  in-flight slide crosses A's width plus GNOME's 100 px spacing rather
  than the whole desktop, and the switcher popup stays on A, the
  primary. With an animating GTK client on B, B's flip rate during A's
  slide stays at least 80 percent of its rate before it;
- `D-WORKSPACE-SLIDE-EVERY` (P-AN-05): with
  `workspaces-only-on-primary` false and a client on each output,
  Super+Page_Down slides both (clipped to each output's rectangle): the
  kernel readback shows A's and B's CRTCs flipping through the slide, the
  compositor's `workspace_slide.in_flight.per_output` reports each output's
  own width plus the 100 px spacing, and the popup stays on A;
- `D-SWIPE-MULTI` (P-IN-02): `D-TOUCHPAD-SWIPE`'s emulated clickpad
  swipes sideways with three fingers. With `workspaces-only-on-primary`
  and the pointer on B, a held and a whole swipe move neither the strip
  nor the open overview's workspaces and switch nothing (a swipe up still
  opens the overview); with the pointer on A the held swipe draws A's
  window part way (`workspace_slide.in_flight.window_dx`) with B's in
  place, and a whole one switches. With the key false a swipe over B
  shifts both windows, each by its own output's width plus the spacing;
- `D-SWIPE-RTL` (P-IN-02): in a Hebrew session with four fixed
  workspaces, three fingers moving right hold A's window shifted right
  and switch to the next workspace, and fingers moving left come back;
  the overview's cards and thumbnails run right to left and a held swipe
  moves them right; three fingers up settle on the app grid, whose row of
  four workspace cards runs right to left, and down come back to the
  window picker;
- `D-SCALE-MIXED` (P-SY-03): a GNOME `monitors.xml` gives A a fractional
  scale and B scale 2 in the smallest mode Mutter allows both in; a GTK
  window Alt-dragged to span them gets B's scale over
  `wp_fractional_scale` when it overlaps B most and A's when it overlaps
  A most, and its pointer events carry the compositor's logical pointer
  position each time;
- `D-SCREENSHOT-KEYS-MULTI` (P-SY-10): with A at scale 1 and B at scale
  2, a marker client painted magenta on B and the pointer on B, Print and
  C (Screen) map one `tuna-screenshot-ui` layer over each monitor; Enter
  saves A (GNOME 51 checks the primary's screen selector, not the
  pointer's monitor); Right twice (no wrap-around) then Enter saves B
  alone at its physical mode size with the marker in it; the next opening
  keeps B; Left then Escape saves nothing, and the next Enter saves A.
  Captures land in the leg's `pictures/` (`XDG_PICTURES_DIR`) and are
  kept as `shot-<step>.png`. Its unit tests reject the old single-overlay
  shapes: one overlay over either monitor only, and a Screen capture that
  is the primary's frame whatever Right selected, B in logical pixels, or
  the whole desktop.
- `D-MAGNIFIER-MULTI` (P-A11Y-03): on the same layout, with the screen
  magnifier full-screen at factor 2 and the pointer tracked centred, the
  compositor state has one zoom region per connector, each over that
  output's own physical pixels: the pointer's output is centred on the
  pointer, the other on the point of its own nearest the pointer. A capture
  of each output through the screenshot UI must show the magenta marker
  within 4 px of the rectangle worked out from its window, the output's
  offset and scale and the region, and no marker pixel on the other output;
  first with the window and pointer on B, then on A, then with the
  magnifier off again. Its unit tests reject one region spanning both
  outputs, an unmagnified capture, the other output's scale and marker
  pixels on the other output. It reads per-output captures and compositor
  state, not scanout pixels or physical panels;
- `D-LID-DOCKED` (P-SY-02): with A as the built-in panel
  (`TUNA_PROOF_BUILTIN_CONNECTOR`) and a uinput lid switch, closing the
  lid turns A's CRTC off in the kernel and leaves B alone at the origin
  as the primary; opening it relights A with B to its right again, as
  Mutter does on `lid-is-closed`. The leg holds a root logind
  `handle-lid-switch` block inhibitor first (always honoured, unlike
  `LidSwitchIgnoreInhibited`'s high-level locks) and refuses to close the
  lid unless logind lists it, so the runner is never suspended.
- `D-A11Y-DWELL-OUTPUT` (P-A11Y-07): with hover click on, resting the
  pointer on A and then on B maps the pie timer on that output, centred on
  the pointer, and makes one click each time; in gesture mode the cursor
  drawn on B is the crosshair while the direction is read, and a gesture
  that never moves clicks nothing.

On a kernel without vkms configfs the leg fails with the running kernel
named; `scripts/tuna-drm-smoke` alone still runs there.

The leg points the kernel's core pattern at a private directory for its
run and restores it after. A process that dies by signal (the shell
restarting with no Rust panic, say) leaves
`backtrace-<pid>-<executable>.txt` in the leg's artifacts: gdb's
backtrace of every thread, the crashing one also printed in the job log.
The cores themselves are deleted.

Private colord startup failures in `D-COLORD` retain `colord-startup.txt`:
the intended user/group, private bus and binary identity, boundary markers
before namespace creation, tmpfs mount, privilege drop and daemon exec, the
actual mounted store ownership/mode, and wrapper/supervisor/child PIDs.
When the wrapper has exited (its world-readable `/proc` entry is gone or a
zombie; never an unprivileged `kill -0`, which a live root-owned sudo wrapper
answers with EPERM), the harness waits once and retains its exact shell
status separately from the supervisor's observed child status. A status
above 128 includes a possible signal mapping, not an assertion of cause.
Otherwise readiness still fails at the unchanged 30-second deadline, after
writing the same receipt.
`colord.log` contains only the daemon's original stdout/stderr;
`colord-launch.log` contains launcher errors. Failure receipts also include
bounded raw kernel journal/ring-buffer output with reader statuses (including
permission/unavailability errors). These records do not diagnose an OOM or
authentication failure by themselves; ring-buffer output can predate startup.
The real private-bus readiness assertion remains mandatory, without restart,
store permission changes or an authentication bypass.

The startup boundary regression tests use fake sudo/unshare/mount/setpriv
and daemon commands, not a real privileged mount:
`python3 -m unittest discover -s scripts/tests -p test_colord_startup.py`.

## gtk-office-suite qualification lane

[#1757](https://github.com/tuna-os/tuna-desktop/issues/1757) extends the
Core matrix ([#397](https://github.com/tuna-os/tuna-desktop/issues/397)) with
one cross-repo journey that also feeds gtk-office-suite#1209: preinstall on a
fresh image, open docx/xlsx/pptx from Files (thumbnail, correct app, no
default-app prompt loop), edit and save through the portal, Overview search,
Lifafa/Mandelbrot notifications, and the Decks/Mandelbrot screen-share leg.
`scripts/tuna-office-suite-lane --results FILE [--require-all]` validates a
driver's per-leg results and prints the table to cite from both issues; a leg
with no result is `not-run`, never `pass`
(`python3 scripts/tests/test_office_suite_lane.py`).

**Not yet qualified.** The driver that runs the real GTK apps (reusing the
session-restore harness, #1631–#1634) is not written, and it depends on a
beta.4+ image, the FlatPark search-provider/thumbnailer files, and #1636
(ScreenCast v5) for the screen-share leg. This change adds the leg contract
and reporting only; no leg has run. The script exits 2 on malformed input and
1 when no leg has a result. CI wiring (a proof-lane assertion in
`.github/workflows/ci.yml` and a `scripts/ci-select-lanes` route) is still
owed and needs a change a worker cannot make; until then this unit test is
not run by CI.

The Overview search leg has its own VM journey: the report-only
`marlin-vm-suite-search` leg types the title of a real document into the
overview and opens it from the section of the FlatPark build of Letters, Tables
or Decks ([vm-lifecycle](vm-lifecycle.md#report-only-flatpark-suite-search),
#1756). It first ran in
[run 51395463699](https://github.com/tuna-os/tuna-desktop/actions/runs/51395463699),
where no provider was started: the journey lacked the opt-in that Flatpak's
`DefaultDisabled` requires, which it now makes. **A passing run is still owed.**
It runs on schedule and dispatch only, cannot fail `marlin-vm`, and is not a
ledger input. Its logic is tested without a guest by
`python3 scripts/tests/test_vm_suite_search.py`.

## GNOME Core applications: installed-image evidence

`tuna-app-content` qualifies nested Chromium content, not the 28 Core
applications in [#397](https://github.com/tuna-os/tuna-desktop/issues/397).
The [2026-11-01 native Corral receipt](https://github.com/tuna-os/tuna-desktop/issues/397#issuecomment-6551467493)
records real installed-app operations on the owned `karnataka` KVM VM
`tuna-q-coreapps-native`. **No whole-app row is qualified by that partial run.**
Untested applications are not reported broken.

The published base was
`marlin@sha256:5ccc023cc73296d5e4d17cfbe38526935a405abcfb0095aad43b3a28bff182e6`,
with the original `tuna-desktop 1.0.0beta.2-2` package/source
`1e6ce28f4d5dfd7918ac7340bd93454a9fcc211c`. The explicit, local-only
app-installation fixture has image digest
`sha256:2a10d804cba17cc8fd7ef6a2bff7360adfc0f5821285632c1601e104fbf1ccfe`.
It installs normal Arch packages against the image's own sync databases,
preserves every originally shipped package/version and Tuna/GDM payload
hash, and does not add these applications to the shipping image.

All entries below are **native Arch packages**, identified by their actual
installed desktop-entry IDs. No Flatpak application installation is claimed.
The operation column is deliberately narrower than whole-app acceptance:

| Core application / application ID | Installed package and version | Actual bounded operation receipt |
|---|---|---|
| Audio Player — `org.gnome.Decibels` | `decibels 49.6.1-1` | Not exercised |
| Calculator — `org.gnome.Calculator` | `gnome-calculator 51.1-1` | Keyboard arithmetic, focused result and actual clipboard; different-result control |
| Calendar — `org.gnome.Calendar` | `gnome-calendar 51.0-1` | Real Cancel/Save; exact event UID, summary and dates in local EDS data |
| Camera — `org.gnome.Snapshot` | `snapshot 51.0-1` | Real camera-portal denial and denied consumer state; capture not exercised |
| Characters — `org.gnome.Characters` | `gnome-characters 51.0-1` | Not exercised |
| Clocks — `org.gnome.clocks` | `gnome-clocks 51.0-2` | Not exercised |
| Connections — `org.gnome.Connections` | `gnome-connections 51.0-1` | Not exercised; no remote-endpoint claim |
| Console — `org.gnome.Console` | `gnome-console 51.0-1` | Real shell pipeline/file bytes and inter-app clipboard paste |
| Contacts — `org.gnome.Contacts` | `gnome-contacts 51.0-1` | Actual local-book setup, Cancel/Add/Edit/Done; genuine EDS vCard payload |
| Disk Usage Analyzer — `org.gnome.baobab` | `baobab 50.0-1` | Not exercised |
| Disks — `org.gnome.DiskUtility` | `gnome-disk-utility 46.1-3` | Not exercised; disposable virtual disk is a fixture, not an operation pass |
| Document Scanner — `org.gnome.SimpleScan` | `simple-scan 50.0-1` | Not exercised; no scanner hardware claim |
| Document Viewer — `org.gnome.Papers` | `papers 51.1-1` | Actual PDF rendering, zoom and focused text selection/copy |
| Files — `org.gnome.Nautilus` | `nautilus 51.1-1` | Create/copy/rename/move/Trash/Undo with actual bytes, Trash origin and unchanged control |
| Fonts — `org.gnome.font-viewer` | `gnome-font-viewer 50.0-1` | Real external-font preview/install; installed bytes and changed fontconfig match |
| Help — `org.gnome.Yelp` | `yelp 49.2-1` | Not exercised; real `gnome-user-docs 51.0-1` content installed |
| Image Viewer — `org.gnome.Loupe` | `loupe 51.1-1` | Known image rendered; actual file-reference clipboard MIME/path observed |
| Logs — `org.gnome.Logs` | `gnome-logs 50.0-1` | Not exercised |
| Maps — `org.gnome.Maps` | `gnome-maps 51.2-1` | Not exercised; no Geoclue/location-service claim |
| Music — `org.gnome.Music` | `gnome-music 1:50.0-1` | Not exercised |
| Settings — `org.gnome.Settings` | `gnome-control-center 51.1-1` | Desktop launch/search only; no changed-control acceptance |
| Software — `org.gnome.Software` | `gnome-software 51.1-1` | Actual Flathub catalog and denied/cancelled system install; positive transaction not exercised |
| System Monitor — `org.gnome.SystemMonitor` | `gnome-system-monitor 51.1-1` | Not exercised |
| Text Editor — `org.gnome.TextEditor` | `gnome-text-editor 51.0-1` | Real picker cancel/grant, content edit, clipboard paste and Save As byte roundtrip |
| Tour — `org.gnome.Tour` | `gnome-tour 50.0-1` | Not exercised |
| Video Player — `org.gnome.Showtime` | `showtime 50.0-1` | Not exercised |
| Weather — `org.gnome.Weather` | `gnome-weather 50.0-1` | Not exercised; no weather-service claim |
| Web — `org.gnome.Epiphany` | `epiphany 51.2-1` | Not exercised |

The retained local archive is
`/home/ubuntu/dev/tuna-coreapps-397-20261101-partial.tar.gz`, SHA256
`3fdb26509936ebcd6cf91318aedcc150fb3d906ea5dffa76e4d1268620f89283`.
It includes numbered command/exit/output receipts, full-resolution frames,
the native inventory, actual payload controls and the original fixture-build
log. The issue comment gives exact package/archive/ELF/disk identities and
receipt numbers. This is private Corral evidence, not a trusted CI artifact
or final shipped-image certification.

Failed observations remain failures: an invalid QMP display-console selector
crashed the owned emulator; initially coalesced pointer motion/press was not
a reliable click; a requested image-clipboard MIME was not offered; and PDF
copy before focusing the document retained the previous clipboard. Corrected
input and actual consumer data distinguish those fixture/interaction outcomes
from application defects. No Contacts defect was inferred after correctly
positioned input selected its real address book. A normal user font install
resolved missing CJK glyph coverage without changing the default image.

Remaining #397 acceptance includes the unexercised principal operations,
per-app linguistic IME, applicable handlers/portal grants, scaling, settings
persistence, service-owner/negative/restart controls, complete lock/restart
recovery, and a rerun against the qualified final package/image. Camera and
scanner physical behavior remains separate from explicitly named emulation.
The run stopped when `karnataka` SSH/SFTP/legacy-SCP transport became
unreachable; final beta3 qualification inputs had not been supplied.
No timeout, lock policy, host capacity setting or qualification floor was
relaxed.

The recovered current-build producer payload lives in
`scripts/lib/core_apps.py` and the typed installed observers under
`packaging/marlin/vm-lane/core-apps/`. It uses the existing native
QMP/QGA/GDM lifecycle, not a second VM producer. Its explicit CI-only
`CORE_APPS=1` image installs the 28 original distro applications and retains
the installed package delta. The UID 1000 account's `wheel` membership comes
from the ordinary fixture layer (`useradd -G wheel`, shared with the native
automatic-timezone row); the Core layer requires that baseline, records both
group sets and that it changed none, and does not install authorization rules
or replace stock polkit/consent. The two ordinary lifecycle rows use that
same account.

The private `TUNA_COMPOSITOR_STATE` opt-in additionally exposes per-live-binding
**server emission**, not application-consumption, counters at the actual
`WlSurface::key` → `WlKeyboard.key` send path. The default does not count keys,
allocate observer storage, or take observer snapshots. Evidence joins actual
kernel-accepted or D-Bus-admitted original PID/UID with a live process pin,
generational connection/resource identity, native window, and seat focus to
the original installed process. Mutter ServiceChannel sockets are created
by the compositor and passed to the admitted application; their raw
`SO_PEERCRED` identifies the socket-pair creator, not the application.
Both window and focus observer records therefore use the original pinned
caller credentials already retained at connection admission. Missing
credentials, missing UID/pin, and exited peers are unevaluable; there is no
fallback to the compositor PID or a later numeric-PID lookup. Every app requires a fresh
prelock positive delta, unchanged counters during locked negative input and
unlock, and another fresh postunlock positive delta. Missing, recreated,
retired, late-enabled or overflowing bindings are unevaluable, never zero
passes. Independent application text/payload, frames, service outcomes,
100%/150% scaling and restart persistence remain separate requirements.
IME evidence is physical `nihao`/Space through installed libpinyin with visible
preedit in the original packaged app, its exact commit and clipboard readback;
a helper or file chooser cannot qualify the app's editable interface.

This source payload is not a 28-app receipt. The fixture uses genuine packaged
production Radicale inside the existing guest for authenticated CalDAV and
CardDAV, original Calendar/Contacts UI and EDS consumption, independent DAV
payload readback, wrong-password denial, and service/frontend persistence.
Its owned loopback service is not an HTTP echo, host listener or shipping
service. Software requires genuine signed previous/current Flathub objects
for install/update/remove; maps, forecasts and reverse geocoding require
their real providers. GeoClue's named New York static source is emulated
input, not GPS.

Normal image construction runs the packaged `tuna-geoclue-agent-policy`
helper, which verifies the pristine packaged vendor main configuration and
adds the real `tuna-shell` ID to its complete vendor agent list in an early
fragment. It preserves later administrator overrides and refuses a modified
administrator main configuration or a later policy that excludes Tuna.
GeoClue's [whitelist replacement semantics](https://man.archlinux.org/man/geoclue.5.en.txt)
require retaining that full list, not replacing it with only Tuna. The helper
does not change application grants, vendor main bytes, or any live session.
The qualification fixture only reads effective admission; it never spoofs
`gnome-shell` or adds `allowed=true` for Maps/Weather. The actual shell logs
successful `AddAgent` completion; absent errors alone do not prove acceptance.
Automatic timezone
requires the original active packaged `gsd-datetime` PID/UID and passive real
service traffic through timedated, `/etc/localtime` and the panel, including
both disabled controls and restoration. Absent inputs fail the full run;
source coverage, counter tests and the old nine-operation archive cannot
close #397 or #359.

The [native Core job in CI run 41464650830](https://github.com/tuna-os/tuna-desktop/actions/runs/41464650830/job/125362607498)
failed at `desktop.discover` (`guest.py:142`) before completing the matrix.
Its retained `native-core-apps` artifact `13156997730`,
`core-apps/00025-normal-launch-org.gnome.Nautilus.json`, records Nautilus
window 2 with `client_pid=1935`; `session-owner.json` identifies PID 1935 as
the original compositor. This exposed the observer's use of socket-pair
creator credentials on the service connection. The correction preserves
the strict app bus/PID/UID join and actual server-emission requirements.
Socket regression controls cover the separate live admitted process,
expired pins, and absent original credentials/pin/UID, but do not qualify
Nautilus or any of the 28 applications. A fresh source-bound native Core
matrix on the installed app/service/reference-GDM path is still required;
the failed run is not a pass and must not be retried merely for green.

The [native Core job in CI run 42395487640](https://github.com/tuna-os/tuna-desktop/actions/runs/42395487640/job/128507853672)
completed Fonts, Calculator and Image Viewer and failed in Document Viewer at
`picker-actual-content-cell`. Its `native-core-apps` artifact shows the host
driver's fault, not the product's or the chooser filter's. The Files location
entry is a `GtkEntryCompletion`: typing `<fixture>/` pops the directory's
children up in a list below the entry, that list selects the row under the
pointer, and Return with a selected row puts the row into the entry instead
of activating it. In `core-apps/00728-guest-desktop-tree.json` the picker
window is at `[195, 141, 890, 550]`, the list at `[275, 59, 426, 176]` inside
it, and the compositor's `pointer_position` is `[797.6, 253.3]`, where the
previous chooser's file cell had been clicked. After Return
(`00733-guest-desktop-tree.json`) the list is gone, the entry is still focused
and reads `<fixture>/web/`, and the view still shows Papers' empty start
folder. The first Image Viewer chooser (`00453`, pointer at `[617.5, 419.5]`,
outside the list) navigated; its later choosers (`00480`, `00679`) took the
same `web/` row and passed only because Files had reopened in the fixture
directory. `Desktop.enter_location` now rests the real pointer on the entry,
counts exact reads only while the compositor reports it there, and requires
Return to close the entry; the Disks journey uses the same helper.
`scripts/tests/test_core_apps_desktop.py` replays that geometry. The host
driver and guest observer unit tests (`scripts/tests/test_core_apps_*.py`,
`test_vm_native_await.py`, `test_geoclue_agent_policy.py`) run in the CI
`check` job; they do not qualify any application.

That run also measured the budget: 10 min 46 s of setup, 68 s to a logged-in
session, then 139 s, 86 s and 173 s for the three completed applications.
At that pace 28 applications need about 63 minutes, more than the 60-minute
job allows after setup, so a single boot could not pass even with every
application working. The consumer now runs as five parallel boots of one
admitted image, split by domain, and a join job recomputes completeness from
their receipts before `V-CORE-APPS` is written
([Required native Core applications](vm-lifecycle.md#required-native-core-applications)).
The partition, the per-leg share and the join verdict are covered by
`scripts/tests/test_core_apps_legs.py`, and selection by
`scripts/lib/ci-select-lanes-tests.py`. The split has run in CI, but only the
`basic` leg has passed ([#1881](https://github.com/tuna-os/tuna-desktop/issues/1881)).

Connections' clipboard is checked from local to remote only: the URI copied
from its own entry must reach the VNC server's clipboard, which Connections
forwards from its local clipboard (`vnc-connection.vala`
`on_owner_change_cb` → `client_cut_text`). Copying remote text to the local
clipboard is an upstream GNOME 51 gap, not a Tuna one. gtk-vnc 1.6.0
negotiates the extended clipboard and, with clipboard sync off by default,
drops inbound text in `vncdisplay.c` `on_clipboard_text_received`, while
Connections 51 listens only to `vnc-server-cut-text`. The system leg
therefore claims no remote → local copy, and it does not assert that the
local clipboard stays unchanged, which would pin the upstream bug
(parity-ledger row P-SY-15).

Calendar, already running when Files opens the exported `.ics` in it,
shows its import dialog in its existing window and stays unfocused behind
Files, as on GNOME 51. Files passes a valid activation token, but
`gcal_application_open` calls `g_application_activate`, and since GLib
2.85.2 (commit 1bb48a76) that runs `before_emit` with the instance's own
platform data, which resets GTK's startup id. Calendar then presents with
a token it mints while unfocused, which Mutter and Tuna refuse
(`meta-wayland-activation.c` `token_can_activate`): the window demands
attention and the shell posts "“<window title>” is ready" under
"Calendar" (`windowAttentionHandler.js`). The data leg asserts that focus
stayed on Files while the compositor state flags Calendar's window
(`windows[].demands_attention`), moves the pointer onto the banner as it
shows (it holds the banner past its four seconds), reads the title and
body from the shell's accessibility tree, clicks the banner, and requires
Calendar's window to take focus, its flag to clear and the notification to
go before it cancels the import dialog (parity-ledger row P-WM-13).

Software opens its `.flatpakref` fixture explicitly, not through the
session's default handler. The Marlin image configures
`io.github.kolunmi.Bazaar` as the default for `application/vnd.flatpak.ref`,
a TunaOS image choice outside this repository, and Bazaar is not the app
under test. The system leg records the default three ways (GIO's default for
the file, `xdg-mime query default application/vnd.flatpak.ref`, and the
`mimeapps.list` entry that configures it, by the XDG MIME Applications
lookup order) and requires them to agree: the claim is that Tuna honours the
image's configured default, not that Software is the default. It then opens
the file with GNOME Software's own `.flatpakref` entry,
`gnome-software-local-file-flatpak.desktop`
(`Exec=gnome-software --local-filename %f`), via `gio launch`;
`gs-application.c` hands `--local-filename` to the running Software's
`filename` action, whose details page the install/remove journey
continues from.

Software offers no updates on the Marlin image. The image sets
`org.gnome.software allow-updates=false` and locks the key in dconf, which
leaves updates to the image's own updater. GNOME Software binds its Updates
page's visibility to that setting (`gs-shell.c` `gs_shell_setup`), and the
updates page and update monitor refuse to check (`gs-updates-page.c`,
`gs-update-monitor.c`). The system leg records the setting, its schema
override and its lock, and with gitg rolled back to its previous commit it
requires that Software shows no Updates page and leaves the outdated app
alone. If an image allows updates, the leg updates gitg from that app's own
row on the Updates page instead.

Calendar and Contacts are restarted after the EDS outage before the
delete step. Neither reconnects to a restarted EDS factory. Calendar
connects each calendar's `ECalClient` once (`gcal-calendar.c`
`gcal_calendar_initable_init`), folks connects each address book's
`E.BookClient` once (`edsf-persona-store.vala` `prepare`), and neither
handles `backend-died`. Until restarted, Calendar shows the recovered
calendar read-only, with its event popover offering "View Additional
Details" (`gcal-event-popover.c`).

Maps opens the searched place at the viewport's maximum zoom, 18: libshumate
raises the vector source's limit to at least 18 (`shumate-vector-renderer.c`)
and Maps disables zoom-in there (`mainWindow.js`
`_updateZoomButtonsSensitivity`). The web leg therefore requires the Zoom In
control to be insensitive, then checks that Ctrl+minus and Ctrl+= each store
the expected zoom level.

Maps' place view keeps a spinner instead of its title and Share Location
until the public Overpass server answers for the chosen OSM object
(`placeView.js` → `overpass.js` `populatePlace`). Maps waits as long as its
query allows, `[timeout:180]`, with no client timeout, and populates the
view on any answer. Run 46251591807 still showed the spinner at 30 s, and
the server took 33–51 s for that same query in the hour after, so the web
leg waits for the place view with the 180-second budget that
`scripts/lib/vm_native_desktop.py` reserves for waits an app itself makes on
a public service. Maps stores the place once populated
(`placeStore.addPlace`), so the Weather handoff's later view of it does not
query Overpass again.

Calendar's restart ends its process with Calendar's own `--quit`. D-Bus
activation starts it as `gnome-calendar --gapplication-service`, and as a
service it stays 3 minutes after its last window
(`gcal-application.c`: inactivity timeout `3 * 60 * 1000`); Ctrl+Q only
destroys the window (`gcal_application_quit`). Run 46251591807 saw the
process outlive the 30-second departure wait, so a relaunch would have
reused it. After Ctrl+Q has closed the window, the data leg runs
`gnome-calendar --quit`, which the running instance handles by quitting
(`gcal_application_command_line`), and the new process must differ from the
original.

Software's restart ends its process the same way, with Software's own
`--quit`. Its desktop entry is `DBusActivatable`, so a launch from the
shell starts `gnome-software --gapplication-service`, and for a service
the quit action (Ctrl+Q) only hides the window (`gs-application.c`
`quit_activated`); run 46285973263 saw the process stay. After Ctrl+Q has
hidden the window, the system leg runs `gnome-software --quit`, which the
running instance handles with its `shutdown` action (job manager shutdown,
then quit), and the new process must differ from the original.

Calendar's editor deletes through its Delete Event row, an `AdwButtonRow`
at the bottom of the editor's scrolled page
(`gcal-event-editor-dialog.blp`). The data leg scrolls it into view with
the wheel and clicks it, as a user does; an accessible press of the row
failed in run 46285973263, and it lay below the pane's visible part. For an
event without recurrence the editor closes with no confirmation and the
event leaves EDS when the "Event deleted" toast times out
(`gcal-window.c`), so the pointer then moves off the toast, which pauses
its timeout while hovered (`adw-toast-widget.ui`).

Weather's GeoClue fix is not the fixture's exact point. Weather asks for
city accuracy (`RequestedAccuracyLevel` 4), and GeoClue then serves the
static source's scrambled copy: latitude moved by up to 3 km, longitude
kept, `Accuracy` widened by the same range
(`gclue_location_source_set_location`). The web leg requires the fixture's
longitude and a latitude within the fix's own reported accuracy; exact
clients such as Maps get the fixture itself.

Showtime's resume checkpoint is brought to between 1:00 and 2:00 of the
3:00 fixture with its own seek buttons before the restart, since playback
runs on through the earlier crosscut phases: run 46285973263 paused at
2:53, and the restarted window reached the end of the video during its
probe.


## Marlin VM lane

The `marlin-vm` job (#68) boots the real TunaOS Marlin image with Tuna Desktop
installed and checks that the display manager logs into the Tuna Desktop
hardware session. A CI-only guest service probes the calendar and portal
on the test user bus; the runner reads the serial log and takes QMP
screendumps from outside.

The paired native GNOME/Tuna reference consumers separately bind the original
compositor's open DRM character devices to their actual PCI ancestor and QMP
topology. The graphics driver's name comes from the read-only kernel
`DRM_IOCTL_VERSION` query on that same character device, not from its sysfs
parent's `driver` link: the latter can correctly name the `virtio-pci` bus
driver rather than the DRM `virtio_gpu` driver. Missing, changed, non-DRM or
malformed device observations fail admission; the required virtio GPU,
connected output and preserved PCI checks remain unchanged.

1. It builds `packaging/marlin/Containerfile` (Marlin GNOME 51 plus the
   Tuna Desktop Arch package from `arch-package`) with rootful podman. On top of
   that it builds the CI-only layer `packaging/marlin/vm-lane/Containerfile`.
   This layer adds a `tuna-test` user and turns on GDM automatic login
   into "Tuna Desktop (preview)". It also sends the kernel console and the
   journal to `ttyS0`. The shipped image does not get these changes.
2. It runs `bootc install to-disk --via-loopback --generic-image` from
   that image to write a 20 GB raw disk.
3. `scripts/tuna-vm-lane --disk disk.raw --out vm-lane-artifacts --boots 5` boots
   the disk in QEMU/KVM with OVMF firmware and virtio-vga at 1280x800.
   It writes these assertions to `assertions.txt`:

| ID | What it asserts |
|---|---|
| `V-DRM` | The serial journal has `tuna-compositor: drm: output ...`, so the compositor lit an output on the DRM/KMS backend |
| `V-SHELL` | `tuna-shell-gtk: keybindings:` appears and shell supervision never logs `BudgetExhausted` |
| `V-PANEL` | The session opens on the overview, where the panel is transparent. After Escape, a screendump shows a pure black strip at y=5 across at least 90 percent of the width (the top panel) over a desktop that is not one flat color |
| `V-NOPANIC` | No `panicked` anywhere in the serial log |
| `V-WAYLAND-0` | The login session's compositor listens on `wayland-0` and hands its shell `WAYLAND_DISPLAY=wayland-0`, as GNOME's login session does, so libwayland clients with no `WAYLAND_DISPLAY` reach it (source-built image only; published packages before it used `tuna-nested-<pid>`) |
| `V-NO-UPDATER` | The test layer's masked updaters (uupd and its timer, bootc's and podman's auto-updaters) never started, uupd's failure notifier never ran, only vetted timers armed or fired, and the serial journal shows no updater or update notification, so no gate depends on the time of day ([vm-lifecycle.md](vm-lifecycle.md#no-updater-during-the-lane)) |

The lane retains plymouth and makes five pristine snapshot boots. Tuna Desktop
explicitly registers its ready session and display with GDM instead of
relying on GDM's delayed fallback. Every boot must retain DRM ownership
and show the panel. Earlier tests disabled plymouth after a greeter stole
DRM master about ten seconds after autologin; the repeated gate now tests
that startup path directly.

Additional gates are `V-GDM` (explicit registration, no session pause),
`V-CALENDAR` (CalendarServer responds), `V-PORTAL` (portal Settings responds),
`V-PORTAL-SCREENSHOT` and `V-PORTAL-SCREENCAST` (the portal frontend exports
both interfaces, so `tuna-portals.conf` routes them to a working backend),
`V-LOCK` (the final tour observes unlocked → locked → unlocked), and
`V-REPEAT` (all five boots pass). Earlier boots keep their own artifacts
under `repeat-NN/`; `repeat-manifest.json` records every boot, while the
root `assertions.txt` aggregates results for the parity ledger.

The installed strip gate validates both PNG and PPM pixels against the same
owned window geometry. A transient obstruction or an unpresented frame may
retry for at most 10 seconds, within the existing 120-second strip deadline.
The first rejected image pair is retained as `*-not-ready.{png,ppm}`; the
receipt records capture attempts. Window identity/geometry drift, malformed
images and QMP failures remain terminal. A retry never qualifies pixels from
the rejected frame or claims presentation latency.

The separate `marlin-vm-integration` matrix leg runs in parallel with those
five boots. It builds the same ordinary fixture image from the run's own
package, runs the [fresh-account journey](vm-lifecycle.md#record-free-fresh-accounts-tunaos4092)
into `vm-lane-artifacts/fresh-accounts/`, then boots its disk once more with
`scripts/tuna-vm-lane --app-integration` into
`vm-lane-artifacts/app-integration/`. That boot gives virtio-vga a second,
initially disconnected scanout (`max_outputs=2`) and exposes QEMU's D-Bus
display (`-display dbus`) on a private bus, so the lane can plug, resize and
unplug the second head with `org.qemu.Display1.Console.SetUIInfo`, which is
real DRM connector hotplug in the guest. Guest fixtures
(`packaging/marlin/vm-lane/tuna-vm-picker`, `tuna-vm-introspect-watch`,
`tuna-vm-sandbox-client`, `tuna-vm-shortcuts-client` and
`tuna-vm-documents-client` packaged as the Flatpaks `org.tuna.VmSandbox`,
`org.tuna.VmSandboxHost`, `org.tuna.VmShortcuts` and `org.tuna.VmDocuments` in a local
repository, and the root probe `tuna-vm-app-integration`, reached
through `tuna-vm-lifecycle app-*`) only launch clients and read state; every
click and key is QEMU input.

| ID | What it asserts |
|---|---|
| `V-XWAYLAND` | Runs first. No Xwayland process and no X11 readiness before any X11 client, with the X display already reserved; a `GDK_BACKEND=x11` GTK 4 app (the picker's X11 caller, unarmed) then starts Xwayland on demand, the session's systemd user environment publishes the reserved `DISPLAY`, and its X11 window maps, takes focus and receives a real key and click (`app-integration/xwayland.json`) |
| `V-X11-RESIZE` | With one X11 (`GDK_BACKEND=x11`) and one native Wayland GTK 4 app (`tuna-vm-app-integration --x11-app`; this row and the next three): a real Super+middle-button drag by 80x60 from the X11 window's lower right third grows the window by that much with its origin unchanged, the client is allocated exactly that size, and the framebuffer shows the client's colour in the new corner (`app-integration/x11-apps.json`) |
| `V-X11-DIALOG` | A real key opens the X11 app's own dialog: a transient child of its window, focused, stacked above it and horizontally centred on it; a real key reaches the dialog and not the parent; Escape closes it and focus returns to the parent. Blocking the parent of an X11 modal dialog is GTK's work here, not the compositor's, and is not asserted |
| `V-X11-CLIPBOARD` | Real `c`, Alt+Tab and `v`: the text the X11 app copies pastes in the Wayland app, and the Wayland app's in the X11 app |
| `V-X11-CAPTURE` | Real Alt+Print saves one picture in `Pictures/Screenshots`, of exactly the X11 window's size and showing its colour at the centre and near all four corners |
| `V-PICKER` | For an X11 (`GDK_BACKEND=x11`) and a native Wayland GTK 4 caller, each opening the installed GNOME FileChooser portal (Nautilus) through its own parent handle: the caller is allocated its requested 1100x700 (the X11 caller, with no title bar of its own, is framed by `tuna-x11-frames` and its managed rectangle is that size grown by the frame's `_NET_FRAME_EXTENTS`); for OpenFile and SaveFile, cancel (Escape) and accept (type-ahead and Enter), the dialog maps as the focused transient child of the caller, horizontally centred on it; a click on the exposed parent is blocked; the portal answers 1 with no URI or 0 with the chosen file (SaveFile's file is then written by the caller); focus returns to the caller and a real key and click reach it; an unrelated bystander app receives nothing |
| `V-PICKER-LOCKED` | For the same X11 and native Wayland callers, with the Nautilus OpenFile and then SaveFile dialog open as the focused modal child, the owner's `loginctl lock-session` locks the session; a real pointer click on the exposed parent and a real key reach neither the caller nor answer the picker; the framebuffer shows the caller's solid colour before the lock and nowhere in its rectangle while locked; a real Alt+Print saves no picture; after `loginctl unlock-session` the same dialog is still the only focused modal child of the caller, Escape answers 1 with no URI, focus returns to the caller and a real key and click reach it (`app-integration/picker-locked-*.json`). The published-image journey remains under #404 |
| `V-INTROSPECT-SCREEN` | A session-bus client subscribed to Introspect `PropertiesChanged` sees `ScreenSize` equal the union of Mutter `GetCurrentState` logical monitors initially (1280x800), after hotplugging a 1024x768 second head, after rotating it 90° through `ApplyMonitorsConfig`, and after unplugging it, with no notification that repeats an unchanged size |
| `V-MULTI-OUTPUT` | During V-INTROSPECT-SCREEN's hotplug: with two outputs the compositor's snapshot shows GNOME 51's one top bar across the primary output and none on the new one (GNOME's `layout.js` keeps `panelBox` on the primary monitor); a GTK window fullscreened on the new output's connector (`tuna-vm-desktop-gates --window placed`) fills it; after the unplug it survives on the remaining output, still fullscreen as in Mutter, so the top bar is hidden while it covers that output (`layout.js` hides `panelBox` while its monitor is in fullscreen) (`app-integration/multi-output.json`) |
| `V-INTROSPECT-SANDBOX` | After installing the local Flatpak, xdg-desktop-portal-gnome's `Background.GetAppState` omits an unsandboxed client claiming the app ID `org.tuna.VmSandbox`, reports the Flatpak-sandboxed one as running or active, and drops it after it exits |
| `V-INTROSPECT-TRANSIENT` | Two local Flatpaks: `org.tuna.VmSandboxHost` exports its window through xdg-foreign and `org.tuna.VmSandbox` maps only a dialog on it. xdg-desktop-portal-gnome's `Background.GetAppState` lists the host and not the dialog's app; it adds the app while that also has a standalone window, drops it again when that window closes, and lists it alone once the host exits and the dialog has no parent. Closing the standalone window happens inside `loginctl lock-session`, because the backend asks Introspect again only when the running apps change: `GetAppState` must then fail with `org.freedesktop.portal.Error.Failed`, and answer again after unlocking. Unlocked and locked, the session user's ordinary `gdbus` must get `AccessDenied` for `GetRunningApplications` and `GetWindows` on both `org.gnome.Shell` and `org.gnome.Shell.Introspect` (`app-integration/introspect-transient.json`). Source-built image only; Snap confinement is not covered, and picking a window in the portal's dialog is `V-INTROSPECT-PICK`'s |
| `V-INTROSPECT-PICK` | A small client running as the session user (`tuna-vm-app-integration --screencast-app`) asks the installed `org.freedesktop.portal.ScreenCast` for one window (`types` 2, `multiple` false). Three windows of different titles and sizes are mapped: `org.tuna.VmSandboxHost`'s, the `org.tuna.VmSandbox` dialog on it, and an ordinary GTK 4 app's. The GNOME share dialog, read through AT-SPI, must offer all three each time: it takes its rows from Introspect `GetWindows`, where a transient dialog is listed although it makes no app run. Escape must answer nonzero with no stream. Choosing the transient dialog's row and then Share, with real Tab, arrow and Enter keys, must answer 0 with exactly one stream, of `source_type` 2 and of that window's size in the compositor's scene. Once that window is closed, a new share dialog must offer the other two and not it. Evidence: `app-integration/introspect-pick.json` and `introspect-pick-*.png`. Source-built image only; the stream's size is checked, not its pixels, and Snap confinement is not covered |
| `V-SERVICE-BOUNDARY` | On the installed Marlin image, the session user's ordinary app (`tuna-vm-service-boundary`, never the compositor or a portal) must be denied eight controls with `AccessDenied`: `ServiceChannel.OpenWaylandServiceConnection` roles 1-3, Introspect `GetWindows`, ScreenCast and RemoteDesktop `CreateSession`, Screenshot and Screencast. Service types 0 and 4 and a 1025-byte `window-tag` must return `InvalidArgs`; two ordinary tagged displays, a 1024-byte tag and a tag of the wrong type must complete a real `wl_display.sync`. It then opens ordinary connections until `LimitsExceeded` (the bound of 32 is shared by the session, so it records how many opened), closes one and must get a working connection in its place within 10 s. It requests the forged names `org.freedesktop.impl.portal.desktop.gnome`, `org.gnome.Settings.GlobalShortcutsProvider` and `org.gnome.Nautilus`, records each as acquired/queued/already-owned/refused, and re-runs all eight controls while holding any name it did get; a name it did not get is reported as unmeasured, not as a pass. Finally the lane locks the session with `loginctl lock-session`, re-runs the eight controls, checks the session is still locked and unlocks it. The caller is untrusted throughout, so the locked pass shows that a lock opens no way in, not that a lock revokes anything. Source-built image only. Not covered: the published image, provider restart, document grants, and revocation on lock of a capture session that was already granted (#776 stays open); no result generalises to other variants (ADR 0008) |
| `V-PICKER-FLATPAK` | `org.tuna.VmDocuments` (`tuna-vm-documents-client`), an installed Flatpak whose only permission is the Wayland socket, exports its window through xdg-foreign v2 and calls the FileChooser portal with that handle, for OpenFile and SaveFile, each cancelled (Escape) and accepted (type-ahead and Enter, or Enter). The caller runs with `/.flatpak-info` and cannot read the target or a sibling file at its host path before the request; the Nautilus dialog is the focused child of its window, horizontally centred on it. Cancel answers 1 with no URI, adds no document-portal permission and creates no SaveFile destination. Accept answers 0 with one URI under the document portal's mount: OpenFile's app reads the file's exact random content through it and still cannot read the ungranted sibling, at its host path or beside the granted file in the mount; SaveFile's text is at the chosen host path as root reads it. `org.freedesktop.portal.Documents` lists that one new document for the app, with the chosen host path, granted to no other app. Focus returns to the caller, which is then ended, its grants revoked and its files removed (`app-integration/picker-flatpak.json`). Source-built image only |
| `V-GLOBAL-SHORTCUTS` | One binary (`tuna-vm-shortcuts-client`, which states no app ID) calls the installed `org.freedesktop.portal.GlobalShortcuts` as a host process outside any app unit, as a native app (desktop entry and `app-` systemd user unit) and as a Flatpak. The first is refused with `NotAllowed`. Each app gets GNOME Settings' own dialog: a real Escape binds and saves nothing and the chord stays dead; Add, reached by real Tab and Enter, saves the chord under that app's ID in `org.gnome.settings-daemon.global-shortcuts`, and the held and released chord delivers Activated then one Deactivated to that session. `ConfigureShortcuts` opens the dialog again, a second chord typed in GNOME's shortcut editor (after the shell's shortcut-inhibit question) arrives as ShortcutsChanged and is saved, and the first chord goes dead. The rebound chord comes back with no dialog, although the app still prefers the first, after the app restarts and after the portal, its GNOME backend and the provider all restart under a live session. The portal, backend and provider are recorded by PID, start time, root-owned executable, SHA-256 and pacman package. `app-integration/global-shortcuts.json` lists every case as passed, failed or unmeasured (never reached). Source-built image only; the Settings app page is not used, and the rest of #776 stays open |
| `V-SWITCH-MONITOR` | With the 1024x768 second head hotplugged, a real Super+P (QEMU key events, Super held) maps the shell's switch-monitor popup (layer namespace `tuna-monitor-switch` in the compositor's state); P pressed until Mirror is selected (switchMonitor.js `_initialSelection`: the hotplug layout is no switch choice, so it opens on Join Displays) and Super released leaves Mutter `GetCurrentState` with one primary logical monitor at 0,0 showing both heads at the largest mode both offer; Super+P again opens on Join Displays and its release leaves one logical monitor per head at its preferred mode, the primary first at 0,0 and the other beside it; neither choice awaits a Keep Changes confirmation. Evidence: `switch-monitor.json` and `switch-monitor-*.png` |
| `V-SCALE-MIXED` | On the installed Marlin image with QEMU virtio-gpu hotplug (`scripts/lib/vm_app_integration.py`), exercises denied/unsupported `ApplyMonitorsConfig` scales (1.3, 2.0 on 1280x800, stale serial) and Revert Settings without writing `tuna/monitors.xml`; saves persistent 125% (single head) and mixed-DPI 150%+200% (two heads) to `tuna/monitors.xml` via `Keep Changes`; verifies `1280x720`+`960x540` logical geometry, `tuna-panel` at 150% (48 physical px tall in head-0 `screendump`), a GTK 4 Wayland client switching `wp_fractional_scale_v1` (1.5 -> 2.0 -> 1.5) when `Super+drag`ged across the 150%/200% boundary with matching logical pointer events and physical scanout pixels on both heads, a genuine X11 GTK 4 client painting and receiving clicks at 150%, and per-topology scale restoration across unplug/replug (`app-integration/scale-mixed.json`) |
| `V-PICKER-OUTPUTS` | With a 1920x1080 second head hotplugged and set to 125% (1536x864 logical) beside the 100% primary one, the X11 and the native Wayland caller each open on the second output (the Wayland one at `wp_fractional_scale` 1.25), the bystander on the primary; all four `V-PICKER` cases then pass there, and each dialog also lies within the second output and is stacked above its caller. The scale Nautilus itself draws at is not measured (`app-integration/picker-outputs.json`) |
| `V-IME` | Runs last. The session's one `ibus-daemon` and one `tuna-ibus-bridge` are the installed, root-owned programs of the `ibus` and `tuna-desktop` packages. The nested proof's engine (`scripts/lib/tuna-ibus-test-engine.py`) becomes IBus's global engine and a GTK 4 entry (`GTK_IM_MODULE=wayland`) publishes its own text and preedit. Real `nihao` waits as preedit with the entry empty and Space commits 你好; the engine reads that text with the cursor after 2 characters, not 6 bytes, and F2 deletes the character before it; IBus's global caret is inside the window and moves exactly with a real Super+drag, without typing; `ni` opens the shell's popup under the caret showing 你 尼 泥, and a real click on 尼 commits it, closes the popup and leaves the focus in the entry. The engine is then ended and an ordinary one selected (`app-integration/ime.json`, `ime-preedit.png`, `ime-candidates.png`). Source-built image only. Not covered: XWayland apps (nested G-IME-XIM only), real language engines, Escape and lock transitions, and a GNOME 51 comparison |

The `marlin-vm-integration` artifact holds `fresh-accounts/` and
`app-integration/`. The lifecycle artifact (`marlin-vm`) holds `serial.log`, `tuna-lines.log` (every
`tuna-*` line), the boot frames, `V-OVERVIEW.png` (the login overview),
`V-SESSION.png` (the desktop), and `manifest.json`.
The manifest records the base image digest, the test image ID, the Tuna Desktop
package, and the QEMU version. If the run fails or times out (15
minutes), the script prints the relevant serial lines before exiting.

When the shell has printed but has not logged `keybindings:` within
20 seconds, a bounded startup watchdog captures
`shell-startup-stack-1.json` in that boot's artifact directory. It captures
again at 60 seconds if startup is still stalled. If the shell prints
nothing, the first capture is 40 seconds after the DRM output appears.
The CI-only guest layer installs gdb; the dump includes every session
shell thread's kernel wait site/stack and user backtrace, without frame
arguments, locals, or debuginfod downloads. Guest transport/debugger errors
are retained in the JSON instead of hiding the startup failure. This
diagnostic does not restart the shell or relax any readiness gate.

After the assertions pass, `--tour` records a feature tour. The script
sends keys and pointer clicks through QMP to open the overview and search,
the app grid, quick settings, and the calendar. It then opens Disks,
System Monitor, and Files, switches between them with Alt+Tab, and turns
scroll mode on and off (Super+Shift+T, Super+R, Super+Left/Right). Last,
it locks the screen with Super+L and unlocks it with the `tuna-test`
password through PAM. Only the last repeated boot records the tour. The
script takes a screendump twice a second and plays the result back at
double speed. Before each section it inserts a title card, a committed
PNG in `scripts/lib/vm-tour-cards/` (`render.py` there redraws them). The
`tuna-tour` artifact, kept for 30 days, holds `tuna-tour.webm`,
`preview.webp`, and one `T-<section>.png` still per section. The tour
asserts nothing; only a missing video fails the job.

You need `/dev/kvm`, about 30 GB of free disk, and the podman and
`bootc install` commands from the job to run this locally. Do not use your
desktop session for it.

To drive the published image through GDM in a KubeVirt VM with keyboard
and pointer input and save a console frame for every step, see
[Published-image journey through Corral](corral-journey.md).

To try guest-side code in a running VM before pushing, without the CI
queue or an image rebuild, see [Fast iteration on karnataka](ci-fast-iteration.md).

## Pointer motion barriers and input aids

Backend motion is coalesced once per output frame, but a raw non-motion
input ends the run **before** accessibility filtering. Mouse Keys consumes
its keypad release without forwarding a key to the window manager; it
must still deliver any pending synthesized motion first. Otherwise a
timer move can arrive a frame after release. Empty barriers do not touch
the delivery clock, and consecutive absolute/relative motion remains
coalesced with relative deltas summed.

The `motion_coalesce::tests` unit tests cover a consumed keypad release
with a pending timer move, all manager non-motion input kinds, empty
barriers, and preservation of motion batching. For the actual nested
backend → accessibility aids → client wire path, run:

```sh
PATH=/usr/bin:$PATH just build -p tuna-compositor -p tuna-shell-gtk
PATH=/usr/bin:$PATH timeout 240 just proof motion-barriers-proof
```

This focused proof needs Xvfb, xdotool, a session bus, and Python GTK4
bindings. It stops the compositor while queueing host motion, a Mouse Keys
press/release, and another motion, so they reach the same backend dispatch.
The real GTK client must see three exact positions and three pointer
frames, with no leaked keypad keys. A second batch of 25 uninterrupted
motions must still produce just its final position and one frame.
`--bin-dir /absolute/path/to/old/target/debug` selects an old build without
altering the assertions: the pre-fix runtime fails because it delivers only
the final position, losing the consumed release's motion boundary.
Processes are resumed, terminated, and reaped on exit; failed proof
artifacts retain `barriers.json`, the compositor state, and the wire log.

## Animation clock and motion policy

Compositor animations (the overview transition, the scroll-strip springs and
the tile preview) read time from one animation clock
(`crates/compositor/src/animation_clock.rs`). Two environment variables
make their timing reproducible on slow CI renderers such as llvmpipe:

| Variable | Read by | Effect |
|---|---|---|
| `TUNA_ANIMATION_CLOCK` | compositor, only when `TUNA_COMPOSITOR_STATE` is also set | Absolute path of a clock file. While the file is absent, animations run on real time. When it first holds a whole number of milliseconds `N`, animation time freezes at that moment plus `N`. Rewriting it with `M` moves time to that moment plus `M`. Removing it resumes real time. Time never runs backwards across these switches. |
| `GNOME_SHELL_SLOWDOWN_FACTOR` | shell (sent to the compositor in `InputSettings`) | GNOME Shell's own slow-down factor: a positive number multiplies every animation duration, as GNOME's `adjustAnimationTime` does. Anything else keeps 1. Read at shell start. |

Write the clock file atomically (write a temporary file, then `mv`), as
`anim_clock` in `scripts/tuna-gtk-shell-proof` does. The compositor state
file reports `animation_clock_manual` and, while the clock is frozen, `animation_clock_ms`, plus the
effective `motion_policy` (`full`, `fade-only` or `off`),
`animation_slowdown` and `animations_enabled` (GNOME's
`enable-animations`, which Reduced Motion leaves on). For example, the
overview transition takes 250 ms each way, so after Super:

```sh
echo 0 > clock.tmp && mv clock.tmp "$TUNA_ANIMATION_CLOCK"    # freeze
xdotool key Super_L                                            # progress 0
echo 125 > clock.tmp && mv clock.tmp "$TUNA_ANIMATION_CLOCK"  # progress 0.5
rm "$TUNA_ANIMATION_CLOCK"                                    # real time again
```

Proof `G-ANIMATION-CLOCK` samples the overview this way at 125 and 250 ms
in both directions. `G-ANIMATIONS-OFF` and `G-INTROSPECT-MOTION` check the
live motion policy: animations off snaps everything, Reduced Motion
(fade-only) snaps overview and strip motion but keeps the idle-shield fade.
`scripts/tuna-motion-pairing-proof` compares every window effect with the
GNOME 51 capture at its fixed delays (`MP-*`). With `--slowdown 2` it runs the
session at that factor and expects the same values at twice each delay
(`MP-SLOWDOWN`).
A held touchpad swipe is not an animation. As in GNOME 51 (overview.js:359-380,
animationUtils.js:23-33), the overview follows the fingers under every
policy, across the desktop, the window picker and the app grid, and so do
the overview's workspaces under a sideways swipe. The release eases under
full motion and Reduced Motion, with the slow-down factor applied, and
lands at once with animations off (`G-SWIPE-REDUCED-MOTION`,
`G-SWIPE-APPGRID`, `G-SWIPE-OVERVIEW-SCROLL`, `D-TOUCHPAD-SWIPE`).

The GTK shell reads the same clock file (`crates/shell-gtk/src/anim_clock.rs`)
for the animations proofs sample from its side. With `TUNA_TRANSIENT_TRACE`
set, the workspace switcher popup and the Activities dots log each fade,
swipe phase and changed frame (`tuna-shell-gtk: ws-popup ...`,
`tuna-shell-gtk: ws-dots ...`, one write per line), and
`scripts/lib/ws-anim-proof.py` recomputes GNOME 51's values from
`workspaceSwitcherPopup.js` and `panel.js` to check them. The popup's
600 ms hold is measured on this clock too, so a frozen clock holds it.
Gates `G-WS-POPUP-CLOCK`, `G-WS-DOTS-CLOCK`, `G-WS-DOTS-SWIPE` and their
`-POLICY` variants sample them; the swipe gates check the dots against the
release time the compositor records for the strip.

`G-WORKSPACE-SLIDE-GNOME51` steps the same clock through a Super+Page_Down and
compares the strip's progress with a gnome-shell 51.2 capture
(`tests/gnome-reference/workspace-motion-reference.json`) at 31, 62, 125 and
188 ms, within 0.001, and requires the slide to be settled at 250 ms.
`cargo:a_key_switch_matches_the_gnome_51_capture` also compares the drawn
offset, within 2 px. Both pair positions and timing, not pixels, and not the
popup's fade: the capture's popup is opaque at every sample. The
`gnome-motion-reference` workflow records the capture and
`scripts/tuna-workspace-motion-reference` distils it. `G-SWIPE-GNOME51`, described
below, pairs the finger-following swipe's holds, release target and release time.
`cargo:a_swipe_matches_the_gnome_51_capture` also checks the strip's positions
part way through a release, within 0.005 of a workspace, against the measured
key-switch curve applied to the captured release target and time. GNOME's
release itself was not sampled part way;
`tests/gnome-reference/workspace-swipe.js` can record it as optional
confirmation.

The workspace popup's 100 ms fade starts at the display/fade request, not
the first GTK tick. A delayed first frame therefore samples the fade's
elapsed time rather than restarting it while the independent 600 ms hide
timer is already running (GNOME 51 `workspaceSwitcherPopup.js:93-121`).
`cargo:a_late_first_frame_samples_the_requested_fade_not_a_new_one` covers
that boundary, slow-down scaling, animations off and fade-out.
`G-WS-POPUP` keeps its original 300 ms capture delay and RGB thresholds;
a partially faded pill is not accepted as an opaque one.

The shell's Alt+Tab fades read the same clock (`crates/shell-gtk/src/anim_clock.rs`),
and the compositor state lists `switcher_thumbnail_alphas`, the opacity each
switcher window image is drawn at. `G-SWITCHER-FADE` freezes the clock and
samples them at 0, 50 and 100 ms of the thumbnails' fade in and 50 ms into
the fade out (Alt+Escape, which cancels without moving focus), where GNOME's
ease-out quad gives 0, 191/255 and 1, then 64/255. The grid-cancel comparison
slice skips the sampling: its old binaries predate the published alphas.

`scripts/tuna-startup-animation-proof` (`scripts/lib/startup_anim_proof.py`)
launches `tuna-compositor --startup-overview` with `TUNA_ANIMATION_CLOCK`
frozen from startup and `TUNA_GRID_TRACE=1`, verifying GNOME 51's
`runStartupAnimation` (`crates/shell-gtk/src/startup_animation.rs`,
`crates/shell-gtk/src/overview.rs`) by layer geometry and `scrot` pixels at 0,
250, 500, 750 and 1000 ms (`G-STARTUP-ANIM-CLOCK`), one-shot behaviour across
reopen and desktop-first sessions (`G-STARTUP-ANIM-ONESHOT`), and Reduced
Motion, animations off, `GNOME_SHELL_SLOWDOWN_FACTOR=2` and Dash to Dock
(`G-STARTUP-ANIM-POLICY`).

The native grid cancellation proof admits its held drag only after the
neighboring-page preview is showing **and** the normal page arrows have
disappeared. GTK creates the preview before its arrow fade finishes, so
preview presence alone is not a settled first-page tree. This transition
uses the existing 10-second preview budget; the owner-bound geometry,
neutral pointer, unchanged page contents and pre-release cancellation
checks remain mandatory. A gap chosen before the drag is provisional:
the proof selects again from the live preview allocation, moves the held
pointer there within the same budget, then validates a fresh tree. This
also covers old comparison binaries whose preview occupies more than
the nominal edge width; no guessed hint clipping is accepted.

The edge-tiling-off restore gesture waits for the native move owner,
`interactive_move_window`, and delivery of its seed motion before sending
the restore motions. This excludes a stale grab from the preceding drag.
GTK must request the move while the pointer button is held; physical
pointer delivery alone does not establish the client round trip. The
admission snapshot is retained, and the final target is derived from its
pointer and window geometry. Admission, final pointer delivery, button
release and work-area restoration share the original 20-second restore
budget. The owner observation is null while locked.

## Frame cost

The compositor state (`TUNA_COMPOSITOR_STATE`) carries `frame_cost`, one
entry per output describing its last drawn frame: `rendered` and `culled`
element counts, `damage_rects` and `damage_area` against `output_area`,
the box around the damage (`damage_bounds`, `[x, y, w, h]`),
and the window ids the frame shows (`drawn_windows`) or wholly hides
behind opaque surfaces (`culled_windows`). Both cover the whole output, so
a frame that repaints only the panel or the cursor still lists the windows
it leaves on screen as drawn. `throttled_windows` lists the windows
whose frame callbacks run at the hidden rate (about 1 Hz): off the scene
or wholly culled, unless the overview, the switcher or a cast shows them;
every window while locked. After 3 s hidden a window is suspended
(`suspended_windows`, the xdg_toplevel `suspended` state) and a client
told so gets no frame callbacks until it shows again.
Proof `G-OCCLUSION-CULL` fullscreens an opaque window over another and
requires the lower one to be culled and throttled, then drawn at full
rate again once the upper window's translucent shadow returns.
Proof `G-CLOCK-DAMAGE` (#1154) turns on clock-show-seconds and requires
a frame whose damage lies inside the panel bar and covers under 2% of the
output: the clock's rectangle. Before #1154 the nested output's buffer
age read as 0 after every client commit, so each one repainted the whole
output.

## Settings writes in proofs

`scripts/tuna-gtk-shell-proof` keeps GSettings in a private keyfile
(`GSETTINGS_BACKEND=keyfile`). Each writer rewrites the whole file from
the copy it loaded, so two writers at once can lose a key. The
compositor writes `numlock-state` through the `gsettings` CLI after
every Num Lock change. Until its `keyboard.numlock_saving` state field
is `false` again, any setting the proof writes can be undone. Wait for
it after a Num Lock change and before the next `gsettings set`. The
`keyboard.keymap_generation` field goes up each time a keymap is
applied. Wait for it after changing the input sources or `xkb-options`
and before typing.

**Known pitfall: acting straight after `gsettings set`.** The keyfile
backend tells the shell about a write only when its file monitor fires,
tens of milliseconds later. A key pressed or a D-Bus call made at once
can still meet the old value, and on a loaded runner it often does
(#1809, and G-BRIGHTNESS-FLOOR on #1997 and #1951, where Cycle wrapped
from the old floor). So proofs change settings with
`tuna_gsettings_set SCHEMA KEY VALUE` and `tuna_gsettings_reset SCHEMA
KEY` from `scripts/lib/tuna-settings.sh`, never plain `gsettings set` or
`reset`. Each writes the key, then polls the shell's
`org.tuna.Shell.SettingsProbe.Holds` until the shell's own GSettings
backend holds what the keyfile holds, which means every `changed`
handler in the shell has run (`crates/shell-gtk/src/settings_probe.rs`).
Source the library before the shell starts: it exports
`TUNA_SETTINGS_PROBE=1`, and the shell owns the probe only with it set.
Without a shell on the session bus, or for a key the shell has no schema
for, the write returns at once; if the shell has not caught up within
`TUNA_SETTINGS_WAIT` seconds (default 10) it warns on stderr and goes on,
so the next assertion reports the real failure. Plain `gsettings` is
still right for a write meant to fail (an invalid value, a locked key),
for `reset-recursively`, and for writes another process (the greeter,
a reference GNOME session) reads rather than the shell. A `sleep` after
the write is not a fix: it only makes the race rarer.

## Settings bindings in unit tests

Shell unit tests that read GSettings use
`crates/shell-gtk/src/test_settings.rs`. `SettingsFixture::new(xml)`
compiles a `<schemalist>` with `glib-compile-schemas --strict` into a
temporary directory, and `settings(id)` opens it on a private memory
backend, so no dconf, session bus or host schema is involved and
parallel tests cannot see each other's writes. Create the fixture inside
`glib::MainContext::with_thread_default` and use `dispatch_until` when a
test needs `changed` signals. `background_settings.rs` binds GNOME's
background, interface and screensaver keys this way.

## Shell state across session transitions

`just proof session-sync-proof` runs the real nested runtime with a
supervised `ControlClient` observer and a mapped xdg window. The existing
trusted Rust-only probe injects sleep and seat notifications through the
same internal handlers as logind and libseat; no IPC command or normal
binary flag can inject them. The observer reconnects across pause and
activation and checks that windows, workspaces and overview survive.
Sleep must lock, dismiss overview and redact the window list. A shell
disconnected throughout wake must reconnect into the current locked
state, including when seat activation follows wake.

The GTK CI lane runs this bounded proof and keeps `result.json` and
`runtime.log` in the `session-sync-proof` artifact (built under
`$RUNNER_TEMP`, so the later source-freeze gate sees a clean checkout). This qualifies
runtime/control state propagation on **simulated notifications**, not
physical VT switching, logind suspend delivery or S3. KMS scanout reset,
libseat device-fd revocation and libinput resume still need a native
seat/DRM VM or hardware proof; the nested backend has no such devices.

The stock GNOME Settings journey (`tests/portal-reference/settings-run.sh`)
instead uses a private **dconf** backend. Settings and Tuna's first-run
app-folder initialization are independent writers: keyfile's stale whole-file
rewrite can restore an old `enable-hot-corners` value after the UI has changed
it. The genuine session-bus dconf service merges their writes, with its database
under the fixture's `XDG_CONFIG_HOME`; per-step `*-settings.dconf` snapshots and
fresh independent `gsettings get` reads retain persistence evidence. The
disabled/enabled/cold-restart corner assertions remain unchanged.

The shared `tuna-shell-host` library real-camera lockdown test isolates the **bus daemon's**
HOME/XDG environment as well as the portal child. D-Bus activation otherwise
starts the permission store with the runner's home even though the portal has
a private data directory. Its live permission-store regression calls the
installed service and requires the resulting database inside the fixture.

The main portal fixture also requires bounded child retirement **before**
artifact ownership finalization. On a failed chooser UI step, SIGTERM takes
the chooser owner's normal exit path so its `atexit` hook reaps the independent
GTK input writer. The fixture waits for those direct children and the
compositor's supervised GTK shell, then requires `process-retirement.json`
before traversing artifacts. A missing or failed retirement receipt fails
closed; finalizer inode/type/ownership checks and the primary UI error stay
unchanged. Real-process regressions cover delayed descendant teardown,
abnormal compositor exit, and preserving an existing proof failure.

## Dictation input method

`just proof dictation-proof` (`scripts/tuna-dictation-proof`, which
builds `tuna-dictation` first) runs the dictation IBus engine (#1915,
[dictation.md](dictation.md)) on a private `ibus-daemon` inside
`dbus-run-session`, with a stub `pw-record` on `PATH` and a stub
OpenAI-compatible server on 127.0.0.1. A libibus input context
(`scripts/lib/tuna-dictation-client.py`) checks that the component is
listed (G-DICTATION-LISTED) and that ordinary keys pass through
(G-DICTATION-KEYS). F9 must show "Listening…" and F9 again
"Transcribing…", and the server's text must be committed from one
multipart request (G-DICTATION-COMMIT). The properties must follow the
state (G-DICTATION-PROPERTIES), focus-out must cancel without a request
(G-DICTATION-CANCEL), and a non-loopback endpoint must be refused before
recording (G-DICTATION-REMOTE). It needs `ibus`, `gir1.2-ibus-1.0` and
`python3-gi`. No microphone or speech model is involved.

## One IBus daemon owner

`just proof ibus-owner-proof` (`scripts/tuna-ibus-owner-proof`) runs the
real nested compositor twice and checks that exactly one party owns the
session's `ibus-daemon` (#1014). With no IBus unit, as in every nested
session, the bridge starts one `ibus-daemon --panel disable`: not
daemonized, its own child, in its process group, and the only daemon
for the display, named by the bus file. Before that session ends,
G-IBUS-OWNER-RESTART kills the daemon (the same bridge must start a new
child of its own within 10 s, as systemd's `Restart=on-abnormal` would),
kills the bridge while its daemon runs (nothing of the bridge's group, the
daemon or its config component may be left, and the compositor's
replacement bridge starts its own daemon, whose start the proof slows by
15 s through an `ibus-daemon` shim on `PATH`: the bridge must wait it out,
not give it up), runs `ibus exit` (no daemon may return for 7 s, longer
than the bridge's longest IBus retry) and kills that bridge too (its
replacement starts a daemon again); there are never two daemons. A
daemon's own start-up, up to its bus file and its config component, gets
90 s: what GNOME's session gives its IBus unit (`Type=dbus`, systemd's
`DefaultTimeoutStartSec`), and what the bridge waits for a daemon of its
own. On a loaded host that start-up has taken over 30 s with the new
daemon already the bridge's child. With a unit (`TUNA_IBUS_UNIT`
and a stub `systemctl`) the bridge starts none, asks the manager once
the session is up, and the one daemon is the unit's. After SIGTERM to
the compositor no `ibus-*` process of the display is left: the
compositor retires the bridge's group, and in the unit run the stub
manager stops its unit. It writes `assertions.txt` (`G-IBUS-OWNER-*`),
which the parity-ledger job reads.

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
line is a gate CI no longer passes. `scripts/lib/tuna-proof-shards-tests.py`
covers the merge and the check.

## Parity ledger check

The `parity-ledger` job runs `scripts/tuna-ledger` against the test list
from `check` and the `assertions.txt` files from the proofs. Those include
the installed-package journey's (`tuna-deb-installed-proof`,
`controls/assertions.txt`). Both it and `gtk-shell` run `G-LOCK-POWER-MENU`: a
schema overlay supplies `restart-enabled` on older hosts. They also include all
five marlin-vm legs it cites: `marlin-vm` (its lifecycle carries the
V-ORCA-* gates on the image's own Arch Orca 51), `marlin-vm-integration`
(`app-integration/assertions.txt`, the app-integration gates),
`marlin-vm-autotz` (V-AUTOTZ, and V-NIGHT-LIGHT-GEOCLUE: the packaged GeoClue
daemon's fix reaching Night Light's coordinates), `native-colour` (the P-DS-03 native colour
capture gates) and `native-explicit-sync` (V-SYNCOBJ on the second
virtio-bound compositor). A pull request that runs `parity-ledger` adds no VM leg
(`vm_matrix` in `scripts/ci-select-lanes`). The `nested stress`
workflow's `hotplug` H-* results are a separate workflow and not a ledger
input. Reproduce it after running the proofs above:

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

The rule, from [the parity ledger](parity-ledger.md): a row is `pass` only
when a test or recorded review compares Tuna Desktop against GNOME 51 baseline
evidence, and `untested` is not a pass. The check fails when a row whose
status starts with `pass` cites no test, when a cited `cargo:` test does
not exist in the test list, when a cited `journey:` or `proof:` assertion
is not recorded as passing, or when a row file is malformed. If your change
renames or removes a test, update every ledger row that cites it in the same PR.

## Release screenshots

The `docs-shots` job runs `scripts/tuna-docs-shots collect` over the
`journey` artifacts and the `desktop-proofs` app content and scroll-mode
strip shots, and uploads the curated frames as the `docs-shots` artifact.
Nothing in the repository is refreshed from it. The docs show the GTK
shell through the [walkthrough](walkthrough.md), which the GTK shell proof
captures.

## Pixel parity capture (not in CI)

`scripts/tuna-parity-capture` captures Tuna Desktop in the states
`scripts/tuna-gnome-reference` captures GNOME 51 in, for comparison with
`scripts/lib/tuna-parity-compare.py`. CI does not run it on a pull request;
the dispatched `gnome-reference-capture` workflow runs its
`--close-dialog-only` pair. The workflow and the states are in
[pixel parity with GNOME 51](gnome-parity.md).

`scripts/tuna-gnome-reference --orca` records a real GNOME 51 Orca session on
a host with podman: Orca (Fedora 45's, installed beside GNOME Shell 51) is
turned on through `screen-reader-enabled` and driven by
`tests/gnome-reference/orca.js`. It first hides the overview GNOME opens at
login, and returns to the desktop before each part: the dash (Super, a quick
Ctrl+Alt+Tab onto its first item, Right twice), the app grid (opened and
closed; no app tile is focused), the calendar and a held Ctrl+Alt+Tab, on the
desktop and again with the overview open. In the calendar, Super+V focuses the
message list's Clear button; five Tabs go to the today button, Previous month,
the month, Next month and today's weekday heading, the first of seven headings
that come before the days. Down then moves to the first day under that heading
(`calendar-day`), and Down again to the day a week later (`calendar-arrow`).
The job log says whether the overview was open as each step started.
`target/gnome-reference-orca/spoken.log` holds what it
said, one `=== <step>` mark per step, and `image.txt` the package versions. The
script prints both, keeps the speech as `spoken-report.txt`, and fails when a
step is missing or Orca said nothing; it asserts no utterance. The
`gnome-orca-reference` workflow runs it on demand and on pull requests that
touch the recorder. The recording is the reference for `G-ORCA-SPEECH-DASH` and
`G-ORCA-SPEECH-CALENDAR` in `scripts/tuna-orca-speech-proof`; where the
calendar differs from it, the gate's comment says so.

`scripts/tuna-gnome-reference --swipe-motion` records GNOME 51's three-finger
touchpad swipes on a host with podman (`tests/gnome-reference/swipe-motion.js`).
The input is synthetic events handed to GNOME's own `TouchpadSwipeGesture`, with
fixed timestamps and natural scrolling on: it exercises GNOME's recogniser,
tracker and drawing, not libinput or a physical touchpad. Four swipes start on
the desktop: a slow one up and a slow one sideways, each held at two positions
and released to settle back, and a flick each way that opens the overview or
switches workspace. `swipe-motion.json` has every event, what GNOME drew at each
hold (the overview state, or the workspace strip's progress and x), the
release's duration and target, and the settled state, with a frame per hold and
per settled state. `scripts/tuna-swipe-motion-reference` distils it to
`swipe-motion-reference.json` and rejects a failed or incomplete capture, a hold
that never moved and a swipe that ended in the wrong place. The manual
`gnome-motion-reference` workflow runs both, prints the distilled JSON in its
log and also publishes it as a job notice (one per swipe if it is too long for a
single notice) and in the step summary.

The recorded reference is `tests/gnome-reference/swipe-motion-reference.json`.
`G-SWIPE-GNOME51` replays its events, with their times, through
`TUNA_PROOF_SWIPE_INPUT` and requires the held progress within 0.001, the same
release target and settled state, and the release duration within 1 ms.
`cargo:a_swipe_matches_the_gnome_51_capture` replays them through the trackers
and also compares the workspace strip's offset, within 1 px. Both compare
positions and timing from synthetic events, not pixels or a physical touchpad.

## Rounded background blur parity

The `blur-parity` lane runs `scripts/tuna-blur-parity --candidate DIR`
on the `arch-package` build: one Fedora 45 container
([`tests/blur-reference`](../tests/blur-reference/Containerfile)) runs GNOME
Shell 51 headless and the candidate compositor nested on Xvfb, each at
1920×1200 and at scales 1, 1.25 and 1.5, with the same GTK 4.24 clients
(`blur-client.py`): a maximized window of one-device-pixel black and white
columns, and over it a clear 480×320 window whose box, 16 px inside it,
has `border-radius: 32px` and `backdrop-filter: blur(24px)`. GTK sends
that box as its `ext_background_effect_surface_v1` region: cairo's
one-bit fill of the rounded rectangle, a rectangle per corner row. The
gtk-shell lane cannot run this: Ubuntu 24.04's GTK 4.14 sends no region.

GNOME's frames come from a screen cast of its monitor
(`cast-shot.py`, Mutter's `RecordMonitor` through PipeWire), which reads
the monitor's own framebuffer; `Shell.Screenshot` paints the stage again
offscreen and is kept beside them as `gnome-<scale>-screenshot.png`.
Tuna Desktop's are the Xvfb frame; its pointer sprite stays at the
output's centre (no input reaches the nested window), so both captures
skip a 40-logical-pixel box there. `scripts/lib/tuna-blur-parity.py`
then writes `assertions.txt` and `report.json`, a pixel being unblurred
when it and a neighbour show the stripes:

- G-BACKGROUND-BLUR-ROUNDED-REGION: the region GTK sent (the frost
  client's `WAYLAND_DEBUG` log) is the rounded box rebuilt with cairo, and
  the compositor committed exactly it (the state file's `blur_region`).
- G-BACKGROUND-BLUR-ROUNDED: every device pixel whose centre lies in the
  region is blurred and none outside it, corner cut-outs included. Mutter
  paints each region rectangle as a quad at its exact fractional position,
  so a half-pixel edge (every odd logical pixel at 150%) starts at the
  pixel whose centre it touches.
- G-BACKGROUND-BLUR-ROUNDED-GNOME: GNOME 51 blurs the same pixels for the
  same client, and at scale 1 to the same grey and grain (mean and
  standard deviation within 1). At 125% and 150% GNOME 51.1 fills those
  pixels from the wrong part of the frame (a gradient instead of the
  stripes' grey, in the cast and the screenshot alike); the report records
  it and the gate compares only the pixels.

Each gate has `-125` and `-15` variants for the fractional scales.

### Background-effect lifetime

The same lane runs `scripts/tuna-background-effect-proof` against real
candidate compositor output pixels at scale 1, checking the effect before
commit, while its object lives and after destruction. The baseline capture
repeats, for up to about 15 seconds, until the window-open animation has
settled: the window is found unscaled and two consecutive captures hold the
same pixels inside it. The harness first parks the pointer in the
bottom-right corner: its sprite starts over the window, and the top-left hot
corner would open the overview, which scales the window. The capture is
blocking: one that fails, is unsupported or lacks a lifetime assertion fails
blur-parity. Run the complete gate locally with `scripts/tuna-blur-parity
--candidate cand --out blur-artifacts` (requires podman); the captures and
`result.json` are in `blur-artifacts/background-effect/`, and
`background-effect-status.txt` in the blur-parity artifact holds the outcome
(`exit_code`) and its `reason`, which a failed run also prints as its last
line. `assertions.txt` records `G-BACKGROUND-EFFECT-LIFETIME` as pass or
fail.

The same lane then proves Tuna's opt-in shell blur
(`org.tuna.shell.blur`, [settings map](settings-map.md#tuna-desktop-shell-settings)):
`tests/blur-reference/run-shell.sh` runs the candidate compositor with
its own GTK shell (the frost runs above start none, `no-shell.sh`) at
1920×1200, scale 1, over a wallpaper of one-pixel black and white
columns, changes the key live through dconf, and
`scripts/lib/tuna-shell-blur.py` appends to `assertions.txt`
(`shell-report.json`, `shell-<step>.png` for off, off-overview, on,
overview, near, on-again, parts, parts-menu, dialog, dialog-off,
screenshot, screenshot-off, osk, osk-off, osk-disabled, off-again, lock,
lock-pipeline and lock-off):

- G-SHELL-BLUR-OFF: with the key unset, GNOME 51's default, no shell
  surface commits a blur region with the overview open or closed, the
  shell's `WAYLAND_DEBUG` requests hold no `set_blur_region`, and the bar
  is opaque black.
- G-SHELL-BLUR-PANEL: enabled live, the bar commits its whole box as its
  region and the stripes behind its glyph-free columns are blurred (mean
  neighbour step under 16, against 255 in the wallpaper) and tinted.
- G-SHELL-BLUR-DASH: in the overview the bar commits nothing (GNOME's
  see-through bar) and the dash commits its rounded background box.
- G-SHELL-BLUR-NEAR: a maximized window turns the bar opaque (no region),
  and the blur returns once the window is gone (`WindowNearPanel`).
- G-SHELL-BLUR-LIVE: disabled live, the region goes and the bar is opaque.
- G-SHELL-BLUR-MENU: the date menu popup (a bar layer popup in the snapshot) commits a blur region over smoothed stripes and keeps 4.5:1 for white text.
- G-SHELL-BLUR-BANNER: a notification makes the banners layer commit a blur region (stripes smoothed against the unblurred capture, 4.5:1); `popup blur-notifications false` removes it.
- G-SHELL-BLUR-PART-STYLES: the panel's red pipeline and its date-menu popup's distinct green pipeline render as different colours through the shell's own tints (72% black, 80% `#36363a`), set live on an idle session; `scripts/lib/tuna-shell-blur-tests.py` holds the gate's colours to `blur.rs`.
- G-SHELL-BLUR-DIALOG: Alt+F2 opens the run dialog, whose full-screen
  layer commits a blur region covering all of it; the stripes beside the
  card, dimmed by the vignette, step by under an eighth of what they do
  with `popup blur-behind-dialogs false`, and the card keeps 4.5:1 for
  white text. The switch leaves the dialog showing with only its card's
  region (`blur-dialogs` is still on). Its judge is unit-tested by
  `scripts/lib/tuna-shell-blur-tests.py`.
- G-SHELL-BLUR-SCREENSHOT: Print opens the screenshot UI, which paints the
  frozen screen in its own window, so GTK blurs it there and the gate
  reads pixels alone (a `blur_region` is only recorded). In frame
  `screenshot` the stripes in the panel's side padding, which holds no
  glyph, are smooth (mean step under 16) and lighter than the opaque
  panel, with 4.5:1 for white text, while the stripes beside the panel
  stay sharp (over 64: the selection's shade halves them). In
  `screenshot-off`, reopened with `popup blur-screenshot false`, the
  panel is flat and opaque. Its judge is unit-tested by
  `scripts/lib/tuna-shell-blur-tests.py`.
- G-SHELL-BLUR-OSK: with `screen-keyboard-enabled` on, a tap into a GTK
  entry (`GTK_DEBUG=touch-ui`: GTK 4.24 does not ask for the keyboard on a
  mouse click) opens `tuna-osk`, whose layer commits a blur region; the stripes
  behind its keyless side margins are blurred (mean step under 16; the tint
  alone leaves 51) with 4.5:1 for white text. `popup blur-keyboard false`,
  and then disabling the whole blur live, each remove the region and leave
  the keyboard showing, opaque. Its judge is
  unit-tested by `scripts/lib/tuna-shell-blur-tests.py`.
- G-SHELL-BLUR-LOCK, last, as nothing unlocks: with the blur on and no
  pipelines Super+L shows GNOME's lock background (`lock_blur` null in the
  state snapshot, the stripes blurred at 0.65 of the wallpaper's mean); a
  lockscreen pipeline of brightness 0.3 set while locked draws it at 0.3,
  still smooth; `lockscreen blur false` brings GNOME's back. It reads the
  side margins, clear of the clock, once pointer motion has lit off the
  manual lock's fade to black. Its judge is unit-tested by
  `scripts/lib/tuna-shell-blur-tests.py`.

Run it all locally on a build with `mkdir -p
cand/usr/bin cand/usr/share/glib-2.0/schemas && cp
target/debug/tuna-compositor target/debug/tuna-shell-gtk cand/usr/bin/ &&
cp share/glib-2.0/schemas/org.tuna.shell.gschema.xml
cand/usr/share/glib-2.0/schemas/ && scripts/tuna-blur-parity --candidate
cand`.

## Output hotplug storm

The nested backend has one fixed output, so hotplug runs on real DRM: the
`hotplug` lane of `ci.yml` (4 rounds; `scripts/ci-select-lanes` selects it
for the harness and for the DRM, window, lock, colord, ScreenCast and
DisplayConfig code, and its `H-*` assertions feed the parity ledger), and
the `hotplug` job of the `nested stress` workflow (nightly at 30 rounds, on
`workflow_dispatch`, and on pull requests touching
`scripts/tuna-hotplug-stress` or the workflow). `scripts/tuna-hotplug-stress`
creates a vkms configfs instance (Linux 6.19 or newer; the job pins
`ubuntu-26.04`) with three CRTC/connector pipes. Connector A starts
connected; writing a connector's configfs `status` plugs or unplugs any of
them and makes the kernel send a real udev `HOTPLUG=1` change for the card.
`tuna-compositor --backend drm` runs on that card under a private seatd
and session bus with the GTK shell. Three GTK 4 clients animate every
frame; each is placed on its own output by moving a uinput mouse there,
as Mutter places new windows on the pointer's monitor.

Each round plugs B and C, applies an `ApplyMonitorsConfig` (method 1)
that moves B after C and gives B, or A on odd rounds, its largest
supported scale, toggles the overview with a uinput Super and Escape,
unplugs and replugs the primary every third round, writes a
`monitors.xml` configuration for A+B and replugs B into it every other
round, then unplugs C and B. After every step the compositor state must
show:

- `H-OUTPUTS`: the wl_outputs and DisplayConfig's monitors are exactly the
  connected connectors;
- `H-REHOME`: every window sits on its own output while that is
  connected, else on the primary, and still prefers its own output
  (Mutter's `meta_window_update_for_monitors_changed`);
- `H-CLIENTS`: every client process is alive and keeps drawing frames;
- `H-SCALE` and `H-STORED`: the applied scale and arrangement, and the
  rewritten `monitors.xml`, reach the outputs;
- `H-INPUT`, `H-LIVE`: the overview answers the keyboard, the compositor
  never exits or panics and the shell never exits;
- `H-ALL-UNPLUGGED`: after the rounds, A, B and C in a row at scale 1 are
  all unplugged at once. With no connector the compositor, shell and
  clients stay alive, every window keeps its geometry and its own output
  and the pointer holds (Mutter's `meta_window_update_for_monitors_changed`
  finds no monitor and moves nothing). Plugged back, the arrangement and
  every window's pre-unplug geometry return, the clients draw again and
  the overview and pointer answer;
- `H-COLORD`: the real colord, on a private system bus as in
  `tuna-drm-smoke`'s D-COLORD, lists exactly one display device per
  connected output (`GetDevices`, `Kind` and `XRANDR_name`), and a
  replugged output gets its device id back (Mutter's
  `meta_color_manager_monitors_changed` → `update_devices`).

After the rounds, `H-CAST-REMOVED` plugs B and shares it through the
installed `xdg-desktop-portal-gnome` (the backend's restore data stands in
for the picker) to a `pipewiresrc` consumer on a private PipeWire, then
unplugs B. As Mutter's `meta-stream-monitor.c` `on_monitors_changed`
stops the stream (`meta_stream_stop`, then `on_stream_closed` closes the
session), Mutter's `Session.Closed` and the portal session's `Closed`
must arrive within 5 s, the PipeWire node and the compositor's capture
stream must go, the log must show the stop and no frame attempted for B,
and a new cast of A must stream. Monitor casts survive only a change that
keeps their logical rect (Mutter's `update_monitor`); area casts stay
open and get no frames while no output lies under them. The backend
fetches DisplayConfig's state asynchronously after it starts and on every
`MonitorsChanged` (`displaystatetracker.c`), and a `Start` it handles
before that reply finds no monitor for the restore data and opens the
picker instead. Owning its bus name is not enough, so each cast first waits,
through a session-bus monitor (`scripts/lib/tuna_display_state_watch.py`),
for the backend to have received DisplayConfig's current serial.

`H-GROWTH` bounds the compositor and shell as the churn lane does: final
PSS within round-0 PSS × 1.25 + 64 MiB and fds within round-0 + 32. Each
round's sample in `metrics.jsonl` and `report.json` has, per process, the
kernel's `Pss_Anon`/`Pss_File`/`Pss_Shmem` split, PSS by mapping kind
(heap, anonymous, shared memory, GPU, files), fds and mappings
(`scripts/lib/tuna_process_metrics.py`, shared with `scripts/tuna-stress`);
the gate's line names the processes and kinds that rose most since round
0. `smaps-round0-*` and `smaps-final-*` are each process's mappings after
the first and the last round, `state-round0.json` the compositor state
after the first, and every step in `report.json` has each process's PSS.

After the storm, `H-LOCK-HOTPLUG` locks the session with a uinput
Super+L and plugs B in: the state's `lock_outputs` must list B (the GTK
shell made B its own ext-session-lock surface, as GNOME's unlock dialog
covers every monitor on `monitors-changed`), and every locked frame B
draws (`frame_cost`) must hold no window or layer (`content_roots` 0, no
`drawn_windows`) though client B's window is re-homed onto B. B is
unplugged, then the session unlocks through a real PAM stack (pam_wrapper
serving `tuna-lock` from a private password file, typed on the uinput
keyboard); the clients must draw on A again and Super open the overview.

Last, with A, B and C in a row, `H-TABLET-CYCLE` (P-IN-05) rests the pen of
an emulated Wacom Intuos Pro M (`scripts/lib/tuna-uinput-tablet.py
intuos-pro-m`) on the desktop and presses its upper button, which a private
GSettings keyfile sets to `switch-monitor`. An external tablet, unlike
D-TABLET's display-integrated Cintiq, also stops at the span of all monitors
(Mutter's `cycle_logical_monitors`). Two laps must each visit A, B, C and
the span once, in the same order (`scripts/lib/tuna_tablet_cycle.py`). After
every press the state's `tablets` must name the output, a pen a quarter in
and half down the tablet must land there on it, and the tablet's `output`
key must hold it. C is then unplugged while the tablet is on it: the tablet
spans A and B and cycles only them, and once C is plugged back it is in the
cycle again.

Pull requests and dispatches run 4 rounds, nightly 30; a dispatch's
`hotplug_rounds` input (and `churn_rounds` for the churn lane) runs
another count, and its `hotplug_heaptrack` input runs the storm a second
time with `--heaptrack`: the compositor and the shell record their
allocation backtraces (`heaptrack/heaptrack-<name>-<pid>.zst`, read with
`heaptrack_print`). That run is a diagnostic, since the profiler's memory
counts in its `H-GROWTH`. The artifacts keep the compositor, shell and
client logs, every step's outputs and window rectangles (`report.json`),
the metrics and the state at a failure.

To run it on a host with Linux 6.19+, colord and sudo, after building
`tuna-compositor` and `tuna-shell-gtk`:

```sh
scripts/tuna-hotplug-stress --rounds 4 --out /tmp/tuna-hotplug-fresh
```

Configuration changes come from connector hotplug the way Mutter's
`meta_monitor_manager_ensure_configured` picks them: a stored
configuration for exactly the connected monitors, else the current or
previous configuration covering them, else a linear one with the primary
kept first. Unlike Mutter, which reads `monitors.xml` once at startup,
the stored configuration is read from the file at each hotplug. Real
panels, EDIDs and multiple GPUs are not covered.

## When a run fails

Read `nested.log` in the artifacts directory first (`compositor.log` for
`tuna-drm-smoke`); see
[nested session troubleshooting](nested-session.md#troubleshooting). Do not
retry a deterministic test until it passes: the timing rule in the
[development guide](development.md#writing-a-test) applies. CI itself
reruns a failed run at most once, and only for an infrastructure failure or a
job listed in [`.github/flaky-jobs.yml`](../.github/flaky-jobs.yml); see
[Reruns](ci-runners.md#reruns-classify-first-then-once).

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
[`scripts/tuna-ci-rerun`](../scripts/tuna-ci-rerun) lists, for every rerun of
the `ci` runs created on the given UTC dates (both included, at most 14 days),
each job that failed or was cancelled, the first step that did, and its
outcome in the next attempt. It marks as consequences the same jobs the sweep
does ([Reruns](ci-runners.md#reruns-classify-first-then-once)): gates, joins red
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

## Nested stress and torture suite

`nested stress` (`scripts/tuna-stress`, `.github/workflows/stress.yml`)
runs the real compositor and GTK shell nested on Xvfb with a private
session bus, a private system bus of service stubs
(`scripts/lib/tuna-service-stubs.py`), a pam_wrapper unlock stack and the
compositor started at systemd's user-session open-file limit (1024 soft).
Phases, in order (`--phases` runs a subset):

- `churn`: four clients map and destroy 400 windows per round.
- `popup`: four clients each map 60 nested (depth three) popups.
- `protocol`: four live adversaries per mode (`scripts/lib/tuna-wayland-adversary.c`)
  beside a healthy popup client: malformed opcodes, zero and huge buffers,
  out-of-order destruction, invalid and never-acknowledged configures,
  death mid-transaction, 5,000 unthrottled commits each, 300 freshly
  written 2 MiB SHM buffers each, 1,000 connections held open at once,
  64 image descriptions each from a 32 MiB ICC profile against the 64 MiB
  per-client budget (held by descriptions, then by surfaces alone, then
  given back), 8,000 surfaces each created and destroyed in waves of 2,000
  under a 5 s response deadline per wave, and
  a seeded fuzzer: per attacker 100 sessions of up to 256 random requests
  to every bound global and the objects they create, shaped by each
  request's signature and kept valid in type and lifetime except one
  request in 32 (wrong-typed, destroyed or null objects, edge integers);
  requests that ended earlier sessions are picked less often, and every
  request must be answered within 5 s (the day's seeds are in the report).
- `dbus`: 1,000 notifications, 100 `org.gtk.Notifications` calls with
  oversized activation data and distinct 1 MiB `bytes` icons (their files go
  with the notifications), `org.gtk.MountOperationHandler` prompts up to the
  per-sender and total caps, 40 MPRIS players with over 2.5 MiB of metadata
  each while locked (the shell follows 32, stays within 48 MiB, and follows
  the rest once those leave),
  2,000 `ShowOSD` calls, accelerator grab and
  ungrab floods (then a live grab fires and a departed caller's grab is
  released), 300 tray items registered from their own connections and
  pruned after leaving, a search-provider query flood with every other
  reply 2.5 s late, and `org.gnome.SessionManager` clients: 512 rounds of
  `RegisterClient`, a 1 MiB `EndSessionResponse` reason and
  `UnregisterClient`, refused 1 MiB ids, and 20 connections that each
  register clients up to the manager's bound and leave.
- `scale`: 40 `ApplyMonitorsConfig` scale changes while clients map.
- `services`: NetworkManager, BlueZ and power-profiles stubs vanish (half
  killed) and return ten times; the shell must read each returned daemon
  again without restarting. The IBus bridge's own `ibus-daemon` is killed
  five times under a focused field: typing continues, the bridge starts a
  replacement (never two daemons) and focuses its new input context. After
  `ibus exit` typing goes on without IBus and no daemon returns; a killed
  bridge is restarted by the compositor with its own new daemon, and
  nothing is left in the dead bridge's process group.
- `input`: 1,000 typed keys must arrive exactly once; 2,000 pointer moves;
  a held key's repeat must stop when focus leaves, not resume on refocus
  and not leak into the window that gains focus.
- `swipe`: 60 touchpad swipes interrupted (restarted, Escape mid-gesture,
  cancelled) must settle.
- `lock`: Super+L under an active popup grab, mid-swipe; no key, motion or
  press may reach the client while locked; unlocking with the PAM
  password restores typing.
- `shell`: the shell is SIGKILLed through its restart budget, then once
  more; the recovery overlay's relaunch must bring it back while a client
  survives and keeps input.

Every phase ends by proving the input path (Escape and Super change the
overview). PSS/RSS, fd and mapping counts for the compositor and its
descendants are sampled before and after each phase, per process and with
PSS split by mapping kind (heap, anonymous, shared memory, GPU, files), in
`metrics.jsonl`; a failing growth gate names the phase that grew most and
the process and kind that grew. Final PSS must stay within
warmup × 1.25 + 64 MiB, fds within warmup + 32 and mappings within
warmup × 1.25 + 1024. These diagnostic bounds catch unbounded growth;
they are separate from the GNOME performance targets in #503. A panic,
compositor exit, lost input response, orphaned window or hung worker
fails the lane. Pull requests touching the suite run ten churn rounds;
the nightly run uses 300.

Run it after building the compositor, GTK shell, shell host (IBus bridge)
and wallpaper helper:

```sh
cargo build -p tuna-compositor -p tuna-shell-gtk -p tuna-shell-host -p tuna-wallpaper-svg
scripts/tuna-stress --rounds 10 --out /tmp/tuna-stress-fresh
```

Use a fresh empty artifact directory for each run. Real output hotplug and
the VM endurance soak (`scripts/tuna-vm-soak`, [soak.md](soak.md)) are
separate lanes.

## Control decoder fuzzing

The `control decoder fuzz` workflow runs the control decoder targets, the
extension request-sequence target and the CUPS reply target
(`ipp_response`). The control decoder targets exercise both
arbitrary length-prefixed frames and mutated postcard bodies with a
generated valid length prefix. Successful decodes must re-encode into
another valid frame. Their seed inputs include a Hello, a truncated
varint, and an oversized declared frame.

Pull requests touching a fuzzed crate or the fuzz harness run each target for
60 seconds; the nightly lane runs each for 600 seconds. The address
sanitizer, five-second per-input timeout and 2 GiB RSS limit turn crashes,
hangs and runaway allocation into failures. Logs, the resulting corpus,
and crash artifacts are retained for 14 days. A found crash needs a small
regression test in the crate it hit before its fix is merged. The
`extension_sequence` target is documented in [Extension request-sequence fuzzing](#extension-request-sequence-fuzzing).

To reproduce locally, install the pinned tool and toolchain, then run:

```sh
rustup toolchain install nightly-2026-12-16
cargo install cargo-fuzz --version 0.13.2 --locked
cargo +nightly-2026-12-16 fuzz run control_body -- -max_total_time=60 -max_len=1048580 -timeout=5 -rss_limit_mb=2048
```

The `ipp_response` target (#1435) runs the same way over the CUPS reply
parsers in `crates/ipp`, `decode_response` and `parse_response_head`,
seeded from that crate's unit-test fixtures. The workflow runs it on pull
requests that touch `crates/ipp` or the fuzz harness, and nightly.

This covers the control decoders of #203; Wayland request handlers are
fuzzed live by the nested stress suite's `protocol` phase.

## Extension request-sequence fuzzing

The `extension_sequence` target (#1904) fuzzes what the shell does after
a valid hello instead of the frame decoder. It builds arbitrary
sequences of extension requests plus shell-side events (settings/registry
rescans, revocation, restart timers, manual restart, heartbeats and clock
jumps) and drives them through the real broker `Session` and the real
`crates/shell-gtk/src/extensions/registry.rs` lifecycle. After every
operation it asserts the shell's bounds hold: at most 8 live
contributions, at most 32 menu rows, bounded text and themed icon names,
a granted capability behind every contribution, and tray-superseding
rules only from running extensions that declared and still hold the
grant. A panic is a finding.

The target uses `arbitrary` for structured inputs and keeps the
broker/registry model in `fuzz/src/extension_sequences.rs`; the shell's
registry stays toolkit-free so the fuzz crate compiles it directly
(the GNOME `enabled-extensions` GVariant parse lives in the GTK module
that calls it). Pull requests touching `fuzz/`, `crates/extension/`,
the shell lifecycle registry, or the fuzz workflow run it for 60 seconds;
the nightly lane runs it for 600 seconds. The seed corpus includes an
empty input and named seeds for hello, contributions, quota, tray and
revocation.

Widgets are not fuzzed in the fuzz process (the GTK stack needs a
display). The `gtk-shell` lane's "Prove extension request sequences stay
bounded in GTK" step runs the `extensions::tests::headless_host_*` tests
under private X11/D-Bus. They build the real indicator, panel menu and
Quick Settings toggle widgets, including updates, moves between panel
boxes, area changes and removals, and drive a hostile sequence of quota
pressure, invalid icons/text/menus and 512 arbitrary updates. To run them
locally:

```sh
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET dbus-run-session -- xvfb-run -a env GDK_BACKEND=x11 TUNA_REQUIRE_DISPLAY=1 \
  cargo test --locked -p tuna-shell-gtk --bin tuna-shell-gtk extensions::tests::headless_host -- --test-threads=1 --nocapture
```
