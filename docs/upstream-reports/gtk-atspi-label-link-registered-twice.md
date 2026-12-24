# GTK: a label with links is registered twice on AT-SPI, then aborts the app

Draft for the GTK issue tracker (gitlab.gnome.org/GNOME/gtk). Not filed yet.

## Summary

When an assistive tool reads a `GtkLabel` whose markup has an `<a>` link, GTK
adds the label to its AT-SPI cache under two object paths. When the label leaves
its window only one is removed. The next `org.a11y.atspi.Cache.GetItems`, which
every tool calls when it connects, then aborts the application.

## Versions

GTK 4.22.5 (Fedora 44), Wayland. Read from the 4.22.5 source; not checked on
newer branches.

## Observed

```text
Gtk-CRITICAL: gtk_at_spi_root_to_ref: assertion 'GTK_IS_AT_SPI_ROOT (self)' failed
GLib-ERROR: g_variant_new: expected GVariant of type '(so)' but received value has type '(null)'
```

In Tuna's shell (#2385), on a `tuna-agent`-style nested session with GTK 4.22.5:
read a notification with a link, clear it, then connect another tool. The shell
aborts with the lines above while that tool is connecting. The tool reports the
button it was asked to press as missing, and the compositor starts a new shell.

With `G_DBUS_DEBUG=message`, one `GetChildAtIndex` that returns the label emits
three `AddAccessible` signals: the label, its link, and the label again under a
new path. A label without links emits one.

## Cause

`gtk_at_context_realize` sets `realized` only after the class's `realize`
returns. Within it, `gtk_at_spi_cache_add_context` emits `AddAccessible`, which
counts the label's children. `gtk_label_link_ensure_accessible` then makes the
link's accessible, and collecting that one's parent reference realizes the
label's context again. The second `gtk_at_spi_context_realize` replaces
`context_path`, so the first path stays in `contexts_by_path` for good, pointing
at a context whose `root` is cleared once it is unrealized.

## Suggested fix

Make `gtk_at_context_realize` ignore a call made while the context is being
realized.

## Workaround in Tuna

`card` in `crates/shell-gtk/src/notify.rs` asks the label for its first
accessible child as soon as the label has a root, so the link exists before any
tool reads the label. Doing it before the label has a root realizes the label's
context too early: `gtk_widget_root` then sets its role, which logs
`gtk_at_context_set_accessible_role: assertion '!self->realized' failed`.

The test `actual_gtk_link_card_leaves_the_accessibility_cache` reproduces the
abort with GTK, a `dbus-daemon` and no shell (`NOTIFY-LINK-A11Y`); proof
`G-NOTIFY-LINK-A11Y` covers the running shell.
