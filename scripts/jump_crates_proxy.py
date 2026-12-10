#!/usr/bin/env python3
"""Small loopback crates.io sparse-index/download proxy for an SSH port forward."""
from __future__ import annotations

import json
import sys
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote


class Handler(BaseHTTPRequestHandler):
    server_version = "zero-serial-crates-proxy/1.0"

    def do_GET(self) -> None:
        try:
            upstream = self.upstream_url()
            if upstream is None:
                self.send_error(404)
                return
            if self.path == "/index/config.json":
                payload = json.dumps(
                    {
                        "dl": "http://127.0.0.1:18991/dl/{crate}/{version}/download",
                        "api": "https://crates.io",
                    }
                ).encode("utf-8")
                self.write_payload(payload, "application/json")
                return
            request = urllib.request.Request(
                upstream,
                headers={"User-Agent": "zero-serial-crates-proxy/1.0"},
            )
            with urllib.request.urlopen(request, timeout=120) as response:
                payload = response.read()
                content_type = response.headers.get_content_type()
            self.write_payload(payload, content_type)
        except Exception as error:  # pragma: no cover - operational proxy path
            self.send_error(502, str(error))

    def do_HEAD(self) -> None:
        self.do_GET()

    def upstream_url(self) -> str | None:
        path = unquote(self.path.split("?", 1)[0])
        if path.startswith("/index/"):
            return "https://index.crates.io/" + path[len("/index/") :]
        parts = path.strip("/").split("/")
        if len(parts) == 4 and parts[0] == "dl" and parts[3] == "download":
            crate = parts[1]
            version = parts[2]
            return f"https://static.crates.io/crates/{crate}/{crate}-{version}.crate"
        return None

    def write_payload(self, payload: bytes, content_type: str) -> None:
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, format: str, *args: object) -> None:
        print(format % args, flush=True)


if __name__ == "__main__":
    host = sys.argv[1] if len(sys.argv) > 1 else "127.0.0.1"
    port = int(sys.argv[2]) if len(sys.argv) > 2 else 18991
    server = ThreadingHTTPServer((host, port), Handler)
    print(f"crates proxy listening on {host}:{port}", flush=True)
    server.serve_forever()
