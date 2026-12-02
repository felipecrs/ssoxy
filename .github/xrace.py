"""Temporary probe: does a windowed Chrome lose its X connection when another X client leaves?

A churn thread connects a bare X client and drops it, over and over, as a headless Chrome's GPU
process does when it quits. Meanwhile windowed Chromes start one after another; each one that dies
with "Missing X server" counts as a failure.
"""

import os
import random
import shutil
import struct
import socket
import subprocess
import sys
import tempfile
import threading
import time

ROUNDS = int(os.environ.get("ROUNDS", "30"))
display = os.environ["DISPLAY"].lstrip(":").split(".")[0]
path = f"/tmp/.X11-unix/X{display}"


def cookie():
    data, i = open(os.environ["XAUTHORITY"], "rb").read(), 0
    while i < len(data):
        i += 2  # family
        fields = []
        for _ in range(4):
            (n,) = struct.unpack(">H", data[i : i + 2])
            fields.append(data[i + 2 : i + 2 + n])
            i += 2 + n
        if fields[1].decode() == display:
            return fields[2], fields[3]
    sys.exit("no cookie for the display")


name, value = cookie()
pad = lambda b: b + b"\0" * (-len(b) % 4)
setup = struct.pack("<cxHHHHxx", b"l", 11, 0, len(name), len(value)) + pad(name) + pad(value)
stop = threading.Event()
churned = [0]


def churn():
    while not stop.is_set():
        s = socket.socket(socket.AF_UNIX)
        try:
            s.connect(path)
            s.sendall(setup)
            s.recv(8)
            churned[0] += 1
        except OSError:
            pass
        s.close()
        time.sleep(random.uniform(0, 0.03))


threading.Thread(target=churn, daemon=True).start()
exe = shutil.which("google-chrome")
failed = 0
for n in range(ROUNDS):
    d = tempfile.mkdtemp()
    p = subprocess.Popen(
        [exe, f"--user-data-dir={d}", "--no-first-run", "--no-default-browser-check", "--no-startup-window"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    # With no window to show, a Chrome that reached the X server exits 0 on its own.
    try:
        err = p.communicate(timeout=10)[1].decode(errors="replace")
    except subprocess.TimeoutExpired:
        p.kill()
        err = p.communicate()[1].decode(errors="replace")
    line = next((l for l in err.splitlines() if "Missing X server" in l), None)
    if line:
        failed += 1
        print(f"round {n}: exited {p.returncode}: {line}", flush=True)
stop.set()
print(f"RESULT {sys.argv[1:]}: {failed} of {ROUNDS} windowed starts lost the X server ({churned[0]} churn clients)")
