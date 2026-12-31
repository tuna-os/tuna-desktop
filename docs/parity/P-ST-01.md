# P-ST-01

**Behavior:** Settings written by GNOME Settings take effect (wallpaper, clock, fonts)

**Status:** pass

**Owner:** native volume keys mutate PipeWire through bounded wpctl calls; brightness is proven through logind against a sysfs backlight fixture, and physical backlight validation moves to [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049); intentionally ignored keys are documented in the [inventory](../settings-desktop-inventory.md); background placement, shading and slideshow scope is tracked in P-ST-08

**Tests:**

- cargo:wallpaper_survives_session_restart
- cargo:drop_follows_gnome_background_settings
- cargo:settings_changes_republish_the_drop_and_failed_writes_keep_the_last
- proof:G-QS-DARK
- proof:G-QS-EXTERNAL-SYNC
- proof:G-SETTINGS-IDLE
- proof:G-SETTINGS-INPUT
- proof:G-ANIMATIONS-OFF
- proof:G-SETTINGS-CLOCK
- proof:G-SETTINGS-FONT
- proof:G-SETTINGS-NOTIFICATIONS
- journey:J-SETTINGS-LIVE
- journey:J-SETTINGS-RESTORE
- proof:G-DISPLAY-SETTINGS
- cargo:input_sources_become_one_keymap
- runa:idle_lock_follows_gnome_keys
- runa:font::tests::apps_look_for_the_families_that_the_shell_does
- runa:font::tests::the_rendering_keys_choose_how_glyphs_are_drawn
- proof:G-ACCEL
- cargo:a_listed_apps_window_is_drawn_with_rounded_corners
- cargo:a_listed_apps_corners_stay_round_through_its_window_effects
- cargo:a_listed_apps_strip_window_cut_by_its_output_keeps_its_real_corners
- cargo:a_listed_apps_radius_follows_its_layout
- cargo:only_floating_and_strip_windows_are_rounded
- proof:G-ROUND-CORNERS
- cargo:round_all_corners_rounds_an_unlisted_apps_window
- cargo:round_all_corners_clips_a_shadowed_window_to_its_geometry
- cargo:round_all_corners_leaves_a_clients_own_corners_alone
- cargo:round_corner_app_ids_default_and_update_live
- cargo:ship_schema_rounds_zen_browser_by_default
- runa:shared::shell_callers::tests::only_the_current_owner_of_an_allowlisted_name_is_allowed
- runa:shared::shell_callers::tests::a_call_without_a_sender_is_refused
- runa:shared::shell_callers::tests::an_unlisted_call_is_answered_access_denied
- proof:G-KEYBINDINGS
- proof:G-KEY-BRIGHTNESS
- proof:G-WM-KEYS
- proof:G-WM-REBIND
- proof:G-SWITCHER-REBIND
- proof:G-WINDOW-SWITCHER
- proof:G-CYCLE-KEYS
- proof:G-OVERVIEW-STATE-KEYS
- proof:G-NOTIFICATION-FOCUS-KEY
- proof:G-MONITOR-BRIGHTNESS-KEYS
- cargo:window_switcher_keeps_same_app_windows_and_scopes_the_workspace
- cargo:monitor_brightness_never_uses_a_different_connectors_backlight
- proof:G-SET-WALLPAPER
- proof:G-SET-CLOCK
- proof:G-SET-FONTS
- proof:G-WALLPAPER-URI
- cargo:escaped_wallpaper_selects_real_pixels_without_double_decoding
- proof:S-RUNA-LOOKS
- proof:S-RUNA-SETTINGS

**Evidence:**

[Complete inventory](../settings-desktop-inventory.md) classifies all 428 GNOME 51 desktop keys with consumer/toolkit ownership or an ignored-key rationale;
[live settings map](../settings-map.md) summarizes handlers;
actual GTK proofs exercise font family/size/style, text scale and external notification policy, and the journey changes/restores the running clock;
GNOME Shell's keybindings and the window-manager keybindings are honored and rebind live, the switcher's and Super+PageUp/PageDown included;
G-SET-WALLPAPER proves picture-uri writes publish, identify, decode and visibly repaint (with file-replacement refresh, an ignored invalid URI and revert), G-WALLPAPER-URI proves URIs with spaces, Unicode and literal percent escapes select the real wallpaper pixels, G-SET-CLOCK proves clock-format/show-date render live with invalid-format handling and revert, and G-SET-FONTS proves document/monospace fonts reach GTK apps live with a visible repaint, bogus-family fallback and revert;
installed image 2026-10-30 (Marlin `sha256:ae6363c1…`, Corral VM, [evidence](../marlin/2026-10-30-settings-p-st-01/README.md)): stock GNOME Settings 51.1 with real pointer input changed 24-hour format, weekday and seconds and Text Size, each visible at once in the panel clock and apps, and all persisted across GDM log-out/log-in;
font-name/monospace/document were set by gsettings because GNOME Settings 51 has no font UI — font-name repainted the shell, monospace reached new Ptyxis tabs (app-owned), document-font-name has no consumer installed on the image.
Owner decision 2026-11-20 ([#594](https://github.com/tuna-os/tuna-desktop/issues/594#issuecomment-7044260751)): passes for v1 on the fixture-backed brightness proofs (G-KEY-BRIGHTNESS, G-MONITOR-BRIGHTNESS-KEYS) plus this 2026-10-30 Corral qualification;
Tuna Settings draws in `font-name`'s family as the shell does (#3920, through `runa/patches/adwaita-font-name.patch`): `runa/settings`, run by `runa-gpu.yml`, sees the words of its open window change with the key and change back on reset, a font that isn't installed look like none, and a window started with the key already set use it
Runa's own words follow `font-hinting`, `font-antialiasing` and `font-rgba-order` (through `runa/patches/rune-text-rendering.patch`): `runa/settings` sees subpixel smoothing colour the edges of the words in quick settings and no hinting draw them differently, both while the menu is open. Its apps don't follow these keys yet
The Background grid of Tuna Settings makes its columns from the width beside the sidebar (#3940, through `runa/patches/adwaita-pane-width.patch`): `runa/settings` sees three columns in the window as it opens and two in one tiled to half the screen.
In a headless Runa session: the font, the icon theme, the accent colour and the background's colours change while Runa runs (S-RUNA-LOOKS, `runa/looks`).
