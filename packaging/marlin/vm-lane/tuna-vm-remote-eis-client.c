/* V-REMOTE-LOCK (CI only): the libei sender of the lane's RemoteDesktop
 * caller, on the EIS descriptor its ConnectToEIS gave. It prints "resumed"
 * once it has a keyboard and a button, "disconnected" when the compositor
 * disconnects it, and answers one line for each command on stdin:
 *   inject  press and release KEY_B and the left button: "sent", or "dead"
 *           after a disconnect, when it still tries on the devices it held;
 *   fd      "hangup" once the compositor closed the socket, else "open".
 * It never disconnects itself and exits 0 when stdin closes. */
#include <libei.h>
#include <poll.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define KEY_B_CODE 48
#define BTN_LEFT_CODE 0x110

static struct ei_device *keyboard, *button;
static bool disconnected;

static void keep(struct ei_device **slot, struct ei_device *device, enum ei_device_capability capability) {
    if (ei_device_has_capability(device, capability) && *slot != device) {
        if (*slot) ei_device_unref(*slot);
        *slot = ei_device_ref(device);
    }
}

static void dispatch(struct ei *ei) {
    static bool resumed;
    ei_dispatch(ei);
    struct ei_event *event;
    while ((event = ei_get_event(ei))) {
        switch (ei_event_get_type(event)) {
        case EI_EVENT_SEAT_ADDED:
            ei_seat_bind_capabilities(ei_event_get_seat(event), EI_DEVICE_CAP_KEYBOARD,
                EI_DEVICE_CAP_POINTER_ABSOLUTE, EI_DEVICE_CAP_BUTTON, NULL);
            break;
        case EI_EVENT_DEVICE_RESUMED: {
            struct ei_device *device = ei_event_get_device(event);
            ei_device_start_emulating(device, 1);
            keep(&keyboard, device, EI_DEVICE_CAP_KEYBOARD);
            keep(&button, device, EI_DEVICE_CAP_BUTTON);
            break;
        }
        case EI_EVENT_DISCONNECT:
            disconnected = true;
            puts("disconnected");
            break;
        default:
            break;
        }
        ei_event_unref(event);
    }
    if (!resumed && keyboard && button) {
        resumed = true;
        puts("resumed");
    }
    fflush(stdout);
}

static void key(struct ei *ei, bool pressed) {
    ei_device_keyboard_key(keyboard, KEY_B_CODE, pressed);
    ei_device_frame(keyboard, ei_now(ei));
}

static void click(struct ei *ei, bool pressed) {
    ei_device_button_button(button, BTN_LEFT_CODE, pressed);
    ei_device_frame(button, ei_now(ei));
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    int descriptor = atoi(argv[1]);
    /* Our own reference to the socket: libei closes its one on disconnect. */
    int held = dup(descriptor);
    struct ei *ei = ei_new_sender(NULL);
    if (held < 0 || !ei || ei_setup_backend_fd(ei, descriptor) != 0) return 3;
    char line[16];
    size_t length = 0;
    for (;;) {
        struct pollfd fds[2] = {{.fd = ei_get_fd(ei), .events = POLLIN}, {.fd = STDIN_FILENO, .events = POLLIN}};
        poll(fds, 2, 100);
        dispatch(ei);
        if (!(fds[1].revents & (POLLIN | POLLHUP))) continue;
        char next;
        if (read(STDIN_FILENO, &next, 1) != 1) return 0;
        if (next != '\n') {
            if (length + 1 < sizeof line) line[length++] = next;
            continue;
        }
        line[length] = '\0';
        length = 0;
        if (strcmp(line, "inject") == 0) {
            if (!keyboard || !button) return 4;
            key(ei, true);
            key(ei, false);
            click(ei, true);
            click(ei, false);
            dispatch(ei);
            puts(disconnected ? "dead" : "sent");
        } else if (strcmp(line, "fd") == 0) {
            struct pollfd socket = {.fd = held, .events = 0};
            poll(&socket, 1, 0);
            puts(socket.revents & (POLLHUP | POLLERR) ? "hangup" : "open");
        } else {
            return 2;
        }
        fflush(stdout);
    }
}
