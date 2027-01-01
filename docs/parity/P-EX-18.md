# P-EX-18

**Behavior:** Inline reply in notification banners (Tuna addition beyond GNOME 51, which has none; KDE Plasma's freedesktop extension): an `inline-reply` action opens a one-line field with a Send button in the banner, and the app receives the text as `NotificationReplied(id, text)`; an `org.gtk.Notifications` button with the purpose `im.reply-with-text` opens the same field, and the text arrives with its action; never offered while locked

**Status:** deviation

**Owner:** Deliberate addition; only a sender that offers an `inline-reply` action or an `im.reply-with-text` button gets it. A direct `org.gtk.Notifications` caller gets it now. Sandboxed apps going through the portal get it only with the patched backend: xdg-desktop-portal removes `purpose` unless the backend reports Notification version 2. The downstream xdg-desktop-portal-gnome 51.0 RPM patch, merged in tuna-os/tunaos-packages ([PR #1518](https://github.com/tuna-os/tunaos-packages/pull/1518)), reports it on a session whose `XDG_CURRENT_DESKTOP` includes `Tuna`; with a stock backend they do not get the field. The patch does not cover Arch-based images, including Marlin. Not yet: KDE's `x-kde-reply-*` hints. Owner: shell; backend patch: [tunaos-packages#1511](https://github.com/tuna-os/tunaos-packages/issues/1511)

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-NOTIFY-REPLY
- proof:G-GTK-NOTIFY-REPLY
- cargo:intake::tests::capabilities_list_what_a_sender_may_use
- cargo:intake::tests::a_reply_reaches_the_sender_once_as_notification_replied
- cargo:gtk_notifications::tests::a_reply_purpose_makes_a_reply_button
- cargo:intake::tests::live_bus::a_gtk_reply_button_sends_its_text_once_after_the_target
- cargo:notifications::tests::a_gtk_button_without_a_reply_flag_loads_as_a_plain_one
- cargo:notify::group_tests::a_gtk_reply_button_takes_a_reply_and_is_left_out_while_locked
- cargo:notify::group_tests::a_reply_is_offered_for_inline_reply_and_never_while_locked
- cargo:notify::gtk_action_lifecycle_tests::actual_gtk_captured_actions_obey_resident_lifecycle
- proof:S-RUNA-NOTICES

**Evidence:**

`GetCapabilities` lists `inline-reply` and `NotificationBus::reply` emits the signal once per notification (`crates/shell-host/src/intake.rs`).
The banner (`crates/shell-gtk/src/notify.rs`) swaps its buttons for a `GtkEntry`, so the active input method types into it, and holds the keyboard and the banner until the reply is sent or Escape collapses it;
an update of the notification keeps the draft, and locking the session removes the field.
Runa's banner (`runa/src/banner.rs`) has the same field for both kinds of sender; `runa/notices` types a reply to an `org.gtk.Notifications` button in a headless session and reads the text from `ActionInvoked`.
For an `org.gtk.Notifications` reply button the text goes last in the parameter array: `ActivateAction` for an `app.` action, `ActionInvoked` (after the platform data) for any other (`crates/shell-host/src/gtk_notifications.rs`).
The nested proofs type a reply into a banner of each kind and read the signal from the session bus; the second calls `org.gtk.Notifications` directly, so no end-to-end reply from a sandboxed app is proven: no nested proof takes a typed reply through the portal (G-GTK-NOTIFY-PORTAL goes through it for a plain button only), and the Ubuntu proof image uses a stock backend.
