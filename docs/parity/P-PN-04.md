# P-PN-04

**Behavior:** Calendar popover shows World Clocks and Weather

**Status:** partial

**Owner:** The displays section's edge fade is a gradient overlay into the menu background, at most 68px deep and shrinking to the hidden content, approximating St's `.vfade` which masks the cards' own pixels; the 68px depth and the shrinking are recalled, not yet checked against the GNOME 51 stylesheet and `st-scroll-view-fade`, and no paired GNOME frame compares them, so they will be checked against GNOME 51's stylesheet and `st-scroll-view-fade` together with the paired GNOME 51 frames under #1072; weather requests' User-Agent names org.tuna.Shell, the client MET Norway actually serves, rather than impersonating gnome-shell; owner #1072

**Tests:**

- proof:G-DATEMENU-WORLD-CLOCKS
- proof:G-DATEMENU-WEATHER
- cargo:offsets_read_as_gnome_writes_them
- cargo:clocks_sort_by_standard_offset_and_keep_ties_in_settings_order
- cargo:clocks_own_setting_yields_each_location
- cargo:time_only_follows_format_time
- cargo:auto_location_needs_the_request_the_switch_and_the_grant
- cargo:a_recent_valid_forecast_refreshes_without_loading
- cargo:fixture_states_map_to_the_client_states
- cargo:fades_are_68px_deep_and_shrink_to_the_hidden_content

**Evidence:**

GTK shell date menu shows GNOME 51's World Clocks and Weather cards under the events card in a scrolling displays section that fades at an edge it continues beyond (crates/shell-gtk/src/world_clocks.rs, weather.rs, weather_section.rs, app_integration.rs; libgweather 4, 4.4.2 or later).
Nested at 1280×800 (scripts/tuna-gtk-shell-proof --datemenu-only): cards follow the apps' desktop entries;
clocks follow the setting, a running Clocks' exported Locations, clock-format and the minute, with GNOME's times and offsets in UTC-offset order;
Weather shows gnome-shell 51.0's prompt, Loading…, offline and unavailable lines and five hourly forecasts;
the menu stays on the output and the section scrolls;
pointer, accessible action and Shift+Tab + Enter open the apps.
Forecasts come from a fixture in the proof;
a live MET Norway forecast was observed by hand.
Not proven: GeoClue automatic location, the real Clocks and Weather apps, paired GNOME frames.
([#1072](https://github.com/tuna-os/tuna-desktop/issues/1072): installed image, GeoClue, the real apps, paired GNOME 51 frames; [#1049](https://github.com/tuna-os/tuna-desktop/issues/1049): physical hardware)
