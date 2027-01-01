# P-EX-11

**Behavior:** Tuna out-of-process extensions: discover and update installed extensions without restarting the shell; try a local build for the life of a terminal command

**Status:** deviation

**Owner:** Tuna's extension API and development command, not GNOME Shell's extension runtime. Owner: shell.

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-EXTENSIONS
- cargo:subtitles_switches_and_progress_are_drawn_and_only_the_switch_reports
- cargo:only_a_live_rows_state_is_updated_in_place
- cargo:every_package_recipe_installs_the_extension_ports
- proof:S-RUNA-EXTENSIONS

**Evidence:**

Nested GTK proof installs a pre-enabled manifest, observes edits and removals through `List` without `Reload`, and replaces one executable without restarting the witness extension or changing the sample's remaining crash budget.
The sample's Quick Settings menu has a switch row that toggles and reports and a progress row that follows in place (#1971);
the unit test `extensions::tests::headless_host_renders_updates_and_stays_bounded_under_a_hostile_sequence` draws subtitles, switches and progress in both menu hosts.
The source proof also runs `tuna-extensions dev` with a manifest, sees the API version, granted capabilities and features the shell prints (#1968), raw stderr and the new indicator after a rebuild, and checks that exiting removes the entry and indicator without changing extension settings.
The .deb, Arch and RPM recipes install every extension port with its manifest, schemas and icons, and CI's `fedora-package` lane checks the built RPM's file list (#1983).
See [extensions](../extensions.md).
In a headless Runa session: an enabled extension starts when its manifest is installed, a changed manifest is read, and one that is removed goes from the list and the bar, all without `Reload` or a restart (S-RUNA-EXTENSIONS, `runa/extensions`). `tuna-extensions dev` is not tried there.
