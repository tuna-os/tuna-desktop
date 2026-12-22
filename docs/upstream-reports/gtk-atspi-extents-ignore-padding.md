# GTK: AT-SPI extents omit the CSS padding of every ancestor

Draft for the GTK issue tracker (gitlab.gnome.org/GNOME/gtk). Not filed yet.

## Summary

`org.a11y.atspi.Component.GetExtents` returns positions that are too far up and
left whenever an ancestor has CSS padding or a border. The error adds up through
the hierarchy. Anything that uses the position is affected: a magnifier or
screen reader following a control, and UI automation.

## Versions

GTK 4.22.5 (Fedora 44), Wayland. Read from the 4.22.5 source; not checked on
newer branches.

## Observed

In Tuna Desktop's quick settings (a GTK 4 popover) the "Take Screenshot" button
is reported 19 px from where it is drawn. In GNOME Calculator every
button inside the view stack is also off by 12 px the other way, because the
stack page's node repeats its child's offset.

## Cause

`gtk_widget_accessible_get_bounds` (`gtk/gtkwidget.c`) computes a widget's bounds
relative to its parent, in the parent's coordinate space. That origin is the
parent's **content** box. `gtk/a11y/gtkatspicomponent.c` then walks up the
accessible parents and adds each one's x and y as if they were measured from the
parent's **border** box. Each step therefore loses the parent's border and
padding.

`GtkStackPage` is an accessible between the stack and the child but is not a
widget; its bounds are its child's, so that offset is counted twice.

## Suggested fix

Compute the position in one step, with `gtk_widget_compute_bounds` against the
root widget, when the accessible is a widget.

## In Tuna Desktop

`scripts/lib/tuna_agent/a11y.py` (`Node.offset_range`) bounds the error from the
room each ancestor leaves its children.
