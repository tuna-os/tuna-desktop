#!/usr/bin/env python3
"""Check Tuna against the 1.5x parity budget of issue #1542.

    bench_parity.py BENCH_DIR

Per metric, the median over runs of Ohio Tuna is divided by the median of the
Dakota GNOME (default extensions) runs. Prints a plain-text table, so the
result is readable from a job log. Exit 0 within budget, 1 over budget,
2 when a variant or metric is missing.
"""
import importlib.util
import sys
from pathlib import Path

BUDGET = 1.5
GNOME, GNOME_NOEXT, TUNA = "dakota", "dakota-noext", "ohio"
METRICS = (
    ("idle CPU-s", ("phase:idle1", "desktop", "cpu_s")),
    ("idle wakeups/s", ("phase:idle1", "desktop", "wakeups_per_s")),
    ("overview CPU-s", ("phase:overview", "desktop", "cpu_s")),
    ("app grid CPU-s", ("phase:appgrid", "desktop", "cpu_s")),
)
FLIPS = ("phase:overview", "workload", "flips_per_transition_median")


def _report():
    spec = importlib.util.spec_from_file_location("bench_report", Path(__file__).with_name("bench_report.py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def median(br, runs, variant, path):
    st = br.stat(br.get(s, path) for s in runs.get(variant, []))
    return None if st is None else st["median"]


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    if len(argv) != 1:
        print("usage: bench_parity.py BENCH_DIR", file=sys.stderr)
        return 2
    br = _report()
    runs, _bad = br.load(argv[0])
    missing = [v for v in (GNOME, TUNA) if not runs.get(v)]
    if missing:
        print(f"parity: no complete runs for variant(s): {', '.join(missing)}", file=sys.stderr)
        return 2
    lines = [f"{'metric':<16}{'GNOME':>10}{'GNOME-noext':>13}{'Tuna':>10}{'Tuna/GNOME':>12}"]
    over, absent = [], []
    for name, path in METRICS:
        g, n, t = (median(br, runs, v, path) for v in (GNOME, GNOME_NOEXT, TUNA))
        if g is None or t is None:
            absent.append(name)
            continue
        ratio = t / g if g > 0 else (1.0 if t == 0 else float("inf"))
        if ratio > BUDGET:
            over.append(name)
        lines.append(f"{name:<16}{g:>10.2f}{'n/a' if n is None else format(n, '.2f'):>13}{t:>10.2f}{ratio:>11.2f}x"
                     + ("  OVER" if ratio > BUDGET else ""))
    print(f"Parity budget: Tuna within {BUDGET}x of GNOME (default extensions)")
    print("\n".join(lines))
    for v, label in ((GNOME, "GNOME"), (GNOME_NOEXT, "GNOME-noext"), (TUNA, "Tuna")):
        f = median(br, runs, v, FLIPS)
        if f is not None:
            print(f"overview flips per transition (median), {label}: {f:.0f}")
    if absent:
        print(f"parity: metric missing: {', '.join(absent)}", file=sys.stderr)
        return 2
    if over:
        print(f"FAIL: over the {BUDGET}x budget: {', '.join(over)}")
        return 1
    print("PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
