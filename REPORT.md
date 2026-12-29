# Ohio onboarding UX audit (2026-12-28)

**Image:** `ghcr.io/tuna-os/ohio:stable`, `sha256:cf0506bc6f9bb34140d790c16199741832e2075642af75d210576830a27ba0d3` (built 2026-12-27).

## How this differs from a real install

- `bootc install to-disk` straight from the published image, with no user account. There was no ISO and no installer, so no hand-over to account setup, no encryption and no Secure Boot. Kernel argument `systemd.firstboot=no`, as in Ohio's Justfile.
- Plain QEMU/KVM on the `bihar` node (4 CPU, 8 GB, 40 GB, virtio GPU, 1280x800, wired only), **not KubeVirt**. Both KubeVirt builds on karnataka were evicted for low disk space.
- No Wi-Fi, Bluetooth, camera or real GPU.
- **VM 1:** DNS did not resolve on the first boot (a fault of my VM network, not of Ohio). That gave a realistic "plugged in, but no internet" first run. I then set DNS to 1.1.1.1 and rebooted.
- **VM 2:** network cable unplugged from power-on.
- For diagnostics I started `sshd` by hand. To see the welcome and tour again I reset the welcome's "seen" setting.
- Matrix used a throwaway local Spindle server and a throwaway user.

Both VM disks, the pulled images, the test server and the helper folders are deleted.

## Flow map (online, mouse)

| # | Screen | Clicks | Typing | Skippable |
|---|---|---|---|---|
| 1 | [Language](shots/is01-welcome.png) | 1 | | default preselected |
| 2 | [Keyboard](shots/is03.png) | 1 | | default preselected |
| 3 | [Privacy](shots/is05.png) | 1 | | default on |
| 4 | [Time zone](shots/is06.png) | 2 | city | **no** |
| 5 | [About you](shots/is07.png) | 1 | name | no |
| 6 | [Password](shots/is08.png) | 1 | twice | no |
| 7 | [All done](shots/is09b.png) | 1 | | |
| 8 | [Greeter](shots/fl03.png) | 1 | password again | |
| 9 | [Welcome dialog](shots/lg02.png) | 1 (Skip) | | yes, mouse only |
| 10 | [Initial Setup again: AI Assistant](shots/fs01-ai.png) | 1 (Skip) | | yes |
| 11 | [All done, again](shots/fs04-after-skip.png) | 1 | | |

**11 screens and about 12 clicks** to reach the desktop. Browser and app store appear about 5 minutes after the network works.

Other tasks, from the desktop:

| Task | Effort |
|---|---|
| Install an app | 3 clicks and a search word ([search](shots/st04-detail.png), [installing](shots/st06-installing.png)) |
| Dark style | 2 clicks ([Quick Settings](shots/se05-dark.png)) |
| Wallpaper | Search "wallpaper", Enter |
| Add Matrix | About 8 clicks plus ID, username and password; includes Firefox first-run and closing the tab by hand |
| Location permission | 1 click |
| Tour | 3 parts, 21 steps (4 + 12 + 5) |

## Findings, by severity

"New" means my searches of open and closed issues and PRs in `tuna-os/ohio` and `tuna-os/tuna-desktop` found nothing. The searches were by keyword, not exhaustive.

### 1. Critical: the first-login welcome ignores the keyboard (new)
![](shots/w3-after-keys.png)

Tab, Down, Enter and Escape did nothing, and no button shows focus. I saw this on the first login and again on a later login. The dialog is a full-screen modal, so a keyboard-only or screen reader user may be stuck on their first desktop screen. I did not test with a screen reader.

**Fix (tuna-desktop):** `crates/shell-gtk/src/welcome.rs` already asks for exclusive keyboard focus, handles Escape and focuses the first button. Check whether the compositor really gives this layer surface the keyboard at session start, especially with the Initial Setup window also opening. Add a test on the installed image that presses Escape. After the tour, the same dialog as a normal window does show focus ([shot](shots/tr08-ended.png)).

### 2. Critical: no browser, app store or terminal at first, and nothing says why (new for Initial Setup)
![](shots/ap04-search-browser.png)

- The dock holds only Files and Trash. Searching "browser", "software" or "terminal" finds no such app.
- Without internet, `flatpak-preinstall.service` logged `Nothing to do.` and **reported success**. Nothing was installed until I fixed the network and rebooted.
- With internet it installed 81 items in about 5 minutes, with no progress and no notification, before or after ([during](shots/in02-datemenu.png), [after](shots/in04-after.png)).
- `docs/live-iso.md` says the live installer announces this. A system set up through Initial Setup alone does not; I did not test the installer path.

**Fix (ohio):**
- Ship a browser and store that work offline, or retry when the network comes up. Do not count missing apps as success.
- Show "Installing your apps…" with progress, then "Apps are ready".

### 3. High: three onboarding layers on top of each other
![](shots/wl07.png)

- The welcome modal covers the Initial Setup window that opens at the same time.
- After Skip, you land in the overview with Initial Setup as a small window behind it.
- "All done" appears twice.
- The welcome also [flashes up inside the first Initial Setup session](shots/fl01.png), before the greeter, where the choice cannot last.

**Known in part:** ohio#425 and tuna-desktop#3057. Current `main` moves Accounts and AI into Initial Setup and leaves only the tour in the welcome (#3526, ohio#442). The overlap and the flash would still need fixing; I did not test `:testing`.

**Fix:** tuna-desktop should not show the welcome in the `gnome-initial-setup` session, and should wait until Initial Setup has exited. ohio should run its first-login pages full screen and drop the second "All done".

### 4. High: "View in Software" is a dead end (new)
![](shots/fs03-viewsoftware.png)

The button opens "No Apps Available… find more apps in Software". There is no app called Software, and the real store was not installed yet. The page also calls Agents "Not installed" although Ohio preinstalls it. The only header button is Skip.

**Fix (ohio, `patches/gnome-initial-setup/0001`):** hide the buttons until a handler for `appstream://` exists, name the store that ships, and show "Installing…" for preinstalled apps.

### 5. Medium-high: after creating your account you must sign in again (new)
![](shots/fl03.png)

GNOME normally logs the new user in from "Start Using". Here you return to the greeter and retype the password.

**Fix (tuna-desktop):** have the `--initial-setup` session complete GDM's login hand-off. ohio should assert it in the Initial Setup proof.

### 6. Medium: the time zone cannot be detected or skipped
![](shots/is06.png)

Detection failed with location on, and Next stays disabled until you search for a city. This was also true offline ([shot](shots/off04.png)). VM 1 had no DNS at that point, so **online detection is untested**.

**Fix (ohio):** fall back to a default (from language or keyboard) and allow Next. Check the image's location provider on a working network.

### 7. Medium: offline is invisible, and Install does nothing (new)
![](shots/of06-install.png)

With the cable out, the network icon simply disappears, Initial Setup never mentions it, and the welcome still offers "Connect Your Accounts". In the store, Install gave no progress or error for 18 seconds.

**Fix:** tuna-desktop should show a disconnected indicator. ohio should show an offline message in setup, and report the silent Install to Bazaar.

### 8. Medium: the tour tells you to click something that is not there (new)
![](shots/tr01.png)

It says "click Activities in the top bar", but there is no such label, only a workspace pill. The tour also launches into 21 steps and covers part of the open app.

**Fix (tuna-desktop, `crates/shell-gtk/src/layout_tour.rs` lines 262 and 368):** describe or highlight the actual control. Make the Scrolling and Mosaic parts opt-in, which would also turn them into a real layout choice. No layout choice is offered today.

### 9. Medium: the permission prompt stays light in dark style (new)
![](shots/pm01-maps.png)

It looks like a different system at the moment the user is asked to trust it.

**Fix (tuna-desktop):** make the access portal dialog follow the colour scheme and use the shell's dialog style.

### 10. Low-medium: rough edges adding a Matrix account
![](shots/mx03-badserver.png)

- The Matrix row has [no description and a generic icon](shots/oa01-dark.png). **Known:** ohio#450 (open) adds the description; the icon is defect 2 in the 2026-12-09 journey notes.
- A wrong server shows a raw resolver error. It should say "Couldn't find that server. Check the address and your connection."
- Firefox's [terms screen](shots/mx05-browser.png) interrupts sign-in.
- After success you close the tab yourself and are asked to [save the password](shots/mx07-done.png).

The account itself [was added correctly](shots/mx08-account.png).

**Fix (ohio):** friendlier errors and a provider icon in the GOA/Settings patches; preset Firefox first-run policy.

### 11. Low: leftovers from Bluefin (new)
![](shots/tm01.png)

- The terminal banner sends bug reports and documentation to `projectbluefin.io`.
- Custom shortcuts Ctrl+Alt+Backspace and Super+Shift+Return point to `goose-desktop`, which is not installed.

**Fix (ohio):** override the banner links and remove those shortcuts until the app exists.

### 12. Low: visual polish (new)
- At 1280x800, Initial Setup [runs off the bottom of the screen](shots/is02-largetext.png), more so with Large Text.
- The logo is a fish in setup and the welcome, and an ear of corn on the greeter.
- The welcome's text did not grow with Large Text, although setup, the shell and Settings did ([off](shots/lt03-off.png), [on](shots/lt04-on.png)).
- A search with [no results](shots/ap05-term.png) shows a blank screen.

**Fix:** ohio for window size and one logo; tuna-desktop for welcome text scaling and a "No results" message.

## What works well
- The accessibility menu is available in setup and at the greeter ([setup](shots/is01b-a11y-menu.png), [greeter](shots/gr02-a11y.png)).
- Setup can be driven by keyboard: Enter advances the language page and Shift+Tab reaches Next.
- A wrong password gives a clear [message](shots/gr07c.png).
- Once apps arrive, installing one is quick and asks for no password.
- Dark style and settings search are easy to find.
- Matrix sign-in works from start to finish.

## Not covered
- The ISO installer and its hand-over (audited separately), encryption, Secure Boot, `:testing` (including the new Online Accounts setup page), `ohio-nvidia` and real hardware.
- Wi-Fi selection, Bluetooth, printers, camera, microphone and screen-share prompts.
- Orca, on-screen keyboard, high contrast as a full pass, right-to-left and other languages, HiDPI and multiple monitors.
- Real Google, Microsoft or Nextcloud accounts; the AI agent sign-in; the welcome's Accounts and Agent buttons; finishing every tour step.
- Keyboard-only was tested on setup, the greeter and the welcome, not the whole desktop.
