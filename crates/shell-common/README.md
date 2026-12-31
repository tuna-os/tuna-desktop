# shell-common

Source that both shells compile: [Runa](../../runa/README.md) and the deprecated
[GTK shell](../shell-gtk/README.md) ([ADR 0027](../../docs/adr/0027-rune-shell.md)), with GNOME
Shell's icons.

This is a directory of source files, not a crate. Each shell builds the files in
as its own modules (`#[path]`), and a file reaches the rest of its shell through
`crate::`. So nothing here may use GTK or Rune, and what a file asks of
`crate::` must exist in every shell that includes it.

Removing the GTK shell leaves this directory in place.
