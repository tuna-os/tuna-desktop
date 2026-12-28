"""Record what an agent did: per action a screenshot and the UI changes, plus a replay page."""
import html
import json
from pathlib import Path

from .errors import AgentError

ACTIVE = "trace.json"


class Trace:
    def __init__(self, session):
        self.session = session
        self.marker = session.dir / ACTIVE

    def folder(self):
        try:
            return Path(json.loads(self.marker.read_text())["path"])
        except (OSError, ValueError):
            return None

    def start(self, desktop, path):
        if self.folder():
            raise AgentError(f"already tracing to {self.folder()}; run trace stop first")
        folder = Path(path).resolve()
        folder.mkdir(parents=True, exist_ok=True)
        self.marker.write_text(json.dumps({"path": str(folder), "steps": 0}))
        self.capture(desktop, "start", 0)
        return f"tracing to {folder}"

    def capture(self, desktop, what, step):
        from .desktop import changes_between, render_screen
        folder = self.folder()
        desktop.screenshot(folder / f"{step:03}.png")
        lines = render_screen(desktop.read_screen())
        earlier = folder / "last.txt"
        before = earlier.read_text().splitlines() if earlier.exists() else []
        earlier.write_text("\n".join(lines))
        changes = changes_between(before, lines) if before else lines
        (folder / f"{step:03}.diff.txt").write_text("\n".join(changes))
        with open(folder / "actions.jsonl", "a") as log:
            log.write(json.dumps({"step": step, "action": what, "screenshot": f"{step:03}.png",
                                  "diff": f"{step:03}.diff.txt"}, ensure_ascii=False) + "\n")

    def record(self, desktop, what):
        folder = self.folder()
        if folder is None:
            return
        state = json.loads(self.marker.read_text())
        state["steps"] += 1
        self.marker.write_text(json.dumps(state))
        self.capture(desktop, what, state["steps"])

    def stop(self):
        folder = self.folder()
        if folder is None:
            raise AgentError("not tracing; start with: trace start PATH")
        steps = [json.loads(line) for line in (folder / "actions.jsonl").read_text().splitlines()]
        rows = "\n".join(
            f"<section><h2>{s['step']}. {html.escape(s['action'])}</h2>"
            f"<img src='{s['screenshot']}' width='640'>"
            f"<pre>{html.escape((folder / s['diff']).read_text())}</pre></section>" for s in steps)
        (folder / "index.html").write_text(
            "<!doctype html><meta charset=utf-8><title>tuna-agent trace</title>"
            "<style>section{margin:1em 0;border-top:1px solid #888}pre{max-height:20em;overflow:auto}"
            f"</style><h1>tuna-agent trace</h1>{rows}")
        (folder / "last.txt").unlink(missing_ok=True)
        self.marker.unlink()
        return f"{len(steps) - 1} actions traced; open {folder / 'index.html'}"
