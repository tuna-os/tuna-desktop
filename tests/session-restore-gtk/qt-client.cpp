/* A Qt 6 app that asks for its window places back (P-SY-08, #4018).
 *
 * Usage: qt-client APP-ID [--fresh]
 *
 * Opens two windows, "main" (440x320) and "aux" (360x260). QtWayland sends
 * restore_toplevel only for a window with a window role, under the role's
 * name, and asks for a saved session only when started with `-session ID`.
 * The app saves qGuiApp->sessionId() in $XDG_STATE_HOME/APP-ID.session and
 * passes it back to Qt on its next start; --fresh does not. Each step is
 * printed as a "CLIENT ..." line for tests/session-restore-gtk/qt.py.
 */
#include <QApplication>
#include <QFile>
#include <QLabel>

#include <cstdio>
#include <memory>

int
main (int argc, char **argv)
{
  if (argc < 2)
    {
      std::fprintf (stderr, "usage: %s APP-ID [--fresh]\n", argv[0]);
      return 2;
    }
  const QString app_id = QString::fromLocal8Bit (argv[1]);
  const bool fresh = argc > 2 && qstrcmp (argv[2], "--fresh") == 0;
  QFile file (qEnvironmentVariable ("XDG_STATE_HOME") + u'/' + app_id + u".session");

  QByteArray saved;
  if (!fresh && file.open (QIODevice::ReadOnly))
    {
      saved = file.readAll ();
      file.close ();
    }
  char session_option[] = "-session";
  char *qt_argv[] = { argv[0], session_option, saved.data (), nullptr };
  int qt_argc = saved.isEmpty () ? 1 : 3;
  QApplication app (qt_argc, qt_argv);
  app.setDesktopFileName (app_id);

  const QByteArray id = app.sessionId ().toUtf8 ();
  std::printf ("CLIENT qt %s platform %s\n", qVersion (), qPrintable (app.platformName ()));
  std::printf ("CLIENT session %s restored %s\n", id.constData (), app.isSessionRestored () ? "yes" : "no");
  if (!id.isEmpty () && file.open (QIODevice::WriteOnly | QIODevice::Truncate))
    {
      file.write (id);
      file.close ();
    }

  std::unique_ptr<QLabel> windows[2];
  const struct { const char *name; int width, height; } specs[] = { { "main", 440, 320 }, { "aux", 360, 260 } };
  for (int i = 0; i < 2; i++)
    {
      windows[i] = std::make_unique<QLabel> (QString::fromLatin1 (specs[i].name));
      windows[i]->setWindowTitle (QString::fromLatin1 (specs[i].name));
      windows[i]->setWindowRole (QString::fromLatin1 (specs[i].name));
      windows[i]->resize (specs[i].width, specs[i].height);
      windows[i]->show ();
      std::printf ("CLIENT window %s\n", specs[i].name);
    }
  std::fflush (stdout);
  return app.exec ();
}
