#!/usr/bin/env python3
"""A stand-in for tailscaled's LocalAPI on a Unix socket.

Serves what Tuna's Tailscale extension reads (docs/extension-ports.md,
"Tailscale"): GET /localapi/v0/status and /localapi/v0/prefs answer the
current contents of DIR/status.json and DIR/prefs.json, read on every
request, so a test changes the daemon's state by rewriting those files.
GET /localapi/v0/suggest-exit-node is 404 (none, as tailscaled before
1.66). PATCH /localapi/v0/prefs merges the body's preferences (without
their `…Set` keys) into DIR/prefs.json, as tailscaled does, and appends
the body to DIR/patches.log. Every request line is logged to
DIR/requests.log.

Taildrive (#1907): GET /localapi/v0/drive/shares answers
DIR/shares.json (`null` when missing); PUT stores the body's share there
and DELETE (body: the bare name) removes it.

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


class Handler(socketserver.StreamRequestHandler):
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
        status, reply = 404, ""
        if method == "GET" and path == "/localapi/v0/status":
            status, reply = 200, read("status.json")
        elif method == "GET" and path == "/localapi/v0/prefs":
            status, reply = 200, read("prefs.json")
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
        self.reply(status, reply.encode("utf-8"))

    def reply(self, status, data):
        reasons = {200: "OK", 201: "Created", 204: "No Content"}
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
