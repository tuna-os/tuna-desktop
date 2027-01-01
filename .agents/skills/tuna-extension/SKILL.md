---
name: tuna-extension
description: Write, port, test and ship a Tuna Desktop extension (extension API v1, the out-of-process `tuna-extension` SDK). Use when asked to add a top-bar indicator or menu, a Quick Settings toggle, notifications or tray superseding as an extension; to port a GNOME Shell extension to Tuna; or to debug an extension the shell turned off.
---

# Writing a Tuna Desktop extension

A Tuna extension is a **separate Rust program** plus a **TOML manifest**.
The shell starts it with a socket pair on standard input. The extension
draws only bounded, declarative pieces through capabilities it declares.
It never runs inside the shell, and it never gets a display connection.

Source of truth, read before you write code:

- `docs/extensions.md`: manifest keys, capabilities, protocol, limits,
  process environment, settings pages.
- `docs/extension-ports.md`: how GNOME Shell extensions map to Tuna, and
  the per-port notes.
- `crates/extension/src/{sdk,protocol,manifest,capability,limits}.rs`:
  the SDK and the exact wire types. When this skill and the code disagree,
  the code wins. Fix this skill in the same PR.
- References: `crates/extension/src/bin/hello.rs` (the sample: an
  indicator, a toggle with a menu, a notification) and
  `crates/extension-ports/src/agent_quota.rs` with
  `src/bin/agent_quota.rs`. Ports of Dakota's GNOME extensions are in
  tuna-os/ohio `extensions/`.

## 1. Decide where the behaviour belongs

Pick one before you write anything. `docs/extension-ports.md` ("There are
three homes") is the rule:

| Home | Choose it when |
|---|---|
| **Tuna extension** (this skill) | The feature is an indicator, panel menu, Quick Settings toggle, notifications, or hiding an app's tray icon, driven by some daemon, file or command |
| **Built-in** (`runa/`; the GTK shell in `crates/shell-gtk` is deprecated, fixes only) | Core desktop behaviour, or anything that needs shell internals: restyling shell widgets, input, window management, search ranking |
| **Not possible in v1** | Input, clipboard, pixels, window contents, layout requests, search providers, layer-shell surfaces. Say so and stop. Don't fake it with a built-in in an extension PR |

API v1 has exactly five capabilities:

| Capability | Gives |
|---|---|
| `add-indicator` | A top-bar icon/label that reports presses, or a status icon inside the Quick Settings button (`area`) |
| `add-panel-menu` | A top-bar button opening a menu of rows, with an optional box and position |
| `add-quick-settings-toggle` | A Quick Settings toggle, optionally with a menu |
| `send-notification` | Rate-limited shell notifications |
| `supersede-tray-items` | Hide named StatusNotifier items while it runs |

If the request needs anything else, it is not a v1 extension.

## 2. Where the code goes

- **An extension for Bluefin or Dakota parity:** tuna-os/ohio's
  `extensions/`, never this repository. The layout is the same.
- **One Tuna itself ships:** the `tuna-extension-ports` crate.
  - Logic goes in `crates/extension-ports/src/<name>.rs`, as pure
    functions with unit tests.
  - A thin binary goes in `crates/extension-ports/src/bin/<name>.rs`,
    added as a `[[bin]]` named `tuna-ext-<name>` in
    `crates/extension-ports/Cargo.toml`.
  - The manifest goes in `share/tuna/extensions/org.tuna.extensions.<Name>.toml`,
    with `exec = "/usr/libexec/tuna-extensions/tuna-ext-<name>"`.
- **A third-party or personal extension:** its own crate depending on
  `tuna-extension` (`crates/extension`). Install the manifest in
  `~/.local/share/tuna/extensions/`. There, `exec` may be relative to the
  manifest's directory.

Ids are reverse-DNS. Tuna's own use `org.tuna.extensions.<Name>`, and the
manifest file name must be `<id>.toml`.

## 3. The manifest

```toml
# What it does, and which GNOME extension it replaces (docs/extension-ports.md).
id = "org.tuna.extensions.Example"
name = "Example"
description = "One sentence, plain text"
exec = "/usr/libexec/tuna-extensions/tuna-ext-example"
api = 1
capabilities = ["add-quick-settings-toggle", "send-notification"]
license = "GPL-3.0-or-later"
gnome-uuid = ["example@author.github.io"]   # ports: the GNOME uuid(s) replaced

# Only with supersede-tray-items; every named field must match.
# [[supersedes-tray-item]]
# id = "example"
# process = "example"

# Optional settings page in the Extensions window (docs/extensions.md,
# "Settings pages in the manifest").
# [settings]
# schema = "org.gnome.shell.extensions.example"
# [[settings.row]]
# key = "show-label"
# title = "Show Label"
```

Rules that bite:

- **Unknown keys or capability names make the manifest invalid.** There
  are no typos-with-defaults.
- A request for a capability you did not declare **closes the
  connection** and counts as a crash. Declare every capability you send.
- `gnome-uuid` drives settings migration: the extension is enabled exactly
  when the user had that GNOME extension enabled. Ports must list it, and
  `crates/extension-ports/tests/manifests.rs` checks that.
- Settings rows need a key of an installed schema. Ports read upstream's
  GNOME schema in place (`share/tuna/extensions/schemas`), so existing
  users keep their settings.

## 4. The program

Start from this skeleton. It is the shape every shipped port has:

```rust
//! `tuna-ext-example`: <what it shows> (docs/extension-ports.md).

use std::io;
use std::time::Duration;

use tuna_extension::protocol::{Event, MenuItem, Request};
use tuna_extension::sdk::Extension;

const ID: &str = "org.tuna.extensions.Example";
const KEY: &str = "toggle";
/// How often to re-read the world between events.
const POLL: Duration = Duration::from_secs(30);

/// Pure: state in, request out. Unit-test this, not the socket.
fn toggle(on: bool) -> Request {
    Request::SetToggle {
        key: KEY.into(),
        title: "Example".into(),
        subtitle: if on { "On".into() } else { String::new() },
        icon: "emblem-system-symbolic".into(),
        active: on,
        menu_title: "Example".into(),
        items: vec![
            MenuItem::header("Example"),
            MenuItem::action("refresh", "Refresh"),
        ],
        tone: Default::default(), // or `.with_tone(IconTone::Warning)`
    }
}

fn read_state() -> bool {
    // Query the daemon, file or command here, ALWAYS with a timeout.
    false
}

fn main() -> io::Result<()> {
    // Says hello, answers pings, and points stdin at /dev/null.
    let mut ext = Extension::connect(ID)?;
    let mut shown = None;
    loop {
        let on = read_state();
        if shown != Some(on) {
            ext.send(&toggle(on))?; // same key = update in place
            shown = Some(on);
        }
        match ext.next_event_timeout(POLL)? {
            None => return Ok(()), // shutdown or the shell went away
            Some(Some(Event::Activate { key, active })) if key == KEY => {
                // `active` is the state the user asked for: apply it, then
                // let the next read redraw from the real state.
                let _ = active;
                shown = None;
            }
            Some(Some(Event::MenuItem { item, .. })) if item == "refresh" => shown = None,
            Some(Some(Event::Denied { request, reason })) => {
                eprintln!("tuna-ext-example: {request} denied: {reason}");
            }
            Some(_) => {} // timeout, or an event this extension ignores
        }
    }
}
```

Event-loop rules:

- **Keep reading events.** The shell pings every 30 s, and an unanswered
  ping by the next one is a hang that gets the extension restarted. The SDK
  answers pings inside `next_event`/`next_event_timeout`, so never block the
  loop: give every D-Bus call, HTTP request or command a timeout. Port
  helpers: `tuna_extension_ports::command::run(cmd, args, timeout)`,
  `tuna_extension_ports::http`. Use `gio` sync calls with a finite timeout
  instead of `-1` where the call can stall.
- **Use a thread for slow work.** For a daemon with change signals, run
  it on its own thread and send from there with `ext.sender()` (a
  cloneable `Sender`); the main thread keeps reading events.
- **Send only on change.** Requests are limited to 50/s sustained, burst
  100, and a flood closes the connection. Notifications are limited to
  burst 5, then one every 2 s.
- **Remove what you no longer show** with `Request::Remove { key }`. The
  limit is 8 contributions per extension and 32 rows per menu.
- **Text is plain and bounded:** 256 bytes, notification bodies 1024. No
  markup, control characters or bidi controls.
- **Icons are themed names only** (`*-symbolic`), never paths. Ship your
  own under `/usr/share/tuna/extensions/icons/hicolor/scalable/status/`. They
  add names; they never override the theme.
- **`Event::Shutdown` and EOF both mean exit now.** `next_event*` returns
  `None` for both.
- **Check features.** `ext.supports(FEATURE_…)` says whether this shell
  implements an API 1 addition; `tuna-extensions dev` prints the list.
- **Check revocations.** `ext.granted(Capability::…)` says what the user
  left you. A revoked request comes back as `Event::Denied`, and you keep
  running.

The environment is not the user's shell environment:

- It is rebuilt from an allowlist: home, locale, `XDG_*`, the session bus,
  `GSETTINGS_BACKEND`, a fixed `PATH`, and `TUNA_EXTENSION_ID`.
- There is no `WAYLAND_DISPLAY` or `DISPLAY`. Don't open GTK windows; open
  apps with `gio::AppInfo`/D-Bus activation, or `xdg-open` via the session
  bus.
- Limits: 256 open files, 2 GiB of address space (without `[sandbox]` you may
  raise it with `setrlimit` for a program that needs it), no core dumps.
- stdin is the shell connection until `connect` swaps it for `/dev/null`.
  Never read stdin yourself.

## 5. Tests (required: see CONTRIBUTING.md)

1. **Unit-test the pure logic** in the library module: state to `Request`,
   parsers, decision functions. See `power_status.rs`'s `#[cfg(test)]`.
2. **Talk to a fake daemon**, not the real one, for ports over D-Bus or
   HTTP (Tailscale, Syncthing, Valent and BudsLink all do).
3. **Protocol-level tests**, when you need them: `Extension::over(stream, id)`
   with a `UnixStream::pair()` and the broker's `Session` on the other end,
   as `sdk_handshake_ping_and_events_against_the_broker` in
   `crates/extension/src/sdk.rs` does.
4. **`cargo test -p tuna-extension-ports --test manifests`** checks every
   shipped manifest: it parses as a system manifest, `exec` is under
   `/usr/libexec/tuna-extensions/`, `exec` names a `[[bin]]` of the crate,
   it has `gnome-uuid`, and its settings rows name real schema keys.
5. **An integration gate.** Every feature PR adds an assertion in a proof
   lane (`scripts/tuna-gtk-shell-proof`; ports have gates like
   `G-TAILSCALE-INDICATOR` and `G-VALENT-QS` against a stand-in daemon),
   routed by `scripts/ci-select-lanes` and cited by its
   `docs/parity/<ID>.md` row. `--extensions-only` runs just the
   extension gates.

Before pushing:

```sh
cargo fmt --all -- --check
cargo clippy -p tuna-extension-ports --all-targets -- -D warnings
cargo test -p tuna-extension-ports
just check            # the full local CI selection (docs/testing.md)
```

## 6. Try it in a session

Use a nested session (`scripts/tuna-nested run`, docs/nested-session.md),
or your own session if you accept the risk. Never test on someone else's
live session.

```sh
cargo build -p tuna-extension-ports --bin tuna-ext-example
mkdir -p ~/.local/share/tuna/extensions
sed 's|^exec = .*|exec = "'"$PWD"'/target/debug/tuna-ext-example"|' \
  share/tuna/extensions/org.tuna.extensions.Example.toml \
  > ~/.local/share/tuna/extensions/org.tuna.extensions.Example.toml

# Rescan manifests, then enable. Use /usr/bin/gsettings: a Homebrew
# gsettings does not reach the session's dconf.
gdbus call --session --dest org.tuna.Shell.Extensions \
  --object-path /org/tuna/Shell/Extensions --method org.tuna.Shell.Extensions.Reload
/usr/bin/gsettings set org.tuna.shell.extensions enabled-extensions \
  "$(/usr/bin/gsettings get org.tuna.shell.extensions enabled-extensions | sed "s/]$/, 'org.tuna.extensions.Example']/; s/\[, /[/; s/@as //")"

# State, pid and the last failure:
gdbus call --session --dest org.tuna.Shell.Extensions \
  --object-path /org/tuna/Shell/Extensions --method org.tuna.Shell.Extensions.List
```

- When `disable-user-extensions` is true, user manifests are ignored.
- A system manifest with the same id wins over yours.
- After a rebuild, run `…Extensions.Restart 'org.tuna.extensions.Example'`,
  or use Restart in the Extensions window.

**Turned off?** A fourth failure within 4 minutes, as listed in
`docs/extensions.md` "Limits and crash containment", disable it for the
session, and the shell posts a notification saying why. Read the reason
from `List` or the Extensions window, then check:

- a missing `hello` within 10 s, or a blocked loop (a hang);
- an undeclared capability;
- a spoofed id (the `id` passed to `connect` must equal the manifest's);
- an oversized frame (over 64 KiB);
- a request flood.

The extension's stderr goes to the session journal under the shell
(`journalctl --user -b | grep tuna-ext-example`).

## 7. Ship it

A port PR contains:

- [ ] `src/<name>.rs` (logic and unit tests), `src/bin/<name>.rs`, and the `[[bin]]` entry
- [ ] the manifest in `share/tuna/extensions/`, plus icons and schemas if it needs them
- [ ] packaging: the `.deb` (`scripts/tuna-release`) and Arch (`packaging/arch/PKGBUILD`)
  recipes install every `tuna-ext-*` binary to `/usr/libexec/tuna-extensions/`
  and every manifest in `share/tuna/extensions/` by glob, so nothing to add there.
  The COPR RPM (`packaging/copr/tuna-desktop.spec`) installs no ports yet
- [ ] a section in `docs/extension-ports.md` "Per-port notes", and its row in the Decisions table
- [ ] a proof gate and the parity-ledger citation (AGENTS.md, "Every feature PR …")
- [ ] the upstream licence noted in the source if logic follows upstream closely.
  With no upstream licence, write it from a behaviour description only, as
  Power Status did

Images turn ports on through `org.tuna.shell.extensions
enabled-extensions` (Ohio: `files/tuna-extensions/`). Tuna Desktop
itself enables none.
