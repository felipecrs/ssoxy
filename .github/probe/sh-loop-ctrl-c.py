# PROBE: does /bin/sh drop a Ctrl-C typed while it loops on `sleep 0.1`, with no ssoxy involved?
# Runs the command on a pty of its own (session leader, pty in front), optionally stops it with
# Ctrl-Z and continues it, types Ctrl-C after a random delay, and counts the runs where the shell
# is still alive 3 s later.
import os, pty, random, select, signal, sys, time

def drain(fd, until, want=None):
    buf = b""
    while time.time() < until:
        if select.select([fd], [], [], 0.05)[0]:
            try:
                buf += os.read(fd, 1024)
            except OSError:
                break
            if want and want in buf:
                break
    return buf

def once(cmd, stop):
    # Like ssoxy: a session leader on the pty, and the command in a group of its own in front
    # (a typed Ctrl-Z is discarded for an orphaned group, such as a session leader's own).
    pid, fd = pty.fork()
    if pid == 0:
        c = os.fork()
        if c == 0:
            os.setpgid(0, 0)
            signal.signal(signal.SIGTTOU, signal.SIG_IGN)
            os.tcsetpgrp(0, os.getpid())
            signal.signal(signal.SIGTTOU, signal.SIG_DFL)
            os.write(1, b"PID %d\n" % os.getpid())
            os.execv("/bin/sh", ["sh", "-c", cmd])
        os.waitpid(c, 0)
        os._exit(0)
    out = drain(fd, time.time() + 5, b"READY")
    sh = int(out.split(b"PID ")[1].split()[0])
    if stop:
        time.sleep(random.uniform(0.05, 0.3))
        os.write(fd, b"\x1a")
        time.sleep(0.3)
        os.killpg(sh, signal.SIGCONT)
    time.sleep(random.uniform(0.05, 0.4))
    os.write(fd, b"\x03")
    end = time.time() + 3
    while time.time() < end:
        drain(fd, time.time() + 0.05)
        done, status = os.waitpid(pid, os.WNOHANG)
        if done:
            os.close(fd)
            return True
    os.kill(pid, signal.SIGKILL)
    os.waitpid(pid, 0)
    os.close(fd)
    return False

n = int(sys.argv[1])
for label, cmd in [
    ("plain loop", 'echo READY; while :; do sleep 0.1; done'),
    ("CONT trap loop", 'trap "echo CONTINUED" CONT; echo READY; while :; do sleep 0.1; done'),
    ("INT trap loop", 'trap "exit 130" INT; echo READY; while :; do sleep 0.1; done'),
]:
    for stop in (False, True):
        lost = sum(not once(cmd, stop) for _ in range(n))
        print(f"{label}, {'after a stop and continue' if stop else 'no stop'}: Ctrl-C lost in {lost} of {n}", flush=True)
