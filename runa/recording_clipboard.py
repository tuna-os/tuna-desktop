"""Reads the clipboard from a window of its own, for runa/recording.

Usage: recording_clipboard.py FILE

Exits 0 when FILE is on the clipboard as both text/uri-list and x-special/gnome-copied-files.
"""
import os
import sys

WANTED = ("text/uri-list", "x-special/gnome-copied-files")


def why_missing(active, offered, failed):
    """Why nothing was read: whether the window had the keyboard, what was offered, what broke."""
    if not active:
        return "the check's window never got the keyboard, so the clipboard was not read"
    if not set(WANTED) <= offered:
        named = ", ".join(sorted(offered)) or "nothing"
        return f"clipboard missing {' or '.join(WANTED)}; it offered {named}"
    return f"the clipboard offered both formats, but reading them did not finish: {failed or 'no answer'}"


def main(expected):
    import gi
    gi.require_version("Gtk", "4.0")
    gi.require_version("Gdk", "4.0")
    from gi.repository import Gdk, GLib, Gtk

    loop = GLib.MainLoop()
    win = Gtk.Window(title="Clipboard Check")
    win.set_default_size(64, 64)
    done = [False]
    reading = [False]
    wrong = []
    active = [False]
    offered = set()
    failed = [None]

    def names(uri):
        # The two formats may escape differently, so compare what they name.
        try:
            return os.path.realpath(GLib.filename_from_uri(uri)[0]) == expected
        except GLib.Error:
            return False

    def check_clipboard():
        if reading[0]:
            return False
        cb = win.get_display().get_clipboard()
        offered.clear()
        offered.update(cb.get_formats().get_mime_types() or [])
        if not set(WANTED) <= offered:
            return True
        reading[0] = True
        def read_next(remaining, results):
            if not remaining:
                uri_list = results["text/uri-list"].decode().strip()
                verb, _, uri = results["x-special/gnome-copied-files"].decode().partition("\n")
                if not names(uri_list) or verb != "copy" or not names(uri.strip()):
                    wrong.append(f"clipboard mismatch: {uri_list!r} / {verb!r} {uri!r} vs {expected!r}")
                done[0] = True
                loop.quit()
                return
            mime = remaining[0]
            def on_read(_cb, res):
                try:
                    stream, _ = cb.read_finish(res)
                except Exception as e:
                    stream = None
                    failed[0] = f"{mime}: {e}"
                if not stream:
                    reading[0] = False
                    GLib.timeout_add(100, check_clipboard)
                    return
                def on_bytes(s, bres):
                    results[mime] = s.read_bytes_finish(bres).get_data()
                    read_next(remaining[1:], results)
                stream.read_bytes_async(4096, GLib.PRIORITY_DEFAULT, None, on_bytes)
            cb.read_async([mime], GLib.PRIORITY_DEFAULT, None, on_read)
        read_next(list(WANTED), {})
        return False

    def on_active(*_):
        if win.is_active():
            active[0] = True
            GLib.timeout_add(50, check_clipboard)

    win.connect("notify::is-active", on_active)
    GLib.timeout_add(5000, lambda: (loop.quit(), False)[1])
    win.present()
    loop.run()
    # Said here: an exit from a callback of GLib doesn't end the program.
    if wrong or not done[0]:
        sys.exit(wrong[0] if wrong else why_missing(active[0], offered, failed[0]))


if __name__ == "__main__":
    main(sys.argv[1])
