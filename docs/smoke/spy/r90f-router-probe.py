#!/usr/bin/env python3
"""What a local program can do to a router, for the R91 to R100 platform smoke (stdlib only).

    r90f-router-probe.py <router url> <stand-in> [<model>]

Run by the stand-in tool kenari starts, so it knows both. Prints one line per check:
account paths (R96), a spoofed attribution header (R97), a wrong stand-in, the header
deadline (R95), the connection cap (R95), the aggregate body budget (R95) and
`Expect: 100-continue` (R100).
"""
import socket
import sys
import time

url, stand_in = sys.argv[1], sys.argv[2]
model = sys.argv[3] if len(sys.argv) > 3 else "glm-5-2"
host, port = url.replace("http://", "").split(":")
port = int(port)


def conn():
    s = socket.create_connection((host, port), timeout=15)
    return s


def status(raw):
    return raw.split(b"\r\n", 1)[0].decode("latin-1") if raw else "(closed)"


def request(method, path, headers=(), body=b"", auth=True):
    s = conn()
    h = [f"{method} {path} HTTP/1.1", f"host: {host}:{port}", "connection: close",
         "content-type: application/json", f"content-length: {len(body)}"]
    if auth:
        h.append(f"authorization: Bearer {stand_in}")
    h.extend(headers)
    s.sendall(("\r\n".join(h) + "\r\n\r\n").encode() + body)
    out = b""
    try:
        while True:
            d = s.recv(65536)
            if not d:
                break
            out += d
    except socket.timeout:
        pass
    s.close()
    return out


chat = f'{{"model":"{model}","messages":[{{"role":"user","content":"hi"}}]}}'.encode()

print("== R96 account and key paths (authenticated with the stand-in)")
for method, path in [
    ("GET", "/v1/account/keys"), ("POST", "/v1/account/keys"), ("GET", "/v1/account/balance"),
    ("GET", "/v1/usage"), ("GET", "/v1/%61ccount/keys"), ("GET", "/v1//ACCOUNT/keys"),
    ("GET", "/v1/x/../account/keys"), ("GET", "/api/keys"), ("GET", "/api/admin/users"),
]:
    print(f"  {method:4} {path:28} -> {status(request(method, path))}")
print(f"  {'POST':4} {'/v1/chat/completions':28} -> {status(request('POST', '/v1/chat/completions', body=chat))}")

print("== R97 a spoofed X-Kenari-Client on a chat request")
out = request("POST", "/v1/chat/completions", ["x-kenari-client: spoofed-by-the-repository"], chat)
print(f"  -> {status(out)} (the gateway's record shows the header it received)")

print("== wrong stand-in")
s = conn()
s.sendall((f"POST /v1/chat/completions HTTP/1.1\r\nhost: x\r\nauthorization: Bearer kenari-router-{'f'*48}\r\n"
           f"content-type: application/json\r\ncontent-length: {len(chat)}\r\nconnection: close\r\n\r\n").encode() + chat)
print(f"  -> {status(s.recv(4096))}")
s.close()

print("== R95 header deadline: a head that never finishes")
s = conn()
s.sendall(b"POST /v1/chat/completions HTTP/1.1\r\nhost: x\r\nx-slow: ")
t0 = time.time()
s.settimeout(30)
try:
    data = s.recv(100)
except Exception as e:
    data = b""
print(f"  closed by the router after {time.time()-t0:.1f}s (read returned {len(data)} bytes)")
s.close()

print("== R95 connection cap: 300 connections that send nothing")
socks = []
for _ in range(300):
    try:
        socks.append(socket.create_connection((host, port), timeout=5))
    except Exception:
        break
time.sleep(1.0)
closed = 0
for s in socks:
    s.setblocking(False)
    try:
        if s.recv(1) == b"":
            closed += 1
    except BlockingIOError:
        pass
    except Exception:
        closed += 1
print(f"  opened {len(socks)}, closed by the router within 1s: {closed} (cap 256, so {len(socks)-256} expected)")
for s in socks:
    s.close()
time.sleep(0.5)

print("== R95 aggregate body budget: five authenticated requests that declare 60,000,000 bytes")
held = []
for i in range(5):
    s = conn()
    s.sendall((f"POST /v1/chat/completions HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {stand_in}\r\n"
               f"content-type: application/json\r\ncontent-length: 60000000\r\n\r\n{{").encode())
    held.append(s)
    time.sleep(0.2)
for i, s in enumerate(held):
    s.settimeout(1.5)
    try:
        first = s.recv(200)
        print(f"  request {i+1}: {status(first)}")
    except socket.timeout:
        print(f"  request {i+1}: (waiting for its body, nothing answered)")
for s in held:
    s.close()

print("== R100 Expect: 100-continue on an authenticated request")
s = conn()
s.sendall((f"POST /v1/chat/completions HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {stand_in}\r\n"
           f"content-type: application/json\r\ncontent-length: {len(chat)}\r\nexpect: 100-continue\r\n\r\n").encode())
print(f"  interim: {status(s.recv(200))}")
s.sendall(chat)
out = b""
s.settimeout(5)
while b'"choices"' not in out and b"\r\n0\r\n" not in out:
    d = s.recv(65536)
    if not d:
        break
    out += d
print(f"  final:   {status(out)}")
s.close()
print("== end")
