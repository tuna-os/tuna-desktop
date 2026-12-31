# Runa Tuna: architecture

What must stay true, and where it is in `runa/src`.

## Process

- `tuna-compositor` starts and supervises Runa as it does `tuna-shell-gtk`, through
  `TUNA_SHELL_BIN` or `--shell-bin`. Runa needs no change in the compositor.
- It is one process with two threads that matter: Rune's on the main thread, and the session
  thread (`core.rs`), which runs a GLib main loop.
- Bluetooth, networks, sound and power are on the session thread too (`services.rs`),
  asynchronous and with timeouts.
- What the GTK shell has without GTK is shared, not copied: `audio_state.rs`, `keybindings.rs` and
  `logic.rs` are included by path (`main.rs`), as are the services that ask for passwords and
  permission ([prompts.md](prompts.md)). The lock screen's questions are the crate
  `tuna-auth-prompt`.

## State

- `Session` (`session.rs`) is everything the surfaces draw. It is immutable; the session thread
  builds a new one when something changes and sends it as an `Arc`.
- Surfaces keep only what nobody else needs: typed text, the month on show, what is hovered.
- The compositor has the last word on windows, focus, workspaces and the overview. The surfaces
  send intent and wait for the new state.

## Commands

- Surfaces act only by sending a `Cmd`. They don't use the socket, GSettings or D-Bus.
- So each view can be tested by giving it a `Session`, clicking, and reading the `Cmd`s
  (`tests.rs`).

## Surfaces

- `surfaces.rs` lists every layer-shell surface, its place, and when it is shown. The lock
  screen's are in `lock.rs`. Nothing else creates one.
- Namespaces come from `tuna_shell_control`, as in the GTK shell, because the compositor's rules
  for stacking, input and blur go by them.
- Menus of the bar are `xdg_popup`s of its surface, so that the compositor closes them on a click
  elsewhere. This needs `rune-layer-popups.patch`.
- `rune-popup-blur.patch` has the compositor blur what is behind a menu too. Rune asks for that on
  overlays only.
- `rune-touch.patch` gives surfaces their touches as touches, so that a finger can rest and
  swipe. It also keeps Alt and the like held when the mouse is pressed.
- `rune-overlay-a11y.patch` tells assistive technology which surface has the keyboard. Rune does so
  for windows only, and Orca says nothing of what is in a window that isn't active. It also reports
  that an alert shows when it was there from the start, which is how Orca hears of a banner.
- Rune tells assistive technology where a control is when it changes, not when the layout around it
  moves it. So `tuna-agent` uses a control's own action for a plain click on Runa, and a script that
  needs a real pointer gives the place.
- The compositor draws the window previews. Runa draws the icon, title and close button over them,
  and takes the pointer only on the button.
- The wallpaper isn't drawn by the shell either: `background.rs` gives the compositor its address
  through `$XDG_RUNTIME_DIR/tuna-wallpaper`.

## Dependencies

- Rune, rune-adwaita and the patches are pinned in `runa/Cargo.toml`; `runa/setup` refuses to
  go on when rune-adwaita was made for another Rune.
- `runa/` is its own workspace. The root workspace excludes it.
- Icons that GNOME Shell brings itself come from `crates/shell-common/icons`, built in by `build.rs`.
