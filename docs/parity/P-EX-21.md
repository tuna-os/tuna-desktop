# P-EX-21

**Behavior:** Hide a window from screen sharing (Tuna addition beyond GNOME 51, opt-in; mutter!5466 and gnome-shell!4543 are unmerged): with the setting on, the window menu's Hide from Screen Sharing leaves the window and its dialogs out of screen casts, screenshots and the screenshot UI while they stay on screen; off reproduces GNOME 51, whose menu has no such item

**Status:** deviation

**Owner:** Deliberate addition, off by default so GNOME 51's menu and captures are unchanged. The mark belongs to the window, not the app, and ends with it. Not hidden: the window's title and icon where the shell draws them (overview, window switcher). Owner: compositor and shell; tracked in [#1725](https://github.com/tuna-os/tuna-desktop/issues/1725)

**Approved:** James, 2026-12-31

**Tests:**

- proof:G-CAPEXCL-OFF
- proof:G-CAPEXCL-MENU
- proof:G-CAPEXCL-CAST
- proof:G-CAPEXCL-SCREENSHOT
- proof:G-CAPEXCL-UI
- proof:G-CAPEXCL-UNDO
- cargo:capture_exclusion_marks_a_window_and_its_dialogs_only_with_its_setting
- cargo:a_window_hidden_from_captures_is_left_out_of_every_scene_but_the_screens
- cargo:capture_exclusion_is_read_from_org_tuna_shell_privacy
- cargo:hide_from_screen_sharing_shows_with_its_setting_and_marks_the_window

**Evidence:**

`org.tuna.shell.privacy capture-exclusion` (default false) reaches the compositor in `WorkspacePolicy`; the menu item is `WindowAction::ToggleCaptureExclusion` (control 0.100).
The compositor keeps the marks (`windows/capture_exclusion.rs`) and hands every capture the set to leave out, transients included (`runtime.rs` `render_pixels`, `scene_elements`), so popups, X11 menus, close effects, overview and window-switcher clones go too; the screen's own frames get an empty set.
A window screenshot of a hidden window gives nothing and a window stream of it turns black.
In the menu the item of a hidden window has a check mark, a crossed-out eye and an accessible description, and Take Screenshot is greyed out.
Nested proof `scripts/tuna-capture-exclusion-proof`
