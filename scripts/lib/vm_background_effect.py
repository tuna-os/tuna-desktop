"""Installed ext_background_effect_v1 pixel-lifetime oracle on marlin-vm (P-SY-09, #1743).

Drives `/usr/libexec/tuna-background-effect-client` in the admitted DRM/KMS
session via `tuna-vm-desktop-gates` (`gates-blur`), captures independent QMP
frames (`screendump`) across every `background_effect_oracle.STEPS` boundary,
and verifies with `background_effect_oracle.locate` and `verify` that blur
appears only on commit inside the clipped/subtracted region and is gone after
unmap, NULL region commit, and object destruction.
"""
import os
import time

import background_effect_oracle as oracle
from vm_desktop_gates import GateError, Gates, HEIGHT, WIDTH, inside

GATE = "V-BACKGROUND-EFFECT"
SETTLE_S = 0.2


def outside_point(rect):
    """Pick an interior pointer position well away from screen corners and `rect`."""
    candidates = (
        (WIDTH - 80, HEIGHT - 100),
        (100, HEIGHT - 100),
        (WIDTH - 80, 120),
        (100, 120),
    )
    for point in candidates:
        if not inside(point, rect):
            return point
    raise GateError(f"no pointer position outside window {rect}")


def _default_image_loader(path):
    from PIL import Image
    with Image.open(path) as image:
        return image.convert("RGB")


def run(qmp, agent, out, record, *, sleep=time.sleep, image_loader=None):
    """Run V-BACKGROUND-EFFECT and record its pass/fail assertion."""
    gates = Gates(qmp, agent, out, record, read_ppm=None, name="background-effect")
    load_image = image_loader or _default_image_loader
    images = {}
    steps = []

    def capture(name):
        sleep(SETTLE_S)
        path = os.path.join(gates.evidence, f"{name}.png")
        qmp.frame(path)
        images[name] = load_image(path)

    def body():
        gates.settle()
        started = gates.guest("gates-blur", "start", gates.key, timeout=40)
        window = started["window"]
        pointer = outside_point(window["rect"])
        gates.move(*pointer)
        capture("off")
        try:
            rect = oracle.locate(images["off"])
        except AssertionError as error:
            raise GateError(str(error)) from error
        for operation, name in oracle.STEPS[1:]:
            step = gates.guest("gates-blur", "step", gates.key, operation, timeout=30)
            steps.append({"operation": operation, "name": name, "receipt": step["receipt"]})
            capture(name)
        try:
            summary = oracle.verify(images, rect)
        except AssertionError as error:
            raise GateError(str(error)) from error
        gates.save("receipt.json", {
            "gate": GATE,
            "content_rect": list(rect),
            "pointer": list(pointer),
            "window": window,
            "steps": steps,
            "summary": summary,
            "hdr_precision_qualified": False,
        })
        return (
            f"ext_background_effect_v1 pixel lifetime on DRM/KMS: blur appears at commit "
            f"({summary['changed_region_pixels']} changed px, "
            f"{summary['smoothed_core_pixels']}/{summary['core_pixels']} smoothed, "
            f"{summary['outside_region_changed_pixels']} outside) and clears after unmap, "
            f"null and destroy (background-effect/receipt.json)"
        )

    try:
        gates.gate(GATE, body)
    finally:
        cleanup_error = None
        try:
            stopped = gates.guest("gates-blur", "stop", gates.key, timeout=30)
            if stopped.get("confirmed") is not True:
                raise GateError("background-effect cleanup unconfirmed")
        except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
            cleanup_error = f"{type(error).__name__}: {error}"
        gates.save("steps.json", gates.log)
        if cleanup_error:
            raise RuntimeError(f"background-effect fixture not retired: {cleanup_error}")
