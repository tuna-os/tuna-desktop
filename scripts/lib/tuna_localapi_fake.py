"""A fake tailscaled LocalAPI on a Unix socket, in-process, for Python tests.

Serves what the Nautilus plugin (share/nautilus-python/extensions/
tuna-tailscale.py) uses, with tailscaled's request shapes
(ipn/localapi/localapi_drive.go serveShares, feature/taildrop/localapi.go
serveFilePut):

- GET /localapi/v0/status: {"BackendState": ..., "Self": {"CapMap": ...}}
- GET /localapi/v0/file-targets: [{"Node": {...}, "PeerAPIURL": ...}];
  500 without the file-sharing capability, as tailscaled answers
- PUT /localapi/v0/file-put/<StableID>/<escaped name>: stores the body
- GET/PUT/DELETE /localapi/v0/drive/shares: GET a list or null; PUT a
  {"name", "path"} JSON body (201); DELETE the raw name as the body (204,
  404 when unknown); 403 without drive:share

Every request is recorded in `requests` as (method, path, headers, body).
`hang = True` accepts connections and never answers.

The shell extension's own stand-in is scripts/lib/tuna-tailscale-mock.py
(a subprocess the nested proof runs); this one is for unittest.
"""

import http.server
import json
import os
import socketserver
import threading
import time
import urllib.parse

CAP_DRIVE_SHARE = "drive:share"
CAP_FILE_SHARING = "https://tailscale.com/cap/file-sharing"


def node(stable_id, name, online=True, os_name="linux"):
    """A file-targets entry the way tailscaled 1.106 writes one."""
    return {
        "Node": {
            "ID": abs(hash(stable_id)) % 10**12,
            "StableID": stable_id,
            "Name": f"{name}.example-tailnet.ts.net.",
            "ComputedName": name,
            "Online": online,
            "Hostinfo": {"Hostname": name, "OS": os_name},
        },
        "PeerAPIURL": "http://100.64.0.2:12345",
    }


class _Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True
    block_on_close = False


class FakeLocalAPI:
    def __init__(self, path):
        self.path = path
        self.backend_state = "Running"
        self.caps = {CAP_DRIVE_SHARE: None, CAP_FILE_SHARING: None}
        self.targets = []
        self.shares = []
        self.received = {}
        self.requests = []
        self.hang = False
        self.lock = threading.Lock()
        fake = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def address_string(self):
                return "unix"

            def log_message(self, *args):
                pass

            def _serve(self):
                if fake.hang:
                    time.sleep(5)
                    return
                length = int(self.headers.get("Content-Length") or 0)
                body = self.rfile.read(length) if length else b""
                with fake.lock:
                    fake.requests.append((self.command, self.path, dict(self.headers), body))
                    status, reply = fake.answer(self.command, self.path, body)
                data = reply if isinstance(reply, bytes) else json.dumps(reply).encode()
                self.send_response(status)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            do_GET = do_PUT = do_DELETE = do_POST = _serve

        self.server = _Server(path, Handler)
        self.thread = threading.Thread(target=self.server.serve_forever,
                                       kwargs={"poll_interval": 0.05}, daemon=True)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *exc):
        self.server.shutdown()
        self.server.server_close()
        if os.path.exists(self.path):
            os.unlink(self.path)

    def answer(self, method, path, body):
        if method == "GET" and path == "/localapi/v0/status":
            return 200, {"BackendState": self.backend_state,
                         "Self": {"CapMap": {c: v for c, v in self.caps.items()}}}
        if path == "/localapi/v0/file-targets" and method == "GET":
            if CAP_FILE_SHARING not in self.caps:
                return 500, b"file sharing not enabled by Tailscale admin\n"
            return 200, self.targets
        if path.startswith("/localapi/v0/file-put/") and method == "PUT":
            rest = path[len("/localapi/v0/file-put/"):]
            stable_id, sep, name = rest.partition("/")
            if not sep:
                return 400, b"bogus URL\n"
            self.received[(stable_id, urllib.parse.unquote(name))] = body
            return 200, b""
        if path == "/localapi/v0/drive/shares":
            if CAP_DRIVE_SHARE not in self.caps:
                return 403, b"taildrive sharing not enabled\n"
            if method == "GET":
                return 200, self.shares or None
            if method == "PUT":
                share = json.loads(body)
                if not os.path.isdir(share.get("path") or ""):
                    return 400, b"not a directory\n"
                self.shares = [s for s in self.shares if s["name"] != share["name"]]
                self.shares.append({"name": share["name"], "path": share["path"], "who": "user"})
                return 201, b""
            if method == "DELETE":
                name = body.decode()
                if not any(s["name"] == name for s in self.shares):
                    return 404, b"share not found\n"
                self.shares = [s for s in self.shares if s["name"] != name]
                return 204, b""
        return 404, b"not found\n"
