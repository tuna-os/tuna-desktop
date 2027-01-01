# Runa Tuna: surfaces

"Done" was tried in a session, and is in the [pixel comparison](parity.md) except for the list of
shortcuts. "Missing" is against `tuna-shell-gtk`.

| Surface | Done | Missing |
|---|---|---|
| Top bar | Activities with workspace dots, clock in GNOME's formats, input source with its menu, accessibility and system buttons, other programs' [tray icons](#tray-icons) with their menus, the buttons and menus of [extensions](#extensions), what uses the microphone, the camera, the screen or the location, Stop Screen Sharing, the recording that goes on, a Thunderbolt device that is looked at, the battery with its percentage or as a [gauge](#battery-gauge), the kinds of hover click, and the smaller indicators | |
| Quick settings | Sound with its inputs and outputs and the sound when the volume changes, microphone, brightness with Automatic Screen Brightness, keyboard backlight, networks, mobile networks, Bluetooth, airplane mode, Auto Rotate, power mode, printers, window layouts, updates, Dark Style, Night Light, Do Not Disturb, Caffeine, [cloud drives](#cloud-drives), screenshot, Tuna Settings, lock, power menu with [Switch User…](#leaving); the user's own order and hidden toggles, edited in place by [dragging](#quick-settings); the toggles of [extensions](#extensions) | |
| Calendar | Month in the user's language and week order, with week numbers for who wants them (`show-weekdate`), pick a day, its events, world clocks, weather; notifications grouped per app, with pictures, markup and links, Clear; media players with cover art | |
| Banners | Text with markup and links, picture, actions, [inline reply](../../notifications.md#inline-reply) to senders of both interfaces, expand, close, sound, per-app settings; critical ones stay, and one waits for a user who is away; Super+N opens it and goes to it; [the shell's own](#what-the-shell-tells) for windows, drives and login pages | |
| Search | Installed apps, ranked as the GTK shell does, by some of their letters too with `org.tuna.shell.search fuzzy-app-search`; GNOME's system actions (`system_actions.rs`: Power Off, Restart, Lock Screen, Log Out, Suspend, Switch User, Lock Screen Rotation, Take a Screenshot), in its words, where the power menu, the lock button and Auto Rotate offer them; search providers in GNOME's order and with its settings, which include the calculator and Settings; the results of [extensions](#extensions) | |
| Dash | Pinned and running apps, running dots, Show Apps, menus, names, dragging to pin, move and unpin, [counts and progress](#counts-on-icons) of apps; as a [dock](#dock); [store pages and Uninstall](#apps-from-the-store) for Flatpak apps | |
| App grid | Pages by wheel, keys, arrows and dots, and that follow fingers on a touchpad or a [touch screen](#touch-screens); folders; menus; dragging to move, with the others moving aside, to make and fill folders, and to the dash. Other monitors take no drop, in the GTK shell neither | |
| Window previews | Icon, title and close button, which fade in and out and go with the window as it grows; keyboard navigation | |
| Alt+Tab | Apps with a list of their windows, the windows of one app, or single windows; previews; arrow keys. The pointer chooses nothing, in the GTK shell neither | |
| Workspace popup, on-screen display | Both; levels over 100 %, labels; on one monitor where the compositor says so; numbers on the monitors for Settings | |
| Window menu | All of its rows | |
| Wallpaper menu | GNOME's Change Background…, Display Settings and Settings, for a right click or a long press | |
| Resize popup | Columns by rows in the middle of a window with a grid, such as an X11 terminal's | |
| [Scrolling layout](#scrolling-layout) | The workspace's name and colour, and the position on the strip, in the top bar; the map while Super is held | |
| [Tours](#tours) | Of the desktop, the scrolling layout and Mosaic, with windows to practise on | |
| Dialogs | Log out, restart and power off with [what they tell](#leaving) and Boot Options, Run a Command with Tab completion, where `r` or `restart` starts the shell again, each window that doesn't answer, keep display changes, which audio device was plugged in, an aid of the keyboard that a key turned on or off, the welcome with the tour, online accounts and an AI agent | |
| Shortcuts | GNOME's for windows, workspaces, the overview, volume, brightness (of all monitors or the one with the pointer), switching monitors (Super+P) and screenshots; the magnifier and its zoom; those of other programs; the list of all of them (Super+?), with the [tours](#tours); the choice of parts with Ctrl+Alt+Tab; the clipboard history; the chosen coding agent | |
| Screenshots | An area, a monitor or a window, with GNOME's keys; [the pointer](#screenshots) in the first two; the whole screen or the focused window at once, saved and copied to the clipboard; only to the clipboard where saving is forbidden; [recording](#recording) an area or a monitor, with Show Webcam (B), Record Microphone (M), the sources card choosing camera and microphone, and the finished recording copied as a file; Open in Gradia and Extract Text on the notification, with `org.tuna.shell.screenshot gradia-integration` and Gradia installed | |
| Clipboard | [What was copied before](#clipboard), with search, a page to change a text, and masked secrets | |
| Buttons of a tablet | The picture of its pad with what each button does, and choosing that, from Settings and from the pad (`runa/src/pad_osd.rs`) | Not tried with a tablet |
| Input source switcher | Super+Space and Shift+Super+Space, with each source's short name | |
| Input methods | IBus engines as sources, candidates with paging, at the text cursor, what the engine offers in the input source menu and its mode in the top bar | |
| On-screen keyboard | GNOME's layouts, shift and its lock, more characters, emoji, input sources, the edge swipe; [word suggestions](#word-suggestions), which the GTK shell doesn't have; on the [lock screen](lock-screen.md#what-is-on-it) without them | |
| Lock screen | Clock, password and [the other ways to log in](lock-screen.md#what-is-on-it), messages, notifications, players, the bar with its menus, swiping, the on-screen keyboard, one per monitor, [the time a parent allows](#screen-time-and-breaks), [Log in as another user](#leaving) | |
| Passwords and permission | polkit, with the [picture](prompts.md#whose-password-it-is) of the account, which the GTK shell doesn't show; networks, keyrings, encrypted drives and mounts, location, shortcuts | |

While IBus runs, characters that the current layout has no key for (accented letters under a key,
emoji) don't arrive from the on-screen keyboard of either shell: IBus hands them back to the
compositor, which can only press keys. They do arrive with `TUNA_IBUS=0`.

The bar, menus, dialogs and the on-screen display follow when a monitor is unplugged, and go back when it
is plugged in again (`runa/monitors`). How things move is
[below](#motion).

The bar doesn't change over a maximised window: neither GNOME 51's nor the GTK shell's does.

## Scrolling layout

What it shows, and when, are the GTK shell's own files: `strip_view.rs`, `strip_minimap_layout.rs`
and `workspace_names.rs`. `runa/scrolling` checks it in a session.

- A named workspace has its name in the top bar, with its colour, its picture as the wallpaper and
  its folder for the programs that start on it. The lock screen keeps the desktop's picture.
- The position bar is there for two columns or more. The wheel over the top bar goes from column to
  column. The strip isn't mirrored in languages that are read from right to left.
- The compositor says when the map shows, which takes no input.
- The coding agent's key does nothing until an agent is chosen
  ([default-agent.md](../../default-agent.md)), as in the GTK shell.

## Tours

The steps, the words and when a tour is offered are the GTK shell's `layout_tour.rs`;
`runa/src/layout_guide.rs` draws the card. `runa/tours` takes every step in a session.

- The scrolling layout and Mosaic each have a tour. It is offered once, to a user who turns the
  layout on, and can be taken from Window Layout in quick settings and from the list of shortcuts,
  whose search finds it. The whole tour, from that list, has the desktop as its first part.
- The overview's search lists the Scrolling, Mosaic and Desktop tours with the apps, found by tour,
  scrolling, mosaic, tiling, layout, paperwm, niri, help, tutorial and desktop (`layout_mode.rs`,
  shared with the GTK shell). Choosing one closes the overview and starts it; the layout is turned on
  for the tour only when it is off, and put back as it was when the tour ends.
- A tour practises on an empty workspace, on windows of its own (`runa/src/practice.rs`). The key
  for a new window of the app opens another of those, also in Mosaic, which has no such key
  otherwise.
- When a tour ends, those windows go, and the layout, the workspace and the focus are the user's
  again. Locking the screen ends it.

## Tray icons

`org.tuna.shell.tray enabled` turns the tray on. Only then, and once it can draw, does Runa own
`org.kde.StatusNotifierWatcher`, as apps hide in a tray that says it is there. What is in it comes
from other programs: `runa/src/tray.rs` asks them on a thread of its own, with a time limit, so one
that hangs delays nothing but itself, and limits the number of icons and rows, the length of texts
and the size of pictures, which it decodes there too.

A click, a middle click or a menu row may open the app's window. Before passing one on, Runa gives
an app that has `ProvideXdgActivationToken`, as Qt apps do, a token, so that a window behind others
comes to the front. Without that method the window can only say that it is ready. `runa/programs`
checks all three.

## Screenshots

An app that asks for a picture through GNOME's portal gets the tool, without the switch for videos,
and the file of what the user takes. One that asks for a colour gets an eyedropper on the same
surfaces (`runa/src/color_picker.rs`). Both get nothing when the user closes them or the screen
locks. `runa/requests` checks this with the installed portal.

The compositor takes all pictures. The tool uses its `ScreenshotOutputs` and `ScreenshotWindows`,
which answer the supervised shell only and not while the screen is locked; Runa takes their files
away as it reads them. `disable-save-to-disk` is read for each picture.
`runa/screenshot-windows` checks that Window mode lists the open windows in both layouts.
A compositor that answers a reply of another shape than `a(tsbiiiiss)` leaves it empty, so Runa and
the compositor must come from the same commit.

Show Pointer (P) puts the pointer into the frozen screen, and so into a picture of an area or a
monitor, where it was when the tool opened. It is off at first and stays as it was left until the
shell ends. A recording has the pointer by the same button. A window's picture never has it, in
either shell: the compositor doesn't draw it there, where GNOME's does. `runa/effects` takes such
pictures.

## Touch screens

A finger on the app grid or an open folder turns the page when it goes sideways at once: the page
follows it and settles by the rules of GNOME's `SwipeTracker`, wherever the finger came down
(`runa/src/turning.rs`). After resting for 0.2 seconds, GNOME's time, it carries the app under it,
and after 0.5 seconds it opens the app's menu. A finger that goes up or down at once carries the app
too, where in GNOME it does nothing. In the GTK shell one that starts on an app always carries it, so
only the space between the apps turns pages. In a folder the GTK shell has no such gesture.

Every surface hears of fingers as such, where Rune's layer-shell surfaces make the first one a mouse
(`rune-touch.patch`). Only one finger at a time counts. `runa/touch` does all this in a session with
the touch events of the compositor's test input, and taps on the bar, in a menu and on the on-screen
keyboard; a real touch screen was never tried.

## Recording

The GTK shell's recorder (`crates/shell-common/src/screencast_recorder.rs`), so the same files, gate on
`disable-save-to-disk` and refusals. `runa/recording` checks what follows in a session.

- The red button with the time comes first: `runa/src/recording.rs` starts the recorder when the
  compositor says that the bar has shown it, and not at all when that takes over two seconds. So
  under a full-screen window, which covers the bar, nothing is recorded. One that goes full-screen
  later covers the button while the recording goes on, as in the GTK shell.
- The button, the shortcut that opens the tool for a recording, and the lock end it, each with a
  whole file. The compositor cuts every recording off at the lock by itself as well.
- Show Webcam (`B`) and Record Microphone (`M`) open the sources card above the panel; its pickers
  share the GTK shell's `pactl` parser (`crates/shell-common/src/screencast_sources/devices.rs`) and
  read and write `org.tuna.shell.screenshot` keys `webcam-device` and `microphone-device`.
- While Show Webcam is on, a camera is attached and `org.gnome.desktop.privacy disable-camera` is
  off, the round `tuna-webcam` bubble sits on the recorded area's monitor (draggable within it) and
  disappears as soon as the recording ends or locks. `runa/recording` checks that with a fake camera named by
  `TUNA_VIDEO4LINUX`; a real camera's picture is not checked.
- A finished, non-empty recording is put on the clipboard as `text/uri-list` and
  `x-special/gnome-copied-files`.
- `org.gnome.Shell.Screencast` refuses everybody, as in the GTK shell. Programs record through the
  desktop portal, which asks the user. The bar shows those with its orange icon, or with Stop Screen
  Sharing, and not with the red button.

It needs `gst-launch-1.0` with PipeWire's and VP8's plugins; without, the tool can't be put to
recording.

## Counts on icons

`com.canonical.Unity.LauncherEntry` of the apps on the session bus, read as the GTK shell's dock does
(`crates/shell-common/src/launcher_entries.rs`): a count, a progress and whether it is urgent, until
the app leaves the bus.

## Dock

`org.tuna.shell.dock`, the settings of Dash to Dock that the GTK shell reads, make the dash a dock
at any edge (`runa/src/dock.rs`). It is fixed with its space reserved, or hides
from windows as the compositor reports them and comes back when the pointer pushes against its edge.

It is on the primary monitor, on the one chosen in `preferred-monitor-by-connector` while that is
plugged in, or with `multi-monitor` on all of them. Each then hides from its own windows, has its
own edge and reserves its own space, and comes and goes with its monitor. The first is the overview's
dash. The others open apps and their menus too, which those of the GTK shell don't have. As there,
nothing can be dragged from or to them. `runa/docks` checks this under sway, with a stand-in for what the compositor tells of
monitors, windows and pushes: Tuna's has only one monitor in a window.

- Neither shell opens an app by dropping it on a workspace or on another monitor, as GNOME does: it
  can be dropped only on the dash, on Show Apps and in the grid.
- The click actions with previews show the app's windows beside its icon, as in the GTK shell
  ([the rules](../../dock-and-blur.md#window-previews)): a live picture of each over its title, with
  a close button (`runa/src/dock_previews.rs`). The arrow keys go from window to window, and Tab
  through the close buttons too. `runa/previews` checks this.

## Blur

`org.tuna.shell.blur` with the rules of the GTK shell (`crates/shell-common/src/blur_state.rs`,
`runa/src/blur.rs`). The compositor blurs what is behind the parts of a surface that ask for it over
`ext-background-effect-v1`; Runa only makes them translucent (`adw::shell::Glass`). So the bar, the
dash and dock, quick settings, menus, banners, dialogs, the switcher, the on-screen display and
the on-screen keyboard are glass, each with the setting it has in the GTK shell. Menus are `xdg_popup`s,
which need `rune-popup-blur.patch`.

The compositor also gets the settings for what it draws itself: the refraction of glass, the lock
screen's effects and the windows of the overview (`Told` in `runa/src/blur.rs`). A light or transparent
`overview-component-style` gives the search, the folders and the dash of the overview Blur my Shell's
colours (`adw::shell::OverviewStyle`).

Runa says in its log what it blurs when that changes, and when a dock that hides itself shows, in the
GTK shell's words after its own name.

## Clipboard

`org.tuna.shell.clipboard` turns the history on, and Super+Shift+V or the button in the top bar opens
it. The compositor keeps it (`crates/compositor/src/clipboard_history.rs`,
[the design](../../design/clipboard-history.md)), and with it the rules: a copy that is marked as
secret is masked, goes after five minutes or when the screen locks, and no other program gets it.
Runa has the text of a secret only while the menu that asked for it is open
(`runa/src/clipboard.rs`), and never in the session that the other surfaces see.

An app that isn't in `org.tuna.shell.launcher clipboard-history-allowed-clients` is asked about once
(`runa/src/permits.rs`). A question goes away when the screen locks.

## Cloud drives

The toggle shows while `org.tuna.CloudDrive` has a drive and has told its status
([ADR 0020](../../adr/0020-cloud-drive-service.md)). A click pauses or resumes, and the menu also opens
each drive. Runa tells of files that were kept twice and of errors. All of that but the looks is one
file for both shells (`crates/shell-common/src/cloud_state.rs`). Unlike in the GTK shell, pausing from
the menu closes it, as every row does.

Files that the service holds back are told of, and Review, there or in the menu, asks whether to upload
them. When an account is gone, what was left unsynced in its folder is told of, with Remove Folder… if
that can be done, which asks before the folder moves to the Trash. Each question lists its files and
has the safe answer as the one of Enter and Escape. A yes sends exactly the files that were shown, and
the service refuses it if they are others by then. Locking takes a question away, and nobody is asked
while the screen is locked (`runa/src/cloud_drives.rs`). `runa/cloud` checks this.

The dialog that has to be confirmed before a file is shared, the offer to copy a new public link and
the warning after a share went wrong are those of [ADR 0020](../../adr/0020-cloud-drive-service.md),
in the GTK shell's words (`runa/src/share_prompt.rs`). [What must hold](prompts.md#sharing-from-a-cloud-drive)
for them is with the other questions.

## Apps from the store

With `org.tuna.shell.app-menu flatpak-store-pages` the menu of a Flatpak app has App Details, which
opens the store (`store-app-id`), and Uninstall…, which asks what is to become of the app's data
(`runa/src/removal.rs`). An app that is installed twice is left to the store.

`runa/defaults` checks this, the clipboard, cloud drives, blur and the dock in a session, with
stand-ins for `flatpak` and the service of cloud drives.

## Apps a parent blocks

The app grid with its folders, the search and the pinned apps leave out what malcontent's list
blocks, and the search also what a blocked app would find, as in GNOME (`app_filter.rs`). An app is
blocked by the path of its program, a type of file it opens, or its Flatpak id, also one it had before.
A list can also name the only apps that are allowed. A change shows at once.

- A blocked app that is running keeps its place among the running ones, with its name, icon and menu,
  which can't pin it.
- Until AccountsService has answered, no app is offered. Without AccountsService, or without malcontent,
  all are.
- When AccountsService fails to answer, its last answer holds, and without one no app is offered. Runa
  asks again after 5 seconds, then less and less often, up to every 5 minutes. GNOME doesn't ask again.
- This only hides apps. That a blocked one doesn't start is up to malcontent and Flatpak.
- The run dialog's `r` and `restart` go by the [time limits](#screen-time-and-breaks) alone. In GNOME
  a list of blocked apps switches them off too.

`runa/parent` checks this with a stand-in for AccountsService.

## Motion

Surfaces move with the GTK shell's durations and curves, which are in `adw::shell` of rune-adwaita.
Each goes through `tween` or `time` there, which take in `GNOME_SHELL_SLOWDOWN_FACTOR` as the
compositor does; the lock screen's own motion doesn't. `runa/motion` looks at them part of the way
in a slowed down session, and checks that nothing is drawn once they are over.

- Runa says where each window's icon is in the dash or dock. The compositor sends a minimized
  window to a corner of the screen all the same, as GNOME does ([why](../../parity/P-AN-03.md)).
- A pointer or finger that comes down on Activities opens or closes the overview in the compositor,
  which Runa tells where the button is. Runa toggles it for the keyboard and screen readers only, so
  that the end of a click doesn't undo its start (`runa/effects` clicks it).
- The dots of Activities and the app grid follow fingers on a touchpad, and take the compositor's
  time to settle when those let go. The search and the dash are there from when a swipe begins to
  open the overview; the keyboard goes to the search only once it is open.
- The app grid comes from below the screen, behind the dash, and goes back there. A search and the
  grid fade into each other instead (`grid_moving` and `results_fading` in `shell/motion.rs`).
- A window that is dragged in the overview dims the dash, which comes back slowly at first.
- A part of quick settings opens on GNOME's cubic curve, and the rest of the menu gets darker
  meanwhile. Pressed again on the way, it turns round where it is.
- A notification without a default action is used all the same: its app opens and the others that
  app sent go, or those of the same sending process and name when no app owns it (`messages::used`).
- A notification in the date menu shows one line. Its button uncovers the rest and what it offers to
  do; that of a closed group opens the group and its first notification. What is uncovered isn't
  stretched meanwhile, as it is in GNOME: Rune can't animate one axis of a scale.
- What is started from the dash, the grid, a folder or the search grows and fades on a surface of
  its own, `tuna-shell-launch-zoom`.
- The compositor draws how a menu of the top bar closes (`menu_close.rs`), whoever closes it.
- Quick settings get a surface that is high enough before a part of them opens, and lose the rest
  after it closed; only what they draw changes in between.
- An app that comes into the dash gets its room as it grows, and one that leaves closes the gap; the
  dash stays in the middle of the screen (`runa/src/dash_places.rs`).
- The dots of the workspaces in between swell as a longer switch passes them, a new window from an
  app's menu zooms out of its icon, and the tray and submenus in its menus unfold.

## Accessibility

- Every surface is a window with a name on the accessibility bus, and the one that has the keyboard
  is the active one. `runa/accessible` works them by accessible ID, and CI runs it in
  German. `runa/tree` compares them with GNOME Shell 51's own tree (`tests/a11y/gnome51`), and
  `runa/speech` checks what Orca
  says of them, with the words `scripts/tuna-orca-speech-proof` expects of the GTK shell. CI runs
  `runa/speech` in the `speech` job of `runa-gpu.yml`, with the Orca of `ci.yml`'s `orca-speech`.
- Super+Alt+S asks the compositor for Orca. A banner, the window chosen with Alt+Tab and the
  search result chosen with Tab are said without taking the keyboard; Super+N goes to the banner,
  Escape leaves it.
- Arrow keys walk the top bar, quick settings and the days of the calendar. A menu opened with a key
  gives the keyboard to its first control.
- A day of the calendar says its week when weeks have numbers, which the GTK shell doesn't. A toggle
  moved in quick settings says its new place in both.
- High contrast has the colours of GNOME Shell's own high contrast style. The open button of the
  top bar is outlined, as in the GTK shell. Known gap: the compositor still draws the overview's
  background in the usual colour. The on-screen keyboard, the screenshot tool, the monitor labels,
  the tablet's buttons, folders and the arrows of the grid have the GTK shell's colours for it.
- Text follows `text-scaling-factor` and `font-name`, and what holds it grows. The weight is for
  ordinary text: titles keep theirs, as in the GTK shell. A font lighter than regular shows only
  where the family is one variable font, as Adwaita Sans: Rune finds no light one among several files.
- Under a full-screen window the bar opens no menu, and one that is open closes, as in GNOME: unseen,
  it would take what is typed. The compositor refuses it, for both shells (`popup_unseen` in
  `crates/compositor/src/layer.rs`). `runa/vm/drive` tries Super+S and Super+V there.
- The top bar is 32 points high times `text-scaling-factor` (`panel::panel_height`), and higher
  where its text needs that. The size of the interface font alone doesn't change it, as in the GTK
  shell.
- With `overlay-scrolling` off ("Always Show Scrollbars"), a list longer than its room has a bar
  beside it that stays, with the GTK shell's sizes and colours, high contrast's too. It is Rune's own
  (`shell/scroll.rs` of rune-adwaita), which a list has only when asked for, and it can be dragged and
  pressed. What is in the list gets narrower for it; the toggles of quick settings, the lock screen's
  question and the dock don't, and the bar goes in the space beside them. The list under the calendar
  has none, as in the GTK shell. `runa/looks` checks the bar of the notifications by pixels.
- Icons come from `icon-theme` and the themes it inherits, then from Adwaita (`icon_theme.rs`), and
  change with the setting. `runa/looks` checks that and the font in a session. It also turns high
  contrast and `text-scaling-factor` 1.25 on and off again, and checks by pixels that the card of
  quick settings and the open button of the top bar are drawn differently, that the top bar gets
  higher and that a menu's words get larger.
- Without `enable-animations` nothing moves. With `reduced-motion` things that come and go only fade,
  within 180 ms at most, which is Rune's limit. Both are `adw::shell::Look`, follow the settings at
  once, and are heeded in one place, `shell/motion.rs` of rune-adwaita.
- The keyboard's focus is marked for as long as it is there, as GNOME Shell's: neither follows
  `keyboard-focus-visible-timeout`, which the GTK shell does.
- Hover click has GNOME's menu of clicks in the top bar (`runa/src/click_type.rs`) and shows its
  progress at the pointer (`pie.rs`). The compositor waits and clicks.
- Shift five times, or held for eight seconds, turns Sticky or Slow Keys on or off where the user
  lets keys do that. Runa writes it to the settings and asks whether to keep it
  (`keyboard_aids.rs`).

`runa/aids` checks these in a session, with automatic brightness, the battery's gauge and an engine
of IBus's own daemon.

## Languages

Runa takes the language, first weekday and date formats of the user's locale (`runa/src/dates.rs`),
and its words from GNOME Shell's translations: a text goes through `tr`, `ntr`, `ptr` or one of their
sisters in `runa/src/words.rs`. This goes for what screen readers say too, and is more than the GTK
shell translates.

- `runa/data/gnome-shell-msgids.tsv` lists the texts GNOME Shell 51 has. The tests of `words.rs` fail
  for a text that is looked up but isn't in it, and for one of GNOME's that is left in English.
- Where the English of the two shells differs, `tr_or` shows the GTK shell's to who reads English and
  looks GNOME's up for everybody else.
- What GNOME has no text for stays in English, such as Printers, Updates, Caffeine, window layouts
  and the menu of a toggle of quick settings.

## Dictation

[Dictation](../../dictation.md) is an input method, so the keyboard menu has its state and Start
dictation, as it has what any input method offers (`runa/src/engine_menu.rs`). An open menu takes the
keyboard from the text field, and an input method then ends what it does. So Runa tells it of an
action that was picked only once the field has the keyboard again, or after half a second where there
is none (`Engine::pick` in `runa/src/ibus_properties.rs`). In the GTK shell the end of the menu ends
the recording. In both shells, opening the menu while it listens cancels, so only F9 ends a recording
that is to be written down.

`runa/dictation` types into an app with it, with stand-ins for the recorder and the speech server.

## Quick settings

`org.tuna.shell.quick-settings` has the user's own toggles, with the rules of the GTK shell
(`crates/shell-common/src/quick_layout.rs`, `docs/settings-map.md`). With `editable`, `layout` is their
order, `hidden` is what isn't shown. A toggle is picked up by holding it for 0.4 s or dragging it
8 points (`runa/src/tile_drag.rs`); the others move aside, and letting go saves the order. While one
is dragged, and while any is hidden, a Hidden tray shows under the toggles: letting go on it hides the toggle, and dragging
one from it back puts it where it lands. Escape cancels, and a plain click still toggles. By keys,
the menu of each toggle (Shift+F10, the Menu key, a secondary press) has Move Earlier, Move Later
and Hide, and the tray's entries have Show (or Enter); a move says the new place. It shows a change
before the settings have it. The order and the hidden toggles stay stored, but don't count, while
`editable` is off, which also leaves no dragging and no menu. The toggles of
extensions come after the shell's own until the user moves them. Ids that Runa doesn't know, of
extensions that are off, keep their place.

## Leaving

Switch User… is last in the power menu of a session of its own, by GNOME's whole rule: there are
several users, the seat can hold several sessions, `disable-user-switching` doesn't forbid it, and
the session isn't locked. It follows all of these. A press locks, and the login screen comes only
once the compositor says that the session is locked (`runa/src/switch_user.rs`). When that is refused
or takes more than five seconds, nothing switches. The GTK shell goes on as soon as it has asked for
the lock. With `disable-lock-screen` both switch without locking, as GNOME does. GDM's login screen is
used again where there is one.

The dialogs before a restart and before powering off list who else is signed in, with their names
and pictures as they change, and offer to install what gnome-software has ready. They warn when the
battery may not last for that. Logging out names the user.

While Alt is held, Boot Options is in the place of Restart, if logind says that the computer can show
the menu of its boot loader (`CanRebootToBootLoaderMenu`). It is asked for each dialog. The press has
logind show the menu for a minute at the next start (`SetRebootToBootLoaderMenu`), and then restarts.

The question of the lock screen has the button "Log in as another user" by the same rule, and with
`user-switch-enabled`. It goes to the login screen, puts the question away and leaves the session
locked.

The rules, and what is asked of logind, AccountsService, GDM and gnome-software, are the GTK shell's
files (`user_switch.rs` and `end_session.rs` in `crates/shell-gtk/src`). `runa/leaving` checks all of
it with stand-ins for these services, and `runa/vm/drive` goes to the real GDM and back from the lock
screen.

## Screen time and breaks

GNOME Settings' Wellbeing panel is in effect. The rules, and the history in
`~/.local/share/gnome-shell/session-active-history.json`, are the GTK shell's file (`wellbeing.rs`);
`runa/src/screen_time.rs` has the rest:

- **The daily limit** is announced ten minutes before. Once it is reached there is a notification, and
  the screen turns gray where that is wanted. So does GNOME 52's bedtime.
- **Breaks** for the eyes and for moving are announced, counted down in the last minute on the
  on-screen display, and then due, with Take, Delay and Skip on the banner. As in the GTK shell they
  are gone with the banner, where GNOME keeps them in the list. In a break the screen darkens or
  locks and a sound tells its end, as the settings say.
- The countdown stays up until the break. The GTK shell's goes away for half a second between two
  numbers.
- Both are said in the user's language, where GNOME has the words. The GTK shell says them in English.
  Bedtime is in English in both.
- Runa ends the count when the compositor goes. When Runa itself is ended first, the
  time until the next login may count as use. That is so in the GTK shell too.

What a parent allows (malcontent's limits for a child's account) is kept with the GTK shell's files
`malcontent.rs` and `malcontent_usage.rs`: the time spent is reported to malcontent, also without a
history, there is a warning a minute before, and then the session locks and
[the lock screen says why](lock-screen.md#the-time-a-parent-allows). While such limits are on, `r` and
`restart` in the run dialog are ordinary commands, as in GNOME.

## Microphone, camera and sound switches

GNOME Settings has these switches under Privacy; neither GNOME 51 nor the GTK shell has them in quick
settings, and Runa doesn't either. The bar shows what uses a microphone or a camera. When one is
switched off, Runa does what the GTK shell does, with its files (`privacy.rs`, `privacy_enforcer.rs`,
`runa/src/portal_lockdown.rs` for the portals; [the rules](../../privacy-enforcement.md)): it tells portals, and it mutes
microphones or sound outputs and mutes them again when a program turns them on. Turning the switch back
unmutes only what it had muted.

What it muted is also written to `runa-tuna-muted` in the session's runtime folder, so that a Runa that
crashed and started again still unmutes exactly that. After such a restart the GTK shell leaves it
muted.

A muted microphone goes on giving silence to who listens. For a moment between a program's turning it
on and Runa's muting it again, it can be heard. Not muted at all are sources that programs make up
(`Audio/Source/Virtual`), what a sound output plays when it is recorded, and a program that uses ALSA
without PipeWire.

When the camera is switched off, an app that uses it through PipeWire loses it as if it had been
unplugged, and so does one that starts later. That one can get pictures for the moment until its
stream is found. The camera itself stays, and works again with the switch. A program that opens
`/dev/video0` itself isn't stopped.

This was tested with made-up devices, not with a real microphone or camera.

`runa/wellbeing` checks this and the section above, and `runa/parent` what a parent allows.

## Settings the compositor carries out

Runa only passes these on, and `runa/effects` checks in a session that they arrive:

| Setting | How |
|---|---|
| The screen magnifier, with scrolling to zoom | The GTK shell's `magnifier_sync.rs`, through a file in `$XDG_RUNTIME_DIR` |
| `org.tuna.shell.color-filter`, `org.tuna.shell.pointer shake-to-find`, `org.gnome.mutter overlay-key` and `auto-maximize` | With the keyboard's and pointers' settings (`runa/src/input_settings.rs`) |

The pointer is busy from when the dash, the app grid or search starts an app until its window is
there. An app that a key or a notification calls gets an activation token, with which it may come to
the front. Runa asks for it over a Wayland connection of its own (`runa/src/tokens.rs`).

## Sensors

Auto Rotate is there while the compositor would turn the screen: with an accelerometer, a screen of
its own and no keyboard in use. `org.tuna.shell.quick-settings auto-brightness` adds a menu to the
brightness slider, with a switch for the light sensor, while there is one. Both only write the
settings that the compositor and GNOME's settings daemon follow (`runa/src/sensors.rs`). The lock
screen doesn't have the hint of touch mode.

## Battery gauge

`org.tuna.shell.panel battery-gauge` draws the battery as a gauge in the top bar and quick settings,
in the GTK shell's colours and for the same levels (`battery_gauge_rules.rs`).

## Input methods

What an engine offers is only taken from the `ibus-daemon` of the `PATH`, only for the text field in
use, and never while the screen is locked (`runa/src/ibus_properties.rs`). The GTK shell has a button
of its own for it; Runa puts it in the input source menu, as GNOME does. A menu in a submenu is a
part of the submenu.

`runa/methods` checks, with a stand-in engine, that pinyin composes in the overview's search and in a
field of a GTK app, and that no password goes to it.

## Word suggestions

As with GNOME 51, the row over the keys of the on-screen keyboard has the candidates of the input
method in use. With a plain layout that is ibus-typing-booster where it is installed: it is IBus's
engine for as long as the keyboard shows, and the layout's is back afterwards
(`runa/src/suggestions.rs`). The row keeps its place while there are no words, so that the keys stay
where they are.

That engine learns from what it gets, so unlike GNOME, which leaves this to the engine, Runa takes it
away where a secret may be typed: in fields for passwords, PINs, numbers and dates, in those that hide
their text or call it sensitive, in terminals, while the shell asks for a password, and on the lock
screen. What is typed on the on-screen keyboard waits until IBus has taken it away. Runa itself keeps
no words. The keys of a real keyboard don't wait, so the first of them can come before that; the
engine knows what the field is for by then and leaves passwords out itself. Neither can tell a field
that its app doesn't call secret: GTK 4.14 says nothing of a plain entry that hides its text.
`runa/suggestions` types passwords and PINs beside an engine that takes everything.

## Right to left

The user's locale says the direction, as in GTK (`runa/src/direction.rs`), and the compositor hears
of it for the hot corner and workspaces. The top bar, its menus, banners, the on-screen display, the
window menu, dialogs and the list of shortcuts are mirrored, with the icons that point somewhere. So
are the app grid with its pages, its folders and where an app is dropped, the dash, search, the
window switcher, and the menus of extensions, of the clipboard and of apps with a status icon.

A surface asks for it with `direction::read`. Rune mirrors where things are laid out, but not what
moves them from there, nor rectangles on the screen: those go through `direction::along` and
`direction::place`. Left and Right go where they point (`keynav::reading`). A dock at the left or
right of the screen stays there, and so do its dots. `runa/mirrored` works all of it with the pointer
in a session with a Hebrew locale.

What asks for passwords and the lock screen are mirrored too. The lock screen's on-screen keyboard isn't:
its keys stay where they are on a real one. A password that is shown, or another answer, goes the way it
is written, as in GTK, so `pass!` doesn't read `!pass`. While it is masked it starts where the language
does, whatever is in it.

## What the shell tells

The GTK shell's own files say when (`runa/src/notify.rs` stands in for its `notify.rs`), and
`runa/notices` checks all of it in a session with stand-ins for the services.

- A window that asks for attention is ready; a click goes to it.
- A network with a login page. A click opens GNOME's portal helper, where that is installed.
- A drive that was mounted, with the apps for what is on it. An encrypted one [asks for its
  password](prompts.md) first.
- An app that didn't start, from the overview, the dock, its menu, a key or the calendar, and why, in
  GNOME's words. It goes with its banner. An app that starts and then ends by itself isn't told of,
  as in GNOME.
- A screen reader that is on and can't start, once however often the compositor tries. It goes when
  Orca runs after all or is turned off.
- The welcome, once for a user who isn't root and not on a live medium. It offers the
  [tour](#tours) (`welcome_offers.rs`), which takes the dialog away until it ends and returns it as
  a window (`runa/src/welcome.rs`). Online accounts and AI agent setup are GNOME Initial Setup's.
  `runa/welcome` checks this.

What is louder than 100 % is turned down when the shell starts and when the user doesn't allow it
any more, and stays muted if it was.

## Services for other programs

Who may call `org.gnome.Shell` is the GTK shell's own list, in the same file
(`crates/shell-common/src/shell_callers.rs`), and so is the service (`shell_dbus.rs`).

| Service | Runa |
|---|---|
| `org.gnome.Shell`: on-screen display, search, app grid, monitor labels, reserved keys, version | As the GTK shell |
| `org.gnome.Shell.Introspect` | As the GTK shell: passed on to the compositor, which decides who may ask |
| `org.freedesktop.Notifications`, `org.gtk.Notifications` | The same code as the GTK shell |
| End-session dialog, keyring prompter, polkit, network and location agents | See [prompts](prompts.md) |
| Screenshots, idle time, displays, keyboard monitoring | The compositor's, with either shell |
| `org.gnome.Shell.AudioDeviceSelection` | The same code as the GTK shell, under a dialog of Runa's |
| `org.gnome.Shell.Brightness` (dimming when idle) | The same code as the GTK shell |
| `org.gnome.Shell.Wacom.PadOsd` | The same code as the GTK shell |
| `org.kde.StatusNotifierWatcher` | The same code as the GTK shell, while the tray is on |
| `org.tuna.Shell.Extensions` | The same code as the GTK shell |
| `org.tunaos.compass.Shell.Windows` (Compass's windows) | The same code as the GTK shell: the apps of `org.tuna.shell.launcher list-windows-allowed-clients` get the list, others are asked about once |
| `org.tuna.Shell.ClipboardHistory1` | The compositor's, with either shell. Runa asks the user once for each app |
| `com.canonical.Unity.LauncherEntry` | The same code as the GTK shell |
| `org.gnome.Shell.Screencast` | The same code as the GTK shell: [every caller is refused](#recording) |
| `org.gtk.MountOperationHandler` | The same code as the GTK shell, under [dialogs of Runa's](prompts.md) |
| `org.gnome.ScreenSaver`, which locks the session | The same code as the GTK shell |
| `org.freedesktop.impl.portal.Lockdown`, the camera, microphone and sound switches for portals | The same code as the GTK shell |

## Extensions

[Tuna's extensions](../../extensions.md) are programs of their own that Runa starts and draws for.
Everything that decides what one may do is the same code in both shells: `crates/extension` reads
the manifests, checks each message and puts the program in its sandbox, and
`crates/shell-common/src/extensions/host.rs` has the settings, the user's consent, restarts, safe mode
and `org.tuna.Shell.Extensions`. `host.rs` knows no toolkit. It tells a `View` what to draw, which is
`runa/src/ext.rs` here, and only what the broker let through gets there.

| What an extension can have | Where |
|---|---|
| A button or a menu in the top bar | Where GNOME would put it (`ext::arranged`); the compositor hears where Activities is then |
| An icon among the system's | After the shell's own |
| A toggle, with a menu | Quick settings, where the user can move and hide it |
| Results in search | Ahead of other programs', and only for text that starts with its word |
| Notifications | As those of apps |
| A mark on the power button, or on the battery where there is one | `ext_view::Mark`: a colour, and a dot or a number; a screen reader says whose it is |
| To hear whether a restart is due, and how long the computer has been on | With `read-system-status` only; `crates/extension` looks, never the extension |
| To stand for a program in the tray | That program's icon hides while the extension runs |

A press goes out with the number of what was drawn. If that is gone or can't be pressed by then,
nothing happens. A row that copies something is copied when it is pressed, never before. In quick
settings, choosing a row leaves the menu open, as in the GTK shell.

`runa/extensions` tries all of it in a session: the four extensions that Ohio switches on, against
stand-ins for what they are about, and ones that hang, flood, crash, lie about who they are or send
what they may not.

`runa/marks` tries what the system says and its marks: Power Status for an update that waits, each
colour in pixels, a mark that goes with a crash, and Agent Quota with a stand-in for `ccleft serve`.

Extensions are managed in the window that the GTK shell has too, `tuna-extensions`
(`org.tuna.Extensions`), which Runa opens and answers over `org.tuna.Shell.Extensions`. It opens from
the app grid, from search, which also finds each extension by name, from Details in the notification
about one that was turned off, and from Extensions in Tuna Settings. Tuna Settings can switch them on
and take permissions back by itself; like the window, it asks before it turns on one that sees what
is typed in search.

Different from the GTK shell: a number on the power button makes it wider and a dot is at
its edge, where the GTK shell stretches both to the button's height beside the icon. And in menus of the top bar: separators have GNOME's height, headings and
second lines are dimmed, and what is chosen has a check mark, all as in quick settings.

An icon can ask for attention with a colour (`tone`), and a screen reader says it. The colours are
libadwaita's on a dark ground (`ext_view::tint`).

## Rules for new surfaces

1. A pure view in `panel.rs`, `overview.rs`, `popups.rs` or a file of its own; its look goes into
   `adw::shell`.
2. A headless test in `tests.rs` that clicks it and checks the `Cmd`s.
3. A row in `runa/parity.tsv` for a state both shells can be put in.
4. A role and an accessible name for every control. `scripts/tuna-agent snapshot` shows them.
