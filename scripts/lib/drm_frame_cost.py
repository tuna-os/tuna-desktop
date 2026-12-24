#!/usr/bin/env python3
"""What a compositor spends per client frame (D-SCANOUT-COST, #1045) or
while the pointer moves (D-CURSOR-COST).

Usage: drm_frame_cost.py --pid PID --seconds N --state FILE --label NAME
                         (--client-log FILE | --motion)
       drm_frame_cost.py --summary OUTPUT-DIR --card /dev/dri/cardN

PID is tuna-compositor's, FILE its TUNA_COMPOSITOR_STATE and the output of
tuna-scanout-client. Prints one JSON object:
  interval_s     between the two samples, on the monotonic clock
  client_frames  drawn in it
  boundary_ms    per sample, the most time that can lie between the client's
                 frame report and the end of the sample
  cpu            the compositor's utime+stime, whose resolution is tick_ms
  gpu            its GPU engine time, from the drm-engine-* counters in
                 /proc/PID/fdinfo; busy_ms adds the engines up. "unavailable",
                 with nulls, if the driver has no such counters; "incomplete",
                 with nulls, if they cannot be compared
  scanout        whether the frames were "direct", "composited" or "mixed"
  status         "complete", or "incomplete" if the GPU reading is or the
                 frames were mixed (then no cost per frame is given)

The client reports every 30 frames only, so both samples are taken right
after a report: the interval is up to 30 frames longer than N seconds and the
frame count is exact but for boundary_ms. Exits 1 on an incomplete result,
and without one if the compositor or the client stopped.

With --motion there is no client: the sampler adds an emulated mouse
(tuna-uinput-pointers.py, the only part run with sudo), puts the pointer
over the desktop and moves it back and forth for N seconds. It prints:
  motion_events  injected between the two samples
  received_events  what the compositor counted of them
  pointer        where it was after every batch of motion: on a cursor
                 "plane", "composited" into the frame, "hidden", or "mixed";
                 flag says whether the session reports cursor_planes at all
                 (TUNA_HW_CURSOR=1), fallback why the plane was left
  drawn_frames   frames the compositor drew in the interval
  cpu, gpu       as above, per second and per injected motion event
  status         "incomplete" if the GPU reading is, the pointer was mixed or
                 hidden, or motion was lost (then no cost is derived)

--summary writes summary.txt over the results in OUTPUT-DIR, which
scripts/tuna-drm-cost made.
"""

import argparse
import json
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import time

# How often the client's log is read, and how long a report may take.
POLL_S = 0.004
REPORT_TIMEOUT_S = 10

MOUSE_NAME = "Tuna D-POINTER Mouse"
# Each batch of motion: (dx, dy) device units, events, ms apart (125 Hz). The
# second takes the pointer back, under any acceleration.
MOTION = ((3, 2, 60, 8), (-3, -2, 60, 8))
# Into the bottom-right corner, then inwards over the bare desktop, clear of
# the hot corner and the panel.
PLACE = ((5000, 5000, 1, 0), (-20, -20, 20, 10))
# How long the mouse may take to arrive, the state file to catch up and the
# pointer to come to rest.
ARRIVE_TIMEOUT_S = 15
CATCH_UP_TIMEOUT_S = 5
SETTLE_S = 1


class SampleError(Exception):
    """There is nothing to report."""


def read_cpu(path):
    """(start time, CPU time) of a live process, in clock ticks."""
    try:
        # The command name before the last ")" may hold anything.
        fields = (path / "stat").read_text().rsplit(")", 1)[1].split()
    except (FileNotFoundError, ProcessLookupError) as error:
        raise SampleError(f"process {path.name} exited") from error
    if fields[0] in ("Z", "X", "x"):
        raise SampleError(f"process {path.name} exited")
    return int(fields[19]), int(fields[11]) + int(fields[12])


def read_gpu(path):
    """({(driver, device, client id): {engine: ns}}, problems).

    https://docs.kernel.org/gpu/drm-usage-stats.html. Identity and
    deduplication are those of drm_clients and unique_drm_clients in the
    performance lane's guest sampler, which keep the memory counters. (Its
    file name here would tie drm-smoke to that lane's tools: see
    test_no_lane_scripts_are_not_run_by_a_lane.)
    """
    clients, problems = {}, []
    try:
        files = list((path / "fdinfo").iterdir())
    except OSError as error:
        return clients, [f"fdinfo: {type(error).__name__}"]
    for info in files:
        try:
            fields = dict(line.split(":", 1) for line in info.read_text().splitlines() if ":" in line)
        except FileNotFoundError:
            continue  # Closed since the listing.
        except OSError as error:
            problems.append(f"fdinfo: {type(error).__name__}")
            continue
        driver = fields.get("drm-driver", "").strip()
        if not driver:
            continue
        client = fields.get("drm-client-id", "").strip()
        if not client.isdecimal():
            problems.append(f"{driver}: no client id, so shared descriptors cannot be told apart")
            continue
        engines = clients.setdefault((driver, fields.get("drm-pdev", "").strip(), client), {})
        for key, value in fields.items():
            if not key.startswith("drm-engine-") or key.startswith("drm-engine-capacity-"):
                continue
            match = re.fullmatch(r"\s*(\d+)\s*ns\s*", value)
            if not match:
                problems.append(f"{driver}: malformed {key}")
                continue
            # Descriptors of one client are read one after the other: the
            # largest value is the latest.
            engine = key.removeprefix("drm-engine-")
            engines[engine] = max(int(match[1]), engines.get(engine, 0))
    return clients, problems


def read_scanout(state):
    """direct_scanout[] of the compositor's state file; None without it."""
    try:
        document = json.loads(state.read_text())
        rows = document.get("direct_scanout")
        return None if rows is None else {
            row["output"]: {key: row[key] for key in ("in_use", "frames", "fallback")} for row in rows}
    except (OSError, ValueError, AttributeError, KeyError, TypeError) as error:
        raise SampleError(f"cannot read the compositor state {state}: {error!r}") from error


def take_sample(pid, state, proc=Path("/proc"), clock=time.monotonic):
    path = proc / str(pid)
    at = clock()
    start, cpu = read_cpu(path)
    clients, problems = read_gpu(path)
    scanout = read_scanout(state)
    if read_cpu(path)[0] != start:
        raise SampleError(f"pid {pid} is another process now")
    return {"at": at, "end": clock(), "start": start, "cpu": cpu,
            "clients": clients, "problems": problems, "scanout": scanout}


def gpu_cost(before, after):
    """(status, reasons, {(driver, device, engine): ns})."""
    first, last = before["clients"], after["clients"]
    reasons = sorted({*before["problems"], *after["problems"]})
    counted = {key[:2] for clients in (first, last) for key, engines in clients.items() if engines}
    if not counted and not reasons:
        return "unavailable", [], {}
    for driver, device in sorted({key[:2] for key in (*first, *last)} - counted):
        reasons.append(f"{driver} {device}: no engine counters, unlike the other devices")
    spent = {}
    for key in sorted({*first, *last}):
        name = " ".join(key)
        if key not in last or key not in first:
            reasons.append(f"client {name} {'appeared' if key in last else 'disappeared'}")
        # Some drivers leave out an engine until its first use, but a missing
        # counter is no zero: such an interval has to be measured again.
        elif first[key].keys() != last[key].keys():
            reasons.append(f"client {name}: its engines changed")
        else:
            for engine, value in last[key].items():
                delta = value - first[key][engine]
                if delta < 0:
                    reasons.append(f"client {name}: {engine} went backwards")
                row = (*key[:2], engine)
                spent[row] = spent.get(row, 0) + delta
    return ("incomplete", reasons, {}) if reasons else ("available", [], spent)


def scanout_mode(before, after, client_frames):
    first, last = before["scanout"], after["scanout"]
    direct = 0
    for name, row in (last or {}).items():
        delta = row["frames"] - (first or {}).get(name, {"frames": 0})["frames"]
        if delta < 0:
            raise SampleError(f"the direct frame count of {name} went backwards")
        direct += delta
    in_use = [any(row["in_use"] for row in (rows or {}).values()) for rows in (first, last)]
    if not any(in_use) and direct == 0:
        mode = "composited"
    # The state file may trail the client by a frame or two at each end.
    elif all(in_use) and direct >= 0.95 * client_frames - 3:
        mode = "direct"
    else:
        mode = "mixed"
    return {"mode": mode, "enabled": last is not None, "direct_frames": direct,
            "fallback": sorted({row["fallback"] for row in (last or {}).values() if row["fallback"]})}


def report(label, before, after, client_frames, tick_hz):
    if before["start"] != after["start"]:
        raise SampleError("the pid belongs to another process now")
    if client_frames <= 0:
        raise SampleError(f"{client_frames} client frames in the interval")
    if after["cpu"] < before["cpu"]:
        raise SampleError("the CPU time went backwards")
    scanout = scanout_mode(before, after, client_frames)
    mixed = scanout["mode"] == "mixed"

    def per_frame(milliseconds):
        return None if mixed else round(milliseconds / client_frames, 4)

    cpu_ms = (after["cpu"] - before["cpu"]) * 1000 / tick_hz
    status, reasons, spent = gpu_cost(before, after)
    gpu = {"status": status, "reasons": reasons, "engines": None, "busy_ms": None, "ms_per_client_frame": None}
    if status == "available":
        busy_ms = sum(spent.values()) / 1e6
        gpu.update(busy_ms=round(busy_ms, 3), ms_per_client_frame=per_frame(busy_ms), engines=[
            {"driver": driver, "device": device, "engine": engine, "busy_ms": round(value / 1e6, 3),
             "ms_per_client_frame": per_frame(value / 1e6)}
            for (driver, device, engine), value in sorted(spent.items())])
    return {
        "label": label,
        "status": "incomplete" if mixed or status == "incomplete" else "complete",
        "interval_s": round(after["at"] - before["at"], 4),
        "client_frames": client_frames,
        "scanout": scanout,
        "cpu": {"ms": round(cpu_ms, 3), "tick_ms": 1000 / tick_hz, "ms_per_client_frame": per_frame(cpu_ms)},
        "gpu": gpu,
    }


class Mouse:
    """tuna-uinput-pointers.py's mouse, over its one-line-per-command pipe.

    The helper exits, and its device goes, when the pipe closes: also should
    this process die.
    """

    def __init__(self, argv=None, timeout=30):
        if argv is None:
            # -B: root leaves no bytecode cache in the checkout.
            argv = ["python3", "-B", str(Path(__file__).with_name("tuna-uinput-pointers.py"))]
            if os.geteuid():
                argv = ["sudo", "-n", *argv]
        self.timeout = timeout
        self.process = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    def command(self, line):
        try:
            self.process.stdin.write(line + "\n")
            self.process.stdin.flush()
        except OSError as error:
            raise SampleError("the pointer helper exited") from error
        if not select.select([self.process.stdout], [], [], self.timeout)[0]:
            raise SampleError(f"the pointer helper did not answer {line!r}")
        reply = self.process.stdout.readline().strip()
        if reply != "ok":
            raise SampleError(f"the pointer helper: {reply or 'exited'}")

    def add(self):
        self.command("add mouse")

    def move(self, dx, dy, count, interval_ms):
        self.command(f"move mouse {dx} {dy} {count} {interval_ms}")

    def close(self):
        try:
            self.process.stdin.close()
        except OSError:
            pass
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.terminate()  # sudo passes it on.
            self.process.wait(timeout=10)
        self.process.stdout.close()


def read_document(state):
    try:
        document = json.loads(state.read_text())
        if not isinstance(document, dict):
            raise ValueError("not an object")
        return document
    except (OSError, ValueError) as error:
        raise SampleError(f"cannot read the compositor state {state}: {error!r}") from error


def mice(document):
    return sum(device.get("name") == MOUSE_NAME for device in document.get("input_devices") or [])


def await_state(state, ready, seconds, clock, sleep):
    """The state file's document once ready(it), or the last one."""
    deadline = clock() + seconds
    while True:
        document = read_document(state)
        if ready(document) or clock() >= deadline:
            return document
        sleep(0.05)


def received(document):
    count = document.get("native_relative_motion_count")
    if count is None:
        raise SampleError("no motion count: the session is locked or is not the DRM backend")
    return count


def pointer_of(document):
    """(mode, whether cursor planes are reported, why they were left)."""
    planes = document.get("cursor_planes")
    if any(plane.get("in_use") for plane in planes or []):
        mode = "plane"
    else:
        mode = "composited" if document.get("pointer_drawn") else "hidden"
    return mode, planes is not None, {plane["fallback"] for plane in planes or [] if plane.get("fallback")}


def motion_report(label, before, after, documents, injected, tick_hz):
    if before["start"] != after["start"]:
        raise SampleError("the pid belongs to another process now")
    if after["cpu"] < before["cpu"]:
        raise SampleError("the CPU time went backwards")
    seen = [pointer_of(document) for document in documents]
    modes = {mode for mode, _, _ in seen}
    mode = modes.pop() if len(modes) == 1 else "mixed"
    got = received(documents[-1]) - received(documents[0])
    usable = mode in ("plane", "composited") and got >= injected
    interval = after["at"] - before["at"]

    def rates(milliseconds):
        return {"ms_per_second": round(milliseconds / interval, 4) if usable else None,
                "ms_per_motion_event": round(milliseconds / injected, 5) if usable else None}

    cpu_ms = (after["cpu"] - before["cpu"]) * 1000 / tick_hz
    status, reasons, spent = gpu_cost(before, after)
    gpu = {"status": status, "reasons": reasons, "engines": None, "busy_ms": None,
           "ms_per_second": None, "ms_per_motion_event": None}
    if status == "available":
        busy_ms = sum(spent.values()) / 1e6
        gpu.update(busy_ms=round(busy_ms, 3), **rates(busy_ms), engines=[
            {"driver": driver, "device": device, "engine": engine, "busy_ms": round(value / 1e6, 3),
             **rates(value / 1e6)}
            for (driver, device, engine), value in sorted(spent.items())])
    frames = [document.get("rendered_frames") for document in (documents[0], documents[-1])]
    return {
        "label": label,
        "status": "complete" if usable and status != "incomplete" else "incomplete",
        "interval_s": round(interval, 4),
        "motion_events": injected,
        "received_events": got,
        "pointer": {"mode": mode, "flag": any(flag for _, flag, _ in seen),
                    "fallback": sorted(set().union(*(why for _, _, why in seen)))},
        "drawn_frames": None if None in frames else frames[1] - frames[0],
        "cpu": {"ms": round(cpu_ms, 3), "tick_ms": 1000 / tick_hz, **rates(cpu_ms)},
        "gpu": gpu,
    }


def measure_motion(pid, seconds, state, label, mouse, proc=Path("/proc"), clock=time.monotonic,
                   sleep=time.sleep, tick_hz=None):
    present = mice(read_document(state))
    mouse.add()
    if mice(await_state(state, lambda doc: mice(doc) > present, ARRIVE_TIMEOUT_S, clock, sleep)) <= present:
        raise SampleError(f"the emulated mouse did not reach the compositor in {ARRIVE_TIMEOUT_S} s")
    for move in PLACE:
        mouse.move(*move)
    sleep(SETTLE_S)
    documents = [read_document(state)]
    start = received(documents[0])
    before = take_sample(pid, state, proc, clock)
    injected = 0
    while clock() < before["at"] + seconds:
        for move in MOTION:
            mouse.move(*move)
            injected += move[2]
            documents.append(read_document(state))
            received(documents[-1])
    documents.append(await_state(
        state, lambda doc: received(doc) - start >= injected, CATCH_UP_TIMEOUT_S, clock, sleep))
    after = take_sample(pid, state, proc, clock)
    return motion_report(label, before, after, documents, injected, tick_hz or os.sysconf("SC_CLK_TCK"))


# summary.txt's lines: what each case is called, its JSON and its state file.
CASES = (("scanout direct", "scanout-cost-direct", "state-direct"),
         ("scanout composited", "scanout-cost-composited", "state-composited"),
         ("cursor plane", "cursor-cost-plane", "state-plane"),
         ("cursor composited", "cursor-cost-composited", "state-cursor-composited"))


def load(path):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return None


def figures(result):
    """One case's line of summary.txt, without its name."""
    cursor = "pointer" in result
    what = result["pointer" if cursor else "scanout"]
    mode = what["mode"] + (f" ({', '.join(what['fallback'])})" if what["fallback"] else "")

    def cost(half):
        if cursor:
            return f"{half['ms_per_second']} ms/s, {half['ms_per_motion_event']} ms/event"
        return f"{half['ms_per_client_frame']} ms per client frame"

    cpu = f"CPU {cost(result['cpu'])}"
    gpu = result["gpu"]
    gpu = f"GPU {cost(gpu)}" if gpu["status"] == "available" else f"GPU {gpu['status']}"
    frames = f"; {result['drawn_frames']} frames drawn" if cursor else ""
    return f"{result['status']}, {mode}; {cpu}; {gpu}{frames}"


def run_lspci(slot):
    try:
        return subprocess.run(["lspci", "-s", slot], capture_output=True, text=True, timeout=10).stdout.strip()
    except (OSError, subprocess.TimeoutExpired):
        return ""


def summary(out, card, sysfs=Path("/sys"), kernel=None, lspci=run_lspci):
    """summary.txt: the machine, then each case's figures."""
    name = Path(os.path.realpath(card)).name
    try:
        uevent = dict(line.split("=", 1) for line in
                      (sysfs / "class/drm" / name / "device/uevent").read_text().splitlines() if "=" in line)
    except OSError:
        uevent = {}
    model = (uevent.get("PCI_SLOT_NAME") and lspci(uevent["PCI_SLOT_NAME"])) or uevent.get("PCI_ID", "unknown")
    monitors = []
    for _, _, state in CASES:
        config = (load(out / f"{state}.json") or {}).get("display_config") or {}
        monitors = [f"{row.get('connector')} {row.get('crtc_mode') or row.get('mode')}"
                    for row in config.get("monitors") or []]
        if monitors:
            break
    lines = [f"card: {card}", f"GPU: {model} (driver {uevent.get('DRIVER', 'unknown')})",
             f"kernel: {kernel or os.uname().release}", f"monitor: {', '.join(monitors) or 'unknown'}", ""]
    for title, result, _ in CASES:
        document = load(out / f"{result}.json")
        lines.append(f"{title}: {figures(document) if document else 'no result, see the logs'}")
    return "\n".join(lines) + "\n"


def last_frames(log):
    """The client's latest complete `FRAMES <n>` line, or None."""
    try:
        text = log.read_text(errors="replace")
    except FileNotFoundError:
        return None
    counts = re.findall(r"^FRAMES (\d+)\n", text, re.MULTILINE)
    return int(counts[-1]) if counts else None


def next_report(log, clock, sleep):
    """(frame count, when it was still missing) of the next FRAMES line."""
    known = last_frames(log)
    missing = clock()
    deadline = missing + REPORT_TIMEOUT_S
    while missing < deadline:
        sleep(POLL_S)
        looked = clock()
        frames = last_frames(log)
        if frames != known:
            return frames or 0, missing
        missing = looked
    raise SampleError(f"no new FRAMES line from the client in {REPORT_TIMEOUT_S} s (the last: {known})")


def measure(pid, seconds, state, log, label, proc=Path("/proc"), clock=time.monotonic,
            sleep=time.sleep, tick_hz=None):
    first_frames, first_missing = next_report(log, clock, sleep)
    before = take_sample(pid, state, proc, clock)
    sleep(max(0, before["at"] + seconds - clock()))
    last, last_missing = next_report(log, clock, sleep)
    after = take_sample(pid, state, proc, clock)
    result = report(label, before, after, last - first_frames, tick_hz or os.sysconf("SC_CLK_TCK"))
    result["boundary_ms"] = [round((before["end"] - first_missing) * 1000, 3),
                             round((after["end"] - last_missing) * 1000, 3)]
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--pid", type=int)
    parser.add_argument("--seconds", type=float)
    parser.add_argument("--state", type=Path)
    parser.add_argument("--label")
    what = parser.add_mutually_exclusive_group(required=True)
    what.add_argument("--client-log", type=Path)
    what.add_argument("--motion", action="store_true")
    what.add_argument("--summary", type=Path, metavar="OUTPUT-DIR")
    parser.add_argument("--card")
    options = parser.parse_args()
    if options.summary:
        if not options.card:
            parser.error("--summary takes --card")
        text = summary(options.summary, options.card)
        (options.summary / "summary.txt").write_text(text)
        print(text, end="")
        return
    if None in (options.pid, options.seconds, options.state, options.label):
        parser.error("a sample takes --pid, --seconds, --state and --label")
    if not 0 < options.seconds <= 3600:
        parser.error("--seconds takes more than 0 and at most 3600")
    try:
        if options.motion:
            mouse = Mouse()
            try:
                result = measure_motion(options.pid, options.seconds, options.state, options.label, mouse)
            finally:
                mouse.close()
        else:
            result = measure(options.pid, options.seconds, options.state, options.client_log, options.label)
    except SampleError as error:
        raise SystemExit(f"drm_frame_cost: {error}")
    print(json.dumps(result, indent=2))
    sys.exit(result["status"] != "complete")


if __name__ == "__main__":
    main()
