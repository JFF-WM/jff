#!/usr/bin/env python3
"""Screen recorder for the whole desktop, or for one window. Plain Python 3, speaks the wire protocol itself.
The desktop is ext_desktop_image_capture_source_manager_v1, a window comes from ext-foreign-toplevel-list
and ext_foreign_toplevel_image_capture_source_manager_v1. Two ways to encode:

GPU (the default when it can): jff draws every monitor into a dmabuf that this script allocated
on the GPU (GBM), and jff-desktop-encode, a small native helper, imports that dmabuf into VAAPI,
converts it to NV12 and encodes it on the GPU. No pixel is read back or copied on the CPU. Build
the helper once (tools/desktop-record/desktop-encode, `make`). Needs a VAAPI GPU (Mesa AMD / Intel) and an ffmpeg
with VAAPI. If anything on this path does not work, the script says why and carries on with the
CPU path, unless --gpu on.

CPU: the picture is read back into a wl_shm buffer and piped into the ffmpeg binary. A big desktop
costs a lot (4480x1080 is about 19 MB a frame), so use a fast preset.

jff only answers a frame when something on the screen changed, so a still desktop sends nothing:
the encoder gets wall clock timestamps and repeats the last frame to keep a steady frame rate.
When the recording stops the last frame is held once more, so a still screen at the end is not
cut off.

    python3 tools/desktop-record/desktop-record.py                          # /tmp/desktop-record.mp4 until Ctrl-C
    python3 tools/desktop-record/desktop-record.py --seconds 10 --out /tmp/a.mp4
    python3 tools/desktop-record/desktop-record.py --fps 60 --cursor
    python3 tools/desktop-record/desktop-record.py --gpu on --codec hevc_vaapi --crf 26
    python3 tools/desktop-record/desktop-record.py --gpu off --codec libx265 --crf 28 --preset veryfast
    python3 tools/desktop-record/desktop-record.py --linear                 # if the GPU won't import tiled buffers
    python3 tools/desktop-record/desktop-record.py --list-windows           # the open windows and their ids
    python3 tools/desktop-record/desktop-record.py --window 42 --seconds 10 --out /tmp/w.mp4
    python3 tools/desktop-record/desktop-record.py --app-id foot --title build

--crf is the quality of both paths (the quantizer of the VAAPI encoders), lower is better.
--ffmpeg-args and --preset are for the CPU path only. A line with the rate is printed every 5
seconds (--quiet turns it off).

When a monitor is added, removed or changed, the size of the picture changes: the file is
closed and a new one is started, with -2, -3, ... in its name. The recording ends when the
last monitor goes away. Audio (--audio) is recorded on the GPU path only.

Window mode (--window ID, --app-id APP, --title TEXT; --list-windows prints the ids): the picture is
that window alone on a transparent background, wherever it is (another workspace, covered by another
window), without the cursor. The recording ends when the window closes. A resize changes the size of
the picture, so it starts a new file like a monitor change does. The GPU path and --audio need a jff
that offers dmabuf for window sources, else the window is recorded on the CPU path.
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
WINDOW_MANAGER = "ext_foreign_toplevel_image_capture_source_manager_v1"
TOPLEVEL_LIST = "ext_foreign_toplevel_list_v1"
COPY_MANAGER = "ext_image_copy_capture_manager_v1"
DMABUF_MANAGER = "zwp_linux_dmabuf_v1"
FOURCC_ARGB8888, FOURCC_XRGB8888 = 0x34325241, 0x34325258
DRM_MODIFIER_LINEAR = 0
GBM_BO_USE_RENDERING = 1 << 2
RING = 3
REPORT_EVERY = 5.0
MAX_FAILURES = 10

HELPER_MAGIC = 0x4A464631
MSG_SETUP, MSG_FRAME, MSG_STOP = 1, 2, 3
SETUP_FORMAT = "<9IQ4I4I32s128s1024s256s"
FRAME_FORMAT = "<IIQ"
GPU_CODECS = {"libx264": "h264_vaapi", "libx265": "hevc_vaapi"}
HELPER_TIMEOUT = 10.0


class GpuError(Exception):
    """The GPU path can't be used (the CPU path can still be)."""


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


class Gbm:
    """The few libgbm calls that make a dmabuf, through ctypes."""

    def __init__(self, node):
        import ctypes
        import ctypes.util

        name = ctypes.util.find_library("gbm") or "libgbm.so.1"
        try:
            lib = ctypes.CDLL(name)
        except OSError as err:
            raise GpuError("libgbm is not available: %s" % err)
        self.c = ctypes
        self.lib = lib
        vp, u32, u64 = ctypes.c_void_p, ctypes.c_uint32, ctypes.c_uint64
        lib.gbm_create_device.restype = vp
        lib.gbm_create_device.argtypes = [ctypes.c_int]
        lib.gbm_device_destroy.argtypes = [vp]
        self.modifiers2 = hasattr(lib, "gbm_bo_create_with_modifiers2")
        if self.modifiers2:
            lib.gbm_bo_create_with_modifiers2.restype = vp
            lib.gbm_bo_create_with_modifiers2.argtypes = [
                vp,
                u32,
                u32,
                u32,
                ctypes.POINTER(u64),
                ctypes.c_uint,
                u32,
            ]
        lib.gbm_bo_create_with_modifiers.restype = vp
        lib.gbm_bo_create_with_modifiers.argtypes = [
            vp,
            u32,
            u32,
            u32,
            ctypes.POINTER(u64),
            ctypes.c_uint,
        ]
        lib.gbm_bo_get_fd.restype = ctypes.c_int
        lib.gbm_bo_get_fd.argtypes = [vp]
        lib.gbm_bo_get_plane_count.restype = ctypes.c_int
        lib.gbm_bo_get_plane_count.argtypes = [vp]
        lib.gbm_bo_get_stride_for_plane.restype = u32
        lib.gbm_bo_get_stride_for_plane.argtypes = [vp, ctypes.c_int]
        lib.gbm_bo_get_offset.restype = u32
        lib.gbm_bo_get_offset.argtypes = [vp, ctypes.c_int]
        lib.gbm_bo_get_modifier.restype = u64
        lib.gbm_bo_get_modifier.argtypes = [vp]
        lib.gbm_bo_destroy.argtypes = [vp]
        self.node = node
        self.fd = os.open(node, os.O_RDWR | os.O_CLOEXEC)
        self.dev = lib.gbm_create_device(self.fd)
        if not self.dev:
            os.close(self.fd)
            raise GpuError("gbm could not open %s" % node)

    def create(self, width, height, fmt, modifiers):
        array_type = self.c.c_uint64 * len(modifiers)
        mods = array_type(*modifiers)
        if self.modifiers2:
            bo = self.lib.gbm_bo_create_with_modifiers2(
                self.dev, width, height, fmt, mods, len(modifiers), GBM_BO_USE_RENDERING
            )
        else:
            bo = self.lib.gbm_bo_create_with_modifiers(
                self.dev, width, height, fmt, mods, len(modifiers)
            )
        if not bo:
            raise GpuError("gbm could not allocate a %dx%d buffer" % (width, height))
        return bo

    def destroy(self, bo):
        self.lib.gbm_bo_destroy(bo)

    def close(self):
        self.lib.gbm_device_destroy(self.dev)
        os.close(self.fd)


def render_node(dev_bytes):
    """The /dev/dri/renderD* node that the dev_t jff sent belongs to."""
    if len(dev_bytes) < 8:
        raise GpuError("jff sent no usable render device")
    dev = int.from_bytes(dev_bytes[:8], sys.byteorder)
    try:
        names = sorted(os.listdir("/dev/dri"))
    except OSError as err:
        raise GpuError("can't list /dev/dri: %s" % err)
    for name in names:
        path = os.path.join("/dev/dri", name)
        try:
            if os.stat(path).st_rdev == dev:
                return path
        except OSError:
            continue
    raise GpuError("no node in /dev/dri is the device jff draws on")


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
        self.window_mode = bool(args.window or args.app_id or args.title)
        self.toplevels = None
        self.handles = {}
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
        self.dma_device = None
        self.dma_formats = {}
        self.dmabuf = None
        self.gpu_allowed = args.gpu != "off"
        self.gpu_active = False
        self.gbm = None
        self.buffers = []
        self.ring = 0
        self.helper = None
        self.helper_sock = None
        self.segment_started = None
        self.segment_open = False
        self.first_ack_pending = False
        self.dma_fourcc = None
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
        elif obj == self.toplevels and opcode == 0:
            (handle,) = struct.unpack_from("<I", body)
            self.handles[handle] = {
                "identifier": "",
                "app_id": "",
                "title": "",
                "done": False,
                "closed": False,
            }
        elif obj in self.handles:
            self.on_handle(self.handles[obj], opcode, body)
        elif obj == self.session:
            self.on_session(opcode, body)
        elif obj == self.frame:
            self.on_frame(opcode, body)

    def on_handle(self, info, opcode, body):
        if opcode == 0:
            info["closed"] = True
        elif opcode == 1:
            info["done"] = True
        elif opcode == 2:
            info["title"] = read_string(body, 0)[0]
        elif opcode == 3:
            info["app_id"] = read_string(body, 0)[0]
        elif opcode == 4:
            info["identifier"] = read_string(body, 0)[0]

    def on_session(self, opcode, body):
        if opcode == 0:
            self.size = struct.unpack_from("<II", body)
            self.formats = []
            self.dma_device = None
            self.dma_formats = {}
            self.configured = False
            self.dirty = True
        elif opcode == 1:
            (fmt,) = struct.unpack_from("<I", body)
            self.formats.append(fmt)
        elif opcode == 2:
            (length,) = struct.unpack_from("<I", body)
            self.dma_device = bytes(body[4 : 4 + length])
        elif opcode == 3:
            (fmt,) = struct.unpack_from("<I", body)
            (length,) = struct.unpack_from("<I", body, 4)
            count = length // 8
            self.dma_formats[fmt] = list(struct.unpack_from("<%dQ" % count, body, 8))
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

    def window_list(self):
        """The open windows (handles that are complete and not closed), by id."""
        windows = []
        for handle, info in self.handles.items():
            if info["done"] and not info["closed"]:
                ident = info["identifier"]
                windows.append(dict(info, handle=handle, id=ident.removeprefix("jff-")))
        return windows

    def load_windows(self):
        """Bind the toplevel list and wait until every window has told what it is."""
        self.toplevels = self.bind(TOPLEVEL_LIST, 1)
        # A handle's events end with `done`, which comes after the `toplevel` that made it.
        for _ in range(3):
            self.roundtrip()

    def pick_window(self):
        """The handle of the one window the options choose, or stop saying why not."""
        args = self.args
        windows = self.window_list()
        found = [
            w
            for w in windows
            if (not args.window or w["id"] == args.window.strip().removeprefix("jff-"))
            and (not args.app_id or w["app_id"] == args.app_id)
            and (not args.title or args.title.lower() in w["title"].lower())
        ]
        if not found:
            die("no window matches\n" + format_windows(windows))
        if len(found) > 1:
            die(
                "more than one window matches, choose one with --window ID\n"
                + format_windows(found)
            )
        return found[0]["handle"]

    def list_windows(self):
        self.send(DISPLAY, 1, u32(REGISTRY))
        self.roundtrip()
        if TOPLEVEL_LIST not in self.globals:
            die("the compositor does not advertise %s" % TOPLEVEL_LIST)
        self.load_windows()
        print(format_windows(self.window_list()))

    def connect(self):
        self.send(DISPLAY, 1, u32(REGISTRY))
        self.roundtrip()
        needed = (DESKTOP_MANAGER, COPY_MANAGER, "wl_shm")
        if self.window_mode:
            needed = (TOPLEVEL_LIST, WINDOW_MANAGER, COPY_MANAGER, "wl_shm")
        for interface in needed:
            if interface not in self.globals:
                die("the compositor does not advertise %s" % interface)
        self.shm = self.bind("wl_shm", 1)
        if DMABUF_MANAGER in self.globals and self.globals[DMABUF_MANAGER][0][1] >= 2:
            self.dmabuf = self.bind(DMABUF_MANAGER, 3)
        if self.window_mode:
            self.load_windows()
            handle = self.pick_window()
            manager = self.bind(WINDOW_MANAGER, 1)
        else:
            manager = self.bind(DESKTOP_MANAGER, 1)
        copy = self.bind(COPY_MANAGER, 1)
        source = self.alloc()
        if self.window_mode:
            self.send(manager, 0, u32(source, handle))
        else:
            self.send(manager, 0, u32(source))
        self.session = self.alloc()
        options = OPTION_PAINT_CURSORS if self.args.cursor else 0
        if self.window_mode and self.args.cursor:
            # The cursor is not part of a window's picture, so there is nothing to paint.
            say("desktop-record: --cursor is ignored, a window picture has no cursor")
            options = 0
        self.send(copy, 0, u32(self.session, source, options))
        deadline = time.monotonic() + 5
        while not (self.configured or self.session_stopped):
            if time.monotonic() > deadline:
                die("the session never told its buffer constraints")
            self.pump(0.25)
        if self.session_stopped:
            if self.window_mode:
                die(
                    "the session was stopped at once (the window has nothing on screen "
                    "yet, or was closed)"
                )
            die("the session was stopped at once (no monitor is on?)")

    def release_buffer(self):
        for entry in self.buffers:
            self.send(entry["id"], 0)
            self.gbm.destroy(entry["bo"])
            os.close(entry["fd"])
        self.buffers = []
        if self.gbm is not None:
            self.gbm.close()
            self.gbm = None
        if self.buffer is not None:
            self.send(self.buffer, 0)
            self.buffer = None
        if self.view is not None:
            self.view.release()
            self.view = None
        if self.mem is not None:
            self.mem.close()
            self.mem = None

    def make_dmabufs(self):
        """RING dmabufs on the GPU jff draws on, as wl_buffers, in a format and modifier it offers."""
        width, height = self.size
        if self.dmabuf is None or self.dma_device is None:
            raise GpuError(
                "jff offers no dmabuf for the window (is it the TTY backend, and does "
                "this jff offer dmabuf for window sources?)"
                if self.window_mode
                else "jff offers no dmabuf for the desktop (is it the TTY backend?)"
            )
        fmt = next(
            (f for f in (FOURCC_XRGB8888, FOURCC_ARGB8888) if f in self.dma_formats),
            None,
        )
        if fmt is None:
            raise GpuError("no Argb8888 / Xrgb8888 dmabuf format offered")
        modifiers = self.dma_formats[fmt]
        if self.args.linear:
            modifiers = [m for m in modifiers if m == DRM_MODIFIER_LINEAR]
            if not modifiers:
                raise GpuError("jff does not offer a linear modifier")
        self.gbm = Gbm(render_node(self.dma_device))
        self.pix_fmt = None
        self.dma_fourcc = fmt
        for _ in range(RING):
            bo = self.gbm.create(width, height, fmt, modifiers)
            fd = self.gbm.lib.gbm_bo_get_fd(bo)
            if fd < 0:
                raise GpuError("gbm could not export a buffer")
            planes = self.gbm.lib.gbm_bo_get_plane_count(bo)
            modifier = self.gbm.lib.gbm_bo_get_modifier(bo)
            layout = [
                (
                    self.gbm.lib.gbm_bo_get_offset(bo, p),
                    self.gbm.lib.gbm_bo_get_stride_for_plane(bo, p),
                )
                for p in range(planes)
            ]
            params = self.alloc()
            self.send(self.dmabuf, 1, u32(params))
            for p, (offset, stride) in enumerate(layout):
                self.send(
                    params,
                    1,
                    u32(p, offset, stride, modifier >> 32, modifier & 0xFFFFFFFF),
                    fds=(fd,),
                )
            buffer = self.alloc()
            self.send(params, 3, u32(buffer, width, height, fmt, 0))
            self.send(params, 0)
            self.buffers.append(
                {
                    "bo": bo,
                    "fd": fd,
                    "id": buffer,
                    "layout": layout,
                    "modifier": modifier,
                }
            )
        self.ring = 0

    def configure(self):
        width, height = self.size
        self.release_buffer()
        if self.gpu_allowed:
            try:
                self.make_dmabufs()
                self.gpu_active = True
                return
            except GpuError:
                self.release_buffer()
                self.gpu_active = False
                raise
        self.gpu_active = False
        if WL_SHM_XRGB8888 in self.formats:
            fmt, self.pix_fmt = WL_SHM_XRGB8888, "bgr0"
        elif WL_SHM_ARGB8888 in self.formats:
            fmt, self.pix_fmt = WL_SHM_ARGB8888, "bgra"
        else:
            die("no Argb8888 / Xrgb8888 offered, got %r" % (self.formats,))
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

    def segment_path(self, number):
        if number == 1:
            return self.args.out
        base, ext = os.path.splitext(self.args.out)
        return "%s-%d%s" % (base, number, ext)

    def gpu_codec(self):
        codec = self.args.codec
        if codec is None:
            return "hevc_vaapi" if max(self.size) > 4096 else "h264_vaapi"
        if codec.endswith("_vaapi"):
            return codec
        return GPU_CODECS.get(codec)

    def find_helper(self):
        here = os.path.dirname(os.path.abspath(__file__))
        candidates = [
            self.args.encoder,
            os.path.join(here, "desktop-encode", "jff-desktop-encode"),
            shutil.which("jff-desktop-encode"),
        ]
        for path in candidates:
            if path and os.access(path, os.X_OK):
                return path
        raise GpuError(
            "jff-desktop-encode is not built (cd tools/desktop-record/desktop-encode && make)"
        )

    def helper_reply(self, what):
        self.helper_sock.settimeout(HELPER_TIMEOUT)
        try:
            data = self.helper_sock.recv(1024)
        except OSError as err:
            raise GpuError("%s: %s" % (what, err))
        text = data.decode(errors="replace").strip()
        if not text:
            raise GpuError("%s: the encoder helper exited" % what)
        return text

    def start_helper(self):
        codec = self.gpu_codec()
        if codec is None:
            raise GpuError("--codec %s has no VAAPI encoder" % self.args.codec)
        helper = self.find_helper()
        width, height = self.size
        first = self.buffers[0]
        layout = list(first["layout"]) + [(0, 0)] * (4 - len(first["layout"]))
        out = self.segment_path(self.segment + 1)
        message = struct.pack(
            SETUP_FORMAT,
            MSG_SETUP,
            HELPER_MAGIC,
            width,
            height,
            self.dma_fourcc,
            len(self.buffers),
            len(first["layout"]),
            self.args.fps,
            self.args.crf,
            first["modifier"],
            *[offset for offset, _ in layout],
            *[stride for _, stride in layout],
            codec.encode(),
            self.gbm.node.encode(),
            out.encode(),
            (self.args.audio or "").encode(),
        )
        parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        try:
            self.helper = subprocess.Popen(
                [helper, str(child.fileno())],
                pass_fds=(child.fileno(),),
                start_new_session=True,
            )
        finally:
            child.close()
        self.helper_sock = parent
        fds = array.array("i", [entry["fd"] for entry in self.buffers])
        parent.sendmsg([message], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, fds)])
        reply = self.helper_reply("starting the GPU encoder")
        if not reply.startswith("OK"):
            raise GpuError(reply.removeprefix("ERR ").strip())
        self.segment += 1
        self.segment_open = True
        self.segment_frames = 0
        self.segment_started = time.monotonic()
        self.first_ack_pending = True
        say(
            "recording %dx%d at %s fps to %s (GPU: %s)"
            % (width, height, self.args.fps, out, codec)
        )

    def start_encoder(self):
        if self.gpu_active:
            self.start_helper()
            return
        self.segment += 1
        self.segment_frames = 0
        width, height = self.size
        path = self.segment_path(self.segment)
        codec = self.args.codec or "libx264"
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
            codec,
        ]
        if codec in ("libx264", "libx265"):
            cmd += ["-preset", self.args.preset, "-crf", str(self.args.crf)]
        cmd += shlex.split(self.args.ffmpeg_args)
        cmd.append(path)
        self.encoder = subprocess.Popen(
            cmd, stdin=subprocess.PIPE, start_new_session=True
        )
        say("recording %dx%d at %s fps to %s" % (width, height, self.args.fps, path))

    def write_frame(self):
        if self.gpu_active:
            self.write_gpu_frame()
            return
        try:
            self.encoder.stdin.write(self.view)
            self.encoder.stdin.flush()
        except OSError:
            code = self.encoder.wait()
            die("ffmpeg stopped (exit code %s), see its message above" % code)
        self.segment_frames += 1

    def write_gpu_frame(self):
        ts = int((time.monotonic() - self.segment_started) * 1e6)
        try:
            self.helper_sock.send(struct.pack(FRAME_FORMAT, MSG_FRAME, self.ring, ts))
        except OSError:
            raise GpuError("the GPU encoder stopped")
        self.segment_frames += 1
        self.ring = (self.ring + 1) % len(self.buffers)
        if self.first_ack_pending:
            # The first frame shows whether the GPU can take these buffers at all.
            reply = self.helper_reply("encoding the first frame")
            if not reply.startswith("OK"):
                raise GpuError(reply.removeprefix("ERR ").strip())
            self.first_ack_pending = False

    def stop_helper(self):
        if self.helper is None:
            return
        ts = int((time.monotonic() - self.segment_started) * 1e6)
        try:
            self.helper_sock.send(struct.pack(FRAME_FORMAT, MSG_STOP, 0, ts))
            self.helper_sock.settimeout(30)
            self.helper_sock.recv(1024)
        except OSError:
            pass
        self.helper_sock.close()
        self.helper_sock = None
        self.segment_open = False
        try:
            self.helper.wait(timeout=30)
        except subprocess.TimeoutExpired:
            self.helper.kill()
        self.helper = None

    def stop_encoder(self):
        if self.helper is not None:
            self.stop_helper()
            return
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

    def drop_gpu(self, err):
        """The GPU path failed: say why and go on with the CPU path (for --gpu on: stop)."""
        if self.args.gpu == "on":
            die("the GPU path does not work: %s" % err)
        say("desktop-record: GPU path not used (%s), recording on the CPU" % err)
        if self.helper is not None:
            self.helper.kill()
            self.helper.wait()
            self.helper = None
            if self.helper_sock is not None:
                self.helper_sock.close()
                self.helper_sock = None
            if self.segment_open:
                path = self.segment_path(self.segment)
                self.segment -= 1
                self.segment_open = False
                try:
                    os.unlink(path)
                except OSError:
                    pass
        self.release_buffer()
        self.gpu_allowed = False
        self.gpu_active = False

    def request_frame(self):
        width, height = self.size
        self.frame = self.alloc()
        self.frame_state = None
        self.send(self.session, 0, u32(self.frame))
        buffer = self.buffers[self.ring]["id"] if self.gpu_active else self.buffer
        self.send(self.frame, 1, u32(buffer))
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
        while True:
            try:
                self.configure()
                self.start_encoder()
                break
            except GpuError as err:
                self.drop_gpu(err)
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
                try:
                    self.finish_frame()
                except GpuError as err:
                    self.drop_gpu(err)
                    self.rebuild()
            self.report()
        if self.session_stopped:
            if self.window_mode:
                say("the window was closed, the capture ended")
            else:
                say("the compositor ended the capture (no monitor left)")
        self.abort_frame()
        self.stop_encoder()
        self.release_buffer()
        elapsed = time.monotonic() - self.started
        say(
            "done: %d frames captured in %.1f s, %d file(s)"
            % (self.captured, elapsed, self.segment)
        )


def format_windows(windows):
    """One line per window: id, app id and title. Says so when there is none."""
    if not windows:
        return "no windows are open"
    return "\n".join(
        "%-8s %-24s %s" % (w["id"], w["app_id"][:24], w["title"]) for w in windows
    )


def main():
    parser = argparse.ArgumentParser(
        description=__doc__.split("\n")[0],
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="""window mode (the picture is that window alone, without the cursor):
  desktop-record.py --list-windows
  desktop-record.py --window 42 --seconds 10 --out /tmp/w.mp4
  desktop-record.py --app-id foot --title build --gpu on""",
    )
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
    parser.add_argument(
        "--gpu",
        choices=("auto", "on", "off"),
        default="auto",
        help="encode on the GPU (auto: when it works, else the CPU; on: or stop)",
    )
    parser.add_argument(
        "--linear",
        action="store_true",
        help="GPU path: linear buffers only, for a GPU that won't import tiled ones",
    )
    parser.add_argument(
        "--encoder",
        default="",
        help="path of jff-desktop-encode (default: next to this script)",
    )
    parser.add_argument(
        "--codec",
        default=None,
        help="video encoder (default h264_vaapi on the GPU, hevc_vaapi above 4096 pixels, libx264 on the CPU)",
    )
    parser.add_argument(
        "--audio",
        default="",
        metavar="SOURCE",
        help="GPU path: also record this PulseAudio/PipeWire source (default, or a "
        "name from `pactl list sources short`, such as SINK.monitor for the sound "
        "of the desktop)",
    )
    parser.add_argument("--preset", default="ultrafast", help="x264/x265 preset")
    parser.add_argument(
        "--crf",
        type=int,
        default=23,
        help="quality (x264/x265 CRF, VAAPI quantizer), lower is better",
    )
    parser.add_argument(
        "--ffmpeg-args", default="", help="more ffmpeg options, before the file"
    )
    parser.add_argument(
        "--list-windows",
        action="store_true",
        help="print the open windows (id, app id, title) and exit",
    )
    parser.add_argument(
        "--window",
        default="",
        metavar="ID",
        help="record the window with this id (42 or jff-42, see --list-windows)",
    )
    parser.add_argument(
        "--app-id", default="", help="record the window with this app id (exact)"
    )
    parser.add_argument(
        "--title",
        default="",
        help="record the window whose title contains this text (any case)",
    )
    parser.add_argument("--quiet", action="store_true", help="no progress lines")
    args = parser.parse_args()
    if args.list_windows:
        Recorder(args).list_windows()
        return
    if args.fps < 1:
        die("--fps must be at least 1")
    if args.gpu != "on" and shutil.which("ffmpeg") is None:
        die("ffmpeg is not in PATH (needed for the CPU path; --gpu on does without)")

    recorder = Recorder(args)

    def request_stop(signum, frame):
        recorder.stop_requested = True

    signal.signal(signal.SIGINT, request_stop)
    signal.signal(signal.SIGTERM, request_stop)
    recorder.run()


if __name__ == "__main__":
    main()
