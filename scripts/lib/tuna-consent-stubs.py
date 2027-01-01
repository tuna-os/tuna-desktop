#!/usr/bin/python3
"""Stand-ins for runa/consent, on the session bus of its headless session.

Usage: tuna-consent-stubs.py LOG
       tuna-consent-stubs.py --ask LOG
       tuna-consent-stubs.py --choices LOG
       tuna-consent-stubs.py --portal NAME LOG
       tuna-consent-stubs.py --screenshot-backend LOG
       tuna-consent-stubs.py --app camera|screenshot LOG

org.tunaos.Identity1 (WhoAmI), the compositor's org.tuna.Shell.Identity, which
a headless compositor doesn't take and which names the owner of
org.freedesktop.impl.portal.desktop.tuna as the shell, and the GTK backend's Access, which
refuses and records that it was asked. Run it from a file that passes the
portal's check of the compositor.

With --ask it instead stands in for the Accounts portal: it owns its name, asks
three questions that it closes without waiting, records that all ended so, then
asks one more, closes it once LOG.close is there, records how the call ended and
whether the request object is gone, and exits.

With --choices it stands in for the portal too: it records how a question with
malformed choices ends, then asks one with labels of its own, an icon, modal
and a check box, and one without any of them, records the answer of each, and exits.

With --portal it stands in for the portal that owns NAME: it asks one question
under the Tuna backend's name, records the answer and exits.

With --screenshot-backend it is the Screenshot backend that the real portal frontend
needs before it asks anybody about a screenshot. It takes no picture.

With --app it is an app, to run in a sandbox: it asks the real frontend for the camera
or for a screenshot and records the response's code and then what the permission
store has for it (`saved: none` when nothing). Once LOG.close is there it closes its
request instead of waiting for the response.
"""
import os
import sys

from gi.repository import Gio, GLib

SERVICES = {
    "org.tunaos.Identity1": ("/org/tunaos/Identity1", """<node>
      <interface name="org.tunaos.Identity1">
        <method name="WhoAmI"><arg type="a{sv}" direction="out"/></method>
      </interface></node>"""),
    "org.tuna.Shell.Identity": ("/org/tuna/Shell/Identity", """<node>
      <interface name="org.tuna.Shell.Identity1">
        <method name="ListShellNames"><arg type="as" direction="out"/></method>
      </interface></node>"""),
    "org.freedesktop.impl.portal.desktop.gtk": ("/org/freedesktop/portal/desktop", """<node>
      <interface name="org.freedesktop.impl.portal.Access">
        <method name="AccessDialog"><arg type="o" direction="in"/>
          <arg type="s" direction="in"/><arg type="s" direction="in"/>
          <arg type="s" direction="in"/><arg type="s" direction="in"/>
          <arg type="s" direction="in"/><arg type="a{sv}" direction="in"/>
          <arg type="u" direction="out"/><arg type="a{sv}" direction="out"/></method>
      </interface></node>"""),
}

log = open(sys.argv[-1], "a", buffering=1)
bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def ask():
    handle = "/org/freedesktop/portal/desktop/request/stub/closed"
    loop = GLib.MainLoop()

    def close():
        bus.call_sync("org.freedesktop.impl.portal.desktop.tuna", handle, "org.freedesktop.impl.portal.Request",
                      "Close", None, None, Gio.DBusCallFlags.NONE, 5000, None)

    def dialog(at, title, timeout, done):
        question = (at, "org.example.Closed", "", title, "", "Body", {})
        bus.call("org.freedesktop.impl.portal.desktop.tuna", "/org/freedesktop/portal/desktop",
                 "org.freedesktop.impl.portal.Access", "AccessDialog",
                 GLib.Variant("(osssssa{sv})", question), None, Gio.DBusCallFlags.NONE,
                 timeout, None, done)

    def close_early():
        # A Close that follows its call at once must not be lost. The time limit is well
        # under the question's 20 s, after which the call would end with an error anyway.
        context = GLib.MainContext.default()
        for n in range(3):
            early = f"{handle}{n}"
            ends = []

            def ended(_bus, result):
                try:
                    ends.append(str(bus.call_finish(result).unpack()))
                except GLib.Error as error:
                    ends.append(Gio.DBusError.get_remote_error(error))

            dialog(early, "Early question?", 5000, ended)
            bus.call("org.freedesktop.impl.portal.desktop.tuna", early, "org.freedesktop.impl.portal.Request",
                     "Close", None, None, Gio.DBusCallFlags.NONE, 5000, None,
                     lambda _bus, result: None)
            while not ends:
                context.iteration(True)
            if ends != ["org.freedesktop.DBus.Error.Failed"]:
                print("early:", ends, file=log)
                return
        print("closed early", file=log)

    def answered(_bus, result):
        try:
            print("answered:", bus.call_finish(result).unpack(), file=log)
        except GLib.Error as error:
            print("ended:", Gio.DBusError.get_remote_error(error), file=log)
        try:
            close()
            print("still there", file=log)
        except GLib.Error:
            print("gone", file=log)
        loop.quit()

    def close_when_told():
        if not os.path.exists(sys.argv[-1] + ".close"):
            return True
        close()
        return False

    def owned(*_):
        close_early()
        dialog(handle, "Closed question?", 60000, answered)
        GLib.timeout_add(200, close_when_told)

    Gio.bus_own_name_on_connection(bus, "org.tunaos.portal.Accounts",
                                   Gio.BusNameOwnerFlags.DO_NOT_QUEUE, owned, None)
    loop.run()


def ask_choices():
    def options(**values):
        return {name: GLib.Variant(kind, value) for name, (kind, value) in values.items()}

    questions = [
        ("malformed", options(choices=("s", "none"))),
        ("labelled", options(grant_label=("s", "_Turn On"), deny_label=("s", "Not Now"),
                             icon=("s", "find-location-symbolic"), modal=("b", True),
                             choices=("a(ssa(ss)s)", [("remember", "Remember", [], "false")]))),
        ("plain", {}),
    ]
    loop = GLib.MainLoop()

    def ask_next(*_):
        if not questions:
            loop.quit()
            return False
        name, asked = questions.pop(0)
        question = (f"/org/freedesktop/portal/desktop/request/stub/{name}",
                    f"org.example.{name}", "", f"A {name} question?", "", "Body", asked)

        def answered(_bus, result):
            try:
                print(f"{name}:", bus.call_finish(result).unpack(), file=log)
            except GLib.Error as error:
                print(f"{name}:", Gio.DBusError.get_remote_error(error), file=log)
            ask_next()

        bus.call("org.freedesktop.impl.portal.desktop.tuna", "/org/freedesktop/portal/desktop",
                 "org.freedesktop.impl.portal.Access", "AccessDialog",
                 GLib.Variant("(osssssa{sv})", question), None, Gio.DBusCallFlags.NONE,
                 60000, None, answered)
        return False

    Gio.bus_own_name_on_connection(bus, "org.tunaos.portal.Accounts",
                                   Gio.BusNameOwnerFlags.DO_NOT_QUEUE, ask_next, None)
    loop.run()


def ask_as(owner):
    loop = GLib.MainLoop()

    def answered(_bus, result):
        try:
            print("answered:", bus.call_finish(result).unpack(), file=log)
        except GLib.Error as error:
            print("ended:", Gio.DBusError.get_remote_error(error), file=log)
        loop.quit()

    def owned(*_):
        question = ("/org/freedesktop/portal/desktop/request/stub/portal",
                    "org.example.Portal", "", f"A question of {owner}?", "", "Body", {})
        bus.call("org.freedesktop.impl.portal.desktop.tuna", "/org/freedesktop/portal/desktop",
                 "org.freedesktop.impl.portal.Access", "AccessDialog",
                 GLib.Variant("(osssssa{sv})", question), None, Gio.DBusCallFlags.NONE,
                 60000, None, answered)

    def taken(*_):
        print("taken", file=log)
        loop.quit()

    # Something in the session may have activated the real xdg-desktop-portal; it allows
    # replacement, so take its name over.
    flags = Gio.BusNameOwnerFlags.REPLACE | Gio.BusNameOwnerFlags.DO_NOT_QUEUE
    Gio.bus_own_name_on_connection(bus, owner, flags, owned, taken)
    loop.run()


def screenshot_backend():
    node = Gio.DBusNodeInfo.new_for_xml("""<node>
      <interface name="org.freedesktop.impl.portal.Screenshot">
        <property name="version" type="u" access="read"/>
      </interface></node>""")
    bus.register_object("/org/freedesktop/portal/desktop", node.interfaces[0], None,
                        lambda *_: GLib.Variant("u", 2), None)
    Gio.bus_own_name_on_connection(bus, "org.tuna.proof.Screenshot",
                                   Gio.BusNameOwnerFlags.DO_NOT_QUEUE,
                                   lambda *_: print("ready", file=log), None)
    GLib.MainLoop().run()


def app(portal):
    loop = GLib.MainLoop()
    desktop, path = "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop"
    table = {"camera": ("devices", "camera"), "screenshot": ("screenshot", "screenshot")}[portal]
    with open("/.flatpak-info") as info:
        app_id = next(line.split("=", 1)[1].strip() for line in info if line.startswith("name="))

    def saved():
        try:
            permissions = bus.call_sync(
                "org.freedesktop.impl.portal.PermissionStore",
                "/org/freedesktop/impl/portal/PermissionStore",
                "org.freedesktop.impl.portal.PermissionStore", "Lookup",
                GLib.Variant("(ss)", table), None, Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]
        except GLib.Error:
            permissions = {}
        print("saved:", permissions.get(app_id, ["none"])[0], file=log)
        loop.quit()

    def response(*arguments):
        print("response:", arguments[5].unpack()[0], file=log)
        # The frontend stores the answer before it emits the response.
        saved()

    bus.signal_subscribe(desktop, "org.freedesktop.portal.Request", "Response", None, None,
                         Gio.DBusSignalFlags.NONE, response)
    if portal == "camera":
        method = ("org.freedesktop.portal.Camera", "AccessCamera", GLib.Variant("(a{sv})", ({},)))
    else:
        options = {"interactive": GLib.Variant("b", False)}
        method = ("org.freedesktop.portal.Screenshot", "Screenshot",
                  GLib.Variant("(sa{sv})", ("", options)))
    handle = bus.call_sync(desktop, path, *method, None, Gio.DBusCallFlags.NONE, 30000,
                           None).unpack()[0]
    print("asked", file=log)

    def close_when_told():
        if not os.path.exists(sys.argv[-1] + ".close"):
            return True
        bus.call_sync(desktop, handle, "org.freedesktop.portal.Request", "Close", None, None,
                      Gio.DBusCallFlags.NONE, 5000, None)
        print("closed", file=log)
        # Time for the backend's answer to reach the frontend.
        GLib.timeout_add(1000, saved)
        return False

    GLib.timeout_add(200, close_when_told)
    loop.run()


def call(_bus, _sender, _path, _interface, method, _parameters, invocation):
    print(method, file=log)
    if method == "ListShellNames":
        owner = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                              "org.freedesktop.DBus", "GetNameOwner",
                              GLib.Variant("(s)", ("org.freedesktop.impl.portal.desktop.tuna",)), None,
                              Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]
        invocation.return_value(GLib.Variant("(as)", ([owner],)))
    elif method == "WhoAmI":
        fields = {"user-id": "@ada:example.org", "homeserver-url": "https://example.org",
                  "p2panda-key": "ada-public-key"}
        invocation.return_value(GLib.Variant("(a{sv})", ({k: GLib.Variant("s", v)
                                                          for k, v in fields.items()},)))
    else:
        invocation.return_value(GLib.Variant("(ua{sv})", (1, {})))


if sys.argv[1] == "--ask":
    ask()
    sys.exit()
if sys.argv[1] == "--choices":
    ask_choices()
    sys.exit()
if sys.argv[1] == "--portal":
    ask_as(sys.argv[2])
    sys.exit()
if sys.argv[1] == "--screenshot-backend":
    screenshot_backend()
    sys.exit()
if sys.argv[1] == "--app":
    app(sys.argv[2])
    sys.exit()

for name, (path, xml) in SERVICES.items():
    bus.register_object(path, Gio.DBusNodeInfo.new_for_xml(xml).interfaces[0], call, None, None)
    Gio.bus_own_name_on_connection(bus, name, Gio.BusNameOwnerFlags.DO_NOT_QUEUE, None, None)
print("ready", file=log)
GLib.MainLoop().run()
