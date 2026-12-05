# Dock and blur (Dash to Dock and Blur my Shell, built in)

Tuna Desktop replaces GNOME Shell, so GNOME Shell's JavaScript extensions do
not run in it. The two most installed ones, [Dash to
Dock](https://github.com/micheleg/dash-to-dock) and [Blur my
Shell](https://github.com/aunetx/blur-my-shell), are built in instead, and
read their settings from the same keys where that is practical, so an
existing user's settings and the recipes in their documentation carry over.

Both are off by default: GNOME Shell 51 has no dock and blurs nothing but
the lock screen, and Tuna's defaults stay GNOME 51's.

## Dock

The overview's dash stays on screen outside the overview as a dock
(`crates/shell-gtk/src/dock.rs`, laid out by `crates/shell-gtk/src/overview.rs`).
It is the same dash: the same favourites (`org.gnome.shell favorite-apps`),
running apps, drag-to-pin, app menus, hover labels and Show Apps, and the
windows' minimize animations go to its icons.

### Turning it on

Either of:

```sh
gsettings set org.tuna.shell.dock enabled true
# or, as the Extensions app leaves it in GNOME Shell:
gsettings set org.gnome.shell enabled-extensions "['dash-to-dock@micxgx.gmail.com']"
```

`ubuntu-dock@ubuntu.com` in `enabled-extensions` counts too. The extension
listed in `disabled-extensions`, or `disable-user-extensions` set, does not
turn it on; `enabled` always does. Only a list the user set counts: an image whose GNOME
session enables Dash to Dock by default (TunaOS Marlin, Ubuntu) leaves the
Tuna session without a dock until the user turns it on.

### Settings

Tuna's schema `org.tuna.shell.dock` lives at Dash to Dock's own dconf path,
`/org/gnome/shell/extensions/dash-to-dock/`, and every key but `enabled`
has the extension's name, type, enum nicks and default
(`dock::tests::shared_keys_keep_dash_to_docks_types_and_defaults` checks
them against the extension's schema). Values a GNOME session with Dash to
Dock already wrote apply as they are, and the extension's recipes work with
the schema name swapped, or unchanged with `dconf`:

```sh
gsettings set org.tuna.shell.dock dock-position LEFT
dconf write /org/gnome/shell/extensions/dash-to-dock/dock-fixed true
# with the extension's own schema installed, its name works too:
gsettings set org.gnome.shell.extensions.dash-to-dock dash-max-icon-size 32
```

Every key applies live.

| Key (Dash to Dock's) | Tuna |
|---|---|
| `enabled` (Tuna's own) | Off by default; turns the dock on |
| `dock-position` | `BOTTOM` (default), `LEFT`, `RIGHT` or `TOP`; a side dock runs down the edge below the top bar, its labels and menus open inward |
| `dock-fixed` | Always shown, with an exclusive zone: maximized, tiled and newly placed windows keep clear of it as they do of Mutter's struts. Autohide and intellihide are off while it is set |
| `intellihide`, `intellihide-mode` | The dock hides while the windows the mode names overlap it: `ALL_WINDOWS`, `FOCUS_APPLICATION_WINDOWS` (default: the focused window's app), `MAXIMIZED_WINDOWS`. `ALWAYS_ON_TOP` acts as `MAXIMIZED_WINDOWS` |
| `autohide` | A hidden dock shows when the pointer rests on its screen edge for `show-delay`, and hides `hide-delay` after the pointer leaves it. With intellihide off, the dock is hidden whenever it is not revealed |
| `autohide-in-fullscreen` | Off (default): no dock over a fullscreen window. On: the edge reveals it there |
| `show-delay`, `hide-delay` | Honoured, in seconds |
| `animation-time` | The dock fades in and out over it, ease-out-quad (Dash to Dock slides as it fades; Tuna fades only). Animations off make it instant; reduced motion keeps the fade; the slow-down factor stretches it |
| `require-pressure-to-show`, `pressure-threshold` | Not read yet: the edge reveals the dock after `show-delay` without pointer-barrier pressure |
| `extend-height` | Panel mode: the dock spans its whole edge (below the top bar on a side), square, icons from the start |
| `height-fraction` | The longest a dock that is not extended may be, as a fraction of its edge |
| `dash-max-icon-size` | Icon size, 16 to 128 px (default 48) |
| `icon-size-fixed` | Off (default): icons shrink to Dash to Dock's sizes (16, 22, 24, 32, 48, 64, 96, 128) until the dock fits `height-fraction`; on: the dock scrolls |
| `show-favorites`, `show-running` | Honoured |
| `show-show-apps-button` | Honoured. Outside the overview, Show Apps opens the overview on the app grid |
| `show-apps-at-top` | Honoured: Show Apps leads the dock |
| `click-action`, `shift-click-action`, `middle-click-action`, `shift-middle-click-action` | Dash to Dock's actions on a running app (defaults `cycle-windows`, `minimize`, `launch`, `launch`): `skip` (GNOME's raise), `minimize`, `launch` (a new instance), `cycle-windows` (in creation order, wrapping), `minimize-or-overview`, `focus-or-appspread`, `focus-minimize-or-appspread` and `quit`. Tuna has no window-preview menu: `previews`, `minimize-or-previews`, `focus-or-previews` and `focus-minimize-or-previews` cycle where Dash to Dock would show previews, and the app spread is the overview. A stopped app always launches. Right click keeps GNOME's app menu |
| `scroll-action` | `do-nothing` (default), `cycle-windows` (the app under the pointer), `switch-workspace` (anywhere on the dock) |
| `running-indicator-style` | `DEFAULT` and `DOT`: GNOME's one dot; `DOTS`, `SQUARES`, `DASHES`: one mark per window up to four; `SEGMENTED`: a bar split per window; `SOLID`: one bar. `CILIORA`, `METRO` and `BINARY` draw as `DOTS`. Marks sit on the dock's screen-edge side |
| `show-trash` | Trash after the apps (full or empty icon, live); it opens `trash:///` in the file manager |
| `show-mounts`, `show-mounts-network` | Mounted volumes the user can unmount or eject, live; network ones only with `show-mounts-network`. They open in the file manager |
| `show-mounts-only-mounted` | Read; volumes that are not mounted are never shown yet |

Keys not listed are not read yet; the follow-up work is tracked in
[parity-ledger.md](parity-ledger.md) row P-EX-01.

The overview's dash takes the dock's size, position and icons while the
dock is on, as Dash to Dock's does.

### How it works

- The compositor reports, for each output with a dash surface, which
  windows overlap it (`Message::DockOverlap`, control protocol 0.67): any
  normal window or dialog on the active workspace, one of the focused
  window's app, a maximized or fullscreen one, and whether a fullscreen
  window covers the output (`WindowManager::dock_overlap`).
- `dock::wants_shown` turns that, the settings, the pointer and an open app
  menu into shown or hidden. A hidden dock is unmapped; the compositor
  keeps measuring overlap where it last was (`Runtime::dock_rects`), and a
  1 px layer surface along its screen edge (`tuna-shell-dock-edge`), as
  long as the dock, takes the pointer to reveal it. Changing a key shows
  the dock once, so the compositor learns where it now is.
- A fixed dock asks for an exclusive zone; the compositor's work area
  (`work_area_within`) subtracts every layer surface's zone on the primary
  output, and maximized and tiled windows refit when it changes.

Super+1 to Super+9 stay GNOME's `switch-to-application-N` (the
favourites in order), which Dash to Dock's `hot-keys` mirror. Every dock
item is a button named after its app (or Trash, or the volume), so Orca
reads it; the minimized state of windows a dock action minimized is
tracked by the dock, since the shell's window model keeps the last
focused window marked active until another takes the focus.

### Proof

`scripts/tuna-gtk-shell-proof --dock-only` (CI: the gtk-shell lane, step
"Dash to Dock dock"; frames in `gtk-shell-artifacts/dock/dock-*.png`):
G-DOCK-OFF, G-DOCK-VISIBLE, G-DOCK-INTELLIHIDE, G-DOCK-STRUT,
G-DOCK-POSITION, G-DOCK-ICON-SIZE, G-DOCK-CLICK, G-DOCK-SCROLL,
G-DOCK-INDICATOR, G-DOCK-PLACES, G-DOCK-ANIMATION
(`scripts/lib/tuna-dock-proof.sh`).

## Blur

The opt-in shell blur (`org.tuna.shell.blur`, `crates/shell-gtk/src/blur.rs`)
blurs behind the top bar, the dash and quick settings; see
[settings-map.md](settings-map.md#tuna-desktop-shell-settings). Apps that ask
for a blur region through ext-background-effect-v1 get it from the
compositor (`crates/compositor/src/background_blur.rs`), as GTK 4.24's
`backdrop-filter` does. The mapping onto Blur my Shell's own keys is
follow-up work tracked in [parity-ledger.md](parity-ledger.md) row P-EX-02.
