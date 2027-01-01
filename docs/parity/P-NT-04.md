# P-NT-04

**Behavior:** Media player controls (MPRIS) in the notification list

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-NOTIFY-CALENDAR-MEDIA
- proof:G-NOTIFY-LOCK-MEDIA
- runa:shared::mpris::tests::media_section_hides_players_that_cannot_play
- runa:shared::mpris::tests::media_policy_follows_enable_and_lock_screen_like_gnome
- runa:shared::mpris::tests::raising_prefers_the_app_then_the_players_own_raise
- runa:shared::mpris::tests::metadata_is_validated_like_mpris_js
- cargo:lock_notifications::tests::play_pause_icon_follows_playback_status
- cargo:notify::media_list_tests::media_messages_sit_above_notifications_like_gnome
- cargo:notify::media_list_tests::players_keep_the_placeholder_away_but_never_make_clear_sensitive
- proof:S-RUNA-LOCK-PARTS

**Evidence:**

The date menu's message list shows each MPRIS player on the session bus that can play as GNOME 51's `MediaMessage`, newest first and above the notification groups (`crates/shell-common/src/mpris.rs`, `crates/shell-gtk/src/notify.rs`; gnome-shell `js/ui/mpris.js`, `messageList.js` `MessageView`): its app's name and icon (else its `Identity`), cover or `audio-x-generic-symbolic`, track and artists, and Previous / Play-Pause / Next that drive the player, previous and next insensitive when it cannot skip.
Activating the message raises the player's app, else the player's own `Raise()`, and closes the menu.
A player hides while its app's `enable` setting is off and leaves when it leaves the bus;
Do Not Disturb does not hide it;
players keep "No Notifications" away but never make Clear sensitive (G-NOTIFY-CALENDAR-MEDIA).
The lock screen lists the same `MediaMessage` (P-NT-03, G-NOTIFY-LOCK-MEDIA).
Nested proofs only: a paired GNOME 51 VM capture, a real player's cover art and the add/remove zoom are unmeasured, and raising on activation is unit-tested only.
([#1037](https://github.com/tuna-os/tuna-desktop/issues/1037))
In a headless Runa session: a player shows on the lock screen and its button reaches it (S-RUNA-LOCK-PARTS, `runa/lock-parts`).
