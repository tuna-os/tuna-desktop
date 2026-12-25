# Runa Tuna: on a real GPU

Everything else about Runa was drawn by Mesa's software Vulkan. `runa/gpu` measures both shells
with a real driver ([#2564](https://github.com/tuna-os/tuna-desktop/issues/2564)).

## Result

2026-12-24, on a Radeon 8060S (integrated, RADV, Mesa 25.2.8), 1920×1080, release builds, at
`7fb732e57`, [one run](https://github.com/tuna-os/tuna-desktop/actions/runs/51589516451). Seconds of
CPU / GPU for the shell, and for the compositor under it, over ten openings and closings of the
overview:

| Shell | Scale | Ready | Memory | Shell, overview | Compositor, overview |
|---|---|---|---|---|---|
| GTK | 1 | 1.63 s | 186 MiB | 0.26 / 0.034 | 0.92 / 0.061 |
| Runa | 1 | 3.52 s | 126 MiB | 0.31 / 0.031 | 0.95 / 0.057 |
| GTK | 2 | 3.17 s | 185 MiB | 0.27 / 0.039 | 0.91 / 0.058 |
| Runa | 2 | 0.96 s | 129 MiB | 0.33 / 0.031 | 1.02 / 0.051 |

Idle, neither shell uses any GPU to speak of, and Runa 0.02 s of CPU in ten seconds. Runa takes less
memory. For the overview it used about a fifth more CPU time than GTK and a little less GPU time, and
the compositor under it 3 to 12 % more. Memory is the process's own share (PSS); what the driver
keeps on the GPU may not be in it.

The machine also does other work, so single numbers move, and the time to start moves most: Runa's
second start here took 0.96 s, GTK's 3.17 s. The first is probably slow because Mesa compiles Rune's
shaders then, see below; in the run before, both of Runa's starts were slow.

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

### Frame times

`report.md` has a second table with them. **There are no GPU numbers for frame times yet:** none of
the runs above recorded them.

Each shell is started once more per scale with `WAYLAND_DEBUG=client`, apart from the measurements
above because tracing costs CPU time. A frame is a `wl_surface.commit` with a new buffer. libwayland
prints it for both shells, also when Mesa's driver does the commit. The overview is opened and closed
ten times, and only frames in the 500 ms after a key press count. Intervals are between two such
frames of one surface after one press, so the pauses between openings are left out. The table has
the number of frames and the median, 95th percentile and worst interval; with fewer than 20
intervals it says "too few". The traces are kept in `DIR`, and a shell whose trace has no frames
fails the run.

These are the times the shell handed frames over, on a headless sway output, not when a physical
display showed them. What the compositor animates by itself isn't in them, and a stall that lasts
beyond the 500 ms is cut off.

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
