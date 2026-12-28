"""A throttling HTTP proxy for a session's apps: `python3 proxy.py PORT_FILE --latency MS --rate KBPS --drop`.

Handles CONNECT (HTTPS) and plain requests. --drop closes every connection at once.
"""
import argparse
import asyncio
import re
from pathlib import Path

ARGS = None


async def pipe(reader, writer):
    try:
        while data := await reader.read(4096):
            await asyncio.sleep(ARGS.latency / 1000)
            if ARGS.rate:
                await asyncio.sleep(len(data) / (ARGS.rate * 1024))
            writer.write(data)
            await writer.drain()
    except (ConnectionError, asyncio.CancelledError):
        pass
    finally:
        writer.close()


async def handle(reader, writer):
    if ARGS.drop:
        writer.close()
        return
    head = await reader.readuntil(b"\r\n\r\n")
    await asyncio.sleep(ARGS.latency / 1000)
    first = head.split(b"\r\n", 1)[0].decode(errors="replace")
    method, target, _ = first.split(" ", 2)
    if method == "CONNECT":
        host, _, port = target.rpartition(":")
        pending = b""
    else:
        found = re.match(r"https?://([^/:]+)(?::(\d+))?", target)
        if not found:
            writer.close()
            return
        host, port = found[1], found[2] or "80"
        pending = head
    try:
        upstream_reader, upstream_writer = await asyncio.open_connection(host, int(port))
    except OSError:
        writer.write(b"HTTP/1.1 502 Bad Gateway\r\n\r\n")
        writer.close()
        return
    if method == "CONNECT":
        writer.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
    else:
        upstream_writer.write(pending)
    await asyncio.gather(pipe(reader, upstream_writer), pipe(upstream_reader, writer))


async def main():
    server = await asyncio.start_server(handle, "127.0.0.1", 0)
    Path(ARGS.port_file).write_text(str(server.sockets[0].getsockname()[1]))
    await server.serve_forever()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("port_file")
    parser.add_argument("--latency", type=float, default=0, help="ms added to every chunk")
    parser.add_argument("--rate", type=float, default=0, help="KiB/s per direction, 0 for unlimited")
    parser.add_argument("--drop", action="store_true")
    ARGS = parser.parse_args()
    asyncio.run(main())
