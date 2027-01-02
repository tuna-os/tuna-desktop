# Tuna on Blood: proof of concept

A compositor and a top bar written in [Blood](https://github.com/anomalyco/blood) 0.0.28
(also builds on 0.0.30 unchanged). It is an experiment under
[RFC 0002](../docs/rfc/0002-tuna-on-blood.md) and goes further than the RFC, which keeps the
compositor in Rust. The Cargo build, CI and images do not use anything here.

- `compositor/` window policy in Blood (`policy.blood`, tested without a display), over wlroots 0.17
  through `c/glue.c`.
- `bar/` a layer-shell top bar with Blood's `ui` library. `c/battery.c` reads UPower over D-Bus.
- The bar's Activities button talks to the compositor over a Unix socket.
- `adwaita/` an Adwaita-looking toolkit on Blood's `ui` library, after
  [rune-adwaita](https://github.com/hanthor/rune-adwaita): colours and accents, header bar,
  preference page and group, action, button and switch rows, buttons, progress bar, sidebar.
- `settings/` a small app built on it: dark style and accent colour, a widget page and an about page.
  Its settings change only its own window.

Keys: Super+Return terminal (foot), Super+Q close, Super+O overview, Alt+Tab switch, Super+E quit.

## Build and run (Ubuntu 24.04)

Needs Blood, wgpu-native v29 in /usr/local, and: clang-19 libwlroots-dev libwayland-dev
libxkbcommon-dev libdbus-1-dev libfreetype-dev libharfbuzz-dev libfontconfig-dev mesa-vulkan-drivers.
For run.sh also: foot grim wlrctl dbus python3-dbusmock.

    blood pkg lock
    blood test
    blood build compositor.main -o out/tuna-blood
    blood build bar.main -o out/tuna-blood-bar
    blood build settings.main -o out/tuna-blood-settings   # run inside the compositor
    ./run.sh    # headless: screenshots in shots/

## Not done

Screen reader support (Blood's ui has none on Linux), lock screen, popups, XWayland, real display
and GPU, more than one monitor. In the toolkit: entry, combo, slider and expander rows, popovers,
dialogs, icons, Adwaita Sans and collapsing the sidebar in a narrow window.
