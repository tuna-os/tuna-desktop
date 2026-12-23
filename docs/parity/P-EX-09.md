# P-EX-09

**Behavior:** Battery gauge from GNOME Design's battery status mockup (Tuna addition beyond GNOME 51, opt-in; os-mockups `battery-status/`, no GNOME code): the top bar's battery and the quick-settings pill draw a wider gauge, green with a bolt while charging, yellow when low, a red "!" when very low, all red when critical; off reproduces GNOME 51's Adwaita icons

**Status:** deviation

**Owner:** Deliberate addition, off by default so GNOME 51's battery icons are unchanged. High contrast (`org.gnome.desktop.a11y.interface high-contrast`) draws in the foreground colour only, keeping the "!" and bolt. Not yet: the mockup's low-battery pop-ups (gsd-power's notifications today), a real battery. Owner: shell; tracked in [#1724](https://github.com/tuna-os/tuna-desktop/issues/1724)

**Tests:**

- proof:G-BATGAUGE-OFF
- proof:G-BATGAUGE-STATES
- proof:G-BATGAUGE-A11Y
- proof:G-BATGAUGE-PILL
- cargo:levels_follow_the_mockup
- cargo:colours_and_glyphs
- cargo:charging_is_green_with_a_bolt_whatever_the_level
- cargo:the_bar_tracks_the_charge_and_never_vanishes_early
- cargo:the_schema_ships_the_key_off
- cargo:high_contrast_uses_system_colours_only

**Evidence:**

`org.tuna.shell.panel battery-gauge` (default false);
`crates/shell-gtk/src/battery_gauge.rs` draws the gauge with cairo beside (in place of) the battery icons #1706 set, from the same UPower DisplayDevice `Battery`;
thresholds 20, 10 and 5 % (the mockup gives examples only);
the gauge is an image named with the battery summary.
Nested proof against the UPower stub (`scripts/tuna-battery-gauge-proof`)
