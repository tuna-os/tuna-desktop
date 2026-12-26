"""V-NOTIFY-LOCK's judgement and drive against a scripted locked session, and
the guest probe's gates-notify-lock and gates-a11y-whole actions; no VM."""
import copy
import importlib.machinery
import importlib.util
import json
import os
import pwd
import re
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock
from unittest.mock import patch
sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import vm_notify_lock as gate

W, H = 200, 120
FAST = dict(POLL=0, SETTLE=0, LOCK_TIMEOUT=0.05, BLANK_TIMEOUT=0.05, WAKE_TIMEOUT=0.05, SHOW_TIMEOUT=0.05,
            RECOVER_TIMEOUT=0.05)


class Session:
    """A locked installed session as the gate sees it: the shell's sources
    under their policy, gsd-power's blanking and QEMU's framebuffer. `fault`
    breaks one link."""

    def __init__(self, fault=None):
        self.fault = fault
        self.locked, self.mode, self.dark_polls = False, 0, 0
        self.inputs, self.actions, self.sent, self.details, self.key = [], [], {}, False, None
        self.next_id, self.stopped, self.frames = 40, 0, 0
        # The redacted box's critical fill, taken as it is built.
        self.critical, self.fill, self.rebuilds = False, None, 0

    # QMP
    def keys(self, *keys):
        self.inputs.append(keys)
        if keys == ("meta_l", "l"):
            self.locked = self.fault != "never-locks"
        elif self.fault != "stays-dark":
            self.mode = 0

    def password_unlock(self):
        self.inputs.append(("password",))
        self.locked = self.fault == "never-unlocks"
        self.mode = 0

    # The guest agent
    def run(self, action, *args, timeout=30):
        self.actions.append((action, *args))
        if action == "inventory":
            if self.locked and not self.sent and self.fault != "never-blanks":
                self.dark_polls += 1
                self.mode = 3 if self.dark_polls >= 2 else self.mode
            return {"state": {"locked": self.locked, "power_save_mode": self.mode, "idle_blank_alpha": 0.0}}
        if action in ("gates-a11y", "gates-a11y-whole"):
            return self.tree(action == "gates-a11y-whole")
        assert action == "gates-notify-lock", action
        operation, self.key, *rest = args
        if operation == "start":
            if self.fault == "start-fails":
                return {"gates_error": "RuntimeError: no schema"}
            return {"names": {role: f"Lock {role} {self.key[:8]}" for role in gate.ROLES}}
        if operation == "send":
            role, title, body, urgency, replaces = (*rest, "0")[:5]
            if role == "private":
                self.critical = self.critical or urgency == "critical"
                if self.fill is None:
                    self.fill = self.critical
            ident = int(replaces) or self.next_id
            self.next_id += 1
            self.sent[ident] = (role, title, body)
            asleep = self.fault == "no-wake" or (self.fault == "first-no-wake" and len(self.sent) == 1)
            if self.mode == 3 and not asleep:
                self.mode = 0
            if self.fault == "unlocks" and role == "detailed":
                self.locked = False
            return {"id": ident}
        if operation == "details":
            self.details = rest[0] == "true"
            if not self.details and self.fault != "keeps-fill":
                self.fill = self.critical
                self.rebuilds += 1
            return {}
        assert operation == "stop", operation
        self.stopped += 1
        if self.fault == "cleanup-fails":
            return {"restored": False, "errors": ["CalledProcessError: gsettings"]}
        self.sent = {}
        return {"restored": True, "errors": []}

    def rows(self):
        """The lock screen's sources, drawn from the bottom up: (text, right-aligned count)."""
        def notes(role):
            return [(title, body) for r, title, body in self.sent.values() if r == role]
        rows = []
        name = lambda role: f"Lock {role} {self.key[:8]}"
        if notes("detailed"):
            rows += [(name("detailed"), None), *((f"{t} {b}", None) for t, b in notes("detailed"))]
        private = notes("private")
        if private:
            if self.details:
                rows += [(name("private"), None), *((f"{t} {b}", None) for t, b in private)]
            else:
                count = len(private) + (self.fault == "wrong-count")
                rows.append((name("private"), str(count) if count > 1 else None))
        for role in ("hidden", "off"):
            if self.fault == f"{role}-listed" and notes(role):
                rows.append((name(role), None))
        return rows

    def tree(self, whole):
        def node(name, top, y=0, showing=True, role="label", toplevel="Lock Screen", x=60, width=80):
            return {"role": role, "name": name, "toplevel": toplevel, "depth": 3, "description": "",
                    "extents": [x, top + y, width, 8], **({"showing": showing} if whole else {})}
        rows = self.rows()
        first = H - 10 - 10 * len(rows)
        nodes = [node("12\u223634", 5)]
        for index, (text, count) in enumerate(rows):
            nodes.append(node(text, first + 10 * index))
            if count:
                nodes.append(node(count, first + 10 * index, x=150, width=6))
        private = [(t, b) for r, t, b in self.sent.values() if r == "private"]
        if whole:
            nodes.append(node(f"Lock private {self.key[:8]}", 0, showing=False, toplevel="App Grid"))
            if self.fault == "hidden-node-title" and private:
                nodes.append(node(private[0][0], 0, showing=False, toplevel="Date Menu"))
            if self.fault == "leaked-body" and private:
                nodes[0]["description"] = "x" * 200 + private[0][1]
            if self.fault == "leaked-text" and private:
                nodes[0]["text"] = private[0][1]
        if self.fault == "banner":
            nodes.append(node("something", 0, toplevel="Notifications"))
        layers = [{"namespace": "tuna-shell-banners"}] if self.fault == "banner-layer" else []
        lost = [{"error": "GLib.Error"}] if self.fault == "partial-tree" else []
        return {"nodes": nodes, "scene": {"locked": self.locked, "layers": layers},
                **({"lost": lost} if whole else {})}

    # QMP screendump
    def frame(self, label):
        self.frames += 1
        assert self.mode == 0, "a blanked frame was grabbed"
        pixels = bytearray(bytes((40, 60, 80)) * (W * H))
        pixels[:3] = bytes((self.frames % 256,) * 3)  # the clock's corner ticks
        rows = self.rows()
        first = H - 10 - 10 * len(rows)
        for index, (text, count) in enumerate(rows):
            if self.fault == "details-draw-nothing" and self.details:
                text = "same"
            if self.fault == "pixels-leak" and "private" in text and not self.details:
                text += "".join(t for r, t, _ in self.sent.values() if r == "private")
            at = ((first + 10 * index) * W + 60) * 3
            shade = sum(text.encode()) * 7 % 200 if self.fault != "details-draw-nothing" else 9
            filled = "private" in text and not self.details and self.fill
            if filled and self.fault == "fill-drifts":
                filled = self.rebuilds
            pixels[at:at + 30] = bytes((shade, len(text) % 256, 255 - int(filled))) * 10
        if self.fault == "details-draw-nothing":
            pixels = bytearray(bytes((40, 60, 80)) * (W * H))
            pixels[(H - 20) * W * 3:(H - 20) * W * 3 + 3] = b"\xff\xff\xff"
        if self.fault == "blank-frame":
            pixels = bytearray(W * H * 3)
        return W, H, bytes(pixels)


def drive(session):
    records, error = [], None
    with patch.multiple(gate, **FAST), tempfile.TemporaryDirectory() as evidence:
        try:
            gate.run(session, session, evidence, lambda *args: records.append(args), session.password_unlock,
                     session.frame)
        except RuntimeError as caught:
            error = caught
        written = json.loads(Path(evidence, "notify-lock.json").read_text())
    return records, written, error


class Drive(unittest.TestCase):
    def fails(self, fault, *expected):
        session = Session(fault)
        records, written, error = drive(session)
        self.assertEqual([(name, ok) for name, ok, _ in records], [("V-NOTIFY-LOCK", False)])
        for text in expected:
            self.assertIn(text, records[0][2])
        self.assertEqual(session.stopped, 1)
        self.assertIn(("password",) if fault not in ("never-locks", "unlocks") else ("meta_l", "l"), session.inputs)
        return session, written, error

    def test_a_private_lock_screen_that_wakes_passes(self):
        session = Session()
        records, written, error = drive(session)
        self.assertIsNone(error)
        self.assertEqual([row[:2] for row in records], [("V-NOTIFY-LOCK", True)], records)
        # Super+L is the only input before the gate is decided.
        self.assertEqual(session.inputs, [("meta_l", "l"), ("password",)])
        self.assertEqual(gate.problems(written), [])
        self.assertEqual(session.stopped, 1)
        self.assertEqual((session.locked, session.mode), (False, 0))
        urgencies = {(a[3], a[6]) for a in session.actions if a[:2] == ("gates-notify-lock", "send")}
        self.assertEqual(urgencies, {("private", "normal"), ("private", "critical"), ("detailed", "normal"),
                                     ("hidden", "normal"), ("off", "critical")})

    def test_an_output_blanked_again_is_relit_with_shift_alone_and_never_compared(self):
        session = Session()
        real = session.run
        blanks = {"left": 3}

        def reblanks(action, *args, **options):
            if action == "gates-a11y-whole" and blanks["left"]:
                blanks["left"] -= 1
                result = real(action, *args, **options)
                session.mode = 3
                return result
            return real(action, *args, **options)
        session.run = reblanks
        records, _, error = drive(session)  # Session.frame refuses a blanked grab
        self.assertIsNone(error)
        self.assertTrue(records[0][1], records)
        self.assertEqual(set(session.inputs), {("meta_l", "l"), ("shift",), ("password",)})

    def test_no_wake_on_arrival_fails(self):
        self.fails("no-wake", "left the locked output blanked")

    def test_a_wake_by_a_later_notification_is_not_the_arrivals(self):
        session, written, _ = self.fails("first-no-wake", "left the locked output blanked")
        self.assertNotIn(("shift",), session.inputs)
        self.assertEqual({s["power_save_mode"] for s in written["samples"] if s["step"] == "wake"}, {3})
        self.assertEqual(next(s for s in written["samples"] if s["step"] == "lit")["power_save_mode"], 0)

    def test_a_lock_that_never_lands_or_never_blanks_fails(self):
        self.fails("never-locks", "never locked")
        self.fails("never-blanks", "never blanked")

    def test_a_leaked_title_in_a_hidden_node_fails(self):
        self.fails("hidden-node-title", "Pnormal title", "not showing")

    def test_a_leaked_body_fails(self):
        self.fails("leaked-body", "Pnormal body")
        self.fails("leaked-text", "Pnormal body")

    def test_a_hidden_or_disabled_app_listed_fails(self):
        self.fails("hidden-listed", "Lock hidden")
        self.fails("off-listed", "Lock off")

    def test_a_wrong_count_fails(self):
        self.fails("wrong-count", "count '3'")

    def test_a_banner_on_the_lock_screen_fails(self):
        self.fails("banner", "banner")
        self.fails("banner-layer", "banner")

    def test_a_tree_with_unread_nodes_proves_no_absence(self):
        self.fails("partial-tree", "could not be read")

    def test_pixels_that_change_with_redacted_text_fail(self):
        self.fails("pixels-leak", "changed with its text")

    def test_a_positive_control_that_changes_nothing_fails(self):
        self.fails("details-draw-nothing", "changed no pixel")

    def test_a_blank_frame_is_no_evidence(self):
        self.fails("blank-frame", "one colour")

    def test_a_session_that_unlocked_fails(self):
        self.fails("unlocks", "not locked")

    def test_a_cleanup_failure_is_recorded_unlocks_then_raises(self):
        session, _, error = self.fails("cleanup-fails", "not restored")
        self.assertIsInstance(error, RuntimeError)
        self.assertIn("gsettings", str(error))
        self.assertFalse(session.locked)

    def test_fixtures_that_never_start_are_still_retired(self):
        session = Session("start-fails")
        records, _, error = drive(session)
        self.assertFalse(records[0][1])
        self.assertIn("no schema", records[0][2])
        self.assertEqual(session.stopped, 1)
        self.assertIsNone(error)

    def test_a_session_that_stays_locked_raises(self):
        records, _, error = drive(Session("never-unlocks"))
        self.assertTrue(records[0][1], records)
        self.assertIn("did not come back", str(error))


class Problems(unittest.TestCase):
    """What the recorded evidence alone must refuse."""

    @classmethod
    def setUpClass(cls):
        _, cls.report, _ = drive(Session())

    def judged(self, change):
        report = copy.deepcopy(self.report)
        change(report)
        return gate.problems(report)

    def test_the_wake_must_come_before_any_input(self):
        def shift_first(report):
            at = next(i for i, s in enumerate(report["samples"]) if s["step"] == gate.ARRIVAL)
            report["samples"].insert(at + 1, {"step": gate.SHIFT, "elapsed": 0})
        self.assertIn("left the locked output blanked", self.judged(shift_first)[0])

    def test_only_what_precedes_the_next_send_is_the_arrivals_wake(self):
        def late(report):
            for value in report["samples"]:
                if value["step"] == "wake":
                    value["power_save_mode"] = 3
        found = self.judged(late)
        self.assertEqual(len(found), 1, found)
        self.assertIn("left the locked output blanked", found[0])

    def test_an_output_still_under_the_idle_fade_did_not_wake(self):
        def faded(report):
            for value in report["samples"]:
                if value["step"] == "wake":
                    value["idle_blank_alpha"] = 1.0
        self.assertIn("left the locked output blanked", self.judged(faded)[0])

    def test_an_output_lit_before_the_arrival_proves_no_wake(self):
        def lit(report):
            at = next(i for i, s in enumerate(report["samples"]) if s["step"] == gate.ARRIVAL)
            report["samples"].insert(at, {**report["samples"][at - 1], "power_save_mode": 0})
        self.assertIn("no longer blanked", self.judged(lit)[0])

    def test_missing_evidence_fails(self):
        for key in ("redacted", "replaced", "redacted-again"):
            self.assertTrue(self.judged(lambda r: r["trees"].pop(key)), key)
            self.assertTrue(self.judged(lambda r: r["frames"].pop(key)), key)
        self.assertTrue(self.judged(lambda r: r["frames"].pop("redacted-third")))
        self.assertTrue(self.judged(lambda r: r["trees"].pop("detailed")))
        self.assertTrue(self.judged(lambda r: r["trees"].pop("detailed-again")))
        self.assertTrue(self.judged(lambda r: r.update(stop=None)))

    def test_unlit_or_unsettled_frames_are_not_compared(self):
        self.assertIn("lit", self.judged(lambda r: r["frames"]["replaced"].update(lit=False))[0])
        self.assertIn("settled", self.judged(lambda r: r["frames"]["replaced"].update(settled=False))[0])

    def test_the_clock_must_stay_out_of_the_region(self):
        found = self.judged(lambda r: [f["region"].__setitem__(1, 0) for f in r["frames"].values()])
        self.assertTrue(any("clock" in text for text in found), found)

    def test_taken_back_details_must_restore_the_frame(self):
        found = self.judged(lambda r: r["frames"]["redacted-third"].update(digest="other"))
        self.assertEqual(len(found), 1)
        self.assertIn("restore", found[0])

    def test_a_rebuilt_box_must_take_the_critical_fill(self):
        self.assertEqual(self.report["frames"]["replaced"]["digest"], self.report["frames"]["redacted"]["digest"])
        records, _, _ = drive(Session("keeps-fill"))
        self.assertIn("did not take the critical fill", records[0][2])
        records, _, _ = drive(Session("fill-drifts"))
        self.assertIn("restore", records[0][2])


def load_guest():
    path = ROOT / "packaging/marlin/vm-lane/tuna-vm-desktop-gates"
    loader = importlib.machinery.SourceFileLoader("tuna_vm_desktop_gates_notify_lock", str(path))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
    with mock.patch.object(pwd, "getpwnam", return_value=pwd.getpwuid(os.getuid())):
        loader.exec_module(module)
    return module


KEY = "0123456789abcdef"


class Guest(unittest.TestCase):
    """gates-notify-lock on real files, with gsettings and gdbus scripted."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.guest, self.root = load_guest(), Path(temporary.name)
        self.guest.APPS_DIR = self.root / "applications"
        self.guest.NOTIFY_LOCK_RUN = self.root
        self.schema = "org.gnome.desktop.notifications"
        self.settings = {(self.schema, "show-banners"): "false", (self.schema, "show-in-lock-screen"): "true",
                         (self.schema, "application-children"): "['firefox']"}
        self.original = dict(self.settings)
        self.calls, self.fail = [], None
        self.guest.call_user = self.call_user

    def call_user(self, *command, timeout=15):
        self.calls.append(command)
        if self.fail and self.fail in command:
            raise RuntimeError("scripted failure")
        if command[0] == "gdbus":
            if "org.freedesktop.Notifications.Notify" in command:
                return f"(uint32 {len(self.calls)},)"
            return "()"
        operation, schema, *rest = command[1:]
        if operation == "get":
            return self.settings.get((schema, rest[0]), "''")
        if operation == "set":
            self.settings[schema, rest[0]] = rest[1]
        elif operation == "reset-recursively":
            self.settings = {k: v for k, v in self.settings.items() if k[0] != schema}
        return ""

    def app(self, role):
        return f"{self.schema}.application:/org/gnome/desktop/notifications/application/tuna-vm-gates-{KEY}-lock-{role}/"

    def lock(self, *args):
        return self.guest.notify_lock(*args)

    def test_the_four_apps_get_their_policy_and_everything_goes_back(self):
        names = self.lock("start", KEY)["names"]
        self.assertEqual(set(names), {"private", "detailed", "hidden", "off"})
        self.assertEqual({k: v for k, v in self.settings.items() if "application:" in k[0]},
                         {(self.app("detailed"), "details-in-lock-screen"): "true",
                          (self.app("hidden"), "show-in-lock-screen"): "false",
                          (self.app("off"), "enable"): "false"})
        self.assertEqual(self.settings[self.schema, "show-banners"], "true")
        for role, name in names.items():
            entry = (self.guest.APPS_DIR / f"tuna-vm-gates-{KEY}-lock-{role}.desktop").read_text()
            self.assertIn(f"\nName={name}\n", entry)
            # Listed, a name would sit in the app grid's own nodes.
            self.assertEqual("NoDisplay=true" in entry, role in ("hidden", "off"))
        ident = self.lock("send", KEY, "off", "A title", "A body", "critical")["id"]
        notify = self.calls[-1]
        self.assertIn("A title", notify)
        self.assertIn(f"{{'desktop-entry': <'tuna-vm-gates-{KEY}-lock-off'>, 'urgency': <byte 2>}}", notify)
        self.assertEqual(self.lock("send", KEY, "off", "B title", "B body", "normal", str(ident))["id"] > 0, True)
        self.assertIn(str(ident), self.calls[-1])
        self.lock("details", KEY, "true")
        self.assertEqual(self.settings[self.app("private"), "details-in-lock-screen"], "true")
        # What the shell registered, and another app's registration meanwhile.
        self.settings[self.schema, "application-children"] = \
            f"['firefox', 'tuna-vm-gates-{KEY}-lock-private', 'org-gnome-disks']"
        self.settings[self.app("private"), "application-id"] = "'x.desktop'"
        stopped = self.lock("stop", KEY)
        self.assertEqual(stopped, {"restored": True, "errors": []})
        self.assertEqual(self.settings, {**self.original, (self.schema, "application-children"):
                                         "['firefox', 'org-gnome-disks']"})
        closed = [c[-1] for c in self.calls if "org.freedesktop.Notifications.CloseNotification" in c]
        self.assertIn(str(ident), closed)
        self.assertEqual([p for p in self.root.rglob("*") if p.is_file()], [])

    def test_only_fixed_roles_values_and_validated_text_are_accepted(self):
        for early in (("send", KEY, "private", "t", "b", "normal"), ("details", KEY, "true")):
            with self.assertRaises((RuntimeError, ValueError)):
                self.lock(*early)
        self.lock("start", KEY)
        before = len(self.calls)
        for arguments in (("send", KEY, "root", "t", "b", "normal"),
                          ("send", KEY, "private", "t'>, 'x': <'", "b", "normal"),
                          ("send", KEY, "private", "t", "<b>b</b>", "normal"),
                          ("send", KEY, "private", "t", "b\nc", "normal"),
                          ("send", KEY, "private", "-t", "b", "normal"),
                          ("send", KEY, "private", "t", "b", "urgent"),
                          ("send", KEY, "private", "t", "b", "normal", "7"),
                          ("send", KEY, "private", "t", "b", "normal", "0; id"),
                          ("send", KEY, "private", "t", "b"),
                          ("details", KEY, "yes"), ("details", KEY), ("start", KEY, "x"), ("stop", KEY, "x"),
                          ("wipe", KEY)):
            with self.subTest(arguments=arguments), self.assertRaises(ValueError):
                self.lock(*arguments)
        self.assertEqual(len(self.calls), before)
        with self.assertRaises(RuntimeError):
            self.lock("start", KEY)

    def test_the_command_line_validates_the_nonce(self):
        with patch.object(sys, "argv", ["gates", "gates-notify-lock", "start", "../etc"]), \
                patch.object(self.guest.os, "geteuid", return_value=0), \
                patch.object(self.guest, "OWNER", types.SimpleNamespace(pw_uid=1000)), \
                self.assertRaisesRegex(ValueError, "nonce"):
            self.guest.main()

    def test_a_failed_restore_is_reported_and_the_rest_still_runs(self):
        self.lock("start", KEY)
        self.fail = "reset-recursively"
        stopped = self.lock("stop", KEY)
        self.assertFalse(stopped["restored"])
        self.assertIn("scripted failure", stopped["errors"][0])
        self.assertEqual(self.settings[self.schema, "show-banners"], "false")
        self.fail = None
        self.assertTrue(self.lock("stop", KEY)["restored"])

    def test_stop_without_a_start_has_nothing_to_restore(self):
        self.assertEqual(self.lock("stop", KEY), {"restored": True, "errors": []})
        self.assertEqual(self.calls, [])


class Accessible:
    """One AT-SPI node of a scripted shell."""

    def __init__(self, name, *children, showing=True, description="", text=None, pid=None, broken=False):
        self.name, self.children, self.showing, self.description = name, children, showing, description
        self.text, self.pid, self.broken = text, pid, broken

    def get_process_id(self):
        return self.pid

    def get_name(self):
        if self.broken:
            raise GError("gone")
        return self.name

    def get_description(self):
        return self.description

    def get_role_name(self):
        return "label"

    def get_state_set(self):
        return types.SimpleNamespace(contains=lambda state: state == "showing" and self.showing)

    def get_extents(self, _kind):
        return types.SimpleNamespace(x=1, y=2, width=3, height=4)

    def get_child_count(self):
        return len(self.children)

    def get_child_at_index(self, index):
        return self.children[index]

    def get_text_iface(self):
        return self if self.text is not None else None


class GError(Exception):
    pass


class Dump(unittest.TestCase):
    def dump(self, shell, **options):
        guest = load_guest()
        atspi = types.SimpleNamespace(
            set_timeout=lambda *_: None, get_desktop=lambda _: Accessible("desktop", shell),
            StateType=types.SimpleNamespace(SHOWING="showing", CHECKED="checked", PRESSED="pressed", FOCUSED="focused"),
            CoordType=types.SimpleNamespace(WINDOW=1),
            Text=types.SimpleNamespace(get_character_count=lambda n: len(n.text),
                                       get_text=lambda n, start, end: n.text[start:end]))
        repository = types.SimpleNamespace(Atspi=atspi, GLib=types.SimpleNamespace(Error=GError))
        gi = types.SimpleNamespace(require_version=lambda *_: None, repository=repository)
        with patch.dict(sys.modules, {"gi": gi, "gi.repository": repository}), \
                patch.object(sys, "argv", ["gates", "--a11y-dump", "7"]):
            return guest.a11y_dump(**options)

    def shell(self):
        return Accessible("shell", Accessible("Lock Screen", Accessible("shown")),
                          Accessible("Date Menu", Accessible("secret title", description="d" * 120, text="typed"),
                                     Accessible("", description="only described"), showing=False), pid=7)

    def test_the_default_dump_still_skips_what_is_not_showing(self):
        result = self.dump(self.shell())
        self.assertEqual([n["name"] for n in result["nodes"]], ["Lock Screen", "shown"])
        self.assertNotIn("lost", result)
        self.assertEqual(set(result["nodes"][0]), {"role", "name", "toplevel", "depth", "description", "checked",
                                                   "focused", "extents"})

    def test_the_whole_dump_holds_hidden_nodes_descriptions_and_text(self):
        result = self.dump(self.shell(), whole=True)
        nodes = {n["name"]: n for n in result["nodes"]}
        self.assertEqual((nodes["shown"]["showing"], nodes["secret title"]["showing"]), (True, False))
        self.assertEqual((nodes["secret title"]["description"], nodes["secret title"]["text"]), ("d" * 120, "typed"))
        self.assertEqual(nodes[""]["description"], "only described")
        self.assertEqual(result["lost"], [])

    def test_the_whole_dump_reports_what_it_could_not_read(self):
        shell = Accessible("shell", Accessible("Lock Screen", None, Accessible("x", broken=True)), pid=7)
        self.assertEqual(len(self.dump(shell, whole=True)["lost"]), 2)


class Lane(unittest.TestCase):
    def test_a_boot_that_never_reached_it_fails_it_and_ci_runs_these_tests(self):
        lane = (ROOT / "scripts/tuna-vm-lane").read_text()
        self.assertRegex(lane, r"from vm_notify_lock import GATE as NOTIFY_LOCK_GATE\n\s+"
                               r"results\.setdefault\(NOTIFY_LOCK_GATE, \(False,")
        self.assertIn("python3 scripts/tests/test_vm_notify_lock.py", (ROOT / ".github/workflows/ci.yml").read_text())

    def test_every_text_the_gate_sends_passes_the_guests_validation(self):
        text = re.compile(load_guest().TEXT.pattern)
        for title, body in gate.texts(KEY[:8]).values():
            self.assertTrue(text.fullmatch(title) and text.fullmatch(body), (title, body))


if __name__ == "__main__":
    unittest.main()
