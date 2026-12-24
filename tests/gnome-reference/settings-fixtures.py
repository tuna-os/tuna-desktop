#!/usr/bin/python3
"""Fixtures for settings-scenes.js (P-ST-11, #365) in the reference container.

`install` writes what GNOME Shell reads from the system data directories: an
app and a gnome-shell search-provider .ini for each provider, the app the icon
scene draws, and an icon theme whose one icon is solid magenta. It runs before
GNOME Shell starts. `serve` answers for the providers on the session bus,
appending each query it is asked to CALLS, and for gnome-session's CanShutdown,
CanReboot and CanSuspend (all "available"), without which GNOME offers no Power
Off, Restart or Suspend. It offers Suspend on the lock screen whatever
restart-enabled says.
"""
import json
import sys
from pathlib import Path

# The V- gates' providers (scripts/lib/vm_search_gates.py): `optin` is
# DefaultDisabled, `zlate` is last by desktop id and first in sort-order.
# query: {role: (results, seconds before the answer)}.
ROLES = ("burst", "optin", "tail", "zlate")
PLAN = {
    "vmorder": {"burst": (1, 1), "tail": (1, 0), "zlate": (1, 2)},
    "vmdedup": {"burst": (1, 0)},
    "vmoptin": {"optin": (2, 0), "tail": (1, 0)},
}
APPS = {"burst": "Vmdedup Burst", "optin": "Vmoptin Optin", "tail": "Vmsource Tail",
        "zlate": "Vmsource Zlate", "ordertile": "Vmorder Tile", "icontile": "Vmicon Tile"}
ICON, THEME = "applications-system", "TunaReferenceIcons"
CALLS = Path("/out/search-calls.jsonl")
# GNOME Shell 51's view of gnome-session; each answers ActionAvailability 3, available.
SESSION_XML = (
    "<node><interface name='org.gnome.SessionManager'>"
    "<method name='CanShutdown'><arg type='u' direction='out'/></method>"
    "<method name='CanReboot'><arg type='u' direction='out'/></method>"
    "<method name='CanSuspend'><arg type='u' direction='out'/></method>"
    "</interface></node>")
SESSION_REPLY = ("(u)", (3,))


def bus_name(role):
    return f"org.tuna.RefSearch.{role}"


def install(data=Path("/usr/share")):
    files = {}
    for role in ROLES:
        files[data / f"gnome-shell/search-providers/tuna-ref-{role}.ini"] = (
            f"[Shell Search Provider]\nDesktopId=tuna-ref-{role}.desktop\nBusName={bus_name(role)}\n"
            f"ObjectPath=/org/tuna/RefSearch/{role}\nVersion=2\n"
            + ("DefaultDisabled=true\n" if role == "optin" else ""))
    for name, title in APPS.items():
        files[data / f"applications/tuna-ref-{name}.desktop"] = (
            f"[Desktop Entry]\nType=Application\nName={title}\nExec=true\nTerminal=false\n"
            + (f"Icon={ICON}\n" if name == "icontile" else ""))
    theme = data / "icons" / THEME
    files[theme / "index.theme"] = (
        f"[Icon Theme]\nName={THEME}\nComment=Tuna Desktop reference fixture\nInherits=Adwaita,hicolor\n"
        "Directories=scalable/apps\n\n[scalable/apps]\nContext=Applications\nType=Scalable\nSize=96\n"
        "MinSize=8\nMaxSize=512\n")
    files[theme / f"scalable/apps/{ICON}.svg"] = (
        '<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96">'
        '<rect width="96" height="96" fill="#ff00ff"/></svg>\n')
    for path, text in files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)


def serve():
    from gi.repository import Gio, GLib

    def method(name, ins, outs):
        args = [f"<arg type='{t}' direction='in'/>" for t in ins]
        args += [f"<arg type='{t}' direction='out'/>" for t in outs]
        return f"<method name='{name}'>{''.join(args)}</method>"

    provider = Gio.DBusNodeInfo.new_for_xml(
        "<node><interface name='org.gnome.Shell.SearchProvider2'>"
        + method("GetInitialResultSet", ["as"], ["as"])
        + method("GetSubsearchResultSet", ["as", "as"], ["as"])
        + method("GetResultMetas", ["as"], ["aa{sv}"])
        + method("ActivateResult", ["s", "as", "u"], [])
        + method("LaunchSearch", ["as", "u"], [])
        + "</interface></node>").interfaces[0]
    session = Gio.DBusNodeInfo.new_for_xml(SESSION_XML).interfaces[0]
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)

    def answer(invocation, role, query, count):
        ids = [f"{query}:{n}" for n in range(1, count + 1)]
        invocation.return_value(GLib.Variant("(as)", (ids,)))
        return GLib.SOURCE_REMOVE

    def called(_bus, _sender, path, _interface, name, parameters, invocation):
        role, args = path.rsplit("/", 1)[1], parameters.unpack()
        if name in ("GetInitialResultSet", "GetSubsearchResultSet"):
            query = " ".join(args[-1])
            count, delay = PLAN.get(query, {}).get(role, (0, 0))
            if query in PLAN:  # not the prefixes typed on the way to one
                with CALLS.open("a") as log:
                    log.write(json.dumps({"role": role, "query": query}) + "\n")
            GLib.timeout_add(delay * 1000, answer, invocation, role, query, count)
        elif name == "GetResultMetas":
            metas = []
            for ident in args[0]:
                query, number = ident.split(":")
                metas.append({"id": GLib.Variant("s", ident),
                              "name": GLib.Variant("s", f"{role.title()} {query} {number}")})
            invocation.return_value(GLib.Variant("(aa{sv})", (metas,)))
        else:
            invocation.return_value(None)

    for role in ROLES:
        bus.register_object(f"/org/tuna/RefSearch/{role}", provider, called, None, None)
        Gio.bus_own_name_on_connection(bus, bus_name(role), Gio.BusNameOwnerFlags.NONE, None, None)
    bus.register_object("/org/gnome/SessionManager", session,
                        lambda *call: call[-1].return_value(GLib.Variant(*SESSION_REPLY)), None, None)
    Gio.bus_own_name_on_connection(bus, "org.gnome.SessionManager", Gio.BusNameOwnerFlags.NONE, None, None)
    GLib.MainLoop().run()


if __name__ == "__main__":
    {"install": install, "serve": serve}[sys.argv[1]]()
