#!/usr/bin/env python3
"""A small CONNECT proxy for the R94 smoke (stdlib only).

    r90f-connect-proxy.py --port N --log FILE [--require-auth user:pass]

Listens on 127.0.0.1:N and tunnels `CONNECT host:port`. For each tunnel it appends one JSON
line to FILE when the tunnel closes: the target, whether the first bytes the client sent
through it looked like a TLS ClientHello (0x16 0x03) or like plain HTTP (a method name), and
the byte counts each way. It never writes what went through the tunnel. Anything that is
not CONNECT is answered 405 and logged as `{"refused": METHOD, "target": URL}`. With --require-auth the Proxy-Authorization must be that
user:pass (Basic), else 407. Prints `listening on 127.0.0.1:<port>` once ready.
"""
import argparse
import asyncio
import base64
import json
import time

METHODS = (b"GET ", b"POST", b"PUT ", b"HEAD", b"DELE", b"PATC", b"OPTI")


async def pump(reader, writer, counter, first):
    try:
        while True:
            data = await reader.read(65536)
            if not data:
                break
            if first is not None and not first:
                first.append(data[:4])
            counter[0] += len(data)
            writer.write(data)
            await writer.drain()
    except (ConnectionError, asyncio.CancelledError):
        pass
    finally:
        try:
            writer.close()
        except Exception:
            pass


async def handle(reader, writer, args):
    try:
        head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 10)
    except Exception:
        writer.close()
        return
    lines = head.decode("latin-1").split("\r\n")
    method, _, rest = lines[0].partition(" ")
    target = rest.split(" ")[0]
    headers = {}
    for line in lines[1:]:
        if ":" in line:
            k, _, v = line.partition(":")
            headers[k.strip().lower()] = v.strip()
    if method != "CONNECT":
        # A client that sent a plain proxied request (`POST http://host:port/path`) for a
        # destination it should have reached directly: recorded (method and target only,
        # never a header or a body) so a smoke can say the proxy never saw it.
        with open(args.log, "a") as f:
            f.write(json.dumps({"refused": method, "target": target}) + "\n")
        writer.write(b"HTTP/1.1 405 Method Not Allowed\r\ncontent-length: 0\r\n\r\n")
        await writer.drain()
        writer.close()
        return
    if args.require_auth:
        want = "Basic " + base64.b64encode(args.require_auth.encode()).decode()
        if headers.get("proxy-authorization") != want:
            writer.write(
                b"HTTP/1.1 407 Proxy Authentication Required\r\n"
                b'proxy-authenticate: Basic realm="smoke"\r\ncontent-length: 0\r\n\r\n'
            )
            await writer.drain()
            writer.close()
            return
    host, _, port = target.rpartition(":")
    try:
        up_r, up_w = await asyncio.open_connection(host.strip("[]"), int(port))
    except Exception as e:
        writer.write(b"HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\n\r\n")
        await writer.drain()
        writer.close()
        return
    writer.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
    await writer.drain()
    up, down, first = [0], [0], []
    started = time.time()
    await asyncio.gather(pump(reader, up_w, up, first), pump(up_r, writer, down, None))
    lead = first[0] if first else b""
    kind = "none"
    if lead[:2] == b"\x16\x03":
        kind = "tls"
    elif lead[:4] in METHODS:
        kind = "plain-http"
    elif lead:
        kind = "other"
    with open(args.log, "a") as f:
        f.write(
            json.dumps(
                {
                    "connect": target,
                    "auth": bool(headers.get("proxy-authorization")),
                    "first_bytes": kind,
                    "up": up[0],
                    "down": down[0],
                    "secs": round(time.time() - started, 2),
                }
            )
            + "\n"
        )


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=0)
    ap.add_argument("--log", required=True)
    ap.add_argument("--require-auth")
    args = ap.parse_args()
    server = await asyncio.start_server(
        lambda r, w: handle(r, w, args), "127.0.0.1", args.port
    )
    port = server.sockets[0].getsockname()[1]
    print(f"listening on 127.0.0.1:{port}", flush=True)
    async with server:
        await server.serve_forever()


if __name__ == "__main__":
    asyncio.run(main())
