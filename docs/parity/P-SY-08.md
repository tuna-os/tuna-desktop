# P-SY-08

**Behavior:** Session save and restore (window restoration across logout and reboot; Tuna also reopens the apps, which GNOME 51 does not)

**Status:** deviation

**Owner:** Deliberate difference: Tuna reopens apps and their windows after a login by default (`org.tuna.desktop.session app-restore` and `restore-windows`, #4019), where GNOME 51 has app save and restore switched off; turning off "Reopen Windows After Login" (`save-restore`) turns both off. Store is JSON at `$XDG_DATA_HOME/tuna/` rather than Mutter's `session.gvdb`; also kept: output name and place, and the floating rectangle under maximized/tiled/fullscreen; at most 256 sessions (least recently used go) of 256 toplevels; `remove_toplevel` forgets unheld names; `already_added`, `invalid_reason` and `rename` honoured (Mutter 51 does not); a window returns to its saved output while that is connected and otherwise moves wholly onto one; sessions are bound to their Flatpak sandbox (#1633, owner-accepted deviation): a session created inside a `wp_security_context_v1` context is stored with its sandbox engine and app id and opens again only for a client of the same engine and app id, an unsandboxed session only for an unsandboxed client, and any other id is treated as unknown (a new session, no error, no `replaced`), where Mutter 51 lets any client holding an id take the session over; a Flatpak app that changes engine or app id loses its layout; sessions stored by an earlier build have no `sandbox` key and load as `Host`, so a Flatpak app's old session is refused to that app once (a one-time layout loss) and stays claimable by any unsandboxed client until it is replaced; app relaunch (#1634): with Tuna's `org.tuna.desktop.session app-restore` on, the compositor's `org.gnome.SessionManager` reports `RestoreSupported` true and serves gnome-session 51's private `RegisterRestore`, `UnregisterRestore` and `DeletedInstanceIds` (store `$XDG_STATE_HOME/tuna/app-sessions.json`, sealed when the end of the session is asked for, discarded when `save-restore` is false; an app that takes the session down as it is reopened is not reopened at the next login), and relaunches the apps open at logout through `gio launch` of their desktop files; unlike gnome-session, XDG autostart still runs when apps are relaunched (G-APP-RESTORE*, docs/design/session-restore.md decisions); multi-output hardware restore (#4017), reopening on an installed image and a stock GTK 4.26 app are later, unproven scope. Owner: #338, #1633

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-SESSION-RESTORE
- proof:G-SESSION-RESTORE-STATE
- proof:G-SESSION-RESTORE-OPTIN
- proof:G-SESSION-RESTORE-ORDER
- proof:G-SESSION-RESTORE-CRASH
- proof:G-WINDOW-MEMORY
- proof:G-WINDOW-MEMORY-STRIP
- proof:G-WINDOW-MEMORY-AUTOSTART
- cargo:an_app_that_autostart_opens_is_not_opened_again
- cargo:an_app_that_autostart_starts_here_is_left_to_it
- cargo:apps_that_took_the_session_down_are_not_opened_at_the_next_login
- cargo:prompts_and_other_hidden_entries_are_not_opened
- cargo:a_new_window_takes_its_title_first_then_the_apps_first_and_only_at_login
- proof:G-SESSION-RESTORE-GTK
- proof:G-SESSION-RESTORE-GTK-EXIT
- proof:G-SESSION-RESTORE-GTK-PRISTINE
- proof:G-SESSION-RESTORE-GTK424
- proof:G-SESSION-RESTORE-QT
- proof:G-SESSION-RESTORE-OUTPUTS-BOTH
- proof:G-SESSION-RESTORE-OUTPUTS-MISSING
- proof:G-SESSION-RESTORE-OUTPUTS-PRIMARY
- proof:G-SESSION-RESTORE-OUTPUTS-SCALE
- cargo:a_restored_window_returns_to_its_saved_output_when_the_layout_moved
- cargo:a_window_from_a_missing_output_lands_wholly_on_screen
- cargo:a_restarted_compositor_puts_session_windows_back
- cargo:a_window_closed_just_before_its_client_exits_is_still_recorded
- cargo:restoring_a_toplevel_already_mapped_but_not_committed_still_applies
- cargo:windows_record_their_state_when_they_close_not_when_their_session_goes
- cargo:unknown_ids_start_new_sessions_and_removal_forgets
- cargo:another_client_takes_a_session_over_and_the_same_client_cannot_twice
- cargo:session_requests_raise_mutters_protocol_errors
- cargo:the_global_is_advertised_at_mutters_version
- cargo:store_round_trips_mutter_keys_and_state_numbers
- cargo:newer_session_data_restores_nothing_but_the_session_stays_known
- cargo:wrongly_typed_fields_are_skipped_not_the_toplevel
- cargo:restored_rectangles_stay_where_an_output_shows_them
- cargo:a_session_id_from_another_app_or_sandbox_opens_a_new_session
- cargo:a_session_opens_only_for_the_sandbox_that_created_it
- cargo:the_sandbox_owner_is_stored_and_fails_closed_when_unreadable
- cargo:a_truncated_store_restores_nothing_and_the_next_write_replaces_it
- cargo:windows_follow_their_output_when_monitors_are_rearranged_or_gone
- cargo:a_rectangle_across_two_outputs_stays_where_its_centre_is_shown
- cargo:a_saved_workspace_past_the_last_one_lands_after_the_last_non_empty_one
- cargo:bus_callers_inhibit_and_their_departure_releases_the_idle_lock
- proof:G-APP-RESTORE-OFF
- proof:G-APP-RESTORE
- proof:G-APP-RESTORE-CRASH
- proof:G-APP-RESTORE-DISCARD
- cargo:apps_register_for_restore_and_the_end_of_the_session_seals_them
- cargo:with_app_restore_off_the_restore_methods_do_not_exist
- cargo:a_clean_logout_relaunches_running_apps_with_reason_restore
- cargo:a_crash_is_never_relaunched_and_the_next_launch_recovers
- cargo:a_session_that_crashed_relaunches_nothing_and_recovers
- proof:G-RESTORE-PORTAL
- proof:G-RESTORE-LOGOUT
- proof:G-RESTORE-CRASH
- proof:G-RESTORE-SLOW-SAVE
- cargo:a_confirmed_logout_waits_for_apps_to_save_but_not_for_ones_that_left_or_never_answer
- cargo:sleep_and_an_outside_reboot_wait_for_apps_to_save
- proof:G-RESTORE-LOGIN-TIME
- proof:G-RESTORE-EXTENSIONS
- proof:G-RESTORE-TRANSFER
- proof:G-RESTORE-ASSIST
- cargo:a_page_and_its_file_come_back
- cargo:remote_help_saves_nothing
- cargo:state_saved_through_the_interface_comes_back_after_a_logout_or_crash
- cargo:an_ordinary_launch_restores_nothing
- cargo:stock_gtk_has_no_api_so_the_helper_is_inactive
- proof:G-RESTORE-FLATPAK-PORTAL
- proof:G-RESTORE-FLATPAK-LOGOUT
- proof:G-RESTORE-FLATPAK-CRASH
- proof:G-RESTORE-FLATPAK-SLOW-SAVE
- proof:G-RESTORE-FLATPAK-ISOLATION
- proof:G-RESTORE-LOGIN-TIME
- cargo:a_column_comes_back_with_its_windows_order_width_and_tabs
- cargo:a_place_in_the_strip_survives_the_file_and_bad_ones_are_dropped
- cargo:the_portal_registers_into_the_same_store_and_close2_tells_quits_from_crashes

**Evidence:**

GNOME 51 restores windows only for clients that opt in through Mutter 51's `xdg_session_manager_v1` v1;
gnome-session 51 has its app save/restore switched off (`RestoreSupported` false), so GNOME Settings hides "Reopen Windows After Login" and `save-restore` changes nothing.
The compositor serves the same protocol (`crates/compositor/src/xdg_session.rs`, `docs/protocols.md`): the global is advertised at v1, a session's toplevels record workspace, floating and maximized/tiled/fullscreen rectangles, minimized and output when their window closes while the session is live and at compositor exit, as Mutter records them (`on_window_unmanaging`; a destroyed or disconnected session detaches its toplevels first, `xdg_session_destructor`);
like Mutter, minimized is written but never restored;
the store (`$XDG_DATA_HOME/tuna/window-sessions.json`, Mutter's keys and state numbers) is written 3 s after a change and synchronously at exit;
`restore_toplevel` before the first commit puts the window back with `restored` ahead of its first configure;
`org.gnome.SessionManager` reports `RestoreSupported` false only with `app-restore` off (G-APP-RESTORE-OFF).
G-SESSION-RESTORE (`scripts/tuna-session-restore-proof`, gtk-shell job) moves and resizes a session window with real pointer drags, sends it to workspace 2 and maximizes another with real keys, SIGTERMs the nested compositor, starts it again and checks the reconnecting client gets both back;
the same client without a session is placed as usual.
G-SESSION-RESTORE-GTK* (`scripts/tuna-session-restore-gtk-proof`, session-restore-gtk job, #1631) does the same with a real GTK app: no GNOME 51 app can opt in (GTK 4.24 has no public `support-save`; GTK 4.23.3 deferred it to GTK 4.26), so the gate builds GTK 4.23.2, pinned by tag commit and tarball SHA-256, in a Fedora 45 container;
that app's moved, resized, workspace-2 window and its maximized window come back after SIGTERM and a new compositor through GTK's own session id, a window closed with Ctrl+W comes back when the app is launched again (moved and resized, then maximized), `GTK_OVERRIDE_RESTORE_REASON=pristine` places it as usual, and the same source built against Fedora's GTK 4.24 never asks for a session and is placed as usual, the GNOME 51 baseline.
A window closed just before its client exits (GTK's quit) is recorded, as Mutter records it on unmanage.
G-SESSION-RESTORE-QT (`tests/session-restore-gtk/qt.py`, same script and job, #4018) does the same with a Qt 6.12.1 app from Fedora 45 that gives its two windows roles, saves `sessionId()` and passes it back as `-session`: both come back, and without it the app is placed as usual. It runs with `XDG_CURRENT_DESKTOP=Tuna:GNOME`; a later Qt, whose 6.12 branch turns the protocol off on GNOME desktops, runs with `QT_WAYLAND_ENABLE_XDG_SESSION_MANAGER=1`, and the receipt records the version and both.
The unwired gnome-session relaunch facade (`session_restore.rs`, #654) was removed.
The compositor logs how many session windows it recorded at exit, and how many a client left open and unrecorded, so a shutdown's journal shows which went first (G-SESSION-RESTORE-ORDER; `scripts/tuna-corral-journey --session-restore` reads it at reboot, and on an image without those lines compares the stores before and after it, #1632).
After a crash the layout last saved comes back, not the one on screen: G-SESSION-RESTORE-CRASH closes a moved window, waits for the running compositor to save it, unmaximizes the other, SIGKILLs the compositor and checks the next one restores the closed window where it was closed and the other still maximized, from a store holding no window title or app id.
[Run 51559500913](https://github.com/tuna-os/tuna-desktop/actions/runs/51559500913) of the `session-restore-journey` workflow on main (2026-12-24) is green: all 12 steps of the installed journey passed.
It booted `ghcr.io/tuna-os/marlin@sha256:7078d6735ebaddc5ffc0e448016d42c5cea2d85a905b4384de340c94207285d2` (booted manifest `sha256:5aeaafd51a0db2ce01267fa2a76b265280299eaffb7ef10b73a4aea825a9002f`) with `tuna-desktop 1.0.0beta.3-1` in a QEMU VM.
Passed: `sr-booted`, `sr-login-initial`, `sr-start-clients`, `sr-move-windows`, `sr-logout-power-menu`, `sr-login-after-logout`, `sr-move-before-reboot`, `sr-reboot-power-menu`, `sr-login-after-reboot`, `sr-negative-control`, `sr-compositor-crash`, `sr-login-after-crash`.
Logout, reboot and a SIGKILLed compositor each brought the test client's layout back, and the same client without a session (the negative control) was placed as usual; no Qt 6 app was in the image, so none was exercised.
The shutdown order at reboot was `compositor_before_scope`, basis `store`: it was inferred from the stores before and after the reboot, and the journal did not show it.
The store read before the reboot still held the main window's old rectangle, and the one read after it held the layout on screen at the reboot, so the compositor recorded the open windows at its exit, before the client left.
No recording on disconnect was needed, so the semantics of a normal quit are unchanged.
That build predates the compositor's exit lines (commit 9b85cd06a), so the manifest has no count of windows recorded at exit (`recorded_at_exit` is null), and its `left_unrecorded` of 0 means only that no such line was found; a Marlin image with a later build can show the order in the journal.
A second run on main the same day, [run 51561302989](https://github.com/tuna-os/tuna-desktop/actions/runs/51561302989), on the same image and package, also passed all 12 steps with the same order and basis.
History: [run 51517969749](https://github.com/tuna-os/tuna-desktop/actions/runs/51517969749) (2026-12-24), on the same image, failed only `sr-reboot-power-menu`, on `shutdown ordering measured` (order `unknown`), because the journal of that build cannot show the order and the journey did not yet compare the stores.
Two outputs (#4017): G-SESSION-RESTORE-OUTPUTS-* (`scripts/tuna-session-restore-outputs-proof`, hotplug job) runs the compositor on two vkms connectors, saves a window on each, and logs in again with both connected, with the second unplugged, with the primary changed and with another scale.
A window returns to its saved output while that is connected, even when a changed layout puts its old position on the other one;
otherwise it moves wholly onto a connected output and takes a click.
Later scope, not proven by this row:
restore on real hardware with several monitors has not been measured (docs/design/session-restore.md and [#4017](https://github.com/tuna-os/tuna-desktop/issues/4017));
a stock GTK 4.26 app is to be checked once GTK ships the API again;
no GNOME 51 app can opt in,
so the real-app proof uses the pinned GTK 4.23.2 build.
Tuna's own `restore-windows` (#4012), for apps with no session support: G-WINDOW-MEMORY* (`scripts/tuna-session-restore-proof`, gtk-shell job) starts the app again at the next nested login, places its window, brings back strip column order, widths and tile order, and leaves an autostarted app to autostart (played by the proof); the installed journey (`scripts/tuna-corral-journey --session-restore`, `sr-memory-*`) now has logout and reboot steps for it, but no run has passed them yet.
Beyond GNOME 51 (docs/design/session-restore.md, full session restore): scroll mode puts a window back into its strip column, and the compositor serves the SaveRestore portal backend. G-RESTORE-* (`scripts/tuna-session-restore-full-proof`, session-restore-gtk job) builds GTK 4.24.1 and xdg-desktop-portal 1.22.1 with `patches/`, and restores a real app with its windows, columns and text after logout and login, and after a kill.
G-RESTORE-FLATPAK-* run the same journey with that app as a Flatpak that bundles the patched GTK, on a runtime with no patches: it registers through the portal from the sandbox, its stored window session is bound to `org.flatpak` and its app ID, and a second Flatpak given the session id and state file path gets a new, empty session and cannot read the file.
That runtime is made from the proof container's own libraries, so that CI does not wait for Flathub; with `--gnome-runtime` the script does the same with the app built on Flathub's GNOME 51 runtime with `packaging/flatpak/gtk-session-restore.json`, and it passed by hand on 2026-12-31 ([run 53046325728](https://github.com/tuna-os/tuna-desktop/actions/runs/53046325728), all five gates); no installed image or multi-output hardware is covered.
G-RESTORE-EXTENSIONS, in the run without a Flatpak, gets the packaged `tuna-extensions` back at the same size on the same page, leaves its search service unregistered, and recovers the page in a window a search opens after a crash; it finds the API at run time (`crates/restorable`).
G-RESTORE-TRANSFER and G-RESTORE-ASSIST, in the same run, get `tuna-transfer-app` back on the review of the same list file with nothing applied, and `tuna-assist-app` back with its window only: after a typed code, an invitation and a consent, against a stand-in `org.tunaos.Assist1`, no state file holds any of them.
