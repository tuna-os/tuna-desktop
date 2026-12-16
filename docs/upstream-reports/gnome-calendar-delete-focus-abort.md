# gnome-calendar: deleting an event from its editor aborts Calendar when the undo toast expires

For the GNOME Calendar issue tracker (gitlab.gnome.org/GNOME/gnome-calendar).

## Summary

Open an event's popover from the month view, choose **Edit Additional
Details**, and press **Delete Event** in the editor. About five seconds later,
when the "Event deleted" toast expires, Calendar aborts:

```
GcalMonthViewRow:ERROR:../gnome-calendar/src/gui/views/gcal-month-view-row.c:1459:gcal_month_view_row_focus_underlying_cell: assertion failed: (GCAL_IS_MONTH_VIEW_ROW (self))
Bail out! GcalMonthViewRow:ERROR:../gnome-calendar/src/gui/views/gcal-month-view-row.c:1459:gcal_month_view_row_focus_underlying_cell: assertion failed: (GCAL_IS_MONTH_VIEW_ROW (self))
```

The event is still deleted, because removal from EDS is what triggers the
abort.

## Versions

- gnome-calendar 51.0 (Arch `gnome-calendar 51.0-1`)
- GTK 4.24.2, libadwaita 1.10.0, GLib 2.90.2
- Seen on the Tuna Desktop Marlin image (Wayland, llvmpipe). The path below is
  client-side only, so the compositor does not affect it.

## Causal chain

1. The editor emits `remove-event`. `on_event_editor_dialog_remove_event_cb`
   (`src/gui/gcal-window.c:999`) adds a 5-second undo toast (`:1019`) and
   **hides** the event's widgets in the views (`hide_widget`, `:1035`).
2. When the editor closes, `AdwDialogHost` gives focus back to the widget it
   saved when the dialog opened (`adw-dialog-host.c:236`,
   `gtk_window_set_focus (root, self->last_focus)`). It saved the nearest
   *mapped* ancestor of the focus widget (`:602-608`). Focus was in the
   event's popover, so that ancestor is the event widget (a `GcalEventWidget`).
   `gtk_window_set_focus` calls `gtk_widget_grab_focus` (`gtkwindow.c:5351`),
   which checks sensitivity and focusability but not visibility
   (`gtkwidget.c:5243`). The root's focus therefore lands on the event widget
   that step 1 just hid.
3. The toast expires. `on_toast_dismissed_cb` (`gcal-window.c:972`) removes
   the event from EDS, and the month view unparents its widget. Unparenting
   the focus widget does not clear the root's focus at once:
   `gtk_widget_unparent` calls `_gtk_window_unset_focus_and_default`
   (`gtkwidget.c:2708`, `gtkwindow.c:5371`), which only schedules a focus move
   for after-paint.
4. At after-paint, `maybe_unset_focus_and_default` (`gtkwindow.c:4908`)
   finds no parent left for the removed widget and calls
   `gtk_widget_child_focus (window, GTK_DIR_TAB_FORWARD)` (`:4930`). The
   root's focus is still the detached event widget.
5. `gcal_month_view_focus` (`src/gui/views/gcal-month-view.c:1673`) takes the
   `GTK_DIR_TAB_FORWARD && GCAL_IS_EVENT_WIDGET (focused)` branch (`:1726`).
   The parent class does not take focus, and
   `gtk_widget_get_ancestor (focused, GCAL_TYPE_MONTH_VIEW_ROW)` returns NULL
   for the detached widget. `gcal_month_view_row_focus_underlying_cell (NULL, …)`
   (`:1731`) then fails `g_assert (GCAL_IS_MONTH_VIEW_ROW (self))`
   (`gcal-month-view-row.c:1459`).

The toast's Dismiss button cannot be used to avoid this:
`focus-on-click` is FALSE on it (`adw-toast-widget.ui`), so clicking it leaves
focus on the hidden event widget.

## Reproduction

1. Have one non-recurring event in a writable calendar, and the month view open.
2. Click the event, then **Edit Additional Details**, then **Delete Event**
   (the row at the bottom of the editor).
3. Keep the pointer off the toast and wait five seconds.

Expected: the event disappears and Calendar keeps running.
Actual: Calendar aborts with the assertion above.

## Evidence (Tuna CI run 46309595052, data leg)

```
gnome-calendar[40087]: GcalMonthViewRow:ERROR:../gnome-calendar/src/gui/views/gcal-month-view-row.c:1459:gcal_month_view_row_focus_underlying_cell: assertion failed: (GCAL_IS_MONTH_VIEW_ROW (self))
systemd[1566]: dbus-:1.2-org.gnome.Calendar@2.service: Main process exited, code=dumped, status=6/ABRT
Stack trace of thread 40087:
#4  g_assertion_message_expr (libglib-2.0.so.0 + 0x94059)
#5  gcal_month_view_row_focus_underlying_cell (gnome-calendar + 0x5a2d2)
#6  n/a (libgtk-4.so.1 + 0x2b3525)      ← child_focus recursion
#7  n/a (libadwaita-1.so.0 + 0x10280e)
…
#16 n/a (libgtk-4.so.1 + 0x2bd7a3)
#17 n/a (libgtk-4.so.1 + 0x2bd48e)
#18 g_closure_invoke … #22 g_signal_emit   ← GdkFrameClock "after-paint"
#27 g_main_context_iteration
```

## Suggested fix

Either of these would do:

- In `gcal_month_view_focus`, return the parent class's result when `focused`
  has no `GcalMonthViewRow` ancestor (`row == NULL`), at `:1731` and the
  same pattern at `:1710`, instead of asserting.
- Move focus off an event widget before hiding it in
  `on_event_editor_dialog_remove_event_cb`, so the dialog host cannot restore
  focus to a hidden widget.

## Tuna's handling

The `native-core-apps` data leg checks that the delete reached EDS (and the
production DAV server). It then requires that Calendar's departure is exactly
this abort: SIGABRT, this assertion in Calendar's own journal lines, and the
frame in systemd-coredump's backtrace. After that it starts Calendar fresh
(`scripts/lib/core_apps_data.py` `_calendar_after_delete`). Any other
departure, or none, fails the leg.
