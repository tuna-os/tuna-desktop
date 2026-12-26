#!/usr/bin/python3
"""G-ASSIST-CONSENT and G-ASSIST-VIEW (ADR 0028 steps 3 and 4b-ii, #1825): an
allowed attended-help session against the installed GNOME portal.

The host is the candidate's tuna-assisted on the desktop's session bus. The
helper is a second one on a bus of its own. Both are driven through the built
`assist-net-proof-side` example, which is also each bus's stand-in
org.tunaos.Identity1. They find each other over mDNS on the stage's veth pair.
In the cases that grant the screen, the helper is the driver itself, which
decodes the frames it is sent; only Cancel uses the helper's service. The
pointer is kept moving so that the screen keeps changing.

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
             "type='method_call',interface='org.freedesktop.impl.portal.ScreenCast'"],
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
        with (self.out / f"journey-consent-{label}.log").open("w") as log:
            subprocess.run(
                [sys.executable, str(LIB / "tuna-portal-consent.py"),
                 str(self.out / f"a11y-{label}.json"), decision, "--kind", "screencast"],
                check=True, stdout=log, stderr=log, timeout=60)
        check(self.calls()[len(before):][:1] == ["CreateSession"],
              f"{label}: Allow asked the portal")

    def granted(self, label):
        pair = Pair(self, viewer=True)
        self.allow(pair, "grant", label)
        until(self.nodes, f"{label}: the screen cast node")
        check(pair.host.call("state")[0] == "paired", f"{label}: the screen is granted")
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

    def withdraws(self, label, act, pair):
        began = time.monotonic()
        act()
        until(lambda: not self.nodes(), f"{label}: the node to go", WITHDRAWN + 3)
        elapsed = time.monotonic() - began
        print(f"measured: {label} removed the node in {elapsed:.2f} s", flush=True)
        check(elapsed <= WITHDRAWN, f"{label} removes the node within two seconds")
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

    def indicator(self):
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

        pair = self.granted("indicator")
        button = until(lambda: find(Atspi.get_desktop(0)), "the Stop Screen Sharing button")
        self.withdraws("Stop Screen Sharing", lambda: button.get_action_iface().do_action(0),
                       pair)
        check(pair.host.call("ended") == ["host", "portal"],
              "Stop Screen Sharing ends the session")
        pair.stop()

    def end(self):
        pair = self.granted("end")
        self.withdraws("End", lambda: pair.host.call("end"), pair)
        check(pair.host.call("ended") == ["host", "ended"], "End ends the session")
        pair.stop()

    def caller_loss(self):
        pair = self.granted("caller-loss")
        self.withdraws("caller loss", pair.host.stop, pair)
        pair.stop()

    def killed(self):
        pair = self.granted("killed-service")
        self.withdraws("a killed service", pair.host_service.stop, pair)
        pair.stop()

    def lock(self):
        pair = self.granted("lock")
        # Not waited for: it answers only once the lock screen is shown, which
        # is after the compositor has locked.
        calls = []
        self.withdraws("lock", lambda: calls.append(subprocess.Popen(
            ["gdbus", "call", "--session", "--dest", "org.gnome.ScreenSaver",
             "--object-path", "/org/gnome/ScreenSaver",
             "--method", "org.gnome.ScreenSaver.SetActive", "true"],
            stdout=subprocess.DEVNULL)), pair)
        check(calls[0].wait(timeout=20) == 0, "the screen locked")
        who, why = pair.host.call("ended")
        check(who == "host" and why in ("portal", "locked"), "a lock ends the session: " + why)
        pair.stop()

    def run(self):
        try:
            self.quiet([], "no portal call and no node before any session")
            for case in (self.cancel, self.indicator, self.end, self.caller_loss,
                         self.killed, self.lock):
                case()
            before = self.calls()
            self.quiet(before, "nothing is asked after the lock")
            log = self.calls_path.read_text()
            (self.out / "app-ids.json").write_text(json.dumps(app_ids(log)) + "\n")
            print("measured: app ids the backend was given: " + json.dumps(app_ids(log)))
            # Cancel grants nothing; the other five cases are granted. The
            # frontend's call and its own to the backend are not both counted:
            # the backend has no such method.
            opened = screen_calls(log).count("OpenPipeWireRemote")
            check(opened == 5, f"the PipeWire remote is opened once per grant: {opened}")
        finally:
            self.monitor.kill()
            self.monitor.wait()
            for process in self.running:
                process.stop()


def main():
    out, assisted, driver = sys.argv[1:4]
    Proof(Path(out), assisted, driver).run()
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
        "arrives more than two seconds later\n")


if __name__ == "__main__":
    main()
