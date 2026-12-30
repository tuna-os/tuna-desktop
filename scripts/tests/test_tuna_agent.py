#!/usr/bin/env python3
"""scripts/lib/tuna_agent without a display: targets, geometry and the MCP server.

scripts/tuna-agent-proof covers the live session.
"""
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
from tuna_agent import AgentError, Desktop, Session, mcp, remote, watch  # noqa: E402
from tuna_agent.desktop import changes_between, render_screen, split_target  # noqa: E402
from tuna_agent.a11y import Node, Tree, is_app  # noqa: E402
from tuna_agent.session import find_shell, process_start  # noqa: E402


def node(parent, role, name="", extents=None, states=("showing", "visible", "sensitive"), path=None):
    made = Node(":1.1", path or f"/{role}/{name}/{id(parent)}", parent)
    made.role, made.name, made.extents, made.states = role, name, extents, set(states)
    made.app = parent.app if parent and parent.app else (made if role == "application" else None)
    if parent:
        parent.children.append(made)
    return made


class FakeSession:
    def __init__(self, directory, scale=1.0, **state):
        self.dir, self.size, self.record = Path(directory), (1280, 800), {"scale": scale}
        self.sent = []
        self.doc = {"windows": [{"id": 1, "app_id": "org.test.App", "rect": [100, 50, 400, 300],
                                 "parent_window_id": None, "popups": [], "workspace": 0}],
                    "layers": [], "previews": [], "minimized": [], "focused": 1,
                    "focused_app_id": "org.test.App", "overview_open": False, "locked": False,
                    "active_workspace": 0, "rendered_frames": 1, **state}

    def state(self):
        return self.doc

    def require_alive(self):
        pass

    def alive(self):
        return True

    def run(self, argv, **_):
        self.sent.append(argv)
        return subprocess.CompletedProcess(argv, 0, "", "")


class FakeTree:
    def __init__(self, root):
        self.root, self.activated = root, []

    def read(self, only=None):
        return self.root

    def text(self, _):
        return "typed"

    def actions(self, _):
        return ["click"]

    def activate(self, target):
        self.activated.append(target.name)
        return True


class Targets(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = node(None, "desktop frame")
        self.window = node(node(self.root, "application", "app"), "window", "Main", (0, 0, 400, 300))
        self.save = node(self.window, "button", "Save", (20, 10, 80, 30))
        node(self.save, "label", "Save", (30, 15, 40, 20))
        node(self.window, "button", "Save As", (120, 10, 80, 30))
        self.desktop = self.make(temporary.name)

    def make(self, directory, **options):
        desktop = Desktop(FakeSession(directory, **options))
        desktop._tree = FakeTree(self.root)
        desktop.settle = lambda *_: True
        return desktop

    def moves(self, desktop=None):
        return [tuple(a[2:]) for a in (desktop or self.desktop).session.sent if a[1] == "mousemove"]

    def test_exact_name_wins_and_a_button_beats_its_own_label(self):
        self.assertIs(self.desktop.resolve("Save"), self.save)
        self.assertIs(self.desktop.resolve("button:save"), self.save)

    def test_a_name_may_have_colons_in_it_with_a_role_or_without(self):
        self.assertEqual(split_target("button:Camera: Automatic"), ("button", "Camera: Automatic"))
        self.assertEqual(split_target("menuitem:12:30"), ("menuitem", "12:30"))
        self.assertEqual(split_target("Camera: Automatic"), ("", "Camera: Automatic"))
        self.assertEqual(split_target("Save"), ("", "Save"))

    def test_an_ambiguous_target_is_refused_with_the_candidates(self):
        with self.assertRaisesRegex(AgentError, r"matches 2 nodes(.|\n)*Save As"):
            self.desktop.resolve("button:Sav", timeout=0)

    def test_a_missing_target_says_what_to_do(self):
        with self.assertRaisesRegex(AgentError, "`snapshot` lists"):
            self.desktop.resolve("button:Nope", timeout=0)

    def test_a_name_with_a_colon_is_found_with_and_without_a_role(self):
        camera = node(self.window, "button", "Camera: Automatic", (20, 60, 200, 30))
        for target in ("button:Camera: Automatic", "Camera: Automatic"):
            self.assertIs(self.desktop.resolve(target, timeout=0), camera)
            self.assertIn("is on screen", self.desktop.wait(target, timeout=0))

    def test_an_id_finds_its_control_whatever_the_label_says(self):
        self.save.id = "save"
        self.save.name = "Speichern"
        self.assertIs(self.desktop.resolve("id:save", timeout=0), self.save)
        self.desktop.click("id:save")
        self.assertEqual(self.moves(), [("160", "75")])
        self.assertIn("ok: id:save", self.desktop.expect("id:save", timeout=0))
        self.assertIn("is on screen", self.desktop.wait("id:save", timeout=0))

    def test_an_id_is_matched_whole_and_only_as_an_id(self):
        self.save.id = "save-as"
        for target in ("id:save", "id:Save", "id:SAVE-AS"):
            with self.assertRaisesRegex(AgentError, "nothing on screen"):
                self.desktop.resolve(target, timeout=0)

    def test_an_id_that_several_showing_nodes_have_is_refused(self):
        self.save.id = "row"
        node(self.window, "button", "Other", (20, 60, 80, 30)).id = "row"
        with self.assertRaisesRegex(AgentError, "matches 2 nodes"):
            self.desktop.resolve("id:row", timeout=0)

    def test_a_snapshot_shows_ids_as_text_and_json(self):
        self.save.id = "save"
        self.assertIn('- button "Save" [ref=e2] [id=save]', self.desktop.snapshot())
        entries = json.loads(self.desktop.snapshot(as_json=True))["apps"][0]["nodes"]
        self.assertEqual([e.get("id") for e in entries], [None, "save", None])

    def test_an_id_cannot_forge_a_line_of_the_text_snapshot(self):
        forged = 'x\n- button "Forged"\u2028[ref=e9]'
        self.save.id = forged
        text = self.desktop.snapshot()
        self.assertNotIn('\n- button "Forged"', "\n".join(text.splitlines()))
        self.assertIn('[id=x\\n- button "Forged"\\u2028[ref=e9]]', text)
        entries = json.loads(self.desktop.snapshot(as_json=True))["apps"][0]["nodes"]
        self.assertEqual(entries[1]["id"], forged)

    def test_click_lands_in_the_middle_of_the_widget_on_screen(self):
        self.desktop.click("button:Save")
        self.assertEqual(self.moves(), [("160", "75")])

    def test_a_click_waits_for_a_new_window_to_be_drawn(self):
        window = self.desktop.session.doc["windows"][0]
        drawn, window["rect"] = window["rect"], [240, 116, 800, 600]
        with mock.patch("tuna_agent.desktop.time.sleep",
                        side_effect=lambda _: window.update(rect=drawn)):
            self.desktop.click("button:Save", pointer=True)
        self.assertIn(["xdotool", "click", "--repeat", "1", "--delay", "80", "1"],
                      self.desktop.session.sent)

    def test_clicks_are_in_pixels_on_a_scaled_screen(self):
        desktop = self.make(self.desktop.session.dir, scale=1.5)
        desktop.click("button:Save")
        self.assertEqual(self.moves(desktop), [("240", "112")])

    def test_snapshot_refs_resolve_to_the_same_node_and_expire(self):
        text = self.desktop.snapshot()
        self.assertIn('- button "Save" [ref=e2]', text)
        self.assertIn("at 100,50 400x300", text)
        self.assertIs(self.desktop.resolve("e2"), self.save)
        self.save.states.discard("showing")
        with self.assertRaisesRegex(AgentError, "no longer on"):
            self.desktop.resolve("e2")

    def test_a_disabled_control_is_not_clicked(self):
        self.save.states.discard("sensitive")
        with self.assertRaisesRegex(AgentError, "is disabled"):
            self.desktop.click("button:Save")
        self.assertEqual(self.moves(), [])

    def test_a_window_behind_the_overview_is_not_clicked(self):
        self.desktop.session.doc["overview_open"] = True
        with self.assertRaisesRegex(AgentError, "behind the overview"):
            self.desktop.click("button:Save")

    def test_a_covered_control_uses_its_action_unless_the_pointer_is_required(self):
        self.save.interfaces = {"Action"}
        self.desktop.session.doc["windows"].append(
            {"id": 2, "app_id": "org.other", "rect": [100, 50, 200, 200], "parent_window_id": None,
             "popups": [], "workspace": 0})
        self.desktop.session.doc["focused"] = 2
        with self.assertRaisesRegex(AgentError, "cannot be reached with the pointer"):
            self.desktop.click("button:Save", pointer=True)
        self.assertIn("accessibility action", self.desktop.click("button:Save"))
        self.assertEqual(self.desktop.tree.activated, ["Save"])

    def test_a_popover_reported_at_its_button_is_found_where_the_compositor_put_it(self):
        self.desktop.session.doc["windows"][0]["popups"] = [{"rect": [200, 90, 200, 150]}]
        for left, top in ((300, 0), (94, 34)):  # GTK 4.14's and 4.22's answers
            popover = node(self.window, "generic", "", (left, top, 212, 162))
            node(popover, "button", "Item", (left + 60, top + 50, 80, 40))
            self.desktop.session.sent.clear()
            self.desktop.click("button:Item")
            (x, y), = self.moves()
            self.window.children.remove(popover)
            self.assertTrue(260 <= int(x) <= 328 and 138 <= int(y) <= 172, (left, x, y))

    def test_expect_passes_on_a_match_and_fails_with_a_snapshot_excerpt(self):
        self.save.states.add("checked")
        self.assertIn("ok", self.desktop.expect("button:Save", state="checked", timeout=0.3))
        self.assertIn("ok", self.desktop.expect("button:Save As", state="!checked", timeout=0.3))
        with self.assertRaises(AgentError) as failure:
            self.desktop.expect("button:Save As", state="checked", timeout=0.3)
        self.assertIn("expected checked", str(failure.exception))
        self.assertIn('button "Save As"', str(failure.exception))
        with self.assertRaisesRegex(AgentError, "expected 'x'"):
            self.desktop.expect("button:Save", text="x", timeout=0.3)

    def test_a_trace_keeps_a_step_per_action_and_replays_from_index_html(self):
        folder = Path(self.desktop.session.dir) / "trace"
        self.desktop.screenshot = lambda path=None, *_: Path(path).write_bytes(b"png")
        self.desktop.trace("start", str(folder))
        self.desktop._done("clicked Save")
        self.save.states.add("pressed")
        self.desktop._done("clicked Save again")
        self.assertIn("2 actions", self.desktop.trace("stop"))
        steps = [json.loads(l) for l in (folder / "actions.jsonl").read_text().splitlines()]
        self.assertEqual([s["action"] for s in steps], ["start", "clicked Save", "clicked Save again"])
        self.assertIn("pressed", (folder / "002.diff.txt").read_text())
        self.assertIn("clicked Save again", (folder / "index.html").read_text())
        self.assertTrue((folder / "002.png").exists())

    def test_points_outside_the_screen_are_refused(self):
        with self.assertRaisesRegex(AgentError, "outside the 1280x800 screen"):
            self.desktop.click("1280,10")

    def test_typing_refuses_what_a_us_keyboard_lacks(self):
        with self.assertRaisesRegex(AgentError, "use fill"):
            self.desktop.type("é")


class Geometry(unittest.TestCase):
    def test_lost_padding_widens_the_range_and_a_stack_page_is_corrected(self):
        window = node(node(None, "application", "app"), "window", "W", (0, 0, 100, 100))
        box = node(window, "group", "", (0, 0, 100, 40))
        self.assertEqual(node(box, "button", "B", (0, 0, 80, 40)).offset_range(), ((0, 10), (0, 30)))
        outer = node(node(None, "application", "app"), "window", "W", (0, 0, 100, 100))
        page = node(outer, "tab panel", "", (0, 12, 100, 88))
        inner = node(page, "group", "", (0, 24, 100, 88))
        self.assertEqual(node(inner, "button", "B", (0, 24, 100, 88)).offset_range()[1], (-12, -12))


class Reading(unittest.TestCase):
    def test_a_window_with_its_applications_role_is_read_as_a_window(self):
        """GTK 4.14; filtering by application once dropped every window."""
        known = {"/root": ("desktop frame", "", ["/app"]), "/app": ("application", "shell", ["/win"]),
                 "/win": ("application", "Top Bar", ["/button"]), "/button": ("button", "System", [])}

        class Variants:
            Variant = staticmethod(lambda *_: None)

        def batch(calls):
            replies = []
            for target, _, method, _ in calls:
                role, name, children = known.get(target.path, known["/root"])
                ids = {"AccessibleId": "system"} if target.path == "/button" else {}
                replies.append({"GetRoleName": (role,), "GetAll": ({"Name": name, **ids},),
                                "GetState": ([1 << 25, 0],), "GetExtents": ((0, 0, 10, 10),),
                                "GetInterfaces": ([],),
                                "GetChildren": ([(":1.1", c) for c in children],)}[method])
            return replies

        tree = Tree.__new__(Tree)
        tree.GLib, tree.batch = Variants, batch
        found = {n.name: n for n in tree.read("shell").walk()}
        self.assertEqual(found["Top Bar"].role, "window")
        self.assertIs(found["System"].toplevel, found["Top Bar"])
        self.assertEqual(found["System"].app.name, "shell")
        self.assertEqual((found["System"].id, found["Top Bar"].id), ("system", ""))


class Shells(unittest.TestCase):
    def test_the_shell_is_either_shells_app(self):
        for name in ("tuna-shell-gtk", "runa-tuna"):
            self.assertTrue(is_app(name, "shell"), name)
        self.assertFalse(is_app("gnome-calculator", "shell"))
        self.assertTrue(is_app("gnome-calculator", "Calc"))


class Reach(unittest.TestCase):
    def test_runa_is_found_beside_the_compositor_or_reported_missing(self):
        with tempfile.TemporaryDirectory() as empty, \
                mock.patch.dict(os.environ, {"RUNA_TARGET_DIR": empty, "PATH": empty}):
            with self.assertRaisesRegex(AgentError, "runa-tuna was not found"):
                find_shell("runa", Path(empty))
            (Path(empty) / "runa-tuna").touch()
            self.assertEqual(find_shell("runa", Path(empty)), Path(empty).resolve() / "runa-tuna")
            self.assertEqual(find_shell("gtk", Path(empty)), Path(empty) / "tuna-shell-gtk")
            with self.assertRaisesRegex(AgentError, "unknown shell"):
                find_shell("kde", Path(empty))

    def test_the_host_option_is_stripped_and_the_command_quoted_for_the_remote(self):
        argv = ["click", "--host", "me@box", "button:Save As", "--host=x"]
        self.assertEqual(remote.without_host(argv), ["click", "button:Save As"])
        with mock.patch.dict(os.environ, {"TUNA_AGENT_REMOTE_ROOT": "/r", "TUNA_AGENT_REMOTE_PREFIX":
                                          "distrobox enter box --"}):
            self.assertEqual(remote.remote_command(["click", "button:Save As"]),
                             "exec distrobox enter box -- env -u TUNA_AGENT_HOST "
                             "/r/scripts/tuna-agent click 'button:Save As'")

    def test_the_environment_names_the_default_host(self):
        with mock.patch.dict(os.environ, {"TUNA_AGENT_HOST": "me@box"}):
            self.assertEqual(remote.host_from(None), "me@box")
            self.assertEqual(remote.host_from("you@there"), "you@there")

    def test_a_remote_screenshot_is_copied_back(self):
        with tempfile.TemporaryDirectory() as work:
            work = Path(work)
            shim = work / "bin" / "ssh"
            shim.parent.mkdir()
            shim.write_text('#!/bin/sh\nfor last; do :; done\neval "$last"\n')
            shim.chmod(0o755)
            tool = work / "root" / "scripts" / "tuna-agent"
            tool.parent.mkdir(parents=True)
            tool.write_text(f'#!/bin/sh\necho PNG > {work}/remote.png\necho {work}/remote.png\n')
            tool.chmod(0o755)
            env = dict(os.environ, PATH=f"{shim.parent}:{os.environ['PATH']}",
                       TUNA_AGENT_REMOTE_ROOT=str(work / "root"))
            done = subprocess.run([str(ROOT / "scripts/tuna-agent"), "screenshot",
                                   str(work / "here.png"), "--host", "me@box"],
                                  env=env, capture_output=True, text=True)
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertEqual((work / "here.png").read_text(), "PNG\n")
            self.assertEqual(done.stdout.strip(), str(work / "here.png"))


class Introspection(unittest.TestCase):
    def test_a_diff_ignores_renumbered_refs_and_lists_what_changed(self):
        before = ["screen", "  - button \"A\" [ref=e1]", "  - button \"B\" [ref=e2]"]
        after = ["screen", "  - button \"B\" [ref=e1]", "  - button \"C\" [ref=e2] [focused]"]
        self.assertEqual(changes_between(before, after),
                         ['-   - button "A"', '+   - button "C" [ref=e2] [focused]'])
        self.assertEqual(changes_between(before, before), [])

    def test_a_screen_renders_as_text_with_its_position_and_state(self):
        document = {"screen": [800, 600], "locked": False, "overview_open": True, "workspace": 1,
                    "focused": None, "previews": [], "apps": [{"name": "shell", "nodes": [
                        {"ref": "e1", "depth": 1, "role": "window", "name": "Top Bar", "states": ["active"],
                         "disabled": False, "at": [0, 0, 800, 32]}]}]}
        self.assertEqual(render_screen(document), [
            "screen 800x600, overview open, workspace 1, focused: none", "shell:",
            '  - window "Top Bar" [ref=e1] [active] at 0,0 800x32'])

    def test_the_compositor_state_names_the_open_surfaces(self):
        with tempfile.TemporaryDirectory() as directory:
            session = FakeSession(directory, overview_open=True, overview_app_grid=True,
                                  workspaces=[0, 1], session_mode="gnome")
            session.shell = "gtk"
            desktop = Desktop(session)
            desktop.popover_open = lambda name: name == "System"
            state = desktop.compositor_state()
        self.assertEqual(state["open_surfaces"], ["app-grid", "quick-settings"])
        self.assertTrue(state["app_grid_open"])
        self.assertEqual(state["windows"][0]["app_id"], "org.test.App")

    def test_a_locked_session_reports_only_the_lock(self):
        with tempfile.TemporaryDirectory() as directory:
            desktop = Desktop(FakeSession(directory, locked=True, overview_open=True))
            with self.assertRaisesRegex(AgentError, "locked"):
                desktop.close_surface()

    def test_durations_and_bus_messages(self):
        self.assertEqual([watch.seconds_from(t) for t in ("30", "30s", "5m", "1h")], [30, 30, 300, 3600])
        with self.assertRaises(AgentError):
            watch.seconds_from("soon")
        text = ["signal a", "   string \"x\"", "method call b", "   string \"y\""]
        self.assertEqual(list(watch.message_blocks(text)),
                         ['signal a\n   string "x"', 'method call b\n   string "y"'])

    def test_logs_since_start_after_the_last_action_before_the_cutoff(self):
        import time
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            (directory / "session.log").write_text("old\nnew\n")
            now = time.time()
            (directory / "actions.jsonl").write_text(
                json.dumps({"time": now - 100, "log_offsets": {"session": 4}}) + "\n"
                + json.dumps({"time": now - 1, "log_offsets": {"session": 8}}) + "\n")
            self.assertEqual(list(watch.log_stream(directory, "session", since="10s")), ["new"])
            self.assertEqual(list(watch.log_stream(directory, "session", since="1h")), ["old", "new"])
            self.assertEqual(list(watch.log_stream(directory, "session", lines=1)), ["new"])


class Fixtures(unittest.TestCase):
    def test_accounts_and_apps_are_written_into_the_session_home(self):
        from tuna_agent import fixture
        with tempfile.TemporaryDirectory() as home:
            session = FakeSession(home)
            session.env = {"XDG_CONFIG_HOME": home + "/c", "XDG_DATA_HOME": home + "/d"}
            fixture.seed(session, "accounts", "3")
            fixture.seed(session, "apps", "4")
            self.assertEqual((Path(home) / "c/goa-1.0/accounts.conf").read_text().count("[Account"), 3)
            self.assertEqual(len(list((Path(home) / "d/applications").glob("*.desktop"))), 4)
            with self.assertRaisesRegex(AgentError, "count"):
                fixture.seed(session, "apps", "0")
            with self.assertRaisesRegex(AgentError, "unknown fixture"):
                fixture.seed(session, "fire")

    def test_the_throttling_proxy_cuts_connections_when_told_to_drop(self):
        import socket
        import time
        with tempfile.TemporaryDirectory() as home:
            port_file = Path(home) / "port"
            proxy = subprocess.Popen([sys.executable, str(ROOT / "scripts/lib/tuna_agent/proxy.py"),
                                      str(port_file), "--drop"])
            self.addCleanup(proxy.wait)
            self.addCleanup(proxy.terminate)
            for _ in range(100):
                if port_file.exists() and port_file.read_text():
                    break
                time.sleep(0.05)
            with socket.create_connection(("127.0.0.1", int(port_file.read_text())), timeout=5) as conn:
                conn.sendall(b"CONNECT example.invalid:443 HTTP/1.1\r\n\r\n")
                try:
                    self.assertEqual(conn.recv(100), b"")
                except ConnectionResetError:
                    pass

    def test_cpu_capping_finds_every_process_below_the_owner(self):
        from tuna_agent import fixture
        child = subprocess.Popen(["sleep", "5"])
        self.addCleanup(child.wait)
        self.addCleanup(child.kill)
        self.assertIn(child.pid, fixture.descendants(os.getpid()))


class Sessions(unittest.TestCase):
    def test_an_exited_child_nobody_reaped_counts_as_gone(self):
        child = subprocess.Popen(["true"])
        os.waitid(os.P_PID, child.pid, os.WEXITED | os.WNOWAIT)
        self.assertIsNone(process_start(child.pid))
        child.wait()
        self.assertIsNotNone(process_start(os.getpid()))

    def test_names_cannot_leave_the_state_directory(self):
        for name in ("../x", "a/b", "", ".."):
            with self.assertRaises(AgentError, msg=name):
                Session.directory(name)


class Server(unittest.TestCase):
    def ask(self, method, **params):
        return mcp.Server("none").handle({"jsonrpc": "2.0", "id": 1, "method": method,
                                          "params": params})

    def test_handshake_echoes_a_known_version_and_offers_the_newest_otherwise(self):
        self.assertEqual(self.ask("initialize", protocolVersion="2025-06-18")["result"]
                         ["protocolVersion"], "2025-06-18")
        self.assertEqual(self.ask("initialize", protocolVersion="1999-01-01")["result"]
                         ["protocolVersion"], mcp.VERSIONS[-1])

    def test_every_tool_is_listed_with_a_closed_schema(self):
        tools = self.ask("tools/list")["result"]["tools"]
        self.assertEqual(len({t["name"] for t in tools}), len(mcp.TOOLS))
        for listed in tools:
            schema = listed["inputSchema"]
            self.assertLessEqual(set(schema["required"]), set(schema["properties"]))
            self.assertIs(schema["additionalProperties"], False)
            self.assertNotIn("call", listed)

    def test_sessions_are_listed_and_attachable_over_mcp(self):
        names = {t["name"] for t in mcp.TOOLS}
        self.assertLessEqual({"desktop_list", "desktop_env"}, names)
        start = next(t for t in mcp.TOOLS if t["name"] == "desktop_start")
        self.assertEqual(start["inputSchema"]["properties"]["shell"]["enum"], ["gtk", "runa"])

    def test_every_action_accepts_the_arguments_its_schema_offers(self):
        import inspect
        for method in ("click", "hover", "drag", "scroll", "fill", "type", "key", "wait"):
            entry = next(t for t in mcp.TOOLS if t["name"] == f"desktop_{method}")
            self.assertLessEqual(set(entry["inputSchema"]["properties"]),
                                 set(inspect.signature(getattr(Desktop, method)).parameters), method)

    def test_bad_calls_are_errors_the_agent_can_read(self):
        self.assertEqual(self.ask("tools/call", name="nope")["error"]["code"], -32602)
        self.assertEqual(self.ask("resources/list")["error"]["code"], -32601)
        reply = self.ask("tools/call", name="desktop_click", arguments={"zzz": 1})["result"]
        self.assertTrue(reply["isError"])
        self.assertIn("unknown argument zzz; missing argument target", reply["content"][0]["text"])

    def test_no_session_is_reported_with_the_command_that_starts_one(self):
        with tempfile.TemporaryDirectory() as home, \
                mock.patch.dict(os.environ, {"TUNA_AGENT_HOME": home}):
            reply = self.ask("tools/call", name="desktop_snapshot")["result"]
        self.assertTrue(reply["isError"])
        self.assertIn("tuna-agent start", reply["content"][0]["text"])

    def test_the_loop_answers_requests_and_survives_garbage(self):
        out = io.StringIO()
        lines = 'nonsense\n\n{"jsonrpc":"2.0","method":"notifications/initialized"}\n' \
                '{"jsonrpc":"2.0","id":7,"method":"ping"}\n'
        with mock.patch("sys.stdin", io.StringIO(lines)), redirect_stdout(out):
            mcp.main("none")
        first, second = map(json.loads, out.getvalue().splitlines())
        self.assertEqual(first["error"]["code"], -32700)
        self.assertEqual(second, {"jsonrpc": "2.0", "id": 7, "result": {}})


if __name__ == "__main__":
    unittest.main()
