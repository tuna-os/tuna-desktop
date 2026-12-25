#!/usr/bin/python3
"""G-ASSIST-CONSENT (ADR 0028 step 3, #1825): an allowed attended-help session
against the installed GNOME portal.

The host is the candidate's tuna-assisted on the desktop's session bus. The
helper is a second one on a bus of its own. Both are driven through the built
`assist-net-proof-side` example, which is also each bus's stand-in
org.tunaos.Identity1. They find each other over mDNS on the stage's veth pair.

Usage: tuna-assist-consent-proof.py OUT TUNA_ASSISTED DRIVER
"""
import importlib.util
import json
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import time

# Each of these is to remove the node within this long.
WITHDRAWN = 2.0
# Any one answer of a side.
ANSWER = 45.0
NODE = "tuna-screen-cast"
LIB = Path(__file__).resolve().parent


def check(truth, what):
    if not truth:
        raise RuntimeError(what)
    print("ok: " + what, flush=True)


def until(done, what, seconds=30.0):
    deadline = time.monotonic() + seconds
    while True:
        value = done()
        if value:
            return value
        if time.monotonic() >= deadline:
            raise RuntimeError("timed out waiting for " + what)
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


class Pair:
    """A paired host and helper, each with its own service and client."""

    def __init__(self, proof):
        self.proof, self.processes = proof, []
        sides = []
        for name, env in (("host", proof.host_env), ("helper", proof.helper_env)):
            log = f"journey-assist-{name}.log"
            service = self.start([proof.assisted], env, log)
            client = self.start([proof.driver, "client"], env, log)
            client.line()
            until(lambda: "org.tunaos.Assist1.Error" in client.ask("state")[1][0],
                  f"the {name}'s tuna-assisted")
            sides.append((service, client))
        (self.host_service, self.host), (_, self.helper) = sides
        code, label = self.host.call("start")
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

    def stop(self):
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
        with (self.out / f"journey-consent-{label}.log").open("w") as log:
            subprocess.run(
                [sys.executable, str(LIB / "tuna-portal-consent.py"),
                 str(self.out / f"a11y-{label}.json"), decision, "--kind", "screencast"],
                check=True, stdout=log, stderr=log, timeout=60)
        check(self.calls()[len(before):][:1] == ["CreateSession"],
              f"{label}: Allow asked the portal")

    def granted(self, label):
        pair = Pair(self)
        self.allow(pair, "grant", label)
        until(self.nodes, f"{label}: the screen cast node")
        check(pair.host.call("state")[0] == "paired", f"{label}: the screen is granted")
        return pair

    def withdraws(self, label, act):
        began = time.monotonic()
        act()
        until(lambda: not self.nodes(), f"{label}: the node to go", WITHDRAWN + 3)
        elapsed = time.monotonic() - began
        print(f"measured: {label} removed the node in {elapsed:.2f} s", flush=True)
        check(elapsed <= WITHDRAWN, f"{label} removes the node within two seconds")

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
        self.withdraws("Stop Screen Sharing", lambda: button.get_action_iface().do_action(0))
        check(pair.host.call("ended") == ["host", "portal"],
              "Stop Screen Sharing ends the session")
        pair.stop()

    def end(self):
        pair = self.granted("end")
        self.withdraws("End", lambda: pair.host.call("end"))
        check(pair.host.call("ended") == ["host", "ended"], "End ends the session")
        pair.stop()

    def caller_loss(self):
        pair = self.granted("caller-loss")
        self.withdraws("caller loss", pair.host.stop)
        pair.stop()

    def killed(self):
        pair = self.granted("killed-service")
        self.withdraws("a killed service", pair.host_service.stop)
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
            stdout=subprocess.DEVNULL)))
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
            check("OpenPipeWireRemote" not in screen_calls(log),
                  "the PipeWire remote is never opened")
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
        "remote is never opened\n")


if __name__ == "__main__":
    main()
