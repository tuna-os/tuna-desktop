---
name: tuna-desktop
description: Configure and troubleshoot the Tuna Desktop session (TunaOS's GNOME-style Rust desktop) — its GSettings, Tuna extensions, logs and screenshots. Use when the user asks to change how their Tuna desktop looks or behaves (dock, blur, scrolling tiling, dark style, keyboard shortcuts, night light, extensions), asks why something on the desktop is broken, or wants a screenshot of the desktop.
---

# Tuna Desktop

Tuna Desktop is TunaOS's desktop session: a Rust Wayland compositor
(`tuna-compositor`) and a GTK4/libadwaita shell (`tuna-shell-gtk`) that
reimplement GNOME Shell 51. It reads GNOME 51's own settings, so most
"GNOME" instructions apply, plus a few Tuna-only features under
`org.tuna.shell.*`. Check you are on it first: `XDG_CURRENT_DESKTOP`
contains `Tuna`, or the `shell_status` tool says `on_tuna_desktop: true`.

## Rules

1. **Propose, then confirm.** Before changing anything, tell the user
   exactly what you will change (schema, key, old value, new value) and
   wait for a yes. One change per confirmation unless they asked for a set.
2. **Prefer the `tuna` MCP tools** (`tuna-mcp`) when they are available.
   They only touch the settings Tuna documents, check every value against
   the key's type and range, and return the old value with an undo call.
   Keep the undo and offer it after the change.
3. **Never edit dconf databases** (`~/.config/dconf/user`, `/etc/dconf`)
   **or write `dconf` directly**, and never hand-edit shell or theme files
   to change a setting. Without the MCP tools, use `gsettings`, which
   validates types and notifies the running shell:
   `gsettings get SCHEMA KEY`, `gsettings range SCHEMA KEY`,
   `gsettings set SCHEMA KEY VALUE`, `gsettings reset SCHEMA KEY`.
   Record the old value (`gsettings get`) before every `set`.
4. **Stay inside documented settings.** If the change the user wants is
   not a setting the tools accept, say so and point them to GNOME Settings
   or the Extensions app rather than inventing keys or files.
5. Everything AI on Tuna is opt-in. Do not change
   `org.tuna.shell default-agent` or any agent integration unless the user
   explicitly asks.

## Settings

Settings live in GSettings (dconf underneath). The shell and compositor
react live; no restart or logout is needed.

- **Tuna's own features** (all off by default, so GNOME 51 behaviour is
  the default), schema file `/usr/share/glib-2.0/schemas/org.tuna.shell.gschema.xml`:
  - `org.tuna.shell.dock enabled` — dash as a dock (Dash to Dock's keys
    in the same schema: `dock-position`, `autohide`, `intellihide`,
    `dash-max-icon-size`, …).
  - `org.tuna.shell.blur enabled` (+ `panel`, `dash`, `quick-settings`),
    `org.tuna.shell.blur-my-shell sigma, brightness`,
    `org.tuna.shell.blur-my-shell.applications` — Blur my Shell.
  - `org.tuna.shell.wm layout-mode` — the window layout: `windowed`
    (GNOME's, the default), `scrolling` (niri-style scrolling tiling;
    Super+Shift+T switches to it and back) or `mosaic` (experimental
    non-overlapping layout).
  - `org.tuna.shell.strip focus-indicator, selection-border-size,
    selection-border-radius, focus-ring-width,
    focus-ring-active-color, focus-ring-inactive-color,
    focus-ring-urgent-color, focus-ring-active-gradient,
    focus-ring-inactive-gradient, focus-ring-urgent-gradient`
    (`#rrggbb #rrggbb [angle]`; empty for the plain colour),
    `border-width` (0, the default, for no border),
    `border-active-color, border-inactive-color, border-urgent-color,
    border-active-gradient, border-inactive-gradient,
    border-urgent-gradient` (as the ring's),
    `touchpad-swipe, strip-swipe-fingers, workspace-swipe-fingers`
    (`three`, `four` or `disabled` for each finger count),
    `strip-swipe-sensitivity, strip-swipe-friction` (multipliers from 0.1
    to 10, default 1.0) — scrolling's options.
  - `org.tuna.shell.strip.keybindings` — scrolling's shortcuts: one list
    of accelerators per action (`toggle-full-width`: `['<Super>f']`). An
    empty list unbinds the action, and a chord does not need Super.
    They apply in scrolling only, where they win over GNOME's shortcuts.
  - `org.tuna.shell.mosaic overflow` (`transient` or `new-workspace`) —
    where Mosaic puts what does not fit.
  - `org.tuna.shell.color-filter enabled, filter`;
    `org.tuna.shell.pointer shake-to-find`;
    `org.tuna.shell.clipboard enabled` (clipboard history, Super+Shift+V);
    `org.tuna.shell.caffeine show-toggle`;
    `org.tuna.shell.panel battery-gauge`;
    `org.tuna.shell.brightness floor`;
    `org.tuna.shell.magnifier scroll-zoom`;
    `org.tuna.shell.quick-settings auto-brightness`;
    `org.tuna.shell.audio-devices excluded-output-names, output-names-map`;
    `org.tuna.shell.updates`.
- **GNOME 51 settings Tuna honours**, e.g.
  `org.gnome.desktop.interface color-scheme, accent-color, font-name,
  clock-format, enable-hot-corners`, `org.gnome.desktop.background
  picture-uri`, `org.gnome.desktop.wm.keybindings *`,
  `org.gnome.shell.keybindings *`, `org.gnome.desktop.wm.preferences`,
  `org.gnome.mutter`, `org.gnome.desktop.peripherals.*`,
  `org.gnome.settings-daemon.plugins.color` (Night Light) and `.power`,
  `org.gnome.desktop.input-sources`, `org.gnome.desktop.a11y.*`,
  `org.gnome.shell favorite-apps`.

The full list, with what each key does on Tuna and which keys are still
ignored, is the project's `docs/settings-map.md`
(<https://github.com/tuna-os/tuna-desktop/blob/main/docs/settings-map.md>).
With the MCP tools, `list_settings` (no arguments) returns the accepted
schemas and `list_settings {schema}` every key with its type, default and
allowed values.

Values are GVariant text, as `gsettings` takes them: `true`, `42`,
`1.25`, `'prefer-dark'` (strings quoted), `['a', 'b']`,
`{'HDMI – Monitor': 'TV'}`. Enum keys accept only the nicks the schema
lists.

## Extensions

Tuna extensions are separate processes with declared capabilities, not
GNOME Shell JavaScript extensions; GNOME extensions do not run on Tuna.
Manifests are `tuna/extensions/<id>.toml` under the XDG data dirs
(`/usr/share`, `~/.local/share`). The switch is one key:
`org.tuna.shell.extensions enabled-extensions` (a list of ids); the shell
starts and stops extensions as it changes.

- With MCP: `list_extensions`, then `set_extension_enabled {id, enabled}`.
- Without: the Extensions app (`tuna-extensions`) is the safe UI. Avoid
  rewriting `enabled-extensions` by hand; if you must, read it first and
  add or remove the single id.
- **Enabling grants the capabilities the manifest declares** (for example
  `send-notification`, `add-quick-settings-toggle`). Tell the user which
  before you enable it. Never edit `revoked-capabilities` or
  `disable-user-extensions`; those are the user's security controls.
  The lock screen and idle delay (`org.gnome.desktop.screensaver`,
  `org.gnome.desktop.session`) are read-only to agents too: point the user
  at Settings → Privacy & Security → Screen Lock instead.
- Built-in replacements for popular GNOME extensions (Dash to Dock, Blur
  my Shell, Caffeine, AppIndicator tray) are settings, not extensions: see
  above.

## Logs and status

- Tuna's compositor and shell log to the user journal with a `tuna-…:`
  prefix (they are started by the session, not as their own units):
  `journalctl -b _UID=$(id -u) -o cat --no-pager | grep -E '^tuna-'`
  (add `-f` to follow). MCP: `recent_logs` with no unit.
- User units: `tuna-session.target` (the session),
  `tuna-identityd.service` (Tuna Accounts' identity service),
  `org.gnome.SettingsDaemon.*.service` (gsd plugins the session starts),
  `xdg-desktop-portal.service`, `xdg-desktop-portal-gnome.service`,
  `pipewire.service`, `wireplumber.service`:
  `journalctl --user -b -u UNIT -n 200 --no-pager`. MCP:
  `recent_logs {unit, lines}` (at most 500 lines).
- Lines worth knowing: `shell supervision: ShellExited` (the shell
  crashed and is restarted; `BudgetExhausted` after five tries), a
  `panicked` line (a Rust panic), `settings upgrade blocked`.
- `tuna-compositor --version`, `systemctl --user list-units 'tuna-*'`,
  or MCP `shell_status` for versions, the session type and what runs.

## Screenshots

Take screenshots through the XDG Screenshot portal, never by reading the
compositor's memory or bypassing it. Tuna shows the user a consent dialog
(Allow/Deny) the first time; nothing is captured while the screen is
locked. This skill ships portal-screenshot.py in its scripts folder (needs
`python3-gi`):

```sh
python3 ~/.claude/skills/tuna-desktop/scripts/portal-screenshot.py
# prints the saved file's path, or exits 1 if the user denied it
```

Tell the user a dialog will appear before you run it. Read the image only
for the task they asked about.

## Undoing

Every MCP write returns `old_value` and an `undo` object
(`{"tool": ..., "arguments": ...}`); call it to revert. With `gsettings`,
set the value you recorded, or `gsettings reset SCHEMA KEY` if it was the
default. If the desktop is unusable after a change, the user can run
`gsettings reset-recursively org.tuna.shell.<feature>` from a terminal or
another session.
