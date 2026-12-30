# P-NT-01

**Behavior:** Notification banners show top-center one at a time with actions and dismissal

**Status:** pass (nested)

**Owner:** —

**Tests:**

- cargo:intake::tests::live_bus::stub_notify_shows_a_banner_and_close_notification_dismisses_it
- proof:G-NOTIFY-BANNER
- proof:G-NOTIFY-SEND
- proof:G-NOTIFY-MARKUP
- proof:G-NOTIFY-LINK-A11Y
- proof:NOTIFY-LINK-A11Y
- proof:G-NOTIFY-IMAGE
- cargo:notification_image::tests::image_data_is_stored_as_png
- cargo:notification_image::tests::bad_image_data_is_refused
- cargo:notification_image::tests::the_first_usable_hint_wins
- cargo:notification_image::tests::only_local_files_and_theme_names_are_read
- cargo:notification_image::tests::special_and_big_files_are_refused
- cargo:intake::tests::notify_files_the_image_hint_and_a_replacement_updates_it
- cargo:body_markup::tests::only_web_and_mail_links_are_links
- cargo:body_markup::tests::malformed_and_unknown_tags_are_literal
- cargo:notify::group_tests::hostile_bodies_are_valid_pango_showing_their_plain_text
- runa:shared::uninstall::tests::notices_show_markup_in_an_app_name_literally
- proof:G-NOTIFY-BLOCKED
- proof:G-NOTIFY-EXPIRE
- cargo:notify::timer_tests::banners_time_out_like_gnome
- cargo:notify::timer_tests::one_banner_at_a_time_like_the_message_tray
- cargo:notifications::tests::full_queue_leaves_new_arrivals_in_history_like_gnome
- cargo:notifications::tests::notify_queues_banner_and_history_in_order
- cargo:notifications::tests::high_urgency_is_held_by_dnd_and_persists
- cargo:notify::timer_tests::an_updated_banner_on_screen_shows_again_in_place
- cargo:transient::tests::an_updated_banner_pops_again_from_where_it_stands
- proof:V-NOTIFY
- proof:V-RUNA-NOTIFY

**Evidence:**

GTK shell banners top-center with actions, close, and GNOME's expiry (4 s after the banner has dropped in, or 2 s after an away user returns, through org.gnome.Mutter.IdleMonitor);
GNOME's message tray queue: one banner on screen, critical ones next, at most three waiting with the one on screen, later arrivals only in the list, only an expired banner slides out, and a notification updated in place while its banner is up shows again on that banner (`_updateShowingNotification`) instead of queuing;
GNOME's urgency levels: low never banners (list only), the shell's own `Urgency.HIGH` (wellbeing) queues ahead of normal but, unlike critical, is held by Do Not Disturb and expires;
recorded against GNOME 51 in `docs/gnome-parity.md`: notification banner 0.4% off;
on the installed Marlin image V-NOTIFY sends real notify-send banners and checks top-centre placement, one at a time, an action press with the pointer on the banner (GNOME 51 shows a banner's action buttons only expanded, gnome-shell 51 js/ui/messageList.js:628-649, and expands a shown banner under the pointer, js/ui/messageTray.js:977-997, :1105-1108), Delete and Escape close reasons and that low urgency never banners (`scripts/lib/vm_shell_gates.py`);
a `Notify` body is read as the freedesktop `body-markup` subset (`b`, `i`, `u`, web and mail links; [limits](../notifications.md)), sanitized in `crates/shell-host/src/body_markup.rs`, with anything else shown as literal text;
its `image-data` or `image-path` picture is drawn beside the text at 48 px in the banner and the list (`crates/shell-host/src/notification_image.rs`), never downloaded.
On the installed Marlin image: The button of Runa's banner answers the app and takes the banner away (V-RUNA-NOTIFY, `runa/vm/drive`).
