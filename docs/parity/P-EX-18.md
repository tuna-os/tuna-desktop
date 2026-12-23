# P-EX-18

**Behavior:** Inline reply in notification banners (Tuna addition beyond GNOME 51, which has none; KDE Plasma's freedesktop extension): an `inline-reply` action opens a one-line field with a Send button in the banner, and the app receives the text as `NotificationReplied(id, text)`; never offered while locked

**Status:** deviation

**Owner:** Deliberate addition; only a sender that offers an `inline-reply` action gets it. Not yet: the portal's `im.reply-with-text` button purpose (org.gtk.Notifications), KDE's `x-kde-reply-*` hints. Owner: shell; tracked in [#1981](https://github.com/tuna-os/tuna-desktop/issues/1981)

**Tests:**

- proof:G-NOTIFY-REPLY
- cargo:intake::tests::capabilities_list_what_a_sender_may_use
- cargo:intake::tests::a_reply_reaches_the_sender_once_as_notification_replied
- cargo:notify::group_tests::a_reply_is_offered_for_inline_reply_and_never_while_locked
- cargo:notify::gtk_action_lifecycle_tests::actual_gtk_captured_actions_obey_resident_lifecycle

**Evidence:**

`GetCapabilities` lists `inline-reply` and `NotificationBus::reply` emits the signal once per notification (`crates/shell-host/src/intake.rs`).
The banner (`crates/shell-gtk/src/notify.rs`) swaps its buttons for a `GtkEntry`, so the active input method types into it, and holds the keyboard and the banner until the reply is sent or Escape collapses it;
an update of the notification keeps the draft, and locking the session removes the field.
The nested proof types a reply into a banner and reads the signal from the session bus.
