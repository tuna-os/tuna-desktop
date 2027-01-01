# P-PN-06

**Behavior:** The Power Mode quick-settings tile toggles between Balanced and `org.gnome.shell last-selected-power-profile` (the last non-balanced profile picked), and its subtitle names the active profile, `Custom` for one the shell does not know

**Status:** pass (nested)

**Owner:** —

**Tests:**

- proof:G-QS-POWER-LAST
- runa:power_mode_click_returns_to_the_last_non_balanced_profile
- runa:power_mode_follows_gnome_51
- proof:S-RUNA-CONTROLS

**Evidence:**

Implemented in #1197 (`crates/shell-gtk/src/services.rs`, `logic.rs`) following gnome-shell 51 `js/ui/status/powerProfiles.js:39,51-55,127-131`.
The nested proof picks Performance through the daemon, clicks the tile to Balanced and back to Performance, and reads the key;
settings key in `docs/settings-map.md`.
Against the stub power-profiles-daemon, not a real one.
([#1197](https://github.com/tuna-os/tuna-desktop/issues/1197))
In a headless Runa session: a power mode is chosen and the button names it (S-RUNA-CONTROLS, `runa/controls`).
