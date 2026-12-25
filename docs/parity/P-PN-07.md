# P-PN-07

**Behavior:** First login shows the "Welcome to <OS>" dialog (Take Tour, Skip) once, gated by `org.gnome.shell welcome-dialog-last-shown-version` predating `40.beta`; Take Tour launches gnome-tour; without gnome-tour nothing opens but the version is recorded

**Status:** partial

**Owner:** The dialog shows the OS logo named by os-release `LOGO` (hidden when the icon theme lacks it) instead of GNOME's `gnome-shell-start.svg` illustration, which Tuna does not bundle; owner: shell. Not shown to root, where GNOME shows a privileged-user notice instead (not implemented).

**Tests:**

- proof:G-WELCOME-DIALOG
- proof:G-WELCOME-ONCE
- proof:G-WELCOME-TOUR
- proof:G-WELCOME-NO-TOUR
- cargo:the_welcome_dialog_holds_the_keyboard_over_the_startup_overview
- cargo:versions_compare_like_gnome_shell
- cargo:dialog_is_due_until_the_shell_has_shown_it
- cargo:os_name_follows_os_info

**Evidence:**

Implemented in #1196 (`crates/shell-gtk/src/welcome.rs`, `scripts/lib/tuna-welcome-proof.sh`, `--welcome-only`) following gnome-shell 51 `js/ui/welcomeDialog.js:18-69` and `main.js:362,379-385`.
The nested proof restarts the shell under the supervisor for each case against a stub gnome-tour.
The fresh session starts in the overview, as a login does: the dialog holds the keyboard over it and Escape is its Skip (#2530).
