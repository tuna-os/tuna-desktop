// The C layer under the Blood compositor. wlroots reports events through wl_listener
// structs, which need C. This file only forwards events to Blood and carries out Blood's
// commands: every decision about windows, focus and layout is in policy.blood.
#define _GNU_SOURCE
#define WLR_USE_UNSTABLE
#include <assert.h>
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>
#include <wayland-server-core.h>
#include <wlr/backend.h>
#include <wlr/render/allocator.h>
#include <wlr/render/wlr_renderer.h>
#include <wlr/types/wlr_compositor.h>
#include <wlr/types/wlr_cursor.h>
#include <wlr/types/wlr_data_device.h>
#include <wlr/types/wlr_input_device.h>
#include <wlr/types/wlr_keyboard.h>
#include <wlr/types/wlr_layer_shell_v1.h>
#include <wlr/types/wlr_output.h>
#include <wlr/types/wlr_output_layout.h>
#include <wlr/types/wlr_pointer.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/types/wlr_screencopy_v1.h>
#include <wlr/types/wlr_seat.h>
#include <wlr/types/wlr_subcompositor.h>
#include <wlr/types/wlr_viewporter.h>
#include <wlr/types/wlr_virtual_keyboard_v1.h>
#include <wlr/types/wlr_virtual_pointer_v1.h>
#include <wlr/types/wlr_xcursor_manager.h>
#include <wlr/types/wlr_xdg_output_v1.h>
#include <wlr/types/wlr_xdg_shell.h>
#include <wlr/util/log.h>
#include <xkbcommon/xkbcommon.h>

// Blood exports these with @c_fn. `state` is the handle of Blood's state box.
typedef void (*tb_event_fn)(uint64_t state, uint32_t kind, uint64_t id, int32_t a, int32_t b,
                            int32_t c, int32_t d);
typedef uint32_t (*tb_key_fn)(uint64_t state, uint32_t sym, uint32_t mods);

enum { EV_MAP = 1, EV_UNMAP = 2, EV_CLICK = 3, EV_AREA = 4, EV_COMMAND = 5 };

struct server {
    struct wl_display *display;
    struct wlr_backend *backend;
    struct wlr_renderer *renderer;
    struct wlr_allocator *allocator;
    struct wlr_scene *scene;
    struct wlr_scene_output_layout *scene_layout;
    struct wlr_scene_tree *layers[4];
    struct wlr_scene_tree *windows;
    struct wlr_output_layout *layout;
    struct wlr_seat *seat;
    struct wlr_cursor *cursor;
    struct wlr_xcursor_manager *xcursor;
    struct wl_list toplevels, layer_surfaces, outputs;
    uint64_t next_id;
    uint64_t state;
    tb_event_fn on_event;
    tb_key_fn on_key;
    int control_fd;
    char control_path[108];

    struct wl_listener new_output, new_xdg_surface, new_layer_surface, new_input;
    struct wl_listener cursor_motion, cursor_motion_absolute, cursor_button, cursor_axis, cursor_frame;
    struct wl_listener new_virtual_pointer, new_virtual_keyboard, request_cursor, request_selection;
};

struct output {
    struct wl_list link;
    struct server *server;
    struct wlr_output *wlr;
    struct wl_listener frame, request_state, destroy;
};

struct toplevel {
    struct wl_list link;
    struct server *server;
    uint64_t id;
    struct wlr_xdg_toplevel *xdg;
    struct wlr_scene_tree *tree;
    struct wl_listener map, unmap, destroy;
};

struct layer {
    struct wl_list link;
    struct server *server;
    struct wlr_layer_surface_v1 *wlr;
    struct wlr_scene_layer_surface_v1 *scene;
    bool mapped;
    struct wl_listener map, unmap, commit, destroy;
};

static struct server srv;

static void emit(uint32_t kind, uint64_t id, int a, int b, int c, int d) {
    srv.on_event(srv.state, kind, id, a, b, c, d);
}

static struct toplevel *find(uint64_t id) {
    struct toplevel *t;
    wl_list_for_each(t, &srv.toplevels, link) {
        if (t->id == id) return t;
    }
    return NULL;
}

// ---- commands from Blood ------------------------------------------------------------

void tb_place(uint64_t id, int32_t x, int32_t y, int32_t w, int32_t h) {
    struct toplevel *t = find(id);
    if (!t) return;
    struct wlr_box geo;
    wlr_xdg_surface_get_geometry(t->xdg->base, &geo);
    wlr_scene_node_set_position(&t->tree->node, x, y);
    if (w > 0 && h > 0) wlr_xdg_toplevel_set_size(t->xdg, w, h);
}

void tb_focus(uint64_t id) {
    struct toplevel *t = find(id);
    struct wlr_surface *prev = srv.seat->keyboard_state.focused_surface;
    if (prev) {
        struct wlr_xdg_surface *p = wlr_xdg_surface_try_from_wlr_surface(prev);
        if (p && p->role == WLR_XDG_SURFACE_ROLE_TOPLEVEL) {
            if (t && p->toplevel == t->xdg) return;
            wlr_xdg_toplevel_set_activated(p->toplevel, false);
        }
    }
    if (!t) {
        wlr_seat_keyboard_clear_focus(srv.seat);
        return;
    }
    wlr_scene_node_raise_to_top(&t->tree->node);
    wlr_xdg_toplevel_set_activated(t->xdg, true);
    struct wlr_keyboard *kb = wlr_seat_get_keyboard(srv.seat);
    if (kb) {
        wlr_seat_keyboard_notify_enter(srv.seat, t->xdg->base->surface, kb->keycodes,
                                       kb->num_keycodes, &kb->modifiers);
    }
}

void tb_close(uint64_t id) {
    struct toplevel *t = find(id);
    if (t) wlr_xdg_toplevel_send_close(t->xdg);
}

void tb_spawn(const uint8_t *cmd, size_t len) {
    char *line = strndup((const char *)cmd, len);
    if (!line) return;
    if (fork() == 0) {
        setsid();
        execl("/bin/sh", "/bin/sh", "-c", line, (char *)NULL);
        _exit(127);
    }
    free(line);
}

void tb_quit(void) { wl_display_terminate(srv.display); }

void tb_log(const uint8_t *msg, size_t len) {
    wlr_log(WLR_INFO, "policy: %.*s", (int)len, (const char *)msg);
}

// ---- outputs ------------------------------------------------------------------------

static void arrange(struct wlr_output *output) {
    struct wlr_box full = {0};
    wlr_output_effective_resolution(output, &full.width, &full.height);
    struct wlr_box usable = full;
    struct layer *l;
    wl_list_for_each(l, &srv.layer_surfaces, link) {
        if (l->wlr->output == output) wlr_scene_layer_surface_v1_configure(l->scene, &full, &usable);
    }
    emit(EV_AREA, 0, usable.x, usable.y, usable.width, usable.height);
}

static void output_frame(struct wl_listener *listener, void *data) {
    struct output *o = wl_container_of(listener, o, frame);
    struct wlr_scene_output *so = wlr_scene_get_scene_output(srv.scene, o->wlr);
    wlr_scene_output_commit(so, NULL);
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    wlr_scene_output_send_frame_done(so, &now);
}

static void output_request_state(struct wl_listener *listener, void *data) {
    struct output *o = wl_container_of(listener, o, request_state);
    const struct wlr_output_event_request_state *ev = data;
    wlr_output_commit_state(o->wlr, ev->state);
    arrange(o->wlr);
}

static void output_destroy(struct wl_listener *listener, void *data) {
    struct output *o = wl_container_of(listener, o, destroy);
    wl_list_remove(&o->frame.link);
    wl_list_remove(&o->request_state.link);
    wl_list_remove(&o->destroy.link);
    wl_list_remove(&o->link);
    free(o);
}

static void new_output(struct wl_listener *listener, void *data) {
    struct wlr_output *wo = data;
    wlr_output_init_render(wo, srv.allocator, srv.renderer);
    struct wlr_output_state state;
    wlr_output_state_init(&state);
    wlr_output_state_set_enabled(&state, true);
    struct wlr_output_mode *mode = wlr_output_preferred_mode(wo);
    if (mode) wlr_output_state_set_mode(&state, mode);
    else wlr_output_state_set_custom_mode(&state, 1280, 800, 0);
    wlr_output_commit_state(wo, &state);
    wlr_output_state_finish(&state);

    struct output *o = calloc(1, sizeof(*o));
    o->server = &srv;
    o->wlr = wo;
    o->frame.notify = output_frame;
    wl_signal_add(&wo->events.frame, &o->frame);
    o->request_state.notify = output_request_state;
    wl_signal_add(&wo->events.request_state, &o->request_state);
    o->destroy.notify = output_destroy;
    wl_signal_add(&wo->events.destroy, &o->destroy);
    wl_list_insert(&srv.outputs, &o->link);

    struct wlr_output_layout_output *lo = wlr_output_layout_add_auto(srv.layout, wo);
    struct wlr_scene_output *so = wlr_scene_output_create(srv.scene, wo);
    wlr_scene_output_layout_add_output(srv.scene_layout, lo, so);
    arrange(wo);
}

// ---- application windows ------------------------------------------------------------

static void toplevel_map(struct wl_listener *listener, void *data) {
    struct toplevel *t = wl_container_of(listener, t, map);
    wl_list_insert(&srv.toplevels, &t->link);
    struct wlr_box geo;
    wlr_xdg_surface_get_geometry(t->xdg->base, &geo);
    emit(EV_MAP, t->id, geo.width, geo.height, 0, 0);
}

static void toplevel_unmap(struct wl_listener *listener, void *data) {
    struct toplevel *t = wl_container_of(listener, t, unmap);
    wl_list_remove(&t->link);
    emit(EV_UNMAP, t->id, 0, 0, 0, 0);
}

static void toplevel_destroy(struct wl_listener *listener, void *data) {
    struct toplevel *t = wl_container_of(listener, t, destroy);
    wl_list_remove(&t->map.link);
    wl_list_remove(&t->unmap.link);
    wl_list_remove(&t->destroy.link);
    free(t);
}

static void new_xdg_surface(struct wl_listener *listener, void *data) {
    struct wlr_xdg_surface *xs = data;
    if (xs->role == WLR_XDG_SURFACE_ROLE_POPUP) {
        struct wlr_xdg_surface *parent = wlr_xdg_surface_try_from_wlr_surface(xs->popup->parent);
        if (parent) xs->data = wlr_scene_xdg_surface_create(parent->data, xs);
        return;
    }
    if (xs->role != WLR_XDG_SURFACE_ROLE_TOPLEVEL) return;
    struct toplevel *t = calloc(1, sizeof(*t));
    t->server = &srv;
    t->id = ++srv.next_id;
    t->xdg = xs->toplevel;
    t->tree = wlr_scene_xdg_surface_create(srv.windows, xs);
    t->tree->node.data = t;
    xs->data = t->tree;
    t->map.notify = toplevel_map;
    wl_signal_add(&xs->surface->events.map, &t->map);
    t->unmap.notify = toplevel_unmap;
    wl_signal_add(&xs->surface->events.unmap, &t->unmap);
    t->destroy.notify = toplevel_destroy;
    wl_signal_add(&xs->events.destroy, &t->destroy);
}

// ---- layer shell (the bar) ----------------------------------------------------------

static void layer_commit(struct wl_listener *listener, void *data) {
    struct layer *l = wl_container_of(listener, l, commit);
    bool mapped = l->wlr->surface->mapped;
    if (l->wlr->current.committed || mapped != l->mapped) {
        l->mapped = mapped;
        wlr_scene_node_reparent(&l->scene->tree->node, srv.layers[l->wlr->current.layer]);
        arrange(l->wlr->output);
    }
}

static void layer_unmap(struct wl_listener *listener, void *data) {
    struct layer *l = wl_container_of(listener, l, unmap);
    arrange(l->wlr->output);
}

static void layer_destroy(struct wl_listener *listener, void *data) {
    struct layer *l = wl_container_of(listener, l, destroy);
    struct wlr_output *output = l->wlr->output;
    wl_list_remove(&l->commit.link);
    wl_list_remove(&l->unmap.link);
    wl_list_remove(&l->destroy.link);
    wl_list_remove(&l->link);
    free(l);
    arrange(output);
}

static void new_layer_surface(struct wl_listener *listener, void *data) {
    struct wlr_layer_surface_v1 *ls = data;
    if (!ls->output) {
        if (wl_list_empty(&srv.outputs)) {
            wlr_layer_surface_v1_destroy(ls);
            return;
        }
        struct output *o = wl_container_of(srv.outputs.next, o, link);
        ls->output = o->wlr;
    }
    struct layer *l = calloc(1, sizeof(*l));
    l->server = &srv;
    l->wlr = ls;
    l->scene = wlr_scene_layer_surface_v1_create(srv.layers[ls->pending.layer], ls);
    l->commit.notify = layer_commit;
    wl_signal_add(&ls->surface->events.commit, &l->commit);
    l->unmap.notify = layer_unmap;
    wl_signal_add(&ls->surface->events.unmap, &l->unmap);
    l->destroy.notify = layer_destroy;
    wl_signal_add(&ls->events.destroy, &l->destroy);
    wl_list_insert(&srv.layer_surfaces, &l->link);
}

// ---- input --------------------------------------------------------------------------

struct keyboard {
    struct wlr_keyboard *wlr;
    struct wl_listener modifiers, key, destroy;
};

static void keyboard_modifiers(struct wl_listener *listener, void *data) {
    struct keyboard *k = wl_container_of(listener, k, modifiers);
    wlr_seat_set_keyboard(srv.seat, k->wlr);
    wlr_seat_keyboard_notify_modifiers(srv.seat, &k->wlr->modifiers);
}

static void keyboard_key(struct wl_listener *listener, void *data) {
    struct keyboard *k = wl_container_of(listener, k, key);
    struct wlr_keyboard_key_event *ev = data;
    bool handled = false;
    if (ev->state == WL_KEYBOARD_KEY_STATE_PRESSED && k->wlr->xkb_state) {
        const xkb_keysym_t *syms;
        int n = xkb_state_key_get_syms(k->wlr->xkb_state, ev->keycode + 8, &syms);
        uint32_t mods = wlr_keyboard_get_modifiers(k->wlr);
        for (int i = 0; i < n; i++) handled |= srv.on_key(srv.state, syms[i], mods) != 0;
    }
    if (!handled) {
        wlr_seat_set_keyboard(srv.seat, k->wlr);
        wlr_seat_keyboard_notify_key(srv.seat, ev->time_msec, ev->keycode, ev->state);
    }
}

static void keyboard_destroy(struct wl_listener *listener, void *data) {
    struct keyboard *k = wl_container_of(listener, k, destroy);
    wl_list_remove(&k->modifiers.link);
    wl_list_remove(&k->key.link);
    wl_list_remove(&k->destroy.link);
    free(k);
}

static void add_keyboard(struct wlr_keyboard *wk, bool set_keymap) {
    struct keyboard *k = calloc(1, sizeof(*k));
    k->wlr = wk;
    if (set_keymap) {
        struct xkb_context *ctx = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
        struct xkb_keymap *map = xkb_keymap_new_from_names(ctx, NULL, XKB_KEYMAP_COMPILE_NO_FLAGS);
        wlr_keyboard_set_keymap(wk, map);
        xkb_keymap_unref(map);
        xkb_context_unref(ctx);
    }
    wlr_keyboard_set_repeat_info(wk, 25, 600);
    k->modifiers.notify = keyboard_modifiers;
    wl_signal_add(&wk->events.modifiers, &k->modifiers);
    k->key.notify = keyboard_key;
    wl_signal_add(&wk->events.key, &k->key);
    k->destroy.notify = keyboard_destroy;
    wl_signal_add(&wk->base.events.destroy, &k->destroy);
    wlr_seat_set_keyboard(srv.seat, wk);
    wlr_seat_set_capabilities(srv.seat, WL_SEAT_CAPABILITY_POINTER | WL_SEAT_CAPABILITY_KEYBOARD);
}

static void new_input(struct wl_listener *listener, void *data) {
    struct wlr_input_device *dev = data;
    if (dev->type == WLR_INPUT_DEVICE_KEYBOARD) add_keyboard(wlr_keyboard_from_input_device(dev), true);
    if (dev->type == WLR_INPUT_DEVICE_POINTER) wlr_cursor_attach_input_device(srv.cursor, dev);
}

static void new_virtual_pointer(struct wl_listener *listener, void *data) {
    struct wlr_virtual_pointer_v1_new_pointer_event *ev = data;
    wlr_cursor_attach_input_device(srv.cursor, &ev->new_pointer->pointer.base);
}

static void new_virtual_keyboard(struct wl_listener *listener, void *data) {
    struct wlr_virtual_keyboard_v1 *vk = data;
    add_keyboard(&vk->keyboard, false);
}

static struct wlr_surface *surface_at(double lx, double ly, double *sx, double *sy, struct toplevel **top) {
    *top = NULL;
    struct wlr_scene_node *node = wlr_scene_node_at(&srv.scene->tree.node, lx, ly, sx, sy);
    if (!node || node->type != WLR_SCENE_NODE_BUFFER) return NULL;
    struct wlr_scene_surface *ss = wlr_scene_surface_try_from_buffer(wlr_scene_buffer_from_node(node));
    if (!ss) return NULL;
    struct wlr_scene_tree *tree = node->parent;
    while (tree && !tree->node.data) tree = tree->node.parent;
    if (tree) *top = tree->node.data;
    return ss->surface;
}

static void pointer_moved(uint32_t time) {
    double sx, sy;
    struct toplevel *t;
    struct wlr_surface *s = surface_at(srv.cursor->x, srv.cursor->y, &sx, &sy, &t);
    if (!s) {
        wlr_cursor_set_xcursor(srv.cursor, srv.xcursor, "default");
        wlr_seat_pointer_clear_focus(srv.seat);
        return;
    }
    wlr_seat_pointer_notify_enter(srv.seat, s, sx, sy);
    wlr_seat_pointer_notify_motion(srv.seat, time, sx, sy);
}

static void cursor_motion(struct wl_listener *listener, void *data) {
    struct wlr_pointer_motion_event *ev = data;
    wlr_cursor_move(srv.cursor, &ev->pointer->base, ev->delta_x, ev->delta_y);
    pointer_moved(ev->time_msec);
}

static void cursor_motion_absolute(struct wl_listener *listener, void *data) {
    struct wlr_pointer_motion_absolute_event *ev = data;
    wlr_cursor_warp_absolute(srv.cursor, &ev->pointer->base, ev->x, ev->y);
    pointer_moved(ev->time_msec);
}

static void cursor_button(struct wl_listener *listener, void *data) {
    struct wlr_pointer_button_event *ev = data;
    wlr_seat_pointer_notify_button(srv.seat, ev->time_msec, ev->button, ev->state);
    if (ev->state != WLR_BUTTON_PRESSED) return;
    double sx, sy;
    struct toplevel *t;
    surface_at(srv.cursor->x, srv.cursor->y, &sx, &sy, &t);
    if (t) emit(EV_CLICK, t->id, 0, 0, 0, 0);
}

static void cursor_axis(struct wl_listener *listener, void *data) {
    struct wlr_pointer_axis_event *ev = data;
    wlr_seat_pointer_notify_axis(srv.seat, ev->time_msec, ev->orientation, ev->delta,
                                 ev->delta_discrete, ev->source);
}

static void cursor_frame(struct wl_listener *listener, void *data) {
    wlr_seat_pointer_notify_frame(srv.seat);
}

static void request_cursor(struct wl_listener *listener, void *data) {
    struct wlr_seat_pointer_request_set_cursor_event *ev = data;
    if (srv.seat->pointer_state.focused_client == ev->seat_client)
        wlr_cursor_set_surface(srv.cursor, ev->surface, ev->hotspot_x, ev->hotspot_y);
}

static void request_selection(struct wl_listener *listener, void *data) {
    struct wlr_seat_request_set_selection_event *ev = data;
    wlr_seat_set_selection(srv.seat, ev->source, ev->serial);
}

// ---- control socket: the bar sends one command number per connection ----------------

static int control_ready(int fd, uint32_t mask, void *data) {
    int c = accept4(fd, NULL, NULL, SOCK_CLOEXEC);
    if (c < 0) return 0;
    struct timeval tv = { .tv_sec = 0, .tv_usec = 100000 };
    setsockopt(c, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
    char buf[32] = {0};
    ssize_t n = read(c, buf, sizeof buf - 1);
    close(c);
    if (n > 0) emit(EV_COMMAND, 0, atoi(buf), 0, 0, 0);
    return 0;
}

static int signal_quit(int sig, void *data) {
    wl_display_terminate(srv.display);
    return 0;
}

static void listen_on(struct wl_signal *signal, struct wl_listener *l, wl_notify_func_t fn) {
    l->notify = fn;
    wl_signal_add(signal, l);
}

// Runs the compositor until tb_quit or SIGTERM. Returns 0 on a clean exit.
uint32_t tb_run(uint64_t state, tb_event_fn on_event, tb_key_fn on_key, const uint8_t *startup,
                size_t startup_len) {
    wlr_log_init(WLR_INFO, NULL);
    signal(SIGCHLD, SIG_IGN);
    signal(SIGPIPE, SIG_IGN);
    srv.state = state;
    srv.on_event = on_event;
    srv.on_key = on_key;
    srv.display = wl_display_create();
    srv.backend = wlr_backend_autocreate(srv.display, NULL);
    if (!srv.backend) return 1;
    srv.renderer = wlr_renderer_autocreate(srv.backend);
    if (!srv.renderer) return 2;
    wlr_renderer_init_wl_display(srv.renderer, srv.display);
    srv.allocator = wlr_allocator_autocreate(srv.backend, srv.renderer);
    if (!srv.allocator) return 3;
    wlr_compositor_create(srv.display, 5, srv.renderer);
    wlr_subcompositor_create(srv.display);
    wlr_data_device_manager_create(srv.display);
    wlr_viewporter_create(srv.display);
    wlr_screencopy_manager_v1_create(srv.display);

    srv.layout = wlr_output_layout_create();
    wlr_xdg_output_manager_v1_create(srv.display, srv.layout);
    wl_list_init(&srv.outputs);
    wl_list_init(&srv.toplevels);
    wl_list_init(&srv.layer_surfaces);
    srv.scene = wlr_scene_create();
    srv.scene_layout = wlr_scene_attach_output_layout(srv.scene, srv.layout);
    // Stacking: background and bottom layers, windows, then top and overlay layers.
    srv.layers[0] = wlr_scene_tree_create(&srv.scene->tree);
    srv.layers[1] = wlr_scene_tree_create(&srv.scene->tree);
    srv.windows = wlr_scene_tree_create(&srv.scene->tree);
    srv.layers[2] = wlr_scene_tree_create(&srv.scene->tree);
    srv.layers[3] = wlr_scene_tree_create(&srv.scene->tree);
    static const float grey[4] = {0.16f, 0.17f, 0.2f, 1.0f};
    wlr_scene_rect_create(srv.layers[0], 8192, 8192, grey);

    listen_on(&srv.backend->events.new_output, &srv.new_output, new_output);
    struct wlr_xdg_shell *xdg = wlr_xdg_shell_create(srv.display, 3);
    listen_on(&xdg->events.new_surface, &srv.new_xdg_surface, new_xdg_surface);
    struct wlr_layer_shell_v1 *layer_shell = wlr_layer_shell_v1_create(srv.display, 4);
    listen_on(&layer_shell->events.new_surface, &srv.new_layer_surface, new_layer_surface);

    srv.cursor = wlr_cursor_create();
    wlr_cursor_attach_output_layout(srv.cursor, srv.layout);
    srv.xcursor = wlr_xcursor_manager_create(NULL, 24);
    listen_on(&srv.cursor->events.motion, &srv.cursor_motion, cursor_motion);
    listen_on(&srv.cursor->events.motion_absolute, &srv.cursor_motion_absolute, cursor_motion_absolute);
    listen_on(&srv.cursor->events.button, &srv.cursor_button, cursor_button);
    listen_on(&srv.cursor->events.axis, &srv.cursor_axis, cursor_axis);
    listen_on(&srv.cursor->events.frame, &srv.cursor_frame, cursor_frame);

    srv.seat = wlr_seat_create(srv.display, "seat0");
    wlr_seat_set_capabilities(srv.seat, WL_SEAT_CAPABILITY_POINTER);
    listen_on(&srv.backend->events.new_input, &srv.new_input, new_input);
    listen_on(&srv.seat->events.request_set_cursor, &srv.request_cursor, request_cursor);
    listen_on(&srv.seat->events.request_set_selection, &srv.request_selection, request_selection);
    struct wlr_virtual_pointer_manager_v1 *vp = wlr_virtual_pointer_manager_v1_create(srv.display);
    listen_on(&vp->events.new_virtual_pointer, &srv.new_virtual_pointer, new_virtual_pointer);
    struct wlr_virtual_keyboard_manager_v1 *vk = wlr_virtual_keyboard_manager_v1_create(srv.display);
    listen_on(&vk->events.new_virtual_keyboard, &srv.new_virtual_keyboard, new_virtual_keyboard);

    const char *wl_name = wl_display_add_socket_auto(srv.display);
    if (!wl_name) return 4;

    const char *runtime = getenv("XDG_RUNTIME_DIR");
    if (!runtime) return 5;
    struct sockaddr_un addr = { .sun_family = AF_UNIX };
    snprintf(addr.sun_path, sizeof addr.sun_path, "%s/tuna-blood.sock", runtime);
    unlink(addr.sun_path);
    srv.control_fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (srv.control_fd < 0 || bind(srv.control_fd, (struct sockaddr *)&addr, sizeof addr) != 0 ||
        listen(srv.control_fd, 4) != 0)
        return 5;
    strcpy(srv.control_path, addr.sun_path);
    struct wl_event_loop *loop = wl_display_get_event_loop(srv.display);
    wl_event_loop_add_fd(loop, srv.control_fd, WL_EVENT_READABLE, control_ready, NULL);
    wl_event_loop_add_signal(loop, SIGTERM, signal_quit, NULL);
    wl_event_loop_add_signal(loop, SIGINT, signal_quit, NULL);

    if (!wlr_backend_start(srv.backend)) return 6;
    setenv("WAYLAND_DISPLAY", wl_name, 1);
    setenv("TUNA_BLOOD_SOCK", addr.sun_path, 1);
    wlr_log(WLR_INFO, "running on WAYLAND_DISPLAY=%s", wl_name);
    if (startup_len > 0) tb_spawn(startup, startup_len);

    wl_display_run(srv.display);
    wl_display_destroy_clients(srv.display);
    wl_display_destroy(srv.display);
    unlink(srv.control_path);
    return 0;
}
