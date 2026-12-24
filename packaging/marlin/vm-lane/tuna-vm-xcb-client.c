/* CI-only X11 client for V-INTROSPECT-X11's sandbox identity (#410).
 *
 *   tuna-vm-xcb-client WM_CLASS
 *
 * Maps one 320x200 window with the given WM_CLASS (instance and class) and
 * keeps it mapped until killed or the X server goes. The same binary runs
 * inside a Flatpak sandbox (as the org.tuna.VmSandboxX11 app from the lane's
 * local repository) under another class, and unsandboxed with that app's ID
 * as its class, so only the X server's word on the client process can tell
 * the two apart. It sets no _NET_WM_PID. Original code. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <xcb/xcb.h>

int main(int argc, char **argv) {
    if (argc != 2 || !*argv[1]) {
        fprintf(stderr, "usage: tuna-vm-xcb-client WM_CLASS\n");
        return 2;
    }
    int screen_number = 0;
    xcb_connection_t *connection = xcb_connect(NULL, &screen_number);
    if (xcb_connection_has_error(connection)) {
        fprintf(stderr, "no X11 display\n");
        return 1;
    }
    xcb_screen_iterator_t screens = xcb_setup_roots_iterator(xcb_get_setup(connection));
    for (; screen_number > 0 && screens.rem > 1; screen_number--)
        xcb_screen_next(&screens);
    xcb_screen_t *screen = screens.data;

    xcb_window_t window = xcb_generate_id(connection);
    uint32_t background = 0x3a7f5c;
    xcb_create_window(connection, XCB_COPY_FROM_PARENT, window, screen->root, 0, 0, 320, 200, 0,
                      XCB_WINDOW_CLASS_INPUT_OUTPUT, screen->root_visual, XCB_CW_BACK_PIXEL, &background);
    static const char title[] = "Tuna VM X11 sandbox client";
    xcb_change_property(connection, XCB_PROP_MODE_REPLACE, window, XCB_ATOM_WM_NAME, XCB_ATOM_STRING, 8,
                        sizeof title - 1, title);
    // WM_CLASS is two strings, each with its terminating NUL.
    size_t length = strlen(argv[1]) + 1;
    char *class = malloc(2 * length);
    if (!class) {
        perror("malloc");
        return 1;
    }
    memcpy(class, argv[1], length);
    memcpy(class + length, argv[1], length);
    xcb_change_property(connection, XCB_PROP_MODE_REPLACE, window, XCB_ATOM_WM_CLASS, XCB_ATOM_STRING, 8,
                        (uint32_t)(2 * length), class);
    free(class);
    xcb_map_window(connection, window);
    xcb_flush(connection);

    int status = 0;
    xcb_generic_event_t *event;
    while ((event = xcb_wait_for_event(connection))) {
        if (event->response_type == 0) {
            fprintf(stderr, "X11 error %d\n", ((xcb_generic_error_t *)event)->error_code);
            status = 1;
        }
        free(event);
        if (status)
            break;
    }
    xcb_disconnect(connection);
    return status;
}
