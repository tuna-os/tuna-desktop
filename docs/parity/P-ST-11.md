# P-ST-11

**Behavior:** Legacy and app-owned GNOME settings are classified without false parity claims

**Status:** partial

**Owner:** No gate remains under [#365](https://github.com/tuna-os/tuna-desktop/issues/365). Decided, not a remaining gap and not a parity pass: V-LOCK-BACKGROUND-COLORS also reads `differs`, a deliberate deviation, kept by owner decision (#365). Tracked elsewhere: the 11 `observable proof pending` keys in [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049) (4 keyboard beeps, moved to the post-v1 hardware matrix), [#361](https://github.com/tuna-os/tuna-desktop/issues/361) (4 autorun keys) and [#356](https://github.com/tuna-os/tuna-desktop/issues/356) (3 privacy keys), and the 1 unimplemented key in [#356](https://github.com/tuna-os/tuna-desktop/issues/356).

**Tests:**

- cargo:lock_power_actions_hidden_unless_key_on_and_allowed
- cargo:lock_power_rows_follow_restart_enabled_and_policy
- cargo:an_open_card_keeps_every_key_from_the_prompt
- cargo:actual_gtk_power_card_is_modal_and_follows_the_lock
- proof:LOCK-POWER-CARD
- proof:G-LOCK-POWER-MENU
- proof:G-LOCK-POWER-UNLOCK
- proof:V-LOCK-POWER-MENU
- proof:G-WALLPAPER-COLORS
- proof:G-WALLPAPER-COLORS-RESTART
- proof:V-BACKGROUND-COLORS
- proof:G-LOCK-BACKGROUND-COLORS
- proof:G-LOCK-BACKGROUND-COLORS-RESTART
- proof:V-LOCK-BACKGROUND-COLORS
- proof:G-ACCENT-COLOR
- proof:G-ACCENT-COLOR-RESTART
- proof:V-ACCENT-COLOR
- proof:G-ICON-THEME
- proof:G-ICON-THEME-RESTART
- proof:V-ICON-THEME
- proof:G-SEARCH-PROVIDER-SETTINGS
- proof:V-SEARCH-DISABLE-EXTERNAL
- proof:V-SEARCH-ENABLED
- journey:J-SEARCH-COMPOSE-SOURCES
- proof:S-RUNA-LOCK-PARTS

**Evidence:**

Every one of the 428 desktop keys names its GNOME 51 enforcing owner in the [inventory](../settings-desktop-inventory.md): 323 implemented (each citing a gate or cargo test that exists), 19 toolkit, 37 app-owned, 48 deprecated, 1 unimplemented (linking its issue: `remember-app-usage` #356);
`scripts/tuna-settings-inventory-check` and `scripts/lib/settings-inventory-check-tests.py` enforce categories, citations, id existence and that keys gnome-control-center 51.0 writes carry an observable gate or an open issue.
Stale `Ignored` and `observable proof pending` rows corrected (locate-pointer, switch-panels, bells, per-app notifications, tablets, background gradients, document/monospace/font-rendering, WM keybindings, `user-switch-enabled`, unlock-dialog `disable-user-switching`, `screen-reader-enabled`, pointer `natural-scroll`/`disable-while-typing`/`left-handed`, `search-providers disabled`, `visual-bell`/`visual-bell-type`), and `Via GTK` rows that the compositor or shell also reads live (`cursor-theme`, `cursor-size`, `event-sounds`, `theme-name`).
The lock-screen power rows that follow `restart-enabled` have nested gates (`proof:G-LOCK-POWER-MENU`, `proof:G-LOCK-POWER-UNLOCK`); an end-session dialog opened before the lock follows the same key, and otherwise waits for the unlock (`proof:G-LOCK-POWER-UNLOCK`, `proof:LOCK-POWER-CARD`);
The lock screen offers Suspend whatever `restart-enabled` says, as GNOME 51 does, and `proof:G-LOCK-POWER-MENU` presses it: logind is asked through the session manager, with no confirmation and the session still locked.
V-LOCK-POWER-MENU (`scripts/lib/vm_lockdown_gates.py`) checks on the installed Marlin image that `Power` offers `Suspend` alone at the default and adds `Restart…` and `Power Off…` live with the key, that Escape closes the rows, and that the countdown `Restart…` shows on the lock surface goes away on Cancel, the session locked throughout.
It never presses Suspend and confirms no restart or power-off from the lock screen.
The desktop background's `primary-color`, `secondary-color` and `color-shading-type` have nested gates too (`proof:G-WALLPAPER-COLORS`, `proof:G-WALLPAPER-COLORS-RESTART`);
V-BACKGROUND-COLORS (`scripts/lib/vm_desktop_gates.py`) proves all three on the installed Marlin image's framebuffer, live, on one output at scale 1.
Nested gates also cover `accent-color`, on the compositor's tile preview (`proof:G-ACCENT-COLOR`; `proof:G-ACCENT-COLOR-RESTART` proves republication only), and `icon-theme`, on an overview search result (`proof:G-ICON-THEME`, `proof:G-ICON-THEME-RESTART`);
V-ACCENT-COLOR (`scripts/lib/vm_shell_gates.py`) proves `accent-color` on the installed image's framebuffer, live from blue to red and back, on the tile preview only: the accent's other consumers have no pixel proof.
V-ICON-THEME (`scripts/lib/vm_search_gates.py`) checks `icon-theme` on the installed image's framebuffer, live: inside one app's tile of an open overview search, a fixture theme's solid magenta icon appears and goes again when the key is restored.
It covers that one icon, without a shell restart.
V-BACKGROUND-COLORS and V-ACCENT-COLOR both passed in the `marlin-vm` job of [CI run 51467868304](https://github.com/tuna-os/tuna-desktop/actions/runs/51467868304) (2026-12-24), commit `b63c0b1cf01b95dc6f4eeb0b89cbd00570587386`: test image `sha256:a492825df91f2f1e7ee9a4517004dea4045cd0d8253e95583f980320b11f2969`, built on `ghcr.io/tuna-os/marlin:gnome@sha256:361011e6de4e6536159a88e085c100ac3e0bd7f5d0d46e95d846b33f8cf79758` with `tuna-desktop-1.0.0beta.3-1-x86_64.pkg.tar.zst`.
Neither gate restarts the shell.
The lock screen's own `picture-options`, `primary-color`, `secondary-color` and `color-shading-type` are shown on dimmed lock-screen pixels, apart from the desktop's colours (`proof:G-LOCK-BACKGROUND-COLORS`; of the placements only `none` and `zoom`), and `proof:G-LOCK-BACKGROUND-COLORS-RESTART` proves that a restarted shell publishes them again, not new lock pixels;
V-LOCK-BACKGROUND-COLORS (`scripts/lib/vm_lockdown_gates.py`) checks `picture-options` `none` and the three colour keys on the installed image's locked framebuffer, live, at the setting times 0.65 and over a magenta desktop.
Both lock-screen gates run on one output at scale 1, without a shell restart.
The search-provider keys `disable-external`, `enabled` and `sort-order` change the running overview's results live (`proof:G-SEARCH-PROVIDER-SETTINGS`, nested, with two fixture providers).
On the installed image, `journey:J-SEARCH-COMPOSE-SOURCES` (`scripts/lib/vm_search_gates.py`, passed in the same run) shows the provider named in `sort-order` above the unlisted ones, though it answers last;
V-SEARCH-DISABLE-EXTERNAL (`scripts/lib/vm_search_gates.py`) checks there that `disable-external`, set live, leaves a fresh search the app's tile with no provider row and no provider asked, and that the row returns when the key is restored;
V-SEARCH-ENABLED (`scripts/lib/vm_search_gates.py`) checks there that a `DefaultDisabled` provider is not asked until `enabled`, set live, names it, that it is then asked and shows its rows, and that it is off again when the key is restored, while another provider answers the same query throughout.
No passing Marlin run is recorded here for V-ICON-THEME, V-SEARCH-DISABLE-EXTERNAL, V-SEARCH-ENABLED, V-LOCK-BACKGROUND-COLORS or V-LOCK-POWER-MENU.
The GNOME 51 side of the eight pairs (V-BACKGROUND-COLORS, V-ACCENT-COLOR, V-LOCK-BACKGROUND-COLORS, V-LOCK-POWER-MENU, V-ICON-THEME, V-SEARCH-DISABLE-EXTERNAL, V-SEARCH-ENABLED and `sort-order`) has a capture: the `settings-scenes` mode of `.github/workflows/gnome-reference-capture.yml` (`scripts/tuna-gnome-reference --settings-scenes`), judged by `scripts/tuna-settings-scenes-reference` against what each gate expects of Tuna Desktop.
It ran in [run 51665468205](https://github.com/tuna-os/tuna-desktop/actions/runs/51665468205) on image `7d76afe8f1a5fedede6f224843decf91772604b3eb0fe67cb6775913319879d1` (`gnome-shell-51.2-1.fc45`, `mutter-51.2-1.fc45`, `gtk4-4.24.2-2.fc45`, `mesa-dri-drivers-26.3.3-1.fc45`).
The verdicts below are the judge's on that run's artifact.
Another capture, [run 51663535308](https://github.com/tuna-os/tuna-desktop/actions/runs/51663535308), ran on image `87728d7ffca23b1ee9fc1a2f53be8d759d2dfaccb1d140f61f02bd6845d07a7f` (`gnome-shell-51.2-1.fc45`, `mutter-51.2-1.fc45`, `gtk4-4.24.2-2.fc45`, `mesa-dri-drivers-26.3.3-1.fc45`).
Every scene was conclusive, and its `settings-scenes-reference.json` (artifact `gnome51-settings-scenes`) gives the same eight verdicts as run 51665468205 did with the judge of that time.

An earlier capture, [run 51652681713](https://github.com/tuna-os/tuna-desktop/actions/runs/51652681713), ran before a fix to the fixture's session manager, on GNOME Shell 51.2 (`gnome-shell-51.2-1.fc45`, `mutter-51.2-1.fc45`, `gtk4-4.24.2-2.fc45`; `image.txt` image `8fccfcb9308d133564fb625511cc2c13c2539487a4ac8c3900dd611d5cfd1c9d`), headless at 1280x800.
It gave the same verdicts for the other seven pairs; V-LOCK-POWER-MENU was inconclusive there.

| Gate | GNOME 51 | What GNOME did |
|---|---|---|
| V-BACKGROUND-COLORS | same | |
| V-ACCENT-COLOR | same | |
| V-LOCK-BACKGROUND-COLORS | differs | In all five states the lock screen showed `(166, 0, 166)`, the magenta desktop dimmed, and none of the `org.gnome.desktop.screensaver` colours or shadings |
| V-LOCK-POWER-MENU | same | |
| V-ICON-THEME | same | |
| V-SEARCH-DISABLE-EXTERNAL | same | |
| V-SEARCH-ENABLED | same | |
| `sort-order` | same | |

V-LOCK-BACKGROUND-COLORS is not parity.
In run 51665468205, with the screensaver keys set to red, yellow, blue and both gradients over a magenta desktop, the judge's differences were:

- `solid` shows `[[166, 0, 166] x3]`, not `[(166, 0, 0) x3]`
- `solid-secondary` shows `[[166, 0, 166] x3]`, not `[(166, 0, 0) x3]`
- `solid-primary` shows `[[166, 0, 166] x3]`, not `[(166, 166, 0) x3]`
- `horizontal` shows `[[166, 0, 166] x3]`, not `[(166, 0, 0), (166, 0, 0), (0, 0, 166)]`
- `vertical` shows `[[166, 0, 166] x3]`, not `[(166, 0, 0), (0, 0, 166), (0, 0, 166)]`

GNOME Shell 51.2's `js/ui/unlockDialog.js` builds the lock background with `BackgroundManager`'s default schema, `org.gnome.desktop.background` (`js/ui/background.js`).
So GNOME reads none of the screensaver's colour, shading or placement keys there, which the [inventory](../settings-desktop-inventory.md) records as a GNOME 51 difference.
By that source the same holds for the screensaver's `picture-uri`, which Tuna Desktop draws on its lock screen; the capture set `picture-options` `none`, so it did not exercise that key.
Tuna Desktop keeps drawing its lock-screen background from `org.gnome.desktop.screensaver` (`picture-uri`, `picture-options`, `primary-color`, `secondary-color`, `color-shading-type`), a deliberate deviation, kept by owner decision (#365).
It preserves working, tested behaviour; the inventory marks these keys as exposed by GNOME Settings' background panel; and the choice can be reversed later.
This is not GNOME parity.

The V-LOCK-POWER-MENU verdict is the updated judge applied to the existing capture of run 51665468205, not a new capture: the judge as it first ran read `differs`, because it expected no Power button at the default.
GNOME showed the button there and after reset, with `Suspend` alone under its `Power Off` header, and `Suspend`, `Restart…` and `Power Off…` with `restart-enabled` true.
Run 51663535308 recorded the old judge's verdicts.
The capture's accent scene opens GNOME's tile preview directly, not by a held drag.
The capture's V-LOCK-POWER-MENU verdict covers the Power button and its rows only, not the gate's Escape, confirmation and Cancel steps.
Key-count coverage is not behaviour coverage: 11 GNOME-Settings-exposed implemented keys still have only consumer tests (listed as `observable proof pending`), and 1 key is unimplemented ([#356](https://github.com/tuna-os/tuna-desktop/issues/356))
In a headless Runa session: the lock screen's power menu restarts only with the setting on, the administrator willing and a yes (S-RUNA-LOCK-PARTS, `runa/lock-parts`).
