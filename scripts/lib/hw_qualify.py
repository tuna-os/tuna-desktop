"""Bare-metal qualification records (#1049): environment capture, step
records and the support-matrix row. Pure functions are unit-tested in
scripts/tests/test_hw_qualify.py; the CLI is scripts/tuna-hw-qualify."""
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import threading
import time

SCHEMA = "tuna-hw-qualification/1"
VENDORS = {"0x8086": "intel", "0x1002": "amd", "0x10de": "nvidia"}
SOFTWARE_RENDERERS = ("llvmpipe", "softpipe", "swrast", "lavapipe")
# Every step a complete record carries; the first four are the lifecycle checks.
LIFECYCLE = ("vt-switch", "suspend-resume", "hotplug", "mixed-dpi")
STEPS = ("drm-smoke",) + LIFECYCLE + ("perf-gnome", "perf-tuna")
VIRTUAL_DRIVERS = ("bochs-drm", "bochs", "vkms", "virtio_gpu", "qxl", "vmwgfx", "simpledrm", "cirrus", "hyperv_drm")
RESULTS = ("pass", "fail", "skip")
# Optional steps, recorded only by `gpu-reset` on an amdgpu machine (#2295).
GPU_RESET_STEPS = ("gpu-reset-unlocked", "gpu-reset-locked")
RESET_WAIT = 30   # seconds to wait for the compositor's recovery line
RESET_SETTLE = 5  # and then for a second one, which would be a failure
# Printed by recover_gpu in crates/compositor/src/drm.rs.
RECOVERY_LINE = re.compile(r"tuna-compositor: drm: gpu reset: recovered \(status=([^,)]*), robust=([^)]*)\)")


def read(path):
    try:
        return Path(path).read_text().strip()
    except OSError:
        return None


def run(cmd):
    try:
        out = subprocess.run(cmd, capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return out.stdout.strip() if out.returncode == 0 else None


def is_software(renderer):
    return bool(renderer) and any(s in renderer.lower() for s in SOFTWARE_RENDERERS)


def gpu_class(vendor_id, driver):
    """Matrix column: intel, amd, nvidia-proprietary, nvidia-nouveau, other."""
    vendor = VENDORS.get(vendor_id, "other")
    if vendor == "nvidia":
        return "nvidia-nouveau" if driver == "nouveau" else "nvidia-proprietary" if driver == "nvidia" else "nvidia-other"
    return vendor


def gpus(drm="/sys/class/drm"):
    found = []
    for card in sorted(Path(drm).glob("card[0-9]*")):
        if "-" in card.name:
            continue
        dev = card / "device"
        driver = os.path.basename(os.path.realpath(dev / "driver")) if (dev / "driver").exists() else None
        vendor = read(dev / "vendor")
        found.append({"card": card.name, "vendor_id": vendor, "device_id": read(dev / "device"),
                      "driver": driver, "class": gpu_class(vendor, driver),
                      "driver_version": read(f"/sys/module/{driver}/version") if driver else None})
    return found


def outputs(drm="/sys/class/drm"):
    rows = []
    for con in sorted(Path(drm).glob("card[0-9]*-*")):
        modes = (read(con / "modes") or "").splitlines()
        rows.append({"connector": con.name, "status": read(con / "status"),
                     "enabled": read(con / "enabled"), "preferred_mode": modes[0] if modes else None})
    return rows


def environment():
    dmi = {k: read(f"/sys/class/dmi/id/{k}") for k in
           ("sys_vendor", "product_name", "bios_vendor", "bios_version", "bios_date")}
    return {"kernel": os.uname().release, "dmi": dmi, "gpus": gpus(), "outputs": outputs(),
            "nvidia_smi": run(["nvidia-smi", "--query-gpu=driver_version,vbios_version", "--format=csv,noheader"]),
            "renderer": renderer(), "pci": run(["lspci", "-nnk", "-d", "::0300"]) }


def renderer():
    for cmd in (["eglinfo", "-B"], ["glxinfo", "-B"]):
        out = run(cmd)
        for line in (out or "").splitlines():
            if "renderer" in line.lower() and ":" in line:
                return line.split(":", 1)[1].strip()
    return None


def validate_step(name, result):
    if name not in STEPS:
        raise ValueError(f"unknown step {name!r}; one of {', '.join(STEPS)}")
    if result not in RESULTS:
        raise ValueError(f"result must be one of {', '.join(RESULTS)}")


def problems(record):
    """Why this record cannot be published in the support matrix; [] if none."""
    out = []
    env = record.get("environment") or {}
    if record.get("schema") != SCHEMA:
        out.append("unknown schema")
    if is_software(env.get("renderer")):
        out.append(f"renderer {env['renderer']!r} is software: not a hardware run")
    if not env.get("renderer"):
        out.append("renderer unknown (install mesa-utils/eglinfo)")
    if not env.get("gpus"):
        out.append("no DRM card recorded")
    for g in env.get("gpus") or []:
        if g.get("driver") in VIRTUAL_DRIVERS:
            out.append(f"{g['card']} is virtual ({g['driver']}): not a hardware run")
    steps = record.get("steps", {})
    for name in STEPS:
        if name not in steps:
            out.append(f"step {name} missing")
    return out


def perf_ratios(record):
    """Tuna/GNOME ratio of every numeric metric both perf steps reported."""
    g = record.get("steps", {}).get("perf-gnome", {}).get("metrics") or {}
    t = record.get("steps", {}).get("perf-tuna", {}).get("metrics") or {}
    return {k: round(t[k] / g[k], 3) for k in sorted(g.keys() & t.keys())
            if isinstance(g[k], (int, float)) and isinstance(t[k], (int, float)) and g[k] > 0}


def matrix_row(record):
    env, steps = record["environment"], record["steps"]
    gpu = env["gpus"][0]
    cells = {n: steps[n]["result"] for n in STEPS if n in steps}
    cells.update({n: gpu_reset_cell(steps[n]) for n in GPU_RESET_STEPS if n in steps})
    ratios = perf_ratios(record)
    return {"date": record.get("date"), "gpu_class": gpu["class"], "pci": f"{gpu['vendor_id']}:{gpu['device_id']}",
            "driver": gpu["driver"], "driver_version": gpu.get("driver_version") or env.get("nvidia_smi"),
            "kernel": env["kernel"], "firmware": (env["dmi"] or {}).get("bios_version"),
            "machine": " ".join(filter(None, [(env["dmi"] or {}).get("sys_vendor"), (env["dmi"] or {}).get("product_name")])),
            "outputs": [o["connector"] for o in env["outputs"] if o["status"] == "connected"],
            "renderer": env["renderer"], "steps": cells, "tuna_over_gnome": ratios,
            "median_ratio": round(statistics.median(ratios.values()), 3) if ratios else None}


def markdown(row):
    cells = " | ".join(f"{k} {v}" for k, v in row["steps"].items())
    return (f"| {row['date']} | {row['gpu_class']} ({row['pci']}) | {row['driver']} {row['driver_version'] or ''} | "
            f"{row['kernel']} | {row['firmware']} | {', '.join(row['outputs'])} | {cells} | "
            f"{row['median_ratio'] if row['median_ratio'] is not None else 'n/a'} |")


# GPU reset recovery (#2295). Only gpu_reset() below reads the debugfs trigger.

class Refused(Exception):
    """The gpu-reset subcommand did nothing, and why."""


def gpu_reset_refusal(yes, euid, card, driver, trigger, trigger_exists):
    """Why no reset may be triggered; None if one may."""
    if not yes:
        return "a GPU reset can end the session and lose unsaved work on this machine; pass --yes to accept that"
    if euid != 0:
        return "run it as root, over ssh or from a text console"
    if not re.fullmatch(r"card[0-9]+", card or ""):
        return f"--card must be cardN, not {card!r}"
    if driver != "amdgpu":
        return f"{card} uses the driver {driver or 'none'}, not amdgpu"
    if not trigger_exists:
        return f"{trigger} does not exist (is debugfs mounted?)"
    return None


def compositor_lines(journal):
    """(time in us, PID, message) of the compositor's lines in `journalctl -o json`
    output. A panic has no `tuna-compositor:` prefix, so the process counts too."""
    out = []
    for line in journal.splitlines():
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        message = entry.get("MESSAGE") or ""
        if isinstance(message, list):  # not UTF-8: journalctl gives the bytes
            message = bytes(message).decode(errors="replace")
        if entry.get("_COMM") in ("tuna-compositor", "tuna-session") or message.startswith("tuna-compositor:"):
            out.append((entry.get("__REALTIME_TIMESTAMP"), entry.get("_PID"), message))
    return out


def recoveries(lines):
    found = (RECOVERY_LINE.search(message) for _, _, message in lines)
    return [{"status": m.group(1), "robust": m.group(2)} for m in found if m]


def gpu_reset_verdict(lines, pid_before, pids_after, trigger_error=None):
    """(result, reason). `lines` is None when the journal could not be read."""
    why = [trigger_error] if trigger_error else []
    if lines is None:
        why.append("the compositor's journal could not be read")
    else:
        count = len(recoveries(lines))
        if count != 1:
            why.append(f"{count or 'no'} recovery line{'s' if count > 1 else ''}, expected exactly one")
        if any("panicked" in message for _, _, message in lines):
            why.append("the compositor panicked")
    if pid_before not in pids_after:
        why.append(f"compositor process {pid_before} is no longer running (now: {pids_after or 'none'})")
    return ("fail", "; ".join(why)) if why else ("pass", "one recovery, same compositor process, no panic")


def gpu_reset_cell(step):
    """The matrix cell: never a pass before a person has recorded what they saw."""
    if step["result"] != "pass":
        return step["result"]
    return (step.get("observation") or {}).get("result", "unobserved")


def mesa_version(text):
    m = re.search(r"\bMesa (\d+\.\S+)", text or "")
    return m.group(1) if m else None


def compositor_pids(uid, proc="/proc"):
    """Live tuna-compositor processes of `uid`, without the children they fork.
    A zombie or a process dumping core still has its name, but is gone."""
    found = {}
    for status in Path(proc).glob("[0-9]*/status"):
        f = dict(line.split(":", 1) for line in (read(status) or "").splitlines() if ":" in line)
        f = {k: v.split() for k, v in f.items()}
        if (f.get("Name") == ["tuna-compositor"] and f["Uid"][0] == str(uid)
                and f["State"][0] not in ("Z", "X") and f.get("CoreDumping") != ["1"]):
            found[int(status.parent.name)] = int(f["PPid"][0])
    return sorted(pid for pid, parent in found.items() if parent not in found)


class GpuResetHost:
    """What gpu_reset() reads from and does to this machine; tests replace it."""
    drm = "/sys/class/drm"
    debugfs = "/sys/kernel/debug/dri"

    def euid(self):
        return os.geteuid()

    def trigger(self, path):
        """Reset the GPU: amdgpu does so when this file is read. One read() call,
        because each read from the start of the file is one reset."""
        fd = os.open(path, os.O_RDONLY)
        try:
            os.read(fd, 64)
        finally:
            os.close(fd)

    def compositor_pids(self, uid):
        return compositor_pids(uid)

    def journal(self, uid, since):
        return run(["journalctl", "-q", "--no-pager", "-o", "json", f"--since=@{since:.6f}", f"_UID={uid}"])

    def kernel_log(self, since):
        return run(["journalctl", "-q", "--no-pager", "-k", "-o", "short-precise", f"--since=@{since:.6f}"])

    def versions(self):
        mesa = mesa_version(run(["eglinfo", "-B"])) or mesa_version(run(["glxinfo", "-B"]))
        return {"kernel": os.uname().release, "mesa": mesa}

    def now(self):
        return time.time()

    def sleep(self, seconds):
        time.sleep(seconds)


def gpu_reset(record, directory, state, card, uid, yes, host, save, wait=RESET_WAIT):
    """Trigger exactly one reset, watch the compositor recover and record the step.
    Raises Refused, with nothing touched, when it must not."""
    name = f"gpu-reset-{state}"
    driver = next((g["driver"] for g in gpus(host.drm) if g["card"] == card), None)
    trigger = Path(host.debugfs) / (card or "").removeprefix("card") / "amdgpu_gpu_recover"
    refusal = gpu_reset_refusal(yes, host.euid(), card, driver, trigger, os.path.exists(trigger))
    if refusal:
        raise Refused(refusal)
    if name in record["steps"]:
        raise Refused(f"{name} is already recorded; keep that result and use a new directory for another run")
    before = host.compositor_pids(uid)
    if len(before) != 1:
        raise Refused(f"expected one tuna-compositor of UID {uid}, found {before or 'none'}")

    # Before the reset: a new GL context just after it would be part of the test.
    versions = host.versions()
    start = host.now()
    notes = [] if versions["mesa"] else ["Mesa version not readable: fill in `mesa` by hand"]
    entry = {"card": card, "uid": uid, "start": start, "pid_before": before[0], **versions,
             "result": "fail", "reason": "the recorder did not finish: did the machine hang?",
             "observation": None, "notes": notes}
    record["steps"][name] = entry
    save()

    # The read returns when the reset is done. In a thread, so that one that
    # never returns cannot keep the logs from being saved.
    errors = []

    def read_trigger():
        try:
            host.trigger(trigger)
        except OSError as e:
            errors.append(f"reading {trigger} failed: {e}")

    reader = threading.Thread(target=read_trigger, daemon=True)
    reader.start()
    reader.join(wait)
    deadline = host.now() + (0 if errors else wait)
    while host.now() < deadline and not recoveries(compositor_lines(host.journal(uid, start) or "")):
        host.sleep(1)
    host.sleep(RESET_SETTLE)
    if reader.is_alive():
        errors.append(f"reading {trigger} had not returned")

    text = host.journal(uid, start)
    lines = None if text is None else compositor_lines(text)
    kernel = host.kernel_log(start)
    if kernel is None:
        notes.append("kernel log not readable: attach it by hand")
    (Path(directory) / f"{name}-compositor.log").write_text(
        "".join(f"{when} [{pid}] {message}\n" for when, pid, message in lines or []))
    (Path(directory) / f"{name}-kernel.log").write_text((kernel or "") + "\n")
    after = host.compositor_pids(uid)
    seen = recoveries(lines or [])
    result, reason = gpu_reset_verdict(lines, before[0], after, "; ".join(errors))
    entry.update(result=result, reason=reason, recovery_count=len(seen), recoveries=seen, pids_after=after)
    save()


def gpu_reset_observe(record, state, result, note):
    """Store what the operator saw; triggers nothing."""
    name = f"gpu-reset-{state}"
    if name not in record["steps"]:
        raise Refused(f"no {name} step to observe: run the reset first")
    if not note.strip():
        raise Refused("say what you saw with --note, and name any surface that stayed blank")
    record["steps"][name]["observation"] = {"result": result, "note": note}
