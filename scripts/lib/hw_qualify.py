"""Bare-metal qualification records (#1049): environment capture, step
records and the support-matrix row. Pure functions are unit-tested in
scripts/tests/test_hw_qualify.py; the CLI is scripts/tuna-hw-qualify."""
import json
import os
from pathlib import Path
import statistics
import subprocess

SCHEMA = "tuna-hw-qualification/1"
VENDORS = {"0x8086": "intel", "0x1002": "amd", "0x10de": "nvidia"}
SOFTWARE_RENDERERS = ("llvmpipe", "softpipe", "swrast", "lavapipe")
# Every step a complete record carries; the first four are the lifecycle checks.
LIFECYCLE = ("vt-switch", "suspend-resume", "hotplug", "mixed-dpi")
STEPS = ("drm-smoke",) + LIFECYCLE + ("perf-gnome", "perf-tuna")
VIRTUAL_DRIVERS = ("bochs-drm", "bochs", "vkms", "virtio_gpu", "qxl", "vmwgfx", "simpledrm", "cirrus", "hyperv_drm")
RESULTS = ("pass", "fail", "skip")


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
