# P-PN-02

**Behavior:** Clock opens calendar plus notification list

**Status:** pass

**Owner:** —

**Tests:**

- proof:G-CAL-OPEN
- proof:G-DATEMENU-OVER-OVERVIEW
- cargo:the_top_bar_and_its_menus_stack_above_the_overview
- proof:G-CAL-EVENTS
- proof:G-CAL-LAUNCH
- proof:G-NOTIFY-LIST
- proof:G-NOTIFY-CLEAR
- cargo:titles_follow_gnome_51
- cargo:event_times_follow_gnome_51
- cargo:overlap_sort_and_recurrence_follow_gnome
- cargo:added_updated_and_removed_payloads_follow_the_calendar_server
- cargo:malformed_payloads_change_nothing_and_never_panic
- cargo:all_day_and_multi_day_events_land_on_their_days_across_dst
- cargo:server_vanishing_clears_events_and_calendars
- proof:V-CALENDAR
- proof:V-RUNA-MENUS
- proof:V-RUNA-NOTIFY

**Evidence:**

GTK shell calendar popover lists notifications with Clear (`crates/shell-gtk/src/notify.rs`);
events from org.gnome.Shell.CalendarServer (`crates/shell-gtk/src/events.rs`) mark days with GNOME's dot and list in the events card, titled and timed as dateMenu.js does, the card hidden without calendars;
the installed Marlin image's CalendarServer answers on the user bus on 5/5 boots (V-CALENDAR, CI run 38878636595 and published-image nightly 38844351544)
On the installed Marlin image: Runa's calendar opens by a click and by Super+V, with the notifications kept while undisturbed (V-RUNA-MENUS, V-RUNA-NOTIFY, `runa/vm/drive`).
