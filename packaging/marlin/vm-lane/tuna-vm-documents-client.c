/* CI-only FileChooser portal caller for V-PICKER-FLATPAK (#404).
 *
 *   tuna-vm-documents-client NONCE OpenFile|SaveFile TARGET SIBLING [TEXT]
 *
 * Runs as the org.tuna.VmDocuments Flatpak, which has a window and no file
 * permission. Maps one xdg toplevel, exports it with xdg-foreign v2 and tries
 * to read the host paths TARGET and SIBLING. On SIGUSR1 it calls the portal
 * method with its exported window as parent. A granted OpenFile document is
 * read, and SIBLING tried again at its host path and beside the granted file;
 * a granted SaveFile document gets TEXT. Every step is one JSON line on
 * stdout; the app then stays mapped until it is terminated. NONCE only names
 * the process. Original code. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <gio/gio.h>
#include <glib-unix.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-foreign-client.h"
#include "xdg-shell-client.h"

/* V-PICKER's caller size: it opens floating, with room to centre a dialog. */
#define WIDTH 1100
#define HEIGHT 700
#define BUS_NAME "org.freedesktop.portal.Desktop"
#define OBJECT "/org/freedesktop/portal/desktop"

static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm_base;
static struct zxdg_exporter_v2 *exporter;
static int configured;
static char *parent;
static GDBusConnection *bus;
static const char *method, *target, *sibling, *text;

/* ---- reports */

/* ASCII only, where g_strescape is valid JSON. */
static void field(const char *name, const char *value) {
    g_autofree char *ascii = g_str_to_ascii(value ? value : "", "C");
    g_autofree char *escaped = g_strescape(ascii, NULL);
    printf(", \"%s\": \"%s\"", name, escaped);
}

static void refused(const char *stage, const char *error) {
    printf("{\"event\": \"refused\"");
    field("stage", stage);
    field("error", error);
    printf("}\n");
}

static void probe(const char *stage, const char *what, const char *path) {
    char content[256] = "";
    int error = 0;
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0 || read(fd, content, sizeof content - 1) < 0)
        error = errno;
    if (fd >= 0)
        close(fd);
    printf("{\"event\": \"probe\"");
    field("stage", stage);
    field("what", what);
    field("path", path);
    field("error", error ? g_strerror(error) : "");
    field("content", content);
    printf("}\n");
}

static void write_text(const char *path) {
    int error = 0;
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
    if (fd < 0) {
        error = errno;
    } else {
        ssize_t written = write(fd, text, strlen(text));
        if (written != (ssize_t)strlen(text))
            error = written < 0 ? errno : EIO;
        if (close(fd) < 0 && !error)
            error = errno;
    }
    printf("{\"event\": \"written\"");
    field("path", path);
    field("error", error ? g_strerror(error) : "");
    printf("}\n");
}

/* ---- the portal */

static void use_document(const char *uri) {
    g_autoptr(GError) error = NULL;
    g_autofree char *path = g_filename_from_uri(uri, NULL, &error);
    if (!path) {
        refused("uri", error->message);
        return;
    }
    if (text) {
        write_text(path);
        return;
    }
    g_autofree char *folder = g_path_get_dirname(path);
    g_autofree char *name = g_path_get_basename(sibling);
    g_autofree char *beside = g_build_filename(folder, name, NULL);
    probe("after", "granted", path);
    probe("after", "sibling", sibling);
    probe("after", "sibling-mount", beside);
}

static void on_response(GDBusConnection *connection, const char *sender, const char *path, const char *interface,
                        const char *name, GVariant *parameters, gpointer data) {
    (void)connection, (void)sender, (void)path, (void)interface, (void)name, (void)data;
    guint32 response;
    g_autoptr(GVariant) results = NULL;
    g_autofree const char **uris = NULL;
    g_variant_get(parameters, "(u@a{sv})", &response, &results);
    g_variant_lookup(results, "uris", "^a&s", &uris);
    printf("{\"event\": \"response\", \"response\": %u, \"uris\": [", response);
    for (int i = 0; uris && uris[i]; i++) {
        g_autofree char *escaped = g_strescape(uris[i], NULL);
        printf("%s\"%s\"", i ? ", " : "", escaped);
    }
    printf("]}\n");
    if (response == 0 && uris && uris[0])
        use_document(uris[0]);
    printf("{\"event\": \"done\"}\n");
}

static void on_called(GObject *source, GAsyncResult *result, gpointer data) {
    (void)data;
    g_autoptr(GError) error = NULL;
    g_autoptr(GVariant) reply = g_dbus_connection_call_finish(G_DBUS_CONNECTION(source), result, &error);
    if (!reply)
        refused(method, error->message);
}

static gboolean request(gpointer data) {
    (void)data;
    /* The Request path the portal will use, so that its Response cannot
     * arrive before the subscription. */
    g_autofree char *sender = g_strdup(g_dbus_connection_get_unique_name(bus) + 1);
    g_autofree char *path = g_strdup_printf(OBJECT "/request/%s/documents", g_strdelimit(sender, ".", '_'));
    g_dbus_connection_signal_subscribe(bus, BUS_NAME, "org.freedesktop.portal.Request", "Response", path, NULL,
                                       G_DBUS_SIGNAL_FLAGS_NONE, on_response, NULL, NULL);
    GVariantBuilder options;
    g_variant_builder_init(&options, G_VARIANT_TYPE_VARDICT);
    g_variant_builder_add(&options, "{sv}", "handle_token", g_variant_new_string("documents"));
    if (text) {
        g_autofree char *folder = g_path_get_dirname(target);
        g_autofree char *name = g_path_get_basename(target);
        g_variant_builder_add(&options, "{sv}", "current_name", g_variant_new_string(name));
        g_variant_builder_add(&options, "{sv}", "current_folder", g_variant_new_bytestring(folder));
    }
    g_dbus_connection_call(bus, BUS_NAME, OBJECT, "org.freedesktop.portal.FileChooser", method,
                           g_variant_new("(ssa{sv})", parent, "Tuna VM Flatpak documents", &options), NULL,
                           G_DBUS_CALL_FLAGS_NONE, 25000, NULL, on_called, NULL);
    return G_SOURCE_REMOVE;
}

/* ---- the window */

static void ping(void *data, struct xdg_wm_base *base, uint32_t serial) {
    (void)data;
    xdg_wm_base_pong(base, serial);
}
static const struct xdg_wm_base_listener wm_base_listener = {.ping = ping};

static void global(void *data, struct wl_registry *registry, uint32_t name, const char *interface, uint32_t version) {
    (void)data, (void)version;
    if (strcmp(interface, wl_compositor_interface.name) == 0)
        compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
    else if (strcmp(interface, wl_shm_interface.name) == 0)
        shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
    else if (strcmp(interface, xdg_wm_base_interface.name) == 0) {
        wm_base = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
        xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
    } else if (strcmp(interface, zxdg_exporter_v2_interface.name) == 0)
        exporter = wl_registry_bind(registry, name, &zxdg_exporter_v2_interface, 1);
}
static void global_remove(void *data, struct wl_registry *registry, uint32_t name) {
    (void)data, (void)registry, (void)name;
}
static const struct wl_registry_listener registry_listener = {global, global_remove};

static void surface_configure(void *data, struct xdg_surface *surface, uint32_t serial) {
    (void)data;
    xdg_surface_ack_configure(surface, serial);
    configured = 1;
}
static const struct xdg_surface_listener surface_listener = {surface_configure};

static void toplevel_configure(void *data, struct xdg_toplevel *toplevel, int32_t w, int32_t h,
                               struct wl_array *states) {
    (void)data, (void)toplevel, (void)w, (void)h, (void)states;
}
static void toplevel_close(void *data, struct xdg_toplevel *toplevel) {
    (void)data, (void)toplevel;
    exit(0);
}
/* Designated: newer xdg-shell headers add events that the compositor never
 * sends at the version 1 this client binds. */
static const struct xdg_toplevel_listener toplevel_listener = {.configure = toplevel_configure,
                                                               .close = toplevel_close};

static void exported_handle(void *data, struct zxdg_exported_v2 *exported, const char *handle) {
    (void)data, (void)exported;
    parent = g_strconcat("wayland:", handle, NULL);
}
static const struct zxdg_exported_v2_listener exported_listener = {exported_handle};

static struct wl_buffer *buffer(void) {
    int stride = WIDTH * 4, size = stride * HEIGHT;
    int fd = memfd_create("tuna-vm-documents", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, size) < 0)
        return NULL;
    uint32_t *pixels = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED)
        return NULL;
    for (int i = 0; i < WIDTH * HEIGHT; i++)
        pixels[i] = 0xff3a5c7f;
    munmap(pixels, size);
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
    struct wl_buffer *result = wl_shm_pool_create_buffer(pool, 0, WIDTH, HEIGHT, stride, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    return result;
}

/* Maps the window and waits for its exported handle; NULL, or what failed. */
static const char *map_window(void) {
    display = wl_display_connect(NULL);
    if (!display)
        return "no Wayland display";
    wl_registry_add_listener(wl_display_get_registry(display), &registry_listener, NULL);
    wl_display_roundtrip(display);
    if (!compositor || !shm || !wm_base || !exporter)
        return "missing wl_compositor, wl_shm, xdg_wm_base or zxdg_exporter_v2";
    struct wl_surface *surface = wl_compositor_create_surface(compositor);
    struct xdg_surface *xdg = xdg_wm_base_get_xdg_surface(wm_base, surface);
    xdg_surface_add_listener(xdg, &surface_listener, NULL);
    struct xdg_toplevel *toplevel = xdg_surface_get_toplevel(xdg);
    xdg_toplevel_add_listener(toplevel, &toplevel_listener, NULL);
    xdg_toplevel_set_app_id(toplevel, "org.tuna.VmDocuments");
    xdg_toplevel_set_title(toplevel, "Tuna VM documents client");
    wl_surface_commit(surface);
    while (!configured)
        if (wl_display_dispatch(display) < 0)
            return "the compositor closed the connection";
    struct wl_buffer *pixels = buffer();
    if (!pixels)
        return "no shared memory";
    wl_surface_attach(surface, pixels, 0, 0);
    wl_surface_damage(surface, 0, 0, WIDTH, HEIGHT);
    wl_surface_commit(surface);
    zxdg_exported_v2_add_listener(zxdg_exporter_v2_export_toplevel(exporter, surface), &exported_listener, NULL);
    while (!parent)
        if (wl_display_dispatch(display) < 0)
            return "the compositor closed the connection";
    wl_display_flush(display);
    return NULL;
}

static gboolean on_wayland(int fd, GIOCondition condition, gpointer data) {
    (void)fd, (void)data;
    if (condition & (G_IO_ERR | G_IO_HUP) || wl_display_dispatch(display) < 0)
        exit(1);
    wl_display_flush(display);
    return G_SOURCE_CONTINUE;
}

int main(int argc, char **argv) {
    gboolean save = argc == 6 && strcmp(argv[2], "SaveFile") == 0;
    if (!save && !(argc == 5 && strcmp(argv[2], "OpenFile") == 0)) {
        fprintf(stderr, "usage: tuna-vm-documents-client NONCE OpenFile|SaveFile TARGET SIBLING [TEXT]\n");
        return 2;
    }
    method = argv[2], target = argv[3], sibling = argv[4], text = save ? argv[5] : NULL;
    setvbuf(stdout, NULL, _IOLBF, 0);
    probe("before", "target", target);
    probe("before", "sibling", sibling);
    g_autoptr(GError) error = NULL;
    bus = g_bus_get_sync(G_BUS_TYPE_SESSION, NULL, &error);
    if (!bus) {
        refused("connect", error->message);
        return 1;
    }
    g_unix_signal_add(SIGUSR1, request, NULL);
    const char *problem = map_window();
    if (problem) {
        refused("window", problem);
        return 1;
    }
    g_unix_fd_add(wl_display_get_fd(display), G_IO_IN | G_IO_ERR | G_IO_HUP, on_wayland, NULL);
    printf("{\"event\": \"ready\"");
    field("handle", parent);
    printf("}\n");
    g_autoptr(GMainLoop) loop = g_main_loop_new(NULL, FALSE);
    g_main_loop_run(loop);
    return 0;
}
