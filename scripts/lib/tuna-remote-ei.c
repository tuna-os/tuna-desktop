/* Interoperability probe uses the installed libei, independently of Tuna Desktop's reis. */
#include <libei.h>
#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
/* One line from the parent, within 15 seconds. */
static bool acknowledged(void) {
    struct pollfd ack = {.fd = STDIN_FILENO, .events = POLLIN};
    char received;
    return poll(&ack, 1, 15000) > 0 &&
        read(STDIN_FILENO, &received, 1) == 1 && received == '\n';
}

/* `remote-ei FD touch`: a grant with a touchscreen (R-EIS-TOUCH). */
static int touch(struct ei *ei) {
    /* Writing to a revoked connection must not end the probe. */
    signal(SIGPIPE, SIG_IGN);
    for (int iteration = 0; iteration < 100; iteration++) {
        ei_dispatch(ei);
        struct ei_event *event;
        while ((event = ei_get_event(ei))) {
            enum ei_event_type type = ei_event_get_type(event);
            if (type == EI_EVENT_DISCONNECT) return 4;
            if (type == EI_EVENT_SEAT_ADDED)
                ei_seat_bind_capabilities(ei_event_get_seat(event), EI_DEVICE_CAP_TOUCH, NULL);
            if (type != EI_EVENT_DEVICE_RESUMED ||
                !ei_device_has_capability(ei_event_get_device(event), EI_DEVICE_CAP_TOUCH)) {
                ei_event_unref(event);
                continue;
            }
            struct ei_device *device = ei_device_ref(ei_event_get_device(event));
            ei_event_unref(event);
            ei_device_start_emulating(device, 1);
            puts("libei touch device resumed");
            fflush(stdout);
            /* The parent waits for the client to bind wl_touch. */
            if (!acknowledged()) return 6;
            struct ei_touch *tap = ei_device_touch_new(device);
            ei_touch_down(tap, 640, 400);
            ei_device_frame(device, ei_now(ei));
            ei_touch_motion(tap, 680, 440);
            ei_device_frame(device, ei_now(ei));
            ei_touch_up(tap);
            ei_device_frame(device, ei_now(ei));
            /* A contact still down when the grant is revoked. */
            struct ei_touch *held = ei_device_touch_new(device);
            ei_touch_down(held, 600, 380);
            ei_device_frame(device, ei_now(ei));
            ei_dispatch(ei);
            puts("libei touch frames sent");
            fflush(stdout);
            if (!acknowledged()) return 6;
            /* The parent has revoked the grant: none of this may arrive. */
            ei_touch_motion(held, 700, 460);
            ei_device_frame(device, ei_now(ei));
            struct ei_touch *late = ei_device_touch_new(device);
            ei_touch_down(late, 640, 400);
            ei_device_frame(device, ei_now(ei));
            ei_touch_up(late);
            ei_device_frame(device, ei_now(ei));
            for (int wait = 0; wait < 50; wait++) {
                ei_dispatch(ei);
                while ((event = ei_get_event(ei))) {
                    bool disconnected = ei_event_get_type(event) == EI_EVENT_DISCONNECT;
                    ei_event_unref(event);
                    if (disconnected) {
                        puts("libei touch disconnected");
                        ei_touch_unref(tap);
                        ei_touch_unref(held);
                        ei_touch_unref(late);
                        ei_device_unref(device);
                        ei_unref(ei);
                        return 0;
                    }
                }
                struct pollfd fd = {.fd = ei_get_fd(ei), .events = POLLIN};
                poll(&fd, 1, 100);
            }
            return 8;
        }
        struct pollfd fd = {.fd = ei_get_fd(ei), .events = POLLIN};
        poll(&fd, 1, 100);
    }
    return 5;
}

/* The device's keymap text, or NULL. */
static char *keymap_text(struct ei_device *device) {
    struct ei_keymap *keymap = ei_device_keyboard_get_keymap(device);
    if (!keymap) return NULL;
    size_t size = ei_keymap_get_size(keymap);
    char *text = calloc(size + 1, 1);
    if (text && pread(ei_keymap_get_fd(keymap), text, size, 0) != (ssize_t)size) {
        free(text);
        return NULL;
    }
    return text;
}

/* `remote-ei FD refresh`: the keymap changes under a live connection
 * (R-EIS-REFRESH). */
static int refresh(struct ei *ei) {
    struct ei_device *first = NULL;
    char *old_keymap = NULL;
    bool removed = false;
    for (int iteration = 0; iteration < 200; iteration++) {
        ei_dispatch(ei);
        struct ei_event *event;
        while ((event = ei_get_event(ei))) {
            enum ei_event_type type = ei_event_get_type(event);
            struct ei_device *device = ei_event_get_device(event);
            if (type == EI_EVENT_DISCONNECT) return 4;
            if (type == EI_EVENT_SEAT_ADDED)
                ei_seat_bind_capabilities(ei_event_get_seat(event), EI_DEVICE_CAP_KEYBOARD, NULL);
            if (type == EI_EVENT_DEVICE_REMOVED && device == first) removed = true;
            if (type == EI_EVENT_DEVICE_RESUMED && !first) {
                first = ei_device_ref(device);
                old_keymap = keymap_text(device);
                if (!old_keymap) return 9;
                ei_device_start_emulating(device, 1);
                /* Left Shift, still down when the device is replaced. */
                ei_device_keyboard_key(device, 42, true);
                ei_device_frame(device, ei_now(ei));
                ei_dispatch(ei);
                puts("libei keyboard resumed, Shift held");
                fflush(stdout);
                /* The parent sees Shift arrive, then changes the layout. */
                if (!acknowledged()) return 6;
            } else if (type == EI_EVENT_DEVICE_RESUMED) {
                char *new_keymap = keymap_text(device);
                if (!removed || !new_keymap || strcmp(old_keymap, new_keymap) == 0) return 10;
                free(new_keymap);
                ei_device_start_emulating(device, 2);
                puts("libei keyboard replaced with a new keymap");
                fflush(stdout);
                /* The parent waits for the client to get the keymap. */
                if (!acknowledged()) return 6;
                /* Z on the US layout, Y on the German one. */
                ei_device_keyboard_key(device, 44, true);
                ei_device_frame(device, ei_now(ei));
                ei_device_keyboard_key(device, 44, false);
                ei_device_frame(device, ei_now(ei));
                ei_dispatch(ei);
                puts("libei key sent on the new keyboard");
                fflush(stdout);
                if (!acknowledged()) return 6;
                ei_event_unref(event);
                ei_device_unref(first);
                free(old_keymap);
                ei_unref(ei);
                return 0;
            }
            ei_event_unref(event);
        }
        struct pollfd fd = {.fd = ei_get_fd(ei), .events = POLLIN};
        poll(&fd, 1, 100);
    }
    return 5;
}

static void tap_caps_lock(struct ei *ei, struct ei_device *device) {
    ei_device_keyboard_key(device, 58, true);
    ei_device_frame(device, ei_now(ei));
    ei_device_keyboard_key(device, 58, false);
    ei_device_frame(device, ei_now(ei));
    ei_dispatch(ei);
}

/* `remote-ei FD modifiers`: Caps Lock turns on and off as the modifiers
 * event reports it (R-EIS-MODIFIERS). */
static int modifiers(struct ei *ei) {
    struct ei_device *keyboard = NULL;
    /* Waiting for: the initial state, the lock, the unlock. */
    int stage = 0;
    for (int iteration = 0; iteration < 200; iteration++) {
        ei_dispatch(ei);
        struct ei_event *event;
        while ((event = ei_get_event(ei))) {
            enum ei_event_type type = ei_event_get_type(event);
            if (type == EI_EVENT_DISCONNECT) return 4;
            if (type == EI_EVENT_SEAT_ADDED)
                ei_seat_bind_capabilities(ei_event_get_seat(event), EI_DEVICE_CAP_KEYBOARD, NULL);
            if (type == EI_EVENT_DEVICE_RESUMED && !keyboard) {
                keyboard = ei_device_ref(ei_event_get_device(event));
                ei_device_start_emulating(keyboard, 1);
            }
            if (type == EI_EVENT_KEYBOARD_MODIFIERS && keyboard) {
                /* Bit 1 is the core Lock modifier. */
                bool caps = ei_event_keyboard_get_xkb_mods_locked(event) & (1u << 1);
                if (stage == 0) {
                    if (caps) return 11;
                    puts("libei modifiers: Caps Lock off");
                    tap_caps_lock(ei, keyboard);
                    stage = 1;
                } else if (stage == 1 && caps) {
                    puts("libei modifiers: Caps Lock on");
                    tap_caps_lock(ei, keyboard);
                    stage = 2;
                } else if (stage == 2 && !caps) {
                    puts("libei modifiers: Caps Lock off again");
                    fflush(stdout);
                    ei_event_unref(event);
                    ei_device_unref(keyboard);
                    ei_unref(ei);
                    return 0;
                }
                fflush(stdout);
            }
            ei_event_unref(event);
        }
        struct pollfd fd = {.fd = ei_get_fd(ei), .events = POLLIN};
        poll(&fd, 1, 100);
    }
    return 5;
}

int main(int argc, char **argv) {
    if (argc != 2 && !(argc == 3 && (strcmp(argv[2], "touch") == 0 ||
                                    strcmp(argv[2], "refresh") == 0 ||
                                    strcmp(argv[2], "modifiers") == 0)))
        return 2;
    struct ei *ei = ei_new_sender(NULL);
    if (!ei || ei_setup_backend_fd(ei, atoi(argv[1])) != 0) return 3;
    if (argc == 3) {
        if (strcmp(argv[2], "touch") == 0) return touch(ei);
        return strcmp(argv[2], "refresh") == 0 ? refresh(ei) : modifiers(ei);
    }
    bool keyboard = false, pointer = false;
    for (int iteration = 0; iteration < 100; iteration++) {
        ei_dispatch(ei);
        struct ei_event *event;
        while ((event = ei_get_event(ei))) {
            enum ei_event_type type = ei_event_get_type(event);
            if (type == EI_EVENT_DISCONNECT) return 4;
            if (type == EI_EVENT_SEAT_ADDED)
                ei_seat_bind_capabilities(ei_event_get_seat(event), EI_DEVICE_CAP_KEYBOARD,
                    EI_DEVICE_CAP_POINTER_ABSOLUTE, EI_DEVICE_CAP_BUTTON,
                    EI_DEVICE_CAP_TOUCH, NULL);
            if (type == EI_EVENT_DEVICE_RESUMED) {
                struct ei_device *device = ei_event_get_device(event);
                /* Asked for above, but this grant has no touchscreen. */
                if (ei_device_has_capability(device, EI_DEVICE_CAP_TOUCH)) return 7;
                ei_device_start_emulating(device, 1);
                if (!pointer && ei_device_has_capability(device, EI_DEVICE_CAP_POINTER_ABSOLUTE)
                    && ei_device_has_capability(device, EI_DEVICE_CAP_BUTTON)) {
                    ei_device_pointer_motion_absolute(device, 640, 400);
                    ei_device_frame(device, ei_now(ei));
                    ei_device_button_button(device, 0x110, true);
                    ei_device_frame(device, ei_now(ei));
                    ei_device_button_button(device, 0x110, false);
                    ei_device_frame(device, ei_now(ei));
                    pointer = true;
                }
                if (!keyboard && ei_device_has_capability(device, EI_DEVICE_CAP_KEYBOARD)) {
                    ei_device_keyboard_key(device, 30, true);
                    ei_device_frame(device, ei_now(ei));
                    ei_device_keyboard_key(device, 30, false);
                    ei_device_frame(device, ei_now(ei));
                    keyboard = true;
                }
            }
            ei_event_unref(event);
        }
        if (keyboard && pointer) {
            /* Flushing frames does not acknowledge compositor/GTK delivery.
             * Keep the grant live until the parent observes that receipt. */
            ei_dispatch(ei);
            puts("libei keyboard and absolute pointer/button frames sent");
            fflush(stdout);
            if (!acknowledged()) return 6;
            ei_unref(ei);
            return 0;
        }
        struct pollfd fd = {.fd = ei_get_fd(ei), .events = POLLIN};
        poll(&fd, 1, 100);
    }
    return 5;
}
