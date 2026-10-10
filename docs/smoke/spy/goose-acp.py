"""A minimal ACP client for `goose acp` (stdio, one JSON-RPC message per line), smoke helper.

    goose-acp.py <goose binary> <method> '<json params>' [<method> '<json params>' ...]

Starts `goose acp` in the caller's environment, sends `initialize`, then each request in turn,
and prints the result (or error) of each on one line. Used to make the real Goose do what its
desktop app asks of it (docs/smoke/goose-desktop.md): the app is only a client of these methods.
"""
import json
import subprocess
import sys


def main():
    goose, rest = sys.argv[1], sys.argv[2:]
    proc = subprocess.Popen([goose, "acp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            stderr=subprocess.DEVNULL, text=True)
    n = 0

    def call(method, params):
        nonlocal n
        n += 1
        proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": n, "method": method, "params": params}) + "\n")
        proc.stdin.flush()
        while True:
            line = proc.stdout.readline()
            if not line:
                return {"error": "goose exited"}
            msg = json.loads(line)
            if msg.get("id") == n and ("result" in msg or "error" in msg):
                return msg

    try:
        call("initialize", {"protocolVersion": 1, "clientCapabilities": {}})
        for i in range(0, len(rest), 2):
            reply = call(rest[i], json.loads(rest[i + 1]))
            print(rest[i], "->", json.dumps(reply.get("result", reply.get("error"))))
    finally:
        proc.kill()


main()
