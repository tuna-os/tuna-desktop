# P-TR-01

**Behavior:** AppIndicator tray items show icons and menus

**Status:** pass (nested)

**Owner:** Stock GNOME 51 shows no tray; it needs that extension, which Tuna Desktop builds in (owner: shell), off by default as in GNOME: `org.tuna.shell.tray enabled`, or AppIndicator in the user's own GNOME `enabled-extensions`, turns it on (G-TRAY-OFF; Ohio turns it on for its Dakota heritage). Not measured: no paired pixel capture against GNOME with the extension, and legacy XEmbed tray icons (the extension's `TrayIconsManager`) are not hosted

**Tests:**

- cargo:watcher::tests::live_bus::stub_item_serves_icon_and_menu_over_private_bus
- cargo:registrations_resolve_like_the_appindicator_extension
- cargo:menu_layout_builds_the_whole_tree_like_the_extension
- cargo:accessible_name_and_icon_follow_status_like_the_extension
- proof:G-TRAY-OFF
- proof:G-TRAY
- proof:G-TRAY-POINTER
- proof:G-TRAY-AYATANA
- proof:G-TRAY-MENU-STYLE
- proof:G-TRAY-X11
- proof:V-TRAY
- cargo:shell_adopts_items_registered_with_the_early_watcher
- cargo:the_early_watcher_stays_out_of_other_desktops
- cargo:every_package_recipe_installs_the_early_watcher_service
- cargo:an_item_started_before_the_shell_activates_the_watcher
- cargo:rows_take_the_extensions_ornaments
- cargo:tray_menus_are_styled_as_gnome_popup_menus
- proof:S-RUNA-PROGRAMS

**Evidence:**

Measured in the nested proof against the AppIndicator extension Ubuntu and Fedora ship (`appindicatorsupport@rgcjonas.gmail.com`, `indicatorStatusIcon.js`/`dbusMenu.js`): a StatusNotifierItem stub and a real libayatana-appindicator3 item, from a Wayland client and from an XWayland (`GDK_BACKEND=x11`) client, show their icon, label and tooltip;
middle click is SecondaryActivate, the wheel Scroll, a double click Activate, single and secondary clicks the menu;
the menu, submenu and check rows work from the keyboard (Ctrl+Alt+Tab, Enter, arrows, Right/Left);
live layout, label, attention and Passive updates apply in place;
items leave when their app exits.
Menus are GNOME 51's popup menu as `dbusMenu.js` builds it: flat 37px rows, every row (submenu rows included) keeping the 16px ornament column, 16px row icons at the end, 1px separators, open submenus on their lighter box (G-TRAY-MENU-STYLE).
The host runs `org.kde.StatusNotifierWatcher` on a worker thread (`crates/shell-host/src/watcher.rs`, `crates/shell-gtk/src/tray.rs`);
before the shell runs the name is D-Bus activatable (`share/dbus-1/services/org.kde.StatusNotifierWatcher.service`, `tuna-shell-gtk --status-notifier-watcher`), a replaceable early watcher whose registrations the shell adopts when it takes the name, so an item started ahead of the shell (himachal's `tailscale systray`, a `default.target` unit) is not refused where the package installs that service file (the .deb, Arch and RPM recipes here; images with their own recipe must install it too);
on the installed Marlin image (V-TRAY, marlin-vm lifecycle) the same stub, run as the session user, shows in the top bar's AT-SPI tree with its tooltip, a QMP click opens its menu, Escape closes it and it leaves when the item exits
In a headless Runa session: a program in the tray has its menu and submenu, by keyboard too, and brings its window to the front (S-RUNA-PROGRAMS, `runa/programs`).
