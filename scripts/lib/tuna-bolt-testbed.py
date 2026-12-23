#!/usr/bin/python3
"""Run the real boltd over an emulated Thunderbolt domain (umockdev).

Usage: umockdev-wrapper /usr/bin/python3 tuna-bolt-testbed.py STATE_DIR

ADR 0008 labelled emulated-device evidence for P-SY-14 (#1208): the
daemon is the distribution's boltd, unmodified; only the kernel side is
emulated, the way bolt's own tests/test-integration emulates it. Must run
under umockdev-wrapper (LD_PRELOAD of libumockdev-preload), which boltd
inherits, so its udev enumeration, uevents and sysfs writes go to this
process's testbed instead of the machine's /sys.

On the bus at $DBUS_SYSTEM_BUS_ADDRESS (the proof's private system bus)
it starts boltd -v with its database in STATE_DIR/db, over one domain at
security level "user" (SL1: authorising writes 1 to the device's
`authorized` attribute, no key) holding its host. Commands on stdin, one
per line, each answered on stdout:

  plug NAME   add an unauthorised peripheral called NAME under the host
              (as a hot-plug: udev "add"); answers "plugged NAME UID SYSPATH"

When boltd writes a device's `authorized` attribute, the testbed emits
the "change" uevent the kernel would (test-integration's reload_auth),
and logs "authorized UID VALUE". "ready" is printed once boltd answers
on the bus; boltd's own log is STATE_DIR/boltd.log.
"""
import os
import subprocess
import sys
import threading
import time
import uuid

import gi

gi.require_version("UMockdev", "1.0")
from gi.repository import Gio, GLib, UMockdev  # noqa: E402

SERVICE_FILE = "/usr/share/dbus-1/system-services/org.freedesktop.bolt.service"

state = os.path.abspath(sys.argv[1])


def boltd_path():
    with open(SERVICE_FILE) as f:
        for line in f:
            if line.startswith("Exec="):
                return line.split("=", 1)[1].strip()
    sys.exit(f"tuna-bolt-testbed: no Exec= in {SERVICE_FILE}")


def say(line):
    print(line, flush=True)


bed = UMockdev.Testbed.new()
# Only now: umockdev looks at /sys, which the preload redirects once a
# testbed exists, and remembers its first answer.
if not UMockdev.in_mock_environment():
    sys.exit("tuna-bolt-testbed: run under umockdev-wrapper")
db = os.path.join(state, "db")
run = os.path.join(state, "run")
for sub in ("devices", "domains", "keys"):
    os.makedirs(os.path.join(db, sub), exist_ok=True)
os.makedirs(run, exist_ok=True)

# The native host interface, domain0 at SL1 and its host (always
# authorised), as test-integration's add_domain_host.
nhi = bed.add_device("pci", "0000:00:0d.0", None,
                     ["class", "0x088000", "vendor", "0x8086", "device", "0x15d2"],
                     ["DRIVER", "thunderbolt"])
domain = bed.add_device("thunderbolt", "domain0", nhi,
                        ["security", "user", "boot_acl", ",,,,,,,,,,,,,,,"],
                        ["DEVTYPE", "thunderbolt_domain"])
host = bed.add_device("thunderbolt", "0-0", domain,
                      ["device_name", "Laptop", "device", "0x23", "vendor_name", "GNOME.org",
                       "vendor", "0x23", "authorized", "1", "unique_id", str(uuid.uuid4())],
                      ["DEVTYPE", "thunderbolt_device"])

env = dict(os.environ, UMOCKDEV_DIR=bed.get_root_dir(), SYSTEMD_DEVICE_VERIFY_SYSFS="0",
           STATE_DIRECTORY=db, RUNTIME_DIRECTORY=run, G_DEBUG="fatal-criticals")
log = open(os.path.join(state, "boltd.log"), "w")
boltd = subprocess.Popen([boltd_path(), "-v"], env=env, stdout=log, stderr=subprocess.STDOUT)

bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
for _ in range(100):
    try:
        bus.call_sync("org.freedesktop.bolt", "/org/freedesktop/bolt",
                      "org.freedesktop.DBus.Properties", "Get",
                      GLib.Variant("(ss)", ("org.freedesktop.bolt1.Manager", "Version")),
                      None, Gio.DBusCallFlags.NONE, 1000, None)
        break
    except GLib.Error:
        if boltd.poll() is not None:
            sys.exit(f"tuna-bolt-testbed: boltd exited {boltd.returncode}; see boltd.log")
        time.sleep(0.1)
else:
    sys.exit("tuna-bolt-testbed: boltd did not answer on the bus")

# syspath -> (uid, last authorized value): the devices whose
# `authorized` attribute is watched for boltd's write.
devices = {}
lock = threading.Lock()


def read_authorized(syspath):
    with open(os.path.join(syspath, "authorized")) as f:
        return f.read().strip()


def watch():
    """The kernel's side of an authorisation: boltd writes `authorized`,
    the kernel announces the change."""
    while boltd.poll() is None:
        with lock:
            for syspath, (uid, seen) in list(devices.items()):
                now = read_authorized(syspath)
                if now != seen:
                    devices[syspath] = (uid, now)
                    bed.uevent(syspath, "change")
                    say(f"authorized {uid} {now}")
        time.sleep(0.05)
    say(f"boltd exited {boltd.returncode}")


threading.Thread(target=watch, daemon=True).start()
say("ready")

index = 1
for line in sys.stdin:
    command, _, name = line.strip().partition(" ")
    if command != "plug" or not name:
        say(f"error unknown command {line.strip()!r}")
        continue
    uid = str(uuid.uuid4())
    with lock:
        syspath = bed.add_device("thunderbolt", f"0-{index}", host,
                                 ["device_name", name, "device", "0x23", "vendor_name", "GNOME.org",
                                  "vendor", "0x23", "authorized", "0", "unique_id", uid],
                                 ["DEVTYPE", "thunderbolt_device"])
        devices[syspath] = (uid, "0")
    index += 1
    say(f"plugged {name} {uid} {syspath}")

boltd.terminate()
boltd.wait()
