"""V-REMOVABLE-MEDIA on the marlin-vm app-integration boot (#361, P-ST-09).

The shell carries GNOME Shell 51's automount and autorun components
(crates/shell-common/src/removable_media.rs). QEMU hotplugs a real USB storage
device, a FAT stick with one text file, four times:

- ask: `automount` on, `autorun-never` off. The shell mounts the stick and
  posts its "connected" notification; a real click on Open with Files opens a
  Files window on the mount;
- autorun-never: it still mounts, with no notification and no Files window;
- automount-off (the negative control): udisks and gvfs have the stick, gvfs
  would automount it, and nothing mounts it;
- locked: plugged into a locked session it stays unmounted; the unlock mounts
  it, again with no notification and no Files window.

The sticks are FAT, as ordinary USB sticks are. The udev rule e2fsprogs ships
(64-ext4.rules) marks every ext2/3/4 filesystem as not to be automounted; gvfs
then reports should_automount false and the shell, as GNOME, leaves it alone. So
both unmounted holds require should_automount true first: without it they would
pass on a stick that nothing would ever mount.

Mounts are read from udisks, gvfs and the kernel's mount table, and the file
through the session user, never from the shell's log. The gate mounts nothing
itself and overrides no udev property. Every plug is a new image, label and
serial, so no case can pass on what an earlier one left. Each case unmounts and
unplugs its stick whatever its result; a stick that stays ends the gate.
"""
import json
import os
import secrets
import shutil
import subprocess
import time

from vm_shell_gates import has, layer_rect, node_point

GATE = "V-REMOVABLE-MEDIA"
FILE = "tuna-removable-media.txt"
IMAGE_BYTES = 32 << 20
MOUNT_ROOT = "/run/media/tuna-test"
BANNERS, BANNER_LAYER, ACTION = "Notifications", "tuna-shell-banners", "Open with Files"
# Hotplug to the guest's udisks and gvfs, and to the shell's mount.
DEVICE_TIMEOUT = 30
LOCK_TIMEOUT = 15
BANNER_TIMEOUT = 15
# A cold Files start on the runner's software rendering.
FILES_TIMEOUT = 45
# How long what must not happen has to stay away: the content sniffer may take
# 1.5 s before the notification, which then shows for at least 4 s.
HOLD, READS = 8, 3
# A changed key's way to the shell's GSettings.
SETTLE = 1
POLL = 0.4
PASSED = ("QEMU hotplugs a FAT USB stick: the shell mounts it under /run/media/tuna-test, its file is readable and a "
          "real click on the connected notification's Open with Files opens a Files window there; under autorun-never "
          "it mounts with no notification or window; with automount off gvfs has it as automountable and it stays "
          "unmounted; plugged in while locked it stays unmounted until the unlock mounts it, without a notification "
          "(app-integration/removable-media-*.json, removable-media-notification.png)")


class MediaError(RuntimeError):
    pass


def host_tool(name, package, *arguments, **environment):
    """Run a host tool; a missing or failing one fails the gate."""
    path = shutil.which(name, path=os.environ.get("PATH", os.defpath) + ":/usr/sbin:/sbin")
    if path is None:
        raise MediaError(f"{name} ({package}) is not installed on the host, so there is no stick to plug in")
    result = subprocess.run([path, *arguments], capture_output=True, text=True, timeout=60,
                            env={**os.environ, **environment})
    if result.returncode:
        raise MediaError(f"{name} failed: {result.stderr.strip()[-300:]}")


def stick_image(scratch, label, content):
    """A raw FAT image holding FILE, made without root or a loop device."""
    source, image = os.path.join(scratch, f"{label}.txt"), os.path.join(scratch, f"{label}.raw")
    with open(source, "x") as stream:
        stream.write(content)
    with open(image, "xb") as stream:
        stream.truncate(IMAGE_BYTES)
    host_tool("mkfs.vfat", "dosfstools", "-n", label, image)
    host_tool("mcopy", "mtools", "-i", image, source, f"::{FILE}", MTOOLS_SKIP_CHECK="1")
    return image


def usb_bus(qtree):
    """The bus the VM's own USB tablet sits on, from `info qtree`."""
    bus = None
    for line in qtree.splitlines():
        stripped = line.strip()
        if stripped.startswith("bus:"):
            bus = stripped.split(":", 1)[1].strip()
        elif stripped.startswith("dev: usb-tablet") and bus:
            return bus
    raise MediaError("no USB tablet, so no USB bus, in QEMU's device tree")


def present(state, stick):
    """udisks has the stick's filesystem and gvfs its volume."""
    return bool(state["block"] and state["block"]["label"] == stick["label"] and state["volume"])


def appeared(state, stick):
    """The stick is present and gvfs says to automount it, so that a stick left
    unmounted was left by the shell's choice."""
    return present(state, stick) and state["volume"]["should_automount"] is True


def mounted_anywhere(state):
    return bool(state["mounts"] or (state["block"] or {}).get("mounts") or (state["volume"] or {}).get("mount"))


def mounted(state, stick):
    """udisks, gvfs and the kernel agree on the mount and its file reads. Not
    should_automount: gvfs recomputes it when the volume changes and grants it
    only within 5 s of the plug (gvfsudisks2volume.c, update_volume), so the
    mount after an unlock can clear it."""
    root = stick["root"]
    return (present(state, stick) and state["block"]["mounts"] == [root] and state["mounts"] == [root]
            and state["volume"]["mount"] == root and state["content"] == stick["content"])


def files_on_mount(state, stick):
    """The compositor shows a Files window, and Files reports the mount among
    the locations its windows have open."""
    files = state["files"]
    return bool(files["windows"]) and f"file://{stick['root']}" in [uri.rstrip("/") for uri in files["locations"]]


def connected(nodes):
    """The titles of every "“name” connected" notification showing."""
    return sorted({node["name"] for node in nodes if node.get("toplevel") == BANNERS
                   and node["name"].startswith("“") and node["name"].endswith("” connected")})


class Media:
    # What this gate's evidence files start with, and its last stick's number.
    prefix, plugged = "removable-media", 0

    def __init__(self, lane, scratch):
        self.lane, self.scratch = lane, scratch
        self.bus, self.count = None, self.plugged

    def settings(self, **values):
        return self.lane.app("app-media-settings", json.dumps(values))

    def image(self, label, content):
        return stick_image(self.scratch, label, content)

    def relock(self, case):
        """Nothing to lock: only V-ENCRYPTED-MEDIA's sticks are encrypted."""

    def plug(self, case):
        """Hotplug a fresh stick, recorded in `case` before anything can fail."""
        self.count += 1
        label = f"STICK{self.count}"
        stick = {"label": label, "serial": f"TUNAMEDIA{self.count}", "root": f"{MOUNT_ROOT}/{label}",
                 "content": f"tuna removable media {secrets.token_hex(8)}\n", "node": None, "device": None}
        image = self.image(label, stick["content"])
        case["stick"] = stick
        node = f"tuna-media-{self.count}"
        self.lane.qmp.cmd("blockdev-add", driver="raw", file={"driver": "file", "filename": image},
                          **{"node-name": node})
        stick["node"] = node
        self.lane.qmp.cmd("device_add", driver="usb-storage", id=f"dev-{node}", bus=self.bus, drive=node,
                          serial=stick["serial"], removable=True)
        stick["device"] = f"dev-{node}"
        return stick

    def observe(self, case, step):
        state = self.lane.app("app-media-state", case["stick"]["serial"])
        case["states"].append({"step": step, "t": round(time.monotonic() - case["begun"], 2), **state})
        return state

    def until(self, case, step, predicate, timeout, message):
        deadline = time.monotonic() + timeout
        while True:
            state = self.observe(case, step)
            if predicate(state):
                return state
            if time.monotonic() >= deadline:
                raise MediaError(f"{message} (udisks {state['block']}, gvfs {state['volume']}, "
                                 f"mount table {state['mounts']}, Files {state['files']})")
            time.sleep(POLL)

    def banner(self, frame=BANNERS):
        """The notification frame's tree (or another of the shell's frames),
        or None while it cannot be read."""
        try:
            return self.lane.app("gates-a11y", frame)
        except RuntimeError:
            return None

    def see_banner(self, name, message):
        deadline = time.monotonic() + BANNER_TIMEOUT
        while time.monotonic() < deadline:
            tree = self.banner()
            if tree and has(tree["nodes"], name, BANNERS):
                return tree
            time.sleep(POLL)
        raise MediaError(message)

    def wait_mounted(self, case, step="mounting"):
        stick = case["stick"]
        self.until(case, step, lambda state: mounted(state, stick), DEVICE_TIMEOUT,
                   f"the stick was never mounted at {stick['root']} with its file readable")

    def hold_unmounted(self, case, step, when, locked):
        """The guest has the stick and leaves it alone for HOLD seconds."""
        stick, deadline = case["stick"], None
        while deadline is None or time.monotonic() < deadline:
            state = self.observe(case, step)
            if mounted_anywhere(state):
                raise MediaError(f"the stick was mounted {when}: udisks {state['block']}, mounts {state['mounts']}")
            if state["locked"] is not locked:
                raise MediaError(f"the session's lock changed under the case: locked is {state['locked']}")
            if deadline is None:
                if appeared(state, stick):
                    deadline = time.monotonic() + HOLD
                elif time.monotonic() - case["begun"] > DEVICE_TIMEOUT + LOCK_TIMEOUT:
                    raise MediaError(f"the stick never appeared in the guest as automountable (udisks {state['block']}, "
                                     f"gvfs {state['volume']})")
            time.sleep(POLL)

    def hold_quiet(self, case, step):
        """No connected notification and no Files window for HOLD seconds and
        in at least READS trees, which a slow guest may take longer to give. A
        tree that cannot be read proves no absence."""
        begun, read = time.monotonic(), 0
        while time.monotonic() - begun < (HOLD if read >= READS else 3 * HOLD):
            tree = self.banner()
            if tree is not None:
                read += 1
                if connected(tree["nodes"]):
                    raise MediaError(f"a notification showed: {connected(tree['nodes'])}")
            state = self.observe(case, step)
            if state["files"]["windows"]:
                raise MediaError(f"a Files window opened: {state['files']['windows']}")
            time.sleep(POLL)
        if read < READS:
            raise MediaError(f"the shell's notifications could not be read: {read} of its trees in {3 * HOLD} s")

    # ---- the cases ------------------------------------------------------
    def ask(self, case):
        stick = self.plug(case)
        self.wait_mounted(case)
        title = f"“{stick['label']}” connected"
        shown = self.see_banner(title, f"no {title} notification")
        # GNOME's banner shows its actions once the pointer comes onto it,
        # which also holds it there (messageTray.js).
        stage = shown["scene"]["outputs"][0]["rect"][2:]
        rect = layer_rect(shown["scene"], BANNER_LAYER)
        self.lane.tablet_move(rect[0] + rect[2] / 2, min(stage[1] - 1, rect[1] + rect[3] + 120), stage)
        time.sleep(0.3)
        self.lane.tablet_move(*node_point(shown["nodes"], title, shown["scene"], BANNERS), stage)
        self.see_banner(ACTION, f"the pointer on the notification never showed {ACTION}")
        time.sleep(1)  # the expansion moves the button
        expanded = self.see_banner(ACTION, f"{ACTION} did not stay under the pointer")
        case["notification"] = expanded["nodes"]
        self.lane.frame("removable-media-notification.png")
        self.lane.tablet_click(*node_point(expanded["nodes"], ACTION, expanded["scene"], BANNERS), stage)
        self.until(case, "opening", lambda state: files_on_mount(state, stick), FILES_TIMEOUT,
                   f"{ACTION} opened no Files window on {stick['root']}")

    def autorun_never(self, case):
        self.plug(case)
        self.wait_mounted(case)
        self.hold_quiet(case, "quiet")

    def automount_off(self, case):
        self.plug(case)
        self.hold_unmounted(case, "unmounted", "with automount off", locked=False)

    def while_locked(self, case):
        case["lock"] = True
        self.lane.app("lock-session")
        deadline = time.monotonic() + LOCK_TIMEOUT
        # A serial no device has: only the lock is read.
        while self.lane.app("app-media-state", "TUNAMEDIA0")["locked"] is not True:
            if time.monotonic() >= deadline:
                raise MediaError("the session never locked")
            time.sleep(POLL)
        self.plug(case)
        self.hold_unmounted(case, "locked", "while the session was locked", locked=True)
        self.lane.app("unlock-session")
        self.wait_mounted(case, "unlocked")
        self.hold_quiet(case, "quiet")
        if self.observe(case, "after")["locked"] is not False:
            raise MediaError("the session is locked again after the unlock")

    # ---- cleanup --------------------------------------------------------
    def clean(self, case):
        """Unlock, close Files, unmount and unplug; what of it failed."""
        errors = []

        def attempt(body):
            try:
                body()
            except (OSError, RuntimeError, ValueError, KeyError) as error:
                errors.append(f"{error}")
        stick = case["stick"]
        if case["lock"]:
            attempt(lambda: self.lane.app("unlock-session"))
        attempt(lambda: self.lane.app("app-media-files-close"))
        if stick is None:
            return errors

        def unmount():
            if mounted_anywhere(self.observe(case, "unmounting")):
                self.lane.app("app-media-unmount", stick["serial"])
                self.until(case, "unmounted-by-gate", lambda state: not mounted_anywhere(state), DEVICE_TIMEOUT,
                           "the stick stayed mounted")

        def unplug():
            self.lane.qmp.cmd("device_del", id=stick["device"])
            self.until(case, "unplugged", lambda state: not (state["block"] or state["volume"] or state.get("crypto")),
                       DEVICE_TIMEOUT,
                       f"{stick['label']} did not leave the guest")
        if stick["device"]:
            attempt(unmount)
            attempt(lambda: self.relock(case))
            attempt(unplug)
        if stick["node"]:
            attempt(lambda: self.lane.qmp.cmd("blockdev-del", **{"node-name": stick["node"]}))
        return errors

    def run_case(self, name, body, **values):
        """One case from its own settings to an unplugged stick: whether the
        guest is clean, and what failed."""
        case = {"case": name, "settings": None, "stick": None, "lock": False, "states": [],
                "begun": time.monotonic(), "failures": []}
        clean = True
        try:
            case["settings"] = self.settings(**values)
            time.sleep(SETTLE)
            body(case)
        except (OSError, RuntimeError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
            kind = "" if isinstance(error, RuntimeError) else f"{type(error).__name__}: "
            case["failures"].append(f"{kind}{error}")
        finally:
            errors = self.clean(case)
            clean = not errors
            case["failures"].extend(f"cleanup: {error}" for error in errors)
            self.lane.save(f"{self.prefix}-{name}.json", case)
        return clean, [f"{name}: {failure}" for failure in case["failures"]]


def run_cases(lane, kind, cases):
    """Every case (name, method of `kind`, automount, autorun-never) in order;
    the failures, [] when the gate holds."""
    scratch = os.path.join(lane.out, ".scratch", kind.prefix)
    failures, original = [], None
    try:
        os.makedirs(scratch)
        media = kind(lane, scratch)
        media.bus = usb_bus(lane.qmp.cmd("human-monitor-command", **{"command-line": "info qtree"}))
        # The user's own values, None where the key is at its default.
        original = media.settings()["user"]
        for name, body, automount, never in cases:
            clean, found = media.run_case(name, getattr(media, body), **{"automount": automount, "autorun-never": never})
            failures.extend(found)
            if not clean:
                failures.append(f"{name}: the cases after it did not run on a guest that is not clean")
                break
    except (OSError, RuntimeError, ValueError, KeyError) as error:
        failures.append(f"{type(error).__name__}: {error}")
    finally:
        try:
            if original is not None:
                after = media.settings(**original)["user"]
                if after != original:
                    failures.append(f"cleanup: media-handling was not restored: {after}, not {original}")
            # A fresh idle timer for the next gate: most cases send no input.
            lane.qmp.keys("ctrl")
        except (OSError, RuntimeError, ValueError, KeyError) as error:
            failures.append(f"cleanup: {error}")
        shutil.rmtree(scratch, ignore_errors=True)
    return failures


def run(lane):
    return run_cases(lane, Media, (("ask", "ask", True, False), ("autorun-never", "autorun_never", True, True),
                                   ("automount-off", "automount_off", False, False),
                                   ("locked", "while_locked", True, False)))
