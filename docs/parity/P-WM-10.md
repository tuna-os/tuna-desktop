# P-WM-10

**Behavior:** X11 windows without their own decorations get a server-side frame

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-X11-FRAME
- proof:G-X11-FRAME-ACTIONS
- proof:G-X11-FRAME-CSD
- proof:G-X11-FRAME-RECOVERY
- cargo:mutter_frames_normal_dialog_menu_and_utility_windows_only
- cargo:adopting_a_frame_grows_the_x11_window_around_the_unchanged_client
- cargo:a_window_maps_at_the_frame_size_inside_its_x11_window
- cargo:the_invisible_border_is_part_of_the_surface_outside_the_window

**Evidence:**

Mutter 51's own frames protocol (`_MUTTER_NEEDS_FRAME`, `_MUTTER_FRAME_FOR`, `_MUTTER_FRAME_EXTENTS`): the window manager side is in the vendored Smithay xwm and `crates/compositor/src/xwayland.rs`;
`tuna-x11-frames` (`crates/x11-frames`, GTK4 on X11) draws the header bar as `mutter-x11-frames` does, with `button-layout` and the title-bar click actions delivered over XSETTINGS by gnome-settings-daemon's xsettings plugin (the window manager never owns XSETTINGS, as Mutter does not; the gates run the distribution `gsd-xsettings`).
The gates run a real Xwayland in the nested session: handshake and `_NET_FRAME_EXTENTS`, title and layout over AT-SPI, focused and backdrop pixels, title-bar drag, double-click maximize, edge resize, window menu, Close, no frame for client-decorated and override-redirect windows, and recovery after the frames client is killed.
Open: nested Xwayland at scale 1 only for the frame gates;
stock `mutter-x11-frames` interoperability, fullscreen of a framed window, HiDPI rendering, hardware and installed-image sessions are unproven;
the minimize button is not gated.
([#1034](https://github.com/tuna-os/tuna-desktop/issues/1034))
