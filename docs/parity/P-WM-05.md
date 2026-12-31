# P-WM-05

**Behavior:** Window close, minimize, maximize via server-side or client decorations

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-WINDOW-MENU
- cargo:window_menu::tests::rows_follow_gnome_51
- cargo:window_menu_actions_follow_gnome
- proof:V-WINDOW-BUTTONS
- proof:S-RUNA-WINDOWS
- proof:G-RUNA-WINDOW-MENU
- runa:the_window_menu_takes_the_pointer_over_the_whole_screen

**Evidence:**

client decorations close, maximize and minimize (xdg set_minimized, Super+H);
GNOME's window menu on a header-bar right click (Hide, Maximize/Restore, Move, Resize, Always on Top, Always on Visible Workspace, Move to Workspace, Close);
recorded against GNOME 51 in `docs/gnome-parity.md`: three decorated windows 0.4% off, the window menu 0.2%;
on the installed Marlin image (V-WINDOW-BUTTONS, marlin-vm lifecycle) QMP clicks on GTK's own title buttons maximize to the work area, restore the original rectangle, minimize (Alt+Tab restores and focuses) and close the app;
V-WINDOW-BUTTONS (#1153) exercises the decoration buttons;
until it merges, no citation presses a titlebar button ([#581](https://github.com/tuna-os/tuna-desktop/issues/581))
In a headless Runa session: the window menu has GNOME's rows, and its Maximize, Restore, Hide and Close do that to the window (S-RUNA-WINDOWS, `runa/windows`). It does not press the buttons of a title bar.
In Runa, after Super+right click, real pointer events highlight a row and run it, and a click outside closes the menu; the window under it gets neither click (G-RUNA-WINDOW-MENU, `runa/window-menu`, [#3957](https://github.com/tuna-os/tuna-desktop/issues/3957)).
