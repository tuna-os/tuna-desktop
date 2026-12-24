# Runa Tuna: on a real GPU

Everything else about Runa was drawn by Mesa's software Vulkan. `runa/gpu` measures both shells
with a real driver ([#2564](https://github.com/tuna-os/tuna-desktop/issues/2564)).

## Result

2026-12-24, on a Radeon 8060S (integrated, RADV, Mesa 25.2.8), 1920×1080, release builds,
[one run](https://github.com/tuna-os/tuna-desktop/actions/runs/51500518627). Seconds of CPU / GPU for
the shell, and for the compositor under it, over ten openings and closings of the overview:

| Shell | Scale | Ready | Memory | Shell, overview | Compositor, overview |
|---|---|---|---|---|---|
| GTK | 1 | 1.21 s | 186 MiB | 0.25 / 0.026 | 0.80 / 0.062 |
| Runa | 1 | 1.66 s | 118 MiB | 0.47 / 0.052 | 1.04 / 0.060 |
| GTK | 2 | 2.59 s | 186 MiB | 0.25 / 0.033 | 0.83 / 0.049 |
| Runa | 2 | 1.52 s | 109 MiB | 0.51 / 0.051 | 1.22 / 0.065 |

Idle, neither shell uses any CPU or GPU. Runa takes less memory and works about twice as much for
the overview. Memory is the process's own share (PSS); what the driver keeps on the GPU may not be
in it.

The machine also does other work, so single numbers move. The time to start moves most: between
1.0 and 5.0 s for GTK and 1.4 and 2.5 s for Runa over three runs, so it says little here.

### Before and after

CPU time of the shell for the same ten overviews, before the changes below and after them:

| Run | GTK, scale 1 | Runa, scale 1 | GTK, scale 2 | Runa, scale 2 |
|---|---|---|---|---|
| [Before](https://github.com/tuna-os/tuna-desktop/actions/runs/51488307586) | 0.22 s | 0.55 s | 0.26 s | 0.60 s |
| [After, busy machine](https://github.com/tuna-os/tuna-desktop/actions/runs/51496239720) | 0.27 s | 0.57 s | 0.30 s | 0.51 s |
| [After](https://github.com/tuna-os/tuna-desktop/actions/runs/51500518627) | 0.25 s | 0.47 s | 0.25 s | 0.51 s |

GTK did not change between these runs, so its column shows the noise. Between the first and the
last, Runa takes 15% less; it went from 2.3 to 2.5 times GTK's CPU time to about 2 times.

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
- **Not fixed: a surface that opens holds up the bar.** Before a surface has shown anything, Mesa
  asks the compositor for its globals again for each question Rune has about it, about 22 times for
  the search field and the dash. The bar's fade stands still meanwhile when the compositor is busy.
  `optional/rune-wayland-surface-facts.patch` in rune-adwaita asks once. Runa doesn't use it, as the frames
  that are no longer lost cost CPU time: 972 ms instead of 737.

## Running it

```sh
runa/gpu GTK_BIN_DIR RUNA_BINARY --out DIR      # release builds; fails without a GPU
```

It needs no monitor: the test session's X server is an Xwayland inside a headless sway. At scale 1
and 2 it notes, for each shell, the time to start, memory, the CPU time (and the GPU time, where
the driver tells) while idle and for ten openings of the overview, which driver drew, and
screenshots. `DIR/report.md` has the table.

It doesn't cover frame times on a display, more than one monitor, blur, or NVIDIA and Intel.

## In CI

[`runa-gpu.yml`](../../../.github/workflows/runa-gpu.yml) builds both shells and then does one of two
things.

**On pushes here and pull requests that contain Runa: a virtual card.** `runa/card` runs the
compositor on vkms, a graphics card with a display that exists only in the kernel, so an ordinary
runner can have one. It opens the overview and the quick settings, reads the pictures back from the
card and fails if more than 2% of one is clearly unlike the GTK shell's, or if Runa redraws while
nothing happens.

It can't test how Runa hands frames over on a GPU. Mesa's Vulkan driver for the CPU always gives
windows to the compositor in ordinary memory (`sw_device` in its `lvp_wsi.c`), on vgem as well: that
was tried first. Only a run on a real GPU covers it.

Next to it, `runa/fallback`, `settings`, `accessible`, `prompts` and `locks` run in sessions without a
display.

**By hand: speed on a real GPU,** the one in karnataka, through `tuna-os/cluster`'s runner
`tuna-iso-gpu`:

```sh
gh workflow run runa-gpu.yml --ref claude/upbeat-dirac-m6jn8d
```

A script on that machine refuses every job it doesn't know, whatever the workflow says. It admits
this workflow for a dispatch from `main` or this branch and nothing else
([tuna-os/cluster#122](https://github.com/tuna-os/cluster/pull/122)). A pull request's code never
runs there.
