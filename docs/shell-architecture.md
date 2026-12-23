# Inside the shell: tuna-shell-gtk

How the shell process is put together: how it starts, how state reaches the
screen, which surfaces it draws, which file does what, and where it depends on
GTK. [architecture.md](architecture.md) covers the processes and crates around
it; [ADR 0006](adr/0006-gtk4-libadwaita-shell.md) says why it uses GTK4 and
libadwaita. Read this before adding a surface or moving code between modules.

The code is in `crates/shell-gtk/src`; file names below are relative to that
folder unless they carry a path. Counts were taken at `209aba18a` (2026-12-23)
and are there to show proportions, not to be kept exact.

## The process at a glance

```
 tuna-compositor (Smithay): focus, stacking, workspaces, lock state, live previews
      │  ▲                                │ ▲
      │  │ commands                       │ │ Wayland: layer-shell,
 state│  │                                │ │ session-lock, popups
      ▼  │ control socket (postcard)      ▼ │
 ┌─────────────────────────── tuna-shell-gtk ───────────────────────────┐
 │  ControlClient + model  ──►  main.rs `build`: pump → drain → sync    │
 │  (crates/shell-host)                     │                           │
 │                                          ▼                           │
 │   panel · quick settings · overview · dash · notifications · lock …  │
 │                                          ▲                           │
 │  GSettings (gio)   D-Bus clients   D-Bus names it owns   PipeWire    │
 └──────────────────────────────────────────────────────────────────────┘
      NetworkManager · BlueZ · UPower · logind · polkit · GeoClue · CUPS …
```

- One process, one supervised Wayland client. The compositor starts it,
  restarts it from a finite budget and carries on without it
  (`crates/compositor/src/supervise.rs`,
  [ADR 0003](adr/0003-nested-supervision-and-recovery.md)).
- The compositor is the authority. The shell draws and sends intent; it never
  decides focus, stacking or whether the session is locked.
- `zwlr_layer_shell_v1` is offered to this process only
  ([protocols.md](protocols.md)), so no other client can draw a shell surface.
- Live window previews in the overview are the compositor's. The shell adds
  what surrounds them (`preview_chrome.rs`, `overview.rs`).

## Start-up

`main` in `main.rs`, in this order:

1. `cli.rs` answers `--help` and `--version`, or runs only as the early
   StatusNotifier watcher. None of these needs a display.
2. `portal_opt_out.rs` stops GTK from waiting for xdg-desktop-portal, which is
   served in part by the shell itself.
3. `gtk::init`, then `renderer.rs`: with software OpenGL the shell draws with
   cairo, because llvmpipe compiles a shader for each new variant.
4. An `adw::Application` runs `build`. It loads `style.css` sized from the
   user's interface font (`fonts.rs`), the bundled icons, and the font
   rendering settings that make GTK text match Clutter's, and forces the dark
   style.
5. `attach_control` connects to `TUNA_CONTROL_SOCKET`, greets, and waits up to
   5 seconds for the first snapshot. Without a socket the panel still draws.
6. `build` creates the top bar and the other parts, and joins them together.

## The main loop

Everything that draws runs on one GLib main loop. Nothing polls the control
socket: `fd_watch.rs` wakes the loop when it is readable.

1. **pump** reads what the socket holds and notes whether the connection is
   open, needs a redial, or is lost.
2. **drain** handles each frame. Snapshots and patches update the model in
   `crates/shell-host/src/model.rs`; one-off events collect in `Drained`.
3. **sync** brings the views in line with the model and acts on the events.

A redial starts a new connection generation. Whatever the shell sent before
(blur styles, bounds, clipboard grants) belongs to the old one and is sent
again, which is why several `Sent…` types carry the generation.

Other sources join the same loop: GSettings changes, D-Bus signals and
replies, timers, and channels from the threads that may block (CUPS, the tray,
extensions, privacy enforcement). A service call must be asynchronous and have a timeout,
so that an absent daemon costs a missing row and not a frozen panel
(`services.rs`).

## Surfaces

Each row is a Wayland surface of its own. Compositor rules find them by
namespace; those the compositor must recognise are listed in
`crates/shell-control-schema/src/layer_namespaces.rs`.

| Surface | Kind | Files |
|---|---|---|
| Top bar | layer `Top`, exclusive zone | `main.rs`, `panel_fade.rs`, `panel_focus.rs`, `ws_dots.rs` |
| Panel menus: quick settings, date menu, accessibility, input source, tray, extensions, clipboard | `xdg_popup` children of the bar | `transient.rs` (`MenuPopover`), and the file of each menu |
| Overview: search, dash, app grid | three layer `Top` surfaces | `overview.rs`, `search_nav.rs`, `grid_pager.rs`, `grid_animation.rs`, `dash_motion.rs` |
| App menu, dock previews | `xdg_popup` of the dash, grid or dock | `app_menu.rs`, `dock_previews.rs` |
| App folder, preview titles, launch zoom | layer | `folder_dialog.rs`, `preview_chrome.rs`, `grid_animation.rs` |
| Dock's reveal strip (the dock itself is the overview's dash, kept) | layer `Top`, 1 px | `dock.rs` |
| Notification banners | layer `Overlay` | `notify.rs`, `group_animation.rs` |
| Lock screen | `ext-session-lock-v1`, one per output | `lock.rs`, `lock_curtain.rs`, `lock_notifications.rs`, `lock_wiggle.rs` |
| Switchers: Alt+Tab, Ctrl+Alt+Tab, monitors, input sources, workspaces | layer `Overlay` | `switcher.rs`, `ctrl_alt_tab.rs`, `monitor_switch.rs`, `input_sources.rs`, `ws_popup.rs` |
| Modal dialogs: end session, polkit, network secrets, keyring, mounts, run a command, display change, app removal, audio device | layer `Overlay`, exclusive keyboard | `power.rs`, `polkit.rs`, `network_agent.rs`, `keyring_dialog.rs`, `mount_operation.rs`, `run_dialog.rs`, `display_change.rs`, `app_remove.rs`, `audio_selection.rs` |
| Consent: location, shortcuts, clipboard, window list | layer `Overlay` | `location.rs`, `shortcut_consent.rs`, `clipboard_consent.rs`, `windows_consent.rs` |
| Over windows: window menu, "not responding" | layer | `window_menu.rs`, `close_dialog.rs` |
| Screenshot UI | two layer surfaces | `screenshot_ui.rs`, `screenshot_screens.rs`, `screenshot_selection.rs` |
| Shortcuts overlay, welcome | layer `Overlay` | `shortcuts_overlay.rs`, `welcome.rs` |
| Input aids: IBus candidates, on-screen keyboard, tablet pad help, pointer and keyboard accessibility | layer `Overlay` | `ibus_panel.rs`, `osk.rs` with `crates/osk`, `pad_osd.rs`, `pointer_a11y.rs`, `kbd_a11y.rs` |
| Level display, monitor numbers | layer `Overlay` | `osd.rs`, `monitor_labels.rs` |

`tuna-extensions`, the Extensions window, is a separate binary and an ordinary
application window: `extensions_app.rs` and `extension_settings.rs`.

## Module map

### State and policy, without widgets

| Area | Files |
|---|---|
| Compositor connection and model, notifications, app list, search, tray watcher, lockdown portal | `crates/shell-host/src` |
| Pure helpers, unit-tested without a display | `logic.rs` |
| Shortcuts; pinned apps; folders | `keybindings.rs`; `app_favorites.rs`; `folders.rs` |
| Screen time and parental limits | `wellbeing.rs`, `malcontent.rs`, `malcontent_usage.rs` |
| Audio graph; camera and microphone enforcement | `audio_state.rs`, `audio_devices.rs`; `privacy.rs` |
| Media players; media keys | `mpris.rs`; `media_keys.rs` |
| Battery; brightness | `battery.rs`; `brightness.rs`, `brightness_service.rs` |
| Weather; calendar events | `weather.rs`; `events.rs` |
| Network secrets; captive portal | `network_secrets.rs`; `captive_portal.rs` |
| Search providers | `providers.rs` |
| Extension lifecycle and crash guard | `extensions/registry.rs`, `extensions/crash_guard.rs` |

### Quick settings

`main.rs` lays out the grid. The tiles' daemons are in `services.rs`, and
larger tiles have a file each: `wifi.rs`, `wired.rs`, `wwan.rs`, `bt_menu.rs`,
`rfkill.rs`, `printers.rs`, `kbd_backlight.rs`, `caffeine.rs`,
`auto_brightness.rs`, `layout_mode.rs`. The date menu is `calendar.rs`,
`world_clocks.rs`, `weather_section.rs` and the list in `notify.rs`.

### D-Bus names the shell owns

GNOME's other components expect to find GNOME Shell, so the shell serves its
names.

| Name | File |
|---|---|
| `org.gnome.Shell` | `shell_dbus.rs`, `introspect_forward.rs`, `compass_windows.rs` |
| `org.gnome.Shell.Screencast` | `screencast.rs` |
| `org.gnome.Shell.Brightness` | `brightness_service.rs` |
| `org.gnome.Shell.AudioDeviceSelection` | `audio_selection.rs` |
| `org.gnome.Shell.Wacom.PadOsd` | `pad_osd_dbus.rs` |
| `org.gnome.ScreenSaver` | `screensaver.rs` |
| `org.gtk.MountOperationHandler` | `mount_handler.rs` |
| `org.freedesktop.Notifications`, `org.gtk.Notifications` | `crates/shell-host/src/intake.rs`, `crates/shell-host/src/gtk_notifications.rs` |
| `org.kde.StatusNotifierWatcher` | `crates/shell-host/src/watcher.rs` |
| `org.tuna.Shell.Extensions` | `extensions/mod.rs` |

It also registers as polkit's authentication agent (`polkit.rs`),
NetworkManager's secret agent (`network_agent.rs`) and GeoClue's agent
(`location.rs`).

## Where the shell depends on GTK

Useful when moving code, and for any question about the toolkit
([ADR 0018](adr/0018-rune-ui-framework-evaluation.md)).

| Part of `crates/shell-gtk/src` | Lines, tests left out | Share |
|---|---|---|
| Files that use no widget, layer-shell or session-lock API | about 22,700 | 23% |
| Files that name one at most five times | about 5,900 | 6% |
| View files | about 68,500 | 71% |

Another 37,800 lines are unit tests in the same files. Many files of the first
kind still use GLib and GIO, for GSettings, D-Bus and the main loop. GIO is not
GTK: it stays whatever draws the widgets.

What GTK and libadwaita supply, and where the shell leans on them hardest:

- **Look:** `style.css`, about 2,800 lines matched to GNOME Shell's
  stylesheet, on libadwaita's.
- **Accessibility:** AT-SPI names and roles on each control. The proofs find
  controls by them, and `tests/a11y` compares the trees with stored ones.
- **Text and input methods:** Pango shaping, right-to-left layout and
  `text-input-v3`.
- **Popups:** panel menus are GTK popovers, that is `xdg_popup`s with a grab.
- **Blur:** a CSS `backdrop-filter` becomes the surface's blur region
  (`blur.rs`).
- **Own widgets:** `transient.rs`, `panel_fade.rs`, `grid_pager.rs`,
  `grid_animation.rs`, `dash_motion.rs`, `lock_curtain.rs`, `lock_wiggle.rs`
  and `shortcuts_overlay.rs` subclass GTK types to reproduce GNOME's motion.

The unlock flow is already apart from its drawing: `crates/auth-prompt` holds
the state machine, with GTK behind a feature, and the greeter uses it too.

## Adding to the shell

- Put decisions in a file without widgets and test them there; keep the view
  thin. `battery.rs` with its panel code, and `network_secrets.rs` with
  `network_agent.rs`, show the split.
- A new layer surface needs a namespace. If the compositor treats it
  specially, name it in `layer_namespaces.rs`.
- Take motion from `motion.rs` and `transient.rs`, which apply Reduced Motion.
- Give each control an accessible name; the proof for the feature will look
  for it.
- `main.rs` is over 7,000 lines, and `build` alone is about 3,200 of them. New
  parts belong in a file of their own, with only the wiring in `build`.

Tests and proofs: [testing.md](testing.md). Trying a change in a running
session: [agent-testing.md](agent-testing.md).
