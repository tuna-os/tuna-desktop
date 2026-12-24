#!/usr/bin/env python3
"""Guest side of scripts/tuna-corral-identity-journey.

Runs in the VM as the test user, on the session bus of the logged-in Tuna
session, and calls org.tunaos.Identity1 (crates/identityd/src/service.rs) as
an app's host side does; the first call starts tuna-identityd. Prints one
JSON object. A D-Bus error is printed as {"error": its name}.

  identity_guest.py who-am-i              WhoAmI's properties
  identity_guest.py use-recovery-key      UseRecoveryKey, the key read from
                                          stdin: {"outcome": ...}
  identity_guest.py set-published BOOL    SetPublished, true or false
  identity_guest.py resolve-user USER_ID  {"keys": [...], "verified": ...}
  identity_guest.py resolve-key KEY       {"user_id": ..., "verified": ...}
"""
import json
import sys

from gi.repository import Gio, GLib

BUS_NAME = INTERFACE = 'org.tunaos.Identity1'
OBJECT_PATH = '/org/tunaos/Identity1'
TIMEOUT_MS = 150_000  # the daemon asks the homeserver before it answers


def call(method, signature=None, *args):
    """The method's reply as a tuple."""
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    parameters = GLib.Variant(signature, args) if signature else None
    return bus.call_sync(BUS_NAME, OBJECT_PATH, INTERFACE, method, parameters, None,
                         Gio.DBusCallFlags.NONE, TIMEOUT_MS, None).unpack()


def answer(op, args):
    if op == 'who-am-i':
        return call('WhoAmI')[0]
    if op == 'use-recovery-key':
        return {'outcome': call('UseRecoveryKey', '(s)', sys.stdin.read().strip())[0]}
    if op == 'set-published':
        call('SetPublished', '(b)', {'true': True, 'false': False}[args[0]])
        return {'ok': True}
    if op == 'resolve-user':
        keys, verified = call('ResolveUser', '(s)', args[0])
        return {'keys': keys, 'verified': verified}
    if op == 'resolve-key':
        user_id, verified = call('ResolveKey', '(s)', args[0])
        return {'user_id': user_id, 'verified': verified}
    raise SystemExit(f'unknown operation {op}')


def main():
    try:
        result = answer(sys.argv[1], sys.argv[2:])
    except GLib.Error as e:
        # The name only: a message could repeat what was sent. Errors made
        # on this side (no bus, timeout) have no D-Bus name.
        result = {'error': Gio.DBusError.get_remote_error(e) or f'{e.domain}:{e.code}'}
    print(json.dumps(result))


if __name__ == '__main__':
    main()
