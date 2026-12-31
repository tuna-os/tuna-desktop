# P-EX-07

**Behavior:** Automatic Screen Brightness switch in Quick Settings (Tuna addition beyond GNOME 51, opt-in; gnome-shell!4461 is unmerged, "Needs Design"): with a light sensor, the brightness slider's menu switches gsd-power's `ambient-enabled`; off reproduces GNOME 51's slider without a menu

**Status:** deviation

**Owner:** Deliberate addition, off by default so GNOME 51's Quick Settings are unchanged. Not yet: a real light sensor. Owner: shell; tracked in [#1723](https://github.com/tuna-os/tuna-desktop/issues/1723)

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-AUTOBRIGHT-OFF
- proof:G-AUTOBRIGHT-SWITCH
- proof:G-AUTOBRIGHT-SENSOR
- cargo:the_menu_needs_the_key_a_sensor_and_gsd
- cargo:the_schema_ships_the_key_off
- proof:S-RUNA-AIDS

**Evidence:**

`org.tuna.shell.quick-settings auto-brightness` (default false) adds a menu arrow to the brightness slider (`crates/shell-gtk/src/auto_brightness.rs`) while iio-sensor-proxy reports `HasAmbientLight`;
its switch is bound to `org.gnome.settings-daemon.plugins.power ambient-enabled` both ways, and gsd-power does the dimming.
Nested proof against the mock iio-sensor-proxy on a private system bus (`scripts/tuna-auto-brightness-proof`)
In a headless Runa session: the brightness menu has the switch only with a light sensor and the option on, and it sets the key that the settings daemon follows (S-RUNA-AIDS, `runa/aids`).
