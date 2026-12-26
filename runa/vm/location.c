/* Asks GeoClue for the location, and prints "allowed" or why not (runa/vm/drive). */
#include <gio/gio.h>
#include <stdio.h>
#define NAME "org.freedesktop.GeoClue2"

static GVariant *call(GDBusConnection *bus, const char *path, const char *interface, const char *method, GVariant *with) {
    GError *error = NULL;
    /* Long enough for somebody to read the question. */
    GVariant *reply = g_dbus_connection_call_sync(bus, NAME, path, interface, method, with, NULL,
                                                  G_DBUS_CALL_FLAGS_NONE, 90000, NULL, &error);
    if (!reply) {
        printf("%s: %s\n", method, error->message);
        exit(1);
    }
    return reply;
}

int main(void) {
    GDBusConnection *bus = g_bus_get_sync(G_BUS_TYPE_SYSTEM, NULL, NULL);
    const char *client;
    if (!bus)
        return 2;
    g_variant_get(call(bus, "/org/freedesktop/GeoClue2/Manager", NAME ".Manager", "GetClient", NULL), "(&o)", &client);
    call(bus, client, "org.freedesktop.DBus.Properties", "Set",
         g_variant_new("(ssv)", NAME ".Client", "DesktopId", g_variant_new_string("org.tuna.VmLocation")));
    call(bus, client, NAME ".Client", "Start", NULL);
    puts("allowed");
    return 0;
}
