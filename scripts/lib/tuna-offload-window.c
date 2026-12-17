/* A window laid out as GTK lays out an offloaded maximized window (Ghostty,
 * a video player): the toplevel's own buffer is fully transparent (GTK
 * punches a hole for the offloaded content) and the content, one-pixel
 * black and white columns, is in a subsurface placed *below* the toplevel.
 * The app id is APP_ID (argv[1]), so Blur my Shell's application blur
 * applies. The content must show sharp: the blur belongs beneath the whole
 * surface tree, never between the toplevel and its own content.
 * Prints "mapped" once the first frame is presented; runs until killed.
 */
#define _GNU_SOURCE /* memfd_create */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"

#define WIDTH 480
#define HEIGHT 320

struct client {
    struct wl_compositor *compositor;
    struct wl_subcompositor *subcompositor;
    struct wl_shm *shm;
    struct xdg_wm_base *wm;
    int configured;
};

static void die(const char *what) {
    fprintf(stderr, "tuna-offload-window: %s failed\n", what);
    exit(1);
}

static void ping(void *data, struct xdg_wm_base *wm, uint32_t serial) {
    (void)data;
    xdg_wm_base_pong(wm, serial);
}
static const struct xdg_wm_base_listener wm_listener = { .ping = ping };

static void global(void *data, struct wl_registry *registry, uint32_t id,
                   const char *name, uint32_t version) {
    struct client *c = data;
    if (!strcmp(name, "wl_compositor"))
        c->compositor = wl_registry_bind(registry, id, &wl_compositor_interface, version < 4 ? version : 4);
    else if (!strcmp(name, "wl_subcompositor"))
        c->subcompositor = wl_registry_bind(registry, id, &wl_subcompositor_interface, 1);
    else if (!strcmp(name, "wl_shm"))
        c->shm = wl_registry_bind(registry, id, &wl_shm_interface, 1);
    else if (!strcmp(name, "xdg_wm_base")) {
        c->wm = wl_registry_bind(registry, id, &xdg_wm_base_interface, 1);
        xdg_wm_base_add_listener(c->wm, &wm_listener, c);
    }
}
static void global_remove(void *data, struct wl_registry *registry, uint32_t id) {
    (void)data; (void)registry; (void)id;
}
static const struct wl_registry_listener registry_listener = { .global = global, .global_remove = global_remove };

static void configure(void *data, struct xdg_surface *surface, uint32_t serial) {
    xdg_surface_ack_configure(surface, serial);
    ((struct client *)data)->configured = 1;
}
static const struct xdg_surface_listener surface_listener = { .configure = configure };

static void top_configure(void *data, struct xdg_toplevel *top, int32_t w, int32_t h,
                          struct wl_array *states) {
    (void)data; (void)top; (void)w; (void)h; (void)states;
}
static void top_close(void *data, struct xdg_toplevel *top) {
    (void)data; (void)top;
    exit(0);
}
static const struct xdg_toplevel_listener top_listener = { .configure = top_configure, .close = top_close };

/* stripes: one-pixel black and white columns, opaque; otherwise all zero
 * (premultiplied transparent). */
static struct wl_buffer *buffer(struct client *c, int stripes) {
    int stride = WIDTH * 4, size = stride * HEIGHT;
    int fd = memfd_create("tuna-offload-window", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, size) < 0) die("memfd");
    uint32_t *pixels = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED) die("mmap");
    for (int y = 0; y < HEIGHT; y++)
        for (int x = 0; x < WIDTH; x++)
            pixels[y * WIDTH + x] = stripes ? ((x & 1) ? 0xffffffffu : 0xff000000u) : 0;
    munmap(pixels, size);
    struct wl_shm_pool *pool = wl_shm_create_pool(c->shm, fd, size);
    struct wl_buffer *b = wl_shm_pool_create_buffer(pool, 0, WIDTH, HEIGHT, stride,
                                                    stripes ? WL_SHM_FORMAT_XRGB8888 : WL_SHM_FORMAT_ARGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    return b;
}

int main(int argc, char **argv) {
    if (argc != 2) {
        fprintf(stderr, "usage: tuna-offload-window APP_ID\n");
        return 2;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) die("wl_display_connect");
    struct client c = { 0 };
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &registry_listener, &c);
    if (wl_display_roundtrip(display) < 0) die("registry");
    if (!c.compositor || !c.subcompositor || !c.shm || !c.wm) die("globals");

    struct wl_surface *parent = wl_compositor_create_surface(c.compositor);
    struct xdg_surface *xdg = xdg_wm_base_get_xdg_surface(c.wm, parent);
    xdg_surface_add_listener(xdg, &surface_listener, &c);
    struct xdg_toplevel *top = xdg_surface_get_toplevel(xdg);
    xdg_toplevel_add_listener(top, &top_listener, &c);
    xdg_toplevel_set_title(top, "offloaded content below the toplevel");
    xdg_toplevel_set_app_id(top, argv[1]);
    xdg_toplevel_set_min_size(top, WIDTH, HEIGHT);
    xdg_toplevel_set_max_size(top, WIDTH, HEIGHT);
    wl_surface_commit(parent);
    while (!c.configured)
        if (wl_display_dispatch(display) < 0) die("configure");

    /* GTK's offload: the content below the toplevel, synchronized. */
    struct wl_surface *content = wl_compositor_create_surface(c.compositor);
    struct wl_subsurface *sub = wl_subcompositor_get_subsurface(c.subcompositor, content, parent);
    wl_subsurface_set_position(sub, 0, 0);
    wl_subsurface_place_below(sub, parent);
    struct wl_region *opaque = wl_compositor_create_region(c.compositor);
    wl_region_add(opaque, 0, 0, WIDTH, HEIGHT);
    wl_surface_set_opaque_region(content, opaque);
    wl_region_destroy(opaque);
    wl_surface_attach(content, buffer(&c, 1), 0, 0);
    wl_surface_damage(content, 0, 0, WIDTH, HEIGHT);
    wl_surface_commit(content);

    xdg_surface_set_window_geometry(xdg, 0, 0, WIDTH, HEIGHT);
    wl_surface_attach(parent, buffer(&c, 0), 0, 0);
    wl_surface_damage(parent, 0, 0, WIDTH, HEIGHT);
    wl_surface_commit(parent);
    if (wl_display_roundtrip(display) < 0) die("present");
    puts("mapped");
    while (wl_display_dispatch(display) >= 0) {
    }
    return 0;
}
