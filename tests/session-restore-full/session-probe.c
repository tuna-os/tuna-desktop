/* What a Flatpak that knows another's secrets can do with them
 * (G-RESTORE-FLATPAK-ISOLATION), run inside a sandbox by run.py.
 *
 *   session-probe open ID    ask the compositor for window session ID:
 *                            prints "restored" (it is this client's),
 *                            "created" (a new, empty one) or "replaced"
 *   session-probe read PATH  prints "read" or "refused"
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wayland-client.h>

#include "xdg-session-management-v1-client-protocol.h"

static struct xdg_session_manager_v1 *manager;
static const char *answer;

static void
global (void *data, struct wl_registry *registry, uint32_t name,
        const char *interface, uint32_t version)
{
  if (strcmp (interface, xdg_session_manager_v1_interface.name) == 0)
    manager = wl_registry_bind (registry, name, &xdg_session_manager_v1_interface, 1);
}

static void
global_remove (void *data, struct wl_registry *registry, uint32_t name)
{
}

static const struct wl_registry_listener registry_listener = { global, global_remove };

static void
created (void *data, struct xdg_session_v1 *session, const char *id)
{
  answer = "created";
}

static void
restored (void *data, struct xdg_session_v1 *session)
{
  answer = "restored";
}

static void
replaced (void *data, struct xdg_session_v1 *session)
{
  answer = "replaced";
}

static const struct xdg_session_v1_listener session_listener = { created, restored, replaced };

int
main (int argc, char **argv)
{
  struct wl_display *display;
  struct xdg_session_v1 *session;

  if (argc != 3)
    return 2;

  if (strcmp (argv[1], "read") == 0)
    {
      FILE *file = fopen (argv[2], "r");
      puts (file && fgetc (file) != EOF ? "read" : "refused");
      return 0;
    }

  display = wl_display_connect (NULL);
  if (!display)
    {
      fputs ("session-probe: no Wayland display\n", stderr);
      return 1;
    }
  wl_registry_add_listener (wl_display_get_registry (display), &registry_listener, NULL);
  wl_display_roundtrip (display);
  if (!manager)
    {
      fputs ("session-probe: no xdg_session_manager_v1\n", stderr);
      return 1;
    }
  session = xdg_session_manager_v1_get_session (manager, XDG_SESSION_MANAGER_V1_REASON_SESSION_RESTORE, argv[2]);
  xdg_session_v1_add_listener (session, &session_listener, NULL);
  wl_display_roundtrip (display);
  if (!answer)
    {
      fputs ("session-probe: the compositor did not answer\n", stderr);
      return 1;
    }
  puts (answer);
  xdg_session_v1_destroy (session);
  wl_display_roundtrip (display);
  wl_display_disconnect (display);
  return 0;
}
