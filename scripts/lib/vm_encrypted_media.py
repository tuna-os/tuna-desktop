"""V-ENCRYPTED-MEDIA on the marlin-vm app-integration boot (#361, P-ST-09).

QEMU hotplugs a USB stick (vm_removable_media's) holding a LUKS2 volume with a
FAT filesystem in it, twice, each a fresh image made on the host without root.
The shell automounts it (crates/shell-common/src/removable_media.rs), so gvfs asks
for the passphrase through the shell's own dialog (mount_operation.rs), which
the gate answers with real keys and clicks:

- unlock: a wrong passphrase leaves the volume locked and unmounted and the
  dialog asks again; the right one unlocks and mounts it, and the file reads;
- cancel, clicked, on a fresh stick: the dialog goes and the volume stays
  locked and unmounted.

The shell shows its retry message only in the dialog it already had: a new
dialog's error line is empty. So that message proves the same dialog asked.

The state is read from udisks, gvfs and the kernel's mount table, never from the
shell's log. The passphrase is random for each run and saved in no evidence.
Each case closes the dialog, unmounts, locks and unplugs its stick whatever its
result.
"""
import os
import secrets
import time

import vm_removable_media as removable
from vm_removable_media import IMAGE_BYTES, POLL, Media, MediaError, mounted_anywhere, run_cases
from vm_shell_gates import has, node_point

GATE = "V-ENCRYPTED-MEDIA"
# The first line of gvfs's message titles the shell's dialog (gvfs
# gvfsudisks2volume.c); the rest are the shell's own strings.
DIALOG, LAYER = "Authentication Required", "tuna-mount-operation"
UNLOCK, CANCEL = "Unlock", "Cancel"
RETRY = "Sorry, that didn’t work. Please try again."
# What the encryption takes of the image, past the filesystem: cryptsetup
# shifts the data to make room for the LUKS2 header.
RESERVED_BYTES = 32 << 20
# gvfs's prompt after the mount call, then the shell's dialog.
DIALOG_TIMEOUT = 30
ANSWER_TIMEOUT = 15
# How long a volume that must stay locked is watched.
HOLD = 5
PASSED = ("QEMU hotplugs a USB stick holding a LUKS2 volume with FAT inside: the shell's own passphrase dialog, given "
          "a wrong passphrase with real keys, asks again and the volume stays locked and unmounted; the right one "
          "unlocks and mounts it and its file reads back; on a fresh stick a real click on Cancel leaves it locked "
          "and unmounted (app-integration/encrypted-media-*.json, encrypted-media-dialog.png)")


def encrypt(image, passphrase):
    """Encrypt the filesystem image in place as LUKS2, without root, a loop
    device or a mapping. PBKDF2 at its minimum: the guest unlocks it in no time
    and in little memory."""
    key = f"{image}.key"
    with open(key, "x") as stream:
        stream.write(passphrase)
    try:
        with open(image, "r+b") as stream:
            stream.truncate(IMAGE_BYTES + RESERVED_BYTES)
        removable.host_tool("cryptsetup", "cryptsetup-bin", "reencrypt", "--encrypt", "--type", "luks2",
                            "--reduce-device-size", f"{RESERVED_BYTES >> 20}M", "--pbkdf", "pbkdf2",
                            "--pbkdf-force-iterations", "1000", "--batch-mode", "--disable-locks",
                            "--disable-keyring", "--key-file", key, image)
    finally:
        os.unlink(key)


def locked(state):
    """udisks has the stick's LUKS volume locked, gvfs offers it, and nothing
    of it is mounted."""
    crypto = state["crypto"]
    return bool(crypto and not crypto["unlocked"] and not state["block"] and state["volume"]
                and not mounted_anywhere(state))


def dialog_open(tree):
    return (any(layer.get("namespace") == LAYER for layer in tree["scene"].get("layers") or [])
            or any(node.get("toplevel") == DIALOG for node in tree["nodes"]))


class Encrypted(Media):
    # Its sticks are numbered after V-MOUNT-HANDLER's.
    prefix, plugged = "encrypted-media", 20

    def __init__(self, lane, scratch):
        super().__init__(lane, scratch)
        self.passphrase = secrets.token_hex(6)
        self.clicked = []

    def run_case(self, name, body, **values):
        """A failed case also keeps the clicks it made, and the dialog's tree
        and the frame from before the cleanup."""
        def witnessed(case):
            self.clicked = case["clicked"] = []
            try:
                body(case)
            except Exception:  # run_case records it
                case["failed"] = self.banner(DIALOG)
                try:
                    self.lane.frame(f"encrypted-media-{name}-failure.png")
                except (OSError, RuntimeError) as error:
                    case["frame_error"] = str(error)
                raise
        return super().run_case(name, witnessed, **values)

    def image(self, label, content):
        image = super().image(label, content)
        encrypt(image, self.passphrase)
        return image

    def require_locked(self, case, step, when, seconds=0):
        deadline = time.monotonic() + seconds
        while True:
            state = self.observe(case, step)
            if not locked(state):
                raise MediaError(f"the stick did not stay locked and unmounted {when} (udisks {state['crypto']} "
                                 f"{state['block']}, gvfs {state['volume']}, mount table {state['mounts']})")
            if time.monotonic() >= deadline:
                return
            time.sleep(POLL)

    def see_dialog(self, name, message, timeout):
        """The dialog's tree once it shows `name` on the shell's layer."""
        deadline = time.monotonic() + timeout
        while True:
            tree = self.banner(DIALOG)
            if tree and has(tree["nodes"], name, DIALOG) and dialog_open(tree):
                return tree
            if time.monotonic() >= deadline:
                raise MediaError(message)
            time.sleep(POLL)

    def ask(self, case):
        """Plug a fresh stick; the shell asks for its passphrase."""
        self.plug(case)
        case["asked"] = True
        self.see_dialog(UNLOCK, f"the shell showed no {DIALOG!r} dialog", DIALOG_TIMEOUT)
        self.require_locked(case, "asking", "while the dialog asked")

    def click(self, name):
        time.sleep(1)  # the dialog's fade or wiggle
        tree = self.banner(DIALOG)
        if not tree:
            raise MediaError(f"the shell's dialog could not be read for its {name} button")
        point = node_point(tree["nodes"], name, tree["scene"], DIALOG)
        self.clicked.append([name, list(point)])
        self.lane.tablet_click(*point, tree["scene"]["outputs"][0]["rect"][2:])

    def enter(self, passphrase):
        """Real keys into the focused entry, then a real click on Unlock."""
        time.sleep(1)
        for character in passphrase:
            self.lane.qmp.keys(character)
        self.click(UNLOCK)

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

    # ---- the cases ------------------------------------------------------
    def unlock(self, case):
        self.ask(case)
        self.lane.frame("encrypted-media-dialog.png")
        self.enter(self.passphrase + "0")
        deadline = time.monotonic() + ANSWER_TIMEOUT
        while True:
            self.require_locked(case, "wrong", "after a wrong passphrase")
            tree = self.banner(DIALOG)
            if tree and has(tree["nodes"], RETRY, DIALOG) and dialog_open(tree):
                break
            if time.monotonic() >= deadline:
                raise MediaError("after a wrong passphrase the dialog did not ask again")
            time.sleep(POLL)
        case["retry"] = tree["nodes"]
        self.require_locked(case, "asking-again", "while the dialog asked again", HOLD)
        self.enter(self.passphrase)
        self.wait_mounted(case, "unlocked")
        self.dialog_goes("after the unlock")

    def cancel(self, case):
        self.ask(case)
        self.click(CANCEL)
        self.dialog_goes("after Cancel")
        self.require_locked(case, "cancelled", "after Cancel", HOLD)

    # ---- cleanup --------------------------------------------------------
    def clean(self, case):
        """The dialog first, then the stick."""
        errors = []
        if case.get("asked"):
            try:
                tree = self.banner(DIALOG)
                if not tree or dialog_open(tree):
                    self.lane.qmp.keys("esc")
                    self.dialog_goes("after Escape")
            except (OSError, RuntimeError, ValueError, KeyError) as error:
                errors.append(f"{error}")
        return errors + super().clean(case)

    def relock(self, case):
        crypto = self.observe(case, "locking")["crypto"]
        if crypto and crypto["unlocked"]:
            self.lane.app("app-media-lock", case["stick"]["serial"])
            self.until(case, "locked-by-gate", lambda state: not (state["crypto"] or {}).get("unlocked"),
                       ANSWER_TIMEOUT, "the stick stayed unlocked")


def run(lane):
    return run_cases(lane, Encrypted, (("unlock", "unlock", True, True), ("cancel", "cancel", True, True)))
