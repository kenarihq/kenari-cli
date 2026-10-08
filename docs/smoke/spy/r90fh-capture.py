#!/usr/bin/env python3
"""A native upstream stand-in for the R93 smokes (stdlib only).

    r90fh-capture.py --port N --log FILE

Appends one JSON line per request to FILE (method, path, headers, as received). It answers
`GET .../api-key` with 200 (Grok Build probes its key there before it will start) and
everything else with 500, so the harness gives up quickly. Prints `listening on 127.0.0.1:<port>` once ready.
"""
import argparse
import http.server
import json


class Handler(http.server.BaseHTTPRequestHandler):
    def handle_any(self):
        length = int(self.headers.get("content-length") or 0)
        self.rfile.read(length)
        record = {"method": self.command, "path": self.path,
                  "headers": {k.lower(): v for k, v in self.headers.items()}}
        with open(self.server.log, "a") as f:
            f.write(json.dumps(record) + "\n")
        ok = self.command == "GET" and self.path.split("?")[0].endswith("/api-key")
        self.send_response(200 if ok else 500)
        self.send_header("content-length", "2")
        self.end_headers()
        self.wfile.write(b"{}")

    do_GET = do_POST = do_PUT = do_DELETE = handle_any

    def log_message(self, *args):
        pass


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=0)
    ap.add_argument("--log", required=True)
    args = ap.parse_args()
    server = http.server.ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    server.log = args.log
    print(f"listening on 127.0.0.1:{server.server_address[1]}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
