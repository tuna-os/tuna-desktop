# P-EX-02

**Behavior:** Blur my Shell (opt-in; GNOME 51 blurs only the lock screen): blur behind the top bar, the dash and dock, quick settings, menus, the date menu, notification banners, OSDs, the switcher, dialogs and the dimmed screen behind them, IBus candidates, the on-screen keyboard, the screenshot UI's panel, the resize popup and app folders, the wallpaper blurred behind the overview, and the lock screen's blur by its own pipeline, turned on by Tuna's key or the extension's UUID

**Status:** partial

**Owner:** Owned by the blur follow-up pull requests

**Tests:**

- proof:G-BLUR-APPS-OFF
- proof:G-BLUR-APPS
- proof:G-BLUR-APPS-LIST
- proof:G-BLUR-APPS-OVERVIEW
- cargo:whole_window_blur_reaches_clones_only_when_asked
- cargo:whole_window_clone_blur_goes_beneath_its_own_clones_subsurfaces
- cargo:window_clones_blur_what_is_behind_their_blur_region
- cargo:blur_on_overview_is_opt_in_live_and_needs_application_blur
- cargo:overview_window_blur_roundtrips_as_one_byte_off_by_default
- proof:G-BLUR-APPS-OFFLOAD
- proof:G-BLUR-APPS-PIPELINE
- proof:G-BLUR-APPS-REFRACTION
- cargo:a_windows_blur_goes_beneath_its_lowest_subsurface
- proof:G-BLUR-STYLE
- cargo:sigma_and_brightness_default_to_mutters_look_and_are_bounded
- cargo:set_blur_style_follows_set_blur_windows
- cargo:the_installed_schema_blurs_blueshell_and_ghostty_once_apps_blur_is_on
- cargo:window_blur_names_an_app_by_id_or_last_part_and_never_an_exception
- cargo:a_rounded_window_frame_blurs_nothing_past_its_corners
- cargo:dash_icons_draw_no_fill_over_the_translucent_dash
- cargo:set_blur_windows_follows_wake_up_screen_and_is_bounded
- cargo:enabling_blur_my_shell_in_gnome_shell_counts
- cargo:enabled_blurs_each_part_its_key_names
- cargo:a_window_near_the_bar_or_the_overview_makes_the_bar_opaque
- cargo:a_transparent_bar_stays_blurred_next_to_windows
- cargo:a_transparent_part_blurs_the_live_scene
- runa:a_transparent_part_has_no_tint_over_its_blur
- runa:a_transparent_part_with_no_blur_is_bare
- cargo:high_contrast_or_no_support_keeps_the_shell_opaque
- proof:G-BLUR-PIPELINE
- proof:G-BLUR-OVERVIEW
- proof:G-SHELL-BLUR-MENU
- proof:G-SHELL-BLUR-BANNER
- proof:G-SHELL-BLUR-PART-STYLES
- proof:G-SHELL-BLUR-DIALOG
- proof:G-SHELL-BLUR-SCREENSHOT
- proof:G-SHELL-BLUR-RESIZE
- proof:G-SHELL-BLUR-SWITCHER
- cargo:the_switcher_rule_blurs_the_window_list_but_not_its_icons
- proof:G-SHELL-BLUR-STATIC
- cargo:the_static_blur_keys_match_the_extension
- cargo:a_static_blur_change_asks_for_a_sync
- cargo:static_blur_roundtrips_as_two_bytes_that_never_change
- cargo:the_static_blur_of_a_shell_reaches_the_compositor_as_sent
- cargo:a_compositor_without_static_blur_is_sent_nothing
- cargo:a_static_blur_needs_its_key_and_a_look_a_copy_can_show
- cargo:a_static_blur_does_not_enlarge_damage_while_a_live_one_does
- cargo:a_static_blurs_marker_repaints_its_region_when_what_it_draws_changes
- cargo:static_blur_copies_are_bounded_and_blurred_once_while_in_use
- cargo:a_static_blur_draws_the_wallpaper_smooth_inside_its_region_alone
- cargo:a_static_blur_copy_never_blocks_and_a_failed_one_is_not_retried
- proof:G-SHELL-BLUR-POWER-SAVER
- proof:G-SHELL-BLUR-OVERVIEW-STYLE
- cargo:the_overview_component_style_follows_blur_my_shells_keys
- cargo:every_overview_component_style_keeps_wcag_aa
- cargo:the_overview_component_rules_cover_the_search_dash_and_folders
- cargo:the_overview_style_leaves_a_transparent_or_unblurred_dash_alone
- cargo:the_light_overview_style_keeps_its_rings_visible
- cargo:the_overview_rules_come_after_the_parts_rules
- cargo:the_power_saver_switch_matches_the_extension
- cargo:power_saver_turns_every_blur_off_and_back_on
- cargo:a_power_profile_change_asks_for_a_sync
- cargo:only_the_power_saver_profile_of_a_present_daemon_counts
- proof:G-SHELL-BLUR-OSK
- proof:G-SHELL-BLUR-LOCK
- cargo:the_lock_blur_needs_pipelines_its_switch_and_no_high_contrast
- proof:G-SHELL-BLUR-LOCK-EFFECTS
- cargo:lock_effects_roundtrip_and_are_bounded
- cargo:the_lock_effects_of_a_shell_reach_the_compositor_as_sent
- cargo:a_compositor_without_lock_effects_is_sent_nothing
- cargo:the_lock_effects_are_the_lockscreen_pipelines_while_its_blur_applies
- cargo:lock_effects_tint_within_gnomes_brightness
- cargo:lock_effects_saturate_and_grain_the_same_way_every_time
- cargo:the_locks_effects_have_a_cache_key_of_their_own
- cargo:a_lockscreen_change_asks_for_a_sync
- cargo:set_lock_blur_follows_set_blur_part_style_and_roundtrips
- cargo:set_lock_blur_reaches_the_outcome_locked_or_not
- cargo:the_lock_blur_is_bounded_and_never_brighter_than_gnomes
- cargo:the_locks_configured_blur_has_a_cache_key_of_its_own
- runa:a_pipelines_blur_is_its_first_blur_effect
- cargo:a_pipeline_change_asks_for_a_sync_with_the_new_part_styles
- cargo:an_applications_pipeline_change_asks_for_a_sync_with_its_new_style
- runa:the_applications_part_uses_its_own_pipeline_or_the_default_one
- runa:the_owners_settings_resolve_to_the_default_pipeline_in_the_dark_style
- runa:switches_and_styles_keep_blur_my_shells_keys_and_defaults
- runa:candidate_and_keyboard_popup_switches_match_the_extension
- cargo:candidate_and_keyboard_rules_follow_switches_and_keep_wcag_contrast
- runa:the_dialog_backdrop_switch_matches_the_extension
- cargo:the_dialog_backdrop_follows_its_own_switch_and_adds_no_colour
- runa:the_screenshot_keys_match_the_extension
- cargo:the_screenshot_panel_follows_its_switch_and_corner_radius
- runa:the_resize_popup_switch_matches_the_extension
- cargo:the_resize_popup_follows_its_switch_and_keeps_wcag_contrast
- cargo:the_popup_is_gnomes_plain_osd_panel
- cargo:a_terminals_size_counts_in_its_increments_over_its_base
- cargo:only_a_window_with_an_increment_over_a_pixel_has_a_count
- cargo:a_window_without_a_base_size_counts_from_its_minimum
- cargo:resize_popup_follows_window_sandboxes_and_bounds_the_window
- cargo:hub_carries_the_resize_popup_and_replays_it
- cargo:turning_blur_off_live_replaces_the_popups_rules
- runa:the_style_is_dark_unless_the_user_prefers_light
- cargo:tints_keep_their_contrast_at_any_brightness
- cargo:each_parts_tint_thins_by_its_own_pipelines_brightness
- cargo:the_rules_blur_the_popups_blur_my_shell_blurs
- cargo:blur_my_shells_switches_turn_parts_off
- cargo:the_overview_blur_needs_only_the_keys_and_no_high_contrast
- cargo:the_overview_blur_is_bounded_like_the_blur_style
- cargo:set_overview_blur_follows_rotate_monitor_and_roundtrips
- cargo:set_blur_part_style_appends_roundtrips_and_is_bounded
- cargo:layer_namespaces_fall_into_the_blur_parts
- cargo:a_part_draws_with_its_own_style_and_the_rest_keep_the_global_one
- cargo:set_blur_part_style_reaches_the_outcome_and_out_of_range_is_denied
- cargo:blend_modes_match_color_glsl_reference_values
- cargo:a_colour_tint_draws_through_the_composite
- cargo:every_blend_mode_matches_the_reference_on_the_gpu
- cargo:set_blur_effects_follows_clipboard_consent_roundtrips_and_is_bounded
- cargo:the_neutral_wire_effects_are_the_default_and_a_colour_reaches_the_params
- runa:a_refraction_effect_has_the_extensions_defaults_and_bounds
- runa:a_refractions_blur_adds_to_the_pipelines_and_the_first_one_is_drawn
- runa:a_wave_effect_changes_nothing_else_in_its_pipeline
- runa:a_malformed_colour_draws_none_instead_of_panicking
- cargo:the_glass_is_the_regions_extents_with_the_corners_its_rows_round
- cargo:the_lens_bends_inward_most_at_the_edge_and_nothing_past_its_band
- cargo:refraction_bends_the_edge_band_and_nothing_else
- cargo:refraction_samples_follow_falloff_fringing_and_zoom
- cargo:falloff_shapes_how_the_bend_fades_across_the_lens
- cargo:a_zoom_needs_no_lens_and_the_sampling_alone_draws_nothing
- cargo:a_parts_refraction_takes_its_own_sampling_and_a_zoom_blurs_live
- runa:a_refractions_sampling_has_the_extensions_defaults_and_bounds
- cargo:refraction_sampling_roundtrips_and_is_bounded
- cargo:a_compositor_without_refraction_sampling_is_sent_nothing
- cargo:the_refraction_sampling_of_a_shell_reaches_the_compositor_as_sent
- cargo:refraction_lighting_roundtrips_and_is_bounded
- cargo:a_compositor_without_refraction_lighting_is_sent_nothing
- cargo:the_refraction_lighting_of_a_shell_reaches_the_compositor_as_sent
- runa:a_refractions_lighting_takes_the_extensions_defaults_and_bounds
- cargo:a_parts_glass_takes_its_own_lighting_and_blurs_live
- cargo:the_lighting_stays_in_a_band_along_the_edge
- cargo:lighting_needs_no_lens_and_unlit_glass_is_neutral
- cargo:refraction_lighting_lights_the_rim_and_leaves_the_centre
- cargo:a_radius_of_zero_copies_what_is_behind_unblurred
- runa:a_refractions_shape_has_the_extensions_defaults_and_bounds
- cargo:refraction_shape_roundtrips_and_is_bounded
- cargo:a_compositor_without_refraction_shape_is_sent_nothing
- cargo:the_refraction_shape_of_a_shell_reaches_the_compositor_as_sent
- cargo:a_parts_glass_takes_its_own_shape
- cargo:rim_width_and_reach_widen_the_lens_and_style_gathers_it_at_the_edge
- cargo:the_shape_alone_draws_nothing
- cargo:refraction_shape_changes_the_lens_and_the_neutral_shape_does_not
- proof:S-RUNA-DEFAULTS
- proof:S-RUNA-LOOKS
- proof:S-RUNA-WALLPAPER

**Evidence:**

`org.tuna.shell.blur` (`crates/shell-gtk/src/blur.rs`);
the blur-parity lane's G-SHELL-BLUR-* gates cover it in GTK 4.24, pop-ups' regions included (the date menu, banners, the screen behind modal dialogs, the resize popup, the on-screen keyboard and the window switcher; IBus candidates by unit tests only), and the screenshot UI's panel by its pixels, as GTK blurs the frozen screen inside that window;
the mapping from Blur my Shell's keys is in `docs/dock-and-blur.md`.
Per-app blur behind translucent windows (Blueshell, Ghostty) follows the extension's `applications` keys at its dconf path (`SetBlurWindows`, control 0.71).
Its `applications` `blur-on-overview` key (off by default, as in the extension) keeps that blur in the windows' overview previews, live, with the applications pipeline (the `overview_window_blur` control feature; G-BLUR-APPS-OVERVIEW checks the preview's pixels). Alt+Tab thumbnails do not show the whole-window blur.
Sigma and brightness follow its root keys (`SetBlurStyle`, control 0.72).
Blur my Shell's per-part switches (panel, dash-to-dock, popup and its blur-* switches, appfolder, overview, lockscreen) and its pipelines (each part's blur radius and brightness, light or dark by color-scheme) are read at its dconf paths (`crates/shell-common/src/blur_my_shell.rs`);
the overview's backdrop is the wallpaper blurred (`SetOverviewBlur`, control 0.81), and with pipelines set the lock background takes the lockscreen pipeline's radius and brightness, never brighter than GNOME's 0.65 (`SetLockBlur`, control 0.90; G-SHELL-BLUR-LOCK), with that pipeline's colour, noise and luminosity capped at the same brightness (the `lock_effects` control feature; G-SHELL-BLUR-LOCK-EFFECTS);
each part's tint thins with its own pipeline's brightness at constant contrast.
The compositor's blur composite supports colour blend modes (`cargo:blend_modes_match_color_glsl_reference_values`, `cargo:a_colour_tint_draws_through_the_composite`, `cargo:every_blend_mode_matches_the_reference_on_the_gpu`), and the shell sends the bar's pipeline's colour, noise and luminosity effects as the fallback for a part never sent (`SetBlurEffects`, control 0.83; `cargo:set_blur_effects_follows_clipboard_consent_roundtrips_and_is_bounded`, `cargo:the_neutral_wire_effects_are_the_default_and_a_colour_reaches_the_params`).
Panel, dash-to-dock, popup, appfolder and application windows each draw with their own configured pipeline (`SetBlurPartStyle`, control 0.86; `cargo:set_blur_part_style_appends_roundtrips_and_is_bounded`, `cargo:layer_namespaces_fall_into_the_blur_parts`, `cargo:a_part_draws_with_its_own_style_and_the_rest_keep_the_global_one`, `cargo:set_blur_part_style_reaches_the_outcome_and_out_of_range_is_denied`);
the blur-parity lane's `G-SHELL-BLUR-PART-STYLES` gate configures distinct red panel and green popup pipelines and checks their rendered pixels, and `G-BLUR-APPS-PIPELINE` does so for a red applications pipeline behind the Blueshell probe window.
A pipeline's refraction is drawn as Tuna's own simplified lens along the blurred shape's edge, with its tint and blur (`BlurRefraction`, control 0.91), and `G-BLUR-APPS-REFRACTION` checks its pixels behind that window.
The refraction's `falloff`, `rgb_fringing` and `backdrop_zoom` are drawn too (the `refraction_sampling` control feature; `cargo:refraction_samples_follow_falloff_fringing_and_zoom`), and the same gate changes `backdrop_zoom` live.
The resize popup is gnome-shell's (`crates/shell-gtk/src/resize_popup.rs`): the size of an X11 window with resize increments, in them, while it is resized (`ResizePopup`, control 0.104; G-SHELL-BLUR-RESIZE).
In the Power Saver profile nothing is blurred, application windows and the overview included, and the lock screen keeps GNOME's look, unless Blur my Shell's root `power-saver` key (on by default) is false; the blur comes back live (`ShellBlur::set_power_saver`, from the shell's power-profiles-daemon client; G-SHELL-BLUR-POWER-SAVER checks the bar).
The bar and the dock show the wallpaper blurred once and cached while Blur my Shell's `static-blur` key for each (on by default) is true, and blur live otherwise and wherever a copy cannot show their look (the `static_blur` control feature, `Wallpaper::still_element`; G-SHELL-BLUR-STATIC checks the bar, the dock by unit tests only).
In the open overview, over its blurred backdrop, Blur my Shell's `override-overview-component-style` (on) and `style-components` (0 light, 1 dark, 2 transparent, 3 or any other value by `color-scheme`) restyle the search entry, the dash and the app grid's folders in Tuna's own light, dark and transparent looks, each with text at 4.5:1 (a transparent or unblurred dash keeps its own look); high contrast, the override off or a closed overview keep GNOME's (G-SHELL-BLUR-OVERVIEW-STYLE checks the search entry, light, dark and override off).
Wave is not drawn, by decision: its default animation repaints continuously (`docs/dock-and-blur.md`, Effects), and the rest of its pipeline is drawn without it.
The refraction's lighting (`gloss`, `fresnel_*`, `specular_strength`, `edge_shadow`, `edge_glow`, `shadow`) is drawn in a band along the edge (the `refraction_lighting` control feature; `cargo:refraction_lighting_lights_the_rim_and_leaves_the_centre`), and the same gate changes `fresnel_angle` and `fresnel_width` live.
The refraction's `refraction_style`, `rim_width`, `reach` and `texture_repeat` are drawn too (the `refraction_shape` control feature; `cargo:refraction_shape_changes_the_lens_and_the_neutral_shape_does_not`), and the same gate changes `reach` live.
The Extensions app (`tuna-extensions`, #1573) turns the blur on and edits its parts, sigma, brightness and app lists under Built-in Features, writing the same keys.
The window switcher's list is blurred with `blur-switchers`, like the other switcher lists; the app icons' surface over its window images stays unpainted (`cargo:the_switcher_rule_blurs_the_window_list_but_not_its_icons`; G-SHELL-BLUR-SWITCHER). Blur my Shell has no separate switcher vignette to draw.

Runa Tuna sends the same settings through the same file, with the refraction, the lock screen's effects and the overview's windows, and has the overview's component styles; `runa/defaults` checks the lock screen's effects and the overview's windows in a session and `runa/looks` a light dash. Nothing in a session checks the refraction there. `runa/wallpaper` checks the blur of the bar, of the dash in the overview and of the window switcher with its own switch on and off, and that the popup with the size of a window that is resized shows and is blurred.
In a headless Runa session: the bar, the overview's dash and Alt+Tab are blurred, and no blur stays behind (S-RUNA-WALLPAPER, `runa/wallpaper`). There too, a maximized window makes the bar opaque; `org.tuna.shell.panel transparent` keeps it blurred, live, and `org.tuna.shell.dock transparent` makes the dock's blur live. With the shell blur off, each key leaves its part with no background and no blur.
