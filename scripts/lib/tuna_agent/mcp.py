"""The desktop as MCP tools on stdin/stdout, for coding agents.

Distinct from `tuna-mcp` (crates/mcp), which changes the settings of the
person's own desktop and can never send input: this server drives only
isolated sessions it can start and stop itself.
"""
import base64
import json
import sys

from . import AgentError, Desktop, Session

VERSIONS = ("2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25")
INSTRUCTIONS = (
    "Drives an isolated, headless Tuna Desktop session, never the user's own desktop. Call "
    "desktop_start, then desktop_snapshot to read the UI as text with [ref=eN] references, act on a "
    "ref, and snapshot again: refs go stale when the UI changes. Prefer snapshots to screenshots; "
    "take a screenshot to judge how something looks. After a journey call desktop_logs with "
    "problems=true. Call desktop_stop when done.")
STR, NUM, INT, BOOL = ({"type": t} for t in ("string", "number", "integer", "boolean"))
TARGET = {"type": "string", "description": "A ref from the last snapshot (e12, w3), [role:]name "
          "(button:Settings), or a point (640,400)"}
APP = {"type": "string", "description": "Only look in applications whose name contains this"}


def tool(name, text, call, required=(), read_only=False, /, **properties):
    return {"name": f"desktop_{name}", "call": call, "description": text,
            "annotations": {"readOnlyHint": read_only, "destructiveHint": False,
                            "openWorldHint": False},
            "inputSchema": {"type": "object", "properties": properties,
                            "required": list(required), "additionalProperties": False}}


def start(server, width=1280, height=800, scale=1.0, bin_dir=None):
    if not (320 <= width <= 7680 and 240 <= height <= 4320):
        raise AgentError("the screen must be between 320x240 and 7680x4320")
    server.desktop = Desktop(Session.start(server.name, (width, height), bin_dir, scale))
    return f"session {server.name} is ready, files in {server.desktop.session.dir}"


def stop(server):
    server.attached().close()
    server.desktop = None
    return f"stopped {server.name}"


def screenshot(server, target=None, app=None):
    path = server.attached().screenshot(None, target, app)
    return [{"type": "image", "mimeType": "image/png",
             "data": base64.b64encode(path.read_bytes()).decode()},
            {"type": "text", "text": str(path)}]


def run(server, argv):
    result = server.attached().session.run(argv, timeout=30)
    return f"exit {result.returncode}\n{result.stdout[-8000:]}{result.stderr[-4000:]}"


def act(method):
    return lambda server, **args: getattr(server.attached(), method)(**args)


ARGV = {"type": "array", "items": STR, "minItems": 1}
TOOLS = [
    tool("start", "Start the isolated desktop (about 3 s).", start,
         width=INT, height=INT, scale=NUM, bin_dir=STR),
    tool("stop", "Stop the desktop and every app in it.", stop),
    tool("open", "Start an app by command, e.g. [\"gnome-calculator\"], and wait for its window.",
         lambda server, argv: server.attached().open(*argv), ["argv"], argv=ARGV),
    tool("run", "Run a command inside the session and return its output, e.g. gsettings or "
         "notify-send. It has your user's rights; only the desktop is isolated.", run, ["argv"], argv=ARGV),
    tool("snapshot", "The UI as text: every visible control with role, name, state and ref.",
         act("snapshot"), (), True, app=APP),
    tool("screenshot", "A PNG of the screen, or of one target.", screenshot, (), True,
         target=TARGET, app=APP),
    tool("click", "Click a target.", act("click"), ["target"], target=TARGET, app=APP,
         button={"type": "string", "enum": ["left", "middle", "right"]},
         count={"type": "integer", "minimum": 1, "maximum": 3}),
    tool("hover", "Move the pointer to a target.", act("hover"), ["target"], target=TARGET, app=APP),
    tool("drag", "Drag one target onto another.", act("drag"), ["source", "target"],
         source=TARGET, target=TARGET, app=APP),
    tool("scroll", "Turn the wheel over a target; positive is down.", act("scroll"),
         ["target", "amount"], target=TARGET, amount=INT, app=APP),
    tool("fill", "Replace a text field's contents, or set a slider.", act("fill"),
         ["target", "text"], target=TARGET, text=STR, app=APP),
    tool("type", "Type ASCII text at the focus.", act("type"), ["text"], text=STR),
    tool("key", "Press a chord: super, Escape, ctrl+l, super+Up.", act("key"), ["chord"], chord=STR),
    tool("wait", "Wait for [role:]name to appear, or to go.", act("wait"), ["target"], True,
         target=TARGET, gone=BOOL, app=APP, timeout=NUM),
    tool("logs", "Session log lines; problems=true lists only panics, criticals and shell restarts.",
         act("logs"), (), True, problems=BOOL, lines=INT,
         source={"type": "string", "enum": ["session", "apps", "keeper"]}),
]


class Server:
    def __init__(self, name="default"):
        self.name = name
        self.desktop = None
        self.tools = {t["name"]: t for t in TOOLS}

    def attached(self):
        if self.desktop is None or not self.desktop.session.alive():
            self.desktop = Desktop.attach(self.name)
        return self.desktop

    def call(self, name, args):
        schema = self.tools[name]["inputSchema"]
        unknown = set(args) - set(schema["properties"])
        missing = set(schema["required"]) - set(args)
        if unknown or missing:
            raise AgentError("; ".join(
                f"{word} argument {', '.join(sorted(names))}"
                for word, names in (("unknown", unknown), ("missing", missing)) if names))
        result = self.tools[name]["call"](self, **args)
        return result if isinstance(result, list) else [{"type": "text", "text": str(result)}]

    def handle(self, message):
        if not isinstance(message, dict) or message.get("jsonrpc") != "2.0":
            return self.error(None, -32600, "not a JSON-RPC 2.0 message")
        if "id" not in message or "method" not in message:
            return None
        ident, method, params = message["id"], message["method"], message.get("params") or {}
        if method == "initialize":
            asked = params.get("protocolVersion")
            return self.ok(ident, {
                "protocolVersion": asked if asked in VERSIONS else VERSIONS[-1],
                "capabilities": {"tools": {"listChanged": False}},
                "serverInfo": {"name": "tuna-agent", "version": "1"}, "instructions": INSTRUCTIONS})
        if method == "ping":
            return self.ok(ident, {})
        if method == "tools/list":
            return self.ok(ident, {"tools": [{k: v for k, v in t.items() if k != "call"}
                                             for t in TOOLS]})
        if method != "tools/call":
            return self.error(ident, -32601, f"method {method} not found")
        if params.get("name") not in self.tools:
            return self.error(ident, -32602, f"unknown tool {params.get('name')}")
        try:
            content, failed = self.call(params["name"], params.get("arguments") or {}), False
        except (AgentError, TypeError, ValueError, KeyError) as error:
            content, failed = [{"type": "text", "text": str(error)}], True
        return self.ok(ident, {"content": content, "isError": failed})

    @staticmethod
    def ok(ident, result):
        return {"jsonrpc": "2.0", "id": ident, "result": result}

    @staticmethod
    def error(ident, code, text):
        return {"jsonrpc": "2.0", "id": ident, "error": {"code": code, "message": text}}


def main(name):
    server = Server(name)
    for line in sys.stdin:
        if not line.strip():
            continue
        try:
            reply = server.handle(json.loads(line))
        except ValueError:
            reply = Server.error(None, -32700, "parse error")
        if reply is not None:
            print(json.dumps(reply, ensure_ascii=False), flush=True)
    return 0
