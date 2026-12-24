#!/usr/bin/env python3
"""Test client for the initial output of xdg-shell version 8. Plain Python 3, speaks the wire
protocol itself.

Run it inside the jff session (WAYLAND_DISPLAY set):

    python3 tools/xdg-initial-output-test.py                  # check everything, a few seconds
    python3 tools/xdg-initial-output-test.py --virtual        # the same, with a virtual monitor
    python3 tools/xdg-initial-output-test.py --list           # the monitors and their names
    python3 tools/xdg-initial-output-test.py --output DP-1    # one window there, until it is closed
    python3 tools/xdg-initial-output-test.py --pointer        # one window where the mouse is
    python3 tools/xdg-initial-output-test.py --pointer --wait 3   # time to move the mouse first

The check opens small windows one after the other and reads from wl_surface.enter which monitor
each one is on, so it needs two monitors to tell anything: `--virtual` adds one while it runs.
It moves the mouse to every monitor for set_initial_output_from_pointer and puts it back. Exits
with 1 when a window opened on the wrong monitor.

A `window-rule` with `open-on-output` that fits every window wins over the app, and fails it.
"""

import argparse
import json
import mmap
import os
import select
import shutil
import socket
import struct
import subprocess
import sys
import time

NAME = "initial-output-test"
DISPLAY, REGISTRY = 1, 2
WL_SHM_XRGB8888 = 1
SET_MAXIMIZED, SET_FULLSCREEN, SET_INITIAL_OUTPUT, FROM_POINTER = 9, 11, 14, 15
SIZE = (420, 260)
# How long a window has to say where it is, and how long it stays after that.
ANSWER, STAY = 3.0, 0.4


def u32(*values):
    return struct.pack("<%dI" % len(values), *values)


def i32(*values):
    return struct.pack("<%di" % len(values), *values)


def string(text):
    raw = text.encode() + b"\0"
    return u32(len(raw)) + raw + b"\0" * (-len(raw) % 4)


def read_string(body, at):
    (length,) = struct.unpack_from("<I", body, at)
    return body[at + 4 : at + 3 + length].decode(), at + 4 + (length + 3 & ~3)


def die(message):
    sys.exit("%s: %s" % (NAME, message))


def jff(*words):
    """What `jff msg` answers, None without a jff that knows it."""
    if not shutil.which("jff"):
        return None
    run = subprocess.run(["jff", "msg", *words], capture_output=True, text=True)
    try:
        reply = json.loads(run.stdout)
    except json.JSONDecodeError:
        return None
    return reply if reply.get("ok") else None


class Client:
    def __init__(self):
        runtime = os.environ.get("XDG_RUNTIME_DIR", "/run/user/%d" % os.getuid())
        path = os.path.join(runtime, os.environ.get("WAYLAND_DISPLAY", "wayland-0"))
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            self.sock.connect(path)
        except OSError as err:
            die("can't connect to %s: %s" % (path, err))
        self.rx = b""
        self.next_id = 3
        self.globals = []
        self.outputs = {}  # wl_output: name
        self.windows = {}  # any object of a window: the window
        self.synced = None

        self.send(DISPLAY, 1, u32(REGISTRY))
        self.roundtrip()
        self.compositor = self.bind("wl_compositor", 4)
        self.shm = self.bind("wl_shm", 1)
        self.wm_base = self.bind("xdg_wm_base", 8)
        seat = self.bind("wl_seat", 1)
        for number, interface, _ in self.globals:
            if interface == "wl_output":
                self.outputs[self.bind(interface, 4, number)] = "?"
        self.pointer = self.new()
        self.send(seat, 0, u32(self.pointer))
        self.roundtrip()

    def new(self):
        self.next_id += 1
        return self.next_id - 1

    def send(self, obj, opcode, payload=b"", fds=()):
        data = u32(obj, 8 + len(payload) << 16 | opcode) + payload
        socket.send_fds(self.sock, [data], fds)

    def bind(self, interface, version, number=None):
        for name, known, offered in self.globals:
            if known == interface and number in (None, name):
                if interface == "xdg_wm_base" and offered < version:
                    die("xdg_wm_base is version %d here, 8 is needed" % offered)
                obj = self.new()
                version = min(version, offered)
                self.send(REGISTRY, 0, u32(name) + string(interface) + u32(version, obj))
                return obj
        die("%s is missing" % interface)

    def pump(self, timeout=None):
        """Handle what comes within `timeout`. False when nothing did."""
        if not select.select([self.sock], [], [], timeout)[0]:
            return False
        chunk = self.sock.recv(65536)
        if not chunk:
            die("the compositor closed the connection")
        self.rx += chunk
        while len(self.rx) >= 8:
            obj, word = struct.unpack_from("<II", self.rx)
            if len(self.rx) < word >> 16:
                break
            body, self.rx = self.rx[8 : word >> 16], self.rx[word >> 16 :]
            self.handle(obj, word & 0xFFFF, body)
        return True

    def handle(self, obj, opcode, body):
        if obj == DISPLAY and opcode == 0:
            die("protocol error: " + read_string(body, 8)[0])
        elif obj == REGISTRY and opcode == 0:
            interface, at = read_string(body, 4)
            number, version = struct.unpack("<I", body[:4]) + struct.unpack_from("<I", body, at)
            self.globals.append((number, interface, version))
        elif obj == self.synced:
            self.synced = None
        elif obj in self.outputs and opcode == 4:
            self.outputs[obj] = read_string(body, 0)[0]
        elif obj in self.windows:
            self.windows[obj].handle(obj, opcode, body)
        elif self.globals and obj == getattr(self, "wm_base", None):
            self.send(obj, 3, body)

    def roundtrip(self):
        self.synced = self.new()
        self.send(DISPLAY, 0, u32(self.synced))
        while self.synced:
            self.pump()

    def output(self, name):
        for obj, known in self.outputs.items():
            if known == name:
                return obj
        die("no monitor %s, there is: %s" % (name, ", ".join(self.outputs.values())))


class Window:
    """A plain window. `asks` are the xdg_toplevel requests before its first commit, `late` the
    ones after it."""

    def __init__(self, client, title, asks=(), late=()):
        self.client = client
        self.on = []
        self.size = SIZE
        self.drawn = None
        self.configured = self.closed = False
        self.surface, self.xdg, self.toplevel = client.new(), client.new(), client.new()
        for obj in (self.surface, self.xdg, self.toplevel):
            client.windows[obj] = self
        client.send(client.compositor, 0, u32(self.surface))
        client.send(client.wm_base, 2, u32(self.xdg, self.surface))
        client.send(self.xdg, 1, u32(self.toplevel))
        client.send(self.toplevel, 2, string(title))
        client.send(self.toplevel, 3, string(NAME))
        for opcode, payload in asks:
            client.send(self.toplevel, opcode, payload)
        client.send(self.surface, 6)
        while not self.configured:
            client.pump()
        for opcode, payload in late:
            client.send(self.toplevel, opcode, payload)
        self.draw()

    def handle(self, obj, opcode, body):
        if obj == self.surface and opcode < 2:
            (output,) = struct.unpack("<I", body)
            name = self.client.outputs.get(output)
            if opcode == 0:
                self.on.append(name)
            elif name in self.on:
                self.on.remove(name)
        elif obj == self.xdg:
            self.client.send(self.xdg, 4, body)
            self.configured = True
            # A container gives it another size than it opened with.
            if self.drawn not in (None, self.size):
                self.draw()
        elif obj == self.toplevel and opcode == 0:
            width, height = struct.unpack_from("<ii", body)
            if width > 0 and height > 0:
                self.size = (width, height)
        elif obj == self.toplevel and opcode == 1:
            self.closed = True

    def draw(self):
        width, height = self.drawn = self.size
        length = width * height * 4
        fd = os.memfd_create(NAME)
        os.ftruncate(fd, length)
        with mmap.mmap(fd, length) as memory:
            memory[:] = b"\xf5\x9b\x6b\xff" * (width * height)
        send = self.client.send
        pool, buffer = self.client.new(), self.client.new()
        send(self.client.shm, 0, u32(pool, length), [fd])
        send(pool, 0, u32(buffer) + i32(0, width, height, width * 4) + u32(WL_SHM_XRGB8888))
        send(pool, 1)
        os.close(fd)
        send(self.surface, 1, u32(buffer) + i32(0, 0))
        send(self.surface, 9, i32(0, 0, width, height))
        send(self.surface, 6)

    def monitor(self):
        """Where it opened, once it has settled."""
        end = time.monotonic() + ANSWER
        while not self.on and time.monotonic() < end:
            self.client.pump(0.1)
        end = time.monotonic() + STAY
        while time.monotonic() < end:
            self.client.pump(end - time.monotonic())
        return " + ".join(self.on) or "no monitor"

    def close(self):
        for obj in (self.toplevel, self.xdg, self.surface):
            self.client.send(obj, 0)
        self.client.roundtrip()


def check(client):
    """Whether every window opened where it should."""
    failed = 0

    def opens(what, wanted, asks=(), late=()):
        nonlocal failed
        window = Window(client, what, asks, late)
        got = window.monitor()
        window.close()
        good = wanted in (None, got)
        failed += not good
        print("  %-4s %-44s %s" % ("ok" if good else "FAIL", what, got), end="")
        print("" if good else ", not " + wanted)
        return got

    names = list(client.outputs.values())
    on = {name: (SET_INITIAL_OUTPUT, u32(obj)) for obj, name in client.outputs.items()}
    from_pointer = (FROM_POINTER, u32(client.pointer))
    nothing = (SET_INITIAL_OUTPUT, u32(0))

    print("a monitor by name")
    for name in names:
        opens(name, name, [on[name]])
        opens(name + ", maximized", name, [on[name], (SET_MAXIMIZED, b"")])
        opens(name + ", fullscreen", name, [on[name], (SET_FULLSCREEN, u32(0))])

    print("the monitor of the mouse")
    mouse = jff("cursor-position")
    monitors = (jff("outputs") or {}).get("outputs", [])
    if mouse and monitors:
        for m in monitors:
            if m["name"] in names:
                middle = m["x"] + m["width"] // 2, m["y"] + m["height"] // 2
                jff("move-cursor", *map(str, middle))
                opens("mouse on " + m["name"], m["name"], [from_pointer])
        jff("move-cursor", str(int(mouse["x"])), str(int(mouse["y"])))
    else:
        opens("is your mouse there?", None, [from_pointer])

    print("what counts")
    plain = opens("a window that asks for nothing", None)
    other = next((name for name in names if name != plain), plain)
    opens("the last one asked for", other, [from_pointer, on[plain] if plain in on else nothing, on[other]])
    opens("asked for and taken back", plain, [on[other], nothing])
    opens("asked for too late", plain, late=[on[other]])
    return failed


def main():
    parser = argparse.ArgumentParser(description="Tests set_initial_output of xdg-shell 8.")
    parser.add_argument("--list", action="store_true", help="name the monitors")
    parser.add_argument("--output", metavar="NAME", help="open one window on this monitor")
    parser.add_argument("--pointer", action="store_true", help="open one where the mouse is")
    parser.add_argument("--maximized", action="store_true", help="that window maximized")
    parser.add_argument("--fullscreen", action="store_true", help="that window fullscreen")
    parser.add_argument("--wait", type=float, default=0, metavar="SECONDS", help="before it opens")
    parser.add_argument(
        "--virtual", action="store_true", help="make a virtual monitor for the check"
    )
    args = parser.parse_args()

    if args.output or args.pointer or args.list:
        client = Client()
        if args.list:
            print("\n".join(client.outputs.values()))
            return 0
        asks = [(FROM_POINTER, u32(client.pointer))]
        if args.output:
            asks = [(SET_INITIAL_OUTPUT, u32(client.output(args.output)))]
        if args.maximized:
            asks.append((SET_MAXIMIZED, b""))
        if args.fullscreen:
            asks.append((SET_FULLSCREEN, u32(0)))
        time.sleep(args.wait)
        window = Window(client, NAME, asks)
        print("opened on %s, close it to end" % window.monitor())
        while not window.closed:
            client.pump()
        return 0

    virtual = None
    if args.virtual:
        virtual = (jff("output", "create", "1280x720") or {}).get("output")
        if not virtual:
            die("--virtual needs a running jff")
        time.sleep(0.5)
    try:
        client = Client()
        if len(client.outputs) < 2:
            print("only one monitor: every window opens there anyway, try --virtual")
        failed = check(client)
    finally:
        if virtual:
            jff("output", "remove", virtual)
    print("%d failed" % failed if failed else "all fine")
    return 1 if failed else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        print()
