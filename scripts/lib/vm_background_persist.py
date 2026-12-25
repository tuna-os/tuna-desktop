"""V-BACKGROUND-PERSIST on the marlin-vm lifecycle boot (#360, P-ST-08).

A background chosen in the session V-RESTART ends is what the next boot's
compositor draws: an XML slideshow for the light style and an SVG for the dark
one, both `scaled` over a magenta primary-color. After the reboot no background
key is written; only `color-scheme` changes, to show the dark SVG. The guest
side is tuna-vm-desktop-gates' gates-background-persist, which keeps the files
and the user's own values on storage a reboot keeps.
"""
import json
import os
import time

from vm_desktop_gates import (COLOR_TOLERANCE, CYCLE_SECONDS, LAG_SECONDS, MAGENTA, PARTS, PICTURE_BORDER,
                              PICTURE_POINTS, PICTURE_SIZE, PLACEMENT_PARTS, REPAINT_SECONDS, Gates,
                              background_problems, clear_point, empty_workspace, shown_share, slideshow_problems)

GATE = "V-BACKGROUND-PERSIST"
PLACEMENT = "scaled"  # not GNOME's default, and primary-color shows beside it
KEYS = ("picture-uri", "picture-uri-dark", "picture-options", "primary-color", "secondary-color",
        "color-shading-type", "color-scheme")
# The guest's dark.svg: no colour of it is one of the slideshow's in the middle.
DARK = dict(zip(PARTS, ((255, 255, 0), (255, 0, 0), (0, 255, 0), (0, 0, 255), (0, 0, 0))))
DARK_COLORS = {point: MAGENTA if part is None else DARK[part]
               for point, part in zip(PICTURE_POINTS, PLACEMENT_PARTS[PLACEMENT], strict=True)}
# After the reboot the slideshow must be seen to move by this much of its
# night picture, which a frame left from before cannot.
MOVED = 0.5
FAILURES = (OSError, RuntimeError, ValueError, KeyError, TypeError)


def picture_color(column, row):
    """dark.svg's own colour at one of its pixels."""
    if not all(PICTURE_BORDER <= at < PICTURE_SIZE - PICTURE_BORDER for at in (column, row)):
        return DARK["border"]
    half = PICTURE_SIZE / 2
    return DARK[PARTS[2 * (row >= half) + (column >= half)]]


def compositor(observed):
    """The identity of the one compositor process a session had."""
    rows = observed["compositors"]
    if len(rows) != 1:
        raise RuntimeError(f"one session compositor is required: {rows}")
    return observed["boot_id"], rows[0]["pid"], rows[0]["start_ticks"]


def moved(samples):
    shares = [shown_share(sample["seen"]) for sample in samples]
    return bool(shares) and max(shares) - min(shares) >= MOVED


def problems(report):
    """What the recorded run fails of V-BACKGROUND-PERSIST; [] when it holds."""
    stored, restarted, found = report["stored"], report["restarted"], []
    if stored is None:
        found.append("the background was never set and seen before the restart")
    if restarted is None:
        found.append("the session after the restart was never observed")
    if stored is not None and restarted is not None:
        # A relogin alone also gives a new compositor process.
        boots = [value["boot_id"] for value in (stored, restarted)]
        if not all(boots) or boots[0] == boots[1]:
            found.append(f"the boot ID did not change: {boots}")
        if compositor(stored) == compositor(restarted):
            found.append(f"the same compositor process still runs: {compositor(stored)}")
        changed = {key: value for key, value in restarted["settings"].items() if stored["settings"].get(key) != value}
        if changed:
            found.append(f"keys changed over the restart: {changed}")
        lost = sorted(set(stored["files"]) - set(restarted["files"]))
        if lost:
            found.append(f"fixture files did not survive the restart: {lost}")
        for sample in report["samples"]:
            found += slideshow_problems(sample["seen"], sample["from"], sample["to"], PLACEMENT)
        if not moved(report["samples"]):
            found.append("the slideshow was never seen to move after the restart")
        if report["dark"] is None or background_problems(report["dark"], DARK_COLORS, COLOR_TOLERANCE):
            found.append(f"the dark style did not show the stored dark.svg: {report['dark']}")
    if report["restored"] is not True:
        found.append("the original values were not restored")
    return found


class BackgroundPersist:
    """V-BACKGROUND-PERSIST around V-RESTART, with FocusPersist's contract:
    `before` in the session that is restarted, `after` in the next one,
    `finish` whatever happened; none of them raises. `recover` restores the
    user's values on a new connection after a step lost its own."""

    def __init__(self, qmp, evidence, record, read_ppm):
        self.evidence, self.record, self.recorded = evidence, record, False
        self.gates = Gates(qmp, None, evidence, record, read_ppm, name="background-persist")
        self.ready, self.started, self.show = False, False, None
        self.report = {"originals": None, "stored": None, "restarted": None, "samples": [], "dark": None, "restored": False,
                       "errors": []}

    def _probe(self, operation):
        return self.gates.guest("gates-background-persist", operation, self.gates.key)

    def _attempt(self, step, agent):
        self.gates.agent = agent
        try:
            step()
        except FAILURES as caught:
            self.report["errors"].append(f"{type(caught).__name__}: {caught}")

    def _desktop(self):
        """An empty workspace with every sampled point clear; the one left."""
        scene = self.gates.state()["scene"]
        shown = self.gates.to_workspace(empty_workspace(scene))["scene"]
        for x, y in PICTURE_POINTS.values():
            clear_point(shown, [x], [y])
        time.sleep(1)  # the switch's slide and the popup's fade
        return scene["active_workspace"]

    def _sample(self, label):
        """A frame between two readings of the guest's slideshow clock."""
        def phase():
            return self._probe("clock")["now"] - self.show["start"]
        start = phase()
        seen = self.gates.pixels(label, PICTURE_POINTS)
        return {"from": start, "seen": seen, "to": phase()}

    def _follows(self, label):
        """The first frame that is the slideshow at the guest's clock."""
        deadline = time.monotonic() + REPAINT_SECONDS
        while True:
            sample = self._sample(label)
            found = slideshow_problems(sample["seen"], sample["from"], sample["to"], PLACEMENT)
            if not found:
                return sample
            if time.monotonic() >= deadline:
                raise RuntimeError("; ".join(found))
            time.sleep(0.5)

    def _store(self):
        started = self._probe("start")
        uris, self.report["originals"] = started["uris"], started["originals"]
        self.started = True
        home = self._desktop()
        self.show = self._probe("slideshow")
        self.gates.set_appearance(color_scheme="default", primary_color="#ff00ff", color_shading_type="solid",
                                  picture_options=PLACEMENT, picture_uri=self.show["uri"],
                                  picture_uri_dark=uris["dark.svg"])
        self._follows("stored")
        observed = self._probe("observe")
        compositor(observed)
        self.report["stored"] = observed
        self.gates.to_workspace(home)
        self.ready = True

    def _check(self):
        observed = self._probe("observe")
        compositor(observed)
        self.report["restarted"] = observed
        self._desktop()
        samples = self.report["samples"]
        samples.append(self._follows("restarted"))
        deadline = time.monotonic() + CYCLE_SECONDS + LAG_SECONDS
        while not moved(samples) and time.monotonic() < deadline:
            time.sleep(2)
            samples.append(self._sample("restarted"))
            if slideshow_problems(samples[-1]["seen"], samples[-1]["from"], samples[-1]["to"], PLACEMENT):
                break
        # Not a background key: it picks which stored picture is read.
        self.gates.set_appearance(color_scheme="prefer-dark")
        self.gates.painted(self.report, "dark", PICTURE_POINTS, DARK_COLORS,
                           "the dark style did not show the stored dark.svg")

    def _restore(self):
        self.report["restored"] = self._probe("restore") == self.report["originals"]
        if self.report["restored"]:  # stop removes originals.json, which a retry needs
            self._probe("stop")

    def recover(self, agent):
        """Put back what `before` changed and remove the files, if not done."""
        if self.started and self.report["restored"] is not True and not getattr(agent, "poisoned", False):
            self._attempt(self._restore, agent)

    def before(self, agent):
        self._attempt(self._store, agent)
        if not self.ready:
            self.recover(agent)

    def after(self, agent):
        if self.ready:
            self._attempt(self._check, agent)
        self.recover(agent)

    def finish(self):
        if self.recorded:
            return
        self.recorded = True
        with open(os.path.join(self.evidence, "background-persist.json"), "w") as stream:
            json.dump(self.report, stream, indent=2)
        found = self.report["errors"] + problems(self.report)
        if found:
            self.record(GATE, False, "; ".join(found)[:900])
        else:
            stored, restarted = self.report["stored"], self.report["restarted"]
            self.record(GATE, True,
                        f"an XML slideshow and a dark-style SVG, {PLACEMENT} over magenta, set before V-RESTART's "
                        f"reboot ({stored['boot_id']} -> {restarted['boot_id']}), are what the new compositor draws "
                        "with no background key written again: the slideshow follows the guest's clock and the SVG "
                        "shows under prefer-dark; the original values are restored (lifecycle/background-persist.json)")
