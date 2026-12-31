#!/usr/bin/env python3
"""Aggregate bench_workload.py results into Markdown tables.

    bench_report.py ROOT [--json OUT.json] [--previous PREV_ROOT]

ROOT holds one directory per run, each with summary.json (VM runs from
scripts/bench-vs-gnome, or himachal runs from scripts/himachal-bench.sh).
Runs are grouped by their label (the variant) and every figure is the median
over the runs, with the spread as (min-max). Incomplete runs are listed but
not counted.

--previous names the runs of the previous release. A variant whose idle
package or battery watts rose, or whose deepest package C-state became
shallower, is flagged with a REGRESSION line. A phase that did not measure
its load (screen blanked, spinner window not mapped, battery figures on AC)
is left out of the comparison and named. Exit 3 on a regression, 2 when
nothing could be compared, 1 when ROOT has no complete run.
"""
import argparse
import importlib.util
import json
import statistics
import sys
from pathlib import Path

PAINT_PHASES = ("scroll", "repaint", "small_damage")
PHASES = ("idle1", "overview", "windows", "appgrid", "typing", "spinner", *PAINT_PHASES, "idle2")
IDLE = ("idle1", "idle2")
# Watts are noisy: a rise counts above both of these.
WATTS_TOLERANCE, WATTS_FLOOR = 0.10, 0.1
ORDER = ("dakota", "dakota-noext", "ohio", "gnome", "tuna")
NAMES = {"dakota": "Dakota GNOME (default extensions)", "dakota-noext": "Dakota GNOME (no extensions)",
         "ohio": "Ohio Tuna"}



def gpu(meta):
    """The compositor's GPU driver, or "software". Runs recorded before
    compositor_gpu only have the libLLVM flag, which is not evidence of
    llvmpipe (Mesa's gallium megadriver links LLVM for iris too)."""
    if "compositor_gpu" in meta:
        return meta["compositor_gpu"]
    return "n/a (old run)" if "compositor_maps_llvm" in meta else "n/a"

def _workload():
    spec = importlib.util.spec_from_file_location("bench_workload", Path(__file__).with_name("bench_workload.py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def reparse_powertop(run_dir, summary):
    """Re-read each idle phase's powertop CSV with the current parser, so a
    parser fix applies to runs already recorded."""
    wl = None
    for p in summary.get("phases", []):
        csv = Path(run_dir) / f"powertop-{p['name']}.csv"
        if not csv.exists():
            continue
        wl = wl or _workload()
        names = (p.get("desktop") or {}).get("processes") or []
        p.setdefault("workload", {})["powertop"] = wl.powertop_summary(csv, names)


def load(root):
    runs, bad = {}, []
    for path in sorted(Path(root).glob("*/summary.json")):
        try:
            s = json.loads(path.read_text())
        except (OSError, ValueError) as e:
            bad.append((path.parent.name, f"unreadable: {e}"))
            continue
        if not s.get("complete"):
            bad.append((path.parent.name, "incomplete: " + str(s.get("interrupted", "workload failed"))))
            continue
        s["_dir"] = path.parent.name
        reparse_powertop(path.parent, s)
        runs.setdefault(s.get("label") or s.get("desktop") or "?", []).append(s)
    return runs, bad


def phase(s, name):
    for p in s["phases"]:
        if p["name"] == name:
            return p
    return None


def get(s, path):
    cur = s
    for part in path:
        if cur is None:
            return None
        if isinstance(part, str) and part.startswith("phase:"):
            cur = phase(cur, part[6:])
        elif isinstance(cur, dict):
            cur = cur.get(part)
        else:
            return None
    return cur if isinstance(cur, (int, float)) and not isinstance(cur, bool) else None


def stat(values):
    values = [v for v in values if v is not None]
    if not values:
        return None
    return {"median": statistics.median(values), "min": min(values), "max": max(values), "n": len(values)}


def fmt(st, digits=1):
    if st is None:
        return "n/a"
    m = f"{st['median']:.{digits}f}"
    if st["n"] == 1:
        return m
    return f"{m} ({st['min']:.{digits}f}–{st['max']:.{digits}f})"


def state_name(n):
    """A deepest_package_cstate: 0 is "none entered"."""
    if not isinstance(n, int):
        return str(n)
    return f"C{n}" if n else "none"


def invalid(s, p, what):
    """Why phase P of run S did not measure what WHAT needs, or None."""
    ph = phase(s, p) or {}
    if ph.get("screensaver_active") is True:
        return "screensaver on"
    if p == "spinner" and (ph.get("workload") or {}).get("mapped") is not True:
        return "spinner window not mapped"
    if p in PAINT_PHASES:
        if (ph.get("workload") or {}).get("mapped") is not True:
            return "client window not mapped"
        if ph["workload"].get("fullscreen") is not True:
            return "client window not fullscreen"
    if what == "battery watts" and (s.get("checks") or {}).get("on_ac_at_start"):
        return "on AC power"
    return None


def usable(runs, p, what, path):
    """The figure of every run that measured it, and why the others that
    have it were left out."""
    values, left_out = [], []
    for s in runs:
        x = get(s, ("phase:" + p,) + path)
        if x is None:
            continue
        why = invalid(s, p, what)
        if why:
            left_out.append(f"{s['_dir']} {why}")
        else:
            values.append(x)
    return values, left_out


def sizes(runs, p):
    """The window sizes of the runs that count in paint phase P."""
    found = set()
    for s in runs:
        size = ((phase(s, p) or {}).get("workload") or {}).get("size")
        if size and not invalid(s, p, "size"):
            found.add(f"{size[0]}×{size[1]}")
    return ", ".join(sorted(found)) or "n/a"


def compare(runs, previous):
    """Medians of each variant against the previous release's: the lines to
    print, the number of figures compared and the number that regressed."""
    lines, compared, regressed = [], 0, 0
    checks = [("package watts", p, ("power", "intel-rapl:0:package-0", "watts")) for p in IDLE + ("spinner",)]
    checks += [("battery watts", p, ("power", "battery", "watts_mean")) for p in IDLE + ("spinner",)]
    checks += [("deepest package state", p, ("power_states", "deepest_package_cstate")) for p in IDLE]
    for v in order(runs):
        for what, p, path in checks:
            new, new_out = usable(runs[v], p, what, path)
            old, old_out = usable(previous.get(v, []), p, what, path)
            why = "; ".join(f"{release} release: {', '.join(out)}"
                            for release, out in (("this", new_out), ("previous", old_out)) if out)
            if not new or not old:
                why = why or f"{'this' if not new else 'previous'} release has none"
                lines.append(f"- not compared: {v} {p}: {what} ({why})")
                continue
            if why:
                lines.append(f"- left out: {v} {p}: {what} ({why})")
            compared += 1
            if what == "deepest package state":
                new, old = statistics.median_low(new), statistics.median_low(old)
                if new < old:
                    regressed += 1
                    lines.append(f"- REGRESSION {v} {p}: {what} {state_name(old)} -> {state_name(new)}")
            else:
                new, old = statistics.median(new), statistics.median(old)
                if new > old * (1 + WATTS_TOLERANCE) and new - old > WATTS_FLOOR:
                    regressed += 1
                    lines.append(f"- REGRESSION {v} {p}: {what} {old:.2f} -> {new:.2f}")
    return lines, compared, regressed


def power_state_rows(runs):
    def line(text, prefix=""):
        # The first line with the prefix, else the first line: a panel without
        # PSR support has no "PSR mode" line.
        lines = [x.strip() for x in str(text).splitlines()] or ["n/a"]
        return next((x for x in lines if x.startswith(prefix)), lines[0]).replace("|", "/")
    rows = []
    for v in order(runs):
        for s in runs[v]:
            for p in s["phases"]:
                st = p.get("power_states")
                if st is None:
                    continue
                deepest = st.get("deepest_package_cstate")
                psr = st.get("i915_edp_psr_status", "n/a")
                rows.append([NAMES.get(v, v), s["_dir"], p["name"],
                             state_name(deepest), line(st.get("i915_fbc_status", "n/a")),
                             line(psr, "PSR mode")])
    return rows


def table(header, rows):
    out = ["| " + " | ".join(header) + " |", "|" + "|".join("---" for _ in header) + "|"]
    out += ["| " + " | ".join(r) + " |" for r in rows]
    return "\n".join(out)


def order(runs):
    return sorted(runs, key=lambda k: (ORDER.index(k) if k in ORDER else 99, k))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("root")
    ap.add_argument("--json")
    ap.add_argument("--previous")
    args = ap.parse_args()
    runs, bad = load(args.root)
    if not runs:
        print("no complete runs under " + args.root, file=sys.stderr)
        for name, why in bad:
            print(f"- {name}: {why}", file=sys.stderr)
        return 1
    agg = {}
    variants = order(runs)

    def metric(v, path, digits=1):
        # A paint phase that did not measure its load would look cheap here too.
        p = path[0].removeprefix("phase:")
        st = stat(get(s, path) for s in runs[v] if p not in PAINT_PHASES or not invalid(s, p, path[-1]))
        agg.setdefault(v, {})[".".join(str(x) for x in path)] = st
        return fmt(st, digits)

    out = ["## Summary", "",
           "Median over runs, spread as (min–max). Desktop processes: GNOME = gnome-shell, its Xwayland, "
           "mutter-x11-frames, gnome-shell-calendar-server and the gjs org.gnome.Shell.* services; "
           "Tuna = its shell (runa-tuna or tuna-shell-gtk), every other tuna-* process but tuna-session and "
           "tuna-greeter, and its Xwayland. Session managers "
           "(gnome-session, tuna-session) and ibus are reported in summary.json, not here. Memory is at the end "
           "of the first idle phase; session PSS is every process of the logged-in user.", ""]
    rows = []
    for v in variants:
        rows.append([NAMES.get(v, v), str(len(runs[v])),
                     metric(v, ("startup", "startup_s"), 2),
                     metric(v, ("phase:idle1", "desktop", "pss_mib")),
                     metric(v, ("phase:idle1", "desktop", "rss_mib")),
                     metric(v, ("phase:idle1", "desktop", "uss_mib")),
                     metric(v, ("phase:idle2", "desktop", "pss_mib")),
                     fmt(stat(max(get(s, ("phase:" + p, "desktop", "pss_mib_max")) or 0 for p in PHASES)
                              for s in runs[v])),
                     metric(v, ("phase:idle1", "session", "pss_mib"), 0),
                     metric(v, ("phase:idle1", "system", "mem_used_mib"), 0)])
    out.append(table(["Desktop", "Runs", "Start-up s", "PSS MiB", "RSS MiB", "USS MiB", "PSS after workload MiB",
                      "Peak PSS MiB", "Session PSS MiB", "System used MiB"], rows))

    out += ["", "## Desktop CPU-seconds per phase", "",
            "utime + stime of the desktop processes during the phase (phase lengths are identical on every desktop).", ""]
    rows = []
    for v in variants:
        rows.append([NAMES.get(v, v)] + [metric(v, ("phase:" + p, "desktop", "cpu_s"), 2) for p in PHASES])
    out.append(table(["Desktop"] + list(PHASES), rows))

    out += ["", "## System CPU-seconds per phase (all processes, busy time from /proc/stat)", ""]
    rows = []
    for v in variants:
        rows.append([NAMES.get(v, v)] + [metric(v, ("phase:" + p, "system", "cpu_busy_s"), 1) for p in PHASES])
    out.append(table(["Desktop"] + list(PHASES), rows))

    out += ["", "## Wakeups per second", "",
            "Desktop: voluntary context switches of all the desktop's threads (each is one sleep and one wakeup). "
            "powertop: its own count over the middle of the idle phase, for the desktop processes and the "
            "whole system.", ""]
    rows = []
    for v in variants:
        rows.append([NAMES.get(v, v)]
                    + [metric(v, ("phase:" + p, "desktop", "wakeups_per_s"), 1) for p in ("idle1", "idle2")]
                    + [metric(v, ("phase:" + p, "workload", "powertop", "desktop_wakeups_per_s"), 1)
                       for p in ("idle1", "idle2")]
                    + [metric(v, ("phase:" + p, "workload", "powertop", "system_wakeups_per_s"), 0)
                       for p in ("idle1", "idle2")]
                    + [metric(v, ("phase:idle1", "system", "interrupts_per_s"), 0)])
    out.append(table(["Desktop", "Desktop idle1", "Desktop idle2", "powertop desktop idle1",
                      "powertop desktop idle2", "powertop system idle1", "powertop system idle2",
                      "Interrupts/s idle1"], rows))
    rows = []
    for v in variants:
        rows.append([NAMES.get(v, v)] + [metric(v, ("phase:" + p, "desktop", "wakeups_per_s"), 0) for p in PHASES])
    out += ["", "Desktop wakeups/s in every phase:", "", table(["Desktop"] + list(PHASES), rows)]

    if any(get(s, ("phase:" + p, "workload", "updates_per_s")) is not None
           for v in variants for s in runs[v] for p in PAINT_PHASES):
        out += ["", "## Scrolling and repaint", "",
                "A fullscreen wl_shm client that commits its next frame on each frame callback. Updates are "
                "acknowledged frames; latency is commit to frame callback; CPU is the desktop's over the same window. "
                "Runs whose window did not map or was not fullscreen, or whose screen blanked, are left out, "
                "here and in the per-phase tables.", ""]
        rows, notes = [], []
        for v in variants:
            for p in PAINT_PHASES:
                row = [NAMES.get(v, v), p, sizes(runs[v], p)]
                left = dict.fromkeys(f"{s['_dir']} {why}" for s in runs[v]
                                     if phase(s, p) and (why := invalid(s, p, "")))
                if left:
                    notes.append(f"- left out: {v} {p}: {', '.join(left)}")
                for key, digits in (("updates_per_s", 1), ("frame_callback_p95_ms", 1),
                                    ("desktop_cpu_ms_per_update", 2)):
                    st = stat(usable(runs[v], p, key, ("workload", key))[0])
                    agg.setdefault(v, {})[f"phase:{p}.workload.{key}"] = st
                    row.append(fmt(st, digits))
                rows.append(row)
        out.append(table(["Desktop", "Phase", "Size", "Updates/s", "Frame callback p95 ms",
                          "Desktop CPU ms per update"], rows))
        if notes:
            out += [""] + notes

    # Presented frames (page flips, kernel tracepoint), the same count for
    # every desktop: over-rendering shows as more flips per transition.
    if any(get(s, ("phase:overview", "workload", "flips_total")) is not None
           for v in variants for s in runs[v]):
        out += ["", "## Presented frames (KMS page flips)", "",
                "From the kernel's drm_vblank_event_delivered tracepoint. An overview transition is one "
                "Super press and the second after it; GNOME's animation lasts 250 ms, 15 frames at 60 Hz.", ""]
        rows = []
        for v in variants:
            rows.append([NAMES.get(v, v),
                         metric(v, ("phase:overview", "workload", "flips_per_transition_median"), 0),
                         metric(v, ("phase:overview", "workload", "flips_per_transition_max"), 0),
                         metric(v, ("phase:overview", "workload", "flips_total"), 0),
                         metric(v, ("phase:appgrid", "workload", "flips_total"), 0),
                         metric(v, ("phase:idle1", "workload", "flips_total"), 0)])
        out.append(table(["Desktop", "Flips per overview transition (median)", "max",
                          "Flips, overview phase", "Flips, appgrid phase", "Flips, idle1"], rows))

    if any(get(s, ("phase:idle1", "power", "intel-rapl:0:package-0", "watts")) is not None
           for v in variants for s in runs[v]):
        out += ["", "## Power (W, mean over the phase)", ""]
        rows = []
        for v in variants:
            row = [NAMES.get(v, v)]
            for p in PHASES:
                row.append(metric(v, ("phase:" + p, "power", "intel-rapl:0:package-0", "watts"), 2) + " / "
                           + metric(v, ("phase:" + p, "power", "battery", "watts_mean"), 2))
            rows.append(row)
        out.append(table(["Desktop (package / battery)"] + list(PHASES), rows))

    states = power_state_rows(runs)
    if states:
        out += ["", "## What keeps the package awake", "",
                "Deepest package C-state whose residency counter advanced in the phase, and the i915 FBC and "
                "eDP PSR status during it; summary.json has the counters and the full status.", ""]
        out.append(table(["Desktop", "Run", "Phase", "Deepest", "FBC", "PSR"], states))

    status = 0
    if args.previous:
        lines, compared, regressed = compare(runs, load(args.previous)[0])
        out += ["", "## Against the previous release", "", *lines]
        if regressed:
            status = 3
        elif not compared:
            status = 2
            out.append("Nothing could be compared.")
        else:
            out.append(f"No regression in {compared} figures.")

    out += ["", "## Workload checks", ""]
    rows = []
    for v in variants:
        for s in runs[v]:
            w = phase(s, "windows") or {}
            t = phase(s, "typing") or {}
            sp = phase(s, "spinner") or {}
            rows.append([NAMES.get(v, v), s["_dir"],
                         f"{(w.get('workload') or {}).get('mapped', 'n/a')}/{(w.get('workload') or {}).get('windows', 'n/a')}",
                         f"{(t.get('workload') or {}).get('received', 'n/a')}/{(t.get('workload') or {}).get('typed', 'n/a')}",
                         str((sp.get('workload') or {}).get('mapped', 'n/a')),
                         str((s.get('settle') or {}).get('seconds', 'n/a')),
                         str((s.get("meta") or {}).get("tuna_shell", "n/a")),
                         gpu(s.get("meta") or {}),
                         str((s.get("meta") or {}).get("kernel", "n/a"))])
    out.append(table(["Desktop", "Run", "Windows mapped", "Chars received/typed", "Spinner mapped", "Settle s", "Tuna's shell",
                      "GPU", "Kernel"],
                     rows))
    rows = []
    for v in variants:
        for s in runs[v]:
            starts = [str((phase(s, p) or {}).get("overview_active_at_start", "n/a")) for p in PHASES]
            rows.append([NAMES.get(v, v), s["_dir"], str((s.get("checks") or {}).get("overview_active_at_settle", "n/a"))]
                        + starts)
    if any("overview_active_at_start" in p for v in variants for s in runs[v] for p in s["phases"]):
        out += ["", "Overview open (org.gnome.Shell OverviewActive; None where the shell does not export it):", "",
                table(["Desktop", "Run", "after settle"] + [f"start of {p}" for p in PHASES], rows)]
    if bad:
        out += ["", "Runs not counted:", ""] + [f"- {name}: {why}" for name, why in bad]
    print("\n".join(out))
    if args.json:
        Path(args.json).write_text(json.dumps(agg, indent=1))
    return status


if __name__ == "__main__":
    sys.exit(main())
