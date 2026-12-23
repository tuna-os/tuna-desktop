# Ahead of GNOME: experimental ideas Tuna Desktop could ship first

Status: **proposed**, 2026-12-09. The owner's open questions are in
[Decisions needed](#decisions-needed).

The owner asked which of GNOME's experimental, research and backlog ideas
Tuna Desktop could ship before GNOME does. This document covers that end of
GNOME only. GNOME's mainstream roadmap (release notes, milestones, GNOME 52
gaps), session restore and clipboard history are tracked elsewhere.

The defaults rule applies throughout: Tuna's defaults are GNOME 51's.
Anything GNOME 51 does not do ships **off**, behind a Tuna gsettings key or
as a Tuna extension. Ohio may turn it on in its own dconf
([extensions](../extensions.md), [extension ports](../extension-ports.md)).

Labels: **mockup** (GNOME Design's
[os-mockups](https://gitlab.gnome.org/Teams/Design/os-mockups) only),
**extension** (prototyped as a GNOME Shell extension), **MR** (an open or
draft merge request, with its last activity), **stalled** (no activity for
six months or more), **issue** (a request only).

## Summary

- **Mutter's experimental flags are almost all gone.** VRR, fractional
  framebuffer scaling and Xwayland native scaling left the experimental
  list in mutter 50
  ([!4863](https://gitlab.gnome.org/GNOME/mutter/-/merge_requests/4863),
  [!4877](https://gitlab.gnome.org/GNOME/mutter/-/merge_requests/4877)).
  Mutter 51 removed the `experimental-features` key and moved the last two
  flags into `org.gnome.mutter.experimental`
  ([!4893](https://gitlab.gnome.org/GNOME/mutter/-/merge_requests/4893)).
  There is little to get ahead of there.
- **GNOME's design backlog is large and mostly unbuilt.** Tobias Bernard's
  [GNOME Shell Design Dreams](https://blogs.gnome.org/shell-dev/2026/08/11/gnome-shell-design-dreams/)
  (2026-08-11) lists the backlog and asks for prototypes. Its items include
  a search overlay, editable Quick Settings, notifications in Quick
  Settings, dragging windows between workspaces, Mosaic tiling, a new
  window switcher and a transparent panel.
- **Several items are blocked in GNOME on compositor groundwork.** Tuna's
  compositor already has the pieces: a second layout (scroll mode, with
  springs), edge tiling, a scene colour transform, and the cursor.
- **Tuna is already ahead in some areas**, so they are not proposed again
  here:
  - scrollable tiling (P-WM-07);
  - the dock and blur (P-EX-01, P-EX-02);
  - out-of-process extensions;
  - the colour-management and HDR path (P-DS-03).
- **Top five:**
  1. colour-vision filters;
  2. quarter tiling;
  3. editable Quick Settings;
  4. the search overlay;
  5. shake to find the pointer.

  All are S or M effort, and all ship off.

## Ranked candidates

Effort: S is up to a week, M is 2 to 4 weeks, L is 1 to 2 months and XL is
longer.

| # | Candidate | GNOME status | Tuna today | Effort | Home |
|---|---|---|---|---|---|
| 1 | Colour-vision filters (#1643) | **issue**: [shell#6569](https://gitlab.gnome.org/GNOME/gnome-shell/-/issues/6569), [g-c-c#2416](https://gitlab.gnome.org/GNOME/gnome-control-center/-/issues/2416) | wellbeing grayscale in the scene (`compositor/src/wellbeing_effects.rs`) | S | built-in, off |
| 2 | Quarter (corner) tiling (#1644) | **MR, stalled**: [mutter!2597](https://gitlab.gnome.org/GNOME/mutter/-/merge_requests/2597), no activity since 2024-01 | edge halves (`windows.rs` `TileSide`, `half_of`) | S–M | built-in, off; Ohio on |
| 3 | Editable Quick Settings (#1645) | **MR (draft)**: [shell!4522](https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/4522), 2026-10-29; mockups by Allan Day | fixed GNOME 51 grid, with extension toggles appended | M | built-in, off; Ohio on |
| 4 | Search overlay, filters, Ctrl+Enter (#1646) | **MR**: [shell!4307](https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/4307), missed 51, updated 2026-12-04 | GNOME 51 search; async providers (`providers.rs`) | M | built-in, off; Ohio on |
| 5 | Shake to find the pointer (#1647) | **issue**: [shell#4027](https://gitlab.gnome.org/GNOME/gnome-shell/-/issues/4027), whiteboards#229 | Ctrl locate-pointer ripples (`compositor/src/cursor.rs`) | S | built-in, off; Ohio on |
| 6 | Workspaces per monitor | **MR**: [mutter!5194](https://gitlab.gnome.org/GNOME/mutter/-/merge_requests/5194) and [shell!4557](https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/4557), behind an experimental key | `workspaces-only-on-primary` (P-WM-08) | L | built-in, off |
| 7 | Window switcher redux | **mockup** (2024-09, refreshed 2026-07-29) | GNOME 51 Alt+Tab (P-WM-01) | M | built-in, off |
| 8 | Recorder with microphone and system audio | **MR**: [shell!4343](https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/4343); draft [!4365](https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/4365) | compositor PipeWire screencast | M | built-in, off |
| 9 | Mosaic layout, with transient windows | **mockup** (2023-07, transient windows 2026-12-03) plus the MosaicWM **extension** | scroll mode is a second layout on the same seams | XL | built-in mode, off |
| 10 | Tearing control; VRR with direct scanout | **MR**: [mutter!3797](https://gitlab.gnome.org/GNOME/mutter/-/merge_requests/3797), open since 2024-06 | none; already in #1045 | L | built-in, off |

Why this order:

- **1, 2 and 5** are small, and GNOME has no active code for them.
- **3 and 4** are visible to everyone and M-sized. GNOME's code for them
  is still a draft or unmerged.
- **6, 8 and 10** may land in GNOME 52, so the window to be ahead is short.
- **9** is the biggest chance to get ahead of GNOME, but it is XL and the
  design is not finished.

### Why Tuna can do these first

- **1. Colour-vision filters.** The compositor already applies GNOME's
   grayscale as a linear transform before Night Light. A Daltonize matrix
   is one more 3×3 matrix in the same place. Captures should leave the
   filter out, as they leave out grayscale. Plasma has shipped this since
   6.0.
- **2. Quarter tiling.** Edge tiling is compositor code that already exists.
   Quarters add four sides, corner hit zones and a preview. Dakota turns
   Tiling Shell on by default, so Ohio users lose quarters today
   ([extension ports](../extension-ports.md)).
- **3. Editable Quick Settings.** Every toggle is either a built-in or a
   declarative extension row with a stable id. The editor reorders known
   items, which GNOME's version cannot do for JavaScript-injected toggles.
   The stored format is an ordered list of ids plus a hidden set. Use
   !4522's key names if they settle.
- **4. Search overlay.** It is shell-side only. The providers are already
   asynchronous and cancellable, and Tuna's overview responds faster than
   GNOME's (see the [roadmap](../roadmap.md) performance section). If
   !4307 merges for GNOME 52, this becomes parity work, so keep it behind
   one key.
- **5. Shake to find the pointer.** The compositor draws the cursor and
   already has locate-pointer. Detection is a filter on pointer motion
   that runs off the frame path. It is disabled while the pointer is
   locked or confined, as games need.
- **6. Workspaces per monitor.** Workspace state belongs to the compositor.
   Scroll mode needs per-output strips anyway (P-WM-07 deviation).
- **9. Mosaic.** GNOME's post says Mosaic needs compositor support. Tuna's
   compositor is the layout authority and already runs scroll mode's
   springs, min/max clamping and drawn-position animation. The
   WindowManager split (#649) should come first.

Mockups are in os-mockups, under `mosaic/`, `system-status/quick-settings/`,
`search/`, `window-switcher/` and `run-dialog/`.

## Other candidates

| Candidate | GNOME status | Effort | Home |
|---|---|---|---|
| Drag windows onto large workspace targets | mockup; spatial-overview extension | M | built-in, off |
| Notifications in Quick Settings; slimmer calendar | mockup | M | built-in, off |
| Transparent top bar | draft [shell!2961](https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/2961), open since 2023 | S | built-in, off; Ohio with blur |
| Run dialog with Run in Terminal and recent commands | mockup, 2026-09-11 | S | built-in, off |
| Notification contextual actions (copy a code), sensitive content | MR [shell!4464](https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/4464) | S | built-in, off |
| Do Not Disturb schedule and snooze | designs per [g-c-c#2200](https://gitlab.gnome.org/GNOME/gnome-control-center/-/issues/2200) | S–M | extension or built-in, off |
| Switch what a running screencast shows (niri's dynamic cast target; [ADR 0021](../adr/0021-dynamic-screencast-target.md)) | none | M | declined for now |
| Local semantic search provider | prototype ([LAS 2026 talk](https://conf.linuxappsummit.org/event/9/contributions/231/)) | L | Tuna extension only; Ohio off |
| Mobile and adaptive shell | mockups; mobile MRs closed 2026-07-06 | XL | not now |
| Newton accessibility stack | STF prototype; no public update since 2024 | — | watch |

## Second batch (2026-12-10)

These come from GNOME's open merge requests and design mockups as of
2026-12-10. Nothing here has merged for GNOME 52. Each feature is
user-visible, fits Tuna's compositor and GTK shell, and needs no
unmerged GTK. All ship off.

| # | Candidate | GNOME status | Tuna today | Effort | Key (Tuna, default false) |
|---|---|---|---|---|---|
| 11 | Automatic Screen Brightness switch in Quick Settings (#1723, PR #1729) | **MR**: [shell!4461](https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/4461), "Needs Design", 2026-11-23 | slider only; gsd-power already has `ambient-enabled` | S | `org.tuna.shell.quick-settings auto-brightness` |
| 12 | Battery gauge indicator (#1724) | **mockup**: os-mockups `battery-status/`, restyled 2026-07-29 | Adwaita battery icons (`services.rs` `battery_icon`) | S | `org.tuna.shell.panel battery-gauge` |
| 13 | Hide a window from screen sharing (#1725) | **MR**: [mutter!5466](https://gitlab.gnome.org/GNOME/mutter/-/merge_requests/5466), 2026-12-06; [shell!4543](https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/4543), 2026-11-18 | compositor draws every capture | M | `org.tuna.shell.privacy capture-exclusion` |
| 14 | Bump at the first and last workspace (#1726) | **MR, stalled**: [shell!2537](https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/2537), [shell!2539](https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/2539), open since 2022 | compositor workspace slide and springs | S–M | `org.tuna.shell.workspaces edge-feedback` |
| 15 | Zoom the magnifier by scrolling (#1727) | **MR**: [shell!4353](https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/4353), 2026-11-23 | magnifier (`crates/magnifier`) | S–M | `org.tuna.shell.magnifier scroll-zoom` |

Notes:

- **11** is the smallest, so it was built first (#1729).
  - The switch writes gsd-power's own key, and the menu shows only with
    a light sensor.
  - A nested proof drives it against the mock iio-sensor-proxy.
- **13** is built: `org.tuna.shell.privacy capture-exclusion`, with a
  window-menu action (control 0.100).
  - Upstream has no app-facing protocol yet, so Tuna offers it as a
    user choice in the window menu.
  - The nested proof `scripts/tuna-capture-exclusion-proof` checks streams,
    screenshots and the screenshot UI.
- **14** is built: `org.tuna.shell.workspaces edge-feedback`. A key step
  with nowhere to go bumps the strip 0.04 workspace and a swipe stretches
  at most 0.12; neither moves with animations off or Reduced Motion.
  Keys the shell owns (Ctrl+Alt+arrows, Super+Page_Up/Down) report their
  edge to the compositor with `WorkspaceEdge` (control 0.84). The nested
  proof `G-WS-EDGE-STRETCH` saves the resisted swipe offset in
  `workspace-edge-stretch.json`, then separately asserts that the released
  swipe returns to the first workspace; it also proves edge-feedback off
  holds at the edge.
- **12**: the mockup's low-battery pop-ups stay with gsd-power. Only the
  indicator is in scope.

Considered and left out:

| Candidate | Why |
|---|---|
| Click lock (mutter!5424, draft) | needs libinput!1540, not yet released |
| Adaptive app grid for small screens (shell!4495) | a layout tune, not a feature to be first with |
| Double-click Activities for the app grid (shell!4399) | very small and not clearly wanted; revisit if it merges |
| Bedtime limits (shell!4140) | needs settings still in review (gsettings-desktop-schemas!123) |
| Vertical halves on portrait monitors (mutter!5123) | close to quarter tiling (#1644) |
| Preferred window widths (mutter!5520) | part of Mosaic (#1720) |

Not checked: GUADEC 2026 talks and the GNOME 52 discourse planning
threads.

### Mosaic (item 9) after the first evaluation

The nested evaluation of 2026-12-10 is in a #1685 comment. The
recommendation is to **keep Mosaic as an experiment and grow it**, and
not to offer it in Ohio yet.

- The layout is valid in every case tried.
- Fixes landed on #1689:
  - a large window no longer pushes newer ones into overflow;
  - dialogs move with their parent;
  - drags and resizes are waited out;
  - windows on other outputs are left alone.
- The gaps are filed, in priority order:
  1. shrink toward the minimum before overflowing (#1720);
  2. stash overflowing windows, and no churn on maximize (#1722);
  3. try other window orders (#1721).

## Policy notes

- **AI.** GNOME has no project-wide policy.
  [extensions.gnome.org bans AI-generated extensions](https://blogs.gnome.org/jrahmatzadeh/2025/12/06/ai-and-gnome-shell-extensions/),
  and several GNOME apps refuse LLM contributions. Any local-AI feature is
  an opt-in Tuna extension and never part of Tuna's defaults. Anything sent
  upstream must follow the receiving project's policy.
- **Experimental keys.** On GNOME 51, an image override of
  `org.gnome.mutter experimental-features` does nothing. Tuna reads
  `org.gnome.mutter.experimental` only where it implements the feature.
- **Upstream.** Every item follows a GNOME design or issue. Findings,
  Mosaic and the switcher especially, go back to the design tracker, as
  the Design Dreams post asks.

## Decisions needed

- **1. Ohio defaults.** Should Ohio turn on quarter tiling, editable Quick
   Settings, the search overlay and shake to find?
   - Recommended: yes to quarter tiling, editable Quick Settings and shake
     to find.
   - Turn on the search overlay once !4307's fate in GNOME 52 is known.
- **2. Where the colour-filter setting lives.** GNOME Settings has no page
   for it. Options:
   - only Tuna's Accessibility menu;
   - also a gnome-control-center patch in Ohio.
- **3. Key names.** For features with open MRs (!4522, !4307, !5194), use
   GNOME's gsettings names (recommended) so user choices carry over if
   GNOME merges them.
- **4. Mosaic.** Start it as an experiment now, or after the WindowManager
   split (#649)?
- **5. Local AI search.** Is it acceptable at all, even as an opt-in Tuna
   extension?
- **6. Second batch defaults.** Should Ohio turn on items 11 to 15?
   - Recommended:
     - yes to 11 (automatic brightness), 14 (workspace bump) and 15
       (magnifier scroll zoom);
     - 12 (battery gauge) once the drawn gauge has been reviewed
       against the mockup;
     - 13 (capture exclusion) off, because it only affects windows a
       user marks.
