/* A GTK app that opts in to session save, as GTK 4.23.0 to 4.23.2 let an
 * app do (GtkApplication:support-save, ::restore-window and
 * GtkApplicationWindow::save-state; GTK 4.23.3 dropped them until GTK
 * 4.26). Built against GTK 4.23.2 it binds xdg_session_manager_v1 through
 * GTK's own code; built against GNOME 51's GTK 4.24 the same source runs
 * as every GNOME 51 app does, with no way to opt in.
 *
 * Usage: session-client APP-ID WINDOWS
 *
 * Opens WINDOWS (1 or 2) windows named "main" (440x320) and "aux"
 * (360x260) unless GTK restored some. Ctrl+W closes the focused window;
 * the app exits with its last one. Autosave runs every second so a killed
 * compositor still leaves GTK's state file behind. Each step is printed
 * as a "CLIENT ..." line on stdout for scripts/tuna-session-restore-gtk-proof.
 */
#include <gtk/gtk.h>
#include <stdlib.h>

static int n_windows = 1;
static gboolean restored_any;

static gboolean
save_state (GtkApplicationWindow *window, GVariantDict *state, gpointer data)
{
  g_variant_dict_insert (state, "name", "s", (const char *) data);
  return TRUE;
}

static void
create_window (GtkApplication *app, const char *name)
{
  GtkWidget *window = gtk_application_window_new (app);
  gtk_window_set_title (GTK_WINDOW (window), name);
  if (g_str_equal (name, "main"))
    gtk_window_set_default_size (GTK_WINDOW (window), 440, 320);
  else
    gtk_window_set_default_size (GTK_WINDOW (window), 360, 260);
  gtk_window_set_child (GTK_WINDOW (window), gtk_label_new (name));
  if (g_signal_lookup ("save-state", GTK_TYPE_APPLICATION_WINDOW))
    g_signal_connect_data (window, "save-state", G_CALLBACK (save_state),
                           g_strdup (name), (GClosureNotify) (void (*) (void)) g_free, 0);
  gtk_window_present (GTK_WINDOW (window));
  g_print ("CLIENT window %s\n", name);
}

static void
restore_window (GtkApplication *app, guint reason, GVariant *state, gpointer data)
{
  const char *name = "main";
  if (state)
    g_variant_lookup (state, "name", "&s", &name);
  restored_any = TRUE;
  g_print ("CLIENT restore-window %s reason %u\n", name, reason);
  create_window (app, name);
}

static void
activate (GApplication *app)
{
  if (restored_any || gtk_application_get_windows (GTK_APPLICATION (app)))
    return;
  create_window (GTK_APPLICATION (app), "main");
  if (n_windows > 1)
    create_window (GTK_APPLICATION (app), "aux");
}

int
main (int argc, char **argv)
{
  GtkApplication *app;
  gboolean can_save;
  const char *close_accels[] = { "<Control>w", NULL };
  int status;

  if (argc != 3)
    {
      g_printerr ("usage: %s APP-ID WINDOWS\n", argv[0]);
      return 2;
    }
  setvbuf (stdout, NULL, _IOLBF, 0);
  n_windows = atoi (argv[2]);
  app = gtk_application_new (argv[1], G_APPLICATION_DEFAULT_FLAGS);
  can_save = g_object_class_find_property (G_OBJECT_GET_CLASS (app), "support-save") != NULL;
  if (can_save)
    {
      g_object_set (app, "support-save", TRUE, "autosave-interval", 1u, NULL);
      g_signal_connect (app, "restore-window", G_CALLBACK (restore_window), NULL);
    }
  g_print ("CLIENT gtk %u.%u.%u support-save %s\n", gtk_get_major_version (),
           gtk_get_minor_version (), gtk_get_micro_version (), can_save ? "yes" : "no");
  g_signal_connect (app, "activate", G_CALLBACK (activate), NULL);
  gtk_application_set_accels_for_action (app, "window.close", close_accels);
  status = g_application_run (G_APPLICATION (app), 1, argv);
  g_print ("CLIENT exit %d\n", status);
  g_object_unref (app);
  return status;
}
