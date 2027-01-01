#!/usr/bin/env python3
"""Check Tuna against the 1.5x parity budget of issue #1542.

    bench_parity.py BENCH_DIR

Per metric, the median over runs of Ohio Tuna is divided by the median of the
Dakota GNOME (default extensions) runs. Prints a plain-text table, so the
result is readable from a job log. Exit 0 within budget, 1 over budget,
2 when a variant or metric is missing, or when a Tuna run was measured without
its shell.
"""
import importlib.util
import statistics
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


def top_lines(runs, count=3):
    """Per budgeted phase, Tuna's largest processes and threads by CPU and by
    wakeups (median over runs, absent from a run counting as 0). Runs
    recorded without the attribution give no lines."""
    lines = []
    for name in ("idle1", "overview", "appgrid"):
        for kind, key, fields in (("processes", "by_process", ("process",)),
                                  ("threads", "by_thread", ("process", "thread"))):
            tables = []
            for run in runs.get(TUNA, []):
                entries = next((p["desktop"].get(key) for p in run["phases"] if p["name"] == name), None)
                if entries:
                    tables.append({"/".join(e[f] for f in fields): e for e in entries})
            if not tables:
                continue
            parts = []
            for figure, digits in (("cpu_s", 2), ("wakeups", 0)):
                totals = {who: statistics.median(t.get(who, {}).get(figure, 0) for t in tables)
                          for who in set().union(*tables)}
                top = sorted(totals, key=lambda who: (-totals[who], who))[:count]
                parts.append(f"{figure} " + " ".join(f"{who}={totals[who]:.{digits}f}" for who in top))
            lines.append(f"TOP {name} {kind}: " + " | ".join(parts))
    return lines


SHELLS = ("runa-tuna", "tuna-shell-gtk")


def shells(runs):
    """Tuna's shells over all runs, and the runs that name their processes but
    have no shell in a budgeted phase: their figures leave its cost out."""
    found, without = set(), []
    for run in runs:
        for p in run["phases"]:
            names = p["desktop"].get("processes")
            if names is None or p["name"] not in ("idle1", "overview", "appgrid"):
                continue
            here = {n for n in names if n in SHELLS}
            found |= here
            if not here:
                without.append(f"{run['_dir']} {p['name']}")
    return sorted(found), without


def digests(bench_dir):
    """Short image digests from dakota-1/ and ohio-1/image.txt, when present."""
    found = {}
    for label, run in (("gnome", "dakota-1"), ("tuna", "ohio-1")):
        try:
            text = (Path(bench_dir) / run / "image.txt").read_text().strip()
        except OSError:
            continue
        if text:
            found[label] = text.rsplit("sha256:", 1)[-1][:12] if "sha256:" in text else text[-12:]
    return found


def blur_off_line(br, runs):
    """The Tuna-only blur-off control beside the budgeted overview figures
    (medians over the runs it applied in, both sides); None for runs without
    it."""
    controls = [run["controls"]["overview_blur_off"] for run in runs.get(TUNA, [])
                if "overview_blur_off" in run.get("controls", {})]
    if not controls:
        return None
    head = "CONTROL overview blur off (tuna, not budgeted):"
    valid = [run for run in runs.get(TUNA, [])
             if run.get("controls", {}).get("overview_blur_off", {}).get("applied")]
    count = f"{len(valid)}/{len(controls)}"
    if not valid:
        return f"{head} no valid run ({count})"

    def figure(off_path, on_path, digits):
        off = br.stat(br.get(run["controls"]["overview_blur_off"], off_path) for run in valid)
        on = median(br, {TUNA: valid}, TUNA, on_path)
        show = lambda v: "n/a" if v is None else format(v, f".{digits}f")
        return f"{show(off and off['median'])} (blur on {show(on)})"

    cpu = figure(("desktop", "cpu_s"), ("phase:overview", "desktop", "cpu_s"), 2)
    flips = figure(("workload", "flips_total"), ("phase:overview", "workload", "flips_total"), 0)
    return f"{head} cpu_s={cpu} flips={flips} runs={count}"


def summary(figures, flips, images, version=None, shell=None):
    """One compact line with every figure, so a log tail still carries them."""
    keys = {"idle CPU-s": "idle_cpu", "idle wakeups/s": "idle_wake",
            "overview CPU-s": "overview_cpu", "app grid CPU-s": "appgrid_cpu"}
    parts = []
    for name, key in keys.items():
        if name in figures:
            g, t, ratio = figures[name]
            parts.append(f"{key}={t:.2f}/{g:.2f}={ratio:.2f}x")
    for label in ("gnome", "tuna"):
        if flips.get(label) is not None:
            parts.append(f"flips_{label}={flips[label]:.0f}")
    for label in ("gnome", "tuna"):
        if label in images:
            parts.append(f"image_{label}={images[label]}")
    if version:
        parts.append(f"tuna_version={version}")
    if shell:
        parts.append(f"tuna_shell={shell}")
    return "SUMMARY (tuna/gnome=ratio) " + " ".join(parts)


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
    measured, without = shells(runs[TUNA])
    if without:
        print(f"parity: no Tuna shell ({' or '.join(SHELLS)}) among the measured processes: {', '.join(without)}",
              file=sys.stderr)
        return 2
    figures = {}
    lines = [f"{'metric':<16}{'GNOME':>10}{'GNOME-noext':>13}{'Tuna':>10}{'Tuna/GNOME':>12}"]
    over, absent = [], []
    for name, path in METRICS:
        g, n, t = (median(br, runs, v, path) for v in (GNOME, GNOME_NOEXT, TUNA))
        if g is None or t is None:
            absent.append(name)
            continue
        ratio = t / g if g > 0 else (1.0 if t == 0 else float("inf"))
        figures[name] = (g, t, ratio)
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
    flips = {label: median(br, runs, v, FLIPS) for v, label in ((GNOME, "gnome"), (TUNA, "tuna"))}
    for line in top_lines(runs):
        print(line)
    version = next((r["meta"]["tuna_version"] for r in runs[TUNA] if r.get("meta", {}).get("tuna_version")), None)
    print(summary(figures, flips, digests(argv[0]), version, ",".join(measured)))
    control = blur_off_line(br, runs)
    if control:
        print(control)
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
