/* LD_PRELOAD probe that holds one org.gnome.Mutter.ScreenCast session from
 * inside the installed xdg-desktop-portal-gnome executable, the identity the
 * compositor admits (see tuna-service-identity-probe.c, which makes a single
 * call). Before main() runs, the constructor owns the portal's name, records
 * the primary monitor or, with TUNA_CAST_AREA="X Y WIDTH HEIGHT", that area,
 * writes the PipeWire node id to TUNA_CAST_OUT, waits for the file
 * TUNA_CAST_STOP, stops the session and exits.
 *
 * Exit status: 0 after a stream was stopped, 2 for bad variables, 3 for a
 * D-Bus failure or a refused call, 4 when no stream came within 15 seconds.
 * Without TUNA_CAST_OUT the library does nothing. */
#include <gio/gio.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

#define CAST "org.gnome.Mutter.ScreenCast"

static GDBusConnection *bus;

static GVariant *call(const char *dest, const char *path, const char *interface,
                      const char *method, GVariant *args) {
    GError *error = NULL;
    GVariant *reply = g_dbus_connection_call_sync(bus, dest, path, interface, method, args,
        NULL, G_DBUS_CALL_FLAGS_NONE, 10000, NULL, &error);
    if (!reply) {
        fprintf(stderr, "tuna-portal-cast-probe: %s: %s\n", method, error->message);
        _exit(3);
    }
    return reply;
}

static void added(GDBusConnection *connection, const char *sender, const char *path,
                  const char *interface, const char *signal, GVariant *args, gpointer node) {
    (void)connection, (void)sender, (void)path, (void)interface, (void)signal;
    g_variant_get(args, "(u)", (guint32 *)node);
}

__attribute__((constructor)) static void probe(void) {
    const char *out_path = getenv("TUNA_CAST_OUT");
    if (!out_path) return;
    unsetenv("LD_PRELOAD");
    const char *stop_path = getenv("TUNA_CAST_STOP");
    const char *area = getenv("TUNA_CAST_AREA");
    int x, y, width, height;
    if (!stop_path || (area && sscanf(area, "%d %d %d %d", &x, &y, &width, &height) != 4)) {
        fprintf(stderr, "tuna-portal-cast-probe: bad TUNA_CAST_STOP or TUNA_CAST_AREA\n");
        _exit(2);
    }
    GError *error = NULL;
    bus = g_bus_get_sync(G_BUS_TYPE_SESSION, NULL, &error);
    if (!bus) {
        fprintf(stderr, "tuna-portal-cast-probe: %s\n", error->message);
        _exit(3);
    }
    /* DBUS_NAME_FLAG_REPLACE_EXISTING | DBUS_NAME_FLAG_DO_NOT_QUEUE. */
    guint32 owned = 0;
    g_variant_get(call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
        "RequestName", g_variant_new("(su)", "org.freedesktop.impl.portal.desktop.gnome", 6)),
        "(u)", &owned);
    if (owned != 1) {
        fprintf(stderr, "tuna-portal-cast-probe: could not own the portal's name\n");
        _exit(3);
    }
    char *session = NULL, *stream = NULL;
    g_variant_get(call(CAST, "/org/gnome/Mutter/ScreenCast", CAST, "CreateSession",
        g_variant_new("(a{sv})", NULL)), "(o)", &session);
    GVariant *recorded = area
        ? call(CAST, session, CAST ".Session", "RecordArea",
               g_variant_new("(iiiia{sv})", x, y, width, height, NULL))
        : call(CAST, session, CAST ".Session", "RecordMonitor",
               g_variant_new("(sa{sv})", "", NULL));
    g_variant_get(recorded, "(o)", &stream);
    guint32 node = 0;
    g_dbus_connection_signal_subscribe(bus, NULL, CAST ".Stream", "PipeWireStreamAdded", stream,
        NULL, G_DBUS_SIGNAL_FLAGS_NONE, added, &node, NULL);
    call(CAST, session, CAST ".Session", "Start", NULL);
    for (int i = 0; i < 300 && !node; i++) {
        while (g_main_context_iteration(NULL, FALSE)) {}
        g_usleep(50000);
    }
    if (!node) {
        fprintf(stderr, "tuna-portal-cast-probe: no PipeWireStreamAdded\n");
        _exit(4);
    }
    g_autofree char *text = g_strdup_printf("%u\n", node);
    if (!g_file_set_contents(out_path, text, -1, &error)) {
        fprintf(stderr, "tuna-portal-cast-probe: %s\n", error->message);
        _exit(2);
    }
    /* A minute at most, so that a dead proof leaves no cast behind. */
    for (int i = 0; i < 1200 && access(stop_path, F_OK) != 0; i++) g_usleep(50000);
    call(CAST, session, CAST ".Session", "Stop", NULL);
    _exit(0);
}
