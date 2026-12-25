#!/usr/bin/python3
"""Offline tests of the GNOME vs Tuna benchmark (scripts/bench-vs-gnome,
scripts/himachal-bench.sh): process grouping, phase deltas, powertop and
report parsing. No VM, root or desktop needed."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from types import SimpleNamespace
from unittest import mock

HERE = Path(__file__).resolve().parent


def load(name, file):
    spec = importlib.util.spec_from_file_location(name, HERE / file)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


wl = load("bench_workload", "bench_workload.py")


def proc(pid, name, group, cpu, vol=0, invol=0, start=1):
    return {"pid": pid, "name": name, "group": group, "cpu": cpu, "utime": cpu, "stime": 0,
            "vol": vol, "invol": invol, "start": start, "alive": True, "args": name}


def snap(t, procs, smaps=None, busy=0, total=0, intr=0, ctxt=0, avail=4 << 20):
    return {"t": t, "procs": {(p["pid"], p["start"]): p for p in procs},
            "smaps": smaps or {}, "energy": None, "battery_wh": None,
            "cpu": {"busy": busy, "total": total, "intr": intr, "ctxt": ctxt},
            "mem": {"MemTotal": 8 << 20, "MemAvailable": avail}}


class Grouping(unittest.TestCase):
    def test_gnome(self):
        self.assertEqual(wl.classify("gnome-shell", "/usr/bin/gnome-shell", "gnome"), "desktop")
        self.assertEqual(wl.classify("Xwayland", "Xwayland :0", "gnome"), "desktop")
        self.assertEqual(wl.classify("gjs", "gjs -m /usr/share/gnome-shell/org.gnome.Shell.Notifications", "gnome"),
                         "desktop")
        self.assertEqual(wl.classify("gnome-session-binary", "", "gnome"), "session-manager")
        self.assertEqual(wl.classify("ibus-daemon", "", "gnome"), "ibus")
        self.assertIsNone(wl.classify("nautilus", "", "gnome"))
        # Another desktop's names never count.
        self.assertIsNone(wl.classify("tuna-compositor", "", "gnome"))

    def test_tuna(self):
        for name in ("tuna-compositor", "tuna-shell-gtk", "tuna-ibus-bridge", "tuna-shell-host",
                     "tuna-x11-frames", "Xwayland"):
            self.assertEqual(wl.classify(name, "", "tuna"), "desktop", name)
        self.assertEqual(wl.classify("tuna-session", "", "tuna"), "session-manager")
        self.assertIsNone(wl.classify("tuna-greeter", "", "tuna"))
        self.assertIsNone(wl.classify("gnome-shell", "", "tuna"))


class Deltas(unittest.TestCase):
    def test_new_and_exited_processes(self):
        hz = wl.HZ
        a = snap(0, [proc(1, "gnome-shell", "desktop", 100, vol=10), proc(2, "Xwayland", "desktop", 50, vol=4)])
        # 2 exited after its last sample at 60; 3 started from zero.
        b_procs = [proc(1, "gnome-shell", "desktop", 100 + 2 * hz, vol=40),
                   proc(2, "Xwayland", "desktop", 50 + hz, vol=8), proc(3, "Xwayland", "desktop", hz, vol=6),
                   proc(4, "nautilus", None, 9 * hz, vol=1000)]
        b_procs[1]["alive"] = False
        b = snap(10_000_000, b_procs)
        d = wl.group_delta(a, b, "desktop", 10.0)
        self.assertAlmostEqual(d["cpu_s"], 4.0, places=2)
        self.assertEqual(d["voluntary_ctx"], 30 + 4 + 6)
        self.assertEqual(d["wakeups"], 40)
        self.assertAlmostEqual(d["wakeups_per_s"], 4.0)

    def test_summary_memory_and_system(self):
        a = snap(0, [proc(1, "tuna-compositor", "desktop", 0)], busy=0, total=0, intr=0, ctxt=0)
        b = snap(5_000_000, [proc(1, "tuna-compositor", "desktop", 10), proc(5, "nautilus", None, 3)],
                 smaps={(1, 1): {"pss": 2048, "rss": 4096, "uss": 1024, "swap_pss": 0},
                        (5, 1): {"pss": 1024, "rss": 2048, "uss": 512, "swap_pss": 0}},
                 busy=200, total=400, intr=500, ctxt=1000)
        rows = [{"phase": "idle1", "desktop_pss_kib": 4096, "mem_available_kib": 3 << 20}]
        s = wl.summarise("idle1", a, b, rows, {}, None)
        self.assertEqual(s["desktop"]["pss_mib"], 2.0)
        self.assertEqual(s["desktop"]["pss_mib_max"], 4.0)
        self.assertEqual(s["session"]["pss_mib"], 3.0)
        self.assertEqual(s["system"]["cpu_util_pct"], 50.0)
        self.assertEqual(s["system"]["interrupts_per_s"], 100.0)
        self.assertEqual(s["system"]["mem_available_mib_min"], 3072.0)


class Powertop(unittest.TestCase):
    def test_summary_and_desktop_rows(self):
        csv = """____________________________________________________________________
 * *  *   Top 10 Power Consumers   *  *  *
Summary: 812.3 wakeups/second,  0.0 GPU ops/seconds, 0.0 VFS ops/sec and 2.6% CPU use
 * *  *   Overview of Software Power Consumers   *  *  *
Usage;Wakeups/s;GPU ops/s;Disk IO/s;GFX Wakeups/s;Category;Description;PW Estimate
  2.0 ms/s; 10.5; 0.0; 0.0; 0.0;Process;/usr/bin/gnome-shell; 0 mW
  1.0 ms/s;  2.0; 0.0; 0.0; 0.0;Process;Xwayland :0 -rootless; 0 mW
  1.0 ms/s;  7.0; 0.0; 0.0; 0.0;Process;/usr/libexec/gnome-shell-calendar-server-x; 0 mW
  1.0 ms/s; 99.0; 0.0; 0.0; 0.0;Interrupt;[7] sched(softirq); 0 mW
"""
        with tempfile.NamedTemporaryFile("w", suffix=".csv", delete=False) as f:
            f.write(csv)
        try:
            out = wl.powertop_summary(f.name, ["gnome-shell", "Xwayland"])
        finally:
            os.unlink(f.name)
        self.assertEqual(out["system_wakeups_per_s"], 812.3)
        self.assertEqual(out["desktop_wakeups_per_s"], 12.5)

    def test_powertop_2_16_comma_csv(self):
        csv = """PowerTOP
System: , 73.1  wakeup/s
CPU: ,  1.4%  usage

# Top 10 Power Consumers

Usage,Events/s,Category,Description
  0.7%,  6.0,Process,[PID 1989] python3 /var/tmp/bench_workload.py --user bench

# Overview of Software Power Consumers

Usage,Wakeups/s,GPU ops/s,Disk IO/s,GFX Wakeups/s,Category,Description
460.4 us/s,  3.5,  0.0,  0.0,  0.0,Process,[PID 1200] /usr/bin/gnome-shell
200.0 us/s,  1.0,  0.0,  0.0,  0.0,Process,[PID 1300] /usr/bin/Xwayland :0 -rootless -listenfd 4, extra
209.3 us/s, 10.6,,,,Timer,hrtimer_wakeup

# Device Power Report
"""
        with tempfile.NamedTemporaryFile("w", suffix=".csv", delete=False) as f:
            f.write(csv)
        try:
            out = wl.powertop_summary(f.name, ["gnome-shell", "Xwayland"])
        finally:
            os.unlink(f.name)
        self.assertEqual(out["system_wakeups_per_s"], 73.1)
        self.assertEqual(out["desktop_wakeups_per_s"], 4.5)


class PageFlips(unittest.TestCase):
    def test_flips_per_transition_from_the_trace(self):
        traced = Path(tempfile.mkdtemp())
        (traced / "events/drm/drm_vblank_event_delivered").mkdir(parents=True)
        flips = wl.Flips.__new__(wl.Flips)
        flips.root = traced
        trace = traced / "trace"
        line = "  tuna-compositor-1 [000] ..... 1.0: drm_vblank_event_delivered: file=x, crtc=0, seq=1\n"
        per_step = [17, 16, 0]
        trace.write_text("")

        class Ctx:
            pass
        ctx = Ctx()
        ctx.flips = flips

        def step(i):
            if i >= len(per_step):
                return False
            trace.write_text(trace.read_text() + line * per_step[i])
            return True
        counts = wl.flips_per_transition(ctx, step)
        self.assertEqual(counts, [17, 16, 0])
        stats = wl.flip_stats(counts)
        self.assertEqual(stats["flips_per_transition_median"], 16)
        self.assertEqual(stats["flips_per_transition_max"], 17)
        # Without tracefs nothing is counted and nothing is claimed.
        flips.root = None
        self.assertEqual(wl.flips_per_transition(ctx, lambda i: i < 2), [None, None])
        self.assertEqual(wl.flip_stats([None, None]), {})


class LiveProc(unittest.TestCase):
    def test_reads_own_process(self):
        st = wl.proc_stat(os.getpid())
        self.assertGreaterEqual(st["utime"] + st["stime"], 0)
        m = wl.smaps(os.getpid())
        self.assertGreater(m["pss"], 0)
        self.assertGreaterEqual(m["rss"], m["uss"])
        self.assertIn("busy", wl.cpu_totals())
        self.assertIn("MemAvailable", wl.meminfo())
        vol, invol = wl.thread_switches(os.getpid())
        self.assertGreater(vol + invol, 0)


class Attribution(unittest.TestCase):
    """Which desktop processes and threads a phase's CPU and wakeups are."""

    def test_deltas_by_process_and_thread_name(self):
        def with_threads(p, threads):
            return {**p, "threads": threads}

        a = snap(0, [with_threads(proc(1, "tuna-compositor", "desktop", 100, vol=10),
                                  {"1": ("tuna-compositor", 100, 10), "2": ("llvmpipe-0", 0, 0)})])
        b = snap(10_000_000, [
            with_threads(proc(1, "tuna-compositor", "desktop", 400, vol=50),
                         {"1": ("tuna-compositor", 200, 40), "2": ("llvmpipe-0", 100, 5),
                          "3": ("llvmpipe-1", 50, 5)}),
            with_threads(proc(2, "tuna-ext-valent", "desktop", 5, vol=40), {"2b": ("tuna-ext-valent", 5, 40)}),
            proc(3, "nautilus", None, 900),
        ])
        out = wl.attribution(a, b, "desktop")
        hz = wl.HZ
        self.assertEqual(out["by_process"], [
            {"process": "tuna-compositor", "cpu_s": round(300 / hz, 3), "wakeups": 40},
            {"process": "tuna-ext-valent", "cpu_s": round(5 / hz, 3), "wakeups": 40}])
        self.assertEqual(out["by_thread"][0], {"process": "tuna-compositor", "thread": "llvmpipe",
                                               "cpu_s": round(150 / hz, 3), "wakeups": 10})

    def test_threads_of_this_process(self):
        time.sleep(0.01)  # one voluntary switch at least
        threads = wl.thread_stats(os.getpid())
        name, cpu, vol = threads[str(os.getpid())]
        self.assertTrue(name)
        self.assertGreaterEqual(cpu, 0)
        self.assertGreater(vol, 0)

    def test_summary_carries_it_for_the_budgeted_phases(self):
        class Sampler:
            battery_w, display = [], {}
        b = snap(1_000_000, [proc(1, "tuna-compositor", "desktop", 1)])
        for name in ("idle1", "overview", "appgrid"):
            self.assertIn("by_process", wl.summarise(name, snap(0, []), b, [], {}, Sampler())["desktop"])
        self.assertNotIn("by_process", wl.summarise("typing", snap(0, []), b, [], {}, Sampler())["desktop"])


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


class PowerStates(unittest.TestCase):
    """Fixture debugfs trees: what keeps the package awake (#2926)."""

    CSTATES = "Package C2 : 0x1a2b\nPackage C6 : 0x100\nPackage C8 : 0x0\nPackage C10 : 0x0\n"

    def test_reads_fixture_debugfs(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            write(root / "pmc_core/package_cstate_show", self.CSTATES)
            write(root / "dri/0/i915_fbc_status", "FBC disabled: no suitable CRTC\n")
            write(root / "dri/0/i915_edp_psr_status", "Sink support: PSR = yes\nPSR mode: PSR2 enabled\n")
            self.assertEqual(wl.package_cstates(root), {"C2": 0x1a2b, "C6": 0x100, "C8": 0, "C10": 0})
            self.assertEqual(wl.display_status("i915_fbc_status", root), "FBC disabled: no suitable CRTC")
            self.assertIn("PSR mode: PSR2 enabled", wl.display_status("i915_edp_psr_status", root))

    def test_absent_files_are_unreadable(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.assertEqual(wl.package_cstates(root), "unreadable")
            self.assertEqual(wl.display_status("i915_fbc_status", root), "unreadable")
            self.assertEqual(wl.cstate_delta("unreadable", "unreadable"),
                             {"package_cstates": "unreadable", "deepest_package_cstate": "unreadable"})

    def test_deepest_state_is_the_deepest_whose_counter_advanced(self):
        a = {"C2": 10, "C6": 5, "C10": 7}
        b = {"C2": 30, "C6": 9, "C10": 7}
        self.assertEqual(wl.cstate_delta(a, b),
                         {"package_cstates": {"C2": 20, "C6": 4, "C10": 0}, "deepest_package_cstate": 6})
        # Readable, and none entered: shallower than C2, not "no data".
        self.assertEqual(wl.cstate_delta(a, a)["deepest_package_cstate"], 0)

    def test_phase_summary_records_the_states(self):
        class Sampler:
            battery_w = []
            display = {"idle1": {"i915_fbc_status": "FBC enabled", "i915_edp_psr_status": "unreadable"}}
        a = snap(0, [])
        b = snap(5_000_000, [])
        a.update(energy={}, cstates={"C2": 1, "C8": 1})
        b.update(energy={}, cstates={"C2": 2, "C8": 3})
        states = wl.summarise("idle1", a, b, [], {}, Sampler())["power_states"]
        self.assertEqual(states["deepest_package_cstate"], 8)
        self.assertEqual(states["i915_fbc_status"], "FBC enabled")
        self.assertEqual(states["i915_edp_psr_status"], "unreadable")
        # A run without --power records none of it.
        self.assertNotIn("power_states", wl.summarise("idle1", snap(0, []), snap(1_000_000, []), [], {}, Sampler()))

    def test_spinner_is_a_phase(self):
        self.assertIn("spinner", wl.PHASES)
        self.assertIn("spinner", wl.PHASE_FN)

    def test_status_is_sampled_counting_from_the_phase_and_its_load(self):
        with tempfile.TemporaryDirectory() as d:
            sampler = wl.Sampler(os.getuid(), "tuna", None, 5, Path(d) / "s.csv")
            sampler.phase = "typing"
            self.assertEqual([n for n in range(1, 66) if sampler.display_due()], [5, 35, 65])
            # A load that starts late: what was read before it does not count.
            sampler.display["typing"] = {"i915_fbc_status": "before the load"}
            sampler.load_started()
            self.assertNotIn("typing", sampler.display)
            self.assertEqual([n for n in range(1, 10) if sampler.display_due()], [5])
            sampler.csv.close()

    def test_sampler_is_in_the_phase_only_between_its_snapshots(self):
        seen = {}

        class Sampler:
            phase = "settle"
            rows, battery_w, display = [], [], {}

            def snapshot(self):
                seen.setdefault("snapshots", []).append(self.phase)
                return snap(1_000_000 * len(seen["snapshots"]), [])

        sampler = Sampler()
        ctx = SimpleNamespace(
            flips=SimpleNamespace(count=lambda: None),
            apps=SimpleNamespace(screensaver_active=lambda: seen.setdefault("after", sampler.phase) and False))

        def before(_ctx):
            seen["before"] = sampler.phase
            return False

        def body(_ctx):
            seen["during"] = sampler.phase
            return {}

        with mock.patch.object(wl, "ensure_desktop", before), mock.patch.dict(wl.PHASE_FN, idle1=body), \
                mock.patch.object(wl, "shot", lambda _name: None):
            wl.run_phase(ctx, sampler, "idle1")
        self.assertNotEqual(seen["before"], "idle1")
        self.assertEqual(seen["during"], "idle1")
        self.assertNotEqual(seen["after"], "idle1")

    def test_spinner_that_dies_is_not_mapped(self):
        for running in (True, False):
            apps = SimpleNamespace(start=lambda *_: "marker", mapped=lambda _m: True,
                                   running=lambda _u, r=running: r, stop=lambda _u: None)
            ctx = SimpleNamespace(apps=apps, sampler=SimpleNamespace(load_started=lambda: None),
                                  args=SimpleNamespace(spinner_seconds=0))
            with mock.patch.object(wl, "shot", lambda _name: None):
                self.assertEqual(wl.phase_spinner(ctx)["mapped"], running)

    def test_every_short_pass_shortens_the_spinner(self):
        for path in (HERE.parents[1] / ".github/workflows/bench-vs-gnome.yml", HERE.parent / "himachal-bench.sh"):
            text = path.read_text()
            self.assertEqual(text.count("--type-seconds"), text.count("--spinner-seconds"), path.name)


class Regression(unittest.TestCase):
    def tree(self, d, watts, deepest, label="tuna", run=1, mapped=True, screensaver=False, on_ac=False,
             psr="PSR mode: PSR2 enabled"):
        phases = [{"name": p, "desktop": {}, "system": {}, "screensaver_active": screensaver,
                   "workload": {"mapped": mapped} if p == "spinner" else {},
                   "power": {"intel-rapl:0:package-0": {"watts": watts}, "battery": {"watts_mean": watts}},
                   "power_states": {"deepest_package_cstate": deepest, "i915_fbc_status": "FBC enabled",
                                    "i915_edp_psr_status": psr}} for p in wl.PHASES]
        write(Path(d) / f"{label}-{run}" / "summary.json",
              json.dumps({"label": label, "complete": True, "phases": phases, "checks": {"on_ac_at_start": on_ac}}))

    def compare(self, new_runs, old_runs):
        """Each run is (watts, deepest) or (watts, deepest, {tree options})."""
        with tempfile.TemporaryDirectory() as d, tempfile.TemporaryDirectory() as prev:
            for root, runs in ((d, new_runs), (prev, old_runs)):
                for i, (watts, deepest, *kw) in enumerate(runs, 1):
                    self.tree(root, watts, deepest, run=i, **(kw[0] if kw else {}))
            return subprocess.run([sys.executable, str(HERE / "bench_report.py"), d, "--previous", prev],
                                  capture_output=True, text=True)

    def test_no_package_state_at_all_is_the_worst_regression(self):
        for new in ([(2.0, 0)], [(2.0, 0), (2.0, 0), (2.0, 10)]):
            r = self.compare(new, [(2.0, 10)])
            self.assertEqual(r.returncode, 3, r.stdout)
            self.assertIn("REGRESSION tuna idle1: deepest package state C10 -> none", r.stdout)
            self.assertIn("| tuna | tuna-1 | idle1 | none |", r.stdout)

    def test_unmapped_spinner_is_shown_and_not_compared(self):
        bad = (1.0, 10, {"mapped": False})
        r = self.compare([bad], [(2.0, 10)])
        self.assertIn("not compared: tuna spinner: package watts (this release: tuna-1 spinner window not mapped)",
                      r.stdout)
        self.assertIn("| Spinner mapped |", r.stdout)
        self.assertIn("| False |", r.stdout)
        # Nor as the baseline, where it would raise a false regression.
        r = self.compare([(2.0, 10)], [bad])
        self.assertNotIn("REGRESSION tuna spinner", r.stdout)
        self.assertIn("previous release: tuna-1 spinner window not mapped", r.stdout)
        # The mapped runs of a variant still count, and the others are named.
        r = self.compare([(3.0, 10), (1.0, 10, {"mapped": False, "screensaver": False})], [(2.0, 10)])
        self.assertIn("REGRESSION tuna spinner: package watts 2.00 -> 3.00", r.stdout)
        self.assertIn("left out: tuna spinner: package watts (this release: tuna-2 spinner window not mapped)",
                      r.stdout)

    def test_blanked_screen_and_ac_battery_are_not_compared(self):
        r = self.compare([(2.0, 10)], [(1.0, 10, {"screensaver": True})])
        self.assertEqual(r.returncode, 2, r.stdout)
        self.assertIn("previous release: tuna-1 screensaver on", r.stdout)
        r = self.compare([(2.0, 10)], [(1.0, 10, {"on_ac": True})])
        self.assertNotIn("battery watts 1.00 -> 2.00", r.stdout)
        self.assertIn("REGRESSION tuna idle1: package watts", r.stdout)
        self.assertIn("previous release: tuna-1 on AC power", r.stdout)

    def test_psr_status_without_a_mode_line_is_shown(self):
        r = self.compare([(2.0, 10, {"psr": "Sink support: PSR = no"})], [(2.0, 10)])
        self.assertIn("| FBC enabled | Sink support: PSR = no |", r.stdout)

    def report(self, new, old, **old_kw):
        with tempfile.TemporaryDirectory() as d, tempfile.TemporaryDirectory() as prev:
            self.tree(d, *new)
            self.tree(prev, *old, **old_kw)
            return subprocess.run([sys.executable, str(HERE / "bench_report.py"), d, "--previous", prev],
                                  capture_output=True, text=True)

    def test_higher_idle_watts(self):
        r = self.report((3.0, 10), (2.0, 10))
        self.assertEqual(r.returncode, 3, r.stderr)
        self.assertIn("REGRESSION tuna idle1: package watts 2.00 -> 3.00", r.stdout)
        self.assertIn("REGRESSION tuna idle2: package watts", r.stdout)
        self.assertNotIn("REGRESSION tuna typing", r.stdout)

    def test_shallower_package_state(self):
        r = self.report((2.0, 6), (2.0, 10))
        self.assertEqual(r.returncode, 3, r.stderr)
        self.assertIn("REGRESSION tuna idle1: deepest package state C10 -> C6", r.stdout)

    def test_noise_and_improvements_pass(self):
        for new in ((2.05, 10), (1.0, 10)):
            r = self.report(new, (2.0, 8))
            self.assertEqual(r.returncode, 0, r.stdout)
            self.assertNotIn("REGRESSION", r.stdout)
        self.assertIn("No regression", r.stdout)
        self.assertIn("| tuna | tuna-1 | idle1 | C10 | FBC enabled | PSR mode: PSR2 enabled |", r.stdout)

    def test_nothing_to_compare_is_not_a_pass(self):
        r = self.report((2.0, 10), (2.0, 10), label="gnome")
        self.assertEqual(r.returncode, 2)
        self.assertNotIn("No regression", r.stdout)


class Report(unittest.TestCase):
    def test_median_and_spread(self):
        def summary(label, pss, cpu, complete=True):
            phases = [{"name": p, "seconds": 10,
                       "desktop": {"pss_mib": pss, "rss_mib": pss * 2, "uss_mib": pss / 2, "pss_mib_max": pss + 1,
                                   "cpu_s": cpu, "wakeups_per_s": 5.0, "ctx_per_s": 9.0},
                       "session": {"pss_mib": 900}, "system": {"cpu_busy_s": 3.0, "mem_used_mib": 1500,
                                                               "interrupts_per_s": 400.0},
                       "workload": {"mapped": 10, "windows": 10,
                                    "powertop": {"system_wakeups_per_s": 812.0, "desktop_wakeups_per_s": 12.5}}} for p in wl.PHASES]
            return {"label": label, "complete": complete, "startup": {"startup_s": 4.2}, "phases": phases,
                    "settle": {"seconds": 130}, "meta": {"kernel": "6.18"}}
        with tempfile.TemporaryDirectory() as d:
            for i, (label, pss, cpu) in enumerate([("ohio", 100, 1.0), ("ohio", 110, 2.0), ("ohio", 120, 3.0),
                                                   ("dakota", 300, 5.0)]):
                run = Path(d) / f"{label}-{i}"
                run.mkdir()
                (run / "summary.json").write_text(json.dumps(summary(label, pss, cpu)))
            bad = Path(d) / "ohio-x"
            bad.mkdir()
            (bad / "summary.json").write_text(json.dumps(summary("ohio", 1, 1, complete=False)))
            out = subprocess.run([sys.executable, str(HERE / "bench_report.py"), d], capture_output=True, text=True,
                                 check=True).stdout
        self.assertIn("| Ohio Tuna | 3 | 4.20 (4.20–4.20) | 110.0 (100.0–120.0)", out)
        self.assertIn("Dakota GNOME (default extensions) | 1 |", out)
        self.assertIn("ohio-x: incomplete", out)
        self.assertLess(out.index("Dakota GNOME"), out.index("Ohio Tuna"))


class BlurOffControl(unittest.TestCase):
    """The blur-off control leaves the session's settings as it found them."""

    def control(self, user_value, phase_error=None, log="overview blur: None\n"):
        calls = []
        enabled = "['dash-to-dock@micxgx.gmail.com', 'blur-my-shell@aunetx']"

        def session(ctx, *cmd):
            calls.append(cmd)
            if cmd[:2] == ("gsettings", "get"):
                return enabled
            if cmd[0] == "dconf":
                return user_value
            return ""

        def phase(ctx, sampler, name):
            calls.append(("phase", name))
            if phase_error:
                raise phase_error
            return {"name": name, "desktop": {"cpu_s": 4.0}}, None

        with mock.patch.object(wl, "in_session", session), mock.patch.object(wl, "run_phase", phase), \
                mock.patch.object(wl, "compositor_log", lambda: log), mock.patch.object(wl.time, "sleep"):
            return wl.overview_blur_off(SimpleNamespace(), None), calls, enabled

    def test_measures_without_the_extension_then_restores_a_user_value(self):
        result, calls, enabled = self.control("['x']")
        sets = [c for c in calls if c[:2] == ("gsettings", "set")]
        self.assertEqual(sets[0][-1], "['dash-to-dock@micxgx.gmail.com']")
        self.assertEqual(sets[-1][-1], enabled)
        self.assertLess(calls.index(sets[0]), calls.index(("phase", "overview-noblur")))
        self.assertLess(calls.index(("phase", "overview-noblur")), calls.index(sets[-1]))
        self.assertTrue(result["applied"])
        self.assertEqual(result["desktop"]["cpu_s"], 4.0)

    def test_an_unset_key_is_reset_even_when_the_phase_fails(self):
        result, calls, _ = self.control("", phase_error=RuntimeError("boom"))
        self.assertEqual(calls[-1], ("gsettings", "reset", "org.gnome.shell", "enabled-extensions"))
        self.assertIn("boom", result["error"])

    def test_blur_still_on_is_not_applied(self):
        result, _, _ = self.control("['x']", log="overview blur: Some(OverviewBlur { sigma: 30.0 })\n")
        self.assertFalse(result["applied"])


class Parity(unittest.TestCase):
    def tree(self, d, figures):
        """figures: {label: (idle_cpu, idle_wake, overview_cpu, appgrid_cpu)}"""
        for label, f in figures.items():
            run = Path(d) / f"{label}-1"
            run.mkdir()
            cpu = {"idle1": (f[0], f[1]), "overview": (f[2], 0), "appgrid": (f[3], 0)}
            phases = [{"name": n, "desktop": {"cpu_s": c, "wakeups_per_s": w},
                       "workload": {"flips_per_transition_median": 15} if n == "overview" else {}}
                      for n, (c, w) in cpu.items()]
            (run / "summary.json").write_text(json.dumps({"label": label, "complete": True, "phases": phases}))

    def run_parity(self, figures):
        with tempfile.TemporaryDirectory() as d:
            self.tree(d, figures)
            return subprocess.run([sys.executable, str(HERE / "bench_parity.py"), d], capture_output=True, text=True)

    def test_pass(self):
        r = self.run_parity({"dakota": (1, 2, 10, 2), "dakota-noext": (1, 2, 9, 2), "ohio": (1.4, 2.5, 14, 2.9)})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("PASS", r.stdout)
        self.assertIn("flips per transition", r.stdout)

    def test_fail(self):
        r = self.run_parity({"dakota": (1, 2, 10, 2), "ohio": (1.4, 20, 14, 2.9)})
        self.assertEqual(r.returncode, 1)
        self.assertIn("idle wakeups/s", r.stdout.split("FAIL")[1])
        self.assertIn("10.00x", r.stdout)

    def test_summary_line_without_images(self):
        r = self.run_parity({"dakota": (1, 2, 10, 2), "ohio": (1.4, 20, 14, 2.9)})
        line = next(l for l in r.stdout.splitlines() if l.startswith("SUMMARY"))
        self.assertIn("idle_cpu=1.40/1.00=1.40x", line)
        self.assertIn("idle_wake=20.00/2.00=10.00x", line)
        self.assertIn("overview_cpu=14.00/10.00=1.40x", line)
        self.assertIn("appgrid_cpu=2.90/2.00=1.45x", line)
        self.assertIn("flips_gnome=15 flips_tuna=15", line)
        self.assertNotIn("image_", line)
        self.assertLess(r.stdout.index("SUMMARY"), r.stdout.index("FAIL"))

    def test_summary_line_with_images(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(d, {"dakota": (1, 2, 10, 2), "ohio": (1, 2, 10, 2)})
            (Path(d) / "dakota-1" / "image.txt").write_text("ghcr.io/x/dakota@sha256:" + "ab" * 32 + "\n")
            (Path(d) / "ohio-1" / "image.txt").write_text("ghcr.io/x/ohio:testing\n")
            r = subprocess.run([sys.executable, str(HERE / "bench_parity.py"), d], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        line = next(l for l in r.stdout.splitlines() if l.startswith("SUMMARY"))
        self.assertIn("image_gnome=abababababab", line)
        self.assertIn("image_tuna=", line)
        self.assertLess(r.stdout.index("SUMMARY"), r.stdout.index("PASS"))

    def test_top_contributors(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(d, {"dakota": (1, 2, 10, 2), "ohio": (1, 2, 10, 2)})
            path = Path(d) / "ohio-1" / "summary.json"
            j = json.loads(path.read_text())
            j["phases"][0]["desktop"].update(
                by_process=[{"process": "tuna-ext-tailscale", "cpu_s": 0.1, "wakeups": 3000},
                            {"process": "tuna-compositor", "cpu_s": 1.2, "wakeups": 600}],
                by_thread=[{"process": "tuna-compositor", "thread": "llvmpipe", "cpu_s": 1.0, "wakeups": 90}])
            path.write_text(json.dumps(j))
            r = subprocess.run([sys.executable, str(HERE / "bench_parity.py"), d], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        lines = r.stdout.splitlines()
        top = [l for l in lines if l.startswith("TOP ")]
        self.assertEqual(top, [
            "TOP idle1 processes: cpu_s tuna-compositor=1.20 tuna-ext-tailscale=0.10"
            " | wakeups tuna-ext-tailscale=3000 tuna-compositor=600",
            "TOP idle1 threads: cpu_s tuna-compositor/llvmpipe=1.00 | wakeups tuna-compositor/llvmpipe=90"])
        self.assertEqual(lines.index(top[-1]) + 1, next(i for i, l in enumerate(lines) if l.startswith("SUMMARY")))

    def test_blur_off_control_is_printed_and_never_gates(self):
        with tempfile.TemporaryDirectory() as d:
            # The control is far over budget: it must not count.
            self.tree(d, {"dakota": (1, 2, 10, 2), "ohio": (1, 2, 14, 2)})
            path = Path(d) / "ohio-1" / "summary.json"
            j = json.loads(path.read_text())
            j["meta"] = {"tuna_version": "1.2.3+gabc"}
            j["controls"] = {"overview_blur_off": {"applied": True, "desktop": {"cpu_s": 90.5},
                                                   "workload": {"flips_total": 640}}}
            j["phases"][1]["workload"]["flips_total"] = 770
            path.write_text(json.dumps(j))
            r = subprocess.run([sys.executable, str(HERE / "bench_parity.py"), d], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        lines = r.stdout.splitlines()
        at = next(i for i, l in enumerate(lines) if l.startswith("SUMMARY"))
        self.assertEqual(lines[at + 1], "CONTROL overview blur off (tuna, not budgeted): cpu_s=90.50"
                                        " (blur on 14.00) flips=640 (blur on 770) runs=1/1")
        self.assertIn("tuna_version=1.2.3+gabc", lines[at])

    def test_blur_off_control_that_did_not_apply_gives_no_figures(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(d, {"dakota": (1, 2, 10, 2), "ohio": (1, 2, 10, 2)})
            path = Path(d) / "ohio-1" / "summary.json"
            j = json.loads(path.read_text())
            j["controls"] = {"overview_blur_off": {"applied": False, "desktop": {"cpu_s": 9.0}}}
            path.write_text(json.dumps(j))
            r = subprocess.run([sys.executable, str(HERE / "bench_parity.py"), d], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("CONTROL overview blur off (tuna, not budgeted): no valid run (0/1)", r.stdout)

    def test_missing(self):
        self.assertEqual(self.run_parity({"dakota": (1, 2, 10, 2)}).returncode, 2)
        with tempfile.TemporaryDirectory() as d:
            self.tree(d, {"dakota": (1, 2, 10, 2), "ohio": (1, 2, 10, 2)})
            s = Path(d) / "ohio-1" / "summary.json"
            j = json.loads(s.read_text())
            j["phases"] = j["phases"][:1]
            s.write_text(json.dumps(j))
            r = subprocess.run([sys.executable, str(HERE / "bench_parity.py"), d], capture_output=True, text=True)
        self.assertEqual(r.returncode, 2)
        self.assertIn("metric missing", r.stderr)


if __name__ == "__main__":
    unittest.main()
