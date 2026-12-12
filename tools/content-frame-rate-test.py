"""Manual test client for wp_content_frame_rate_v1. Plain Python 3, speaks the wire protocol itself.

Two modes.

1. Window mode (default): opens a fullscreen window that states a content frame rate and
   commits a moving white bar at exactly that cadence, so the picture is a fixed-cadence "video".
   Run it inside the jff session (WAYLAND_DISPLAY set) on a TTY monitor that has several refresh
   rates at its resolution:

       python3 tools/content-frame-rate-test.py                      # 24000/1001 (23.976 fps)
       python3 tools/content-frame-rate-test.py --rate 24            # 24/1
       python3 tools/content-frame-rate-test.py --rate 30
       python3 tools/content-frame-rate-test.py --rate 25000/1000
       python3 tools/content-frame-rate-test.py --drop-after 10      # destroy the hint after 10 s
       python3 tools/content-frame-rate-test.py --no-hint            # same picture, no hint (A/B)

   Run jff with logging on and look for, once the window is fullscreen:

       monitor DP-1: mode 3840x2160@23.976 for content at 24000/1001 fps

   and, when the window closes or --drop-after destroys the hint, the configured mode again.
   jff acts on the rate by default: with VRR on it retimes the fastest mode (logs `retimed
   1920x1080@60.0xx`), else it switches to the mode whose refresh is a multiple of the rate. A
   mode switch can blank a monitor for seconds. `JFF_CONTENT_FRAME_RATE=0` for jff turns it
   off. With a rate that is no multiple of
   any mode (25 on a 60 Hz only panel) the mode must stay as it is.

2. --errors: checks the protocol rules on fresh connections, no window, works nested too:

       python3 tools/content-frame-rate-test.py --errors

   Expects: a second object for one surface is `already_constructed` (error 0 on the manager),
   `set_frame_rate(24, 0)` is `invalid_denominator` (error 0 on the object), while 0/1, 0/0,
   24000/1001, and a new object after destroying the first are accepted. Exit status 1 if one
   check fails.

Buffers are wl_shm (no pip packages). The window closes itself after --seconds (default 30;
0 = never), it is fullscreen and takes no input.
"""

import argparse
import array
import mmap
import os
import select
import socket
import struct
import sys
import time
from fractions import Fraction

DISPLAY, REGISTRY = 1, 2
WL_SHM_XRGB8888 = 1
BAR_W = 160
BUFFERS = 6
BACKGROUND = b"\x30\x20\x20\x00"
BAR = b"\xff\xff\xff\x00"
ALIASES = {
    "23.976": "24000/1001",
    "29.97": "30000/1001",
    "59.94": "60000/1001",
    "119.88": "120000/1001",
}


def u32(*values):
    return b"".join(struct.pack("<I", v & 0xFFFFFFFF) for v in values)


def i32(*values):
    return b"".join(struct.pack("<i", v) for v in values)


def pad(data):
    return data + b"\0" * (-len(data) % 4)


def string(text):
    raw = text.encode() + b"\0"
    return struct.pack("<I", len(raw)) + pad(raw)


def read_string(body, at):
    (length,) = struct.unpack_from("<I", body, at)
    text = body[at + 4 : at + 4 + length - 1].decode()
    return text, at + 4 + ((length + 3) & ~3)


class ProtocolError(Exception):
    def __init__(self, obj, code, message):
        super().__init__("error %d on object %d: %s" % (code, obj, message))
        self.obj, self.code, self.message = obj, code, message


class Closed(Exception):
    pass


class Wire:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)
        self.rx = b""

    def send(self, obj, opcode, payload=b"", fds=()):
        msg = struct.pack("<II", obj, ((8 + len(payload)) << 16) | opcode) + payload
        if fds:
            anc = [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", fds))]
            self.sock.sendmsg([msg], anc)
        else:
            self.sock.sendall(msg)

    def fileno(self):
        return self.sock.fileno()

    def read(self):
        chunk = self.sock.recv(65536)
        if not chunk:
            raise Closed("compositor closed the connection")
        self.rx += chunk

    def events(self):
        while len(self.rx) >= 8:
            obj, word = struct.unpack_from("<II", self.rx)
            size, opcode = word >> 16, word & 0xFFFF
            if len(self.rx) < size:
                return
            body, self.rx = self.rx[8:size], self.rx[size:]
            yield obj, opcode, body


class Client:
    def __init__(self):
        runtime = os.environ.get("XDG_RUNTIME_DIR", "/run/user/%d" % os.getuid())
        display = os.environ.get("WAYLAND_DISPLAY", "wayland-0")
        path = display if os.path.isabs(display) else os.path.join(runtime, display)
        self.wire = Wire(path)
        self.next_id = 3
        self.globals = {}
        self.done = set()
        self.released = set()
        self.configured = False
        self.closed = False
        self.size = None
        self.toplevel = self.xdg_surface = self.wm_base = None
        self.wire.send(DISPLAY, 1, u32(REGISTRY))
        self.roundtrip()

    def alloc(self):
        i = self.next_id
        self.next_id += 1
        return i

    def send(self, *a, **kw):
        self.wire.send(*a, **kw)

    def handle(self, obj, opcode, body):
        if obj == DISPLAY and opcode == 0:
            (target, code) = struct.unpack_from("<II", body)
            raise ProtocolError(target, code, read_string(body, 8)[0])
        if obj == REGISTRY and opcode == 0:
            (num,) = struct.unpack_from("<I", body)
            interface, at = read_string(body, 4)
            (version,) = struct.unpack_from("<I", body, at)
            self.globals[interface] = (num, version)
        elif obj == self.wm_base and opcode == 0:
            self.send(self.wm_base, 3, body[:4])
        elif obj == self.xdg_surface and opcode == 0:
            self.send(self.xdg_surface, 4, body[:4])
            self.configured = True
        elif obj == self.toplevel:
            if opcode == 0:
                width, height = struct.unpack_from("<ii", body)
                if width > 0 and height > 0 and not self.size:
                    self.size = (width, height)
            elif opcode == 1:
                self.closed = True
        elif opcode == 0:
            self.done.add(obj)
            self.released.add(obj)

    def pump(self, timeout):
        ready, _, _ = select.select([self.wire], [], [], timeout)
        if not ready:
            return
        self.wire.read()
        for obj, opcode, body in self.wire.events():
            self.handle(obj, opcode, body)

    def roundtrip(self):
        cb = self.alloc()
        self.send(DISPLAY, 0, u32(cb))
        while cb not in self.done:
            self.pump(None)

    def bind(self, interface, version):
        if interface not in self.globals:
            return None
        name, advertised = self.globals[interface]
        obj = self.alloc()
        self.send(
            REGISTRY,
            0,
            u32(name) + string(interface) + u32(min(version, advertised)) + u32(obj),
        )
        return obj

    def new_surface(self):
        compositor = self.bind("wl_compositor", 4)
        surface = self.alloc()
        self.send(compositor, 0, u32(surface))
        return surface

    def rate_manager(self):
        return self.bind("wp_content_frame_rate_manager_v1", 1)

    def get_rate(self, manager, surface):
        obj = self.alloc()
        self.send(manager, 1, u32(obj, surface))
        return obj


# ---- --errors ---------------------------------------------------------------------------


def run_errors():
    failures = 0

    def check(name, expect, body):
        """`expect` is None (must be accepted) or (which, code): the object the error is on."""
        nonlocal failures
        client = Client()
        manager = client.rate_manager()
        if not manager:
            sys.exit(
                "content-frame-rate-test: wp_content_frame_rate_manager_v1 is not advertised"
            )
        client.roundtrip()
        surface = client.new_surface()
        objects = {"manager": manager}
        try:
            body(client, manager, surface, objects)
            client.roundtrip()
            got = None
        except ProtocolError as err:
            got = err
        except Closed:
            got = ProtocolError(0, -1, "connection closed")
        if expect is None:
            ok = got is None
        else:
            ok = (
                got is not None
                and got.code == expect[1]
                and got.obj == objects[expect[0]]
            )
        print(
            "%s  %s%s"
            % (
                "ok  " if ok else "FAIL",
                name,
                "" if ok else "  (%s)" % (got or "no error"),
            )
        )
        failures += not ok

    def duplicate(c, m, s, o):
        c.get_rate(m, s)
        c.get_rate(m, s)

    def zero_den(c, m, s, o):
        o["object"] = c.get_rate(m, s)
        c.send(o["object"], 1, u32(24, 0))

    def accepts(num, den):
        def body(c, m, s, o):
            o["object"] = c.get_rate(m, s)
            c.send(o["object"], 1, u32(num, den))

        return body

    def reuse(c, m, s, o):
        first = c.get_rate(m, s)
        c.send(first, 1, u32(24, 1))
        c.send(first, 0)
        c.roundtrip()
        c.get_rate(m, s)

    check("second object for a surface: already_constructed", ("manager", 0), duplicate)
    check("set_frame_rate(24, 0): invalid_denominator", ("object", 0), zero_den)
    check("set_frame_rate(24000, 1001) accepted", None, accepts(24000, 1001))
    check("set_frame_rate(0, 1) (unknown) accepted", None, accepts(0, 1))
    check("set_frame_rate(0, 0) (unknown) accepted", None, accepts(0, 0))
    check("new object after destroying the first accepted", None, reuse)
    print("%d failed" % failures if failures else "all passed")
    return 1 if failures else 0


# ---- window mode ------------------------------------------------------------------------


def frame_bytes(size, index, count):
    width, height = size
    travel = max(width - BAR_W, 1)
    x = index * travel // max(count - 1, 1)
    row = bytearray(BACKGROUND * width)
    row[x * 4 : (x + BAR_W) * 4] = BAR * BAR_W
    return bytes(row) * height


def run_window(args):
    rate = Fraction(ALIASES.get(args.rate, args.rate))
    if rate <= 0:
        sys.exit("content-frame-rate-test: the rate must be positive")
    client = Client()
    manager = client.rate_manager()
    shm = client.bind("wl_shm", 1)
    client.wm_base = client.bind("xdg_wm_base", 1)
    if not shm or not client.wm_base:
        sys.exit("content-frame-rate-test: wl_shm / xdg_wm_base missing")
    if not manager and not args.no_hint:
        print(
            "WARNING: wp_content_frame_rate_manager_v1 is not advertised by the compositor"
        )
    client.roundtrip()

    surface = client.new_surface()
    client.xdg_surface = client.alloc()
    client.send(client.wm_base, 2, u32(client.xdg_surface, surface))
    client.toplevel = client.alloc()
    client.send(client.xdg_surface, 1, u32(client.toplevel))
    client.send(client.toplevel, 2, string("content-frame-rate-test"))
    client.send(client.toplevel, 3, string("content-frame-rate-test"))
    client.send(client.toplevel, 11, u32(0))  # set_fullscreen on the current output

    hint = None
    if manager and not args.no_hint:
        hint = client.get_rate(manager, surface)
        client.send(hint, 1, u32(rate.numerator, rate.denominator))
        print(
            "hint: %d/%d fps (%.3f)" % (rate.numerator, rate.denominator, float(rate))
        )
    else:
        print("no hint, committing at %.3f fps" % float(rate))
    client.send(surface, 6)
    while not client.configured:
        client.pump(None)
    size = client.size or (args.width, args.height)
    print("window: %dx%d fullscreen" % size)

    width, height = size
    stride = width * 4
    frame = stride * height
    fd = os.memfd_create("content-frame-rate-test", os.MFD_CLOEXEC)
    os.ftruncate(fd, frame * BUFFERS)
    mem = mmap.mmap(fd, frame * BUFFERS)
    pool = client.alloc()
    client.send(shm, 0, u32(pool) + u32(frame * BUFFERS), fds=[fd])
    buffers = []
    for i in range(BUFFERS):
        mem[i * frame : (i + 1) * frame] = frame_bytes(size, i, BUFFERS)
        buf = client.alloc()
        client.send(
            pool,
            0,
            u32(buf, i * frame) + i32(width, height, stride) + u32(WL_SHM_XRGB8888),
        )
        buffers.append(buf)
    client.send(pool, 1)
    os.close(fd)
    order = list(range(BUFFERS)) + list(range(BUFFERS - 2, 0, -1))

    print(
        "running; look at the jff log for the mode switch (Ctrl-C or --seconds to stop)"
    )
    start = time.monotonic()
    interval = float(1 / rate)
    count = 0
    last_report, last_count = start, 0
    dropped = False
    try:
        while not client.closed:
            now = time.monotonic()
            if args.seconds and now - start >= args.seconds:
                break
            if (
                hint
                and args.drop_after
                and not dropped
                and now - start >= args.drop_after
            ):
                client.send(hint, 0)
                hint, dropped = None, True
                print("hint destroyed: the configured mode should come back")
            if now - last_report >= 1.0:
                print("commits: %.3f/s" % ((count - last_count) / (now - last_report)))
                last_report, last_count = now, count
            due = start + count * interval
            if now >= due:
                buf = buffers[order[count % len(order)]]
                if buf in client.released:
                    client.released.discard(buf)
                client.send(surface, 1, u32(buf) + i32(0, 0))
                client.send(surface, 9, i32(0, 0, width, height))
                client.send(surface, 6)
                count += 1
            else:
                client.pump(min(due - now, 0.25))
    except KeyboardInterrupt:
        pass
    print("done, %d frames" % count)
    return 0


def main():
    parser = argparse.ArgumentParser(description="wp_content_frame_rate_v1 test client")
    parser.add_argument(
        "--rate", default="24000/1001", help="N, N/D or 23.976 (default 24000/1001)"
    )
    parser.add_argument(
        "--no-hint", action="store_true", help="do not send the rate (A/B)"
    )
    parser.add_argument(
        "--drop-after", type=float, default=0, help="destroy the hint after S seconds"
    )
    parser.add_argument(
        "--seconds", type=float, default=30, help="quit after S seconds, 0 = never"
    )
    parser.add_argument(
        "--errors", action="store_true", help="check the protocol errors and exit"
    )
    parser.add_argument(
        "--width", type=int, default=1920, help="fallback size without a configure"
    )
    parser.add_argument("--height", type=int, default=1080)
    args = parser.parse_args()
    try:
        sys.exit(run_errors() if args.errors else run_window(args))
    except ProtocolError as err:
        sys.exit("content-frame-rate-test: protocol " + str(err))
    except Closed as err:
        sys.exit("content-frame-rate-test: " + str(err))


if __name__ == "__main__":
    main()
