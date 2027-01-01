#!/usr/bin/env python3
"""Tests for the published-image session-restore Corral journey (#1632)."""
import array
import contextlib
import importlib.machinery
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import shlex
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS / "lib"))
import corral_session_restore as sr  # noqa: E402
import corral_session_restore_client as client  # noqa: E402
import corral_session_restore_summary  # noqa: E402

IMAGE = "ghcr.io/tuna-os/marlin@sha256:" + "a" * 64


def load_journey():
    with patch.dict(sys.modules, {"PIL": SimpleNamespace(Image=Mock(), ImageChops=Mock())}):
        loader = importlib.machinery.SourceFileLoader(
            "corral_journey_sr", str(SCRIPTS / "tuna-corral-journey")
        )
        spec = importlib.util.spec_from_loader(loader.name, loader)
        module = importlib.util.module_from_spec(spec)
        loader.exec_module(module)
    return module


class CommandLineTests(unittest.TestCase):
    def test_incompatible_flags_refused_before_vm_work(self):
        journey = load_journey()
        for extra in (["--reuse"], ["--qualification-only"], ["--upgrade-to", "ghcr.io/tuna-os/marlin@sha256:" + "b" * 64]):
            with self.subTest(extra=extra), tempfile.TemporaryDirectory() as tmp:
                argv = [
                    "tuna-corral-journey",
                    "--node",
                    "karnataka",
                    "--image",
                    IMAGE,
                    "--session-restore",
                    *extra,
                    "--out",
                    str(Path(tmp) / "out"),
                ]
                with patch.object(sys, "argv", argv), contextlib.redirect_stderr(io.StringIO()):
                    with self.assertRaises(SystemExit) as exited:
                        journey.main()
                    self.assertEqual(exited.exception.code, 2)


class LogicTests(unittest.TestCase):
    def test_qt6_probe_parses_present_and_absent(self):
        absent = sr.parse_qt6_probe("@@qt6-pkg\n@@qt6-apps\n")
        self.assertFalse(absent["present"])
        self.assertIsNone(absent["chosen"])

        present = sr.parse_qt6_probe(
            "@@qt6-pkg\nqt6-base 6.12.0-1\nqt6-wayland 6.12.0-1\n@@qt6-apps\nqt6ct:/usr/bin/qt6ct\n"
        )
        self.assertTrue(present["present"])
        self.assertEqual(present["chosen"], {"name": "qt6ct", "path": "/usr/bin/qt6ct"})

    def test_stage_and_launch_commands(self):
        with tempfile.TemporaryDirectory() as tmp:
            cmd = sr.stage_client_script(tmp, b"#!/usr/bin/env python3\nprint('ok')\n")
            subprocess.run(["sh", "-c", cmd], check=True)
            staged = Path(tmp) / "corral_session_restore_client.py"
            self.assertTrue(staged.is_file())
            self.assertEqual(staged.stat().st_mode & 0o777, 0o755)
        launch = sr.launch_client_command(
            "tuna-sr-session-2", "/tmp/client.py", "/tmp/report.json", "wayland-0", session_id="abc"
        )
        self.assertIn("systemd-run --user --scope --unit=tuna-sr-session-2", launch)
        self.assertIn("--session abc", launch)
        with self.assertRaises(ValueError):
            sr.launch_client_command("u", "/c", "/r", "wayland-0", session_id="a", no_session=True)

    def test_memory_app_desktop_entry_can_be_reopened_at_any_login(self):
        entry = sr.memory_desktop_entry("/home/u/payload/client.py", "/home/u/payload/memory.json")
        lines = entry.splitlines()
        self.assertEqual(lines[0], "[Desktop Entry]")
        self.assertIn("Type=Application", lines)
        self.assertIn("Exec=/usr/bin/python3 /home/u/payload/client.py --no-session "
                      "--app-id org.tuna.WindowMemoryJourney --report /home/u/payload/memory.json", lines)
        # Hidden entries are never reopened, and the display is the compositor's to set.
        for absent in ("NoDisplay", "Hidden", "WAYLAND_DISPLAY"):
            self.assertNotIn(absent, entry)
        for script, report in (("client.py", "/r"), ("/c.py", "r.json"), ("/a b/c.py", "/r")):
            with self.subTest(script=script, report=report), self.assertRaises(ValueError):
                sr.memory_desktop_entry(script, report)

    def test_memory_app_install_and_window_list_reset(self):
        with tempfile.TemporaryDirectory() as home:
            subprocess.run(["sh", "-c", sr.install_memory_app_script(home, "[Desktop Entry]\nName=x\n")], check=True)
            installed = Path(home) / ".local/share/applications/org.tuna.WindowMemoryJourney.desktop"
            self.assertEqual(installed.read_text(), "[Desktop Entry]\nName=x\n")
            self.assertEqual(sr.memory_desktop_path(home), str(installed))
            state = Path(home) / ".local/state/tuna"
            state.mkdir(parents=True)
            for name in ("windows.json", "windows.opening", "window-sessions.json"):
                (state / name).write_text("x")
            subprocess.run(["sh", "-c", sr.reset_window_list_script(home)], check=True)
            self.assertEqual([p.name for p in state.iterdir()], ["window-sessions.json"])
        launch = sr.memory_launch_command("tuna-sr-memory", "/h/a.desktop", "/h/memory.log", "wayland-1")
        self.assertIn("--unit=tuna-sr-memory", launch)
        self.assertIn("--setenv=WAYLAND_DISPLAY=wayland-1 -- gio launch /h/a.desktop", launch)

    def test_memory_process_pattern_matches_the_client_and_not_the_shell_asking(self):
        script = sr.memory_process_count_script()
        pattern = shlex.split(script)[-3]
        entry = sr.memory_desktop_entry("/h/corral_session_restore_client.py", "/h/memory.json")
        command = next(line for line in entry.splitlines() if line.startswith("Exec=")).removeprefix("Exec=")
        self.assertRegex(command, pattern)
        self.assertNotRegex(script, pattern)
        self.assertNotRegex(command.replace("WindowMemoryJourney", "SessionRestoreJourney"), pattern)

    def test_memory_windows_must_come_back_exactly(self):
        before = [{"id": 1, "title": "Session main", "rect": [260, 180, 420, 300], "layout": "Floating"},
                  {"id": 2, "title": "Session aux", "rect": [0, 32, 1280, 768], "layout": "Maximized"}]
        # New ids, in either order.
        after = [{**before[1], "id": 7}, {**before[0], "id": 8}]
        self.assertEqual(sr.compare_memory_windows(before, after), [])
        for label, actual in (("none", []), ("one", after[:1]), ("twice", after + after),
                              ("moved", [after[0], {**after[1], "rect": [1, 2, 420, 300]}]),
                              ("state", [{**after[0], "layout": "Floating"}, after[1]])):
            with self.subTest(label):
                self.assertTrue(sr.compare_memory_windows(before, actual))

    def test_grip_avoids_occluders_and_resize_hits_corner(self):
        main_rect = [100, 100, 420, 300]
        aux_rect = [100, 100, 200, 200]
        gx, gy = sr.grip_point(main_rect, [aux_rect])
        self.assertTrue(100 <= gx < 520 and 100 <= gy < 400)
        self.assertFalse(100 <= gx < 300 and 100 <= gy < 300)
        self.assertEqual(sr.resize_corner_point(main_rect), (512, 392))

    def test_store_and_report_validation(self):
        store = {
            "sessions": {
                "sid-1": {
                    "toplevels": {
                        # As the compositor writes them: a maximized window keeps
                        # the floating rectangle it returns to.
                        "main": {"state": 1, "floating-rect": [120, 140, 560, 400]},
                        "aux": {"state": 2, "floating-rect": [480, 316, 420, 300],
                                "tiled-rect": [0, 32, 1280, 768]},
                    }
                }
            }
        }
        self.assertEqual(sr.verify_store_session(store, "sid-1", [120, 140, 560, 400], [0, 32, 1280, 768]), [])
        self.assertTrue(sr.verify_store_session(store, "missing", [120, 140, 560, 400]))
        self.assertTrue(sr.verify_store_session(store, "sid-1", [10, 10, 420, 300]))
        self.assertTrue(sr.verify_store_session(store, "sid-1", [120, 140, 560, 400], [480, 316, 420, 300]))

        good_report = {
            "events": [
                "session restored",
                "restored main",
                "configure main 560x400",
                "restored aux",
                "configure aux 1280x768",
            ]
        }
        self.assertEqual(sr.verify_restored_report(good_report, [560, 400]), [])
        bad_order = {
            "events": [
                "session restored",
                "configure main 560x400",
                "restored main",
                "restored aux",
                "configure aux 1280x768",
            ]
        }
        self.assertTrue(sr.verify_restored_report(bad_order, [560, 400]))

        plain_report = {"events": ["configure main 420x300", "configure aux 420x300"]}
        plain_wins = [{"id": 3, "rect": [50, 50, 420, 300]}, {"id": 4, "rect": [80, 80, 420, 300]}]
        self.assertEqual(sr.verify_negative_control(plain_report, plain_wins, [120, 140, 560, 400]), [])
        self.assertTrue(sr.verify_negative_control({"events": ["session created"]}, plain_wins, [120, 140, 560, 400]))

    LOGOUT = (
        "1700000010.100000 arch tuna-session[700]: tuna-compositor: session manager: ending the session\n"
        "1700000010.200000 arch tuna-session[700]: tuna-compositor: window sessions saved at exit: 2 open windows\n"
        "1700000010.300000 arch systemd[600]: Stopped tuna-session-2-700.scope - Tuna Desktop session.\n"
    )
    REBOOT = "1700000100.000000 arch tuna-session[910]: tuna-compositor: session manager: logind Reboot sent\n"
    SCOPE = "1700000100.250000 arch systemd[900]: tuna-sr-session-2.scope: Deactivated successfully.\n"

    def order(self, *lines):
        return sr.parse_shutdown_ordering("@@journal-shutdown\n" + "".join(lines), scope_unit="tuna-sr-session-2")

    def test_shutdown_ordering_from_the_compositors_own_lines(self):
        saved = "1700000100.200000 arch tuna-session[910]: tuna-compositor: window sessions saved at exit: {} open windows\n"
        # The apps lose their display when the compositor exits, so their
        # scopes can go before the compositor's own does: that is not a loss.
        compositor_first = self.order(self.LOGOUT, self.REBOOT, saved.format(2), self.SCOPE)
        self.assertEqual(compositor_first["order"], "compositor_before_scope")
        self.assertEqual(compositor_first["recorded_at_exit"], 2)
        self.assertEqual(compositor_first["left_unrecorded"], 0)

        left = ("1700000100.100000 arch tuna-session[910]: tuna-compositor: a client left its window session: "
                "2 open windows not recorded\n")
        apps_first = self.order(self.LOGOUT, self.REBOOT, left, saved.format(0), self.SCOPE)
        self.assertEqual(apps_first["order"], "scope_before_compositor")
        self.assertEqual(apps_first["left_unrecorded"], 2)
        # An app killed long before the reboot says nothing about it.
        earlier = left.replace("1700000100.1", "1700000050.1")
        self.assertEqual(self.order(earlier, self.REBOOT, saved.format(2))["order"], "compositor_before_scope")

    def test_shutdown_ordering_ignores_the_earlier_logout_of_the_same_boot(self):
        # The compositor never reported its exit: the logout's lines must not
        # stand in for it.
        self.assertEqual(self.order(self.LOGOUT, self.REBOOT, self.SCOPE)["order"], "unknown")
        self.assertEqual(self.order(self.LOGOUT, self.SCOPE)["order"], "unknown")

    def test_shutdown_ordering_of_an_image_without_the_exit_lines(self):
        stopped = "1700000100.{} arch systemd[900]: Stopped tuna-session-3-910.scope - Tuna Desktop session.\n"
        self.assertEqual(self.order(self.REBOOT, stopped.format("100000"), self.SCOPE)["order"],
                         "compositor_before_scope")
        # Only a lower bound: the apps may have gone because the compositor did.
        self.assertEqual(self.order(self.REBOOT, self.SCOPE, stopped.format("900000"))["order"], "unknown")

    MAIN, AUX = [450, 276, 540, 390], [480, 316, 420, 300]

    @staticmethod
    def stored(main, aux, mtime_ns=1700000050_000000000):
        """A store as the journey reads it, holding both windows floating."""
        return {"exists": True, "mtime_ns": mtime_ns, "doc": {"sessions": {"sid-1": {"toplevels": {
            "main": {"state": 1, "floating-rect": main}, "aux": {"state": 1, "floating-rect": aux}}}}}}

    def store_order(self, *lines, before=None, after=None):
        """The verdict when the pre-reboot layout is known; by default the store shows it recorded at the exit."""
        return sr.parse_shutdown_ordering(
            "".join(lines or (self.LOGOUT, self.REBOOT, self.SCOPE)),
            before_store_stat=before or self.stored([590, 346, 540, 390], self.AUX),
            after_store_stat=after or self.stored(self.MAIN, self.AUX, 1700000100_900000000),
            scope_unit="tuna-sr-session-2", session_id="sid-1", main_rect=self.MAIN, aux_rect=self.AUX)

    def test_the_store_settles_an_order_the_journal_does_not_show(self):
        order = self.store_order()
        self.assertEqual((order["order"], order["basis"]), ("compositor_before_scope", "store"))
        self.assertIsNone(order["recorded_at_exit"])
        # Without the pre-reboot layout there is nothing to compare the stores with.
        order = self.order(self.LOGOUT, self.REBOOT, self.SCOPE)
        self.assertEqual((order["order"], order["basis"]), ("unknown", None))

    def test_a_store_that_does_not_show_the_exit_recording_leaves_the_order_unknown(self):
        no_main = self.stored(self.MAIN, self.AUX)
        del no_main["doc"]["sessions"]["sid-1"]["toplevels"]["main"]
        other_session = {"exists": True, "mtime_ns": 1, "doc": {"sessions": {}}}
        cases = {
            "before already matches": {"before": self.stored(self.MAIN, self.AUX)},
            "before has main in place, only aux differs": {"before": self.stored(self.MAIN, [0, 32, 1280, 768])},
            "before missing": {"before": {"exists": False}},
            "before without the session": {"before": other_session},
            "before without main": {"before": no_main},
            "before without main's rectangle": {"before": self.stored(None, self.AUX)},
            "after has another main": {"after": self.stored([590, 346, 540, 390], self.AUX)},
            "after has another aux": {"after": self.stored(self.MAIN, [0, 32, 1280, 768])},
            "after missing": {"after": {"exists": False}},
        }
        for name, stores in cases.items():
            with self.subTest(name):
                order = self.store_order(**stores)
                self.assertEqual((order["order"], order["basis"]), ("unknown", None))

    def test_journal_evidence_beats_the_store(self):
        line = "1700000100.{} arch tuna-session[910]: tuna-compositor: {}\n"
        left = line.format("100000", "a client left its window session: 2 open windows not recorded")
        saved = line.format("200000", "window sessions saved at exit: {} open windows")
        order = self.store_order(self.REBOOT, left, self.SCOPE)
        self.assertEqual((order["order"], order["basis"]), ("scope_before_compositor", "journal"))
        # The compositor's line decides also when the store shows nothing.
        order = self.store_order(self.REBOOT, saved.format(2), before={"exists": False})
        self.assertEqual((order["order"], order["basis"]), ("compositor_before_scope", "journal"))
        # It says it recorded no window at its exit: the store cannot say it did.
        order = self.store_order(self.REBOOT, saved.format(0))
        self.assertEqual((order["order"], order["basis"]), ("unknown", None))
        # Without the reboot request no line can be placed before or after it.
        order = self.store_order(left, self.SCOPE)
        self.assertEqual((order["order"], order["basis"]), ("unknown", None))

    def test_resize_edge_is_the_protocols_bottom_right(self):
        self.assertEqual(client.XDG_TOPLEVEL_RESIZE_BOTTOM_RIGHT, 10)


class MockWaylandServer:
    """Minimal AF_UNIX Wayland server exercising `corral_session_restore_client.py`."""

    def __init__(self, sock_path, *, restore_size=(560, 400), send_pointer=False):
        self.sock_path = sock_path
        self.restore_size = restore_size
        self.send_pointer = send_pointer
        self.server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.server.bind(str(sock_path))
        self.server.listen(1)
        self.requests = []
        self.shm_fds_received = 0
        self.error = None
        self.thread = threading.Thread(target=self._serve, daemon=True)
        self.thread.start()

    def _send(self, conn, oid, opcode, payload=b""):
        size = 8 + len(payload)
        conn.sendall(struct.pack("<II", oid, (size << 16) | opcode) + payload)

    def _serve(self):
        conn, _ = self.server.accept()
        conn.settimeout(5.0)
        objects = {1: "wl_display"}
        globals_by_name = {
            1: ("wl_compositor", 4),
            2: ("wl_shm", 1),
            3: ("wl_seat", 5),
            4: ("xdg_wm_base", 1),
            5: ("xdg_session_manager_v1", 1),
        }
        surfaces = []
        xdg_surfaces = []
        toplevels = []
        toplevel_sessions = []
        seat_oid = None
        pointer_oid = None
        session_oid = None
        committed_before_restore = []
        buf = bytearray()
        pointer_sent = False

        try:
            while True:
                data, ancdata, _flags, _addr = conn.recvmsg(65536, socket.CMSG_SPACE(16 * 4))
                for cmsg_level, cmsg_type, cmsg_data in ancdata:
                    if cmsg_level == socket.SOL_SOCKET and cmsg_type == socket.SCM_RIGHTS:
                        fds = array.array("i")
                        fds.frombytes(cmsg_data[: len(cmsg_data) - (len(cmsg_data) % fds.itemsize)])
                        for fd in fds:
                            os.close(fd)
                            self.shm_fds_received += 1
                if not data:
                    break
                buf.extend(data)
                while len(buf) >= 8:
                    oid, hdr = struct.unpack_from("<II", buf, 0)
                    sz = hdr >> 16
                    op = hdr & 0xFFFF
                    if len(buf) < sz:
                        break
                    body = bytes(buf[8:sz])
                    del buf[:sz]
                    iface = objects.get(oid)
                    self.requests.append((iface, op))
                    if iface == "wl_display" and op == 0:  # sync
                        (cb,) = struct.unpack_from("<I", body, 0)
                        self._send(conn, cb, 0, struct.pack("<I", 1))
                    elif iface == "wl_display" and op == 1:  # get_registry
                        (reg,) = struct.unpack_from("<I", body, 0)
                        objects[reg] = "wl_registry"
                        for gname, (giface, gver) in globals_by_name.items():
                            self._send(conn, reg, 0, struct.pack("<I", gname) + client.pack_str(giface) + struct.pack("<I", gver))
                    elif iface == "wl_registry" and op == 0:  # bind
                        (_name,) = struct.unpack_from("<I", body, 0)
                        giface, off = client.unpack_str(body, 4)
                        _ver, new_id = struct.unpack_from("<II", body, off)
                        objects[new_id] = giface
                        if giface == "wl_seat":
                            seat_oid = new_id
                            self._send(conn, new_id, 0, struct.pack("<I", 1))  # capabilities: pointer
                    elif iface == "wl_seat" and op == 0:  # get_pointer
                        (pointer_oid,) = struct.unpack_from("<I", body, 0)
                        objects[pointer_oid] = "wl_pointer"
                    elif iface == "xdg_session_manager_v1" and op == 1:  # get_session
                        new_id, reason = struct.unpack_from("<II", body, 0)
                        sid, _ = client.unpack_str(body, 8)
                        objects[new_id] = "xdg_session_v1"
                        session_oid = (new_id, reason, sid)
                        if sid:
                            self._send(conn, new_id, 1)  # restored
                        else:
                            self._send(conn, new_id, 0, client.pack_str("sess-123"))  # created
                    elif iface == "wl_compositor" and op == 0:
                        (surf,) = struct.unpack_from("<I", body, 0)
                        objects[surf] = "wl_surface"
                        surfaces.append(surf)
                    elif iface == "xdg_wm_base" and op == 2:
                        xs, _surf = struct.unpack_from("<II", body, 0)
                        objects[xs] = "xdg_surface"
                        xdg_surfaces.append(xs)
                    elif iface == "xdg_surface" and op == 1:
                        (tl,) = struct.unpack_from("<I", body, 0)
                        objects[tl] = "xdg_toplevel"
                        toplevels.append(tl)
                    elif iface == "xdg_session_v1" and op in (2, 3):  # add_toplevel / restore_toplevel
                        ts, tl = struct.unpack_from("<II", body, 0)
                        name, _ = client.unpack_str(body, 8)
                        objects[ts] = "xdg_toplevel_session_v1"
                        toplevel_sessions.append((op, ts, tl, name))
                        committed_before_restore.append((name, surfaces[len(toplevel_sessions) - 1]))
                    elif iface == "wl_shm" and op == 0:
                        (pool,) = struct.unpack_from("<I", body, 0)
                        objects[pool] = "wl_shm_pool"
                    elif iface == "wl_shm_pool" and op == 0:
                        (buf_id,) = struct.unpack_from("<I", body, 0)
                        objects[buf_id] = "wl_buffer"
                    elif iface == "wl_surface" and op == 6:  # commit
                        idx = surfaces.index(oid)
                        if idx < len(xdg_surfaces):
                            # Initial commit triggers restored + configure once per window.
                            if not getattr(self, f"configured_{idx}", False):
                                setattr(self, f"configured_{idx}", True)
                                if session_oid and session_oid[2]:
                                    self._send(conn, toplevel_sessions[idx][1], 0)  # xdg_toplevel_session_v1.restored
                                w, h = self.restore_size if (session_oid and session_oid[2] and idx == 0) else (0, 0)
                                self._send(conn, toplevels[idx], 0, struct.pack("<iiI", w, h, 0))
                                self._send(conn, xdg_surfaces[idx], 0, struct.pack("<I", 100 + idx))
                            elif self.send_pointer and not pointer_sent and idx == 0 and pointer_oid is not None:
                                pointer_sent = True
                                self._send(conn, pointer_oid, 0, struct.pack("<IIII", 10, surfaces[0], 30 * 256, 30 * 256))
                                self._send(conn, pointer_oid, 3, struct.pack("<IIII", 11, 1, 0x110, 1))
                                self._send(conn, pointer_oid, 2, struct.pack("<III", 2, 412 * 256, 292 * 256))
                                self._send(conn, pointer_oid, 3, struct.pack("<IIII", 12, 3, 0x110, 1))
                    elif iface == "xdg_toplevel" and op == 6 and pointer_sent:  # resize arrived; close window
                        self._send(conn, toplevels[0], 1)  # close
        except Exception as exc:
            self.error = exc
        finally:
            conn.close()
            self.server.close()


class WireClientTests(unittest.TestCase):
    def run_client(self, extra_args, *, restore_size=(560, 400), send_pointer=False):
        with tempfile.TemporaryDirectory() as tmp:
            sock = Path(tmp) / "wayland-test"
            report = Path(tmp) / "report.json"
            srv = MockWaylandServer(sock, restore_size=restore_size, send_pointer=send_pointer)
            env = dict(os.environ, XDG_RUNTIME_DIR=tmp, WAYLAND_DISPLAY="wayland-test")
            proc = subprocess.Popen(
                [sys.executable, str(SCRIPTS / "lib/corral_session_restore_client.py"), "--report", str(report), *extra_args],
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    break
                if report.exists():
                    data = json.loads(report.read_text())
                    if not send_pointer and len(data.get("sizes", [])) == 2 and all(s[0] > 0 for s in data["sizes"]):
                        proc.terminate()
                        break
                time.sleep(0.05)
            out, err = proc.communicate(timeout=5)
            srv.thread.join(timeout=2)
            self.assertIsNone(srv.error, err)
            return json.loads(report.read_text()), srv, out, err

    def test_new_session_and_pointer_move_resize(self):
        report, srv, _, err = self.run_client([], send_pointer=True)
        self.assertEqual(report["session_id"], "sess-123", err)
        self.assertEqual(report["sizes"], [[420, 300], [420, 300]])
        self.assertGreaterEqual(srv.shm_fds_received, 2)
        self.assertIn("session created", report["events"])
        self.assertIn("move main", report["events"])
        self.assertIn("resize main", report["events"])
        self.assertIn(("xdg_toplevel", 5), srv.requests)
        self.assertIn(("xdg_toplevel", 6), srv.requests)

    def test_restore_session_emits_restored_before_configure(self):
        report, srv, _, err = self.run_client(["--session", "sess-123"], restore_size=(560, 400))
        self.assertEqual(report["sizes"][0], [560, 400], err)
        self.assertEqual(sr.verify_restored_report(report, [560, 400]), [])
        self.assertIn(("xdg_session_v1", 3), srv.requests)

    def test_no_session_negative_control(self):
        report, srv, _, _ = self.run_client(["--no-session"])
        self.assertIsNone(report["session_id"])
        self.assertEqual(report["sizes"], [[420, 300], [420, 300]])
        self.assertFalse(any(iface == "xdg_session_manager_v1" for iface, _ in srv.requests))


# Named keys of Playwright's keyboard layout. It has no "Up" or "Down".
PLAYWRIGHT_KEYS = {"Alt", "ArrowDown", "ArrowUp", "Enter", "Escape", "Meta", "Tab"}
DEPENDANTS = ("sr-logout-power-menu", "sr-login-after-logout", "sr-move-before-reboot",
              "sr-reboot-power-menu", "sr-login-after-reboot", "sr-compositor-crash", "sr-login-after-crash",
              "sr-memory-enable", "sr-memory-arrange", "sr-memory-logout", "sr-memory-reboot")


class JourneyFlowTests(unittest.TestCase):
    REBOOT_JOURNAL = LogicTests.LOGOUT + LogicTests.REBOOT + (
        "1700000100.200000 arch tuna-session[910]: tuna-compositor: window sessions saved at exit: 2 open windows\n"
    ) + LogicTests.SCOPE

    def run_journey(self, *, broken_key=None, lost_report=None, run=None, memory_processes=1):
        """Walk the journey against a mocked guest and console.

        `broken_key` is a chord the console refuses, `lost_report` a client
        report the guest never returns. Returns the receipt, what was printed,
        the guest's commands and what `run(journey, guest, console)` returned."""
        journey = load_journey()
        initial = [
            {"id": 1, "app_id": sr.APP_ID, "rect": [100, 100, 420, 300]},
            {"id": 2, "app_id": sr.APP_ID, "rect": [150, 150, 420, 300]},
        ]
        moved = [
            {"id": 1, "app_id": sr.APP_ID, "rect": [260, 180, 420, 300]},
            {"id": 2, "app_id": sr.APP_ID, "rect": [150, 150, 420, 300]},
        ]
        arranged = [
            {"id": 1, "app_id": sr.APP_ID, "rect": [260, 180, 540, 390]},
            {"id": 2, "app_id": sr.APP_ID, "rect": [0, 32, 1280, 768]},
        ]
        unmaximized = [arranged[0], {"id": 2, "app_id": sr.APP_ID, "rect": [150, 150, 420, 300]}]
        reboot_arranged = [
            {"id": 1, "app_id": sr.APP_ID, "rect": [120, 110, 540, 390]},
            {"id": 2, "app_id": sr.APP_ID, "rect": [150, 150, 420, 300]},
        ]
        plain = [
            {"id": 3, "app_id": sr.APP_ID, "rect": [60, 60, 420, 300]},
            {"id": 4, "app_id": sr.APP_ID, "rect": [90, 90, 420, 300]},
        ]
        def memory(main, aux, aux_layout="Floating"):
            return [{"id": 5, "app_id": sr.MEMORY_APP_ID, "title": "Session main", "rect": main,
                     "layout": "Floating"},
                    {"id": 6, "app_id": sr.MEMORY_APP_ID, "title": "Session aux", "rect": aux,
                     "layout": aux_layout}]
        memory_tables = {
            "memory_initial": memory([100, 100, 420, 300], [150, 150, 420, 300]),
            "memory_moved": memory([260, 180, 420, 300], [150, 150, 420, 300]),
            "memory_arranged": memory([260, 180, 420, 300], [0, 32, 1280, 768], "Maximized"),
            "memory_unmaximized": memory([260, 180, 420, 300], [150, 150, 420, 300]),
            "memory_changed": memory([120, 110, 420, 300], [150, 150, 420, 300]),
        }
        phase = {"stage": "initial", "logged_in": False, "boot_id": "boot-1", "centre": 0}
        store_state = {"exists": False}
        kills = []

        guest = Mock()
        guest.identity = Mock(target="tuna-q-variant-test")
        guest.cursor.return_value = "c0"
        guest.journal.return_value = []
        guest.diagnostics.return_value = {}
        guest.greeter_session.side_effect = lambda: None if phase["logged_in"] else "c1"
        guest.seat_session.side_effect = lambda: {"Service": "gdm-password"} if phase["logged_in"] else None

        resized = [
            {"id": 1, "app_id": sr.APP_ID, "rect": [260, 180, 540, 390]},
            {"id": 2, "app_id": sr.APP_ID, "rect": [150, 150, 420, 300]},
        ]

        def sh(cmd, user=False, timeout=120):
            if lost_report and lost_report in cmd and "cat " in cmd:
                return 1, "", "No such file or directory"
            if "pgrep" in cmd and "WindowMemoryJourney" in cmd:
                return 0, str(memory_processes), ""
            if "id -u" in cmd:
                return 0, "1000", ""
            if "pgrep -u tuna-test -x tuna-shell-gtk" in cmd:
                return (0, "200", "") if phase["logged_in"] else (1, "", "")
            if "pgrep -u tuna-test -x tuna-compositor" in cmd:
                return (0, "300", "") if phase["logged_in"] else (1, "", "")
            if "systemctl is-active user@" in cmd:
                return 3, "inactive", ""
            if "qt6-pkg" in cmd:
                return 0, "@@qt6-pkg\n@@qt6-apps\n", ""
            if "journal-shutdown" in cmd:
                return 0, (
                    self.REBOOT_JOURNAL
                ), ""
            if "cat " in cmd and "tuna-session-restore-state.json" in cmd:
                table = {
                    "initial": initial,
                    "moved": moved,
                    "resized": resized,
                    "arranged": arranged,
                    "after_logout": arranged,
                    "unmaximized": unmaximized,
                    "reboot_arranged": reboot_arranged,
                    "after_reboot": reboot_arranged,
                    "plain": reboot_arranged + plain,
                    "after_crash": reboot_arranged,
                }
                table.update(memory_tables)
                return 0, json.dumps({"windows": table[phase["stage"]]}), ""
            if "window-sessions.json" in cmd:
                return 0, json.dumps(store_state), ""
            if "session-1.json" in cmd and "cat " in cmd:
                return 0, json.dumps({"session_id": "sid-1", "sizes": [[420, 300], [420, 300]],
                                       "events": ["session created", "move main", "resize main"]}), ""
            if "session-2.json" in cmd and "cat " in cmd:
                return 0, json.dumps({"session_id": "sid-1", "sizes": [[540, 390], [1280, 768]],
                                       "events": ["session restored", "restored main", "configure main 540x390",
                                                  "restored aux", "configure aux 1280x768"]}), ""
            if ("session-3.json" in cmd or "session-4.json" in cmd) and "cat " in cmd:
                return 0, json.dumps({"session_id": "sid-1", "sizes": [[540, 390], [1280, 768]],
                                       "events": ["session restored", "restored main", "configure main 540x390",
                                                  "restored aux", "configure aux 1280x768"]}), ""
            if "session-plain.json" in cmd and "cat " in cmd:
                return 0, json.dumps({"session_id": None, "sizes": [[420, 300], [420, 300]],
                                       "events": ["configure main 420x300", "configure aux 420x300"]}), ""
            if "WAYLAND_DISPLAY" in cmd:
                return 0, "wayland-0", ""
            return 0, "", ""

        def out(cmd, user=False, timeout=120):
            if "id -u" in cmd:
                return "1000"
            if "getent passwd" in cmd:
                return "/home/tuna-test"
            if "ps -u tuna-test" in cmd:
                return "tuna-compositor\ntuna-shell-gtk"
            if "boot_id" in cmd:
                return phase["boot_id"]
            if "tuna-sr-session-2" in cmd:
                phase["stage"] = "after_logout"
            elif "tuna-sr-session-3" in cmd:
                phase["stage"] = "after_reboot"
            elif "tuna-sr-plain" in cmd:
                phase["stage"] = "plain"
            elif "tuna-sr-session-4" in cmd:
                phase["stage"] = "after_crash"
            elif "tuna-sr-memory" in cmd:
                phase["stage"] = "memory_initial"
            elif cmd.startswith("kill "):
                kills.append(cmd)
                phase["logged_in"] = False
            return ""

        guest.sh.side_effect = sh
        guest.out.side_effect = out

        console = Mock()
        console.size.return_value = [1280, 800]
        console.grab.side_effect = lambda path: path.write_bytes(b"png")

        def centre():
            phase["centre"] += 1
            return bytes([phase["centre"]])
        console.centre.side_effect = centre

        def key(chord, wait=1500):
            for name in chord.split("+"):
                if chord == broken_key or (len(name) > 1 and name not in PLAYWRIGHT_KEYS):
                    raise RuntimeError(f'Keyboard.press: Unknown key: "{name}"')
            if chord == "Enter" and not phase["logged_in"]:
                phase["logged_in"] = True
            elif chord == "Meta+ArrowUp":
                phase["stage"] = "memory_arranged" if phase["stage"] == "memory_moved" else "arranged"
            elif chord == "Meta+ArrowDown":
                phase["stage"] = "memory_unmaximized" if phase["stage"] == "memory_arranged" else "unmaximized"
        console.key.side_effect = key

        def click(name):
            if name == "dialog-log-out":
                phase["logged_in"] = False
                store_state.update({
                    "exists": True, "mtime_ns": 1700000050_000000000, "size": 120,
                    "doc": {"sessions": {"sid-1": {"toplevels": {
                        "main": {"state": 1, "floating-rect": arranged[0]["rect"]},
                        "aux": {"state": 2, "floating-rect": resized[1]["rect"], "tiled-rect": arranged[1]["rect"]},
                    }}}},
                })
            elif name == "dialog-restart":
                phase["logged_in"] = False
                phase["boot_id"] += "+"
                store_state.update({
                    "exists": True, "mtime_ns": 1700000100_900000000, "size": 120,
                    "doc": {"sessions": {"sid-1": {"toplevels": {
                        "main": {"state": 1, "floating-rect": reboot_arranged[0]["rect"]},
                        "aux": {"state": 1, "floating-rect": reboot_arranged[1]["rect"]},
                    }}}},
                })
        console.click.side_effect = click

        def drag(start, end, **kw):
            if phase["stage"] == "initial":
                phase["stage"] = "moved"
            elif phase["stage"] == "moved":
                phase["stage"] = "resized"
            elif phase["stage"] == "after_logout":
                self.fail("the maximized window still covers main")
            elif phase["stage"] == "unmaximized":
                phase["stage"] = "reboot_arranged"
            elif phase["stage"] == "memory_initial":
                phase["stage"] = "memory_moved"
            elif phase["stage"] == "memory_unmaximized":
                phase["stage"] = "memory_changed"
        console.drag.side_effect = drag

        receipt = {
            "image": {"booted_manifest_digest": "sha256:" + "a" * 64},
            "guest": {"packages": ["tuna-desktop 1.0.0-1"]},
            "session_restore": {},
            "steps": [],
        }
        args = SimpleNamespace(qualification_only=False)
        printed = io.StringIO()
        with tempfile.TemporaryDirectory() as tmp, patch.object(
            journey, "run", return_value=SimpleNamespace(returncode=0, stdout='{"ready": true}', stderr="")
        ), patch.object(journey, "wait_for", side_effect=lambda fn, *a, **kw: fn() or "ok"), \
                contextlib.redirect_stdout(printed):
            if run:
                outcome = run(journey, guest, console)
            else:
                outcome = journey.SessionRestoreJourney(args, guest, console, receipt, Path(tmp)).run()
        return SimpleNamespace(receipt=receipt, printed=printed.getvalue(), kills=kills, outcome=outcome,
                               steps={step["id"]: step for step in receipt["steps"]},
                               commands=[call.args[0] for call in guest.out.call_args_list + guest.sh.call_args_list],
                               clicks=[call.args[0] for call in console.click.call_args_list])

    def test_session_restore_journey_passes_every_step_under_mocks(self):
        walk = self.run_journey()
        receipt, kills = walk.receipt, walk.kills
        self.assertEqual({s["id"]: s["result"] for s in receipt["steps"] if s["result"] != "pass"}, {})
        self.assertEqual([s["id"] for s in receipt["steps"]][-5:],
                         ["sr-login-after-crash", *DEPENDANTS[-4:]])
        self.assertEqual(len(receipt["steps"]), 16)
        memory = receipt["session_restore"]["window_memory"]
        self.assertEqual([memory[key]["processes"] for key in ("after_logout", "after_reboot")], [1, 1])
        # The switch goes on only after the protocol steps, which need it off.
        switches = [c for c in walk.commands if "restore-windows" in c]
        self.assertEqual([c.split()[-1] for c in switches], ["false", "true"])
        summary = corral_session_restore_summary.render(receipt)
        self.assertIn("| after_logout | 1 | 2 |", summary)
        self.assertIn("| after_reboot | 1 | 2 |", summary)
        # Only the journey's first start of the app is its own.
        self.assertEqual(sum("gio launch" in c for c in walk.commands), 1)
        crash = receipt["session_restore"]["compositor_crash"]
        self.assertEqual((crash["killed"], crash["signal"]), ("300", "KILL"))
        self.assertEqual(kills, ["kill -KILL 300"])
        self.assertEqual(receipt["session_restore"]["shutdown_ordering"]["order"], "compositor_before_scope")
        self.assertEqual(receipt["session_restore"]["package_version"], "tuna-desktop 1.0.0-1")

    def test_reboot_of_an_image_without_the_exit_lines_is_ordered_by_the_store(self):
        with patch.object(JourneyFlowTests, "REBOOT_JOURNAL", LogicTests.LOGOUT + LogicTests.REBOOT + LogicTests.SCOPE):
            walk = self.run_journey()
        self.assertEqual(walk.steps["sr-reboot-power-menu"]["result"], "pass")
        restore = walk.receipt["session_restore"]
        self.assertEqual((restore["shutdown_ordering"]["order"], restore["shutdown_ordering"]["basis"]),
                         ("compositor_before_scope", "store"))
        # Both stores the verdict rests on are in the receipt.
        mains = [restore[key]["doc"]["sessions"]["sid-1"]["toplevels"]["main"]["floating-rect"]
                 for key in ("store_before_reboot", "store_after_reboot")]
        self.assertEqual(mains, [[260, 180, 540, 390], [120, 110, 540, 390]])

    def test_an_app_reopened_twice_fails_both_logins(self):
        walk = self.run_journey(memory_processes=2)
        self.assertEqual(walk.steps["sr-memory-logout"]["result"], "fail")
        self.assertEqual(walk.steps["sr-memory-reboot"]["result"], "fail")

    def test_every_chord_the_journeys_press_names_a_playwright_key(self):
        source = (SCRIPTS / "tuna-corral-journey").read_text()
        chords = re.findall(r"""\.(?:key|down|up)\(['"]([^'"]+)['"]""", source)
        self.assertIn("Meta+s", chords)
        unknown = {chord for chord in chords for name in chord.split("+")
                   if len(name) > 1 and name not in PLAYWRIGHT_KEYS}
        self.assertEqual(unknown, set())

    def test_failed_move_leaves_its_dependants_not_exercised_and_prints_why(self):
        walk = self.run_journey(broken_key="Meta+ArrowUp")
        self.assertEqual(walk.steps["sr-move-windows"]["result"], "fail")
        for sid in DEPENDANTS:
            with self.subTest(step=sid):
                self.assertEqual(walk.steps[sid]["result"], "not-exercised")
                self.assertIn("sr-move-windows", walk.steps[sid]["reason"])
                self.assertEqual(walk.steps[sid]["checks"], [])
        # Nothing logged out, rebooted or killed the session the control needs.
        self.assertEqual((set(walk.clicks) - {"gdm-user"}, walk.kills), (set(), []))
        self.assertNotIn("KeyError", walk.printed)
        lines = walk.printed.splitlines()
        at = next(i for i, line in enumerate(lines) if line.startswith("fail  sr-move-windows"))
        self.assertIn("step ran", lines[at + 1])
        self.assertIn("Unknown key", lines[at + 1])

    def test_negative_control_runs_without_the_reboot_state_but_does_not_pass(self):
        walk = self.run_journey(broken_key="Meta+ArrowUp")
        control = walk.steps["sr-negative-control"]
        self.assertTrue(any("tuna-sr-plain" in command for command in walk.commands))
        self.assertTrue(control["checks"] and all(check["ok"] for check in control["checks"]), control["checks"])
        self.assertEqual(control["result"], "not-exercised")
        self.assertIn("was not compared", control["reason"])
        self.assertEqual({window["id"] for window in control["checks"][0]["observed"]["windows"]}, {3, 4})

    def test_negative_control_passes_when_only_the_login_after_reboot_failed(self):
        walk = self.run_journey(lost_report="session-3.json")
        self.assertEqual(walk.steps["sr-login-after-reboot"]["result"], "fail")
        self.assertEqual(walk.steps["sr-negative-control"]["result"], "pass")

    def test_negative_control_that_misbehaves_fails_without_the_rectangle_too(self):
        with patch.object(sr, "verify_negative_control", return_value=["misplaced"]):
            walk = self.run_journey(broken_key="Meta+ArrowUp")
        self.assertEqual(walk.steps["sr-negative-control"]["result"], "fail")

    def test_state_environment_is_armed_again_before_any_check_of_the_reboot(self):
        with patch.object(sr, "parse_shutdown_ordering", side_effect=RuntimeError("no journal")):
            walk = self.run_journey()
        self.assertEqual(walk.steps["sr-reboot-power-menu"]["result"], "fail")
        # At first boot, after the protocol reboot and after the restore-windows one.
        self.assertEqual(sum("90-tuna-session-restore.conf" in command for command in walk.commands), 3)
        self.assertEqual(walk.steps["sr-login-after-reboot"]["result"], "pass")

    def test_run_with_a_failed_move_exits_nonzero(self):
        def provision(_args, _guest, receipt, _identity):
            receipt["guest"] = {"packages": ["tuna-desktop 1.0.0-1"]}

        def run(journey, guest, console):
            identity = Mock(state={})
            identity.cleanup.return_value = {"deleted": True}
            playwright = SimpleNamespace(sync_playwright=lambda: contextlib.nullcontext())
            with tempfile.TemporaryDirectory() as tmp, \
                    patch.dict(sys.modules, {"playwright.sync_api": playwright}), \
                    patch.object(journey.Identity, "prepare", return_value=identity), \
                    patch.object(journey, "Guest", return_value=guest), \
                    patch.object(journey, "provision", side_effect=provision), \
                    patch.object(journey, "start_console", return_value=(Mock(), {"url": "http://127.0.0.1"})), \
                    patch.object(journey, "Console", return_value=console), \
                    patch.object(sys, "argv", ["tuna-corral-journey", "--node", "karnataka", "--image", IMAGE,
                                               "--session-restore", "--out", str(Path(tmp) / "out")]):
                return journey.main()
        walk = self.run_journey(broken_key="Meta+ArrowUp", run=run)
        self.assertEqual(walk.outcome, 1)
        self.assertIn("failed: sr-move-windows\n", walk.printed)


class FailureLineTests(unittest.TestCase):
    def test_line_is_single_and_length_limited(self):
        journey = load_journey()
        line = journey.failure_line({"name": "client\nreport", "ok": False, "observed": {"events": ["x\ny"] * 500}})
        self.assertNotIn("\n", line)
        self.assertLess(len(line), 400)
        self.assertTrue(line.strip().startswith("client report: "), line)

    def test_line_never_shows_the_password_or_key_material(self):
        journey = load_journey()
        pem = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n-----END OPENSSH PRIVATE KEY-----\n"
        for observed in (f"typed {journey.PASSWORD} at GDM", {"password": journey.PASSWORD}, {"stderr": pem},
                         {"stdout": f"x\nssh-rsa\nAAAAC3NzaC1lZDI1NTE5AAAAIFP9LbUT\n{journey.PASSWORD}\n"},
                         pem + "x" * 900, pem[:60], "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFP9LbUTKnHEzWFKy2deNwqm"):
            with self.subTest(observed=observed):
                line = journey.failure_line({"name": "check", "ok": False, "observed": observed})
                self.assertNotRegex(line, rf"(?<![\w-]){journey.PASSWORD}(?![\w-])")
                self.assertNotIn("b3BlbnNz", line)
                self.assertNotIn("AAAAC3Nz", line)
        self.assertIn("tuna-compositor", journey.failure_line(
            {"name": "check", "ok": False, "observed": ["tuna-compositor"]}))


if __name__ == "__main__":
    unittest.main()
