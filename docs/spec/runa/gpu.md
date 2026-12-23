# Runa Tuna: on a real GPU

Everything else about Runa was drawn by Mesa's software Vulkan. `runa/gpu` measures both shells
with a real driver ([#2564](https://github.com/tuna-os/tuna-desktop/issues/2564)). **It hasn't run
on a GPU yet:** only the script was tried, with software drawing.

```sh
runa/gpu GTK_BIN_DIR RUNA_BINARY --out DIR      # release builds; fails without a GPU
```

It needs no monitor: the test session's X server is an Xwayland inside a headless sway. At scale 1
and 2 it notes, for each shell, the time to start, memory, the CPU time (and the GPU time, where
the driver tells) while idle and for ten openings of the overview, which driver drew, and
screenshots. `DIR/report.md` has the table.

It doesn't cover frame times on a display, more than one monitor, blur, or AMD and Intel.

## In CI

[`runa-gpu.yml`](../../../.github/workflows/runa-gpu.yml) builds both shells and then does one of two
things.

**On pushes here and pull requests that contain Runa: vgem.** vgem is a graphics device in the kernel with no
hardware behind it, so an ordinary runner can have one. Mesa draws on it with the CPU. `runa/gpu
--check` fails if the compositor didn't use the device, or if more than 2% of a screenshot is
clearly unlike the GTK shell's. It says nothing about speed.

**By hand: speed on a real GPU,** the one in karnataka, through `tuna-os/cluster`'s runner
`tuna-iso-gpu`:

```sh
gh workflow run runa-gpu.yml --ref claude/upbeat-dirac-m6jn8d
```

A script on that machine refuses every job it doesn't know, whatever the workflow says. It has to
admit this workflow first, for a dispatch from `main` or this branch and nothing else. A pull
request's code never runs there.
