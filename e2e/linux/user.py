#!/usr/bin/env python3
"""Stand in for the user at the desktop, in the Linux e2e container only. See docs/e2e-tests.md.

It does what a person does at the desktop before and during a read, and nothing else:

- On GNOME, a new session opens in the Activities overview, whose search box has the keyboard. A
  user leaves it before working; this presses Escape through Mutter's own remote-desktop interface.
- The screen methods ask the RemoteDesktop portal for keyboard control, and the desktop shows its
  own dialog for that. A user allows it; this does the same through the dialog's accessibility
  tree, the way a screen reader user would, and logs every dialog it answers, so a test can tell
  whether a run was asked at all (a restored session is not).
"""
import os
import sys
import time

import dbus
import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402

# The button that grants control, by desktop: GNOME's portal dialog says "Share", KDE's "Approve".
ALLOW = {"Share", "Allow", "Approve"}
# Switches a user turns on first: GNOME offers keyboard control only once this one is on.
SWITCHES = {"Allow Remote Interaction"}
# Dialogs come from the portal backend's process: xdg-desktop-portal-gnome, xdg-desktop-portal-kde.
OWNERS = ("xdg-desktop-portal",)


def leave_overview():
    """Press Escape once, on GNOME only, to leave the overview a new session starts in."""
    if "GNOME" not in os.environ.get("XDG_CURRENT_DESKTOP", ""):
        return
    bus = dbus.SessionBus()
    rd = dbus.Interface(bus.get_object("org.gnome.Mutter.RemoteDesktop", "/org/gnome/Mutter/RemoteDesktop"),
                        "org.gnome.Mutter.RemoteDesktop")
    path = rd.CreateSession()
    session = dbus.Interface(bus.get_object("org.gnome.Mutter.RemoteDesktop", path),
                             "org.gnome.Mutter.RemoteDesktop.Session")
    session.Start()
    escape = dbus.UInt32(0xFF1B)
    session.NotifyKeyboardKeysym(escape, True)
    session.NotifyKeyboardKeysym(escape, False)
    session.Stop()


def walk(node, depth=0):
    yield node
    if depth > 30:
        return
    try:
        count = node.get_child_count()
    except Exception:
        return
    for i in range(count):
        try:
            child = node.get_child_at_index(i)
        except Exception:
            continue
        if child is not None:
            yield from walk(child, depth + 1)


def act(node):
    """Run the node's first action (click, toggle), if it has one and it is enabled."""
    try:
        action = node.get_action_iface()
        return action is not None and action.get_n_actions() > 0 and action.do_action(0)
    except Exception:
        return False


def answer_once(log):
    desktop = Atspi.get_desktop(0)
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        try:
            name = app.get_name() or ""
        except Exception:
            continue
        if not any(owner in name for owner in OWNERS):
            continue
        for node in walk(app):
            try:
                role, label = node.get_role_name(), (node.get_name() or "").replace("&", "").replace("_", "")
                states = node.get_state_set()
                showing = states.contains(Atspi.StateType.SHOWING)
            except Exception:
                continue
            # GNOME's dialog keeps its button disabled until "Allow Remote Interaction" is on.
            if role == "switch" and label in SWITCHES and showing and not states.contains(Atspi.StateType.CHECKED):
                if act(node):
                    print(f"{time.strftime('%H:%M:%S')} switched on: {name} {label!r}", file=log, flush=True)
                continue
            if role in ("push button", "button") and label in ALLOW and showing and act(node):
                print(f"{time.strftime('%H:%M:%S')} allowed: {name} {label!r}", file=log, flush=True)
                return True
    return False


def main():
    log = open(sys.argv[1], "a") if len(sys.argv) > 1 else sys.stdout
    leave_overview()
    while True:
        try:
            if answer_once(log):
                time.sleep(2)  # let the dialog close before looking again
        except Exception as error:  # the bus can hiccup while apps come and go; keep watching
            print(f"user helper: {error}", file=sys.stderr, flush=True)
        time.sleep(0.5)


if __name__ == "__main__":
    main()
