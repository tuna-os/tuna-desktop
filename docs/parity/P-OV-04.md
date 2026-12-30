# P-OV-04

**Behavior:** Typing in the overview searches apps and GNOME's system actions (Power Off, Restart, Lock Screen, Log Out, Suspend, Switch User, Lock Screen Rotation, Take a Screenshot) and launches the top hit with Enter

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
- proof:G-SYSTEM-ACTIONS-SEARCH
- proof:G-SEARCH-NO-RESULTS
- cargo:no_results_is_said_only_once_a_query_has_found_nothing
- cargo:keywords_find_the_actions_gnome_does
- cargo:an_unavailable_action_is_not_found
- proof:G-APP-INSTALLED
- cargo:selection_follows_gnome_settings
- cargo:a_provider_installed_later_is_found_on_the_next_discovery
- cargo:typing_in_app_grid_hides_grid_and_clearing_restores_it
- cargo:mid_fade_out_grid_hides_on_search_and_stays_hidden_without_show_apps
- proof:V-RUNA-SEARCH

**Evidence:**

app search plus GNOME Shell D-Bus search providers with their settings keys (`crates/shell-gtk/src/providers.rs`);
app results as GNOME's 145px tiles with the top hit highlighted under the focused entry, recorded against GNOME 51 in `docs/gnome-parity.md`: overview search 0.3% off.
on the installed Marlin image the J-SEARCH-COMPOSE-* gates type queries through QMP against fixture SearchProvider2 services and check source order, caps, deduplication, a hanging and a failed provider, activation routing and cancellation (`scripts/lib/vm_search_gates.py`).
The FlatPark builds of Letters, Tables and Decks have their own report-only leg, `marlin-vm-suite-search` (`scripts/lib/vm_suite_search.py`, #1756); its first run, [51395463699](https://github.com/tuna-os/tuna-desktop/actions/runs/51395463699), started no provider because the journey lacked the opt-in that Flatpak's `DefaultDisabled` requires (a Flatpak-installed provider stays off in the overview until it is switched on in Settings > Search, or an image ships a default for `enabled`).
With the opt-in, all six `V-SUITE-SEARCH-*` assertions passed on `main` in [run 51452332841](https://github.com/tuna-os/tuna-desktop/actions/runs/51452332841) (commit `e1e96e451c69bb9e2890ff948d533e5e98735055`, 2026-12-23): the search started each provider in its own sandbox, a click opened the document, and the providers exited when idle and started again ([facts and limits](../vm-lifecycle.md#report-only-flatpark-suite-search)).
`J-SEARCH-COMPOSE-COMPASS` is that leg's `V-SUITE-SEARCH-COMPASS`, added after that run and not yet run on a guest (#2654).
The ledger does not read that leg, so it is not among this row's Tests; it ran on the source-built Marlin fixture, not a published image, and Lifafa and Mandelbrot wait for their FlatPark entries (tuna-os/gtk-office-suite#2836).
On the installed published image, the Corral `daily-driver` journey run 2 on beta.3 (`ghcr.io/tuna-os/marlin@sha256:f7859108a9a3a4538929a8b9a34913bf37ba5d6396e51bb8538a7e59af2581db`, 2026-11-14T21:45Z, runner sha256 `08899cfd…`, 29 of 30 steps pass, PR #1144) logged in through the real GDM and passed steps `search-files` (Super, then typing `files`: Files is the highlighted top hit above the Settings search-provider result, frame `09-search-files.png`), `launch-files` (Enter starts nautilus for the session user) and `launch-settings` (typing `settings`, then Enter starts gnome-control-center), all through real noVNC keyboard input;
Corral step IDs are not `tuna-ledger` inputs, so they are cited here rather than in Tests

System actions (`system_actions.rs`, shared with Runa) have GNOME 51's titles, icons and keywords, in its translations, and show after the apps while the power menu, the lock button, Switch User and Auto Rotate offer them. G-SYSTEM-ACTIONS-SEARCH types `screenshot`, sees Take a Screenshot and opens the screenshot UI with Return once the overview is gone.

A query that finds nothing says GNOME Shell's "No results.", once every search provider has answered (`search_status.rs`); G-SEARCH-NO-RESULTS types one, clears it and checks the message is gone.
On the installed Marlin image: In Runa's search a typed name finds an installed app and Enter opens it (V-RUNA-SEARCH, `runa/vm/drive`).
