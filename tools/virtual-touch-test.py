"""Test client for ext_virtual_touch_v1. Plain Python 3, speaks the wire protocol itself.

    python3 tools/virtual-touch-test.py              # checks everything, works nested too
    python3 tools/virtual-touch-test.py --tap X Y    # one tap at a place on the desktop
    python3 tools/virtual-touch-test.py --drag X Y X2 Y2

The check opens a fullscreen window, touches it with virtual fingers and compares the wl_touch
events it gets. It takes the screen for a second. Exit status 1 if a check fails.
"""

import argparse
import array
import os
import select
import socket
import struct
import sys
import time

DISPLAY, REGISTRY = 1, 2
TOUCH = {
    0: "down",
    1: "up",
    2: "motion",
    3: "frame",
    4: "cancel",
    5: "shape",
    6: "orientation",
}


def now_ms():
    return time.clock_gettime_ns(time.CLOCK_MONOTONIC) // 1000000 & 0xFFFFFFFF


def u32(*values):
    return b"".join(struct.pack("<I", v & 0xFFFFFFFF) for v in values)


def fixed(*values):
    return b"".join(struct.pack("<i", round(v * 256)) for v in values)


def string(text):
    raw = text.encode() + b"\0"
    return u32(len(raw)) + raw + b"\0" * (-len(raw) % 4)


class ProtocolError(Exception):
    def __init__(self, obj, code, message):
        super().__init__("error %d on object %d: %s" % (code, obj, message))
        self.obj, self.code = obj, code


class Client:
    def __init__(self):
        runtime = os.environ.get("XDG_RUNTIME_DIR", "/run/user/%d" % os.getuid())
        name = os.environ.get("WAYLAND_DISPLAY", "wayland-0")
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(name if os.path.isabs(name) else os.path.join(runtime, name))
        self.rx = b""
        self.next_id = 3
        self.globals = {}
        self.handlers = {}
        self.send(DISPLAY, 1, u32(REGISTRY))
        self.handlers[REGISTRY] = self.on_registry
        self.roundtrip()

    def on_registry(self, opcode, body):
        if opcode == 0:
            (name, length) = struct.unpack_from("<II", body)
            interface = body[8 : 8 + length - 1].decode()
            (version,) = struct.unpack_from("<I", body, 8 + ((length + 3) & ~3))
            self.globals[interface] = (name, version)

    def new(self, handler=None):
        obj, self.next_id = self.next_id, self.next_id + 1
        if handler:
            self.handlers[obj] = handler
        return obj

    def send(self, obj, opcode, payload=b"", fds=()):
        msg = u32(obj, (8 + len(payload)) << 16 | opcode) + payload
        anc = (
            [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", fds))]
            if fds
            else []
        )
        self.sock.sendmsg([msg], anc)

    def pump(self, timeout):
        if not select.select([self.sock], [], [], timeout)[0]:
            return
        chunk = self.sock.recv(65536)
        if not chunk:
            sys.exit("the compositor closed the connection")
        self.rx += chunk
        while len(self.rx) >= 8:
            obj, word = struct.unpack_from("<II", self.rx)
            if len(self.rx) < word >> 16:
                return
            body, self.rx = self.rx[8 : word >> 16], self.rx[word >> 16 :]
            opcode = word & 0xFFFF
            if obj == DISPLAY and opcode == 0:
                (target, code, length) = struct.unpack_from("<III", body)
                raise ProtocolError(target, code, body[12 : 12 + length - 1].decode())
            if obj in self.handlers:
                self.handlers[obj](opcode, body)

    def roundtrip(self):
        done = []
        self.send(DISPLAY, 0, u32(self.new(lambda *_: done.append(1))))
        while not done:
            self.pump(None)

    def bind(self, interface, version, handler=None):
        if interface not in self.globals:
            sys.exit("%s is not advertised" % interface)
        name, advertised = self.globals[interface]
        obj = self.new(handler)
        self.send(
            REGISTRY,
            0,
            u32(name) + string(interface) + u32(min(version, advertised), obj),
        )
        return obj


class Touchscreen:
    def __init__(self, client):
        self.client = client
        manager = client.bind("ext_virtual_touch_manager_v1", 1)
        self.obj = client.new()
        client.send(manager, 1, u32(0, self.obj))

    def destroy(self):
        self.client.send(self.obj, 0)

    def down(self, finger, x, y):
        self.client.send(self.obj, 1, u32(now_ms(), finger) + fixed(x, y))

    def up(self, finger):
        self.client.send(self.obj, 2, u32(now_ms(), finger))

    def motion(self, finger, x, y):
        self.client.send(self.obj, 3, u32(now_ms(), finger) + fixed(x, y))

    def frame(self):
        self.client.send(self.obj, 4)

    def cancel(self):
        self.client.send(self.obj, 5)

    def shape(self, finger, major, minor):
        self.client.send(self.obj, 6, u32(finger) + fixed(major, minor))

    def orientation(self, finger, degrees):
        self.client.send(self.obj, 7, u32(finger) + fixed(degrees))


class Window:
    """A fullscreen window that keeps the touch events it gets."""

    def __init__(self, client):
        self.client = client
        self.events = []
        self.size = (0, 0)
        self.serial = None
        compositor = client.bind("wl_compositor", 4)
        shm = client.bind("wl_shm", 1)
        base = client.bind(
            "xdg_wm_base", 1, lambda _, body: client.send(base, 3, body[:4])
        )
        # Objects are made in the order of their ids.
        seat = client.bind("wl_seat", 7)
        client.send(seat, 2, u32(client.new(self.on_touch)))
        self.surface = client.new()
        client.send(compositor, 0, u32(self.surface))
        self.xdg = client.new(self.on_xdg)
        client.send(base, 2, u32(self.xdg, self.surface))
        toplevel = client.new(self.on_toplevel)
        client.send(self.xdg, 1, u32(toplevel))
        client.send(toplevel, 3, string("virtual-touch-test"))
        client.send(toplevel, 11, u32(0))
        client.send(self.surface, 6)
        while self.serial is None:
            client.pump(None)
        width, height = self.size if min(self.size) > 0 else (800, 600)
        size = width * height * 4
        fd = os.memfd_create("virtual-touch-test")
        os.truncate(fd, size)
        pool, buffer = client.new(), client.new()
        client.send(shm, 0, u32(pool, size), [fd])
        client.send(pool, 0, u32(buffer, 0, width, height, width * 4, 1))
        client.send(self.surface, 1, u32(buffer, 0, 0))
        client.send(self.surface, 2, u32(0, 0, width, height))
        client.send(self.surface, 6)
        self.settle(0.7)

    def on_xdg(self, _, body):
        self.serial = body[:4]
        self.client.send(self.xdg, 4, self.serial)

    def on_toplevel(self, opcode, body):
        if opcode == 0:
            self.size = struct.unpack_from("<ii", body)

    def on_touch(self, opcode, body):
        name = TOUCH[opcode]
        raw = struct.unpack("<%di" % (len(body) // 4), body)
        if name == "down":
            event = (name, raw[3], raw[4] / 256, raw[5] / 256)
        elif name == "up":
            event = (name, raw[2])
        elif name == "motion":
            event = (name, raw[1], raw[2] / 256, raw[3] / 256)
        elif name in ("shape", "orientation"):
            event = (name, raw[0]) + tuple(v / 256 for v in raw[1:])
        else:
            event = (name,)
        self.events.append(event)

    def settle(self, seconds):
        end = time.monotonic() + seconds
        while (left := end - time.monotonic()) > 0:
            self.client.pump(left)

    def take(self):
        self.client.roundtrip()
        self.settle(0.05)
        events, self.events = self.events, []
        return events


failures = 0


def check(name, good, detail=""):
    global failures
    failures += not good
    print(
        "%s  %s%s"
        % ("ok  " if good else "FAIL", name, "" if good else "  got: %s" % (detail,))
    )


def expect_error(name, code, requests):
    client = Client()
    screen = Touchscreen(client)
    requests(screen)
    try:
        client.roundtrip()
        check(name, code is None, "no error")
    except ProtocolError as error:
        check(name, error.obj == screen.obj and error.code == code, error)


def kinds(events):
    return [event[0] for event in events]


def run_checks():
    # -9e5 is off every monitor, so these contacts touch nothing.
    expect_error("up of an unknown id is invalid_id", 1, lambda s: s.up(1))
    expect_error(
        "motion of an unknown id is invalid_id", 1, lambda s: s.motion(1, 0, 0)
    )
    expect_error(
        "down twice is duplicate_id",
        2,
        lambda s: (s.down(1, -9e5, 0), s.down(1, -9e5, 0)),
    )
    expect_error(
        "minor above major is invalid_shape",
        3,
        lambda s: (s.down(1, -9e5, 0), s.shape(1, 1, 2)),
    )
    expect_error(
        "200 degrees is invalid_orientation",
        4,
        lambda s: (s.down(1, -9e5, 0), s.orientation(1, 200)),
    )
    expect_error(
        "an id can be used again after up",
        None,
        lambda s: (
            s.down(1, -9e5, 0),
            s.up(1),
            s.down(1, -9e5, 0),
            s.frame(),
            s.cancel(),
        ),
    )

    client = Client()
    window = Window(client)
    screen = Touchscreen(client)

    screen.down(5, 100, 120)
    events = window.take()
    check("nothing is sent before frame", events == [], events)
    screen.frame()
    events = window.take()
    good = kinds(events) == ["down", "frame"]
    check("a finger lands", good, events)
    if not good:
        return
    # Where the window sits on the desktop: all else is compared with this.
    first = events[0][1]
    dx, dy = events[0][2] - 100, events[0][3] - 120

    screen.motion(5, 110, 130)
    screen.shape(5, 20, 10)
    screen.orientation(5, -45)
    screen.frame()
    events = window.take()
    want = [
        ("motion", first, 110 + dx, 130 + dy),
        ("shape", first, 20.0, 10.0),
        ("orientation", first, -45.0),
        ("frame",),
    ]
    check("motion, shape and orientation keep their order", events == want, events)

    screen.down(6, 200, 220)
    screen.motion(5, 111, 131)
    screen.frame()
    events = window.take()
    good = kinds(events) == ["down", "motion", "frame"] and events[0][1] != first
    check("two fingers in one frame", good, events)

    screen.frame()
    events = window.take()
    check("an empty frame does nothing", events == [], events)

    screen.up(6)
    screen.frame()
    events = window.take()
    check("one finger lifts", kinds(events) == ["up", "frame"], events)

    other = Touchscreen(client)
    other.down(5, 150, 150)
    other.frame()
    events = window.take()
    good = kinds(events) == ["down", "frame"] and events[0][1] != first
    check("the same id on another device is another finger", good, events)
    other.up(5)
    other.frame()
    window.take()

    screen.motion(5, 120, 140)
    screen.cancel()
    events = window.take()
    check("cancel reaches the client", events[-1:] == [("cancel",)], events)
    screen.down(5, 100, 120)
    screen.frame()
    events = window.take()
    check("the id is free after cancel", kinds(events) == ["down", "frame"], events)
    screen.destroy()
    events = window.take()
    check("destroy cancels", events[-1:] == [("cancel",)], events)

    screen = Touchscreen(client)
    screen.down(1, -9e5, 0)
    screen.frame()
    screen.motion(1, 100, 120)
    screen.up(1)
    screen.frame()
    events = window.take()
    check("a finger that lands off the monitors stays unseen", events == [], events)

    screen.down(1, 100, 120)
    screen.up(1)
    screen.frame()
    events = window.take()
    check("a tap inside one frame", kinds(events) == ["down", "up", "frame"], events)

    gone = Client()
    Touchscreen(gone).down(1, 100, 120)
    gone.send(gone.next_id - 1, 4)
    gone.roundtrip()
    gone.sock.close()
    events = window.take()
    check("a client that goes away cancels", events[-1:] == [("cancel",)], events)


def main():
    parser = argparse.ArgumentParser(description="ext_virtual_touch_v1 test client")
    parser.add_argument("--tap", nargs=2, type=float, metavar=("X", "Y"))
    parser.add_argument("--drag", nargs=4, type=float, metavar=("X", "Y", "X2", "Y2"))
    args = parser.parse_args()
    if not args.tap and not args.drag:
        run_checks()
        sys.exit(1 if failures else 0)
    x, y, x2, y2 = args.drag or args.tap * 2
    client = Client()
    screen = Touchscreen(client)
    screen.down(0, x, y)
    screen.frame()
    client.roundtrip()
    steps = 30 if args.drag else 3
    for step in range(1, steps + 1):
        time.sleep(0.016)
        if args.drag:
            screen.motion(0, x + (x2 - x) * step / steps, y + (y2 - y) * step / steps)
            screen.frame()
    screen.up(0)
    screen.frame()
    client.roundtrip()


if __name__ == "__main__":
    main()
