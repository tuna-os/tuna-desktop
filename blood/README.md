# Tuna on Blood: proof of concept

A small desktop written in [Blood](https://github.com/anomalyco/blood) 0.0.28 (the tests also
pass on 0.0.30): a Wayland server, a top bar, an application launcher and a settings app. There is
no C source here and no C library beyond the system's libc, which Blood programs link. It is an
experiment under [RFC 0002](../docs/rfc/0002-tuna-on-blood.md) and goes further than the RFC,
which keeps the compositor in Rust. The Cargo build, CI and images do not use anything here.

## Try it

From a Wayland desktop, with Blood, `foot` and a system font with TrueType outlines
(`fonts-dejavu-core` or `fonts-liberation`):

    ./start.sh

The desktop opens as a window, with your mouse and keyboard. **Apps** in the top bar finds and
starts applications; **Activities** shows every window side by side. Drag a window by its title bar,
maximize it there, and copy and paste between applications.

| Keys | What they do |
|---|---|
| Super+Space | applications |
| Super+Return | terminal (foot) |
| Super+Q | close the window |
| Super+O | all windows side by side |
| Alt+Tab | next window |
| Super+E | quit |

Your own desktop usually keeps Super for itself. **Ctrl+Alt** does the same inside the window.

The server can't drive a real screen yet, so this is not something to log in to.

## What is here

- `wayland/` the start of a Smithay replacement: registry, shared memory, surfaces, subsurfaces,
  xdg-shell, layer-shell, pointer, keyboard, clipboard, moving and resizing windows, and software
  compositing. A control socket can drive input.
- `client/` a Wayland client for one window or panel.
- `wire/` the Wayland message format, shared by both.
- `linux/` the libc calls both need: sockets that pass descriptors, shared memory, `poll`.
- `canvas/` pictures in memory: blending and anti-aliased rounded shapes.
- `font/` TrueType outlines read and rasterized. No shaping, kerning or hinting.
- `policy/` window policy, tested without a display.
- `adwaita/` an Adwaita-looking toolkit after
  [rune-adwaita](https://github.com/hanthor/rune-adwaita): colours and accents, header bar,
  preference page and group, action, button and switch rows, buttons, progress bar, sidebar.
- `bar/` a layer-shell top bar. It reads the battery from UPower with `dbus/`.
- `launcher/` lists the installed `.desktop` applications, with search.
- `settings/` a small app on the toolkit: dark style and accent colour, a widget page and an about
  page. Its settings change only its own window.
- `dbus/`, `dbusctl/` D-Bus: signatures, wire format, authentication, a client, a service with
  introspection and read-only properties, and a command line. Checked against dbus-daemon,
  `gdbus` and `busctl`. No abstract sockets, descriptor passing or concurrent calls.
- `varlink/` Varlink: the interface language, framing, a client and a service that checks calls
  against its definition. Checked against systemd's `varlinkctl`. One client at a time.
- `bench/` D-Bus and Varlink beside the Rust libraries, and sizes beside Tuna Desktop.

## Test and build

    blood pkg lock
    blood test
    blood build dbusctl.main --release -o out/tuna-blood-dbus   # serve | call N | ping N
    blood build varlink.main --release -o out/tuna-blood-varlink   # serve PATH | call PATH N
    ./run-server.sh   # headless: bar, settings and a terminal; a picture in shots/

`run-server.sh` also needs `dbus python3-dbusmock libglib2.0-bin`. The bar, launcher and settings
take `--shot FILE.ppm` to draw without a compositor.

## Not done

A real screen, popup menus (so most GTK and Qt apps will not work well), XWayland,
drag and drop, middle-click paste, more than one monitor, screen reader support and a lock screen. In the text: shaping,
right-to-left, fallback fonts and CFF fonts (so not Adwaita Sans or Cantarell). In the toolkit:
scrolling, entry, combo, slider and expander rows, popovers, dialogs and icons. The keyboard
layout is always US.
