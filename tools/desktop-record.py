#!/usr/bin/env python3
"""Screen recorder for the whole desktop (ext_desktop_image_capture_source_manager_v1). Plain
Python 3, speaks the wire protocol itself, and pipes the frames into the ffmpeg binary.

Makes a capture source for the whole desktop (every monitor, laid out as they are), captures it
with ext-image-copy-capture-v1 into a wl_shm buffer, and feeds each frame to ffmpeg, which
encodes it. jff only answers a frame when something on the screen changed, so a still desktop
sends nothing: ffmpeg gets wall clock timestamps and the fps filter repeats the last frame to
keep a steady frame rate. When the recording stops the last frame is repeated once more, so a
still screen at the end is not cut off.

    python3 tools/desktop-record.py                          # /tmp/desktop-record.mp4 until Ctrl-C
    python3 tools/desktop-record.py --seconds 10 --out /tmp/a.mp4
    python3 tools/desktop-record.py --fps 60 --cursor
    python3 tools/desktop-record.py --codec libx265 --crf 28 --preset veryfast
    python3 tools/desktop-record.py --ffmpeg-args "-b:v 8M"  # more options, before the file

Needs ffmpeg in PATH. Pictures are made on the CPU (wl_shm, 8 bits), so a big desktop costs a
lot: 4480x1080 is about 19 MB a frame. If ffmpeg can't keep up, frames are dropped and the
rate shows it (a line every 5 seconds, --quiet turns it off). Use a fast preset.

When a monitor is added, removed or changed, the size of the picture changes: the file is
closed and a new one is started, with -2, -3, ... in its name. The recording ends when the
last monitor goes away. There is no audio.
"""

import argparse
import array
import mmap
import os
import select
import shlex
import shutil
import signal
import socket
import struct
import subprocess
import sys
import time

DISPLAY, REGISTRY = 1, 2
WL_SHM_ARGB8888, WL_SHM_XRGB8888 = 0, 1
OPTION_PAINT_CURSORS = 1
FAIL_REASONS = {0: "unknown", 1: "buffer_constraints", 2: "stopped"}
DESKTOP_MANAGER = "ext_desktop_image_capture_source_manager_v1"
COPY_MANAGER = "ext_image_copy_capture_manager_v1"
REPORT_EVERY = 5.0
MAX_FAILURES = 10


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
    sys.exit("desktop-record: " + message)


def say(message):
    print(message, file=sys.stderr, flush=True)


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
        chunk = self.sock.recv(1 << 20)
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


class Recorder:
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
        self.shm = None
        self.session = None
        self.size = None
        self.formats = []
        self.configured = False
        self.dirty = False
        self.session_stopped = False
        self.stop_requested = False
        self.frame = None
        self.frame_state = None
        self.fd = None
        self.mem = None
        self.view = None
        self.buffer = None
        self.pix_fmt = None
        self.encoder = None
        self.segment = 0
        self.segment_frames = 0
        self.captured = 0
        self.failures = 0
        self.started = None
        self.reported_at = None
        self.reported_frames = 0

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

    def bind(self, interface, version):
        name, offered = self.globals[interface][0]
        obj = self.alloc()
        self.send(
            REGISTRY, 0, u32(name) + string(interface) + u32(min(version, offered), obj)
        )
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
        elif obj == self.session:
            self.on_session(opcode, body)
        elif obj == self.frame:
            self.on_frame(opcode, body)

    def on_session(self, opcode, body):
        if opcode == 0:
            self.size = struct.unpack_from("<II", body)
            self.formats = []
            self.configured = False
            self.dirty = True
        elif opcode == 1:
            (fmt,) = struct.unpack_from("<I", body)
            self.formats.append(fmt)
        elif opcode == 4:
            self.configured = True
        elif opcode == 5:
            self.session_stopped = True

    def on_frame(self, opcode, body):
        if opcode == 3:
            self.frame_state = "ready"
        elif opcode == 4:
            (reason,) = struct.unpack_from("<I", body)
            self.frame_state = ("failed", FAIL_REASONS.get(reason, str(reason)))

    def connect(self):
        self.send(DISPLAY, 1, u32(REGISTRY))
        self.roundtrip()
        for interface in (DESKTOP_MANAGER, COPY_MANAGER, "wl_shm"):
            if interface not in self.globals:
                die("the compositor does not advertise %s" % interface)
        self.shm = self.bind("wl_shm", 1)
        desktop = self.bind(DESKTOP_MANAGER, 1)
        copy = self.bind(COPY_MANAGER, 1)
        source = self.alloc()
        self.send(desktop, 0, u32(source))
        self.session = self.alloc()
        options = OPTION_PAINT_CURSORS if self.args.cursor else 0
        self.send(copy, 0, u32(self.session, source, options))
        deadline = time.monotonic() + 5
        while not (self.configured or self.session_stopped):
            if time.monotonic() > deadline:
                die("the session never told its buffer constraints")
            self.pump(0.25)
        if self.session_stopped:
            die("the session was stopped at once (no monitor is on?)")

    def release_buffer(self):
        if self.buffer is not None:
            self.send(self.buffer, 0)
            self.buffer = None
        if self.view is not None:
            self.view.release()
            self.view = None
        if self.mem is not None:
            self.mem.close()
            self.mem = None

    def configure(self):
        width, height = self.size
        if WL_SHM_XRGB8888 in self.formats:
            fmt, self.pix_fmt = WL_SHM_XRGB8888, "bgr0"
        elif WL_SHM_ARGB8888 in self.formats:
            fmt, self.pix_fmt = WL_SHM_ARGB8888, "bgra"
        else:
            die("no Argb8888 / Xrgb8888 offered, got %r" % (self.formats,))
        self.release_buffer()
        stride = width * 4
        size = stride * height
        fd = os.memfd_create("desktop-record", os.MFD_CLOEXEC)
        os.ftruncate(fd, size)
        self.mem = mmap.mmap(fd, size)
        self.view = memoryview(self.mem)
        pool = self.alloc()
        self.send(self.shm, 0, u32(pool, size), fds=(fd,))
        self.buffer = self.alloc()
        self.send(pool, 0, u32(self.buffer) + i32(0, width, height, stride) + u32(fmt))
        self.send(pool, 1)
        os.close(fd)

    def segment_path(self):
        if self.segment == 1:
            return self.args.out
        base, ext = os.path.splitext(self.args.out)
        return "%s-%d%s" % (base, self.segment, ext)

    def start_encoder(self):
        self.segment += 1
        self.segment_frames = 0
        width, height = self.size
        path = self.segment_path()
        cmd = [
            "ffmpeg",
            "-y",
            "-loglevel",
            "error",
            "-nostats",
            "-f",
            "rawvideo",
            "-pix_fmt",
            self.pix_fmt,
            "-video_size",
            "%dx%d" % (width, height),
            "-use_wallclock_as_timestamps",
            "1",
            "-i",
            "-",
            "-vf",
            "fps=%s,scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p" % self.args.fps,
            "-c:v",
            self.args.codec,
        ]
        if self.args.codec in ("libx264", "libx265"):
            cmd += ["-preset", self.args.preset, "-crf", str(self.args.crf)]
        cmd += shlex.split(self.args.ffmpeg_args)
        cmd.append(path)
        self.encoder = subprocess.Popen(
            cmd, stdin=subprocess.PIPE, start_new_session=True
        )
        say("recording %dx%d at %s fps to %s" % (width, height, self.args.fps, path))

    def write_frame(self):
        try:
            self.encoder.stdin.write(self.view)
            self.encoder.stdin.flush()
        except OSError:
            code = self.encoder.wait()
            die("ffmpeg stopped (exit code %s), see its message above" % code)
        self.segment_frames += 1

    def stop_encoder(self):
        if self.encoder is None:
            return
        if self.segment_frames and self.view is not None:
            self.write_frame()
        try:
            self.encoder.stdin.close()
        except OSError:
            pass
        self.encoder.wait()
        self.encoder = None

    def request_frame(self):
        width, height = self.size
        self.frame = self.alloc()
        self.frame_state = None
        self.send(self.session, 0, u32(self.frame))
        self.send(self.frame, 1, u32(self.buffer))
        self.send(self.frame, 2, i32(0, 0, width, height))
        self.send(self.frame, 3)

    def abort_frame(self):
        if self.frame is not None:
            self.send(self.frame, 0)
            self.frame = None
            self.frame_state = None

    def finish_frame(self):
        state, self.frame_state = self.frame_state, None
        self.send(self.frame, 0)
        self.frame = None
        if state == "ready":
            self.failures = 0
            self.captured += 1
            self.write_frame()
            self.request_frame()
            return
        reason = state[1]
        if reason == "stopped":
            self.session_stopped = True
        elif reason == "buffer_constraints":
            return
        else:
            self.failures += 1
            if self.failures > MAX_FAILURES:
                die("the compositor keeps failing frames (%s)" % reason)
            time.sleep(0.5)
            self.request_frame()

    def rebuild(self):
        self.abort_frame()
        self.stop_encoder()
        self.configure()
        self.start_encoder()
        self.dirty = False
        self.request_frame()

    def report(self):
        now = time.monotonic()
        if self.args.quiet or now - self.reported_at < REPORT_EVERY:
            return
        rate = (self.captured - self.reported_frames) / (now - self.reported_at)
        say(
            "%5.0f s: %d frames captured, %.1f per second"
            % (now - self.started, self.captured, rate)
        )
        self.reported_at = now
        self.reported_frames = self.captured

    def run(self):
        self.connect()
        self.started = self.reported_at = time.monotonic()
        self.rebuild()
        while not self.stop_requested and not self.session_stopped:
            if (
                self.args.seconds
                and time.monotonic() - self.started >= self.args.seconds
            ):
                break
            self.pump(0.2)
            if self.dirty and self.configured:
                self.rebuild()
                continue
            if self.frame_state is not None:
                self.finish_frame()
            self.report()
        if self.session_stopped:
            say("the compositor ended the capture (no monitor left)")
        self.abort_frame()
        self.stop_encoder()
        self.release_buffer()
        elapsed = time.monotonic() - self.started
        say(
            "done: %d frames captured in %.1f s, %d file(s)"
            % (self.captured, elapsed, self.segment)
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument(
        "--out", default="/tmp/desktop-record.mp4", help="file to write"
    )
    parser.add_argument("--fps", type=int, default=30, help="frame rate of the file")
    parser.add_argument(
        "--seconds", type=float, default=0, help="stop after this long (0 = Ctrl-C)"
    )
    parser.add_argument(
        "--cursor", action="store_true", help="paint the pointer into the picture"
    )
    parser.add_argument("--codec", default="libx264", help="ffmpeg video encoder")
    parser.add_argument("--preset", default="ultrafast", help="x264/x265 preset")
    parser.add_argument(
        "--crf", type=int, default=23, help="x264/x265 quality, lower is better"
    )
    parser.add_argument(
        "--ffmpeg-args", default="", help="more ffmpeg options, before the file"
    )
    parser.add_argument("--quiet", action="store_true", help="no progress lines")
    args = parser.parse_args()
    if args.fps < 1:
        die("--fps must be at least 1")
    if shutil.which("ffmpeg") is None:
        die("ffmpeg is not in PATH")

    recorder = Recorder(args)

    def request_stop(signum, frame):
        recorder.stop_requested = True

    signal.signal(signal.SIGINT, request_stop)
    signal.signal(signal.SIGTERM, request_stop)
    recorder.run()


if __name__ == "__main__":
    main()
