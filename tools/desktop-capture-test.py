"""Manual test client for ext_desktop_image_capture_source_manager_v1. Plain Python 3, speaks the
wire protocol itself (no wayland-client, no build step).

Makes a capture source for the whole desktop, opens an ext-image-copy-capture-v1 session on it,
captures frames into a wl_shm buffer and writes the first one to a PNG. Checks on the way:

  * the compositor advertises the desktop manager (and the copy-capture manager and wl_shm)
  * the session tells the size of the picture, offers wl_shm formats and no dmabuf (jff makes
    the desktop picture on the CPU, 8 bits)
  * the first frame is answered at once and is not empty
  * how much of the picture is transparent: that is the space no monitor covers
  * with --frames N: later frames only come when something changed (a still screen leaves them
    pending, which is the right answer), and say which part changed

It also lists the outputs the compositor tells (position, mode, scale), so the picture can be
compared with the layout: it should be as big as the box around all monitors, at the highest
scale of any of them, each monitor at its place.

Run it inside the jff session (WAYLAND_DISPLAY set):

    python3 tools/desktop-capture-test.py                     # one frame -> /tmp/desktop-capture.png
    python3 tools/desktop-capture-test.py --cursor            # with the pointer painted in
    python3 tools/desktop-capture-test.py --frames 5          # then move a window or the pointer
    python3 tools/desktop-capture-test.py --out /tmp/all.png

The opcodes below follow ext-image-copy-capture-v1 and the manager's XML in
`protocols/ext-desktop-image-capture-source-v1.xml`. A compositor that disagrees posts a
protocol error, which is printed as it is.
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
import zlib

DISPLAY, REGISTRY = 1, 2
WL_SHM_ARGB8888, WL_SHM_XRGB8888 = 0, 1
OPTION_PAINT_CURSORS = 1
FAIL_REASONS = {0: "unknown", 1: "buffer_constraints", 2: "stopped"}
DESKTOP_MANAGER = "ext_desktop_image_capture_source_manager_v1"
COPY_MANAGER = "ext_image_copy_capture_manager_v1"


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
    text = body[at + 4 : at + 4 + length - 1].decode(errors="replace")
    return text, at + 4 + ((length + 3) & ~3)


def die(message):
    sys.exit("desktop-capture-test: " + message)


def bgra_to_rgba(data, opaque):
    out = bytearray(len(data))
    out[0::4] = data[2::4]
    out[1::4] = data[1::4]
    out[2::4] = data[0::4]
    out[3::4] = b"\xff" * (len(data) // 4) if opaque else data[3::4]
    return bytes(out)


def write_png(path, width, height, rgba):
    def chunk(tag, body):
        crc = zlib.crc32(tag + body) & 0xFFFFFFFF
        return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", crc)

    stride = width * 4
    raw = b"".join(b"\0" + rgba[y * stride : (y + 1) * stride] for y in range(height))
    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(raw, 3))
    png += chunk(b"IEND", b"")
    with open(path, "wb") as out:
        out.write(png)


class Wire:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            self.sock.connect(path)
        except OSError as err:
            die("can't connect to %s: %s" % (path, err))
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
            die("compositor closed the connection")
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
    def __init__(self, args):
        self.args = args
        runtime = os.environ.get("XDG_RUNTIME_DIR", "/run/user/%d" % os.getuid())
        display = os.environ.get("WAYLAND_DISPLAY", "wayland-0")
        path = display if os.path.isabs(display) else os.path.join(runtime, display)
        self.wire = Wire(path)
        self.next_id = 3
        self.globals = {}
        self.callbacks = set()
        self.done = set()
        self.shm_formats = []
        self.outputs = {}
        self.session = None
        self.session_size = None
        self.session_formats = []
        self.session_done = False
        self.session_stopped = False
        self.dmabuf_formats = 0
        self.frame = None
        self.frame_state = None
        self.frame_damage = []

    def alloc(self):
        i = self.next_id
        self.next_id += 1
        return i

    def send(self, *a, **kw):
        self.wire.send(*a, **kw)

    def pump(self, timeout):
        ready, _, _ = select.select([self.wire], [], [], timeout)
        if not ready:
            return False
        self.wire.read()
        for obj, opcode, body in self.wire.events():
            self.handle(obj, opcode, body)
        return True

    def roundtrip(self):
        cb = self.alloc()
        self.callbacks.add(cb)
        self.send(DISPLAY, 0, u32(cb))
        deadline = time.monotonic() + 5
        while cb not in self.done:
            if time.monotonic() > deadline:
                die("the compositor did not answer")
            self.pump(0.5)

    def bind(self, interface, version=None):
        name, offered = self.globals[interface][0]
        return self.bind_global(
            name, interface, offered if version is None else min(version, offered)
        )

    def bind_global(self, name, interface, version):
        obj = self.alloc()
        self.send(REGISTRY, 0, u32(name) + string(interface) + u32(version, obj))
        return obj

    def handle(self, obj, opcode, body):
        if obj == DISPLAY and opcode == 0:
            target, code = struct.unpack_from("<II", body)
            die(
                "protocol error on object %d, code %d: %s"
                % (target, code, read_string(body, 8)[0])
            )
        elif obj == REGISTRY and opcode == 0:
            (num,) = struct.unpack_from("<I", body)
            interface, at = read_string(body, 4)
            (version,) = struct.unpack_from("<I", body, at)
            self.globals.setdefault(interface, []).append((num, version))
        elif opcode == 0 and obj in self.callbacks:
            self.done.add(obj)
        elif obj in self.outputs:
            self.on_output(self.outputs[obj], opcode, body)
        elif obj == getattr(self, "shm", None) and opcode == 0:
            (fmt,) = struct.unpack_from("<I", body)
            self.shm_formats.append(fmt)
        elif obj == self.session:
            self.on_session(opcode, body)
        elif obj == self.frame:
            self.on_frame(opcode, body)

    def on_output(self, out, opcode, body):
        if opcode == 0:
            out["x"], out["y"] = struct.unpack_from("<ii", body)
            at = 20
            _, at = read_string(body, at)
            _, at = read_string(body, at)
            (out["transform"],) = struct.unpack_from("<i", body, at)
        elif opcode == 1:
            flags, width, height, refresh = struct.unpack_from("<Iiii", body)
            if flags & 1:
                out["mode"] = (width, height, refresh / 1000.0)
        elif opcode == 3:
            (out["scale"],) = struct.unpack_from("<i", body)
        elif opcode == 4:
            out["name"] = read_string(body, 0)[0]

    def on_session(self, opcode, body):
        if opcode == 0:
            self.session_size = struct.unpack_from("<II", body)
        elif opcode == 1:
            (fmt,) = struct.unpack_from("<I", body)
            self.session_formats.append(fmt)
        elif opcode == 3:
            self.dmabuf_formats += 1
        elif opcode == 4:
            self.session_done = True
        elif opcode == 5:
            self.session_stopped = True

    def on_frame(self, opcode, body):
        if opcode == 1:
            self.frame_damage.append(struct.unpack_from("<iiii", body))
        elif opcode == 3:
            self.frame_state = "ready"
        elif opcode == 4:
            (reason,) = struct.unpack_from("<I", body)
            self.frame_state = ("failed", FAIL_REASONS.get(reason, str(reason)))

    def describe_outputs(self):
        print("outputs the compositor tells (wl_output, scale is the integer one):")
        for out in sorted(
            self.outputs.values(), key=lambda o: (o.get("x", 0), o.get("y", 0))
        ):
            mode = out.get("mode")
            print(
                "  %-10s at (%d, %d)  mode %s  scale %s  transform %s"
                % (
                    out.get("name", "?"),
                    out.get("x", 0),
                    out.get("y", 0),
                    "%dx%d@%.2f" % mode if mode else "?",
                    out.get("scale", "?"),
                    out.get("transform", "?"),
                )
            )

    def capture(self, buffer, width, height, timeout):
        self.frame = self.alloc()
        self.frame_state = None
        self.frame_damage = []
        self.send(self.session, 0, u32(self.frame))
        self.send(self.frame, 1, u32(buffer))
        self.send(self.frame, 2, i32(0, 0, width, height))
        self.send(self.frame, 3)
        deadline = time.monotonic() + timeout
        while self.frame_state is None and not self.session_stopped:
            left = deadline - time.monotonic()
            if left <= 0:
                break
            self.pump(min(left, 0.25))
        state = self.frame_state
        self.send(self.frame, 0)
        self.frame = None
        return state


class Report:
    def __init__(self):
        self.lines = []

    def add(self, status, text):
        self.lines.append((status, text))
        print("%-4s %s" % (status, text))

    def failed(self):
        return any(status == "FAIL" for status, _ in self.lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument(
        "--out", default="/tmp/desktop-capture.png", help="PNG of the first frame"
    )
    parser.add_argument(
        "--cursor", action="store_true", help="paint the pointer into the picture"
    )
    parser.add_argument(
        "--frames", type=int, default=1, help="how many frames to ask for"
    )
    parser.add_argument(
        "--wait",
        type=float,
        default=3.0,
        help="seconds to wait for a frame after the first",
    )
    args = parser.parse_args()

    c = Client(args)
    report = Report()

    c.send(DISPLAY, 1, u32(REGISTRY))
    c.roundtrip()

    missing = [
        i for i in (DESKTOP_MANAGER, COPY_MANAGER, "wl_shm") if i not in c.globals
    ]
    if missing:
        for interface in missing:
            report.add("FAIL", "the compositor does not advertise %s" % interface)
        print("(a sandboxed client does not see the capture globals either)")
        return 1
    report.add("PASS", "%s is advertised" % DESKTOP_MANAGER)

    for name, version in c.globals.get("wl_output", []):
        obj = c.bind_global(name, "wl_output", min(version, 4))
        c.outputs[obj] = {}
    c.shm = c.bind("wl_shm", 1)
    c.roundtrip()
    c.roundtrip()
    c.describe_outputs()

    desktop = c.bind(DESKTOP_MANAGER, 1)
    copy = c.bind(COPY_MANAGER, 1)
    source = c.alloc()
    c.send(desktop, 0, u32(source))
    c.session = c.alloc()
    options = OPTION_PAINT_CURSORS if args.cursor else 0
    c.send(copy, 0, u32(c.session, source, options))

    deadline = time.monotonic() + 5
    while not (c.session_done or c.session_stopped) and time.monotonic() < deadline:
        c.pump(0.25)
    if c.session_stopped:
        report.add("FAIL", "the session was stopped at once (no monitor is on?)")
        return 1
    if not c.session_done or c.session_size is None:
        report.add("FAIL", "the session never told its buffer constraints")
        return 1
    width, height = c.session_size
    report.add("PASS", "the session's picture is %dx%d pixels" % (width, height))

    if c.dmabuf_formats:
        report.add(
            "WARN",
            "%d dmabuf formats offered (jff's desktop picture is wl_shm only)"
            % c.dmabuf_formats,
        )
    else:
        report.add("PASS", "no dmabuf formats offered, as designed")

    if WL_SHM_ARGB8888 in c.session_formats:
        fmt = WL_SHM_ARGB8888
    elif WL_SHM_XRGB8888 in c.session_formats:
        fmt = WL_SHM_XRGB8888
    else:
        report.add(
            "FAIL", "no Argb8888 / Xrgb8888 offered, got %r" % (c.session_formats,)
        )
        return 1
    report.add(
        "PASS",
        "wl_shm formats offered: %s"
        % ", ".join(
            {0: "Argb8888", 1: "Xrgb8888"}.get(f, hex(f)) for f in c.session_formats
        ),
    )

    stride = width * 4
    size = stride * height
    fd = os.memfd_create("desktop-capture-test", os.MFD_CLOEXEC)
    os.ftruncate(fd, size)
    mem = mmap.mmap(fd, size)
    pool = c.alloc()
    c.send(c.shm, 0, u32(pool, size), fds=(fd,))
    buffer = c.alloc()
    c.send(pool, 0, u32(buffer) + i32(0, width, height, stride) + u32(fmt))
    c.send(pool, 1)

    for number in range(1, args.frames + 1):
        started = time.monotonic()
        state = c.capture(buffer, width, height, 5.0 if number == 1 else args.wait)
        took = (time.monotonic() - started) * 1000
        if number == 1:
            if state != "ready":
                report.add("FAIL", "the first frame did not come: %r" % (state,))
                return 1
            report.add("PASS", "the first frame was answered after %.0f ms" % took)
            data = bytes(mem[:size])
            if data.count(0) == len(data):
                report.add("FAIL", "the picture is empty (all zero)")
            else:
                report.add("PASS", "the picture has content")
            if fmt == WL_SHM_ARGB8888:
                gap = data[3::4].count(0) * 100.0 / (width * height)
                note = "no monitor covers it" if gap else "the monitors fill the box"
                report.add(
                    "INFO", "%.1f%% of the pixels are transparent (%s)" % (gap, note)
                )
            write_png(
                args.out, width, height, bgra_to_rgba(data, fmt == WL_SHM_XRGB8888)
            )
            print("     wrote %s" % args.out)
        elif isinstance(state, tuple):
            report.add("FAIL", "frame %d failed: %s" % (number, state[1]))
            break
        elif state is None:
            report.add(
                "INFO",
                "frame %d: nothing changed within %.1f s, it stays pending (right for a still screen)"
                % (number, args.wait),
            )
        else:
            boxes = (
                ", ".join("%dx%d+%d+%d" % (w, h, x, y) for x, y, w, h in c.frame_damage)
                or "none"
            )
            report.add(
                "INFO",
                "frame %d: changed after %.0f ms, damage: %s" % (number, took, boxes),
            )
        if c.session_stopped:
            report.add("WARN", "the session was stopped (a monitor went away?)")
            break

    print()
    print("FAIL" if report.failed() else "done: no check failed")
    return 1 if report.failed() else 0


if __name__ == "__main__":
    sys.exit(main())
