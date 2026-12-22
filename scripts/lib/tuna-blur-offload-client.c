/* A window laid out as GTK lays out a maximized window whose GL content is
 * offloaded (#2121): a transparent toplevel with the content, one-pixel
 * black and white stripes, in a subsurface placed BELOW it. App blur must
 * be drawn beneath that subsurface; beneath the toplevel's own element it
 * would cover the stripes with a blurred copy of themselves.
 * Usage: tuna-blur-offload-client APP_ID   (runs until killed)
 */
#define _POSIX_C_SOURCE 200809L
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
    unsigned configured;
};
static void ping(void *data, struct xdg_wm_base *wm, uint32_t serial) {
    (void)data; xdg_wm_base_pong(wm, serial);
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
static void removed(void *data, struct wl_registry *registry, uint32_t id) {
    (void)data; (void)registry; (void)id;
}
static const struct wl_registry_listener registry_listener = { .global = global, .global_remove = removed };
static void configure(void *data, struct xdg_surface *surface, uint32_t serial) {
    xdg_surface_ack_configure(surface, serial); ((struct client *)data)->configured++;
}
static const struct xdg_surface_listener surface_listener = { .configure = configure };
static void top_configure(void *data, struct xdg_toplevel *top, int32_t width,
                          int32_t height, struct wl_array *states) {
    (void)data; (void)top; (void)width; (void)height; (void)states;
}
static void close_top(void *data, struct xdg_toplevel *top) { (void)data; (void)top; exit(0); }
static const struct xdg_toplevel_listener top_listener = { .configure = top_configure, .close = close_top };
static void die(const char *message) { perror(message); exit(1); }
/* stripes: opaque black and white columns; else fully transparent. */
static struct wl_buffer *buffer(struct client *c, int stripes) {
    const size_t bytes = WIDTH * HEIGHT * 4;
    char path[] = "/tmp/tuna-blur-offload-XXXXXX";
    int fd = mkstemp(path);
    if (fd < 0) die("mkstemp");
    unlink(path);
    if (ftruncate(fd, (off_t)bytes) < 0) die("ftruncate");
    uint32_t *pixels = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED) die("mmap");
    for (int y = 0; y < HEIGHT; y++) for (int x = 0; x < WIDTH; x++)
        pixels[y * WIDTH + x] = stripes ? ((x % 2) ? 0xffffffff : 0xff000000) : 0;
    struct wl_shm_pool *pool = wl_shm_create_pool(c->shm, fd, (int)bytes);
    struct wl_buffer *result = wl_shm_pool_create_buffer(pool, 0, WIDTH, HEIGHT, WIDTH * 4,
                                                        WL_SHM_FORMAT_ARGB8888);
    wl_shm_pool_destroy(pool); munmap(pixels, bytes); close(fd);
    return result;
}
int main(int argc, char **argv) {
    if (argc != 2) { fprintf(stderr, "usage: tuna-blur-offload-client APP_ID\n"); return 2; }
    setvbuf(stdout, NULL, _IOLBF, 0);
    struct client c = { 0 };
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) die("wl_display_connect");
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &registry_listener, &c);
    if (wl_display_roundtrip(display) < 0) die("registry");
    if (!c.compositor || !c.subcompositor || !c.shm || !c.wm) {
        fprintf(stderr, "required globals unavailable\n"); return 1;
    }
    struct wl_surface *parent = wl_compositor_create_surface(c.compositor);
    struct xdg_surface *xdg = xdg_wm_base_get_xdg_surface(c.wm, parent);
    xdg_surface_add_listener(xdg, &surface_listener, &c);
    struct xdg_toplevel *top = xdg_surface_get_toplevel(xdg);
    xdg_toplevel_add_listener(top, &top_listener, &c);
    xdg_toplevel_set_title(top, "blur app offload");
    xdg_toplevel_set_app_id(top, argv[1]);
    xdg_toplevel_set_min_size(top, WIDTH, HEIGHT); xdg_toplevel_set_max_size(top, WIDTH, HEIGHT);
    wl_surface_commit(parent);
    while (!c.configured) if (wl_display_dispatch(display) < 0) die("configure");
    struct wl_surface *child = wl_compositor_create_surface(c.compositor);
    struct wl_subsurface *sub = wl_subcompositor_get_subsurface(c.subcompositor, child, parent);
    wl_subsurface_set_position(sub, 0, 0);
    wl_subsurface_place_below(sub, parent);
    wl_surface_attach(child, buffer(&c, 1), 0, 0);
    wl_surface_damage(child, 0, 0, WIDTH, HEIGHT);
    wl_surface_commit(child);
    wl_surface_attach(parent, buffer(&c, 0), 0, 0);
    wl_surface_damage(parent, 0, 0, WIDTH, HEIGHT);
    wl_surface_commit(parent);
    wl_display_roundtrip(display);
    puts("mapped");
    while (wl_display_dispatch(display) >= 0) {}
    return 0;
}
