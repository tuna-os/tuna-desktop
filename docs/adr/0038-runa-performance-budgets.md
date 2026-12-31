# ADR 0038: Runa's performance budgets

- Status: Decided
- Decision date: 2026-12-31
- Owner: project (James)
- Related issues: #315 regression gate, #503 CPU below GNOME

## Context

Runa has been the default shell since [0027](0027-rune-shell.md), but the budgets of [0009](0009-performance-regression-budgets.md) were measured with the GTK shell, which is deprecated. Two runs of the paired lane measured Runa on one trusted main package, three stock pairs each: [52905272022](https://github.com/tuna-os/tuna-desktop/actions/runs/52905272022) and [52905620405](https://github.com/tuna-os/tuna-desktop/actions/runs/52905620405). Runa passed every enforced GTK budget in both.

## Decision

The budgets in `docs/perf/budgets.json` are Runa's. Each ratio is the worse of the two runs' medians plus the 15% margin, never below 1.0, so CPU is held to GNOME's level except where Runa measured close to it (overview desktop CPU 1.08, idle total p95 1.15). Overview response p50 is 1.13 and frame pacing p95 1.15. The frame pacing p95 ratio is looser than the GTK shell's 1.0: Runa measured 1.0, and the margin is what [0009](0009-performance-regression-budgets.md) gives a first budget. Absolute ceilings are unchanged. Memory stays unenforced.

The nightly run of `performance-baseline.yml` measures Runa and enforces these budgets. The GTK shell is no longer measured nightly; a dispatch with `runa=false` measures it and only reports.

The rest of [0009](0009-performance-regression-budgets.md) stands, including the ratchet.

## Alternatives

- **Keep the GTK shell's ratios as Runa's.** Rejected: up to 3.25 times GNOME, far above what Runa measured, so a regression would pass.
- **Report only for a week, then decide.** Rejected: the two runs agreed closely.

## Consequences

Two runs on one package and one host CPU model are a small sample, so a night may fail on noise; a budget that does gets loosened by a new ADR citing the runs. Desktop memory (compositor plus shell) was 1.48 to 1.52 times GNOME's and only warns. Runa's idle wakeups have no budget yet.
