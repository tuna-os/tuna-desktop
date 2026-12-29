# Runa Tuna: pixel comparison

The method is [gnome-parity.md](../../gnome-parity.md)'s, with Tuna Desktop's GTK shell in GNOME
Shell's place. That shell was itself measured against GNOME 51.

`runa/parity` starts both shells under the same compositor, with the same wallpaper, settings, apps
and windows, and puts them through the same states at once. `runa/parity.tsv` names the elements:
the state to take each from, where it is, and the largest share of pixels that may be visibly off
(by more than 24 of 255 levels in a channel). `scripts/lib/tuna-parity-compare.py` scores them.

```sh
runa/parity GTK_BIN_DIR RUNA_BINARY --out DIR           # DIR/compare has the pairs
runa/parity GTK_BIN_DIR RUNA_BINARY --out DIR --check   # fails over a limit
runa/parity GTK_BIN_DIR RUNA_BINARY --out DIR --score-only  # only compares again
runa/parity GTK_BIN_DIR RUNA_BINARY --out DIR --scale 2     # the same desktop at scale 2
```

`DIR/failures.txt` has a line for everything that went wrong: a state that didn't come, an
exception, and with `--check` an exceeded limit (`dash is 1.2% off, 0.8% allowed`). They go to
stderr too. The file is empty when nothing did, and any line makes `runa/parity` fail.

It doesn't start without the settings' schemas it needs. One is Night Light's, from
gnome-settings-daemon: its button moves the others in quick settings.

![The GTK shell on the left, Runa on the right](parity.png)

*The GTK shell on the left, Runa on the right: overview, app grid, calendar and a hovered window.*

## Results, 2026-12-23

Share of visibly different pixels, at 1280×800 and scale 1, drawn with Mesa's software Vulkan.
"First" is from before any of the looks were adjusted by measurement.

| Element | First | Now | Limit |
|---|---|---|---|
| top-bar | 2.2 | 1.9 | 3.0 |
| calendar-menu | 2.2 | 1.2 | 2.2 |
| month | 4.0 | 1.1 | 2.7 |
| no-notifications | 0.9 | 0.6 | 1.1 |
| quick-settings-off | 12.7 | 3.8 | 5.0 |
| system-button | 0.2 | 0.2 | 0.8 |
| overview | 0.1 | 0.1 | 0.6 |
| search-entry | 2.2 | 2.1 | 3.4 |
| dash | 0.2 | 0.2 | 0.8 |
| search-results | 68.9 | 1.3 | 2.3 |
| app-grid | 99.8 | 2.3 | 3.6 |
| desktop-windows | 0.1 | 0.1 | 0.6 |
| switcher | 30.7 | 2.6 | 3.8 |
| overview-windows | 2.8 | 0.2 | 0.8 |
| overview-hover | – | 0.2 | 0.8 |
| workspace-popup | 0.4 | 0.4 | 1.0 |
| osd-volume | 0.0 | 0.0 | 0.5 |
| osd-label | 3.9 | 3.9 | 5.6 |
| osd-overdrive | 0.0 | 0.0 | 0.5 |
| osd-label-level | 18.2 | 3.2 | 4.7 |
| monitor-label | 0.0 | 0.0 | 0.5 |
| banner | 7.7 | 4.3 | 7.0 |
| message-in-menu | 8.9 | 5.7 | 8.7 |
| window-menu | – | 0.5 | 1.8 |
| run-a-command | – | 1.0 | 1.6 |
| log-out | – | 2.7 | 3.6 |
| lock | – | 0.3 | 0.9 |
| lock-question | – | 0.2 | 1.2 |
| input-source | – | 1.8 | 3.0 |
| input-switcher | – | 3.1 | 3.8 |
| on-screen-keyboard | – | 0.8 | 1.5 |
| polkit | – | 3.1 | 5.0 |
| polkit-wrong | – | 3.7 | 5.0 |
| keyring | – | 3.9 | 5.0 |
| app-menu | – | 2.6 | 3.0 |
| app-grid-page | 0.9 | 0.9 | 1.7 |
| search-provider | – | 3.2 | 4.7 |
| folder | – | 0.2 | 0.8 |
| click-type | – | 0.3 | 0.9 |
| click-type-menu | – | 5.2 | 7.3 |
| sticky-keys | – | 4.9 | 6.9 |
| battery-gauge | – | 1.8 | 2.8 |
| battery-pill | – | 1.5 | 2.5 |
| days-beside-week-numbers | – | 1.1 | 1.9 |
| own-quick-settings | – | 2.7 | 4.0 |
| clipboard | – | 4.2 | 6.0 |
| store-pages | – | 3.3 | 3.7 |
| uninstall | – | 5.2 | 7.3 |
| screen-time-limit | – | 3.8 | 5.4 |
| screen-time-gray | – | 0.2 | 0.8 |
| break | – | 4.9 | 6.9 |

"First" for quick settings, search, the app grid and the switcher also includes a wrong crop,
broken search and a different choice of apps, not only looks.

What is left:

- **Letters.** GNOME Shell, and the GTK shell from GTK 4.16 on, give every letter whole pixels. Rune
  places letters between pixels, so a line of its text is up to 2 % shorter. This is most of the
  difference in the bar, messages, dialogs and labels, and more of it on Ubuntu 26.04, where CI runs,
  than with an older GTK. It takes a setting in Rune to end it.
- **Labels** in the app grid are cut off a letter or two later.
- **XTerm's icon** is made of text, which Rune leaves out of icons
  ([report](rune-issues.md)). Runa shows another one in its place: a hicolor PNG, XTerm's own icon
  or the generic one (`runa/src/app_icons.rs`), so it isn't GNOME's picture.
- **Menus of apps:** the GTK shell marks the rows of a menu opened with the pointer. The menu of
  hover clicks is compared without its first row for that reason.
- **The lock screen's clock:** a 1 is as wide as other digits in the GTK shell only, so `lock` is
  over its limit at some times of day.
- **What programs find** has a wider button for the app, so that its name fits.
- **Week numbers** are GNOME's small ones in a box. The GTK shell writes them as plain text.
- **The editor of quick settings** shows no scroll bar at rest.
- **Quick settings** have Dark Style before Night Light, which the GTK shell has after it, so Do Not
  Disturb is compared.

## Scale 2

`--scale 2` is the same 1280×800 logical desktop on a 2560×1600 screen. CI's Runa workflow holds it
to limits too and keeps the pairs as `runa-parity-2x`. The limits are those of `runa/parity.tsv`,
except for the elements in `runa/parity-2x.tsv`. `--score-only` needs the `--scale` of its
screenshots.

Four elements have a limit of their own. Runa's text in `month` and `days-beside-week-numbers` is
one physical pixel higher than the GTK shell's; the rest of the difference is at the edges of the
letters. `calendar-menu` and `no-notifications` are within their scale 1 limits, but with too little
to spare for text that moves between runs; `calendar-menu` also holds the whole of `month`.

| Element | % off | Scale 1 limit | Scale 2 limit |
|---|---|---|---|
| calendar-menu | 1.4 | 1.4 | 2.3 |
| month | 2.7 | 1.6 | 4.0 |
| no-notifications | 0.8 | 1.0 | 1.5 |
| days-beside-week-numbers | 2.9 | 1.9 | 4.3 |

Measured in CI run 51709523915, % of visibly different pixels:

| Element | % off | Element | % off | Element | % off |
|---|---|---|---|---|---|
| top-bar | 1.2 | events-and-clocks | 2.8 | battery-gauge | 1.0 |
| calendar-menu | 1.4 | menu-with-displays | 1.3 | battery-pill | 1.3 |
| month | 2.7 | window-menu | 0.4 | window-switcher | 0.0 |
| no-notifications | 0.8 | run-a-command | 1.1 | windows-of-an-app | 0.8 |
| quick-settings-off | 2.5 | log-out | 1.9 | parts | 0.7 |
| system-button | 0.3 | lock | 0.1 | parts-in-the-overview | 0.8 |
| overview | 0.1 | lock-question | 0.2 | dock | 0.1 |
| search-entry | 2.0 | input-source | 1.5 | dock-extended | 0.0 |
| dash | 0.0 | input-switcher | 2.0 | dock-floating | 0.1 |
| search-results | 1.2 | on-screen-keyboard | 0.5 | days-beside-week-numbers | 2.9 |
| app-grid | 1.9 | polkit | 2.2 | own-quick-settings | 2.1 |
| desktop-windows | 0.0 | polkit-wrong | 2.6 | | |
| switcher | 1.8 | keyring | 4.9 | window-ready | 2.9 |
| overview-windows | 0.1 | app-menu | 2.6 | network-login | 2.3 |
| overview-hover | 0.1 | app-grid-page | 0.9 | drive | 2.9 |
| workspace-popup | 0.2 | search-provider | 2.9 | welcome | 3.4 |
| osd-volume | 0.0 | folder | 0.2 | font | 4.1 |
| osd-label | 3.3 | tray-icon | 2.3 | clipboard | 6.0 |
| osd-overdrive | 0.0 | tray-menu | 11.1 | store-pages | 3.3 |
| osd-label-level | 2.5 | screenshot-area | 0.1 | uninstall | 4.5 |
| monitor-label | 0.1 | screenshot-window | 0.0 | screen-time-limit | 3.8 |
| banner | 4.1 | screenshot-record | 0.3 | screen-time-gray | 0.2 |
| message-in-menu | 5.3 | dash-marks | 1.1 | break | 5.2 |
| banner-open | 1.8 | audio-device | 3.3 | extension-toggle | 2.4 |
| message-stack | 2.4 | click-type | 0.3 | extension-search | 4.0 |
| player | 2.6 | click-type-menu | 3.5 | extension-menu | 4.9 |
| message-group | 1.9 | sticky-keys | 4.0 |  |  |


Not compared: blur, which needs a newer GTK than the comparison was made with, light style, high contrast, hovering and pressing (other than previews),
and anything in motion.

## The widest gaps left

tray-menu (11.1 %) is the GTK popover lighting its first row after a click; Runa does not. drive, network-login, store-pages and app-menu differ only in GTK 4.22's whole-pixel letters and a faint shadow edge.

## Improving an element

1. Run it and open the pair in `DIR/compare`: GTK shell, Runa, difference.
2. Read the exact size, colour or font from `crates/shell-gtk/src/style.css`. Don't guess it from
   the picture.
3. Change `adw::shell` in rune-adwaita, not `runa/`.
4. Run it again and lower the limit in `runa/parity.tsv`, and in `runa/parity-2x.tsv` if the element is there. Limits only go down. They are 1.3 times
   the measured value plus half a point, as text moves a little between runs.
