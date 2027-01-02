# Blood beside Runa Tuna

What the shell in [`docs/spec/runa/surfaces.md`](../docs/spec/runa/surfaces.md) has, and how far the
Blood desktop is. "Part" means the row below says what is there.

| Surface | Blood | What is there, or what is missing |
|---|---|---|
| Top bar | part | Activities, Apps, clock, battery, and the two menus. No workspace dots, input source or tray |
| Overview | part | Window previews with titles and close buttons, and the workspaces. No dash or app grid, no dragging |
| Search | part | Installed applications. No system actions or search providers |
| Alt+Tab | part | All windows by last use, also Super+Tab. Not grouped by application, no arrow keys |
| Banners | part | Summary, body, up to three buttons, urgency. No pictures, links, replies or sound |
| Calendar and notification list | part | Month, today, and the last notifications with Clear. No events, world clocks, weather or media players |
| Quick settings | part | Volume, mute, brightness, Dark Style, Do Not Disturb, power mode, Settings, suspend, restart, power off, log out. No networks or Bluetooth (no network-facing code), and no lock |
| Workspaces | part | Added as they fill, by keys or from the overview. No names, animation or dragging between them |
| Window menu | no | |
| Wallpaper and its menu | no | |
| On-screen display | no | |
| Dialogs (log out, power off, run a command) | part | A second press confirms in the menu. No run a command |
| Shortcuts | part | Terminal, applications, close, overview, switching, quit |
| Screenshots and recording | no | |
| Clipboard history | no | Copy and paste between applications works |
| Input sources and methods | no | US layout only |
| On-screen keyboard and touch | no | |
| Accessibility | no | No screen reader support |

## What the compositor lacks

GPU drawing, XWayland, drag and drop, more than one monitor, middle-click paste and cursor themes.

## Left out on purpose

[RFC 0002](../docs/rfc/0002-tuna-on-blood.md) keeps security-sensitive code out of
Blood, so this experiment has no lock screen, password prompts (polkit, keyrings, network
passwords) or network-facing code.
