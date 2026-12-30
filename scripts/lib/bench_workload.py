#!/usr/bin/env python3
"""Desktop workload and sampler shared by the VM and real-hardware benchmarks.

Runs as root on the machine whose desktop is measured (a QEMU guest booted by
scripts/bench-vs-gnome, or himachal through scripts/himachal-bench.sh). It
drives the logged-in session of --user through a uinput keyboard and mouse,
the same way on GNOME Shell and on Tuna, and records per phase:

  * the desktop's processes (GNOME: gnome-shell, its Xwayland and helpers;
    Tuna: every tuna-* process, runa-tuna and its Xwayland): PSS, RSS and USS from
    /proc/PID/smaps_rollup, CPU time (utime, stime) and context switches;
  * the same for ibus and for every process of the user (the whole session);
  * the system: MemAvailable, used memory, CPU busy time (/proc/stat),
    interrupts and context switches per second;
  * wakeups per second of those processes: voluntary context switches
    summed over all their threads (a thread that sleeps voluntarily is
    woken again once), which needs nothing from the kernel beyond /proc, so
    it works on GNOME OS (no hist triggers) and Fedora alike; and, in the
    idle phases, powertop's system and per-process wakeups where powertop
    is installed;
  * with --power: RAPL energy per domain and battery power, once a second,
    and from debugfs what keeps the package awake: package C-state residency
    over the phase, and the i915 FBC and eDP PSR status ("unreadable" where
    debugfs or the file is absent).

Only the standard library is used, so the one file can be copied anywhere.
The input code is extended from the uinput keyboard in himachal's
/tmp/keys.py.

Phases (docs/benchmarks.md has the rationale):
  idle1     --idle-seconds of nothing, after the session settled
  overview  --overview-cycles of Super (open) / Super (close)
  windows   --windows GTK windows opened one by one, then closed
  appgrid   --appgrid-cycles of Super+A, wheel and Page Down/Up, Super+A
  typing    --type-seconds of typing into a maximised GTK text editor
  spinner   --spinner-seconds with one small window that redraws a text
            spinner ten times a second, as a terminal spinner does
  scroll    --paint-seconds with a fullscreen window that scrolls, a new
            frame for every frame callback
  repaint   the same, every pixel changing instead
  small_damage
            the same, only a 60x60 patch changing (the control)
  idle2     --idle-seconds of nothing again

Writes into --out: summary.json, samples.csv (one row a second) and
processes.json (per-process memory at the end of each phase).
"""
import argparse
import fcntl
import itertools
import json
import math
import mmap
import os
import pwd
import re
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

PAGE = os.sysconf("SC_PAGE_SIZE")
HZ = os.sysconf("SC_CLK_TCK")
CLOCK_MONOTONIC = 1
PAINT_PHASES = ("scroll", "repaint", "small_damage")
PHASES = ("idle1", "overview", "windows", "appgrid", "typing", "spinner", *PAINT_PHASES, "idle2")

# ---------------------------------------------------------------- uinput ---

UI_SET_EVBIT = 0x40045564
UI_SET_KEYBIT = 0x40045565
UI_SET_RELBIT = 0x40045566
UI_DEV_SETUP = 0x405C5503
UI_DEV_CREATE = 0x5501
UI_DEV_DESTROY = 0x5502
EV_SYN, EV_KEY, EV_REL = 0, 1, 2
REL_X, REL_Y, REL_WHEEL = 0, 1, 8
BTN_LEFT = 0x110
KEY = {
    "esc": 1, "1": 2, "2": 3, "3": 4, "4": 5, "5": 6, "6": 7, "7": 8, "8": 9, "9": 10, "0": 11,
    "minus": 12, "equal": 13, "backspace": 14, "tab": 15,
    "q": 16, "w": 17, "e": 18, "r": 19, "t": 20, "y": 21, "u": 22, "i": 23, "o": 24, "p": 25,
    "enter": 28, "ctrl": 29, "a": 30, "s": 31, "d": 32, "f": 33, "g": 34, "h": 35, "j": 36,
    "k": 37, "l": 38, "shift": 42, "z": 44, "x": 45, "c": 46, "v": 47, "b": 48, "n": 49,
    "m": 50, "comma": 51, "dot": 52, "slash": 53, "alt": 56, "space": 57, "f4": 62,
    "home": 102, "up": 103, "pageup": 104, "left": 105, "right": 106, "end": 107,
    "down": 108, "pagedown": 109, "delete": 111, "super": 125,
}
CHAR = {" ": "space", ".": "dot", ",": "comma", "\n": "enter", "-": "minus"}


class UInput:
    """One virtual device; keys and relative axes chosen by the caller."""

    def __init__(self, name, keys, rels=()):
        self.fd = os.open("/dev/uinput", os.O_WRONLY | os.O_NONBLOCK)
        self.held = set()
        fcntl.ioctl(self.fd, UI_SET_EVBIT, EV_KEY)
        for code in keys:
            fcntl.ioctl(self.fd, UI_SET_KEYBIT, code)
        if rels:
            fcntl.ioctl(self.fd, UI_SET_EVBIT, EV_REL)
            for code in rels:
                fcntl.ioctl(self.fd, UI_SET_RELBIT, code)
        # struct uinput_setup: input_id (bustype, vendor, product, version),
        # name[80], ff_effects_max. BUS_VIRTUAL.
        fcntl.ioctl(self.fd, UI_DEV_SETUP, struct.pack("HHHH80sI", 0x06, 0x1234, 0x5678, 1, name.encode(), 0))
        fcntl.ioctl(self.fd, UI_DEV_CREATE)

    def emit(self, etype, code, value):
        now = time.time()
        os.write(self.fd, struct.pack("llHHi", int(now), int((now % 1) * 1e6), etype, code, value))

    def sync(self):
        self.emit(EV_SYN, 0, 0)

    def key(self, code, down):
        self.emit(EV_KEY, code, 1 if down else 0)
        self.sync()
        (self.held.add if down else self.held.discard)(code)

    def close(self):
        if self.fd is None:
            return
        try:
            for code in list(self.held):  # never leave a key or button down
                self.key(code, False)
            fcntl.ioctl(self.fd, UI_DEV_DESTROY)
        finally:
            os.close(self.fd)
            self.fd = None


class Input:
    def __init__(self):
        self.kbd = UInput("bench-virtual-keyboard", range(1, 256))
        self.mouse = UInput("bench-virtual-mouse", (BTN_LEFT, BTN_LEFT + 1, BTN_LEFT + 2), (REL_X, REL_Y, REL_WHEEL))
        time.sleep(2.0)  # let the compositor's libinput pick both devices up

    def combo(self, spec, hold=0.03):
        codes = [KEY[k] for k in spec.split("+")]
        for c in codes:
            self.kbd.key(c, True)
            time.sleep(hold)
        for c in reversed(codes):
            self.kbd.key(c, False)
            time.sleep(hold)

    def type_char(self, ch):
        if ch.isupper():
            self.combo("shift+" + ch.lower())
        else:
            self.combo(CHAR.get(ch, ch))

    def move(self, dx, dy, steps, pause=0.01):
        for _ in range(steps):
            self.mouse.emit(EV_REL, REL_X, dx)
            self.mouse.emit(EV_REL, REL_Y, dy)
            self.mouse.sync()
            time.sleep(pause)

    def centre(self):
        """Pointer to the bottom-right corner (no hot corner on either
        desktop), then slowly back towards the middle. Slow motion keeps
        pointer acceleration near 1, so it ends near the centre; the editor is
        maximised, so near is enough."""
        self.move(60, 60, 60, 0.004)
        self.move(-3, -2, 300, 0.008)

    def click(self):
        self.mouse.key(BTN_LEFT, True)
        time.sleep(0.06)
        self.mouse.key(BTN_LEFT, False)

    def wheel(self, notches):
        step = 1 if notches > 0 else -1
        for _ in range(abs(notches)):
            # REL_WHEEL > 0 scrolls up; we pass "down" as positive.
            self.mouse.emit(EV_REL, REL_WHEEL, -step)
            self.mouse.sync()
            time.sleep(0.35)

    def close(self):
        for dev in (self.kbd, self.mouse):
            try:
                dev.close()
            except OSError:
                pass


# ------------------------------------------------------------- /proc read ---

def read(path, default=""):
    try:
        with open(path) as f:
            return f.read()
    except OSError:
        return default


def monotonic_us():
    return int(time.clock_gettime(CLOCK_MONOTONIC) * 1e6)


def boot_seconds_of_start(stat_fields):
    return int(stat_fields[19]) / HZ  # starttime, field 22


def proc_stat(pid):
    raw = read(f"/proc/{pid}/stat")
    if not raw:
        return None
    rest = raw[raw.rfind(")") + 2:].split()
    # rest[0] is field 3 (state): utime is field 14, stime 15, starttime 22.
    return {"utime": int(rest[11]), "stime": int(rest[12]), "start": int(rest[19])}


def thread_switches(pid):
    """Voluntary and involuntary context switches summed over every live
    thread of PID (/proc/PID/status alone counts only the main thread)."""
    vol = invol = 0
    try:
        tids = os.listdir(f"/proc/{pid}/task")
    except OSError:
        return None
    for tid in tids:
        for line in read(f"/proc/{pid}/task/{tid}/status").splitlines():
            if line.startswith("voluntary_ctxt_switches:"):
                vol += int(line.split()[1])
            elif line.startswith("nonvoluntary_ctxt_switches:"):
                invol += int(line.split()[1])
    return vol, invol


def thread_stats(pid):
    """{tid: (name, CPU ticks, voluntary switches)} of PID's live threads."""
    out = {}
    try:
        tids = os.listdir(f"/proc/{pid}/task")
    except OSError:
        return out
    for tid in tids:
        stat = read(f"/proc/{pid}/task/{tid}/stat")
        if not stat:
            continue
        rest = stat[stat.rfind(")") + 2:].split()
        name = stat[stat.find("(") + 1:stat.rfind(")")]
        vol = 0
        for line in read(f"/proc/{pid}/task/{tid}/status").splitlines():
            if line.startswith("voluntary_ctxt_switches:"):
                vol = int(line.split()[1])
        out[tid] = (name, int(rest[11]) + int(rest[12]), vol)
    return out


def proc_status(pid):
    out = {}
    for line in read(f"/proc/{pid}/status").splitlines():
        key, _, value = line.partition(":")
        if key in ("Uid", "Tgid", "PPid"):
            out[key] = int(value.split()[0])
        elif key in ("voluntary_ctxt_switches", "nonvoluntary_ctxt_switches"):
            out[key] = int(value)
    return out


def smaps(pid):
    """KiB: rss, pss, uss (private clean + dirty), swap_pss."""
    vals = {}
    for line in read(f"/proc/{pid}/smaps_rollup").splitlines()[1:]:
        key, _, value = line.partition(":")
        parts = value.split()
        if parts and parts[0].isdigit():
            vals[key] = int(parts[0])
    if not vals:
        return None
    return {"rss": vals.get("Rss", 0), "pss": vals.get("Pss", 0),
            "uss": vals.get("Private_Clean", 0) + vals.get("Private_Dirty", 0),
            "swap_pss": vals.get("SwapPss", 0)}


def exe_link(pid):
    """The name of PID's executable, or None once it has exited."""
    try:
        return os.path.basename(os.readlink(f"/proc/{pid}/exe")).removesuffix(" (deleted)")
    except OSError:
        return None


def exe_name(pid):
    return exe_link(pid) or read(f"/proc/{pid}/comm").strip()


def cmdline(pid):
    return read(f"/proc/{pid}/cmdline").replace("\0", " ").strip()


GNOME_CORE = {"gnome-shell", "Xwayland", "mutter-x11-frames", "gnome-shell-calendar-server",
              "gnome-shell-portal-helper"}
# Tuna's shell: Runa, or the GTK shell where Runa can't draw (ADR 0027).
TUNA_SHELLS = ("runa-tuna", "tuna-shell-gtk")
# First-run assistants: an open one is a window that only one side would have.
SETUP_ASSISTANTS = ("gnome-initial-setup", "tuna-setup")
IBUS = re.compile(r"^ibus(-|$)")
SESSION_MANAGER = re.compile(r"^(gnome-session.*|tuna-session)$")


def classify(name, args, desktop):
    """'desktop', 'session-manager', 'ibus' or None for a process of the
    session user. The session managers (gnome-session, tuna-session) are a
    group of their own so the desktop groups compare the same roles: the
    compositor, the shell, Xwayland and the shell's helpers."""
    if name in ("gjs", "gjs-console") and "org.gnome.Shell." in args:
        return "desktop"  # gnome-shell's Notifications and ScreenSaver services
    if SESSION_MANAGER.match(name):
        return "session-manager"
    if desktop == "gnome" and name in GNOME_CORE:
        return "desktop"
    if desktop == "tuna" and ((name.startswith("tuna-") and name != "tuna-greeter")
                              or name in TUNA_SHELLS or name == "Xwayland"):
        return "desktop"
    if IBUS.match(name):
        return "ibus"
    return None


def user_processes(uid):
    for entry in os.listdir("/proc"):
        if not entry.isdigit():
            continue
        try:
            if os.stat(f"/proc/{entry}").st_uid == uid:
                yield int(entry)
        except OSError:
            continue


def detect_desktop(uid):
    names = {exe_name(pid) for pid in user_processes(uid)}
    if "gnome-shell" in names:
        return "gnome"
    if "tuna-compositor" in names:
        return "tuna"
    return None


def cpu_totals():
    fields = read("/proc/stat").splitlines()
    out = {}
    for line in fields:
        parts = line.split()
        if not parts:
            continue
        if parts[0] == "cpu":
            nums = [int(x) for x in parts[1:]]
            idle = nums[3] + (nums[4] if len(nums) > 4 else 0)
            # guest and guest_nice are already inside user and nice.
            total = sum(nums[:8])
            out["busy"] = total - idle
            out["total"] = total
        elif parts[0] == "ctxt":
            out["ctxt"] = int(parts[1])
        elif parts[0] == "intr":
            out["intr"] = int(parts[1])
    return out


def meminfo():
    out = {}
    for line in read("/proc/meminfo").splitlines():
        key, _, value = line.partition(":")
        if key in ("MemTotal", "MemAvailable", "MemFree", "Cached", "SwapTotal", "SwapFree"):
            out[key] = int(value.split()[0])
    return out


# ----------------------------------------------------------------- power ---

DEBUGFS = Path("/sys/kernel/debug")
UNREADABLE = "unreadable"
NOT_SAMPLED = "not sampled"
DISPLAY_FILES = ("i915_fbc_status", "i915_edp_psr_status")


def package_cstates(debugfs=DEBUGFS):
    """Residency counter of each package C-state from intel_pmc_core, e.g.
    {"C2": 6699, "C10": 0}, or "unreadable"."""
    text = read(Path(debugfs) / "pmc_core/package_cstate_show")
    found = re.findall(r"C(\d+)\s*:\s*(0x[0-9a-fA-F]+|\d+)", text)
    return {f"C{n}": int(v, 0) for n, v in found} or UNREADABLE


def cstate_delta(a, b):
    """What a phase added to each counter, and the deepest state entered: 0
    when no counter advanced, so the package never left C0."""
    if UNREADABLE in (a, b):
        return {"package_cstates": UNREADABLE, "deepest_package_cstate": UNREADABLE}
    delta = {k: v - a.get(k, 0) for k, v in b.items()}
    return {"package_cstates": delta,
            "deepest_package_cstate": max((int(k[1:]) for k, v in delta.items() if v > 0), default=0)}


def display_status(name, debugfs=DEBUGFS):
    """An i915 status file of the first DRM device that has it."""
    for path in sorted(Path(debugfs).glob(f"dri/*/{name}")):
        text = read(path).strip()
        if text:
            return text[:2000]
    return UNREADABLE


def display_statuses():
    return {name: display_status(name) for name in DISPLAY_FILES}


class Power:
    """RAPL energy counters and the battery, for --power on real hardware."""

    def __init__(self):
        self.domains = {}
        base = Path("/sys/class/powercap")
        for zone in sorted(base.glob("intel-rapl:*")):
            energy = zone / "energy_uj"
            if energy.exists():
                name = read(zone / "name").strip() or zone.name
                label = f"{zone.name}:{name}"
                self.domains[label] = (energy, int(read(zone / "max_energy_range_uj", "0") or 0))
        self.battery = None
        for bat in sorted(Path("/sys/class/power_supply").glob("BAT*")):
            if read(bat / "type").strip() == "Battery":
                self.battery = bat
                break
        self.last = {}
        self.total_uj = {k: 0 for k in self.domains}

    def on_ac(self):
        for supply in Path("/sys/class/power_supply").iterdir():
            if read(supply / "type").strip() == "Mains" and read(supply / "online").strip() == "1":
                return True
        return False

    def battery_w(self):
        if not self.battery:
            return None
        p = read(self.battery / "power_now").strip()
        if p:
            return int(p) / 1e6
        c, v = read(self.battery / "current_now").strip(), read(self.battery / "voltage_now").strip()
        if c and v:
            return int(c) * int(v) / 1e12
        return None

    def battery_energy_wh(self):
        if not self.battery:
            return None
        e = read(self.battery / "energy_now").strip()
        if e:
            return int(e) / 1e6
        c, v = read(self.battery / "charge_now").strip(), read(self.battery / "voltage_min_design").strip()
        return int(c) * int(v) / 1e12 if c and v else None

    def poll(self):
        """Accumulate wrapped counters; returns cumulative joules per domain."""
        for label, (path, wrap) in self.domains.items():
            try:
                now = int(read(path).strip())
            except ValueError:
                continue
            prev = self.last.get(label)
            if prev is not None:
                delta = now - prev
                if delta < 0 and wrap:
                    delta += wrap
                if delta >= 0:
                    self.total_uj[label] += delta
            self.last[label] = now
        return {k: v / 1e6 for k, v in self.total_uj.items()}


# --------------------------------------------------------------- sampler ---

class Sampler(threading.Thread):
    """One row a second: system counters, the desktop's CPU and context
    switches, and (every --mem-every seconds) memory."""

    def __init__(self, uid, desktop, power, mem_every, csv_path):
        super().__init__(daemon=True)
        self.uid, self.desktop, self.power = uid, desktop, power
        self.mem_every = mem_every
        self.lock = threading.Lock()
        self.stop_event = threading.Event()
        self.phase = "settle"
        self.procs = {}       # (pid, start) -> {"name", "group", "cpu", "vol", "invol"}
        self.rows = []
        self.csv = open(csv_path, "w")
        self.header = None
        self.last_mem = {}
        self.battery_w = []
        self.display = {}     # phase -> the latest FBC and PSR status in it
        self.ticks_in_phase = ("", 0)
        self.errors = []

    def display_due(self):
        """Counts this phase's ticks: True 5 s in and every 30 s after, while
        the load is up, and rarely: reading the i915 files wakes the GPU."""
        phase, n = self.ticks_in_phase
        n = n + 1 if phase == self.phase else 1
        self.ticks_in_phase = (self.phase, n)
        return n % 30 == 5

    def load_started(self):
        """For a phase whose load starts after an app maps: count from now,
        and drop what was read before."""
        with self.lock:
            self.ticks_in_phase = ("", 0)
            self.display.pop(self.phase, None)

    def scan(self):
        """Refresh the cumulative per-process counters of the session user."""
        seen = set()
        for pid in user_processes(self.uid):
            st = proc_stat(pid)
            if not st:
                continue
            key = (pid, st["start"])
            info = self.procs.get(key)
            if info is None:
                name = exe_name(pid)
                info = {"pid": pid, "name": name, "args": cmdline(pid)[:200],
                        "group": classify(name, cmdline(pid), self.desktop), "start": st["start"]}
                self.procs[key] = info
            elif (name := exe_link(pid)) and name != info["name"]:
                # Became another program in place: a fork that has now run
                # its own, or Runa giving way to the GTK shell.
                args = cmdline(pid)
                info.update(name=name, args=args[:200], group=classify(name, args, self.desktop))
            info["cpu"] = st["utime"] + st["stime"]
            info["utime"], info["stime"] = st["utime"], st["stime"]
            if info["group"]:
                # Threads that exited keep the last value seen; a counter
                # never goes backwards because one of them is gone.
                sw = thread_switches(pid)
                if sw:
                    info["vol"] = max(info.get("vol", 0), sw[0])
                    info["invol"] = max(info.get("invol", 0), sw[1])
                # A new dict each time, so snapshots keep theirs; exited
                # threads keep their last figures.
                info["threads"] = {**info.get("threads", {}), **thread_stats(pid)}
            info.setdefault("vol", 0)
            info.setdefault("invol", 0)
            info["alive"] = True
            seen.add(key)
        for key, info in self.procs.items():
            if key not in seen:
                info["alive"] = False
        return seen

    def memory(self):
        out = {}
        for key, info in self.procs.items():
            if info.get("alive"):
                m = smaps(info["pid"])
                if m:
                    out[key] = m
        self.last_mem = out
        return out

    def snapshot(self):
        with self.lock:
            self.scan()
            mem = self.memory()
            return {
                "t": monotonic_us(),
                "cpu": cpu_totals(),
                "mem": meminfo(),
                "procs": {k: dict(v) for k, v in self.procs.items()},
                "smaps": mem,
                "energy": self.power.poll() if self.power else None,
                "battery_wh": self.power.battery_energy_wh() if self.power else None,
                "cstates": package_cstates() if self.power else None,
            }

    def run(self):
        tick = 0
        while not self.stop_event.wait(1.0):
            tick += 1
            try:
                with self.lock:
                    self.scan()
                    mem = self.memory() if tick % self.mem_every == 0 else None
                    cpu, mi = cpu_totals(), meminfo()
                    row = {"t_us": monotonic_us(), "phase": self.phase,
                           "sys_busy_ticks": cpu["busy"], "sys_total_ticks": cpu["total"],
                           "ctxt": cpu["ctxt"], "intr": cpu["intr"],
                           "mem_available_kib": mi["MemAvailable"],
                           "mem_used_kib": mi["MemTotal"] - mi["MemAvailable"]}
                    desk = [v for v in self.procs.values() if v["group"] == "desktop"]
                    row["desktop_cpu_ticks"] = sum(v["cpu"] for v in desk)
                    row["desktop_ctx"] = sum(v["vol"] + v["invol"] for v in desk)
                    if mem is not None:
                        row["desktop_pss_kib"] = sum(m["pss"] for k, m in mem.items()
                                                     if self.procs[k]["group"] == "desktop")
                        row["session_pss_kib"] = sum(m["pss"] for m in mem.values())
                    if self.power:
                        for label, joules in self.power.poll().items():
                            row["energy_j:" + label] = round(joules, 6)
                        w = self.power.battery_w()
                        row["battery_w"] = w
                        row["on_ac"] = int(self.power.on_ac())
                        if w is not None:
                            self.battery_w.append((self.phase, w))
                        if self.phase in PHASES and self.display_due():
                            self.display[self.phase] = display_statuses()
                    self.rows.append(row)
                    self.write(row)
            except Exception as e:  # a sampling hiccup must not kill the run
                self.errors.append(repr(e))

    def write(self, row):
        if self.header is None:
            self.header = list(row.keys()) + ["desktop_pss_kib", "session_pss_kib"]
            self.header = list(dict.fromkeys(self.header))
            self.csv.write(",".join(self.header) + "\n")
        self.csv.write(",".join("" if row.get(k) is None else str(row.get(k)) for k in self.header) + "\n")
        self.csv.flush()

    def stop(self):
        self.stop_event.set()
        self.join(timeout=5)
        self.csv.close()


# ----------------------------------------------------- session and apps ---

def run(cmd, **kw):
    kw.setdefault("check", True)
    kw.setdefault("capture_output", True)
    kw.setdefault("text", True)
    kw.setdefault("timeout", 60)
    return subprocess.run(cmd, **kw)


def user_systemctl(user, *args, check=True):
    return run(["systemctl", "--user", "-M", f"{user}@", *args], check=check)


def session_environment(user):
    env = {}
    for line in user_systemctl(user, "show-environment").stdout.splitlines():
        key, _, value = line.partition("=")
        env[key] = value
    return env


def graphical_session(user, uid):
    """The user's graphical logind session and its creation time."""
    out = run(["loginctl", "list-sessions", "--no-legend"]).stdout
    best = None
    for line in out.splitlines():
        parts = line.split()
        if len(parts) < 3 or parts[2] != user:
            continue
        sid = parts[0]
        props = {}
        for prop in run(["loginctl", "show-session", sid, "-p", "Type", "-p", "Class", "-p", "Service",
                         "-p", "TimestampMonotonic", "-p", "Timestamp", "-p", "Active"]).stdout.splitlines():
            k, _, v = prop.partition("=")
            props[k] = v
        if props.get("Type") in ("wayland", "x11") and props.get("Class", "user") == "user":
            props["Id"] = sid
            if best is None or props.get("Active") == "yes":
                best = props
    return best


def unit_entered_us(user, unit):
    out = user_systemctl(user, "show", unit, "-p", "ActiveEnterTimestampMonotonic", check=False).stdout
    m = re.search(r"=(\d+)", out)
    return int(m.group(1)) if m and int(m.group(1)) > 0 else None


def wait_ready(user, uid, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            sess = graphical_session(user, uid)
            entered = unit_entered_us(user, "graphical-session.target") if sess else None
            if sess and entered and detect_desktop(uid):
                return sess, entered
        except (subprocess.SubprocessError, OSError):
            pass
        time.sleep(2)
    raise SystemExit(f"no graphical session for {user} reached graphical-session.target within {timeout}s")


WINDOW_APP = r'''
import itertools, os, sys, signal
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import Gtk, GLib
try:
    gi.require_version("Adw", "1")
    from gi.repository import Adw
except (ValueError, ImportError):
    Adw = None
mode, tag, marker = sys.argv[1], sys.argv[2], sys.argv[3]
if mode == "inhibit":
    # Hold an idle (8) and suspend (4) inhibitor on org.gnome.SessionManager
    # (gnome-session on GNOME, the compositor on Tuna) while the benchmark
    # runs, so neither desktop blanks, locks or suspends in an idle phase.
    # It goes away with this process: nothing persistent changes.
    from gi.repository import Gio
    loop = GLib.MainLoop()
    try:
        bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        cookie = bus.call_sync("org.gnome.SessionManager", "/org/gnome/SessionManager",
                               "org.gnome.SessionManager", "Inhibit",
                               GLib.Variant("(susu)", ("org.tuna.Bench", 0, "desktop benchmark", 12)),
                               GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]
        result = f"cookie {cookie}"
    except GLib.Error as e:
        result = f"error {e.message}"
    with open(marker, "w") as f:
        f.write(result + "\n")
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, loop.quit)
    loop.run()
    sys.exit(0)
App = Adw.Application if Adw else Gtk.Application
app = App(application_id="org.tuna.Bench." + mode.capitalize() + tag, flags=0)
state = {"buf": None}
def done(*_):
    if state["buf"] is not None:
        with open(marker + ".chars", "w") as f:
            f.write(str(state["buf"].get_char_count()))
    app.quit()
def activate(app):
    win = (Adw.ApplicationWindow if Adw else Gtk.ApplicationWindow)(application=app)
    win.set_title(f"Bench {mode} {tag}")
    win.set_default_size(*((240, 120) if mode == "spinner" else (900, 640)))
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    header = Adw.HeaderBar() if Adw else Gtk.HeaderBar()
    if Adw:
        box.append(header)
    else:
        win.set_titlebar(header)
    if mode == "editor":
        view = Gtk.TextView(monospace=True, wrap_mode=Gtk.WrapMode.WORD_CHAR, vexpand=True)
        state["buf"] = view.get_buffer()
        scroll = Gtk.ScrolledWindow(vexpand=True)
        scroll.set_child(view)
        box.append(scroll)
        win.maximize()
        win.connect("map", lambda *_: view.grab_focus())
    elif mode == "spinner":
        # A terminal spinner: one glyph changes every 100 ms, whatever the
        # desktop's animation setting.
        glyph = Gtk.Label(label="|", vexpand=True)
        frames = itertools.cycle("/-\\|")
        def tick():
            glyph.set_label(next(frames))
            return True
        GLib.timeout_add(100, tick)
        box.append(glyph)
    else:
        listbox = Gtk.ListBox()
        for i in range(60):
            row = Gtk.Box(spacing=12, margin_top=6, margin_bottom=6, margin_start=12)
            row.append(Gtk.Image.new_from_icon_name("folder-symbolic"))
            row.append(Gtk.Label(label=f"Row {i} of window {tag}", xalign=0))
            listbox.append(row)
        scroll = Gtk.ScrolledWindow(vexpand=True)
        scroll.set_child(listbox)
        box.append(scroll)
    if Adw:
        win.set_content(box)
    else:
        win.set_child(box)
    def mapped(*_):
        with open(marker, "w") as f:
            f.write("mapped\n")
    win.connect("map", mapped)
    win.present()
app.connect("activate", activate)
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, done)
sys.exit(app.run([]))
'''


class Apps:
    """GTK helper windows started in the session through its user manager."""

    def __init__(self, user, uid):
        self.user, self.uid = user, uid
        self.dir = Path(tempfile.mkdtemp(prefix="tuna-bench-"))
        os.chmod(self.dir, 0o755)
        self.script = self.dir / "bench_app.py"
        self.script.write_text(WINDOW_APP)
        self.marks = self.dir / "marks"
        self.marks.mkdir()
        os.chown(self.marks, uid, -1)
        self.paint_script = self.dir / "bench_paint.py"
        shutil.copyfile(__file__, self.paint_script)
        self.paint_script.chmod(0o644)
        self.units = []
        env = session_environment(user)
        self.setenv = [f"--setenv={k}={env[k]}" for k in ("WAYLAND_DISPLAY", "DISPLAY", "XDG_RUNTIME_DIR",
                                                           "DBUS_SESSION_BUS_ADDRESS", "XDG_CURRENT_DESKTOP")
                       if k in env]
        self.setenv.append("--setenv=GDK_BACKEND=wayland")

    def start(self, mode, tag):
        unit = f"tuna-bench-{mode}-{tag}"
        marker = self.marks / f"{mode}-{tag}"
        user_systemctl(self.user, "reset-failed", unit + ".service", check=False)
        args = ([str(self.paint_script), "--client", mode, str(marker)] if mode in PAINT_PHASES
                else [str(self.script), mode, str(tag), str(marker)])
        run(["systemd-run", "--user", "-M", f"{self.user}@", "--collect", "--quiet", f"--unit={unit}",
             *self.setenv, "/usr/bin/python3", *args])
        self.units.append(unit)
        return marker

    def stop(self, unit=None):
        units = [unit] if unit else list(self.units)
        for u in units:
            user_systemctl(self.user, "stop", u + ".service", check=False)
            if u in self.units:
                self.units.remove(u)

    def screensaver_active(self):
        """org.gnome.ScreenSaver.GetActive as the session answers it."""
        r = run(["systemd-run", "--user", "-M", f"{self.user}@", "--wait", "--pipe", "--quiet", *self.setenv,
                 "gdbus", "call", "--session", "--dest", "org.gnome.ScreenSaver", "--object-path",
                 "/org/gnome/ScreenSaver", "--method", "org.gnome.ScreenSaver.GetActive"], check=False, timeout=20)
        out = (r.stdout or r.stderr).strip()
        return {"(true,)": True, "(false,)": False}.get(out, out[:120])

    def mapped(self, marker):
        return Path(marker).exists()

    def running(self, unit):
        return user_systemctl(self.user, "is-active", unit + ".service", check=False).stdout.strip() == "active"

    def close(self):
        self.stop()
        shutil.rmtree(self.dir, ignore_errors=True)


# ---------------------------------------------------------- paint client ---
# A Wayland client of its own, on wl_shm, for the scroll, repaint and
# small_damage phases: unlike a toolkit, it says exactly what it damaged, and
# it sees when each frame callback arrives.

PATCH = 60
# Close greys: a whole screen flashing between far colours is a seizure hazard.
GREYS = tuple(bytes((v, v, v, 0xFF)) for v in (0x60, 0x62, 0x64, 0x66))
SCROLL_STEP, SCROLL_ROW, SCROLL_PERIOD = 8, 24, 384


def wl_string(text):
    raw = text.encode() + b"\0"
    return struct.pack("<I", len(raw)) + raw + b"\0" * (-len(raw) % 4)


def scroll_page(width, height):
    """Lines of "text" (blocks of differing lengths), one period taller than
    the window, so any offset below the period is a slice of it."""
    light, dark = b"\xe0\xe0\xe0\xff", b"\x30\x30\x30\xff"
    blank = light * width
    lines = []
    for n in range(SCROLL_PERIOD // SCROLL_ROW):
        word = dark * (20 + n * 13 % 60) + light * 12
        used = width * (40 + n * 37 % 55) // 100
        line = (word * (used * 4 // len(word) + 1))[:used * 4]
        lines.append(line + light * (width - used))
    return b"".join(lines[y % SCROLL_PERIOD // SCROLL_ROW] if y % SCROLL_ROW < 14 else blank
                    for y in range(height + SCROLL_PERIOD))


class PaintClient:
    """One fullscreen window that commits a frame, waits for its frame
    callback, and commits the next, until .stop is set."""

    def __init__(self, mode):
        path = os.path.join(os.environ.get("XDG_RUNTIME_DIR", ""), os.environ.get("WAYLAND_DISPLAY") or "wayland-0")
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)
        self.mode, self.stop = mode, False
        self.ids = itertools.count(2)  # 1 is wl_display
        self.handlers = {1: self.on_display}
        self.inbox = b""
        self.globals = {}
        self.size, self.fullscreen, self.configured = (1280, 720), False, False
        self.buffers = []  # [wl_buffer, offset, free]
        self.memory, self.drawn_size = None, None
        self.full_damage = False  # the next commit is the first at its size

    def new(self, handler=None):
        oid = next(self.ids)
        self.handlers[oid] = handler
        return oid

    def send(self, oid, opcode, payload=b"", fds=()):
        msg = struct.pack("<II", oid, (8 + len(payload)) << 16 | opcode) + payload
        if fds:
            socket.send_fds(self.sock, [msg], list(fds))
        else:
            self.sock.sendall(msg)

    def dispatch(self):
        if not select.select([self.sock], [], [], 0.2)[0]:
            return
        chunk = self.sock.recv(65536)
        if not chunk:
            raise ConnectionError("the compositor closed the connection")
        self.inbox += chunk
        while len(self.inbox) >= 8:
            oid, head = struct.unpack_from("<II", self.inbox)
            if len(self.inbox) < head >> 16:
                break
            body, self.inbox = self.inbox[8:head >> 16], self.inbox[head >> 16:]
            handler = self.handlers.get(oid)
            if handler:
                handler(head & 0xFFFF, body)

    def on_display(self, opcode, body):
        if opcode == 0:  # error
            raise RuntimeError(f"wl_display error: {body[12:].split(bytes(1))[0].decode(errors='replace')}")

    def on_global(self, opcode, body):
        if opcode == 0:
            name, length = struct.unpack_from("<II", body)
            version, = struct.unpack_from("<I", body, len(body) - 4)
            self.globals[body[8:7 + length].decode()] = (name, version)

    def on_toplevel(self, opcode, body):
        if opcode == 0:  # configure: width, height, states
            width, height, length = struct.unpack_from("<iiI", body)
            self.fullscreen = 2 in struct.unpack_from(f"<{length // 4}I", body, 12)
            if width > 0 and height > 0:
                self.size = (width, height)
        elif opcode == 1:  # close
            self.stop = True

    def bind(self, registry, interface, version, handler=None):
        name, offered = self.globals[interface]
        oid = self.new(handler)
        self.send(registry, 0, struct.pack("<I", name) + wl_string(interface)
                  + struct.pack("<II", min(version, offered), oid))
        return oid

    def setup(self):
        registry, done = self.new(self.on_global), []
        self.send(1, 1, struct.pack("<I", registry))
        self.send(1, 0, struct.pack("<I", self.new(lambda *_: done.append(True))))
        while not done and not self.stop:
            self.dispatch()
        compositor = self.bind(registry, "wl_compositor", 4)  # 4 has damage_buffer
        self.shm = self.bind(registry, "wl_shm", 1)
        wm = self.bind(registry, "xdg_wm_base", 1)
        self.handlers[wm] = lambda op, body: self.send(wm, 3, body) if op == 0 else None  # ping, pong
        self.surface = self.new()
        self.send(compositor, 0, struct.pack("<I", self.surface))

        def on_xdg_surface(opcode, body):
            self.send(xdg, 4, body)  # ack_configure
            self.configured = True

        xdg = self.new(on_xdg_surface)
        self.send(wm, 2, struct.pack("<II", xdg, self.surface))
        toplevel = self.new(self.on_toplevel)
        self.send(xdg, 1, struct.pack("<I", toplevel))
        self.send(toplevel, 2, wl_string(f"Bench {self.mode}"))
        self.send(toplevel, 3, wl_string("org.tuna.Bench.Paint"))
        self.send(toplevel, 11, struct.pack("<I", 0))  # set_fullscreen
        self.send(self.surface, 6)  # commit, without a buffer
        while not self.configured and not self.stop:
            self.dispatch()

    def allocate(self):
        """Three buffers of the configured size and the frames drawn into them."""
        for buf in self.buffers:
            self.send(buf[0], 0)  # destroy
        if self.memory:
            self.memory.close()
        width, height = self.drawn_size = self.size
        stride = width * 4
        self.frame_bytes = stride * height
        fd = os.memfd_create("tuna-bench-paint")
        os.ftruncate(fd, 3 * self.frame_bytes)
        self.memory = mmap.mmap(fd, 3 * self.frame_bytes)
        pool = self.new()
        self.send(self.shm, 0, struct.pack("<Ii", pool, 3 * self.frame_bytes), fds=[fd])
        os.close(fd)
        self.buffers = []
        for i in range(3):
            buf = [self.new(), i * self.frame_bytes, True]
            self.handlers[buf[0]] = lambda op, _body, b=buf: b.__setitem__(2, True)  # release
            self.send(pool, 0, struct.pack("<IiiiiI", buf[0], buf[1], width, height, stride, 1))  # XRGB8888
            self.buffers.append(buf)
        self.send(pool, 1)  # destroy; the buffers keep the memory
        self.full_damage = True
        if self.mode == "scroll":
            self.page = memoryview(scroll_page(width, height))
        elif self.mode == "repaint":
            self.frames = [grey * (width * height) for grey in GREYS]
        else:
            for buf in self.buffers:
                self.memory[buf[1]:buf[1] + self.frame_bytes] = GREYS[0] * (width * height)

    def draw(self, buf, n):
        """Paint frame N into BUF: the damaged rectangle, in buffer pixels."""
        width, height = self.drawn_size
        offset = buf[1]
        if self.mode == "scroll":
            start = n * SCROLL_STEP % SCROLL_PERIOD * width * 4
            self.memory[offset:offset + self.frame_bytes] = self.page[start:start + self.frame_bytes]
        elif self.mode == "repaint":
            self.memory[offset:offset + self.frame_bytes] = self.frames[n % len(self.frames)]
        else:
            x, y = (width - PATCH) // 2, (height - PATCH) // 2
            row = GREYS[1 + n % 3] * PATCH
            for line in range(y, y + PATCH):
                at = offset + (line * width + x) * 4
                self.memory[at:at + len(row)] = row
            return x, y, PATCH, PATCH
        return 0, 0, width, height

    def paint(self, updates, first=lambda: None):
        """Commit frames until stopped, appending [commit, callback] times
        (CLOCK_MONOTONIC, microseconds) to UPDATES."""
        for n in itertools.count():
            # A configure can arrive while waiting for a buffer, so the size
            # is checked again after every wait.
            while not self.stop:
                if self.drawn_size != self.size:
                    self.allocate()
                if any(b[2] for b in self.buffers):
                    break
                self.dispatch()
            if self.stop:
                return
            buf = next(b for b in self.buffers if b[2])
            damage = self.draw(buf, n)
            if self.full_damage:
                damage = (0, 0, *self.drawn_size)
            buf[2] = self.full_damage = False
            done = []
            callback = self.new(lambda *_: done.append(monotonic_us()))
            self.send(self.surface, 1, struct.pack("<Iii", buf[0], 0, 0))  # attach
            self.send(self.surface, 9, struct.pack("<iiii", *damage))  # damage_buffer
            self.send(self.surface, 3, struct.pack("<I", callback))  # frame
            committed = monotonic_us()
            self.send(self.surface, 6)  # commit
            while not done and not self.stop:
                self.dispatch()
            if done:
                del self.handlers[callback]
                updates.append([committed, done[0]])
                if len(updates) == 1:
                    first()


def paint_client(mode, marker):
    """Run as the session user (bench_workload.py --client MODE MARKER):
    MARKER appears after the first frame callback, and MARKER.json is written
    on SIGTERM."""
    client = PaintClient(mode)
    signal.signal(signal.SIGTERM, lambda *_: setattr(client, "stop", True))
    updates = []
    try:
        client.setup()
        client.paint(updates, lambda: Path(marker).write_text("mapped\n"))
    finally:
        Path(marker + ".json").write_text(json.dumps(
            {"size": list(client.size), "fullscreen": client.fullscreen, "updates": updates}))
    return 0


# ---------------------------------------------------------------- phases ---

def shot(name):
    """Asks the VM host (scripts/bench-vs-gnome) for a screendump now."""
    print(f"SHOT {name}", flush=True)


TEXT = ("The quick brown fox jumps over the lazy dog. Tuna and GNOME are measured with the "
        "same keys, typed at the same pace, into the same editor.\n")


def powertop_summary(path, desktop_names):
    """Wakeups/s from a powertop CSV: the system total and the sum of the
    software-consumer rows whose description names a desktop process.
    Handles powertop 2.16's comma-separated CSV ("System: , 73.1 wakeup/s")
    and the older semicolon one ("Summary: 812.3 wakeups/second")."""
    text = read(path)
    out = {}
    m = (re.search(r"^System:\s*,\s*([\d.]+)\s*wakeup", text, re.M)
         or re.search(r"Summary:\s*([\d.]+)\s*wakeups/second", text))
    if m:
        out["system_wakeups_per_s"] = float(m.group(1))
    total, rows, sep, in_table = 0.0, [], None, False
    for line in text.splitlines():
        if line.startswith("Usage") and "Wakeups/s" in line and "Category" in line:
            sep = ";" if ";" in line else ","
            in_table = True
            continue
        if not in_table:
            continue
        if not line.strip() or line.startswith("#") or line.startswith("_"):
            if rows or total:
                break
            continue
        # Commas can occur in a command line (the last column), semicolons not.
        cols = [c.strip() for c in (line.split(";") if sep == ";" else line.split(",", 6))]
        if len(cols) < 7 or cols[5] != "Process":
            continue
        desc = cols[6]
        if any(re.search(r"(^|/|\s|\[)" + re.escape(n) + r"(\s|$|\])", desc) for n in desktop_names):
            try:
                total += float(cols[1])
                rows.append(desc[:80])
            except ValueError:
                pass
    out["desktop_wakeups_per_s"] = round(total, 2)
    out["desktop_rows"] = rows
    return out


def phase_idle(ctx):
    seconds = ctx.args.idle_seconds
    tool = shutil.which("powertop")
    if not tool or ctx.args.no_powertop or seconds < 30:
        time.sleep(seconds)
        return {"powertop": "not run"}
    csv = ctx.args.out / f"powertop-{ctx.phase}.csv"
    # Measure the middle of the phase, so starting and stopping powertop is
    # inside it but outside its own window.
    time.sleep(5)
    proc = subprocess.Popen([tool, f"--csv={csv}", f"--time={int(seconds - 15)}"],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    end = time.monotonic() + seconds - 5
    try:
        proc.wait(timeout=seconds)
    except subprocess.TimeoutExpired:
        proc.kill()
    time.sleep(max(0.0, end - time.monotonic()))
    names = sorted({i["name"] for i in ctx.sampler.procs.values() if i["group"] == "desktop"})
    return {"powertop": powertop_summary(csv, names)}


class Flips:
    """Completed page flips (KMS frames presented), from the kernel's
    drm_vblank_event_delivered tracepoint: every driver sends one per
    flip event, virtio-gpu included, whatever the desktop. Counted from
    the trace buffer, so the number is the same for GNOME and Tuna and
    needs nothing inside either. None where tracefs is unavailable."""

    EVENT = "drm/drm_vblank_event_delivered"

    def __init__(self):
        self.root = next((Path(p) for p in ("/sys/kernel/tracing", "/sys/kernel/debug/tracing")
                          if Path(p, "events", self.EVENT).is_dir()), None)
        if self.root is None:
            return
        try:
            (self.root / "buffer_size_kb").write_text("8192\n")
            (self.root / "events" / self.EVENT / "enable").write_text("1\n")
            (self.root / "tracing_on").write_text("1\n")
            (self.root / "trace").write_text("")
        except OSError:
            self.root = None

    def count(self):
        if self.root is None:
            return None
        try:
            text = (self.root / "trace").read_text(errors="replace")
        except OSError:
            return None
        return text.count("drm_vblank_event_delivered")

    def close(self):
        if self.root is not None:
            try:
                (self.root / "events" / self.EVENT / "enable").write_text("0\n")
            except OSError:
                pass


def flips_per_transition(ctx, step):
    """Run step(i) for each transition, returning the flips each took."""
    counts = []
    before = ctx.flips.count()
    for i in itertools.count():
        if not step(i):
            break
        after = ctx.flips.count()
        counts.append(None if before is None or after is None else after - before)
        before = after
    return counts


def flip_stats(counts):
    known = [c for c in counts if c is not None]
    if not known:
        return {}
    known.sort()
    return {"flips_per_transition": counts,
            "flips_per_transition_median": known[len(known) // 2],
            "flips_per_transition_max": known[-1]}


def phase_overview(ctx):
    def step(i):
        # Even steps open the overview, odd steps close it; each counts
        # the flips of one transition (and the still second after it).
        if i >= 2 * ctx.args.overview_cycles:
            return False
        ctx.input.combo("super")
        time.sleep(1.0)
        if i == 0:
            shot("overview-open" if ctx.phase == "overview" else f"{ctx.phase}-open")
        return True
    counts = flips_per_transition(ctx, step)
    return {"cycles": ctx.args.overview_cycles, **flip_stats(counts)}


def phase_windows(ctx):
    markers = []
    for i in range(ctx.args.windows):
        markers.append((f"tuna-bench-window-{i}", ctx.apps.start("window", i)))
        time.sleep(1.5)
    time.sleep(5)
    shot("windows-open")
    mapped = sum(1 for _, m in markers if ctx.apps.mapped(m))
    for unit, _ in markers:
        ctx.apps.stop(unit)
        time.sleep(1.0)
    time.sleep(3)
    return {"windows": ctx.args.windows, "mapped": mapped}


def phase_appgrid(ctx):
    before = ctx.flips.count()
    for i in range(ctx.args.appgrid_cycles):
        ctx.input.combo("super+a")
        time.sleep(1.5)
        if i == 0:
            shot("appgrid-open")
        ctx.input.wheel(4)
        if i == 0:
            shot("appgrid-scrolled")
        ctx.input.wheel(-4)
        for key in ("pagedown", "pagedown", "pageup", "pageup"):
            ctx.input.combo(key)
            time.sleep(0.6)
        ctx.input.combo("super+a")
        time.sleep(1.5)
    after = ctx.flips.count()
    flips = None if before is None or after is None else after - before
    return {"cycles": ctx.args.appgrid_cycles, "flips": flips}


def phase_typing(ctx):
    marker = ctx.apps.start("editor", 0)
    deadline = time.monotonic() + 20
    while not ctx.apps.mapped(marker) and time.monotonic() < deadline:
        time.sleep(0.2)
    time.sleep(2.0)
    ctx.input.centre()
    ctx.input.click()
    time.sleep(0.5)
    ctx.sampler.load_started()
    typed = 0
    end = time.monotonic() + ctx.args.type_seconds
    while time.monotonic() < end:
        for ch in TEXT:
            if time.monotonic() >= end:
                break
            ctx.input.type_char(ch)
            typed += 1
            time.sleep(0.04)
    shot("typing-end")
    time.sleep(1.0)
    ctx.apps.stop("tuna-bench-editor-0")
    time.sleep(1.0)
    chars_file = Path(str(marker) + ".chars")
    received = int(read(chars_file, "-1").strip() or -1)
    time.sleep(2.0)
    return {"typed": typed, "received": received, "mapped": ctx.apps.mapped(marker)}


def phase_spinner(ctx):
    marker = ctx.apps.start("spinner", 0)
    deadline = time.monotonic() + 20
    while not ctx.apps.mapped(marker) and time.monotonic() < deadline:
        time.sleep(0.2)
    ctx.sampler.load_started()
    time.sleep(ctx.args.spinner_seconds)
    # The marker outlives the window: an app that exited measured nothing.
    mapped = ctx.apps.mapped(marker) and ctx.apps.running("tuna-bench-spinner-0")
    shot("spinner")
    ctx.apps.stop("tuna-bench-spinner-0")
    return {"seconds": ctx.args.spinner_seconds, "mapped": mapped}


def paint_stats(updates, start_us, end_us, cpu_s):
    """The figures of the [commit, callback] pairs acknowledged in the window:
    CPU_S is the desktop's CPU time over that same window."""
    latencies = sorted(done - commit for commit, done in updates if start_us <= done <= end_us)
    n = len(latencies)
    return {"updates": n,
            "updates_per_s": round(n / ((end_us - start_us) / 1e6), 2),
            "frame_callback_p95_ms": round(latencies[math.ceil(0.95 * n) - 1] / 1000, 2) if n else None,
            "desktop_cpu_ms_per_update": round(cpu_s * 1000 / n, 3) if n else None}


def phase_paint(ctx):
    """scroll, repaint and small_damage: the client runs for the whole phase,
    and only what it and the desktop did between two snapshots counts."""
    marker = ctx.apps.start(ctx.phase, 0)
    unit = f"tuna-bench-{ctx.phase}-0"
    deadline = time.monotonic() + 20
    while not ctx.apps.mapped(marker) and time.monotonic() < deadline:
        time.sleep(0.2)
    time.sleep(2.0)  # past the fullscreen animation
    ctx.sampler.load_started()
    a = ctx.sampler.snapshot()
    time.sleep(ctx.args.paint_seconds)
    b = ctx.sampler.snapshot()
    mapped = ctx.apps.mapped(marker) and ctx.apps.running(unit)
    shot(ctx.phase)
    ctx.apps.stop(unit)  # returns once the client has written its figures
    try:
        result = json.loads(read(f"{marker}.json"))
    except ValueError:
        result = {"updates": []}
    seconds = (b["t"] - a["t"]) / 1e6
    cpu_s = group_delta(a, b, "desktop", seconds)["cpu_s"]
    return {"seconds": ctx.args.paint_seconds, "mapped": mapped, "size": result.get("size"),
            "fullscreen": result.get("fullscreen"), **paint_stats(result["updates"], a["t"], b["t"], cpu_s)}


def overview_active(ctx):
    """org.gnome.Shell's OverviewActive, which GNOME Shell and Tuna's shells
    export, else None."""
    r = run(["systemd-run", "--user", "-M", f"{ctx.args.user}@", "--wait", "--pipe", "--quiet", *ctx.apps.setenv,
             "gdbus", "call", "--session", "--dest", "org.gnome.Shell", "--object-path", "/org/gnome/Shell",
             "--method", "org.freedesktop.DBus.Properties.Get", "org.gnome.Shell", "OverviewActive"],
            check=False, timeout=20)
    return {"(<true>,)": True, "(<false>,)": False}.get((r.stdout or "").strip())


def ensure_desktop(ctx):
    """Start every phase from the desktop with the overview closed. Both
    GNOME (without Dakota's extensions) and Tuna open the overview at login;
    Escape closes it from the window picker, a second Escape from the app
    grid, and does nothing on the desktop, on either shell."""
    for _ in range(2):
        ctx.input.combo("esc")
        time.sleep(1.0)
    time.sleep(1.0)
    return overview_active(ctx)


def in_session(ctx, *cmd):
    """The output of a command run in the session through its user manager."""
    return run(["systemd-run", "--user", "-M", f"{ctx.args.user}@", "--wait", "--pipe", "--quiet",
                *ctx.apps.setenv, *cmd]).stdout.strip()


def compositor_log():
    return run(["journalctl", "-b", "--no-pager", "-o", "cat", "-g", "tuna-compositor: overview blur:"],
               check=False).stdout


# Either of these turns Tuna's shell blur on (blur.rs `prefs`): its own key,
# and Blur my Shell in an extension list the user set.
TUNA_BLUR = ("org.tuna.shell.blur", "enabled")
EXTENSIONS = ("org.gnome.shell", "enabled-extensions")
BLUR_MY_SHELL = "blur-my-shell@aunetx"


def user_value(ctx, key):
    """The value the user set for KEY, or None. `dconf read` also returns a
    system database's default, so a value equal to `read -d` is not the
    user's (tray_switch.rs `user_list`)."""
    path = "/" + key[0].replace(".", "/") + "/" + key[1]
    value = in_session(ctx, "dconf", "read", path)
    return value if value and value != in_session(ctx, "dconf", "read", "-d", path) else None


def restore_settings(ctx, saved):
    """Put each key back to the user value it had, or reset it. One failure
    does not skip the other keys."""
    errors = []
    for key, value in saved.items():
        try:
            if value is None:
                in_session(ctx, "gsettings", "reset", *key)
            else:
                in_session(ctx, "gsettings", "set", *key, value)
        except Exception as e:  # noqa: BLE001 - reported after the others
            errors.append(f"{' '.join(key)}: {e}")
    if errors:
        raise RuntimeError("; ".join(errors))


def overview_blur_off(ctx, sampler):
    """A control for Tuna only, after every budgeted phase: the overview
    cycles again with the shell blur off, to show what the blur costs. Both
    sources of the blur are turned off and then left as they were found.
    `applied` says whether the compositor reported the overview blur off.
    Never fails the benchmark."""
    try:
        saved = {TUNA_BLUR: user_value(ctx, TUNA_BLUR)}
        off = {TUNA_BLUR: "false"}
        # Only the user's own list turns the blur on. Writing the image's
        # list would make all of its extensions user-enabled.
        own = user_value(ctx, EXTENSIONS)
        uuids = re.findall(r"'([^']*)'", own or "")
        if BLUR_MY_SHELL in uuids:
            saved[EXTENSIONS] = own
            rest = ", ".join(f"'{u}'" for u in uuids if u != BLUR_MY_SHELL)
            off[EXTENSIONS] = f"[{rest}]" if rest else "@as []"
        try:
            for key, value in off.items():
                in_session(ctx, "gsettings", "set", *key, value)
            time.sleep(5)
            lines = compositor_log().strip().splitlines()
            applied = bool(lines) and lines[-1].endswith("overview blur: None")
            phase, _ = run_phase(ctx, sampler, "overview-noblur")
        finally:
            restore_settings(ctx, saved)
    except Exception as e:  # noqa: BLE001 - a control, not a measurement the run depends on
        return {"applied": False, "error": str(e)}
    return {**phase, "applied": applied}


def compositor_version():
    """The last word of `tuna-compositor --version`, or None where it cannot
    be read."""
    try:
        words = run(["tuna-compositor", "--version"], check=False).stdout.split()
    except (OSError, subprocess.SubprocessError):
        return None
    return words[-1] if words else None


PHASE_FN = {"idle1": phase_idle, "overview": phase_overview, "windows": phase_windows,
            "appgrid": phase_appgrid, "typing": phase_typing,
            "spinner": phase_spinner, **dict.fromkeys(PAINT_PHASES, phase_paint), "idle2": phase_idle,
            # Not in PHASES: overview_blur_off runs it.
            "overview-noblur": phase_overview}


# --------------------------------------------------------------- summary ---

def mib(kib):
    return round(kib / 1024, 2)


def group_delta(a, b, group, seconds):
    """CPU, context switches and wakeups of one process group between two
    snapshots. A process that started in between counts from zero; one that
    exited counts up to its last one-second sample. Wakeups are voluntary
    switches: each voluntary sleep of a thread ends in one wakeup."""
    cpu = ut = st = vol = invol = 0
    for key, info in b["procs"].items():
        if info["group"] != group:
            continue
        base = a["procs"].get(key, {"cpu": 0, "utime": 0, "stime": 0, "vol": 0, "invol": 0})
        cpu += info["cpu"] - base["cpu"]
        ut += info["utime"] - base["utime"]
        st += info["stime"] - base["stime"]
        vol += info["vol"] - base["vol"]
        invol += info["invol"] - base["invol"]
    return {"cpu_s": round(cpu / HZ, 3), "utime_s": round(ut / HZ, 3), "stime_s": round(st / HZ, 3),
            "voluntary_ctx": vol, "involuntary_ctx": invol,
            "ctx_per_s": round((vol + invol) / seconds, 2),
            "wakeups": vol, "wakeups_per_s": round(vol / seconds, 2)}


def attribution(a, b, group):
    """The group's CPU and wakeups between two snapshots, by process name
    and by thread name (a pool's "-N" suffix dropped), most CPU first. A
    process's CPU includes its exited threads'."""
    processes, threads = {}, {}
    for key, info in b["procs"].items():
        if info["group"] != group:
            continue
        base = a["procs"].get(key, {})
        total = processes.setdefault(info["name"], [0, 0])
        total[0] += info["cpu"] - base.get("cpu", 0)
        total[1] += info["vol"] - base.get("vol", 0)
        for tid, (name, cpu, vol) in info.get("threads", {}).items():
            _, cpu0, vol0 = base.get("threads", {}).get(tid, (name, 0, 0))
            total = threads.setdefault((info["name"], re.sub(r"-\d+$", "", name)), [0, 0])
            total[0] += cpu - cpu0
            total[1] += vol - vol0

    def ranked(totals):
        return sorted(totals.items(), key=lambda item: (-item[1][0], -item[1][1], item[0]))

    return {"by_process": [{"process": name, "cpu_s": round(cpu / HZ, 3), "wakeups": vol}
                           for name, (cpu, vol) in ranked(processes)],
            "by_thread": [{"process": process, "thread": thread, "cpu_s": round(cpu / HZ, 3), "wakeups": vol}
                          for (process, thread), (cpu, vol) in ranked(threads)]}


def group_memory(snap, group):
    tot = {"pss": 0, "rss": 0, "uss": 0, "swap_pss": 0}
    for key, m in snap["smaps"].items():
        if group is None or snap["procs"][key]["group"] == group:
            for k in tot:
                tot[k] += m[k]
    return {"pss_mib": mib(tot["pss"]), "rss_mib": mib(tot["rss"]), "uss_mib": mib(tot["uss"]),
            "swap_pss_mib": mib(tot["swap_pss"])}


def tuna_shells(phases):
    """The shells Tuna ran in every phase. A phase without one would leave
    the shell's cost out and make Tuna look cheap."""
    found = set()
    for phase in phases:
        shells = [n for n in phase["desktop"]["processes"] if n in TUNA_SHELLS]
        if not shells:
            raise RuntimeError(f"no Tuna shell ({' or '.join(TUNA_SHELLS)}) was measured in phase {phase['name']}")
        found.update(shells)
    return sorted(found)


def setup_assistants(snap):
    """The first-run assistants that are running. Each has a window, which the
    overview then draws, and Tuna's would count as part of the desktop."""
    return sorted({p["name"] for p in snap["procs"].values() if p.get("alive") and p["name"] in SETUP_ASSISTANTS})


def process_table(snap):
    rows = []
    for key, m in snap["smaps"].items():
        info = snap["procs"][key]
        rows.append({"pid": info["pid"], "name": info["name"], "group": info["group"],
                     "pss_mib": mib(m["pss"]), "rss_mib": mib(m["rss"]), "uss_mib": mib(m["uss"]),
                     "cpu_s_total": round(info["cpu"] / HZ, 2), "args": info["args"]})
    return sorted(rows, key=lambda r: -r["pss_mib"])


# The phases of the parity budget (bench_parity.py).
ATTRIBUTED = ("idle1", "overview", "appgrid")


def summarise(name, a, b, rows, extra, sampler):
    seconds = (b["t"] - a["t"]) / 1e6
    desktop = group_delta(a, b, "desktop", seconds)
    desktop.update(group_memory(b, "desktop"))
    if name in ATTRIBUTED:
        desktop.update(attribution(a, b, "desktop"))
    samples = [r for r in rows if r["phase"] == name]
    peaks = [r["desktop_pss_kib"] for r in samples if r.get("desktop_pss_kib") is not None]
    desktop["pss_mib_max"] = mib(max(peaks)) if peaks else desktop["pss_mib"]
    desktop["processes"] = sorted({i["name"] for i in b["procs"].values() if i["group"] == "desktop" and i.get("alive")})
    ibus = group_delta(a, b, "ibus", seconds)
    ibus.update(group_memory(b, "ibus"))
    manager = group_delta(a, b, "session-manager", seconds)
    manager.update(group_memory(b, "session-manager"))
    session = group_memory(b, None)
    busy = b["cpu"]["busy"] - a["cpu"]["busy"]
    total = b["cpu"]["total"] - a["cpu"]["total"]
    avail = [r["mem_available_kib"] for r in samples] or [b["mem"]["MemAvailable"]]
    system = {
        "cpu_busy_s": round(busy / HZ, 3),
        "cpu_util_pct": round(100 * busy / total, 2) if total else None,
        "mem_available_mib": mib(b["mem"]["MemAvailable"]),
        "mem_available_mib_min": mib(min(avail)),
        "mem_used_mib": mib(b["mem"]["MemTotal"] - b["mem"]["MemAvailable"]),
        "interrupts_per_s": round((b["cpu"]["intr"] - a["cpu"]["intr"]) / seconds, 1),
        "ctxt_per_s": round((b["cpu"]["ctxt"] - a["cpu"]["ctxt"]) / seconds, 1),
    }
    out = {"name": name, "seconds": round(seconds, 2), "desktop": desktop, "ibus": ibus, "session_manager": manager,
           "session": session, "system": system, "workload": extra}
    if b["energy"] is not None:
        power = {}
        for label, joules in b["energy"].items():
            j = joules - a["energy"].get(label, 0)
            power[label] = {"joules": round(j, 2), "watts": round(j / seconds, 3)}
        bw = [w for p, w in sampler.battery_w if p == name]
        if bw:
            power["battery"] = {"watts_mean": round(sum(bw) / len(bw), 3), "samples": len(bw)}
        if a["battery_wh"] is not None and b["battery_wh"] is not None:
            power.setdefault("battery", {})["energy_wh"] = round(a["battery_wh"] - b["battery_wh"], 4)
        out["power"] = power
    if a.get("cstates") is not None:
        display = sampler.display.get(name) or dict.fromkeys(DISPLAY_FILES, NOT_SAMPLED)
        out["power_states"] = {**cstate_delta(a["cstates"], b["cstates"]), **display}
    return out


# ------------------------------------------------------------------ main ---

class Ctx:
    pass


def run_phase(ctx, sampler, name):
    """Run one phase: its summary and the snapshot at its end. The sampler is
    in the phase only between the two snapshots, so that nothing before or
    after the load counts as the phase's."""
    ctx.phase = name
    sampler.phase = "between"
    before = ensure_desktop(ctx)
    shot(f"start-{name}")
    a = sampler.snapshot()
    sampler.phase = name
    flips_before = ctx.flips.count()
    extra = PHASE_FN[name](ctx)
    b = sampler.snapshot()
    sampler.phase = "between"
    flips_after = ctx.flips.count()
    if flips_before is not None and flips_after is not None:
        extra = {**(extra or {}), "flips_total": flips_after - flips_before}
    phase = summarise(name, a, b, sampler.rows, extra, sampler)
    phase["screensaver_active"] = ctx.apps.screensaver_active()
    phase["overview_active_at_start"] = before
    return phase, b


def main():
    if sys.argv[1:2] == ["--client"]:
        return paint_client(*sys.argv[2:4])
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--user", required=True)
    p.add_argument("--out", required=True, type=Path)
    p.add_argument("--label", default="", help="free text recorded in summary.json")
    p.add_argument("--phases", default=",".join(PHASES))
    p.add_argument("--idle-seconds", type=float, default=300)
    p.add_argument("--overview-cycles", type=int, default=50)
    p.add_argument("--windows", type=int, default=10)
    p.add_argument("--appgrid-cycles", type=int, default=5)
    p.add_argument("--type-seconds", type=float, default=60)
    p.add_argument("--spinner-seconds", type=float, default=60)
    p.add_argument("--paint-seconds", type=float, default=30,
                   help="measured length of each of scroll, repaint and small_damage")
    p.add_argument("--settle-seconds", type=float, default=120,
                   help="fixed wait after the desktop is ready, before idle1")
    p.add_argument("--settle-quiet-max", type=float, default=180,
                   help="extra wait, at most this long, until the desktop uses < 3%% of one CPU for 10 s")
    p.add_argument("--ready-timeout", type=float, default=600)
    p.add_argument("--mem-every", type=int, default=5, help="seconds between memory samples")
    p.add_argument("--power", action="store_true", help="sample RAPL and the battery")
    p.add_argument("--no-powertop", action="store_true", help="skip the powertop CSV of the idle phases")
    args = p.parse_args()

    if os.geteuid() != 0:
        raise SystemExit("run as root (uinput, powertop and other users' /proc need it)")
    phases = [x for x in args.phases.split(",") if x]
    unknown = set(phases) - set(PHASES)
    if unknown:
        raise SystemExit(f"unknown phases: {sorted(unknown)}")
    args.out.mkdir(parents=True, exist_ok=True)
    pw = pwd.getpwnam(args.user)
    uid = pw.pw_uid

    ctx = Ctx()
    ctx.args = args
    ctx.input = ctx.apps = None
    sampler = None
    interrupted = {"sig": None}

    def on_signal(signum, _frame):
        interrupted["sig"] = signum
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, on_signal)
    signal.signal(signal.SIGHUP, on_signal)

    summary = {"version": 1, "label": args.label, "args": {k: (str(v) if isinstance(v, Path) else v)
                                                           for k, v in vars(args).items()},
               "phases": [], "checks": {}}
    try:
        sess, entered = wait_ready(args.user, uid, args.ready_timeout)
        desktop = detect_desktop(uid)
        session_us = int(sess["TimestampMonotonic"])
        summary["desktop"] = desktop
        summary["startup"] = {
            "session": sess["Id"], "service": sess.get("Service"), "type": sess.get("Type"),
            "session_created_monotonic_us": session_us,
            "graphical_session_target_monotonic_us": entered,
            "startup_s": round((entered - session_us) / 1e6, 3) if session_us else None,
            "definition": "logind session creation (GDM login) to graphical-session.target active in the user manager",
        }
        for unit in ("org.gnome.Shell@wayland.service", "tuna-session.target", "tuna-compositor.service",
                     "gnome-session-initialized.target", "xdg-desktop-portal.service"):
            us = unit_entered_us(args.user, unit)
            if us:
                summary["startup"].setdefault("units_s", {})[unit] = round((us - session_us) / 1e6, 3)
        summary["meta"] = {
            "kernel": os.uname().release, "hostname": os.uname().nodename,
            "os_release": dict(re.findall(r'^(\w+)="?([^"\n]*)"?$', read("/etc/os-release"), re.M)),
            "cpus": os.cpu_count(), "mem_total_mib": mib(meminfo()["MemTotal"]),
            "boot_to_ready_s": round(entered / 1e6, 3),
        }
        if desktop == "tuna":
            version = compositor_version()
            if version:
                summary["meta"]["tuna_version"] = version
        # libLLVM is mapped whenever Mesa's gallium megadriver loads, iris
        # included, so it does not mean llvmpipe. A hardware GPU shows as its
        # driver's GEM objects (anon_inode:i915.gem, xe, amdgpu...) mapped
        # into the compositor; software rendering maps none.
        for pid in user_processes(uid):
            name = exe_name(pid)
            if name in ("gnome-shell", "tuna-compositor"):
                maps = read(f"/proc/{pid}/maps")
                summary["meta"]["compositor_maps_llvm"] = "libLLVM" in maps
                gem = sorted(set(re.findall(r"anon_inode:(?:\[)?(\w+)\.gem", maps)))
                summary["meta"]["compositor_gpu"] = ",".join(gem) if gem else "software"
                summary["meta"]["compositor_dri"] = sorted(set(re.findall(r"/([\w.-]*(?:dri|gallium)[\w.-]*\.so[\w.]*)", maps)))[:8]

        summary["meta"]["wakeups_source"] = ("voluntary context switches summed over threads (/proc/PID/task); "
                                             "powertop CSV in idle phases" + ("" if shutil.which("powertop")
                                                                              else " (powertop not installed)"))
        power = Power() if args.power else None
        if power:
            summary["meta"]["rapl_domains"] = list(power.domains)
            summary["meta"]["battery"] = str(power.battery) if power.battery else None
            summary["checks"]["on_ac_at_start"] = power.on_ac()
        sampler = Sampler(uid, desktop, power, args.mem_every, args.out / "samples.csv")
        sampler.start()

        ctx.apps = Apps(args.user, uid)
        inhibit = ctx.apps.start("inhibit", 0)
        deadline = time.monotonic() + 20
        while not ctx.apps.mapped(inhibit) and time.monotonic() < deadline:
            time.sleep(0.2)
        summary["checks"]["idle_inhibitor"] = read(inhibit, "none").strip()

        # Settle: a fixed wait, then until the desktop is quiet.
        t0 = time.monotonic()
        time.sleep(args.settle_seconds)
        quiet_deadline = time.monotonic() + args.settle_quiet_max
        quiet = False
        while time.monotonic() < quiet_deadline:
            a = sampler.snapshot()
            time.sleep(10)
            b = sampler.snapshot()
            used = group_delta(a, b, "desktop", 10)["cpu_s"] / 10
            if used < 0.03:
                quiet = True
                break
        summary["settle"] = {"seconds": round(time.monotonic() - t0, 1), "quiet": quiet}

        shot("settled")
        if running := setup_assistants(sampler.snapshot()):
            raise RuntimeError(f"{', '.join(running)} is open: finish or skip it first, as its window "
                               "would be measured too")
        ctx.input = Input()
        summary["checks"]["overview_active_at_settle"] = overview_active(ctx)
        processes = {}
        ctx.sampler = sampler
        ctx.flips = Flips()
        summary["meta"]["flips_source"] = ("tracefs drm_vblank_event_delivered" if ctx.flips.root
                                           else "unavailable")
        for name in phases:
            print(f"PHASE {name}", flush=True)
            phase, b = run_phase(ctx, sampler, name)
            summary["phases"].append(phase)
            processes[name] = process_table(b)
            print(f"{name}: {phase['seconds']}s desktop cpu {phase['desktop']['cpu_s']}s "
                  f"pss {phase['desktop']['pss_mib']} MiB wakeups/s {phase['desktop'].get('wakeups_per_s')}",
                  flush=True)
        if desktop == "tuna":
            summary["meta"]["tuna_shell"] = ",".join(tuna_shells(summary["phases"]))
        if desktop == "tuna" and "overview" in phases:
            print("PHASE overview-noblur", flush=True)
            summary["controls"] = {"overview_blur_off": overview_blur_off(ctx, sampler)}
        sampler.phase = "done"
        ctx.flips.close()
        (args.out / "processes.json").write_text(json.dumps(processes, indent=1))
        summary["complete"] = True
    except KeyboardInterrupt:
        summary["complete"] = False
        summary["interrupted"] = interrupted["sig"] or "SIGINT"
        print("interrupted: cleaning up", file=sys.stderr)
    finally:
        if ctx.apps:
            ctx.apps.close()
        if ctx.input:
            ctx.input.close()
        if sampler:
            sampler.stop()
            summary["sampler_errors"] = sampler.errors[:20]
        (args.out / "summary.json").write_text(json.dumps(summary, indent=1))
    return 0 if summary.get("complete") else 130


if __name__ == "__main__":
    sys.exit(main())
