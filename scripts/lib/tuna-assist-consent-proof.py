#!/usr/bin/python3
"""G-ASSIST-CONSENT, G-ASSIST-VIEW and G-ASSIST-CONTROL-CONSENT (ADR 0028 steps
3 and 4b-ii, ADR 0030 step 2b, #1825): an allowed attended-help session, and the
helper's control of it, against the installed GNOME portal and the compositor.

The host is the candidate's tuna-assisted on the desktop's session bus. The
helper is a second one on a bus of its own. Both are driven through the built
`assist-net-proof-side` example, which is also each bus's stand-in
org.tunaos.Identity1. They find each other over mDNS on the stage's veth pair.
In the cases that grant the screen, the helper is the driver itself, which
decodes the frames it is sent; only Cancel uses the helper's service. The
pointer is kept moving so that the screen keeps changing. A grant is a session
object of the compositor's Mutter interfaces. In these three gates no input is
sent: control is only asked for, granted and taken back.

With TUNA_ASSIST_GATE=control it runs G-ASSIST-CONTROL (ADR 0030 step 3)
instead, in a session of its own: the helper sends input, the test window
records what reaches it, and the compositor's state file counts the keys held.

Usage: tuna-assist-consent-proof.py OUT TUNA_ASSISTED DRIVER
"""
import contextlib
import importlib.util
import json
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import threading
import time
from xml.etree import ElementTree

# Each of these is to remove the node within this long.
WITHDRAWN = 2.0
# Any one answer of a side.
ANSWER = 45.0
NODE = "tuna-screen-cast"
# The stage's address, which assist-consent-run.sh gives lan0.
LAN = ("10.232.0.2", "24")
# The monitor the compositor is started with, and a window on it.
MONITOR = ("1280", "800")
MAGENTA = ("255", "0", "255")
LIB = Path(__file__).resolve().parent
# The service refuses, without a prompt, a request made within 10 s of the last
# answer to one.
COOLDOWN = 11.0
REMOTE_DESKTOP = "org.freedesktop.portal.RemoteDesktop"
# Left Shift (evdev), which does not repeat while held, and the left button.
SHIFT = 42
LEFT = 0x110
# The pointer search: a step smaller than the 640x420 window.
STEP = 160
# How far the pointer is then moved within the window, in pixels.
MOVE = (40, 30)


def check(truth, what):
    if not truth:
        raise RuntimeError(what)
    print("ok: " + what, flush=True)


class TimedOut(RuntimeError):
    """until() gave up, as opposed to what it was asking failing."""


def until(done, what, seconds=30.0):
    deadline = time.monotonic() + seconds
    while True:
        value = done()
        if value:
            return value
        if time.monotonic() >= deadline:
            raise TimedOut("timed out waiting for " + what)
        time.sleep(0.05)


def screen_calls(log, interface="org.freedesktop.portal.ScreenCast"):
    """The methods of INTERFACE called, in order, from dbus-monitor's output."""
    calls = re.findall(
        r"^method call .*?interface=" + re.escape(interface) + r"; member=(\w+)",
        log, re.MULTILINE)
    return calls


def stream_geometry(log):
    """The (position, size) of each ScreenCast stream that a Request.Response
    in dbus-monitor's output carried. One it does not say is None."""
    found = []
    for message in re.split(r"^(?=signal |method |error )", log, flags=re.MULTILINE):
        if "member=Response" not in message or 'string "streams"' not in message:
            continue

        def pair(key):
            match = re.search(
                r'string "' + key + r'"\s+variant\s+struct \{\s+int32 (-?\d+)\s+int32 (-?\d+)',
                message)
            return match and (int(match[1]), int(match[2]))

        found.append((pair("position"), pair("size")))
    return found


def fraction(pixel, size):
    """PIXEL of SIZE as the helper's motion message gives it."""
    return str(round(pixel * 65535 / size))


def motions(log):
    """The pointer positions the test window recorded, in order."""
    return [(float(x), float(y))
            for x, y in re.findall(r"^motion (\S+) (\S+)$", log, re.MULTILINE)]


def app_ids(log):
    """The app ids the frontend gave the backend with CreateSession."""
    return re.findall(
        r"interface=org\.freedesktop\.impl\.portal\.ScreenCast; member=CreateSession\n"
        r"\s+object path [^\n]*\n\s+object path [^\n]*\n\s+string \"([^\n]*)\"",
        log)


class Process:
    """A program whose stdout is read a line at a time."""

    def __init__(self, command, env, log):
        self.process = subprocess.Popen(
            command, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=log)
        self.buffer = b""

    def line(self):
        deadline = time.monotonic() + ANSWER
        while b"\n" not in self.buffer:
            left = deadline - time.monotonic()
            fd = self.process.stdout.fileno()
            if left <= 0 or not select.select([fd], [], [], left)[0]:
                raise RuntimeError("no answer from " + self.process.args[0])
            data = os.read(fd, 4096)
            if not data:
                raise RuntimeError(self.process.args[0] + " ended")
            self.buffer += data
        line, self.buffer = self.buffer.split(b"\n", 1)
        return line.decode()

    def ask(self, *words):
        self.process.stdin.write((" ".join(words) + "\n").encode())
        self.process.stdin.flush()
        status, *fields = self.line().split("\t")
        return status == "ok", fields

    def call(self, *words):
        ok, fields = self.ask(*words)
        if not ok:
            raise RuntimeError(words[0] + " failed: " + str(fields))
        return fields

    def stop(self):
        self.process.kill()
        self.process.wait()
        # Words the program never read would otherwise be reported at exit,
        # after the reason the run failed.
        with contextlib.suppress(OSError):
            self.process.stdin.close()


class Pair:
    """A paired host and helper, each with its own service and client."""

    def __init__(self, proof, viewer=False):
        self.proof, self.processes = proof, []
        self.moving = threading.Event()
        self.mover = None
        # When the host's last answer to a control request was given.
        self.answered = 0.0
        sides = []
        services = [("host", proof.host_env), ("helper", proof.helper_env)]
        for name, env in services[:1 if viewer else 2]:
            log = f"journey-assist-{name}.log"
            service = self.start([proof.assisted], env, log)
            client = self.start([proof.driver, "client"], env, log)
            client.line()
            until(lambda: "org.tunaos.Assist1.Error" in client.ask("state")[1][0],
                  f"the {name}'s tuna-assisted")
            sides.append((service, client))
        self.host_service, self.host = sides[0]
        code, label = self.host.call("start")
        if viewer:
            self.helper = self.start([proof.driver, "view", *LAN], proof.helper_env,
                                     "journey-assist-viewer.log")
            self.helper.line()
            self.helper.call("pair", label, code)
            until(lambda: self.host.call("state")[0] == "paired",
                  "the host to report the pairing")
            return
        self.helper = sides[1][1]
        self.helper.call("browse")

        def listed():
            fields = self.helper.call("hosts")
            hosts = [fields[i:i + 3] for i in range(0, len(fields), 3)]
            return next((h[0] for h in hosts if h[1] == label), None)

        self.helper.call("pair", until(listed, "the helper to list the host"), code)
        until(lambda: self.host.call("state")[0] == "paired", "the host to report the pairing")

    def start(self, command, env, log):
        process = self.proof.spawn(command, env, log)
        self.processes.append(process)
        return process

    def frames(self):
        """Whether the helper was told it is viewing, the frames it has, and
        the age of the last in seconds."""
        viewing, count, age = self.helper.call("frames")
        return viewing == "1", int(count), int(age) / 1000

    def move(self):
        """Keeps the screen changing until the pair stops."""
        def run():
            step = 0
            while not self.moving.wait(0.1):
                step = (step + 1) % 20
                subprocess.run(["xdotool", "mousemove", str(100 + 10 * step), "700"],
                               env=self.proof.host_env, check=False)
        self.mover = threading.Thread(target=run, daemon=True)
        self.mover.start()

    def stop(self):
        self.moving.set()
        if self.mover:
            self.mover.join()
        for process in self.processes:
            process.stop()


class Proof:
    # How often the screen was granted.
    screen_grants = 0

    def __init__(self, out, assisted, driver):
        self.out, self.assisted, self.driver = out, assisted, driver
        spec = importlib.util.spec_from_file_location(
            "tuna_pipewire_dump", LIB / "tuna-pipewire-dump.py")
        self.dump = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.dump)
        self.running = []
        self.host_env = dict(os.environ)
        bus = self.spawn(["dbus-daemon", "--session", "--nofork", "--print-address"],
                         self.host_env, "assist-helper-bus.log")
        self.helper_env = dict(os.environ, DBUS_SESSION_BUS_ADDRESS=bus.line())
        for env in (self.host_env, self.helper_env):
            identity = self.spawn([driver, "identity"], env, "assist-identity.log")
            check(identity.line().startswith("ready\t"), "an identity stand-in serves")
        self.calls_path = out / "portal-calls.log"
        calls = self.calls_path.open("w")
        monitor = subprocess.Popen(
            ["stdbuf", "-oL", "dbus-monitor", "--session",
             "type='method_call',interface='org.freedesktop.portal.ScreenCast'",
             "type='method_call',interface='org.freedesktop.impl.portal.ScreenCast'",
             f"type='method_call',interface='{REMOTE_DESKTOP}'",
             "type='signal',interface='org.freedesktop.portal.Request',member='Response'"],
            stdout=calls)
        self.monitor = monitor
        # It prints its own NameAcquired once it is monitoring.
        until(lambda: "signal" in self.calls_path.read_text(), "dbus-monitor")

    def spawn(self, command, env, log):
        process = Process(command, env, (self.out / log).open("a"))
        self.running.append(process)
        return process

    def calls(self):
        return screen_calls(self.calls_path.read_text())

    def remote_calls(self):
        return screen_calls(self.calls_path.read_text(), REMOTE_DESKTOP)

    def grants(self, kind):
        """The compositor's sessions of KIND, ScreenCast or RemoteDesktop."""
        result = subprocess.run(
            ["gdbus", "introspect", "--session", "--dest", f"org.gnome.Mutter.{kind}",
             "--object-path", f"/org/gnome/Mutter/{kind}/Session", "--xml"],
            env=self.host_env, capture_output=True, text=True, timeout=5)
        if result.returncode:
            # With no session, there is no object to describe.
            if "org.freedesktop.DBus.Error.UnknownObject" in result.stderr:
                return set()
            raise RuntimeError(f"cannot list the {kind} grants: {result.stderr.strip()}")
        return {node.get("name") for node in ElementTree.fromstring(result.stdout).findall("node")}

    def nodes(self):
        raw = subprocess.check_output(["pw-dump", "--no-colors"], timeout=5)
        return [item["id"] for item in self.dump.dump_objects(raw)
                if item["type"] == "PipeWire:Interface:Node"
                and NODE in str(((item.get("info") or {}).get("props") or {}).get("node.name", ""))]

    def quiet(self, before, what):
        """No portal call and no node for a second."""
        time.sleep(1)
        check(self.calls() == before and not self.nodes(), what)

    def allow(self, pair, decision, label):
        before = self.calls()
        self.quiet(before, f"{label}: no portal call and no node before Allow")
        pair.host.call("allow")
        if pair.mover is None and label != "cancel":
            # The portal now waits for the person.
            time.sleep(2)
            check(pair.frames() == (False, 0, -0.001),
                  f"{label}: no frame and no viewing before the grant")
        self.consent(label, decision, "--kind", "screencast")
        check(self.calls()[len(before):][:1] == ["CreateSession"],
              f"{label}: Allow asked the portal")

    def consent(self, label, decision, *options):
        """Answers the portal's dialog."""
        with (self.out / f"journey-consent-{label}.log").open("w") as log:
            subprocess.run(
                [sys.executable, str(LIB / "tuna-portal-consent.py"),
                 str(self.out / f"a11y-{label}.json"), decision, *options],
                check=True, stdout=log, stderr=log, timeout=60)

    def granted(self, label):
        pair = Pair(self, viewer=True)
        self.allow(pair, "grant", label)
        until(self.nodes, f"{label}: the screen cast node")
        check(pair.host.call("state")[0] == "paired", f"{label}: the screen is granted")
        self.screen_grants += 1
        pair.move()
        until(lambda: pair.frames()[0] and pair.frames()[1], f"{label}: a frame")

        answer = []

        def pictured():
            answer[:] = pair.helper.ask("colour", *MAGENTA)
            ok, fields = answer
            return ok and tuple(fields[:2]) == MONITOR and int(fields[2]) >= 50 and fields

        try:
            width, height, share = until(pictured, f"{label}: the picture of the monitor")
        except TimedOut as error:
            raise RuntimeError(f"{error}: {self.unpictured(pair, label, answer)}") from error
        check(True, f"{label}: a decoded frame is {width}x{height}, {share}/1000 the window")
        count = pair.frames()[1]
        until(lambda: pair.frames()[1] > count, f"{label}: frames go on")
        return pair

    def unpictured(self, pair, label, answer):
        """Where the picture stopped: what was last decoded, which is kept with
        the run's artifacts, and the frames. It does not raise, so that the
        timeout is what gets reported."""
        ok, fields = answer
        if ok:
            width, height, share = fields
            decoded = f"the last picture is {width}x{height}, {share}/1000 magenta"
        else:
            decoded = f"no decoded picture ({' '.join(fields)})"
        try:
            viewing, count, age = pair.frames()
        except Exception as why:
            # Nothing more is asked: a late answer would be read as the next one.
            return f"{decoded}; the driver stopped answering ({why})"
        report = f"viewing {viewing}, {count} frames, the last {age:.2f} s ago; {decoded}"
        if not ok:
            return report
        name = f"picture-{label}.ppm"
        try:
            saved, why = pair.helper.ask("save", str(self.out / name))
        except Exception as error:
            saved, why = False, [str(error)]
        if not saved:
            return report + ", the picture could not be saved: " + " ".join(why)
        return report + ", kept as " + name

    def ask_control(self, pair, label):
        """The helper asks for control, which alone opens nothing."""
        time.sleep(max(0, pair.answered + COOLDOWN - time.monotonic()))
        calls = self.remote_calls()
        pair.helper.call("request-control")
        check(pair.host.call("changed") == ["host", "requested"],
              f"{label}: the host is asked for control")
        time.sleep(1)
        check(self.remote_calls() == calls and not self.grants("RemoteDesktop"),
              f"{label}: no RemoteDesktop portal call and no grant before AnswerControl")

    def answer_control(self, pair, label, decision):
        """The host allows control, and DECISION answers the portal's dialog."""
        before = len(self.remote_calls())
        pair.host.call("answer", "allow")
        self.consent(label + "-input", decision, "remote")
        answer = "refused" if decision == "cancel" else "granted"
        check(pair.host.call("changed") == ["host", answer], f"{label}: control is {answer}")
        pair.answered = time.monotonic()
        check(self.remote_calls()[before:][:1] == ["CreateSession"],
              f"{label}: AnswerControl asked the RemoteDesktop portal")
        self.helper_told(pair, label, answer)

    def helper_told(self, pair, label, what):
        until(lambda: pair.helper.call("control")[-1:] == [what],
              f"{label}: the helper to be told control is {what}", 5)
        check(True, f"{label}: the helper is told control is {what}")

    def grant_control(self, pair, label):
        screens = self.grants("ScreenCast")
        check(screens, f"{label}: the compositor has the ScreenCast grant")
        self.ask_control(pair, label)
        self.answer_control(pair, label, "grant")
        check(len(self.grants("RemoteDesktop")) == 1 and self.grants("ScreenCast") == screens
              and self.nodes(),
              f"{label}: a RemoteDesktop grant exists beside the ScreenCast grant")

    def view_only(self, pair, label, screens):
        """Control's grant goes, and the view stays."""
        began = time.monotonic()
        until(lambda: not self.grants("RemoteDesktop"), f"{label}: the control grant to go",
              WITHDRAWN + 3)
        print(f"measured: {label}: the RemoteDesktop grant was gone in "
              f"{time.monotonic() - began:.2f} s", flush=True)
        count = pair.frames()[1]
        until(lambda: pair.frames()[1] > count, f"{label}: frames go on")
        check(self.grants("ScreenCast") == screens and self.nodes()
              and pair.host.call("state")[0] == "paired",
              f"{label}: only the RemoteDesktop grant is removed, and frames keep arriving")

    def control(self):
        """Refused at the dialog, then stopped by each side."""
        pair = self.granted("control")
        screens = self.grants("ScreenCast")
        self.ask_control(pair, "control-cancel")
        self.answer_control(pair, "control-cancel", "cancel")
        self.view_only(pair, "control-cancel", screens)
        for side in ("host", "helper"):
            label = f"stop-by-{side}"
            self.grant_control(pair, label)
            began = time.monotonic()
            getattr(pair, side).call("stop-control")
            until(lambda: not self.grants("RemoteDesktop"), f"{label}: the control grant to go",
                  WITHDRAWN + 3)
            check(time.monotonic() - began <= WITHDRAWN,
                  f"{label}: StopControl removes the grant within two seconds")
            check(pair.host.call("changed") == ["host", "ended"], f"{label}: control ended")
            self.helper_told(pair, label, "ended")
            self.view_only(pair, label, screens)
        pair.stop()

    def withdraws(self, label, act, pair, control=False):
        began = time.monotonic()
        act()
        what = "the node and both grants" if control else "the node"

        def gone():
            return not self.nodes() and not (
                control and (self.grants("ScreenCast") or self.grants("RemoteDesktop")))

        until(gone, f"{label}: {what} to go", WITHDRAWN + 3)
        elapsed = time.monotonic() - began
        print(f"measured: {label} removed {what} in {elapsed:.2f} s", flush=True)
        check(elapsed <= WITHDRAWN, f"{label} removes {what} within two seconds")
        time.sleep(max(0, began + WITHDRAWN + 1 - time.monotonic()))
        _, _, age = pair.frames()
        last = time.monotonic() - age - began
        print(f"measured: {label}: the last frame arrived {last:.2f} s after it", flush=True)
        check(last <= WITHDRAWN, f"{label}: no frame more than two seconds after it")

    def cancel(self):
        pair = Pair(self)
        self.allow(pair, "cancel", "cancel")
        check(pair.host.call("ended") == ["host", "portal"], "Cancel ends the session")
        check(pair.helper.call("ended") == ["helper", "ended-by-peer"],
              "Cancel ends it for the helper")
        check(not self.nodes(), "Cancel gives no node")
        pair.stop()

    def session(self, label, control):
        """A granted session, with control of it if CONTROL."""
        if not control:
            return self.granted(label)
        pair = self.granted(label + "-control")
        self.grant_control(pair, label + "-control")
        return pair

    def find_stop_sharing(self):
        """The shell's Stop Screen Sharing button, once it is showing."""
        import gi
        gi.require_version("Atspi", "2.0")
        from gi.repository import Atspi

        def find(accessible):
            try:
                if (accessible.get_name() == "Stop Screen Sharing"
                        and accessible.get_role_name() in ("button", "push button")
                        and accessible.get_state_set().contains(Atspi.StateType.SHOWING)):
                    return accessible
                for index in range(accessible.get_child_count()):
                    found = find(accessible.get_child_at_index(index))
                    if found:
                        return found
            except Exception:
                pass
            return None

        return until(lambda: find(Atspi.get_desktop(0)), "the Stop Screen Sharing button")

    def stop_sharing(self):
        """Finds the button now. What it returns only presses it, so that a
        timed ending does not count the search."""
        button = self.find_stop_sharing()
        return lambda: button.get_action_iface().do_action(0)

    def indicator(self, control=False):
        pair = self.session("indicator", control)
        self.withdraws("Stop Screen Sharing", self.stop_sharing(), pair, control)
        check(pair.host.call("ended") == ["host", "portal"],
              "Stop Screen Sharing ends the session")
        pair.stop()

    def end(self, control=False):
        pair = self.session("end", control)
        self.withdraws("End", lambda: pair.host.call("end"), pair, control)
        check(pair.host.call("ended") == ["host", "ended"], "End ends the session")
        pair.stop()

    def caller_loss(self, control=False):
        pair = self.session("caller-loss", control)
        self.withdraws("caller loss", pair.host.stop, pair, control)
        pair.stop()

    def killed(self, control=False):
        pair = self.session("killed-service", control)
        self.withdraws("a killed service", pair.host_service.stop, pair, control)
        pair.stop()

    def lock(self):
        # With control: the screen cannot be unlocked for a second lock case.
        pair = self.session("lock", True)
        # Not waited for: it answers only once the lock screen is shown, which
        # is after the compositor has locked.
        calls = []
        self.withdraws("lock", lambda: calls.append(subprocess.Popen(
            ["gdbus", "call", "--session", "--dest", "org.gnome.ScreenSaver",
             "--object-path", "/org/gnome/ScreenSaver",
             "--method", "org.gnome.ScreenSaver.SetActive", "true"],
            stdout=subprocess.DEVNULL)), pair, True)
        check(calls[0].wait(timeout=20) == 0, "the screen locked")
        who, why = pair.host.call("ended")
        check(who == "host" and why in ("portal", "locked"), "a lock ends the session: " + why)
        pair.stop()

    def heard(self):
        """What the test window has recorded."""
        path = self.out / "window-input.log"
        return path.read_text() if path.exists() else ""

    def held(self):
        state = Path(os.environ["TUNA_COMPOSITOR_STATE"]).read_text()
        return json.loads(state)["seat_pressed_key_count"]

    def still(self, pair):
        """Stops the host's own pointer, which would move the one under test."""
        pair.moving.set()
        pair.mover.join()
        time.sleep(1)

    def type_in(self, pair, label, *words):
        """The helper sends one input message, and the window hears it."""
        kind, code, pressed = words
        what = "press" if pressed == "1" else "release"
        # GTK counts keycodes from 8 above evdev's, and the left button as 1.
        line = f"{kind} {what} {int(code) + 8 if kind == 'key' else 1}"
        before = self.heard().splitlines().count(line)
        pair.helper.call(*words)
        until(lambda: self.heard().splitlines().count(line) > before,
              f"{label}: the window to hear {line}", 5)

    def point_at(self, pair, x, y):
        """Moves the helper's pointer to X, Y of the monitor. The position the
        window then records, or None if the pointer is not over it."""
        before = len(motions(self.heard()))
        pair.helper.call("motion", fraction(x, int(MONITOR[0])), fraction(y, int(MONITOR[1])))
        try:
            until(lambda: len(motions(self.heard())) > before, "a motion", 0.5)
        except TimedOut:
            return None
        time.sleep(0.2)
        return motions(self.heard())[-1]

    def pointer(self, pair, label):
        width, height = (int(side) for side in MONITOR)
        for y in range(STEP // 2, height, STEP):
            for x in range(STEP // 2, width, STEP):
                first = self.point_at(pair, x, y)
                if not first:
                    continue
                second = self.point_at(pair, x + MOVE[0], y + MOVE[1])
                check(second is not None
                      and all(abs(b - a - d) <= 1.5 for a, b, d in zip(first, second, MOVE)),
                      f"{label}: the pointer moves in the window by what was sent: "
                      f"{first} to {second}")
                return
        raise RuntimeError(f"{label}: no pointer move reached the window")

    def hold(self, pair, label):
        self.type_in(pair, label, "key", str(SHIFT), "1")
        until(lambda: self.held() == 1, f"{label}: the held key in the seat", 5)

    def released(self, label, began):
        until(lambda: self.held() == 0, f"{label}: the held key to be released",
              WITHDRAWN + 3)
        check(time.monotonic() - began <= WITHDRAWN,
              f"{label}: the held key is released within two seconds")

    def controlled(self, label):
        pair = self.session(label, True)
        self.still(pair)
        return pair

    def view_delivers_nothing(self):
        pair = self.granted("view-only")
        self.still(pair)
        before = self.heard()
        for words in (("key", str(SHIFT), "1"), ("button", str(LEFT), "1"),
                      ("motion", "32768", "32768")):
            sent, _ = pair.helper.ask(*words)
            check(not sent, f"view-only: the helper has no stream for {words[0]}")
        time.sleep(1)
        check(self.heard() == before and self.held() == 0 and not self.remote_calls(),
              "view-only delivers no input and asks no RemoteDesktop portal")
        pair.stop()

    def input_stopped(self):
        """A click, a pointer move and keys, then StopControl by each side."""
        pair = self.controlled("input")
        # The click also gives the window the keyboard focus.
        self.pointer(pair, "input")
        self.type_in(pair, "input", "button", str(LEFT), "1")
        self.type_in(pair, "input", "button", str(LEFT), "0")
        self.type_in(pair, "input", "key", str(SHIFT), "1")
        self.type_in(pair, "input", "key", str(SHIFT), "0")
        check(True, "a click and a key reach the window")
        for side in ("host", "helper"):
            label = f"input-stop-by-{side}"
            if side == "helper":
                self.grant_control(pair, label)
            self.hold(pair, label)
            released = f"key release {SHIFT + 8}"
            before = self.heard().splitlines().count(released)
            began = time.monotonic()
            getattr(pair, side).call("stop-control")
            self.released(label, began)
            until(lambda: self.heard().splitlines().count(released) > before,
                  f"{label}: the window to hear the release", 5)
            check(pair.host.call("changed") == ["host", "ended"], f"{label}: control ended")
            self.helper_told(pair, label, "ended")
            sent, _ = pair.helper.ask("key", str(SHIFT), "1")
            check(not sent and self.held() == 0, f"{label}: no input after control ended")
        pair.stop()

    def input_ended(self):
        """Every ending of the session releases what is held."""
        # Each is made ready first and returns the act that is timed.
        endings = [
            ("Stop Screen Sharing", lambda pair: self.stop_sharing()),
            ("End", lambda pair: lambda: pair.host.call("end")),
            ("caller loss", lambda pair: pair.host.stop),
            ("a killed service", lambda pair: pair.host_service.stop),
            # Last: the screen cannot be unlocked again.
            ("lock", lambda pair: lambda: subprocess.Popen(
                ["gdbus", "call", "--session", "--dest", "org.gnome.ScreenSaver",
                 "--object-path", "/org/gnome/ScreenSaver",
                 "--method", "org.gnome.ScreenSaver.SetActive", "true"],
                stdout=subprocess.DEVNULL)),
        ]
        for name, prepare in endings:
            label = "held-" + name.lower().replace(" ", "-")
            pair = self.controlled(label)
            self.pointer(pair, label)
            self.type_in(pair, label, "button", str(LEFT), "1")
            self.type_in(pair, label, "button", str(LEFT), "0")
            self.hold(pair, label)
            act = prepare(pair)
            began = time.monotonic()
            act()
            self.released(f"{label}: {name}", began)
            pair.stop()

    def run_input(self):
        try:
            self.view_delivers_nothing()
            self.input_stopped()
            self.input_ended()
        finally:
            self.monitor.kill()
            self.monitor.wait()
            for process in self.running:
                process.stop()

    def run(self):
        try:
            self.quiet([], "no portal call and no node before any session")
            for case in (self.cancel, self.indicator, self.end, self.caller_loss,
                         self.killed):
                case()
            check(not self.remote_calls(), "viewing alone asks the RemoteDesktop portal nothing")
            self.control()
            for case in (self.indicator, self.end, self.caller_loss, self.killed):
                case(control=True)
            self.lock()
            before, remote = self.calls(), self.remote_calls()
            self.quiet(before, "nothing is asked after the lock")
            check(self.remote_calls() == remote, "nor for control")
            log = self.calls_path.read_text()
            (self.out / "app-ids.json").write_text(json.dumps(app_ids(log)) + "\n")
            print("measured: app ids the backend was given: " + json.dumps(app_ids(log)))
            geometry = stream_geometry(log)
            (self.out / "stream-geometry.json").write_text(json.dumps(geometry) + "\n")
            print("measured: ScreenCast streams (position, size): " + json.dumps(geometry))
            monitor = ((0, 0), tuple(int(side) for side in MONITOR))
            check(geometry == [monitor] * self.screen_grants,
                  "each ScreenCast Start reply carries the stream's position and size")
            # Cancel grants nothing; the other cases are granted. The
            # frontend's call and its own to the backend are not both counted:
            # the backend has no such method.
            opened = screen_calls(log).count("OpenPipeWireRemote")
            check(opened == self.screen_grants == 10,
                  f"the PipeWire remote is opened once per grant: {opened}")
        finally:
            self.monitor.kill()
            self.monitor.wait()
            for process in self.running:
                process.stop()


def main():
    out, assisted, driver = sys.argv[1:4]
    proof = Proof(Path(out), assisted, driver)
    if os.environ.get("TUNA_ASSIST_GATE") == "control":
        proof.run_input()
        (Path(out) / "assertions.txt").write_text(
            "G-ASSIST-CONTROL pass Through the installed GNOME 51 portal and the compositor, "
            "the packaged tuna-assisted delivers no input while its helper only views; after "
            "control is granted, a click and a key of the helper reach a GTK window and a "
            "pointer move moves in it by as many pixels as were sent; a held key is released "
            "within two seconds of StopControl from either side, Stop Screen Sharing, End, the "
            "caller leaving, a killed service and a lock\n")
        return
    proof.run()
    (Path(out) / "assertions.txt").write_text(
        "G-ASSIST-CONSENT pass Through the installed GNOME 51 portal, the packaged "
        "tuna-assisted asks for no screen before Allow; Cancel ends the session with no "
        "PipeWire node; after a grant, Stop Screen Sharing, End, the caller leaving, a "
        "killed service and a lock each remove the node within two seconds; the PipeWire "
        "remote is opened only after a grant\n"
        "G-ASSIST-VIEW pass Through the installed GNOME 51 portal, the packaged "
        "tuna-assisted sends its paired helper no frame before the grant; after it, a frame "
        "decoded with vp8dec has the size of the monitor and shows the window on it; after "
        "Stop Screen Sharing, End, the caller leaving, a killed service and a lock, no frame "
        "arrives more than two seconds later\n"
        "G-ASSIST-CONTROL-CONSENT pass Through the installed GNOME 51 portal, the packaged "
        "tuna-assisted makes no RemoteDesktop portal call and the compositor has no "
        "RemoteDesktop session before AnswerControl(true); an accepted dialog gives one beside "
        "the ScreenCast session and the helper is told; a cancelled dialog refuses control; "
        "StopControl from either side removes only the RemoteDesktop session and frames keep "
        "arriving; Stop Screen Sharing, End, the caller leaving, a killed service and a lock "
        "each remove both within two seconds; the ScreenCast Start reply carries the stream's "
        "position and size. No input is sent\n")


if __name__ == "__main__":
    main()
