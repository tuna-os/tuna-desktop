/* CI-only GlobalShortcuts portal caller for V-GLOBAL-SHORTCUTS (#776).
 *
 *   tuna-vm-shortcuts-client NONCE TRIGGER
 *
 * Asks org.freedesktop.portal.GlobalShortcuts for a session and binds one
 * shortcut, preferring TRIGGER, then reports every reply and signal as one
 * JSON line on stdout until it is terminated. SIGUSR1 calls
 * ConfigureShortcuts. It never states an app ID: the same binary runs as a
 * host process and inside a Flatpak sandbox, so only the portal's own
 * identification tells the callers apart. NONCE only names the process.
 *
 *   tuna-vm-shortcuts-client --background
 *
 * V-SETTINGS-APPS's caller (#361): asks org.freedesktop.portal.Background once
 * to run in the background, prints the Response as one JSON line and exits.
 *
 *   tuna-vm-shortcuts-client --camera
 *
 * The same for org.freedesktop.portal.Camera.AccessCamera.
 *
 *   tuna-vm-shortcuts-client --notify ID TITLE
 *   tuna-vm-shortcuts-client --unnotify ID
 *
 * V-SETTINGS-APPS's notification caller (#361): AddNotification with ID and
 * TITLE, or RemoveNotification of ID, on org.freedesktop.portal.Notification.
 * Neither has a Request, so each prints one JSON line on the call's return
 * (a refusal, or {"event": "notify"|"unnotify", "sandboxed": ..., "id": ...})
 * and exits.
 * Original code. */
#include <gio/gio.h>
#include <glib-unix.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>

#define BUS_NAME "org.freedesktop.portal.Desktop"
#define OBJECT "/org/freedesktop/portal/desktop"
#define SHORTCUTS "org.freedesktop.portal.GlobalShortcuts"
#define SHORTCUT_ID "tuna-vm"

static GDBusConnection *bus;
static const char *trigger;
static char *session;

/* The portal's strings here are ASCII, where g_strescape is valid JSON. */
static void field(const char *name, const char *value) {
    g_autofree char *escaped = g_strescape(value ? value : "", NULL);
    printf(", \"%s\": \"%s\"", name, escaped);
}

static void refused(const char *stage, const GError *error) {
    printf("{\"event\": \"refused\"");
    field("stage", stage);
    field("error", error->message);
    printf("}\n");
}

static void shortcuts(GVariant *list) {
    printf(", \"shortcuts\": [");
    if (list) {
        GVariantIter iter;
        const char *id, *separator = "";
        GVariant *properties;
        g_variant_iter_init(&iter, list);
        while (g_variant_iter_loop(&iter, "(&s@a{sv})", &id, &properties)) {
            const char *description = "", *description_of_trigger = "";
            g_variant_lookup(properties, "description", "&s", &description);
            g_variant_lookup(properties, "trigger_description", "&s", &description_of_trigger);
            printf("%s{\"event\": \"shortcut\"", separator);
            field("id", id);
            field("description", description);
            field("trigger", description_of_trigger);
            printf("}");
            separator = ", ";
        }
    }
    printf("]");
}

/* The Request object path the portal will use, so that its Response cannot
 * arrive before the subscription. */
static char *request_path(const char *token) {
    g_autofree char *sender = g_strdup(g_dbus_connection_get_unique_name(bus) + 1);
    return g_strdup_printf(OBJECT "/request/%s/%s", g_strdelimit(sender, ".", '_'), token);
}

static void call(const char *method, GVariant *arguments) {
    g_autoptr(GError) error = NULL;
    g_autoptr(GVariant) reply = g_dbus_connection_call_sync(bus, BUS_NAME, OBJECT, SHORTCUTS, method, arguments, NULL,
                                                            G_DBUS_CALL_FLAGS_NONE, 25000, NULL, &error);
    if (!reply)
        refused(method, error);
}

static void on_response(GDBusConnection *connection, const char *sender, const char *path, const char *interface,
                        const char *name, GVariant *parameters, gpointer data) {
    (void)connection, (void)sender, (void)path, (void)interface, (void)name;
    gboolean binding = GPOINTER_TO_INT(data);
    guint32 response;
    g_autoptr(GVariant) results = NULL;
    g_variant_get(parameters, "(u@a{sv})", &response, &results);
    if (binding) {
        g_autoptr(GVariant) list = g_variant_lookup_value(results, "shortcuts", G_VARIANT_TYPE("a(sa{sv})"));
        printf("{\"event\": \"bound\", \"response\": %u", response);
        shortcuts(list);
        printf("}\n");
        return;
    }
    g_variant_lookup(results, "session_handle", "s", &session);
    printf("{\"event\": \"session\", \"response\": %u", response);
    field("session", session);
    printf("}\n");
    if (response != 0 || !session)
        return;
    GVariantBuilder properties, wanted, options;
    g_variant_builder_init(&properties, G_VARIANT_TYPE_VARDICT);
    g_variant_builder_add(&properties, "{sv}", "description", g_variant_new_string("Tuna VM shortcut"));
    g_variant_builder_add(&properties, "{sv}", "preferred_trigger", g_variant_new_string(trigger));
    g_variant_builder_init(&wanted, G_VARIANT_TYPE("a(sa{sv})"));
    g_variant_builder_add(&wanted, "(sa{sv})", SHORTCUT_ID, &properties);
    g_variant_builder_init(&options, G_VARIANT_TYPE_VARDICT);
    g_variant_builder_add(&options, "{sv}", "handle_token", g_variant_new_string("bind"));
    call("BindShortcuts", g_variant_new("(oa(sa{sv})sa{sv})", session, &wanted, "", &options));
}

static void on_shortcut(GDBusConnection *connection, const char *sender, const char *path, const char *interface,
                        const char *name, GVariant *parameters, gpointer data) {
    (void)connection, (void)sender, (void)path, (void)interface, (void)data;
    const char *handle;
    if (g_str_equal(name, "ShortcutsChanged")) {
        g_autoptr(GVariant) list = NULL;
        g_variant_get(parameters, "(&o@a(sa{sv}))", &handle, &list);
        printf("{\"event\": \"changed\"");
        field("session", handle);
        shortcuts(list);
    } else if (g_str_equal(name, "Activated") || g_str_equal(name, "Deactivated")) {
        const char *id;
        guint64 timestamp;
        g_variant_get(parameters, "(&o&st@a{sv})", &handle, &id, &timestamp, NULL);
        printf("{\"event\": \"%s\", \"timestamp\": %" G_GUINT64_FORMAT, name, timestamp);
        field("session", handle);
        field("id", id);
    } else {
        return;
    }
    printf("}\n");
}

static gboolean configure(gpointer data) {
    (void)data;
    if (session)
        call("ConfigureShortcuts", g_variant_new("(osa{sv})", session, "", NULL));
    return G_SOURCE_CONTINUE;
}

static void subscribe(const char *path, const char *interface, GDBusSignalCallback callback, gpointer data) {
    g_dbus_connection_signal_subscribe(bus, BUS_NAME, interface, NULL, path, NULL, G_DBUS_SIGNAL_FLAGS_NONE, callback,
                                       data, NULL);
}

struct once {
    const char *event;
    GMainLoop *loop;
};

static void on_once(GDBusConnection *connection, const char *sender, const char *path, const char *interface,
                    const char *name, GVariant *parameters, gpointer data) {
    (void)connection, (void)sender, (void)path, (void)interface, (void)name;
    guint32 response;
    g_autoptr(GVariant) results = NULL;
    gboolean background;
    const struct once *once = data;
    g_variant_get(parameters, "(u@a{sv})", &response, &results);
    printf("{\"event\": \"%s\", \"sandboxed\": %s, \"response\": %u", once->event,
           g_file_test("/.flatpak-info", G_FILE_TEST_EXISTS) ? "true" : "false", response);
    if (g_variant_lookup(results, "background", "b", &background))
        printf(", \"background\": %s", background ? "true" : "false");
    printf("}\n");
    g_main_loop_quit(once->loop);
}

static gboolean unanswered(gpointer data) {
    (void)data;
    g_autoptr(GError) error = g_error_new_literal(G_IO_ERROR, G_IO_ERROR_TIMED_OUT, "no Response from the portal");
    refused("Response", error);
    exit(1);
}

/* One call that answers with a Request Response. */
static int request_once(gboolean camera) {
    g_autoptr(GMainLoop) loop = g_main_loop_new(NULL, FALSE);
    struct once once = {camera ? "camera" : "background", loop};
    g_autofree char *request = request_path(once.event);
    subscribe(request, "org.freedesktop.portal.Request", on_once, &once);
    GVariantBuilder options;
    g_variant_builder_init(&options, G_VARIANT_TYPE_VARDICT);
    g_variant_builder_add(&options, "{sv}", "handle_token", g_variant_new_string(once.event));
    const char *method = camera ? "AccessCamera" : "RequestBackground";
    GVariant *arguments = camera ? g_variant_new("(a{sv})", &options) : g_variant_new("(sa{sv})", "", &options);
    g_autoptr(GError) error = NULL;
    g_autoptr(GVariant) reply =
        camera ? g_dbus_connection_call_sync(bus, BUS_NAME, OBJECT, "org.freedesktop.portal.Camera", "AccessCamera",
                                             arguments, NULL, G_DBUS_CALL_FLAGS_NONE, 25000, NULL, &error)
               : g_dbus_connection_call_sync(bus, BUS_NAME, OBJECT, "org.freedesktop.portal.Background",
                                             "RequestBackground", arguments, NULL, G_DBUS_CALL_FLAGS_NONE, 25000,
                                             NULL, &error);
    if (!reply) {
        refused(method, error);
        return 1;
    }
    g_timeout_add_seconds(20, unanswered, NULL);
    g_main_loop_run(loop);
    return 0;
}

/* AddNotification (TITLE given) or RemoveNotification of ID. */
static int notify_once(const char *id, const char *title) {
    const char *event = title ? "notify" : "unnotify";
    const char *method = title ? "AddNotification" : "RemoveNotification";
    GVariant *arguments;
    if (title) {
        GVariantBuilder notification;
        g_variant_builder_init(&notification, G_VARIANT_TYPE_VARDICT);
        g_variant_builder_add(&notification, "{sv}", "title", g_variant_new_string(title));
        g_variant_builder_add(&notification, "{sv}", "body", g_variant_new_string("Tuna VM notification proof"));
        g_variant_builder_add(&notification, "{sv}", "priority", g_variant_new_string("high"));
        arguments = g_variant_new("(sa{sv})", id, &notification);
    } else {
        arguments = g_variant_new("(s)", id);
    }
    g_autoptr(GError) error = NULL;
    g_autoptr(GVariant) reply =
        g_dbus_connection_call_sync(bus, BUS_NAME, OBJECT, "org.freedesktop.portal.Notification", method, arguments,
                                    NULL, G_DBUS_CALL_FLAGS_NONE, 25000, NULL, &error);
    if (!reply) {
        refused(method, error);
        return 1;
    }
    printf("{\"event\": \"%s\", \"sandboxed\": %s", event,
           g_file_test("/.flatpak-info", G_FILE_TEST_EXISTS) ? "true" : "false");
    field("id", id);
    printf("}\n");
    return 0;
}

int main(int argc, char **argv) {
    gboolean background = argc == 2 && g_str_equal(argv[1], "--background");
    gboolean camera = argc == 2 && g_str_equal(argv[1], "--camera");
    gboolean notify = argc == 4 && g_str_equal(argv[1], "--notify");
    gboolean unnotify = argc == 3 && g_str_equal(argv[1], "--unnotify");
    gboolean incomplete = argc == 3 && g_str_equal(argv[1], "--notify");
    if (incomplete || (argc != 3 && !background && !camera && !notify)) {
        fprintf(stderr, "usage: tuna-vm-shortcuts-client NONCE TRIGGER\n");
        return 2;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    g_autoptr(GError) error = NULL;
    bus = g_bus_get_sync(G_BUS_TYPE_SESSION, NULL, &error);
    if (!bus) {
        refused("connect", error);
        return 1;
    }
    if (background || camera)
        return request_once(camera);
    if (notify || unnotify)
        return notify_once(argv[2], notify ? argv[3] : NULL);
    trigger = argv[2];
    g_autofree char *create = request_path("create"), *bind = request_path("bind");
    subscribe(create, "org.freedesktop.portal.Request", on_response, GINT_TO_POINTER(FALSE));
    subscribe(bind, "org.freedesktop.portal.Request", on_response, GINT_TO_POINTER(TRUE));
    subscribe(OBJECT, SHORTCUTS, on_shortcut, NULL);
    g_unix_signal_add(SIGUSR1, configure, NULL);
    GVariantBuilder options;
    g_variant_builder_init(&options, G_VARIANT_TYPE_VARDICT);
    g_variant_builder_add(&options, "{sv}", "handle_token", g_variant_new_string("create"));
    g_variant_builder_add(&options, "{sv}", "session_handle_token", g_variant_new_string("session"));
    call("CreateSession", g_variant_new("(a{sv})", &options));
    g_autoptr(GMainLoop) loop = g_main_loop_new(NULL, FALSE);
    g_main_loop_run(loop);
    return 0;
}
