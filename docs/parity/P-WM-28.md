# P-WM-28

**Behavior:** Tuna addition beyond GNOME 51: overlay windows. A window matched by `org.tuna.shell.scratch overlay-windows` (`app-id`, `app-id:title` or `:title`, with `*` and `?`), by default Quickcast's webcam bubble, floats Always on Top and on every workspace, outside the scroll-mode strip and Mosaic

**Status:** deviation

**Owner:** Deliberate addition; the default matches only Quickcast's webcam bubble, so GNOME 51's behaviour is unchanged for every other window. Owner: compositor; added in [#3515](https://github.com/tuna-os/tuna-desktop/pull/3515)

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-OVERLAY-MOSAIC
- proof:G-OVERLAY-SCROLL
- proof:G-OVERLAY-SETTING
- cargo:scratch_overlay_handles_quickcast_webcam_across_modes_and_setting_updates
- cargo:default_matches_only_quickcast_webcam_bubble
- cargo:empty_settings_disables_all_overlays
- cargo:app_id_title_and_glob_rules_match_as_documented
- cargo:scratch_overlay_windows_schema_reads_and_watches_changes

**Evidence:**

`crates/compositor/src/scratch.rs` matches the rules and `crates/compositor/src/windows.rs` applies them when a window maps, when its app id or title changes, and when the setting changes.
`scripts/tuna-mosaic-proof` opens a stand-in for the bubble (a GTK window with Quickcast's app id and title, not Quickcast itself) in a nested session with Mosaic, then scroll mode, and changes the setting live; CI runs it in the gtk-shell lane.
A window that stops matching also loses Always on Top and Always on Visible Workspace, even if the user had set them from the window menu.
