"""V-MOUNT-HANDLER on the marlin-vm app-integration boot (#361, P-ST-09).

The shell owns org.gtk.MountOperationHandler (crates/shell-gtk/src/
mount_handler.rs), over which GTK apps show their mount prompts. Here nothing
speaks that interface but GTK: a small GTK 4 app asks gvfs to unmount a USB
stick (vm_removable_media's) with a Gtk.MountOperation while an installed app
keeps a file on it open. gvfs finds the mount busy, GTK passes its prompt to
the shell, and the shell's dialog must name the app that is in the way.

- Cancel, clicked: the app's call ends as answered by the user, the dialog
  goes, and the stick stays mounted;
- released: asked again, the holder is stopped instead. gvfs, which retries
  every 2 s, finishes the unmount, the app is told so, and the dialog goes
  with no answer from anyone.

When a retry succeeds, gvfs replies to the app before it signals "aborted"
(gvfs 1.62 gvfsudisks2mount.c unmount_data_free). By then the app's side of
gvfs has forgotten the operation, so GTK never calls the handler's Close. The
dialog goes when the app leaves the bus, so the gate ends the app before it
requires that, and records whether the dialog was still up until then.

gvfs lists the processes with a program the image may lack (lsof, or fuser if
built so). Then the dialog names nobody and the gate fails, naming the program.
"""
import secrets
import time

from vm_removable_media import (DEVICE_TIMEOUT, POLL, Media, MediaError, mounted, mounted_anywhere, present,
                                run_cases)
from vm_shell_gates import has, node_point

GATE = "V-MOUNT-HANDLER"
# gvfs's message, whose first line titles the shell's dialog.
DIALOG, LAYER, CANCEL = "Volume is busy", "tuna-mount-operation", "Cancel"
HOLDER = "Tuna VM stick holder"
# udisks's refusal, then gvfs's listing (10 s at most), then the dialog.
DIALOG_TIMEOUT = 30
LIST_TIMEOUT = 10
ANSWER_TIMEOUT = 15
# Past two of gvfs's retries.
HOLD = 5
PASSED = ("a GTK 4 app's Gtk.MountOperation unmount of a busy FAT USB stick, through gvfs, opens the shell's own "
          "dialog, which lists the app holding the stick; a real click on Cancel ends the app's call and the stick "
          "stays mounted; asked again, stopping the holder lets gvfs finish the unmount, the app is told so and the "
          "dialog goes unanswered (app-integration/mount-handler-busy.json, mount-handler-dialog.png)")


def layer_up(tree):
    return any(layer.get("namespace") == LAYER for layer in tree["scene"].get("layers") or [])


def dialog_open(tree):
    """The shell process's own tree has the dialog's frame, or the compositor
    its layer."""
    return layer_up(tree) or any(node.get("toplevel") == DIALOG for node in tree["nodes"])


class Mounts(Media):
    # Its sticks are numbered after V-REMOVABLE-MEDIA's.
    prefix, plugged = "mount-handler", 10

    def caller(self, case):
        state = self.lane.app("app-media-caller-state", case["caller"])
        case["callers"].append({"t": round(time.monotonic() - case["begun"], 2), **state})
        return state

    def ask(self, case):
        """The app asks for the unmount; the shell's dialog, once it shows."""
        case["caller"] = secrets.token_hex(8)
        self.lane.app("app-media-caller-start", case["stick"]["serial"], case["caller"])
        deadline = time.monotonic() + DIALOG_TIMEOUT
        while True:
            state, tree = self.caller(case), self.banner(DIALOG)
            if state["windows"]:
                raise MediaError("the app shows a dialog of its own: GTK did not use the shell's handler")
            if state["result"]:
                raise MediaError(f"the unmount ended before the shell's dialog showed: {state['result']}")
            if tree and has(tree["nodes"], CANCEL, DIALOG) and layer_up(tree):
                return tree
            if time.monotonic() >= deadline:
                raise MediaError(f"the shell showed no {DIALOG!r} dialog")
            time.sleep(POLL)

    def require_listed(self, case):
        """The dialog names the holder. If not, that is recorded and the case
        goes on: Cancel and the release do not depend on it."""
        deadline = time.monotonic() + LIST_TIMEOUT
        while True:
            tree = self.banner(DIALOG)
            if tree and has(tree["nodes"], HOLDER, DIALOG):
                case["dialogs"].append(tree["nodes"])
                return
            if time.monotonic() >= deadline:
                break
            time.sleep(POLL)
        case["dialogs"].append(tree and tree["nodes"])
        tool = case["busy_tool"]
        case["failures"].append(
            f"the dialog does not list {HOLDER!r}: gvfs finds busy processes with {tool['tool']}, which is not "
            "installed on the image" if tool["tool"] and not tool["path"] else
            f"the dialog does not list {HOLDER!r} (gvfs finds busy processes with {tool})")

    def result(self, case):
        deadline = time.monotonic() + ANSWER_TIMEOUT
        while True:
            state = self.caller(case)
            if state["result"]:
                return state["result"]
            if time.monotonic() >= deadline:
                raise MediaError("the app's unmount call never ended")
            time.sleep(POLL)

    def dialog_goes(self, when):
        """A tree that cannot be read proves no absence."""
        deadline = time.monotonic() + ANSWER_TIMEOUT
        while True:
            tree = self.banner(DIALOG)
            if tree and not dialog_open(tree):
                return
            if time.monotonic() >= deadline:
                raise MediaError(f"the dialog was still open {when}" if tree else
                                 f"the shell's dialogs could not be read {when}")
            time.sleep(POLL)

    def stop_caller(self, case):
        self.lane.app("app-media-caller-stop", case["caller"])
        case["caller"] = None

    def stop_holder(self, case):
        self.lane.app("app-media-holder-stop", case["holder"])
        case["holder"] = None

    def hold_mounted(self, case, step, seconds, when):
        stick, deadline = case["stick"], time.monotonic() + seconds
        while True:
            state = self.observe(case, step)
            if not mounted(state, stick):
                raise MediaError(f"the stick did not stay mounted {when} (udisks {state['block']}, "
                                 f"gvfs {state['volume']}, mount table {state['mounts']})")
            if time.monotonic() >= deadline:
                return
            time.sleep(POLL)

    def busy(self, case):
        case.update(caller=None, holder=None, callers=[], dialogs=[], asked=False)
        stick = self.plug(case)
        self.wait_mounted(case)
        case["busy_tool"] = self.lane.app("app-media-busy-tool")
        case["holder"] = secrets.token_hex(8)
        case["holding"] = self.lane.app("app-media-holder-start", stick["serial"], case["holder"])

        case["asked"] = True
        self.ask(case)
        self.require_listed(case)
        self.lane.frame("mount-handler-dialog.png")
        self.hold_mounted(case, "asking", 0, "while the dialog asked")
        time.sleep(1)  # the dialog's fade and any new row move the button
        tree = self.banner(DIALOG)
        if not tree:
            raise MediaError("the shell's dialog could not be read for its Cancel button")
        self.lane.tablet_click(*node_point(tree["nodes"], CANCEL, tree["scene"], DIALOG),
                               tree["scene"]["outputs"][0]["rect"][2:])
        case["cancelled"] = self.result(case)
        if case["cancelled"]["unmounted"] or not case["cancelled"]["handled"]:
            raise MediaError(f"Cancel did not end the unmount as the user's answer: {case['cancelled']}")
        self.dialog_goes("after Cancel")
        self.hold_mounted(case, "cancelled", HOLD, "after Cancel")
        self.stop_caller(case)

        self.ask(case)
        self.stop_holder(case)
        self.until(case, "released", lambda state: present(state, stick) and not mounted_anywhere(state),
                   DEVICE_TIMEOUT, "the unmount never completed after the holder exited")
        case["released"] = self.result(case)
        if not case["released"]["unmounted"]:
            raise MediaError(f"the app was not told of the unmount: {case['released']}")
        tree = self.banner(DIALOG)
        case["open_until_app_exit"] = dialog_open(tree) if tree else None
        self.stop_caller(case)
        self.dialog_goes("after the release")

    def clean(self, case):
        """The app, the holder and the dialog, then the stick."""
        errors = []
        for key, stop in (("caller", self.stop_caller), ("holder", self.stop_holder)):
            if case.get(key):
                try:
                    stop(case)
                except (OSError, RuntimeError, ValueError, KeyError) as error:
                    errors.append(f"{key}: {error}")
        if case.get("asked"):
            try:
                self.dialog_goes("once nothing asked for it")
            except (OSError, RuntimeError, ValueError, KeyError) as error:
                errors.append(f"{error}")
                self.lane.qmp.keys("esc")  # not over the gates that follow
        return errors + super().clean(case)


def run(lane):
    return run_cases(lane, Mounts, (("busy", "busy", True, True),))
