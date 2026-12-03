"""Temporary probe, removed before merge: a registry proxy on :5000 in front of the registry on
127.0.0.1:5001. It answers every request but the /v2/ ping with GHCR's 429 for 25 seconds from the first one,
and logs every request."""

import http.server
import ssl
import sys
import time
import urllib.error
import urllib.request

UPSTREAM = "http://127.0.0.1:5001"
THROTTLE_SECONDS = 25
first = None
BODY_429 = '{"errors":[{"code":"TOOMANYREQUESTS","message":"retry-after: 278.174µs, allowed: 44000/minute"}]}'.encode()


class Proxy(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        self.forward()

    def do_HEAD(self):
        self.forward()

    def forward(self):
        global first
        stamp = time.strftime("%H:%M:%S")
        if self.path != "/v2/":
            first = first or time.monotonic()
        if self.path != "/v2/" and time.monotonic() - first < THROTTLE_SECONDS:
            print(f"{stamp} {self.command} {self.path} -> 429 (forced)", flush=True)
            self.reply(429, {"Content-Type": "application/json"}, BODY_429, len(BODY_429))
            return
        headers = {k: v for k, v in self.headers.items() if k.lower() != "host"}
        request = urllib.request.Request(UPSTREAM + self.path, method=self.command, headers=headers)
        try:
            response = urllib.request.urlopen(request)
        except urllib.error.HTTPError as error:
            response = error
        body = response.read()
        print(f"{stamp} {self.command} {self.path} -> {response.status}", flush=True)
        kept = {
            k: v
            for k, v in response.headers.items()
            if k.lower() not in ("connection", "transfer-encoding", "content-length")
        }
        length = int(response.headers.get("Content-Length", len(body)))
        self.reply(response.status, kept, body, length if self.command == "HEAD" else len(body))

    def reply(self, status, headers, body, length):
        self.send_response(status)
        for k, v in headers.items():
            self.send_header(k, v)
        self.send_header("Content-Length", str(length))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def log_message(self, *args):
        pass


server = http.server.ThreadingHTTPServer(("", 5000), Proxy)
tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
tls.load_cert_chain(sys.argv[1], sys.argv[2])
server.socket = tls.wrap_socket(server.socket, server_side=True)
server.serve_forever()
