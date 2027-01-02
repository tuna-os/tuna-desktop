# Runa Tuna: on a real GPU

Everything else about Runa was drawn by Mesa's software Vulkan. `runa/gpu` measures both shells,
and GNOME Shell, with a real driver ([#2564](https://github.com/tuna-os/tuna-desktop/issues/2564)).

## Result

2026-12-30, on a Radeon 8060S (integrated, RADV), 1920×1080, release builds, at `90cf84647`,
[one run](https://github.com/tuna-os/tuna-desktop/actions/runs/52775091331). Seconds of CPU / GPU over ten
openings and closings of the overview, and what the top bar did after each press of Super (medians, and the
longest pause of all in brackets):

| Shell | Scale | Ready | Memory | Shell, overview | Compositor, overview | Opening: bar's frames | Longest pause | Closing: longest pause |
|---|---|---|---|---|---|---|---|---|
| GTK | 1 | 1.16 s | 187 MiB | 0.22 / 0.027 | 0.81 / 0.055 | 16 | 18 (33) ms | 18 (33) ms |
| Runa | 1 | 1.06 s | 99 MiB | 0.41 / 0.042 | 0.96 / 0.045 | 7 | 154 (180) ms | 19 (33) ms |
| GTK | 2 | 0.86 s | 188 MiB | 0.25 / 0.033 | 0.93 / 0.050 | 16 | 22 (600) ms | 19 (22) ms |
| Runa | 2 | 1.47 s | 98 MiB | 0.40 / 0.045 | 0.87 / 0.049 | 7 | 155 (185) ms | 20 (76) ms |

**In this session in a window, Runa is not as smooth as the GTK shell.** Its bar still stands still for about 154 ms when the overview
opens, in each of five measurements of that run. Most of that is probably because the session runs in a window: on a
virtual display the two shells are about even ([more](#the-bar-stood-still-while-the-overview-opened)). Closing is as smooth. Its shell takes 1.6 to 1.9 times
GTK's CPU time and about half its memory. The 600 ms is one press of ten after which GTK's bar drew at most one frame.

### Against GNOME Shell

The same run, the same ten openings and closings, at scale 1. CPU / GPU time and memory are those of shell and
compositor together, as GNOME has both in one process:

| Desktop | Idle, 10 s | Overview | Memory |
|---|---|---|---|
| GTK | 0.60 / 0.00 | 1.03 / 0.08 | 332 MiB |
| Runa | 0.60 / 0.00 | 1.37 / 0.09 | 231 MiB |
| GNOME Shell 46 | 0.04 / 0.00 | 0.42 / 0.06 | 243 MiB |

**GNOME takes less CPU time than either shell here:** a third of Runa's for the overview. Runa takes a little less
memory than GNOME. Three things limit the comparison:

- GNOME draws to a virtual monitor, and Tuna Desktop in a window of an X server, which it also has to talk to.
  How much of its CPU time that is, idle above all, was not measured. The X server's own isn't counted.
- **Smoothness can't be compared.** Nothing holds GNOME's virtual monitor to 60 Hz: its 17 frames of an opening came
  within about 60 ms, so the times between them say nothing. It draws about as many frames per opening as the GTK
  shell's bar, 16, so the CPU time is for about the same work.
- The runner has GNOME Shell 46, not 51, the version that Tuna Desktop is held to.

### The first runs

2026-12-25, on a Radeon 8060S (integrated, RADV), 1920×1080, release builds, at `2ec6e0240`,
[one run](https://github.com/tuna-os/tuna-desktop/actions/runs/51791245116). Seconds of CPU / GPU for the shell, and for the compositor under it,
over ten openings and closings of the overview:

| Shell | Scale | Ready | Memory | Shell, overview | Compositor, overview |
|---|---|---|---|---|---|
| GTK | 1 | 0.86 s | 187 MiB | 0.24 / 0.030 | 0.92 / 0.050 |
| Runa | 1 | 0.86 s | 146 MiB | 0.36 / 0.036 | 0.99 / 0.049 |
| GTK | 2 | 0.86 s | 188 MiB | 0.24 / 0.031 | 0.86 / 0.051 |
| Runa | 2 | 0.86 s | 145 MiB | 0.37 / 0.038 | 1.10 / 0.049 |

Idle, neither shell uses CPU or GPU to speak of. Runa takes about a fifth less memory. For the
overview it uses about half as much CPU time again as GTK, a little more GPU time, and the compositor
under it 8 to 28 % more CPU time. Memory is the process's own share (PSS); what the driver keeps on
the GPU may not be in it. The machine also does other work, so single numbers move, and the time to
start moves most.

### Frame times

The time from one frame of the shell to the next while the overview opens and closes. The display
has 60 Hz, so 16.7 ms is a frame in every refresh. Late is over 25 ms, when one was missed.

| Shell | Scale | Median | 95th percentile | Late |
|---|---|---|---|---|
| GTK | 1 | 16.5 ms | 18.3 ms | 0.6 % |
| Runa | 1 | 16.7 ms | 26.6 ms | 6.7 % |
| GTK | 2 | 16.4 ms | 18.1 ms | 0.6 % |
| Runa | 2 | 16.7 ms | 24.2 ms | 4.4 % |

Two changes in the compositor got it there:

| Late frames | GTK, scale 1 | Runa, scale 1 | GTK, scale 2 | Runa, scale 2 |
|---|---|---|---|---|
| [Before](https://github.com/tuna-os/tuna-desktop/actions/runs/51769449454) | about 5 % | 48 % | about 5 % | 38 % |
| [The GPU's work on a frame is waited for](https://github.com/tuna-os/tuna-desktop/actions/runs/51782613336) | 5.5 % | 16.9 % | 4.5 % | 27.6 % |
| [The shell answers before the next frame](https://github.com/tuna-os/tuna-desktop/actions/runs/51791245116) | 0.6 % | 6.7 % | 0.6 % | 4.4 % |

- **A frame was held until the GPU was done with it** (explicit sync), and the compositor drew its own
  next one without it. It now waits for the shell's, which takes 0.2 to 0.8 ms, and 4 ms at most.
- **The compositor often began its next frame before the shell had answered.** Runa needs about a
  millisecond for that. Its surfaces now get a quarter of a refresh
  (`crates/compositor/src/shell_turn.rs`), which helps GTK too.

What is still late is probably mostly frames that took Runa 3 ms or more, as when a surface opens.
A [run of 2026-12-30](https://github.com/tuna-os/tuna-desktop/actions/runs/52664472793) at scale 1 had 1.7 %
late for GTK and 6.5 % for Runa, but [these shares leave out the longest pauses](#the-bar-stood-still-while-the-overview-opened).

### Before and after

CPU time of the shell for the same ten overviews, before the changes below and after them:

| Run | GTK, scale 1 | Runa, scale 1 | GTK, scale 2 | Runa, scale 2 |
|---|---|---|---|---|
| [Before](https://github.com/tuna-os/tuna-desktop/actions/runs/51488307586) | 0.22 s | 0.55 s | 0.26 s | 0.60 s |
| [After, busy machine](https://github.com/tuna-os/tuna-desktop/actions/runs/51496239720) | 0.27 s | 0.57 s | 0.30 s | 0.51 s |
| [After](https://github.com/tuna-os/tuna-desktop/actions/runs/51500518627) | 0.25 s | 0.47 s | 0.25 s | 0.51 s |
| [Bar's fade shorter](https://github.com/tuna-os/tuna-desktop/actions/runs/51538417875) | 0.36 s | 0.44 s | 0.31 s | 0.39 s |
| [All areas, with the calendar](https://github.com/tuna-os/tuna-desktop/actions/runs/51589516451) | 0.26 s | 0.31 s | 0.27 s | 0.33 s |

GTK did not change between these runs, so its column shows the noise. Runa went from 2.3 to 2.5 times
GTK's CPU time to about 2 times, and then to about 1.2 times
in the last two runs, also with everything the calendar added.

### What made it slower

Found with software rendering, five openings and closings of the overview:

- **The top bar was drawn far too often.** Its colours changed over Rune's usual 0.5 s, where GNOME
  takes 0.25 s. That was most of the bar's frames: 552 frames with 1.24 s of CPU time became 463
  with 0.87 s.
- **It was still drawn after its fade was over.** Rune changes colours with springs. That one ran for
  about 390 ms, and nothing changed on screen in the last 200. The bar's black and the light of an
  open button now fade on their own, with a timed curve that ends after GNOME's 250 ms: 1494 ms of
  CPU time became 737 for ten openings and closings (medians of five runs; GTK 380).
- **Nothing is redrawn for news that changes nothing.** The session was published again for every
  message of the compositor. Now it is compared first, and new window previews reach only the
  previews.
- **Later starts are quick, the first isn't.** Mesa compiles Rune's shaders once and keeps them:
  2.1 s to the first top bar without its cache, 0.9 s with it, against 0.7 s for GTK.

### The bar stood still while the overview opened

Runa makes the search field and the dash anew for each opening. Before such a surface has shown
anything, Mesa asks the compositor for its globals again for each question that Rune has about it,
44 round trips for the two, on the thread that also draws the bar. The bar's fade stands still meanwhile.
`optional/rune-wayland-surface-facts.patch` in rune-adwaita shares the answers, which leaves 4,
and `runa/setup` now applies it.

2026-12-30, software rendering, 1280×720, with a compositor held to 60 Hz, eight openings and
closings. Medians per press of Super, and the longest pause of all in brackets:

| Shell | Opening: bar's frames | Longest pause | Closing: bar's frames | Longest pause |
|---|---|---|---|---|
| GTK | 16 | 24 (29) ms | 17 | 17 (20) ms |
| Runa before | 2 | 303 (310) ms | 16.5 | 18 (37) ms |
| Runa after | 11 | 87 (102) ms | 16 | 18 (35) ms |

The search field and the dash were first drawn 52 ms after the press instead of 291 ms.

- **"Late" could not see this.** It leaves out every gap over 250 ms, as the end of a motion. The
  bar's freeze was longer than that, so it was not counted, and a pause of 87 ms is. In the same runs the
  share of late frames rose, from 8 to 9 % to 16 %. The patch had been left out because of that share and of
  its CPU time. `runa/gpu` now also tells the longest pause after each press.
- **It costs CPU time,** as the bar now draws the frames that it had skipped: 0.69 s instead of 0.56 to
  0.58 for ten openings and closings, in the same session.
- **On the real GPU it helped less.** There the bar now stands still for about 154 ms and draws 7 frames of an
  opening. The pause before was not measured, but it was probably longer than 250 ms:
  [the run before](https://github.com/tuna-os/tuna-desktop/actions/runs/52664472793) had 199 frames in all where
  there are 259 now, and only 2 gaps of 50 to 250 ms, where there are 21 now. The share of late frames rose there as
  well, from 6.5 to 16.2 %.
- **What is left probably comes mostly from the window that the session runs in.** Four times per opening Runa still waits for an answer
  of the compositor. In a window the compositor waits for the X server in each frame, for 11 to 15 ms in the
  GPU run's trace, and answers nobody meanwhile. On a display it doesn't:

| Software rendering, medians per opening | Runa waits for the compositor | Runa's longest pause | GTK's |
|---|---|---|---|
| In a window, held to 60 Hz | 56 ms | 87 ms | 24 ms |
| [On vkms, the kernel's virtual display](https://github.com/tuna-os/tuna-desktop/actions/runs/52801497168) | 1.9 ms | 36 ms | 33 ms |

  On vkms both bars draw 9 frames of an opening and of a closing, one in every other refresh, as the CPU draws all of
  it. A pause shorter than 33 ms would not show there. The longest of all were 97 ms for Runa and 149 ms for GTK.
  **So the 154 ms of the real GPU are probably not what a person sees.** A real GPU with a display of its own was
  not measured: the runner has none.
- **Another lead for the CPU time:** Runa makes its hosts for eight monitors at the start, about 75, and Rune goes
  through all of them on every turn. With one monitor's, the same overviews took about 10 % less, in
  runs that differ by nearly as much among themselves. Not done.

### Scrolling the date menu

2026-12-28, Radeon 8060S, 60 Hz, release builds at `edec2d8d3`, `runa/menu-frames` with twenty
messages, some in groups and some with a picture. The wheel turns the list twelve notches down
and up, 40 ms apart, four times. Three runs of each shell, taken in turn on the same eight cores;
the frames are the menu's own:

| Shell | Frames | Median | 95th percentile | Late | CPU time of the shell |
|---|---|---|---|---|---|
| Runa before | 49 | 40.9–41.5 ms | 97.5–98.1 ms | 96–98 % | 0.59–0.66 s |
| Runa after | 136 | 17.7–17.8 ms | 68–87 ms | 26–27 % | 0.36–0.39 s |
| GTK | 195–201 | 16.8–17.1 ms | 51 ms | 36–39 % | 0.89–1.26 s |

Before, the list moved once per notch, 120 points in one frame, and a touchpad's fling stopped
when the fingers lifted. Three things made it so:

- **A menu had no glide and no momentum.** Rune's popups turn wheel glide off and get no
  synthesized touchpad momentum, which Rune's windows have on Linux. `rune-popup-scroll.patch` in
  rune-adwaita gives them both.
- **Each frame of a scroll ran the menu's view again.** A message's text reports its height from
  `on_layout`, which a scroll calls every frame. It now changes state only for a new height.
- **The bar drew with the menu, and the menu then drew every other refresh.** Each event of a popup
  woke the top bar with an update, which drew the bar again; the bar then waited for its own frame
  callback before it polled the popup again. The same patch has the wake ask for a poll that is due
  at once, which draws nothing.

What is still late is mostly the pause between the end of one glide and the next notch. In this
session in a window GTK, too, misses a third of its refreshes. Its X server has no touchpad, so the
coasting is checked by the patch's tests only.

## Running it

```sh
runa/gpu GTK_BIN_DIR RUNA_BINARY --gnome --out DIR  # release builds; fails without a GPU
runa/menu-frames BIN_DIR                        # the date menu's frames while its list scrolls
```

It needs no monitor: the test session's X server is an Xwayland inside a headless sway. At scale 1
and 2 it notes, for each shell, the time to start, memory, the CPU time (and the GPU time, where
the driver tells) while idle and for ten openings of the overview, which driver drew, and
screenshots. `DIR/report.md` has the table. With `--gnome` it measures the installed GNOME Shell as
well, at scale 1, headless and on buses of its own, and then once more with `reduced-motion` on `reduce` (report only, unmeasured in software or without the key). `scripts/lib/runa-gpu-tests.py` tests how it reads the logs.

The frame times are those of a session in a window, whose compositor waits for the X server. On a
monitor of its own it waits for the page flip instead, which wasn't measured. More than one monitor,
blur, NVIDIA and Intel aren't covered either.

## In CI

[`runa-gpu.yml`](../../../.github/workflows/runa-gpu.yml) builds both shells and then does one of two
things.

**On pushes here and merge groups that contain Runa: a virtual card.** `runa/card` runs the
compositor on vkms, a graphics card with a display that exists only in the kernel, so an ordinary
runner can have one. It opens the overview and the quick settings, reads the pictures back from the
card and fails if more than 2% of one is clearly unlike the GTK shell's, or if Runa redraws while
nothing happens. It also prints how long each shell's top bar pauses as the overview opens, and how long the shell waits
for the compositor. A dispatch from a branch runs only this one, on an ordinary runner.

It can't test how Runa hands frames over on a GPU. Mesa's Vulkan driver for the CPU always gives
windows to the compositor in ordinary memory (`sw_device` in its `lvp_wsi.c`), on vgem as well: that
was tried first. Only a run on a real GPU covers it.

Next to it, `runa/fallback`, `settings`, `accessible`, `prompts` and `locks` run in sessions without a
display.

**By hand: speed on a real GPU,** the one in karnataka, through `tuna-os/cluster`'s runner
`tuna-iso-gpu`:

```sh
gh workflow run runa-gpu.yml --ref main
```

A script on that machine refuses every job it doesn't know, whatever the workflow says. It admits
this workflow for a dispatch from `main` or Runa's branch `claude/upbeat-dirac-m6jn8d` and nothing else
([tuna-os/cluster#122](https://github.com/tuna-os/cluster/pull/122)). A pull request's code never
runs there.
