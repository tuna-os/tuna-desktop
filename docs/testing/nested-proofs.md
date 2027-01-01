# Nested proofs, stress and fuzzing

The proofs that run the compositor and shell in a nested session, how to
write settings in them, and the stress and fuzzing suites.
Part of [running tests locally](../testing.md).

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
| `journey-package` | `scripts/check-deb-clean-install package-artifacts/*.deb ubuntu:26.04` | docker or podman | The package installs on a clean Ubuntu image with only its declared dependencies and every binary loads and reports the version; last, the packaged D-Bus activation file starts `tuna-identityd` on a private bus, and `WhoAmI` answers `NoAccount` without Online Accounts; the job writes `assertions.txt` (`G-IDENTITY-DEB`), uploaded as `identity-deb` |
| `desktop-proofs` | `scripts/tuna-app-content --artifacts "$RUNNER_TEMP/app-content-artifacts"` | `python3-venv`; the script installs Playwright and Chromium itself | Chromium maps as a Wayland client, tiles with Super+Left, closes with Alt+F4; uploaded as `app-content-shots` |
| `desktop-proofs` | `scripts/tuna-scroll-proof --artifacts "$RUNNER_TEMP/scroll-proof-artifacts"` | `python3-venv` | Scroll-mode strip: Super+Shift+T, Super+R, Super+Shift+wheel column focus, gap geometry; uploaded as `scroll-proof-shots` |
| `desktop-proofs` | `scripts/tuna-agent-proof --bin-dir "$CARGO_TARGET_DIR/debug" --artifacts "$RUNNER_TEMP/agent-proof"` | `python3-gi` | [Agent tools](../agent-testing.md) in a live session: controls clicked by role and name, `tuna-mcp` changing the running shell and undoing it, the `tuna-agent` MCP server; writes `assertions.txt`, uploaded as `agent-proof` |
| `desktop-proofs` | `scripts/tuna-agent-screen-proof --artifacts "$RUNNER_TEMP/agent-screen"` | `apparmor bubblewrap flatpak python3` | The [agent screen sandbox](../agent-screens.md) tried from inside: the user's files, sockets, keyring and network are out of reach, and the home goes with the screen; writes `assertions.txt` (`G-AGENT-SCREEN-*`), uploaded as `agent-screen` |
| `desktop-proofs` | `scripts/tuna-prompt-entries-proof --bin-dir "$CARGO_TARGET_DIR/debug" --artifacts "$RUNNER_TEMP/prompt-entries"` | `libpam-wrapper python3-gi` | The password prompts of polkit, a keyring, a network, a volume and the lock screen read as dots to assistive technology and answer as typed, polkit's dialog leaves the accessible tree while locked, and the lock shortcut locks whatever the shell is doing; writes `assertions.txt`, uploaded as `prompt-entries` |
| `desktop-proofs` | `scripts/tuna-accounts-portal-proof --bin-dir "$CARGO_TARGET_DIR/debug" --artifacts "$RUNNER_TEMP/accounts-portal"` | `apparmor bubblewrap dbus flatpak python3-gi xdg-desktop-portal` | The Accounts portal on a private bus with the real permission store, called by a bubblewrap app with a `/.flatpak-info`: consent asked once, refusal remembered, nothing after revocation, `SignIn`'s prefilled URL, no token in any reply; the dialog, identity service and browser launcher are stand-ins; writes `assertions.txt`, uploaded as `accounts-portal` |
| `desktop-proofs` | `cargo test --locked -p tuna-identityd --test contract` | `dbus` | The built `tuna-identityd` on a private bus: its binding is signed by the p2panda key and by the Matrix device key the homeserver publishes, a restart keeps both keys, WhoAmI carries the account's Matrix display name and avatar, a second person's daemon returns no key for a binding tampered with on the server, and with two Matrix accounts the one chosen with `SetAccount` is bound to the same p2panda key and stays bound after a restart; Online Accounts, the Secret Service and the homeserver are stand-ins; the job writes `assertions.txt`, uploaded as `identity` |
| `desktop-proofs` | `scripts/tuna-identity-live-proof --artifacts "$RUNNER_TEMP/identity"` | `dbus python3-venv`; the script installs Synapse itself (pinned by hash in `scripts/lib/synapse-requirements.txt`) | `tuna-identityd` against a real Synapse it starts on loopback, with two accounts and three machines: a peer's key is unverified before the user-signing signature a Matrix client makes after SAS, verified after it, and gone once the profile field is tampered with; a second machine restores the same key from 4S. Online Accounts and the Secret Service are stand-ins; fails if the server does not start or a live test is skipped. Locally: `just proof identity-live-proof`. Writes `synapse.log` and `live-test.log`, and appends G-IDENTITY-LIVE-VERIFY and G-IDENTITY-LIVE-RESTORE to `assertions.txt`, uploaded as `identity` |
| `desktop-proofs` | `scripts/tuna-accounts-flatpak-proof --bin-dir "$CARGO_TARGET_DIR/debug" --artifacts "$RUNNER_TEMP/accounts-flatpak" --browser CHROMIUM` | `apparmor bubblewrap flatpak openssl python3-gi xdg-desktop-portal-gtk`, `python3-venv` for Playwright's Chromium (pinned by hash in `scripts/lib/playwright-requirements.txt`), and what [`scripts/tuna-agent`](../agent-testing.md) needs | The Accounts portal in a nested session with an installed Flatpak built on the spot: the real Access dialog names the app and is allowed or denied with the pointer, nothing after revocation, `SignIn` opens Chromium with `login_hint` filled in, no token in any reply; only `org.tunaos.Identity1` is a stand-in; writes `assertions.txt`, uploaded as `accounts-flatpak` |
| `clouddrive-mount` | `cargo test --locked -p tuna-clouddrive --features mount-tests --test mount`, then `cargo test --locked -p tuna-clouddrive --test accounts --test follow a_mounted_folder`, and the two move tests of `--test accounts` | `fuse3`, `dbus`, and `/dev/fuse` | The FUSE mount of a cloud drive over the mock remote: listing and `stat` download nothing, opening downloads the whole file, offline fails and creates nothing, web-only items stay out; with `--placeholders` a new account folder is mounted again after a restart, a mounted folder is unmounted when its account is switched off and mounted again when it is back, a new folder that cannot be mounted stays a real writable one, and a mounted folder that cannot be mounted or moved back cannot be removed (G-CLOUDDRIVE-MOUNT); a service without the option moves a mounted folder back by one rename, finishes a move stopped after any step, and moves nothing if the mount point has files or a folder is not as recorded (G-CLOUDDRIVE-MOUNT-MOVE); online-only items list offline after a restart, inode numbers stay across a restart and a download, and a lost catalogue costs no local file (G-CLOUDDRIVE-MOUNT-CATALOGUE); writes and new files and folders are uploaded, writing an online-only file downloads it first and offline leaves nothing, conflicts keep both, local files are removed and renamed without changing anything remote, a save by renaming over an online-only file keeps both versions, folders that only this device has are removed and renamed, also during an upload without losing content, a rename cannot take their contents past the depth limit, stand-ins act as other local files, and symlinks are made and not synced, local files are hard-linked and stay protected under every name while open, no link takes the place of a file shown from the server and no symbolic link that of a hidden one, and removing and renaming server folders and online-only files, and linking online-only files, are refused (G-CLOUDDRIVE-MOUNT-WRITE); uploaded as `clouddrive-mount` |
| `clouddrive-mount` | `scripts/tuna-clouddrive-flatpak-proof --bin-dir "$CARGO_TARGET_DIR/debug" --artifacts "$RUNNER_TEMP/clouddrive-flatpak"`, after building `tuna-clouddrive` and its `flatpak-proof-server` and `flatpak-proof-app` examples | `apparmor bubblewrap flatpak python3-gi xdg-desktop-portal xdg-desktop-portal-gtk`, `fuse3` and `/dev/fuse` (a hosted runner: the container fleet has no FUSE), and what [`scripts/tuna-agent`](../agent-testing.md) needs | A Flatpak app without filesystem permissions picks an online-only file in a mounted drive folder through the file chooser, reads it, saves a change and a new file, and after a restart of the service reads both by their document-portal paths; the contents reach the WebDAV test server and no `.xdp-*` file does, and with the server unreachable the choice fails and creates no file (G-CLOUDDRIVE-MOUNT-FLATPAK). A second app with `--filesystem=home`, already running, reads a file of the drive by its real path across a `SIGKILL` and restart of the service (it reads the file or fails cleanly without hanging, as `steps.json` records, and a new launch reads it), and while the server holds the download of `slow.txt` the chooser, a document granted before and a new launch are recorded, and after the release the chooser gives the file with its content and no `.xdp-*` file is left or sent (G-CLOUDDRIVE-MOUNT-FLATPAK-LIVE); uploaded as `clouddrive-flatpak` |
| `gtk-shell-shard` | `TUNA_REQUIRE_PAM_WRAPPER=1 scripts/tuna-gtk-shell-proof --shard N --artifacts gtk-shell-artifacts`, N = 1 to 4 ([Proof shards](ci-lanes.md#proof-shards)) | gtk4-layer-shell (`scripts/ci-install-gtk4-layer-shell`), `xwayland pipewire wireplumber at-spi2-core python3-pyatspi fonts-cantarell ffmpeg libpam-wrapper` and the GStreamer PipeWire plugins; see the job for the full list | GTK shell panel, calendar, quick settings, overview, notifications, lock and unlock, AT-SPI trees; writes `assertions.txt` |
| `gtk-shell` | `scripts/tuna-scale-proof --artifacts gtk-shell-artifacts/scale` | as above | The same session at 150 percent scale; writes `assertions.txt` |
| `gtk-shell` | `scripts/tuna-slow-portal-proof --artifacts gtk-shell-artifacts/slow-portal` | as above | On a dbus-daemon bus whose portal activation hangs, the shell owns `org.gnome.Shell` within 15 s (40 s on GTK before 4.17, whose GtkApplication always waits on the inhibit portal) and makes no GDK portal call; writes `assertions.txt` |
| `gtk-shell` | `scripts/tuna-thunderbolt-proof --bin-dir <target>/debug --artifacts <dir>` | `bolt umockdev gir1.2-umockdev-1.0 python3-dbusmock`, as above | GNOME 51's Thunderbolt authorisation against the distribution's boltd over a umockdev Thunderbolt domain (emulated evidence, ADR 0008), with python-dbusmock's polkitd on a private system bus: G-THUNDERBOLT-UNAUTHORIZED, G-THUNDERBOLT-ENROLL (the shell's `EnrollDevice` reaches boltd and the device is authorized) and G-THUNDERBOLT-LOCKED; writes `assertions.txt` |
| `gtk-shell-smoke` | `TUNA_REQUIRE_PAM_WRAPPER=1 scripts/tuna-gtk-shell-proof --smoke-only --artifacts gtk-shell-smoke-artifacts` | as for `gtk-shell` | The merge queue's battery: bar, app windows, overview, lock and unlock through PAM; writes `assertions.txt` |
| `fedora-package` | `TUNA_PROOF_BIN_DIR=/usr/bin TUNA_REQUIRE_PAM_WRAPPER=1 scripts/tuna-gtk-shell-proof --smoke-only --artifacts fedora-package-artifacts`, after `make -f .copr/Makefile srpm outdir="$PWD/fedora-rpms" VERSION=1.0.0-beta.999`, `dnf builddep` + `rpmbuild --rebuild` of the source RPM and `dnf install` of the RPM (see the job) | as for `gtk-shell`, on Fedora 45 | The `gtk-shell-smoke` gates on the installed RPM; writes `assertions.txt` |
| `aur-package` | `TUNA_PROOF_BIN_DIR=/usr/bin TUNA_REQUIRE_PAM_WRAPPER=1 scripts/tuna-gtk-shell-proof --smoke-only --artifacts aur-package-artifacts`, after `scripts/tuna-aur-recipe --source-url "file://$PWD#commit=$(git rev-parse HEAD)" DIR`, `makepkg --syncdeps` in `DIR` and `pacman -U` of the package (see the job) | as for `gtk-shell`, on Arch Linux | The `gtk-shell-smoke` gates on the installed `tuna-desktop-git` package; writes `assertions.txt` |
| `nix-package` | `TUNA_PROOF_BIN_DIR="$PWD/nix-proof-bin" TUNA_REQUIRE_PAM_WRAPPER=1 scripts/tuna-gtk-shell-proof --smoke-only --artifacts nix-package-artifacts`, after `nix build .#nested` (see the job for `nix-proof-bin`) | as for `gtk-shell`, plus Nix with flakes | The `gtk-shell-smoke` gates on the session `nix run .#nested` starts; writes `assertions.txt`. Then `runa/nix nix-proof-bin/tuna-compositor`: that session starts Runa when no shell is named, with Nix's own Vulkan driver, and the GTK shell without one |
| `drm-smoke` | `scripts/tuna-drm-smoke --artifacts drm-smoke-artifacts` | `seatd jq ffmpeg kmod python3-evdev python3-gi gir1.2-gtk-4.0 gsettings-desktop-schemas acl`; run `scripts/ci-install-vkms` after `apt-get update` to ensure vkms for the running kernel | Hardware backend on the vkms virtual KMS device; needs `sudo` for `modprobe`, seatd, uinput and the card's seat ACL (`setfacl`, which a logind seat session would grant; the DRM lease device opens its own non-master fd) |
| `drm-smoke` | `scripts/tuna-idle-wakeups-proof --artifacts drm-smoke-artifacts/idle-wakeups --assertions drm-smoke-artifacts/assertions.txt` | as above, after `scripts/tuna-drm-smoke` (its vkms card and debug build) | Idle wakeup budget (#1542): a DRM session with `tuna-shell-gtk` left alone for 90 s, then every thread's voluntary context switches over 60 s; `tuna-compositor` and `tuna-shell-gtk` must each stay under 1 wakeup/s. `threads.txt` names the thread that broke it; appends D-IDLE-WAKEUPS to drm-smoke's `assertions.txt` |
| `drm-smoke` | `scripts/tuna-share-confirm-proof --artifacts drm-smoke-artifacts/share-confirm --assertions drm-smoke-artifacts/assertions.txt` | after `scripts/tuna-drm-smoke` (its vkms card); `sudo` for seatd, uinput, the card's ACL and the root-owned install; `python3-evdev`; a `dbus-daemon` that reports `ProcessFD` | Share confirmation (#3383, ADR 0020): the cloud drive service (a test build with sending on), `tuna-shell-gtk` and `tuna-compositor` on the DRM backend, installed root-owned side by side. A uinput keyboard's press on the confirming button sends the WebDAV test server one request; Cancel, a locked session, a missing prompter and an unchecked one send nothing. Appends G-CLOUDDRIVE-SHARE-PROMPT-CONFIRM to drm-smoke's `assertions.txt` |
| `drm-smoke` | `scripts/tuna-extension-memory-proof --artifacts drm-smoke-artifacts/extension-memory --assertions drm-smoke-artifacts/assertions.txt` | `jq dbus-user-session` and a running systemd user manager (any desktop login; CI uses `loginctl enable-linger`); needs neither vkms nor `sudo` | An extension's memory limit, enforced by the kernel (#1903): `crates/extension/tests/memory_limit.rs` runs in the user manager's `session.slice`, where the real broker launches an extension that takes 1 GiB; its scope's 512 MiB limit must kill it and the broker must count one failure. Appends D-EXTENSION-MEMORY to drm-smoke's `assertions.txt` |
| `drm-smoke` | `scripts/tuna-drm-dual --artifacts drm-smoke-artifacts/dual --assertions drm-smoke-artifacts/assertions.txt` | as above; Linux 6.19 or newer for vkms configfs (the job pins `ubuntu-26.04`) | Two connectors of a vkms configfs device: mirroring, disabling and kept layouts, workspaces on the primary only, the workspace slide and touchpad swipes per monitor, right-to-left swipes, mixed fractional/integer scale, the screenshot UI's per-monitor screen selectors; appends to drm-smoke's `assertions.txt` |
| `hotplug` | `scripts/tuna-hotplug-stress --rounds 4 --out hotplug-artifacts` | as for `drm-smoke`, plus `libpam-wrapper colord pipewire wireplumber gstreamer1.0-pipewire gstreamer1.0-tools xdg-desktop-portal-gnome`; Linux 6.19+ for vkms configfs (the job pins `ubuntu-26.04`) | Connector hotplug on vkms: outputs, window re-homing, a full unplug, lock, colord, screencast and tablet switch-monitor gates (see [Output hotplug storm](vm-proofs.md#output-hotplug-storm)); writes `assertions.txt` |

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
`grid-anim-samples-{next,off,next-again}.txt`. `G-GRID-PAGE-REDUCED` turns
the page both ways under Reduced Motion and keeps the same output in
`grid-anim-samples-reduced-{0,1}.txt`: the pages and dots must jump, the
200 ms arrow fades must finish, and the accessibility tree must show the
right arrows. That is Tuna's motion policy, not GNOME's: GNOME 51's
`appDisplay.js` does not consult reduced-motion. On mismatch the proof also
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
disabled-app restore, banner expansion and hover focus, date-menu card
expansion and activation, and date-menu media gates
(G-NOTIFY-LOCK, G-NOTIFY-LOCK-PIXELS, G-NOTIFY-LOCK-PUSH,
G-NOTIFY-LOCK-LIVE, G-NOTIFY-WAKE, G-NOTIFY-LOCK-MEDIA, G-NOTIFY-SOUND,
G-NOTIFY-RESTORE, G-NOTIFY-EXPANDED, G-NOTIFY-HOVER-FOCUS,
G-NOTIFY-LIST-EXPANDED, G-NOTIFY-LIST-ACTIVATE, G-NOTIFY-CALENDAR-MEDIA);
it needs pam_wrapper to unlock. The proof's `canberra-gtk-play` stand-in
records every event sound the shell asks for in `canberra-calls`, and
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

`D-CURSOR-PLANE-LANES` (P-IN-03, #1931,
[ADR 0015](../adr/0015-off-main-loop-hardware-cursor.md#as-built-the-flag-on-proof-passes))
runs DRM pointer proofs a second time with `TUNA_HW_CURSOR=1`:
`scripts/tuna-drm-dual` (`--artifacts drm-smoke-artifacts/dual-hw-cursor`),
`scripts/tuna-dock-monitors-proof`
(`--out hotplug-artifacts/dock-monitors-hw-cursor`),
`scripts/tuna-hotplug-stress --rounds 4`
(`--out hotplug-artifacts/stress-hw-cursor`), and, inside
`scripts/tuna-drm-smoke`, the pointer-settings and hot-corner sessions (lines
in `hw-cursor/assertions.txt`), `scripts/tuna-idle-wakeups-proof`
(`--artifacts drm-smoke-artifacts/idle-wakeups-hw-cursor`) and
`scripts/tuna-scroll-parity-proof`
(`--artifacts drm-smoke-artifacts/scroll-parity-hw-cursor`, with
`--assertions` in that directory). The `parity-ledger` job combines the six
files with `scripts/lib/drm_hw_cursor.py combine` into the one gate. To run a
pass locally, put `TUNA_HW_CURSOR=1` before the command and give it a fresh
directory. Only DRM-backend proofs read the flag; the nested ones do not, and
none of this measures performance.

`D-INPUT-THREAD` (P-IN-03, #1931, [ADR 0015](../adr/0015-off-main-loop-hardware-cursor.md))
runs in the `TUNA_HW_CURSOR=1` session below, before its other gates. It
requires a thread named `tuna-input` in the compositor
(`/proc/PID/task/*/comm`), which owns libinput there
(`crates/compositor/src/drm/input_thread.rs`). Turning on the mouse's
`natural-scroll` key must reach the emulated mouse's libinput state in
`input_devices`, unplugging the mouse must drop it there, and plugging it in
again must bring it back with the current keys. The key is then reset, so the
exact motion of the next gates is unchanged. The hot-corner sessions, which
run without the flag, must have no such thread. The gate says nothing about
the cursor during a stall; `D-CURSOR-STALL` does.

`D-CURSOR-PLANE` (P-IN-03, #1931, [ADR 0015](../adr/0015-off-main-loop-hardware-cursor.md))
runs its own session with `TUNA_HW_CURSOR=1` at scale 1 and moves the
uinput mouse. `scripts/lib/drm_cursor_plane.py` finds the card's cursor
plane by its KMS `type` and reads it from debugfs
(`/sys/kernel/debug/dri/N/state`, as root; the script mounts debugfs when it
is missing). The gate requires a framebuffer on that plane, the same
position there as in the compositor state's `cursor_planes`, and 140,100 px
of motion to move it by exactly that much. Twenty moves may draw at most ten
frames, where the composited cursor repaints for each. A card without a
cursor plane fails the gate. The main loop runs throughout, so this does not
prove that the cursor survives a stall.

`D-CURSOR-STALL` (P-IN-03, #1931) proves that in the same session. The script
writes `3000` to the session's `TUNA_PROOF_STALL_FILE`, and the compositor's
main thread sleeps that long, between a `main loop stall begin` and a `main
loop stall end` log line. The gate injects 40,30 px of motion during the sleep
and requires the kernel's plane to have a framebuffer and to have moved by
exactly that much: the input thread moves it
(`crates/compositor/src/drm/cursor_thread.rs`). It fails if the stall ended
before the plane was read. After the stall the pointer and the plane must be
at that same position, so no motion was lost or counted twice. The kernel's
state during and after the stall is kept as `cursor-stall-kernel-during.txt`
and `cursor-stall-kernel-after.txt`. vkms is not a physical device under
memory pressure; that check is still open (ADR 0015 slice (d)).

`D-CURSOR-CONSTRAINED` (P-IN-03, #1931) runs last in that session and proves
that the input thread leaves the plane alone when it must. It repeats the
3000 ms stall and the 40,30 px of motion three times, and reads the kernel's
plane before each stall ends:

- Pointer lock: a fullscreen client
  (`crates/compositor/examples/tuna-pointer-lock-client.rs`) holds a
  `zwp_locked_pointer_v1` with the theme's `default` cursor on the plane. The
  plane must stay at its exact position, also after the main loop has taken
  the queued motion.
- Control: SIGUSR1 makes the client destroy the lock. The same motion must now
  move the plane by exactly that much, or the first part could not fail.
- Lock screen: `org.gnome.ScreenSaver.Lock` must take the pointer off the
  plane (`fallback` `locked` in `cursor_planes`, no framebuffer in the
  kernel). The plane must have no framebuffer during and after the stall, and
  the session must still be locked.

Each stall counts only log lines newer than its request
(`scripts/lib/drm_main_loop_stall.sh`, unit-tested in
`scripts/tests/test_drm_dual.py`). The kernel's states are kept as
`cursor-constrained-kernel-*.txt`.

`D-CURSOR-SCALED` (P-IN-03, #1931) runs its own session after
`D-SCANOUT-COST`, with `TUNA_HW_CURSOR=1` and `TUNA_SCALE=2`. It requires the
output to be half the mode in logical pixels and a framebuffer on the kernel's
cursor plane. 140,100 logical px of injected motion must move that plane by
280,200 physical pixels, and 40,30 px during a 3000 ms main-loop stall by
80,60. vkms has one output and this gate one integer scale; fractional scales
are covered by unit tests only. The kernel's states are kept as
`cursor-scaled-kernel-*.txt`.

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

`D-SCANOUT-COST` (P-SY-09, #1045) proves the tool for that measurement.
`scripts/lib/drm_frame_cost.py` takes two samples of the compositor and prints
its CPU time and GPU engine time per client frame as JSON. The client reports
its frames 30 at a time, so each sample is taken right after a report.
`boundary_ms` says how late at most. The gate samples the client above for 5
seconds while it is scanned out directly, then starts one more session, equal
but for `TUNA_DIRECT_SCANOUT`, and samples the same client composited. The two
results are kept as `scanout-cost-direct.json` and
`scanout-cost-composited.json`. The first must be `direct` and the second
`composited`, both with client frames and CPU time. The GPU status must match
the driver's fdinfo: without `drm-engine-*` counters it is `unavailable` with
nulls, never zero. The gate sets no threshold and does not compare the two,
because CI runners are noisy and vkms renders in software. Its figures are not
a GPU measurement; [the steps for one](#measuring-direct-scanout-on-a-physical-gpu)
are below.

`D-CURSOR-COST` (P-SY-09, #1045) proves the same tool's pointer
half. With `--motion` there is no client: the sampler adds an emulated mouse of
its own, puts the pointer over the desktop and moves it back and forth for 5
seconds. It reports CPU and GPU time per second and per injected motion event,
the frames drawn, and where the pointer was after every batch of motion. The
gate takes one sample in the `D-CURSOR-PLANE` session, which must read `plane`,
and one in a session without `TUNA_HW_CURSOR`, which must read `composited`.
Both must be complete, with all the motion counted and CPU time. It sets no
threshold and does not compare them. The results are kept as
`cursor-cost-plane.json` and `cursor-cost-composited.json`. The unit tests
(`scripts/tests/test_drm_frame_cost.py`) also run `scripts/tuna-drm-cost`
against stand-in binaries.

`D-VRR` (P-DS-02, #2659) runs in the same session, which also sets
`TUNA_VRR=1`, while that client is fullscreen. vkms reports no variable
refresh rate, so the gate proves only that the flag is harmless there: the
state file's `vrr` says `unsupported` and off, and 60 more client frames
reach the plane. Sessions without the flag must report no `vrr`. If a later
vkms does report support, the gate requires VRR on while the window is
fullscreen and off afterwards. When VRR goes on and off is unit-tested
(`crates/compositor/src/drm/vrr.rs`); VRR itself needs a physical monitor.

`D-SCANOUT-TRANCHE` (P-SY-09, #1045) checks the linux-dmabuf hint in that
same run. The state file's `direct_scanout[].tranche` lists the layouts that
both the renderer and the output's primary plane read. It must contain
XRGB8888 with the LINEAR modifier, which the client allocates and the plane is
reading. If the compositor offers linux-dmabuf version 4 or later, the client
asks for its surface's feedback: the latest must have a scanout tranche with
that layout while it is fullscreen, and none after SIGUSR1. If the renderer
names no device, the global stays at version 3, which carries no feedback. The
pass message then says that delivery to the client was not exercised; the
headless tests in `crates/compositor/tests/protocols.rs` cover it.

`D-TEARING-CONTROL` (P-SY-09, #2660) checks the same session, which also sets
`TUNA_TEARING_CONTROL=1`. `scripts/lib/drm_async_flip.py` asks the kernel for
the card's async page flip capabilities. vkms has none, so the client must
not have been offered `wp_tearing_control_manager_v1`, and the state file must
count none of its direct frames as flipped async. If vkms ever gains async
page flips the gate fails, to be extended. Tearing itself needs a physical
GPU: there the same client asks for async flips, and `async_frames` and
`async_refused` under `direct_scanout` in the state file count them.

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
- `D-LEASE-CONFIGURED` (P-SY-09, #364): `ApplyMonitorsConfig` with B in
  `monitors-for-lease` turns B off, keeps it listed with `is-for-lease` and
  offers it alone over `wp_drm_lease_device_v1`; off without the property it
  is not offered. A client leases it and gives it back while A scans out;
  kept on the dialog, `<forlease>` makes the next session offer it; extending
  to B while a client scans out on the lease ends it and relights B;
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
- `D-SCREENSHOT-WINDOWS-MULTI` (P-SY-05): the same monitors, a marker
  client on B and a focused window on A; Print, W and Enter save A's
  window alone; a click in the middle of B (where B's own window
  selector puts its one window) and Enter save the marker window alone at
  scale 2; Right, and Right then Left, move the check to B's window and
  back. Each saved PNG is the window's logical size times its monitor's
  scale.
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

### Measuring direct scanout on a physical GPU

One run takes both of #1045's measurements, direct scanout and the cursor
plane, on real hardware. It has not been
done yet. Use one monitor at its usual mode, close other programs that use the
GPU, install `python3-evdev` (the system `python3`'s, which sudo also runs),
and build in the checkout:

```sh
cargo build --release -p tuna-compositor -p tuna-shell-gtk
cargo build --release -p tuna-compositor --example tuna-scanout-client
```

Then:

1. Find the GPU's card with `ls -l /dev/dri/by-path/`. The monitor must be
   connected to that card.
2. Log in on a spare VT (Ctrl+Alt+F3) as an ordinary user and go to the
   checkout.
3. Run this with that card. It asks for your sudo password once, takes about
   three minutes and shows a plain fullscreen window twice, then a moving
   pointer twice. Do not touch the mouse or keyboard meanwhile.

   ```sh
   scripts/tuna-drm-cost /dev/dri/card1 "$HOME/drm-cost"
   ```
4. Attach the files of the output directory to #1045: `summary.txt` and the
   four `*-cost-*.json`. If `summary.txt` has a case with no result, attach
   that session's `sampler-*.log`, `compositor-*.log` and `client-*.log` too.
   Read the logs before you post them.

[`scripts/tuna-drm-cost`](../../scripts/tuna-drm-cost) starts four
compositor sessions at scale 1, each with its own D-Bus session under
[`tuna-proof-session`](../../scripts/lib/tuna-proof-session). sudo runs only the
emulated mouse (`scripts/lib/tuna-uinput-pointers.py`), never the compositor. A case
that fails does not stop the others.

| File | Session | Load |
| --- | --- | --- |
| `scanout-cost-direct.json` | `TUNA_HW_CURSOR=1`, `TUNA_DIRECT_SCANOUT=1` | fullscreen client |
| `scanout-cost-composited.json` | `TUNA_HW_CURSOR=1` | fullscreen client |
| `cursor-cost-plane.json` | `TUNA_HW_CURSOR=1` | pointer motion |
| `cursor-cost-composited.json` | neither flag | the same pointer motion |

For direct scanout, compare `gpu.ms_per_client_frame` and
`cpu.ms_per_client_frame`, direct against composited. For the cursor, compare
`ms_per_second` and `ms_per_motion_event` of `cpu` and `gpu`, plane against
composited. `TUNA_HW_CURSOR=1` also moves libinput to its own thread, so the
cursor comparison includes that change as well as the plane.

Before comparing, check:

- `scanout.mode` in the first file should be `direct`. The client allocates
  LINEAR dumb buffers, which some GPUs refuse to scan out. The file then says
  `composited`, and `scanout.fallback` gives the reason (`Refused`). Post that
  as it is: it is a result, not a failed run.
- `pointer.mode` should be `plane` in the third file and `composited` in the
  fourth. A plane the driver refuses reads `composited`, with the reason in
  `pointer.fallback`. That too is a result.
- `gpu.status` is `unavailable` if the driver has no `drm-engine-*` time
  counters in `/proc/PID/fdinfo`. That run gives the CPU cost only.
- `status` is `incomplete` if the GPU readings could not be compared, the
  frames were partly direct, the pointer's mode changed or motion was lost.
  `gpu.reasons`, `scanout`, `pointer` and `received_events` say why; run it
  again.

Every session writes the state file as it goes, so the CPU figures include
that cost on both sides. Compare them with each other, not with other programs.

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
`crates/shell-common/src/test_settings.rs`. `SettingsFixture::new(xml)`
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

The job also replaces the installed GTK 4 packages with
`4.22.4+ds-0ubuntu0.2+tuna1`, which corrects the AT-SPI `Contains` comparison
that `G-ORCA-SPEECH-MOUSE-REVIEW` needs. The same factory builds it at
`84a03bcc129e3909bc32f1aab30036bc4bc09eaa`. A cold build takes about 50 minutes,
so the packages are cached under that commit. `native-gtk4-package.txt` records
the commit, the DEB SHA-256 values and the installed versions;
`native-gtk4-factory.log` exists only when the run built them. The job fails
when another version is installed.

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
[greeter.md](../greeter.md)) on that Orca with the same speech-dispatcher capture,
into `orca-speech-artifacts/greeter`; the gtk-shell job's Orca 46 cannot run it.

The separate `gnome-orca-reference` workflow records GNOME 51's own Orca with
`scripts/tuna-gnome-reference --orca`. What it said at each step, with the
package versions, is in its `record` job log and check summary. The dash gate
(`G-ORCA-SPEECH-DASH`) takes its string from there, and the calendar gate
(`G-ORCA-SPEECH-CALENDAR`) is compared with it, as are the top bar, search,
window previews, app grid tiles, quick settings, Alt+Tab and notification gates
(run 51472733960; the differences are in
[P-A11Y-06](../parity/P-A11Y-06.md)). Run a Command and the lock screen, up to
typing in the unlock prompt, are compared with run 51635268514. GDM is a stub
there and no unlock is recorded ([P-A11Y-06](../parity/P-A11Y-06.md) lists the
limits). The Log Out dialog is compared with run 51836873284, which opened it
over D-Bus with stub services, so the power-menu row is not compared. The keyring
prompt is compared with run 51852432160, which typed nothing and did not unlock.
The recording is a reference and qualifies nothing by itself.

`G-ORCA-SPEECH-CLOCK` needs the top bar clock's text spoken when Right reaches
"Date and Time", in the format the session's `clock-*` settings give (the proof
turns `clock-show-seconds` off). Orca also speaks the new text when the minute
turns while the clock has the keyboard, so the proof presses Right 2 to 25
seconds into a minute and accepts only that minute's text, heard before it ends.

`G-ORCA-SPEECH-SEARCH` also needs the default search result announced while the
query is typed, before any key moves into the results, and requires it to be the
result Shift+Tab then returns to. Which app that is follows discovery order.

This factory revision includes the executable-mode fix from
[`tunaos-packages#960`](https://github.com/tuna-os/tunaos-packages/pull/960).
The workflow executes the runner directly through `env`; the factory tracks
that entry point as `100755` and tests direct execution with Bats.
A pin before that fix stopped native builds with exit 126. The pin must also
include [`tunaos-packages#1379`](https://github.com/tuna-os/tunaos-packages/pull/1379):
older factories read package indices from `repo.tunaos.org`, which is gone.

## Dictation input method

`just proof dictation-proof` (`scripts/tuna-dictation-proof`, which
builds `tuna-dictation` first) runs the dictation IBus engine (#1915,
[dictation.md](../dictation.md)) on a private `ibus-daemon` inside
`dbus-run-session`, with a stand-in `hex` on `PATH`
(`scripts/lib/tuna-dictation-hex`). A libibus input context
(`scripts/lib/tuna-dictation-client.py`) checks that the component is
listed (G-DICTATION-LISTED) and that ordinary keys pass through
(G-DICTATION-KEYS). F9 must show "Listening…" and F9 again
"Transcribing…", and what Hex answers must be committed
(G-DICTATION-COMMIT). The properties must follow the state
(G-DICTATION-PROPERTIES), focus-out must cancel the recording
(G-DICTATION-CANCEL), and with no speech model nothing is recorded while it
is downloaded (G-DICTATION-SETUP). `tuna-dictation-engine --prepare` must
start a Hex that is not running and download its model
(G-DICTATION-PREPARE), and try a failed download again
(G-DICTATION-RETRY). From another input source,
`tuna-dictation-engine --toggle` (what the shells' dictate key runs) must
do nothing while `enabled` is off, and with it on must listen, commit the
text and give the input source back, and change nothing without a focused
field (G-DICTATION-GLOBAL). It needs `ibus`, `gir1.2-ibus-1.0` and
`python3-gi`. No Hex, microphone or speech model is involved.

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
the VM endurance soak (`scripts/tuna-vm-soak`, [soak.md](../soak.md)) are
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
`crates/shell-common/src/extensions/registry.rs` lifecycle. After every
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
