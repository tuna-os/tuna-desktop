#!/usr/bin/env python3
"""A stand-in for tailscaled's LocalAPI on a Unix socket.

Serves what Tuna's Tailscale extension reads (docs/extension-ports.md,
"Tailscale"): GET /localapi/v0/status and /localapi/v0/prefs answer the
current contents of DIR/status.json and DIR/prefs.json, read on every
request, so a test changes the daemon's state by rewriting those files.
GET /localapi/v0/profiles/ answers DIR/profiles.json and
…/profiles/current the one DIR/profile names (404 without them); POST
…/profiles/<id> writes that id to DIR/profile.
GET /localapi/v0/suggest-exit-node is 404 (none, as tailscaled before
1.66). PATCH /localapi/v0/prefs merges the body's preferences (without
their `…Set` keys) into DIR/prefs.json, as tailscaled does, and appends
the body to DIR/patches.log. Every request line is logged to
DIR/requests.log.

Taildrive (#1907): GET /localapi/v0/drive/shares answers
DIR/shares.json (`null` when missing); PUT stores the body's share there
and DELETE (body: the bare name) removes it.

Taildrop's inbox is the directory DIR/inbox: GET /localapi/v0/files/
lists its files as [{"Name", "Size"}], GET /localapi/v0/files/<name>
sends one (chunked, as tailscaled streams it) and DELETE removes it.
Names arrive percent-encoded.

GET /localapi/v0/watch-ipn-bus stays open, as tailscaled's IPN bus, and
sends a notification line each time the state above changes. A mask with a
bit tailscaled 1.104 dropped (1<<3, 1<<8) is answered 400.

Usage: tuna-tailscale-mock.py SOCKET DIR
"""

import json
import os
import socketserver
import sys
import time
import urllib.parse

SOCKET, DIR = sys.argv[1], sys.argv[2]


def read(name):
    with open(os.path.join(DIR, name), encoding="utf-8") as f:
        return f.read()


def shares():
    try:
        return json.loads(read("shares.json")) or []
    except FileNotFoundError:
        return []


def write_shares(value):
    with open(os.path.join(DIR, "shares.json"), "w", encoding="utf-8") as f:
        json.dump(value or None, f)


def state():
    """What the bus watches: each state file, and the inbox's listing."""
    seen = []
    for name in ("status.json", "prefs.json", "profiles.json", "profile", "shares.json", "inbox"):
        try:
            stat = os.stat(os.path.join(DIR, name))
        except FileNotFoundError:
            continue
        seen.append((name, stat.st_ino, stat.st_mtime_ns, stat.st_size))
    return seen


class Handler(socketserver.StreamRequestHandler):
    def watch(self):
        seen = state()
        line = b'{"Version": "mock"}\n'
        try:
            self.wfile.write(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                             b"Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
            while True:
                if line:
                    self.wfile.write(f"{len(line):x}\r\n".encode("latin-1") + line + b"\r\n")
                    self.wfile.flush()
                time.sleep(0.25)
                now = state()
                line = b'{"Prefs": {}, "FilesWaiting": {}}\n' if now != seen else b""
                seen = now
        except (BrokenPipeError, ConnectionResetError):
            pass


    def handle(self):
        line = self.rfile.readline().decode("latin-1")
        parts = line.split()
        if len(parts) < 2:
            return
        method, path = parts[0], parts[1]
        length = 0
        while True:
            header = self.rfile.readline().decode("latin-1").strip()
            if not header:
                break
            name, _, value = header.partition(":")
            if name.strip().lower() == "content-length":
                length = int(value.strip() or 0)
        body = self.rfile.read(length) if length else b""
        with open(os.path.join(DIR, "requests.log"), "a", encoding="utf-8") as f:
            f.write(f"{time.monotonic():.1f} {method} {path}\n")
        route, _, query = path.partition("?")
        if method == "GET" and route == "/localapi/v0/watch-ipn-bus":
            mask = int(urllib.parse.parse_qs(query).get("mask", ["0"])[0])
            # As tailscaled 1.104 and later: these bits are no longer taken.
            if mask & (1 << 8 | 1 << 3):
                self.reply(400, b"unsupported IPN bus subscription bit")
                return
            self.watch()
            return
        status, reply = 404, ""
        if method == "GET" and path == "/localapi/v0/status":
            status, reply = 200, read("status.json")
        elif method == "GET" and path == "/localapi/v0/prefs":
            status, reply = 200, read("prefs.json")
        elif method == "GET" and path in ("/localapi/v0/profiles/", "/localapi/v0/profiles/current"):
            try:
                profiles = json.loads(read("profiles.json"))
                current = read("profile").strip()
                if not path.endswith("current"):
                    status, reply = 200, json.dumps(profiles)
                else:
                    status, reply = 200, json.dumps(next(p for p in profiles if p["ID"] == current))
            except (FileNotFoundError, StopIteration):
                pass
        elif method == "POST" and path.startswith("/localapi/v0/profiles/"):
            with open(os.path.join(DIR, "profile"), "w", encoding="utf-8") as f:
                f.write(path.rsplit("/", 1)[1])
            status = 204
        elif method == "PATCH" and path == "/localapi/v0/prefs":
            patch = json.loads(body or b"{}")
            prefs = json.loads(read("prefs.json"))
            for key, value in patch.items():
                if not key.endswith("Set"):
                    prefs[key] = value
            with open(os.path.join(DIR, "prefs.json"), "w", encoding="utf-8") as f:
                json.dump(prefs, f)
            with open(os.path.join(DIR, "patches.log"), "a", encoding="utf-8") as f:
                f.write(json.dumps(patch, sort_keys=True) + "\n")
            status, reply = 200, json.dumps(prefs)
        elif path == "/localapi/v0/drive/shares":
            if method == "GET":
                status, reply = 200, json.dumps(shares() or None)
            elif method == "PUT":
                share = json.loads(body)
                write_shares([s for s in shares() if s["name"] != share["name"]] + [share])
                status = 201
            elif method == "DELETE":
                name = body.decode("utf-8")
                write_shares([s for s in shares() if s["name"] != name])
                status = 204
        elif path.startswith("/localapi/v0/files/") and method in ("GET", "DELETE"):
            inbox = os.path.join(DIR, "inbox")
            name = urllib.parse.unquote(path[len("/localapi/v0/files/"):])
            if name == "":
                files = sorted(os.listdir(inbox)) if os.path.isdir(inbox) else []
                listing = [{"Name": f, "Size": os.path.getsize(os.path.join(inbox, f))} for f in files]
                status, reply = 200, json.dumps(listing)
            elif "/" in name or name in (".", "..") or not os.path.isfile(os.path.join(inbox, name)):
                pass
            elif method == "DELETE":
                os.unlink(os.path.join(inbox, name))
                status, reply = 200, ""
            else:
                with open(os.path.join(inbox, name), "rb") as f:
                    content = f.read()
                self.wfile.write(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n"
                                 b"Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                for i in range(0, len(content), 4096):
                    piece = content[i:i + 4096]
                    self.wfile.write(f"{len(piece):x}\r\n".encode("latin-1") + piece + b"\r\n")
                self.wfile.write(b"0\r\n\r\n")
                return
        self.reply(status, reply.encode("utf-8"))

    def reply(self, status, data):
        reasons = {200: "OK", 201: "Created", 204: "No Content", 400: "Bad Request"}
        reason = reasons.get(status, "Not Found")
        self.wfile.write(
            f"HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n"
            f"Content-Length: {len(data)}\r\nConnection: close\r\n\r\n".encode("latin-1") + data
        )


class Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True


if os.path.exists(SOCKET):
    os.unlink(SOCKET)
with Server(SOCKET, Handler) as server:
    print("listening", flush=True)
    server.serve_forever()
