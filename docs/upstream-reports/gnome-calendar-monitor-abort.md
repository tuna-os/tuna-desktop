# gnome-calendar: first search after launch aborts Calendar on a monitor start-up race

For the GNOME Calendar issue tracker (gitlab.gnome.org/GNOME/gnome-calendar).

## Summary

Launch Calendar and use its search for the first time (e.g. open the header's
**Search Events** and type an event title). While the search runs, Calendar
aborts:

```
GcalCalendarMonitor:ERROR:../gnome-calendar/src/core/gcal-calendar-monitor.c:898:message_queue_source_prepare: assertion failed: (GCAL_IS_THREAD (self->thread) || (!self->thread && g_async_queue_length (self->messages) == 0))
Bail out! GcalCalendarMonitor:ERROR:../gnome-calendar/src/core/gcal-calendar-monitor.c:898:message_queue_source_prepare: assertion failed: (GCAL_IS_THREAD (self->thread) || (!self->thread && g_async_queue_length (self->messages) == 0))
```

The search never completes; the process dies with SIGABRT.

## Versions

- gnome-calendar 51.0-1
- GLib 2.90.2, GTK 4.24.2, libadwaita 1.10.0, llvmpipe (Tuna Desktop Marlin image, Wayland)

## Causal chain

1. `gcal_search_engine_search` (`src/search/gcal-search-engine.c`) first sets
   the timeline filter (`gcal_timeline_set_filter`) and only then subscribes
   the new search model (`gcal_timeline_add_subscriber`), whose range update
   spawns each calendar's monitor thread (`gcal_timeline.c` `update_range`
   into `gcal_calendar_monitor_set_range` → `maybe_spawn_view_thread` →
   `g_thread_new`).
2. `gcal_calendar_monitor_set_filter` unconditionally pushes FILTER_UPDATED
   into the monitor's message queue (`notify_view_thread`), even when no view
   thread exists yet — so on the first search after launch the queue already
   holds a message before the thread is spawned.
3. The new thread's first `message_queue_source_prepare` can run before
   `g_thread_new` returns on the main thread (the function's own comment
   calls this out as valid). At that point `self->thread` is still NULL
   while the queue is already non-empty, so the guard
   `GCAL_IS_THREAD (self->thread) || (!self->thread && empty)` fails and the
   `g_assert` aborts the process.
4. The queued message is redundant anyway: `create_view` re-reads the current
   filter under lock (`build_subscriber_filter (self->shared.range,
   self->shared.filter)`), so the RANGE_UPDATED message that follows the
   spawn picks up the filter regardless.

This is a client-side start-up race in Calendar itself: no compositor,
harness, or EDS state is involved. EDS stays healthy throughout, and the
crash needs no backend outage — only a first search on a freshly launched
Calendar.

## Reproduction

1. Launch Calendar (fresh process, e.g. after `gnome-calendar --quit` and a
   verified departure).
2. Open Search Events and type any title, so the search engine runs its first
   query of this process lifetime.
3. Calendar aborts in the monitor thread's first message-queue prepare.

Whether it aborts on a given attempt is a thread-scheduling race between the
new monitor thread's first prepare and the main thread's return from
`g_thread_new`; a run that searches only long-running Calendars never meets
it, while a run that searches every freshly launched Calendar eventually does.

## Evidence (Tuna CI run 46384884068, data leg)

- Fresh Calendar after the crosscut restart: `gnome-calendar[38083]:
  Running Calendar as a service` at serial ~1551.8 s (the previous Calendar,
  pid 4372, had quit cleanly via `--quit-service` with a verified departure;
  pid 38083 was discovered, its window 33 mapped and focused, and search
  interaction dispatched normally — trees 01533–01536 read fine).
- Search Events pressed (~1574–1582 s; `01531-guest-desktop-press.json`,
  `01532-native-action.json`).
- Abort at serial ~1583.3 s; systemd
  `dbus-:1.2-org.gnome.Calendar@1.service: Main process exited, code=dumped,
  status=6/ABRT` at ~1584.6 s; window 33 unmapped at ~1584.65 s. Later
  accessibility reads fail with `original native app surface departed`.
- Main thread (38083) backtrace at the abort: `pthread_create` ←
  `g_thread_new` ← `gcal_calendar_monitor_set_range` ← search-engine search
  frames ← `g_main_context_iteration` ← `g_application_run` ← `main`.
  Monitor thread (38883) backtrace: assertion frame (`gnome-calendar +
  0x6ea65`) ← GLib source machinery ← `g_main_loop_run` ←
  `calendar_view_thread_func` (`gnome-calendar + 0x6eae0`).
- No EDS stop/restart precedes the abort in this run (EDS reads stay
  `available`); the outage block of the leg runs later and was never reached.

## Suggested fix

Either of these would do:

- In `gcal_calendar_monitor_set_filter`, skip `notify_view_thread` when no
  view thread exists yet (`self->thread == NULL` with no range ever set):
  the next `set_range` spawn's RANGE_UPDATED recreates the view with the
  current filter.
- Or spawn the view thread at monitor construction instead of lazily on the
  first range, so the queue never outlives its consumer.

## Tuna's handling

The `native-core-apps` data leg verifies the recovered EDS state first then
requires that a Calendar departure on a first search after a fresh launch is
exactly this abort: SIGABRT, this assertion in Calendar's own journal lines.
After that it starts Calendar fresh and retries the open
(`scripts/lib/core_apps_data.py` `_calendar_after_monitor_abort`). Any other
departure, or none, fails the leg.
