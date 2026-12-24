# P-NT-06

**Behavior:** org.gtk.Notifications: GApplication and Flatpak (portal) notifications show, and their default action and buttons activate the app

**Status:** pass (nested)

**Owner:** GNOME 51 plays no sound for these; Tuna plays the portal's `("file", path)` sound like a freedesktop `sound-file` and nothing for `default` or `silent`. `bytes` icons are written to `$XDG_RUNTIME_DIR/tuna-shell/notification-icons`; the portal's `file-descriptor` icons never reach the shell (xdg-desktop-portal-gnome drops the descriptors), as in GNOME. A card in the date menu activates as its banner does (P-NT-03). Nested proofs only: the CI host's xdg-desktop-portal 1.18 routes portal notifications through xdg-desktop-portal-gtk, which forwards `app.`-only ones to org.gtk.Notifications (G-GTK-NOTIFY-PORTAL); xdg-desktop-portal-gnome 51's own forwarding is driven by a client calling org.gtk.Notifications as its notification.c does (G-GTK-NOTIFY-INVOKED); owner #1531

**Tests:**

- proof:G-GTK-NOTIFY-OWNER
- proof:G-GTK-NOTIFY-INVALID
- proof:G-GTK-NOTIFY-GAPP
- proof:G-GTK-NOTIFY-PORTAL
- proof:G-GTK-NOTIFY-INVOKED
- proof:G-GTK-NOTIFY-NO-OWNER-OPEN
- cargo:intake::tests::live_bus::gtk_notifications_file_activate_and_remove_like_gnome_shell
- cargo:intake::tests::live_bus::gtk_notifications_open_app_when_action_owner_is_missing
- cargo:intake::tests::live_bus::gtk_notifications_failing_running_app_action_does_not_open_app
- cargo:gtk_notifications::tests::buttons_and_default_action_route_like_gnome
- cargo:gtk_notifications::tests::priority_wins_over_urgent_as_in_gnome
- cargo:gtk_notifications::tests::serialized_icons_read_as_gicon_deserialize_does
- cargo:gtk_notifications::tests::object_paths_follow_gapplication
- cargo:gtk_notifications::tests::only_a_file_sound_plays
- cargo:gtk_notifications::tests::targets_survive_the_queue_file_encoding
- cargo:gtk_notifications::tests::service_unknown_errors_trigger_open_app_fallback
- cargo:notifications::tests::gtk_notifications_keep_their_routing_and_icon_across_a_restart

**Evidence:**

The shell owns `org.gtk.Notifications` beside `org.freedesktop.Notifications` and implements GNOME 51's `GtkNotificationDaemon` (js/ui/notificationDaemon.js; `crates/shell-host/src/gtk_notifications.rs`) over the same notification center, so banners, the date menu's list, Do Not Disturb, the per-app policy and the lock screen apply unchanged (P-NT-01 to P-NT-03).
`AddNotification` files under the app whose `<app_id>.desktop` is installed (its name and icon are the source), refuses an invalid or unknown app id with `org.gtk.Notifications.Error.InvalidApp`, replaces the app's earlier notification with the same id, maps `priority` (else `urgent`) to the urgency and draws the notification's `icon` beside its text (GNOME's message icon);
`RemoveNotification` takes it away.
The default action and buttons: an `app.` action goes to the app's `org.freedesktop.Application.ActivateAction` (D-Bus activating it) with an activation token—and when that call fails with `ServiceUnknown` because the app owns no bus name and has no `.service` activation, falls back to opening the app without replaying the notification's command ([#1855](https://github.com/tuna-os/tuna-desktop/issues/1855))—any other name is emitted as `ActionInvoked`, which xdg-desktop-portal-gnome 51 relays to the portal app, and a notification without a default action opens its app;
the overview hides and the calendar closes.
Before this, xdg-desktop-portal-gnome 51 dropped every Flatpak app's notification ("proxy is for the well-known name org.gtk.Notifications without an owner", 20 a day on the owner's laptop; [#1531](https://github.com/tuna-os/tuna-desktop/issues/1531)).
