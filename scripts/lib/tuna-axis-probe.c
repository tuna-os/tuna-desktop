/* A fullscreen window that logs every wl_pointer scroll frame (G-SCROLL-PARITY).
 *
 * Binds wl_seat at the highest version both sides know (9: axis_source,
 * axis_stop, axis_discrete, axis_value120, axis_relative_direction) and
 * prints one JSON line per wl_pointer.frame that carried axis events:
 *
 *   {"t":MS,"rx":MS,"source":S,"axis":[H,V],"v120":[H,V],"discrete":[H,V],
 *    "stop":[H,V],"dir":[H,V]}
 *
 * source is wl_pointer.axis_source (-1 when none was sent), axis the
 * wl_fixed values as doubles, dir wl_pointer.axis_relative_direction
 * (-1 none, 0 identical, 1 inverted), rx when the frame arrived
 * (CLOCK_MONOTONIC, libinput's event clock, so rx - t is the delivery
 * latency from the kernel's timestamp). "enter" and "ready" lines mark the
 * pointer arriving and the first configure. Runs until killed; the proof
 * (scripts/tuna-scroll-parity-proof) feeds Mutter 51 and Tuna Desktop the
 * same uinput scrolling and compares what this window was sent. */
#define _POSIX_C_SOURCE 200809L
#define _DEFAULT_SOURCE
#include <fcntl.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"

struct axis_frame {
    int any;
    uint32_t time;
    int source;
    double axis[2];
    int v120[2], discrete[2], stop[2], dir[2];
};

struct client {
    struct wl_compositor *compositor;
    struct wl_shm *shm;
    struct wl_seat *seat;
    uint32_t seat_version;
    struct xdg_wm_base *wm;
    struct wl_pointer *pointer;
    struct wl_surface *surface;
    struct xdg_toplevel *toplevel;
    int width, height, configured;
    struct axis_frame frame;
};

static void reset(struct axis_frame *f) {
    memset(f, 0, sizeof *f);
    f->source = -1;
    f->dir[0] = f->dir[1] = -1;
}

static struct wl_buffer *buffer(struct client *c, int width, int height) {
    int stride = width * 4, bytes = stride * height;
    char name[64];
    snprintf(name, sizeof name, "/tuna-axis-probe-%ld", (long)getpid());
    int fd = shm_open(name, O_RDWR | O_CREAT | O_EXCL, 0600);
    if (fd < 0) { perror("shm_open"); exit(1); }
    shm_unlink(name);
    if (ftruncate(fd, bytes) < 0) { perror("ftruncate"); exit(1); }
    uint32_t *pixels = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED) { perror("mmap"); exit(1); }
    for (int i = 0; i < width * height; i++) pixels[i] = 0xff3d6ea8;
    munmap(pixels, bytes);
    struct wl_shm_pool *pool = wl_shm_create_pool(c->shm, fd, bytes);
    struct wl_buffer *b = wl_shm_pool_create_buffer(pool, 0, width, height, stride, WL_SHM_FORMAT_ARGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    return b;
}

static int axis_index(uint32_t axis) { return axis == WL_POINTER_AXIS_HORIZONTAL_SCROLL ? 0 : 1; }

static void enter(void *data, struct wl_pointer *p, uint32_t serial, struct wl_surface *s,
                  wl_fixed_t x, wl_fixed_t y) {
    struct client *c = data;
    (void)p; (void)serial; (void)s;
    printf("{\"enter\":[%.2f,%.2f],\"seat_version\":%u}\n", wl_fixed_to_double(x),
           wl_fixed_to_double(y), c->seat_version);
    fflush(stdout);
}
static void leave(void *d, struct wl_pointer *p, uint32_t s, struct wl_surface *f) {
    (void)d; (void)p; (void)s; (void)f;
    printf("{\"leave\":true}\n");
    fflush(stdout);
}
static void motion(void *d, struct wl_pointer *p, uint32_t t, wl_fixed_t x, wl_fixed_t y) { (void)d; (void)p; (void)t; (void)x; (void)y; }
static void button(void *d, struct wl_pointer *p, uint32_t s, uint32_t t, uint32_t b, uint32_t st) { (void)d; (void)p; (void)s; (void)t; (void)b; (void)st; }
static void axis(void *data, struct wl_pointer *p, uint32_t time, uint32_t a, wl_fixed_t value) {
    struct client *c = data;
    (void)p;
    c->frame.any = 1;
    c->frame.time = time;
    c->frame.axis[axis_index(a)] += wl_fixed_to_double(value);
}
static void frame(void *data, struct wl_pointer *p) {
    struct client *c = data;
    struct axis_frame *f = &c->frame;
    (void)p;
    if (f->any) {
        struct timespec now;
        clock_gettime(CLOCK_MONOTONIC, &now);
        double rx = (double)now.tv_sec * 1000.0 + (double)now.tv_nsec / 1e6;
        printf("{\"t\":%u,\"rx\":%.3f,\"source\":%d,\"axis\":[%.6f,%.6f],\"v120\":[%d,%d],"
               "\"discrete\":[%d,%d],\"stop\":[%d,%d],\"dir\":[%d,%d]}\n",
               f->time, fmod(rx, 4294967296.0), f->source, f->axis[0], f->axis[1], f->v120[0], f->v120[1],
               f->discrete[0], f->discrete[1], f->stop[0], f->stop[1], f->dir[0], f->dir[1]);
        fflush(stdout);
    }
    reset(f);
}
static void axis_source(void *data, struct wl_pointer *p, uint32_t source) {
    struct client *c = data;
    (void)p;
    c->frame.any = 1;
    c->frame.source = (int)source;
}
static void axis_stop(void *data, struct wl_pointer *p, uint32_t time, uint32_t a) {
    struct client *c = data;
    (void)p;
    c->frame.any = 1;
    c->frame.time = time;
    c->frame.stop[axis_index(a)] = 1;
}
static void axis_discrete(void *data, struct wl_pointer *p, uint32_t a, int32_t v) {
    struct client *c = data;
    (void)p;
    c->frame.any = 1;
    c->frame.discrete[axis_index(a)] += v;
}
static void axis_value120(void *data, struct wl_pointer *p, uint32_t a, int32_t v) {
    struct client *c = data;
    (void)p;
    c->frame.any = 1;
    c->frame.v120[axis_index(a)] += v;
}
static void axis_relative_direction(void *data, struct wl_pointer *p, uint32_t a, uint32_t dir) {
    struct client *c = data;
    (void)p;
    c->frame.dir[axis_index(a)] = (int)dir;
}
static const struct wl_pointer_listener pointer_listener = {
    .enter = enter, .leave = leave, .motion = motion, .button = button, .axis = axis,
    .frame = frame, .axis_source = axis_source, .axis_stop = axis_stop,
    .axis_discrete = axis_discrete, .axis_value120 = axis_value120,
    .axis_relative_direction = axis_relative_direction,
};

static void ping(void *data, struct xdg_wm_base *wm, uint32_t serial) { (void)data; xdg_wm_base_pong(wm, serial); }
static const struct xdg_wm_base_listener wm_listener = { .ping = ping };
static void global(void *data, struct wl_registry *registry, uint32_t id, const char *name, uint32_t version) {
    struct client *c = data;
    if (!strcmp(name, "wl_compositor"))
        c->compositor = wl_registry_bind(registry, id, &wl_compositor_interface, 4);
    else if (!strcmp(name, "wl_shm"))
        c->shm = wl_registry_bind(registry, id, &wl_shm_interface, 1);
    else if (!strcmp(name, "wl_seat") && !c->seat) {
        c->seat_version = version < 9 ? version : 9;
        c->seat = wl_registry_bind(registry, id, &wl_seat_interface, c->seat_version);
    } else if (!strcmp(name, "xdg_wm_base")) {
        c->wm = wl_registry_bind(registry, id, &xdg_wm_base_interface, 1);
        xdg_wm_base_add_listener(c->wm, &wm_listener, c);
    }
}
static void removed(void *data, struct wl_registry *registry, uint32_t id) { (void)data; (void)registry; (void)id; }
static const struct wl_registry_listener registry_listener = { .global = global, .global_remove = removed };
static void configure(void *data, struct xdg_surface *surface, uint32_t serial) {
    struct client *c = data;
    xdg_surface_ack_configure(surface, serial);
    int w = c->width > 0 ? c->width : 1024, h = c->height > 0 ? c->height : 768;
    wl_surface_attach(c->surface, buffer(c, w, h), 0, 0);
    wl_surface_damage(c->surface, 0, 0, w, h);
    wl_surface_commit(c->surface);
    if (!c->configured++) {
        printf("{\"ready\":[%d,%d]}\n", w, h);
        fflush(stdout);
    }
}
static const struct xdg_surface_listener surface_listener = { .configure = configure };
static void top_configure(void *data, struct xdg_toplevel *t, int32_t w, int32_t h, struct wl_array *s) {
    struct client *c = data;
    (void)t; (void)s;
    c->width = w;
    c->height = h;
}
static void close_top(void *data, struct xdg_toplevel *top) { (void)data; (void)top; exit(0); }
static const struct xdg_toplevel_listener top_listener = { .configure = top_configure, .close = close_top };

int main(void) {
    struct client c = { 0 };
    reset(&c.frame);
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) { perror("wl_display_connect"); return 1; }
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &registry_listener, &c);
    if (wl_display_roundtrip(display) < 0 || !c.compositor || !c.shm || !c.seat || !c.wm) {
        fprintf(stderr, "required globals unavailable\n");
        return 1;
    }
    c.pointer = wl_seat_get_pointer(c.seat);
    wl_pointer_add_listener(c.pointer, &pointer_listener, &c);
    c.surface = wl_compositor_create_surface(c.compositor);
    struct xdg_surface *xs = xdg_wm_base_get_xdg_surface(c.wm, c.surface);
    xdg_surface_add_listener(xs, &surface_listener, &c);
    c.toplevel = xdg_surface_get_toplevel(xs);
    xdg_toplevel_add_listener(c.toplevel, &top_listener, &c);
    xdg_toplevel_set_title(c.toplevel, "Axis Probe");
    xdg_toplevel_set_app_id(c.toplevel, "tuna-axis-probe");
    xdg_toplevel_set_fullscreen(c.toplevel, NULL);
    wl_surface_commit(c.surface);
    while (wl_display_dispatch(display) >= 0) {
    }
    return 0;
}
