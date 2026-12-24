# Runa Tuna: on a real GPU

Everything else about Runa was drawn by Mesa's software Vulkan. `runa/gpu` measures both shells
with a real driver ([#2564](https://github.com/tuna-os/tuna-desktop/issues/2564)).

## Result

2026-12-24, on a Radeon 8060S (integrated, RADV, Mesa 25.2.8), 1920×1080, release builds,
[one run](https://github.com/tuna-os/tuna-desktop/actions/runs/51488307586). Seconds of CPU / GPU for
the shell, and for the compositor under it, over ten openings and closings of the overview:

| Shell | Scale | Ready | Memory | Shell, overview | Compositor, overview |
|---|---|---|---|---|---|
| GTK | 1 | 0.96 s | 187 MiB | 0.22 / 0.027 | 0.75 / 0.059 |
| Runa | 1 | 1.61 s | 108 MiB | 0.55 / 0.060 | 1.13 / 0.069 |
| GTK | 2 | 0.96 s | 187 MiB | 0.26 / 0.033 | 0.90 / 0.052 |
| Runa | 2 | 1.36 s | 118 MiB | 0.60 / 0.058 | 1.24 / 0.070 |

Idle, neither shell uses any CPU or GPU. Runa takes less memory, starts later and works about twice
as much for the overview. Memory is the process's own share (PSS); what the driver keeps on the GPU
may not be in it.

### What made it slower

Found with software rendering, five openings and closings of the overview:

- **The top bar was drawn far too often.** Its colours changed over Rune's usual 0.5 s, where GNOME
  takes 0.25 s. That was most of the bar's frames: 552 frames with 1.24 s of CPU time became 463
  with 0.87 s.
- **Nothing is redrawn for news that changes nothing.** The session was published again for every
  message of the compositor. Now it is compared first, and new window previews reach only the
  previews.
- **Later starts are quick, the first isn't.** Mesa compiles Rune's shaders once and keeps them:
  2.1 s to the first top bar without its cache, 0.9 s with it, against 0.7 s for GTK.

The table above is from before the first two.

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
