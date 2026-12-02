"""Temporary probe: how long a fresh runner's Chrome takes to come up, cold then warm.

Each round starts PARALLEL headless Chromes at once, as the browser tests do, and times, from spawn:
DevToolsActivePort written, WebSocket handshake answered, and the login cookies readable through
Storage.getCookies (polled like the tests' wait_for_login), plus the slowest single call.
"""

import base64
import http.server
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

PARALLEL = int(os.environ.get("PROBE_PARALLEL", "3"))
LIMIT = 120
LOGS = os.environ.get("PROBE_LOGS", tempfile.mkdtemp())


def chrome():
    if sys.platform == "win32":
        for base in ("ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"):
            p = os.path.join(os.environ.get(base, ""), "Google", "Chrome", "Application", "chrome.exe")
            if os.path.exists(p):
                return p
    return shutil.which("google-chrome") or shutil.which("google-chrome-stable")


class Upstream(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Set-Cookie", "sid=s; Path=/")
        self.send_header("Set-Cookie", "keep=k; Path=/; Max-Age=3600")
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(b"<p>logged in</p>")

    def log_message(self, *a):
        pass


def ws_connect(port, path):
    s = socket.create_connection(("127.0.0.1", port), timeout=LIMIT)
    key = base64.b64encode(os.urandom(16)).decode()
    s.sendall(
        f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n"
        f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n".encode()
    )
    buf = b""
    while b"\r\n\r\n" not in buf:
        d = s.recv(4096)
        if not d:
            raise EOFError("handshake")
        buf += d
    head, rest = buf.split(b"\r\n\r\n", 1)
    if not head.startswith(b"HTTP/1.1 101"):
        raise RuntimeError(head[:80])
    return s, rest


def ws_send(s, text):
    data, mask = text.encode(), os.urandom(4)
    n = len(data)
    hdr = bytes([0x81, 0x80 | n]) if n < 126 else bytes([0x81, 0x80 | 126]) + struct.pack(">H", n)
    s.sendall(hdr + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))


def ws_recv(s, rest):
    def need(k):
        nonlocal rest
        while len(rest) < k:
            d = s.recv(65536)
            if not d:
                raise EOFError("frame")
            rest += d

    need(2)
    n, off = rest[1] & 0x7F, 2
    if n == 126:
        need(4)
        n, off = struct.unpack(">H", rest[2:4])[0], 4
    elif n == 127:
        need(10)
        n, off = struct.unpack(">Q", rest[2:10])[0], 10
    need(off + n)
    return rest[off : off + n].decode("utf-8", "replace"), rest[off + n :]


def one(exe, url, label, results, extra=()):
    d = tempfile.mkdtemp()
    log = open(os.path.join(LOGS, f"{label}.log"), "wb")
    args = [exe, f"--user-data-dir={d}", "--remote-debugging-port=0", "--no-first-run"]
    args += ["--no-default-browser-check", "--enable-logging=stderr", *extra, url]
    t0 = time.monotonic()
    p = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=log)
    r = {"label": label, "pid": p.pid}
    el = lambda: round(time.monotonic() - t0, 2)
    try:
        port_file = os.path.join(d, "DevToolsActivePort")
        while True:
            try:
                lines = open(port_file).read().splitlines()
                if len(lines) >= 2 and lines[0].isdigit():
                    break
            except OSError:
                pass
            if p.poll() is not None:
                raise RuntimeError(f"exited {p.returncode}")
            if el() > LIMIT:
                raise TimeoutError("DevToolsActivePort")
            time.sleep(0.05)
        r["file"] = el()
        s, rest = ws_connect(int(lines[0]), lines[1])
        r["ws"] = el()
        i, r["slowest_call"] = 0, 0
        while True:
            i += 1
            ws_send(s, json.dumps({"id": i, "method": "Storage.getCookies"}))
            ts = time.monotonic()
            while True:
                msg, rest = ws_recv(s, rest)
                m = json.loads(msg)
                if m.get("id") == i:
                    break
            r["slowest_call"] = max(r["slowest_call"], round(time.monotonic() - ts, 2))
            if {"sid", "keep"} <= {c["name"] for c in m["result"]["cookies"]}:
                break
            if el() > LIMIT:
                raise TimeoutError("cookies")
            time.sleep(0.2)
        r["cookies"] = el()
        if sys.platform.startswith("linux"):
            r["x11_sockets"] = x11_clients()
    except Exception as e:
        r["error"] = f"{e!r} at {el()}s"
    finally:
        p.kill()
        p.wait()
        log.close()
    results.append(r)


def x11_clients():
    """Process names holding a connection to the X server, from ss's socket table."""
    out = subprocess.run(["ss", "-xpH"], capture_output=True, text=True).stdout.splitlines()
    rows = [l.split() for l in out]
    # u_str ESTAB 0 0 <local> <inode> <peer> <peer inode> users:(("name",pid=..))
    peers = {r[7] for r in rows if len(r) > 7 and "X11-unix" in r[4]}
    return sorted({r[8].split('"')[1] for r in rows if len(r) > 8 and r[5] in peers and '"' in r[8]})


def round_(exe, url, name, extra=()):
    results, threads = [], []
    for k in range(PARALLEL):
        t = threading.Thread(target=one, args=(exe, url, f"{name}-{k}", results, extra))
        t.start()
        threads.append(t)
    for t in threads:
        t.join()
    for r in sorted(results, key=lambda r: r["label"]):
        print(json.dumps(r), flush=True)
    return results


def main():
    exe = chrome()
    print("chrome:", exe, subprocess.run([exe, "--version"], capture_output=True, text=True).stdout.strip() if sys.platform != "win32" else "")
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{srv.server_address[1]}/login"
    all_ = round_(exe, url, "cold", ["--headless"])
    all_ += round_(exe, url, "warm", ["--headless"])
    if sys.platform.startswith("linux"):
        # The dedicated method's windowed launch, for comparison: an X client by design.
        all_ += round_(exe, url, "windowed", [])
    for r in all_:
        if "error" in r or r.get("cookies", 0) > 5:
            print(f"--- {r['label']} stderr ---")
            with open(os.path.join(LOGS, f"{r['label']}.log"), errors="replace") as f:
                print("".join(f.readlines()[:60]))
    sys.exit(1 if any("error" in r for r in all_) else 0)


main()
