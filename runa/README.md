# Runa Tuna

Tuna Desktop's shell drawn with [Rune](https://github.com/anomalyco/rune) and
[rune-adwaita](https://github.com/hanthor/rune-adwaita) instead of GTK. It is the default
shell ([ADR 0027](../docs/adr/0027-rune-shell.md)); the GTK shell is deprecated and starts where Runa can't draw.

> **An agent has reviewed its lock screen and password dialogs for security, in nested and headless
> sessions only** ([what it found](../docs/adr/0025-runa-lock-screen.md#what-the-review-found); what
> holds: [lock screen](../docs/spec/runa/lock-screen.md), [dialogs](../docs/spec/runa/prompts.md)).
> A person's audit, and a graphics card reset on real hardware while it is locked (#3197), are still open.

It has the top bar, quick settings with sound, networks, Bluetooth and the power menu, the calendar
with notifications, banners, the overview with search, dash, app grid and window previews, Alt+Tab,
the window menu, dialogs, GNOME's shortcuts, the on-screen display, the lock screen, and the
questions of polkit, networks, keyrings and apps that want a permission. [What is missing](../docs/spec/runa/surfaces.md) is
listed surface by surface.

[Tuna Settings](https://github.com/hanthor/rune-adwaita/tree/main/apps/tuna-settings), also drawn
with Rune, is its settings app: quick settings open it at the panel they are about, and GNOME
Settings leaves the app grid. `cargo build` makes both programs, with one copy of Rune. Without `tuna-settings` installed, GNOME Settings opens as before.

## Run it

It needs Rust 1.99, the headers of GLib and PipeWire, libclang, `libxkbcommon-x11`, a Vulkan driver
(Mesa's lavapipe will do), and the Adwaita icons and Adwaita Sans font.

```sh
cargo build -p tuna-compositor         # in the repository's root
runa/setup                             # fetches Rune and patches it for menus from a panel
cd runa && cargo build && cd ..
TUNA_SHELL_BIN=$PWD/runa/target/debug/runa-tuna target/debug/tuna-compositor
```

The packages install `runa-tuna` and `tuna-settings` beside `tuna-session`, which starts them. They
require Mesa's lavapipe, which draws Runa with the processor where the graphics card has no Vulkan driver.
When Runa fails three times before it has drawn its top bar, as without any driver, the GTK shell starts
in its place (`src/guard.rs`). `TUNA_SHELL_BIN=tuna-shell-gtk` asks for that shell.

The overview's dash has 32 px icons on a monitor up to 1366 wide and 64 px ones above that.
`RUNA_DASH_ICON=64` sets the size on every monitor.

An image whose Tuna Desktop package is older than that can add Runa as a second session with
[`data/runa.desktop`](data/runa.desktop) in `/usr/share/wayland-sessions`, or replace the package's own with
[`data/tuna.desktop`](data/tuna.desktop).

To have the Matrix set up in the app grid, install
[`data/org.tunaos.MatrixSetup.desktop`](data/org.tunaos.MatrixSetup.desktop) in
`/usr/share/applications`.

Without a display, use [`tuna-agent`](../docs/agent-testing.md). It takes a folder with the two
programs, where Runa goes by the GTK shell's name:

```sh
mkdir -p /tmp/runa-bin
ln -sf $PWD/target/debug/tuna-compositor /tmp/runa-bin/tuna-compositor
ln -sf $PWD/runa/target/debug/runa-tuna /tmp/runa-bin/tuna-shell-gtk
scripts/tuna-agent start --bin-dir /tmp/runa-bin
scripts/tuna-agent click "toggle button:Activities"
scripts/tuna-agent screenshot
```

## Check it

```sh
cd runa && cargo test                  # state and views, without a display
runa/parity target/debug runa/target/debug/runa-tuna --out target/runa-parity --check
runa/accessible target/debug runa/target/debug/runa-tuna  # by accessible ID and keyboard
runa/speech target/debug runa/target/debug/runa-tuna      # what Orca says; needs Orca 50; CI runs it
runa/programs target/debug runa/target/debug/runa-tuna    # org.gnome.Shell, and keys of other programs
runa/controls target/debug runa/target/debug/runa-tuna    # quick settings, with stand-ins for their services
runa/windows target/debug runa/target/debug/runa-tuna     # the menu of a window, Alt+Tab's pictures, and one that hangs
runa/window-menu target/debug runa/target/debug/runa-tuna # the pointer on the window menu
runa/defaults target/debug runa/target/debug/runa-tuna    # with what Ohio switches on for everybody
runa/wallpaper target/debug runa/target/debug/runa-tuna  # the wallpaper's menu, blur of the bar and the dash
runa/effects target/debug runa/target/debug/runa-tuna     # what settings and keys have the compositor do
runa/aids target/debug runa/target/debug/runa-tuna        # hover click, keyboard aids, sensors, the gauge, an IBus engine
runa/marks target/debug runa/target/debug/runa-tuna target/debug       # what extensions hear and mark, and their window
runa/dictation target/debug runa/target/debug/runa-tuna target/debug/tuna-dictation-engine  # types what was said
runa/tree target/debug runa/target/debug/runa-tuna        # its accessible tree beside GNOME's
runa/looks target/debug runa/target/debug/runa-tuna       # fonts, icons, colours, high contrast, large text, scroll bars
runa/mirrored target/debug runa/target/debug/runa-tuna    # for languages read from right to left
runa/suggestions target/debug runa/target/debug/runa-tuna # words over the on-screen keyboard, never of a password
runa/locks target/debug runa/target/debug/runa-tuna       # tries to get past the lock screen
runa/lock-options target/debug runa/target/debug/runa-tuna # smart cards, fingerprints, web login: each way to unlock
runa/lock-parts target/debug runa/target/debug/runa-tuna  # notifications, menus and keyboard of the lock screen
runa/prompts target/debug runa/target/debug/runa-tuna     # passwords and permission
runa/consent target/debug runa/target/debug/runa-tuna     # the Accounts portal's question; needs root or sudo
runa/matrix target/debug runa/target/debug/runa-tuna      # finishing a Matrix account's set up; needs root or sudo
runa/policy target/debug runa/target/debug/runa-tuna      # when it locks, and what an administrator allows
runa/leaving target/debug runa/target/debug/runa-tuna     # switching users, and what a restart asks
runa/wellbeing target/debug runa/target/debug/runa-tuna   # screen time, breaks, microphone and camera switches
runa/speakers target/debug runa/target/debug/runa-tuna    # the compressor for built-in speakers, with real sound
runa/microphones target/debug runa/target/debug/runa-tuna # noise cancellation for one microphone of two
runa/parent target/debug runa/target/debug/runa-tuna      # the apps and the time a parent allows, and tries to get past that
runa/scrolling target/debug runa/target/debug/runa-tuna   # the scrolling layout, the offer of its tour, the coding agent's key
runa/requests target/debug runa/target/debug/runa-tuna   # pictures and colours of the screen for apps, through GNOME's portal
runa/screenshot-windows target/debug runa/target/debug/runa-tuna # the screenshot tool's Window mode lists the open windows
runa/screenshot-request target/debug runa/target/debug/runa-tuna # apps' screenshot requests are served, and only to the compositor
runa/tours target/debug runa/target/debug/runa-tuna       # each step of the tours, with keys and the pointer
runa/welcome target/debug runa/target/debug/runa-tuna     # what a new user is offered, and what comes of it
runa/cloud target/debug runa/target/debug/runa-tuna       # what cloud drives ask before they upload, remove or share files
runa/methods target/debug runa/target/debug/runa-tuna     # passwords beside an input method
runa/touch target/debug runa/target/debug/runa-tuna       # a finger on the app grid and a folder
runa/settings target/debug runa/target/debug/runa-tuna    # with Tuna Settings
runa/fallback target/debug runa/target/debug/runa-tuna    # a computer with only the software driver, and one without Vulkan
runa/nix "$(nix build --no-link --print-out-paths .#nested)/bin/tuna-nested"  # the Nix package's session
runa/monitors runa/target/debug/runa-tuna runa/target/debug/examples/lock-says       # unplugs monitors, under sway
runa/restore target/debug runa/target/debug/runa-tuna     # Tuna Settings comes back after a logout
runa/previews target/debug runa/target/debug/runa-tuna    # an app's windows beside its icon in the dock
runa/docks runa/target/debug/runa-tuna runa/target/debug/examples/lock-says          # a dock on every monitor or a chosen one, under sway
runa/lock-monitors runa/target/debug/runa-tuna runa/target/debug/examples/lock-says  # locks several
runa/gpu target/release runa/target/release/runa-tuna     # costs on a real GPU
runa/card target/release runa/target/release/runa-tuna    # on a virtual card (CI: loads a kernel module)
```

`prompts` and `restore` also need `cargo build -p tuna-compositor --example shortcut-inhibit-client`, and
`monitors`, `docks` and `lock-monitors` `cargo build --example lock-says` in `runa`.

`parity` runs both shells side by side, takes the same screenshots of each and compares them. It
takes about a minute and needs `tuna-shell-gtk` built too. `scripts/lib/runa-parity-tests.py` tests
what it reports, and `runa-gpu-tests.py` what `runa/gpu` does. See
[parity.md](../docs/spec/runa/parity.md) and [gpu.md](../docs/spec/runa/gpu.md).

## Move to a newer Rune

Rune has no releases, and Runa gets it with rune-adwaita's patches, so the two move together:

1. Choose a rune-adwaita revision whose `Cargo.toml` pins the Rune you want. Moving Rune alone
   doesn't work: `runa/setup` stops when the two differ.
2. In `runa/Cargo.toml`, change every Rune and rune-adwaita revision: `rune`, `adw` and
   `tuna-settings`.
3. Run `runa/setup`. It applies every `rune-adwaita/patches/rune-*.patch`, not only the one for
   popup menus, in the order of their names, then `optional/rune-wayland-surface-facts.patch`, and then
   every `runa/patches/rune-*.patch`. rune-adwaita gets any `runa/patches/adwaita-*.patch`, which go
   once the revision has their change.
4. If a patch no longer applies, fix it in rune-adwaita: apply it to the new Rune with
   `git apply --3way` or `--reject`, resolve the conflicts, write the patch again from `git diff`
   and commit that there. If Rune now does what a patch added, delete the patch. Then go back to
   step 1 with the new rune-adwaita revision. Don't edit the checkouts in `.deps/`: the next move of a pin
   overwrites them.
5. Refresh `runa/Cargo.lock`: `cd runa && cargo update -p rune -p rune-adwaita -p tuna-settings`.
6. Run `cd runa && cargo test`, then `runa/parity` as under [Check it](#check-it).

## Where things are

| | |
|---|---|
| `src/core.rs` | The session thread: compositor socket, settings, notifications, apps |
| `src/session.rs` | The state it publishes and the commands it takes |
| `src/surfaces.rs` | The layer-shell surfaces, and when each is shown |
| `src/bin/tuna-settings.rs` | Tuna Settings; the app itself is in rune-adwaita |
| `src/guard.rs` | Starts the GTK shell where Runa can't draw |
| `src/panel.rs`, `overview.rs`, `popups.rs`, `dialogs.rs`, `prompt.rs`, `share_prompt.rs`, `lock.rs` | What is in them |
| `src/lock_*.rs` | The other parts of the lock screen: its bar, keyboard, notifications, login options and swiping |
| `src/grid.rs`, `dash.rs`, `sheet.rs`, `results.rs` | More of the overview: the app grid, what the dash does, folders and app menus, what search providers find |
| `src/launcher.rs` | Pinned apps, folders and the order of the grid, and what menus and drags do with them |
| `src/drag.rs`, `keynav.rs` | Dragging apps, and the keyboard between the overview's surfaces |
| `src/power.rs`, `switch_user.rs` | Ending the session, and the way to the login screen |
| `src/services.rs`, `shortcuts.rs`, `auth.rs`, `prompts.rs` | Sound, networks and the like; keys; the lock's questions; those of other programs |
| `src/mic_tuning.rs` | Which microphones get noise cancellation ([docs](../docs/noise-cancellation.md)) |
| `src/speaker_tuning.rs`, `audio_filter.rs` | Which speakers get the compressor ([docs](../docs/speaker-compression.md)), and the PipeWire filters that Runa runs |
| `adw::shell` in rune-adwaita | How it looks: sizes, colours and parts. Fix looks there |

To work on both repositories at once, put this in a `config.toml` in a new folder
`.cargo` inside `runa/` (ignored by git):

```toml
[patch."https://github.com/hanthor/rune-adwaita"]
rune-adwaita = { path = "/path/to/rune-adwaita/crates/rune-adwaita" }
tuna-settings = { path = "/path/to/rune-adwaita/apps/tuna-settings" }
```

More: [RFC 0001](../docs/rfc/0001-runa-tuna.md),
[ADR 0029](../docs/adr/0029-runa-tuna-proof-of-concept.md), [the specs](../docs/spec/runa/README.md).
