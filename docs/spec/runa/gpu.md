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

[`runa-gpu.yml`](../../../.github/workflows/runa-gpu.yml) builds on an ordinary runner and measures
on an AWS machine from RunsOn. Before its first run:

1. **The workflow has to be on `main`** ([#2624](https://github.com/tuna-os/tuna-desktop/pull/2624)). GitHub starts by hand only workflows that are there.
   `tuna-os/ci`'s decision 0004 allows no other way for a branch to use AWS. After that,
   `gh workflow run runa-gpu.yml --ref claude/upbeat-dirac-m6jn8d` tests this branch. Run
   `gh actions-lock` with it, for `actions.lock`.
2. **`tuna-os/ci` needs a pool with a GPU,** in `runs-on.yml`
   ([tuna-os/ci#161](https://github.com/tuna-os/ci/pull/161)):

   ```yaml
   # One NVIDIA GPU, for desktop tests (tuna-desktop's runa-gpu.yml).
   gpu-amd64:
     family: ["g4dn", "g5", "g6"]
     cpu: [4]
     image: ubuntu24-gpu-x64
     volume: 100gb:gp3
     spot: price-capacity-optimized
     retry: when-interrupted
   ```

   Its spend guard wants a price for each pool too (`RATES` in `aws-spend-guard.py`).
3. **RunsOn's GitHub app has to be installed on `tuna-desktop`.**
4. **The AWS account needs a quota for GPU machines** in us-east-2: at least 4 vCPUs of "All G and
   VT Spot Instance Requests", which is apart from the one for ordinary machines.
