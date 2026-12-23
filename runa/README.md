# Runa Tuna

Tuna Desktop's shell drawn with [Rune](https://github.com/anomalyco/rune) and
[rune-adwaita](https://github.com/hanthor/rune-adwaita) instead of GTK. It is a proof of concept
on its own branch: nothing on `main` uses it, and the GTK shell is unchanged.

> **It has no lock screen.** The compositor locks after five idle minutes, and Runa can't draw the
> unlock prompt. Run it nested or in `tuna-agent`, not as the session you work in.

It has the top bar, quick settings (Dark Style, Night Light and Do Not Disturb), the calendar with
notifications, banners, the overview with search, dash, app grid and window previews, Alt+Tab, the
workspace popup and the on-screen display. [What is missing](../docs/spec/runa/surfaces.md) is
listed surface by surface.

## Run it

It needs Rust 1.99, GLib's headers, `libxkbcommon-x11`, a Vulkan driver (Mesa's lavapipe will do),
and the Adwaita icons and Adwaita Sans font.

```sh
cargo build -p tuna-compositor         # in the repository's root
runa/setup                             # fetches Rune and patches it for menus from a panel
cd runa && cargo build && cd ..
TUNA_SHELL_BIN=$PWD/runa/target/debug/runa-tuna target/debug/tuna-compositor
```

Without a display, use [`tuna-agent`](../docs/agent-testing.md). It takes a folder with the two
programs, where Runa goes by the GTK shell's name:

```sh
mkdir -p /tmp/runa-bin
ln -sf $PWD/target/debug/tuna-compositor /tmp/runa-bin/tuna-compositor
ln -sf $PWD/runa/target/debug/runa-tuna /tmp/runa-bin/tuna-shell-gtk
scripts/tuna-agent start --bin-dir /tmp/runa-bin
scripts/tuna-agent click button:Activities
scripts/tuna-agent screenshot
```

## Check it

```sh
cd runa && cargo test                  # state and views, without a display
runa/parity target/debug runa/target/debug/runa-tuna --out target/runa-parity --check
```

`parity` runs both shells side by side, takes the same screenshots of each and compares them. It
takes about a minute and needs `tuna-shell-gtk` built too. See
[parity.md](../docs/spec/runa/parity.md).

## Where things are

| | |
|---|---|
| `src/core.rs` | The session thread: compositor socket, settings, notifications, apps |
| `src/session.rs` | The state it publishes and the commands it takes |
| `src/surfaces.rs` | The layer-shell surfaces, and when each is shown |
| `src/panel.rs`, `overview.rs`, `popups.rs` | What is in them |
| `adw::shell` in rune-adwaita | How it looks: sizes, colours and parts. Fix looks there |

To work on both repositories at once, put this in a `config.toml` in a new folder
`.cargo` inside `runa/` (ignored by git):

```toml
[patch."https://github.com/hanthor/rune-adwaita"]
rune-adwaita = { path = "/path/to/rune-adwaita/crates/rune-adwaita" }
```

More: [RFC 0001](../docs/rfc/0001-runa-tuna.md),
[ADR 0023](../docs/adr/0023-runa-tuna-proof-of-concept.md), [the specs](../docs/spec/runa/README.md).
