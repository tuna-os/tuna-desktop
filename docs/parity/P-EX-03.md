# P-EX-03

**Behavior:** Colour-vision filters (Tuna extension beyond GNOME 51, opt-in; GNOME 51 has none, gnome-shell#6569 and gnome-control-center#2416 are requests only): protanopia, deuteranopia and tritanopia correction and simulation and linear-light grayscale, toggled from the Accessibility menu; off reproduces GNOME 51

**Status:** partial

**Owner:** Not yet: an installed DRM/HDR gate and a performance-lane comparison; translucent edges are filtered per source, not after blending ([#1643](https://github.com/tuna-os/tuna-desktop/issues/1643))

**Tests:**

- proof:G-COLOR-FILTER-OFF
- proof:G-COLOR-FILTER-MENU
- proof:G-COLOR-FILTER-PIXELS
- proof:G-COLOR-FILTER-CAPTURE
- proof:G-COLOR-FILTER-RESET
- cargo:machado_simulations_match_the_published_table
- cargo:every_filter_keeps_white_and_greys
- cargo:correction_is_identity_plus_shifted_error
- cargo:apply_works_in_linear_light_and_keeps_premultiplied_alpha
- cargo:color_filters_draw_the_cpu_matrices_on_the_gpu
- cargo:color_filter_reads_tuna_keys_and_defaults_off
- proof:S-RUNA-EFFECTS

**Evidence:**

`org.tuna.shell.color-filter` (`enabled`, `filter`) reaches the compositor in `InputSettings.color_filter` (control 0.74);
one linear-light matrix per filter (Machado et al. 2009 simulation, Fidaner et al. 2005 daltonization) in the tint and colour programs after the source's colour transform and dim, before wellbeing and Night Light (`crates/compositor/src/color_filter.rs`, [color-filters.md](../color-filters.md));
captures carry it as GNOME's stage colour effects reach its screenshots
In a headless Runa session: a filter changes the colours only while it is on (S-RUNA-EFFECTS, `runa/effects`).
