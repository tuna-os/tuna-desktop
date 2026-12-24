# P-OV-04

**Behavior:** Typing in the overview searches apps and launches the top hit with Enter

**Status:** pass

**Owner:** —

**Tests:**

- journey:J-OV-SEARCH
- journey:J-OV-LAUNCH
- proof:G-OV-SEARCH
- proof:G-OV-LAUNCH
- journey:J-SEARCH-COMPOSE-SOURCES
- journey:J-SEARCH-COMPOSE-CAPS
- journey:J-SEARCH-COMPOSE-DEDUP
- journey:J-SEARCH-COMPOSE-SLOW
- journey:J-SEARCH-COMPOSE-ACTIVATE
- journey:J-SEARCH-COMPOSE-CANCEL
- journey:J-SEARCH-COMPOSE-FAIL
- proof:G-SEARCH-PROVIDER
- proof:G-SEARCH-PROVIDER-RELOAD
- proof:G-SEARCH-PROVIDER-SETTINGS
- proof:G-SEARCH-ACTIVATE
- proof:G-SEARCH-VIEW
- proof:G-APP-INSTALLED
- cargo:selection_follows_gnome_settings
- cargo:a_provider_installed_later_is_found_on_the_next_discovery
- cargo:typing_in_app_grid_hides_grid_and_clearing_restores_it
- cargo:mid_fade_out_grid_hides_on_search_and_stays_hidden_without_show_apps

**Evidence:**

app search plus GNOME Shell D-Bus search providers with their settings keys (`crates/shell-gtk/src/providers.rs`);
app results as GNOME's 145px tiles with the top hit highlighted under the focused entry, recorded against GNOME 51 in `docs/gnome-parity.md`: overview search 0.3% off.
on the installed Marlin image the J-SEARCH-COMPOSE-* gates type queries through QMP against fixture SearchProvider2 services and check source order, caps, deduplication, a hanging and a failed provider, activation routing and cancellation (`scripts/lib/vm_search_gates.py`; Compass is not covered).
The FlatPark builds of Letters, Tables and Decks have their own report-only leg, `marlin-vm-suite-search` (`scripts/lib/vm_suite_search.py`, #1756); it first ran in [run 51395463699](https://github.com/tuna-os/tuna-desktop/actions/runs/51395463699), where no provider was started because the journey lacked the opt-in that Flatpak's `DefaultDisabled` requires (a Flatpak-installed provider stays off in the overview until it is switched on in Settings > Search, or an image ships a default for `enabled`). A passing run is still owed, so it is not evidence for this row, and Lifafa and Mandelbrot are not on FlatPark.
On the installed published image, the Corral `daily-driver` journey run 2 on beta.3 (`ghcr.io/tuna-os/marlin@sha256:f7859108a9a3a4538929a8b9a34913bf37ba5d6396e51bb8538a7e59af2581db`, 2026-11-14T21:45Z, runner sha256 `08899cfd…`, 29 of 30 steps pass, PR #1144) logged in through the real GDM and passed steps `search-files` (Super, then typing `files`: Files is the highlighted top hit above the Settings search-provider result, frame `09-search-files.png`), `launch-files` (Enter starts nautilus for the session user) and `launch-settings` (typing `settings`, then Enter starts gnome-control-center), all through real noVNC keyboard input;
Corral step IDs are not `tuna-ledger` inputs, so they are cited here rather than in Tests
