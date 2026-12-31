# P-DS-01

**Behavior:** Night Light: colour temperature, schedule, manual times and temporary disable

**Status:** pass

**Owner:** —

**Tests:**

- proof:G-QS-NIGHT
- proof:G-NIGHT-LIGHT-PIXELS
- proof:V-NIGHT-LIGHT
- proof:V-NIGHT-LIGHT-GEOCLUE
- proof:G-QS-EXTERNAL-SYNC
- proof:D-COLOR-HDR-NIGHT-LIGHT
- proof:D-COLOR-HDR-NIGHTLIGHT
- proof:D-GAMMA
- cargo:defaults_match_the_gnome_schema
- cargo:temperature_clamps_to_range
- cargo:neutral_temperature_is_unity
- cargo:tint_shader_warms_and_identity_is_exact
- cargo:night_light_tint_warms_cursor_and_ignores_wellbeing
- cargo:controller_never_programs_identity
- cargo:automatic_edges_smear_around_sunset_and_sunrise
- cargo:automatic_window_follows_local_dates
- cargo:fixed_window_follows_local_hours
- cargo:fixed_window_handles_wrap_and_full_day
- cargo:temp_disable_suppresses_until_sunrise_or_24h
- cargo:temp_disable_clears_at_the_local_to_hour
- cargo:color_properties_round_trip_through_the_share
- cargo:preview_forces_temperature_then_expires_to_schedule
- cargo:preview_rejects_invalid_durations_without_mutation
- cargo:actual_gio_memory_watch_updates_typed_cache_on_owned_context_without_main_native_calls
- cargo:night_light_clear_and_temp_disable_wake_idle_loop
- cargo:system_zone_drives_schedule_across_dst_and_runtime_changes
- cargo:temperature_jumps_ease_over_five_seconds_like_gsd
- cargo:temperature_property_applies_until_night_light_moves
- cargo:sunrise_and_sunset_publish_local_hours_for_the_automatic_schedule
- cargo:color_temperature_and_sun_properties_follow_gsd
- cargo:color_changes_follow_gsd_notifications_only_on_change
- cargo:share_changes_reach_the_wire_as_gsd_properties_changed
- cargo:every_change_maps_to_its_gsd_property_and_type
- cargo:bt2100_outputs_keep_night_light_off_crtc_and_clear_prior_lut
- cargo:linear_gains_scale_in_linear_light_before_pq_encode
- cargo:fp16_blend_then_ten_bit_pq_applies_night_light_in_linear_light
- cargo:a_geoclue_fix_reaches_the_key_and_turns_on_the_sunset_schedule
- cargo:the_sentinel_is_replaced_and_jitter_is_not
- cargo:fixes_outside_the_globe_or_non_finite_are_refused
- cargo:night_light_geoclue_follows_a_private_bus_service
- cargo:night_light_geoclue_retries_a_refused_start
- cargo:night_light_geoclue_deletes_a_refused_client
- cargo:night_light_geoclue_deletes_a_client_switched_off_before_it_arrives
- cargo:night_light_geoclue_waits_for_location_services
- cargo:night_light_geoclue_stops_and_restarts_with_location_services
- cargo:night_light_geoclue_starts_a_new_client_when_the_service_returns
- cargo:night_light_geoclue_switch_cancels_the_retry_delay
- cargo:night_light_geoclue_retry_delay_doubles_to_the_cap
- cargo:night_light_geoclue_switch_mirrors_the_location_key

**Evidence:**

The compositor reads all six `org.gnome.settings-daemon.plugins.color` keys live through an owned GIO worker (`crates/compositor/src/night_light_settings.rs`);
its controller applies GNOME 51's temperature clamp, automatic and manual schedules in the system's local time (re-reading the zone each second, so DST and runtime timezone changes apply; from>to wraps midnight), the one-hour edge smear, the 10 K hysteresis and gsd 51's 5 s / 50 ms jump smoothing (`gsd_night_light_smooth_cb`), and uses SDR CRTC white points with GL tint fallback (`night_light.rs`, `runtime.rs`);
the fallback also tints the cursor and locate-pointer ripples (`crates/compositor/src/cursor.rs`, `crates/compositor/src/wellbeing_effects.rs`, `cargo:night_light_tint_warms_cursor_and_ignores_wellbeing`).
For BT.2100 output, Night Light is applied after FP16 composition in linear light before PQ encoding;
`D-COLOR-HDR-NIGHTLIGHT` compares tinted/untinted ten-bit PQ framebuffer pixels, and `D-COLOR-HDR-NIGHT-LIGHT` reads tinted 2700 K pixels back from the BT.2100 scanout.
`DisplayConfig.NightLightSupported` is true and the compositor serves gsd 51's full `org.gnome.SettingsDaemon.Color` surface — `NightLightActive`, read-write `Temperature` (1000–10000 K, held until Night Light's own temperature moves), read-write `DisabledUntilTomorrow`, `Sunrise`/`Sunset` (local hours, -1 until a location) and `NightLightPreview`, emitting one `PropertiesChanged` per actual change exactly where g-s-d notifies (`mutter.rs`).
G-QS-NIGHT drives `NightLightPreview` over the session bus, watches `Temperature` ease to the key and back to 6500 K, and requires the matching `PropertiesChanged` signals in `gdbus monitor`.
On hardware DRM outputs with `GAMMA_LUT` or `CTM`, `D-GAMMA` (`scripts/tuna-drm-smoke`) reads back the kernel's `GAMMA_LUT` matching colord 1.4.7's Planckian blackbody at 3000 K (and `vcgt × 3000 K`) while confirming `tint_fallback == false` so the GL tint stays off.
G-NIGHT-LIGHT-PIXELS (`scripts/lib/tuna-night-light-proof.sh`, `scripts/lib/tuna-night-light-pixels.py`) inspects actual nested framebuffer pixels of a window, client cursor surface and named theme cursor against colord's 2700 K Planckian blackbody within 2 levels, verifies saved screenshots stay untinted like GNOME 51, and verifies exact neutral restoration at 6500 K.
V-NIGHT-LIGHT (`scripts/lib/vm_desktop_gates.py`, the marlin-vm leg) compares the installed image's framebuffer pixels in a window and the cursor at 2700 K with the colord 1.4.7 blackbody reference GNOME 51 uses, within 3 levels. Its untinted frame is taken at 6495 K, which changes no colour by a whole level but has the renderer draw the cursor: on a cursor plane (#1931) QEMU's screendump would leave it out.
That reference is colord's computed blackbody, not a paired GNOME 51 screenshot.
The compositor is a GeoClue2 client (`gnome-color-panel`, gsd 51's ID, city accuracy) that writes valid, moved fixes to `night-light-last-coordinates`, follows the Location Services switch and recovers from GeoClue errors and restarts (`crates/compositor/src/night_light_geoclue.rs`, tested against a stub GeoClue service on a private bus).
V-NIGHT-LIGHT-GEOCLUE (`scripts/lib/core_apps_autotz.py`, the marlin-vm-autotz leg) checks that the packaged GeoClue daemon's fix reaches `night-light-last-coordinates` through the compositor, and that the key stays unchanged while Location Services is off.
Both passed in [main run 51325799985](https://github.com/tuna-os/tuna-desktop/actions/runs/51325799985) (commit 150e6996f), in jobs marlin-vm and marlin-vm-autotz;
the marlin-vm job as a whole failed, on two Orca gates (V-ORCA-ACTIVATION and V-ORCA-LOGOUT) ([#1204](https://github.com/tuna-os/tuna-desktop/issues/1204))
