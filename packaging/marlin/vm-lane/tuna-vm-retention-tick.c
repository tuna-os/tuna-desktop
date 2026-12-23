/* LD_PRELOAD timer shim for V-RETENTION (#356); CI test layer only.
 *
 * gsd-housekeeping 51.1 purges the trash only from an hourly timer
 * (plugins/housekeeping/gsd-disk-space.c), an hour after it starts:
 *
 *   g_timeout_add_seconds (3600, ldsm_purge_trash_and_temp, NULL)
 *
 * The same process has a second hourly timer, the donation reminder's
 * (plugins/housekeeping/gsd-donation-reminder.c), which must keep its hour:
 *
 *   g_timeout_add_seconds (HOUR_IN_SEC, check_download_cb, reminders)
 *
 * Both callbacks are static, so only the data tells them apart: NULL for the
 * purge. This wrapper shortens a timer of exactly 3600 s with NULL data to
 * TICK_SECONDS and passes every other call through. The callback, and so the
 * purge code and its age arithmetic, is the installed binary's own.
 *
 * Each line appended to TUNA_VM_RETENTION_LOG starts with the process ID:
 *
 *   <pid> intercepted <object holding the callback>
 *   <pid> tick <n>            once the n-th call of the callback returned
 *
 * so the gate can tell a purge that spared a file from one that never ran.
 * Only a runtime drop-in on the housekeeping unit loads this library. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <glib.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

#define PURGE_SECONDS 3600
#define TICK_SECONDS 4

typedef guint (*AddSeconds)(guint, GSourceFunc, gpointer);

typedef struct {
    GSourceFunc function;
    gpointer data;
    guint ticks;
} Timer;

static void note(const char *what, const char *value) {
    const char *path = getenv("TUNA_VM_RETENTION_LOG");
    if (!path) return;
    int fd = open(path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0644);
    if (fd < 0) return;
    dprintf(fd, "%d %s %s\n", (int)getpid(), what, value);
    close(fd);
}

static gboolean tick(gpointer data) {
    Timer *timer = data;
    gboolean again = timer->function(timer->data);
    char count[16];
    snprintf(count, sizeof count, "%u", ++timer->ticks);
    note("tick", count);
    return again;
}

guint g_timeout_add_seconds(guint interval, GSourceFunc function, gpointer data) {
    AddSeconds real = (AddSeconds)dlsym(RTLD_NEXT, "g_timeout_add_seconds");
    if (!real) abort();
    if (interval != PURGE_SECONDS || data != NULL) return real(interval, function, data);
    Dl_info holder;
    note("intercepted", dladdr((void *)function, &holder) && holder.dli_fname ? holder.dli_fname : "unknown");
    /* Lives as long as the process, as the purge timer does. */
    Timer *timer = g_new0(Timer, 1);
    timer->function = function;
    timer->data = data;
    return real(TICK_SECONDS, tick, timer);
}
