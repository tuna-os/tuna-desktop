# P-WM-13

**Behavior:** An app refused focus through xdg-activation demands attention: the window is flagged and the shell posts "“App” is ready", whose activation focuses it

**Status:** pass (nested)

**Owner:** Not modelled: an X11 client's initial `_NET_WM_STATE` and `_NET_WM_STATE_SKIP_TASKBAR`, stale X11 `_NET_ACTIVE_WINDOW` requests (unhandled for Xwayland clients), and a banner already on screen keeping its old text when the window's title changes (the list updates). Owner: compositor.

**Tests:**

- proof:G-WINDOW-ATTENTION
- cargo:refused_activation_demands_attention_until_the_window_takes_focus
- cargo:a_hidden_window_demands_attention_and_closing_clears_it
- cargo:hub_broadcasts_window_attention_changes_and_hands_newcomers_the_flagged
- cargo:window_attention_follows_the_0_63_window_near_panel_and_round_trips
- cargo:window_attention_reaches_the_shell_without_moving_the_revision
- cargo:app_sourced_shell_notices_follow_the_apps_policy_and_retext_in_place
- runa:a_demanding_window_gets_one_notification_until_it_takes_focus
- runa:each_flag_turning_on_is_a_signal_and_both_off_withdraws
- runa:the_notification_follows_the_title_and_goes_with_the_window
- cargo:launcher_token_activates_another_clients_mapped_window
- proof:S-RUNA-NOTICES

**Evidence:**

mutter 51 `meta-wayland-activation.c` `maybe_activate` (a committed token failing `token_can_activate` → `meta_window_set_demands_attention`, only on an obscured window; unknown tokens ignored), `window.c` (cleared on focus), X11 `_NET_WM_STATE_DEMANDS_ATTENTION` messages and the `WM_HINTS` urgency hint (`urgent`);
gnome-shell `windowAttentionHandler.js` (title the app's name, body `_('“%s” is ready')` with the window title in gnome-shell's gettext domain, the app's notification policy, withdrawn on focus, unmanage or both flags off).
Compositor `windows/attention.rs`, wire 0.64 `WindowAttention`, state file `windows[].demands_attention`/`urgent`;
shell `window_attention.rs`.
G-WINDOW-ATTENTION: a real GTK window presenting itself behind another app's (Calendar's case in #1004) keeps focus where it was and gets the banner, which focuses it;
a direct click withdraws it too.
Calendar on the installed image (`native-core-apps` data leg, [testing.md](../testing.md#gnome-core-applications-installed-image-evidence)): Files opens an `.ics` in the running Calendar with a valid token, but `gcal_application_open` calls `g_application_activate`, whose local `before_emit` (GLib 1bb48a76, 2.85.2 and later; the image ships 2.90.2) resets GTK's startup id, so Calendar presents with a token it mints unfocused;
the leg asserts Calendar stays unfocused with `demands_attention`, the banner reads "“<window title>” is ready" under "Calendar", and clicking it focuses Calendar.
Matches GNOME 51 in the reference container.
In a headless Runa session: a window that may not come to the front is announced as ready and a click goes to it (S-RUNA-NOTICES, `runa/notices`).
