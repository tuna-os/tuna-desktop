# Tuna on Blood: proof of concept

A small desktop written in [Blood](https://github.com/anomalyco/blood) 0.0.28 (the tests also
pass on 0.0.30): a Wayland server, a top bar, an application launcher and a settings app. There is
no C source here and no C library beyond the system's libc, which Blood programs link. It is an
experiment under [RFC 0002](../docs/rfc/0002-tuna-on-blood.md) and goes further than the RFC,
which keeps the compositor in Rust. The Cargo build, CI and images do not use anything here.

[PARITY.md](PARITY.md) lists what Runa Tuna has that this does not.

## Try it

From a Wayland desktop, with Blood, `foot` and a system font with TrueType outlines
(`fonts-dejavu-core` or `fonts-liberation`):

    ./start.sh

The scripts build for any x86-64 processor (`BLOOD_CPU=generic`). Blood on its own needs AVX2;
set `BLOOD_CPU` if you build by hand or want a build for this machine (`native`).

The desktop opens as a window, with your mouse and keyboard. **Apps** in the top bar finds and
starts applications; **Activities**, or a tap of Super, opens the overview: every window, and a search that
starts applications as you type. Drag a window by its title bar,
maximize it there, and copy and paste between applications.

| Keys | What they do |
|---|---|
| Super+Space | applications |
| Super+Return | terminal (foot) |
| Super+Q | close the window |
| Super+O | the overview |
| Super+PageUp, PageDown | another workspace; with Shift, take the window there |
| Alt+Tab | switch windows (also Super+Tab; Shift goes back) |
| Super+E | quit |

Your own desktop usually keeps Super for itself. **Ctrl+Alt** does the same inside the window.

Click the clock for the calendar and the notifications you missed, and the right end of the bar for
quick settings. A control the machine can't do is left out: volume needs `wpctl`, Dark Style needs
`gsettings`.

Notifications that applications send over D-Bus show as banners under the top bar, with their
buttons. This needs a session bus at a `unix:path=` address, as a desktop session has.

Other Wayland applications work if they draw into shared memory: `foot`, Mousepad (GTK 3) and
GNOME Text Editor (GTK 4) were tried, with their menus. In the window, an application that
allows one copy of itself and is already open on your own desktop will open there instead.

## On a screen of its own

With `--tty` the server takes the computer's display, mouse and keyboard itself, through the
kernel's mode setting and evdev. To try that safely, in a virtual machine
(`qemu-system-x86`, `busybox-static`, `zstd`; the script says how to give it a readable kernel):

    ./run-vm.sh

On real hardware, from a text console, as root or a user in the `video` and `input` groups, after
`./start.sh` has built it:

    out/tuna-blood-server --tty

That has only been tried in the virtual machine. While it runs it holds the keyboard, so you
can't switch consoles: **Super+E** quits. Have another way in, such as SSH, the first time.

## What is here

- `wayland/` the start of a Smithay replacement: registry, shared memory, surfaces, subsurfaces,
  xdg-shell, layer-shell, pointer, keyboard, clipboard, popup menus, moving and resizing
  windows, and software compositing. A control socket can drive input.
- `client/` a Wayland client for one window or panel.
- `wire/` the Wayland message format, shared by both.
- `linux/` the libc calls both need: sockets that pass descriptors, shared memory, `poll`.
- `tty/` kernel mode setting and evdev by their ioctls: the work of libdrm and libinput, without
  acceleration, gestures or hot-plugging.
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

GPU drawing (so web browsers and video will be slow or will not start), XWayland, drag and drop,
middle-click paste, more than one monitor, console switching, plugging devices in while it runs, screen reader support and a lock screen. In the text: shaping,
right-to-left, fallback fonts and CFF fonts (so not Adwaita Sans or Cantarell). In the toolkit:
scrolling, entry, combo, slider and expander rows, popovers, dialogs and icons. The keyboard
layout is always US.
