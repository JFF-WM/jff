"""Test client for xx-keyboard-filter-v1, plain Python (3.9+), speaks the wire protocol itself.

Run it inside the jff session (WAYLAND_DISPLAY set; nested winit is fine). Three connections:

  app    a small window with a zwp_text_input_v3 that enables itself, and its own wl_keyboard:
         what it receives is what "the application" sees.
  im     an xx_input_method_v1 that binds a second wl_keyboard with xx_keyboard_filter_v1 and
         answers every key with consume or passthrough.
  vkbd   a zwp_virtual_keyboard_v1 that types the test keys (same road as a real keyboard).

Default: automated checks, prints PASS/FAIL, exit code 1 on any FAIL.
`--manual`: no virtual keyboard, type on the real one into the window. The filter consumes
q, w and e and passes everything else; both sides print what they get. Ctrl+C to quit.

Assumptions that could not be checked against the XML of xx-input-method-v2 (it lives in the
wayland-protocols-experimental crate): the opcode of `get_input_method` on the manager and the
opcodes of the `activate`/`deactivate` events. They are the constants below; if every check
fails at once with a protocol error right after the first request, look there first.
"""

import os
import select
import socket
import struct
import sys
import time

IM_GET_INPUT_METHOD = 0
IM_EVENT_ACTIVATE, IM_EVENT_DEACTIVATE = 0, 1

KEY_A, KEY_B, KEY_C, KEY_Q, KEY_W, KEY_E = 30, 48, 46, 16, 17, 18
CONSUME, PASSTHROUGH = 0, 1
ALREADY_BOUND = 1

WAIT = 2.0
QUIET = 0.3

EVENTS = {
    "wl_display": {0: ("error", "ous"), 1: ("delete_id", "u")},
    "wl_registry": {0: ("global", "usu")},
    "wl_callback": {0: ("done", "u")},
    "wl_seat": {0: ("capabilities", "u"), 1: ("name", "s")},
    "xdg_wm_base": {0: ("ping", "u")},
    "xdg_surface": {0: ("configure", "u")},
    "xdg_toplevel": {0: ("configure", "iia"), 1: ("close", "")},
    "wl_keyboard": {
        0: ("keymap", "ufu"),
        1: ("enter", "uoa"),
        2: ("leave", "uo"),
        3: ("key", "uuuu"),
        4: ("modifiers", "uuuuu"),
        5: ("repeat_info", "ii"),
    },
    "zwp_text_input_v3": {
        0: ("enter", "o"),
        1: ("leave", "o"),
        5: ("done", "u"),
    },
    "xx_input_method_v1": {
        IM_EVENT_ACTIVATE: ("activate", ""),
        IM_EVENT_DEACTIVATE: ("deactivate", ""),
    },
}


def pad(data):
    return data + b"\0" * (-len(data) % 4)


def string(text):
    raw = text.encode() + b"\0"
    return struct.pack("<I", len(raw)) + pad(raw)


class Ev:
    def __init__(self, obj, iface, name, args):
        self.obj, self.iface, self.name, self.args = obj, iface, name, args

    def __repr__(self):
        return "%s#%d.%s%r" % (self.iface, self.obj, self.name, self.args)


class Client:
    def __init__(self, label):
        self.label = label
        runtime = os.environ.get("XDG_RUNTIME_DIR", "/run/user/%d" % os.getuid())
        name = os.environ.get("WAYLAND_DISPLAY", "wayland-0")
        path = name if os.path.isabs(name) else os.path.join(runtime, name)
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)
        self.buf = b""
        self.fds = []
        self.objs = {1: "wl_display"}
        self.next_id = 2
        self.events = []
        self.error = None
        self.closed = False
        self.keymap = None
        self.text_input = None
        self.globals = {}
        self.registry = self.new("wl_registry")
        self.send(1, 1, struct.pack("<I", self.registry))
        CLIENTS.append(self)
        self.roundtrip()

    def new(self, iface):
        oid = self.next_id
        self.next_id += 1
        self.objs[oid] = iface
        return oid

    def send(self, obj, opcode, payload=b"", fds=()):
        data = struct.pack("<II", obj, ((8 + len(payload)) << 16) | opcode) + payload
        if fds:
            socket.send_fds(self.sock, [data], list(fds))
        else:
            self.sock.sendall(data)

    def bind(self, iface, max_version):
        if iface not in self.globals:
            return None
        name, version = self.globals[iface]
        oid = self.new(iface)
        self.send(
            self.registry,
            0,
            struct.pack("<I", name)
            + string(iface)
            + struct.pack("<II", min(version, max_version), oid),
        )
        return oid

    def roundtrip(self):
        cb = self.new("wl_callback")
        self.send(1, 0, struct.pack("<I", cb))
        deadline = time.monotonic() + WAIT * 2
        while time.monotonic() < deadline:
            pump_all(0.05)
            if self.take(cb, "done"):
                return
            if self.closed:
                return
        sys.exit("%s: roundtrip timed out" % self.label)

    def read(self):
        data, fds, _, _ = socket.recv_fds(self.sock, 65536, 16)
        if not data and not fds:
            self.closed = True
            return
        self.buf += data
        self.fds += fds
        while len(self.buf) >= 8:
            obj, word = struct.unpack_from("<II", self.buf)
            size, opcode = word >> 16, word & 0xFFFF
            if len(self.buf) < size:
                break
            body, self.buf = self.buf[8:size], self.buf[size:]
            self.dispatch(obj, opcode, body)

    def decode(self, kinds, body):
        out, at = [], 0
        for kind in kinds:
            if kind in "uo":
                out.append(struct.unpack_from("<I", body, at)[0])
                at += 4
            elif kind == "i":
                out.append(struct.unpack_from("<i", body, at)[0])
                at += 4
            elif kind in "sa":
                (n,) = struct.unpack_from("<I", body, at)
                raw = body[at + 4 : at + 4 + n]
                out.append(
                    raw[:-1].decode(errors="replace") if kind == "s" and n else raw
                )
                at += 4 + ((n + 3) & ~3)
            elif kind == "f":
                out.append(self.fds.pop(0))
        return tuple(out)

    def dispatch(self, obj, opcode, body):
        iface = self.objs.get(obj, "?")
        name, kinds = EVENTS.get(iface, {}).get(opcode, ("event%d" % opcode, None))
        args = self.decode(kinds, body) if kinds is not None else (body,)
        ev = Ev(obj, iface, name, args)
        if iface == "wl_registry" and name == "global":
            self.globals[args[1]] = (args[0], args[2])
        elif iface == "wl_display" and name == "error":
            self.error = args
        elif iface == "xdg_wm_base" and name == "ping":
            self.send(obj, 3, struct.pack("<I", args[0]))
        elif iface == "xdg_surface" and name == "configure":
            self.send(obj, 4, struct.pack("<I", args[0]))
        elif iface == "wl_keyboard" and name == "keymap":
            if self.keymap is None:
                self.keymap = (args[1], args[2])
            else:
                os.close(args[1])
        elif (
            iface == "zwp_text_input_v3" and name == "enter" and obj == self.text_input
        ):
            self.send(obj, 1)
            self.send(obj, 7)
        self.events.append(ev)

    def take(self, obj, name):
        hits = [e for e in self.events if e.obj == obj and e.name == name]
        self.events = [e for e in self.events if not (e.obj == obj and e.name == name)]
        return hits


CLIENTS = []


def pump_all(timeout):
    live = [c for c in CLIENTS if not c.closed]
    if not live:
        time.sleep(timeout)
        return
    ready, _, _ = select.select([c.sock for c in live], [], [], timeout)
    for c in live:
        if c.sock in ready:
            c.read()
    for c in live:
        if c.error and not getattr(c, "error_ok", False):
            obj, code, message = c.error
            sys.exit(
                "%s: protocol error on %s#%d code %d: %s"
                % (c.label, c.objs.get(obj), obj, code, message)
            )


def wait_for(client, obj, name, timeout=WAIT):
    deadline = time.monotonic() + timeout
    while True:
        hits = client.take(obj, name)
        if hits:
            return hits
        if time.monotonic() >= deadline:
            return []
        pump_all(0.05)


def quiet(client, obj, name, window=QUIET):
    deadline = time.monotonic() + window
    hits = []
    while time.monotonic() < deadline:
        pump_all(0.05)
        hits += client.take(obj, name)
    return hits


class Fixture:
    pass


def make_window(app, fx):
    comp = app.bind("wl_compositor", 4)
    shm = app.bind("wl_shm", 1)
    wm = app.bind("xdg_wm_base", 1)
    fx.app_seat = app.bind("wl_seat", 7)
    tim = app.bind("zwp_text_input_manager_v3", 1)
    missing = [
        n
        for n, v in (
            ("wl_compositor", comp),
            ("wl_shm", shm),
            ("xdg_wm_base", wm),
            ("wl_seat", fx.app_seat),
            ("zwp_text_input_manager_v3", tim),
        )
        if v is None
    ]
    if missing:
        sys.exit("jff does not advertise: " + ", ".join(missing))

    fx.app_kb = app.new("wl_keyboard")
    app.send(fx.app_seat, 1, struct.pack("<I", fx.app_kb))

    surface = app.new("wl_surface")
    app.send(comp, 0, struct.pack("<I", surface))
    xdg = app.new("xdg_surface")
    app.send(wm, 2, struct.pack("<II", xdg, surface))
    top = app.new("xdg_toplevel")
    app.send(xdg, 1, struct.pack("<I", top))
    app.send(top, 2, string("xx-keyboard-filter-client"))
    app.send(surface, 6)
    if not wait_for(app, xdg, "configure"):
        sys.exit("no configure for the test window")

    w = h = 64
    pool_size = w * h * 4
    fd = os.memfd_create("xx-keyboard-filter-client")
    os.ftruncate(fd, pool_size)
    os.write(fd, b"\xff" * pool_size)
    pool = app.new("wl_shm_pool")
    app.send(shm, 0, struct.pack("<Ii", pool, pool_size), fds=[fd])
    os.close(fd)
    buffer = app.new("wl_buffer")
    app.send(pool, 0, struct.pack("<IiiiiI", buffer, 0, w, h, w * 4, 0))
    app.send(surface, 1, struct.pack("<Iii", buffer, 0, 0))
    app.send(surface, 6)

    fx.ti = app.new("zwp_text_input_v3")
    app.text_input = fx.ti
    app.send(tim, 1, struct.pack("<II", fx.ti, fx.app_seat))
    app.roundtrip()

    print(
        "waiting for the test window to get the keyboard (click it if it does not)..."
    )
    if not wait_for(app, fx.app_kb, "enter", 20.0):
        sys.exit("the test window never got keyboard focus")


def make_input_method(im, fx):
    comp = im.bind("wl_compositor", 4)
    seat = im.bind("wl_seat", 7)
    manager = im.bind("xx_input_method_manager_v2", 1)
    fx.filter_manager = im.bind("xx_keyboard_filter_manager_v1", 1)
    if manager is None:
        sys.exit("jff does not advertise xx_input_method_manager_v2")
    if fx.filter_manager is None:
        sys.exit("jff does not advertise xx_keyboard_filter_manager_v1")
    fx.im = im.new("xx_input_method_v1")
    im.send(manager, IM_GET_INPUT_METHOD, struct.pack("<II", seat, fx.im))
    fx.im_kb = im.new("wl_keyboard")
    im.send(seat, 1, struct.pack("<I", fx.im_kb))
    fx.dummy = im.new("wl_surface")
    im.send(comp, 0, struct.pack("<I", fx.dummy))
    fx.im_seat = seat
    bind_filter(im, fx)


def bind_filter(im, fx):
    fx.filter = im.new("xx_keyboard_filter_v1")
    im.send(
        fx.filter_manager,
        0,
        struct.pack("<IIII", fx.im_kb, fx.im, fx.dummy, fx.filter),
    )


def make_virtual_keyboard(vk, fx, app):
    seat = vk.bind("wl_seat", 7)
    manager = vk.bind("zwp_virtual_keyboard_manager_v1", 1)
    if manager is None:
        sys.exit("jff does not advertise zwp_virtual_keyboard_manager_v1")
    fx.vk = vk.new("zwp_virtual_keyboard_v1")
    vk.send(manager, 0, struct.pack("<II", seat, fx.vk))
    if app.keymap is None:
        sys.exit("the test window got no keymap")
    fd, size = app.keymap
    vk.send(fx.vk, 0, struct.pack("<II", 1, size), fds=[fd])
    vk.roundtrip()


def key(vk, fx, code, pressed):
    ms = int(time.monotonic() * 1000) & 0xFFFFFFFF
    vk.send(fx.vk, 1, struct.pack("<III", ms, code, 1 if pressed else 0))


def filt(im, fx, serial, action):
    im.send(fx.filter, 1, struct.pack("<II", serial, action))


RESULTS = []


def check(name, ok, detail=""):
    print(("PASS  " if ok else "FAIL  ") + name + ("  (%s)" % detail if detail else ""))
    RESULTS.append(ok)


def keys_of(events):
    return [(e.args[2], e.args[3]) for e in events]


def im_key(im, fx):
    hits = wait_for(im, fx.im_kb, "key")
    if not hits:
        return None
    serial, _time, code, state = hits[0].args
    im.events = hits[1:] + im.events
    return serial, code, state


def run_checks(app, im, vk, fx):
    pump_all(0.2)
    activated = [e for e in im.events if e.obj == fx.im and e.name == "activate"]
    print(
        "input method activate events so far: %d (opcode %d assumed)"
        % (len(activated), IM_EVENT_ACTIVATE)
    )
    im.events.clear()

    def sync():
        app.roundtrip()
        im.roundtrip()

    def app_keys(window=QUIET):
        return keys_of(quiet(app, fx.app_kb, "key", window))

    app.send(fx.ti, 2)
    app.send(fx.ti, 7)
    sync()
    im.events.clear()
    app.events.clear()
    key(vk, fx, KEY_A, True)
    key(vk, fx, KEY_A, False)
    got = app_keys()
    check(
        "inactive: app gets the key at once", got == [(KEY_A, 1), (KEY_A, 0)], repr(got)
    )
    seen = quiet(im, fx.im_kb, "key", 0.1)
    check("inactive: filter keyboard gets nothing", not seen, repr(seen))

    app.send(fx.ti, 1)
    app.send(fx.ti, 7)
    sync()
    im.events.clear()
    app.events.clear()
    key(vk, fx, KEY_A, True)
    first = im_key(im, fx)
    check(
        "active: filter keyboard gets the press",
        first is not None and first[1:] == (KEY_A, 1),
        repr(first),
    )
    check("active: filter keyboard got enter", bool(im.take(fx.im_kb, "enter")))
    check("active: app sees nothing before the answer", not app_keys(0.2))
    if first:
        filt(im, fx, first[0], PASSTHROUGH)
    got = app_keys()
    check("passthrough: app gets the press", got == [(KEY_A, 1)], repr(got))
    key(vk, fx, KEY_A, False)
    second = im_key(im, fx)
    check(
        "filter keyboard gets the release",
        second is not None and second[1:] == (KEY_A, 0),
        repr(second),
    )
    if second:
        filt(im, fx, second[0], PASSTHROUGH)
    got = app_keys()
    check("passthrough: app gets the release", got == [(KEY_A, 0)], repr(got))

    key(vk, fx, KEY_B, True)
    pressed = im_key(im, fx)
    if pressed:
        filt(im, fx, pressed[0], CONSUME)
    check("consume: app gets no press", not app_keys(), "")
    key(vk, fx, KEY_B, False)
    released = im_key(im, fx)
    if released:
        filt(im, fx, released[0], CONSUME)
    check("consume: app gets no release", not app_keys(), "")

    key(vk, fx, KEY_A, True)
    key(vk, fx, KEY_C, True)
    pump_all(0.2)
    seen = im.take(fx.im_kb, "key")
    check(
        "order: both keys arrive at the filter",
        [e.args[2] for e in seen] == [KEY_A, KEY_C],
        repr([e.args[2] for e in seen]),
    )
    if len(seen) == 2:
        s1, s2 = seen[0].args[0], seen[1].args[0]
        filt(im, fx, s2, PASSTHROUGH)
        check("order: answering the newer key does nothing", not app_keys(0.2))
        filt(im, fx, s1, PASSTHROUGH)
        got = app_keys(0.2)
        check("order: the oldest key goes first", got == [(KEY_A, 1)], repr(got))
        filt(im, fx, s2, PASSTHROUGH)
        got = app_keys(0.2)
        check("order: then the next one", got == [(KEY_C, 1)], repr(got))
    for code in (KEY_A, KEY_C):
        key(vk, fx, code, False)
        r = im_key(im, fx)
        if r:
            filt(im, fx, r[0], PASSTHROUGH)
    app_keys(0.2)

    key(vk, fx, KEY_A, True)
    held = im_key(im, fx)
    check("unbind: key reaches the filter", held is not None)
    im.send(fx.filter, 0)
    got = app_keys()
    check("unbind: the waiting key is passed through", got == [(KEY_A, 1)], repr(got))
    key(vk, fx, KEY_A, False)
    got = app_keys(0.2)
    check("unbind: later keys go straight to the app", got == [(KEY_A, 0)], repr(got))
    check(
        "unbind: filter keyboard gets nothing more", not quiet(im, fx.im_kb, "key", 0.1)
    )

    im.send(fx.filter, 2)
    bind_filter(im, fx)
    im.events.clear()
    key(vk, fx, KEY_A, True)
    held = im_key(im, fx)
    check("rebind: keys are intercepted again", held is not None)
    im.take(fx.im_kb, "enter")
    app.send(fx.ti, 2)
    app.send(fx.ti, 7)
    sync()
    check("deactivate: filter keyboard gets leave", bool(im.take(fx.im_kb, "leave")))
    key(vk, fx, KEY_B, True)
    got = app_keys()
    check(
        "deactivate: old waiting key first, then the new one",
        got == [(KEY_A, 1), (KEY_B, 1)],
        repr(got),
    )
    for code in (KEY_A, KEY_B):
        key(vk, fx, code, False)
    got = app_keys(0.2)
    check(
        "deactivate: releases go straight through",
        sorted(got) == sorted([(KEY_A, 0), (KEY_B, 0)]),
        repr(got),
    )
    app.send(fx.ti, 1)
    app.send(fx.ti, 7)
    sync()
    im.events.clear()

    key(vk, fx, KEY_A, True)
    held = im_key(im, fx)
    check("disconnect: key reaches the filter", held is not None)
    kb2 = im.new("wl_keyboard")
    im.send(fx.im_seat, 1, struct.pack("<I", kb2))
    filter2 = im.new("xx_keyboard_filter_v1")
    im.error_ok = True
    im.send(fx.filter_manager, 0, struct.pack("<IIII", kb2, fx.im, fx.dummy, filter2))
    deadline = time.monotonic() + WAIT
    while im.error is None and time.monotonic() < deadline:
        pump_all(0.05)
    err = im.error
    check(
        "already_bound: a second filter on the input method is an error",
        err is not None and err[0] == fx.filter_manager and err[1] == ALREADY_BOUND,
        repr(err),
    )
    got = app_keys()
    check(
        "disconnect: the waiting key is passed through", got == [(KEY_A, 1)], repr(got)
    )
    key(vk, fx, KEY_A, False)
    got = app_keys(0.2)
    check(
        "disconnect: later keys go straight to the app", got == [(KEY_A, 0)], repr(got)
    )


def run_manual(app, im, fx):
    names = {KEY_Q: "q", KEY_W: "w", KEY_E: "e"}
    print(
        "type in the test window: q, w, e are consumed, everything else passes through"
    )
    while True:
        pump_all(0.1)
        for e in im.take(fx.im_kb, "key"):
            serial, _t, code, state = e.args
            action = CONSUME if code in names else PASSTHROUGH
            print(
                "filter: %s key %d -> %s"
                % (
                    "press" if state else "release",
                    code,
                    "consume" if action == CONSUME else "passthrough",
                )
            )
            filt(im, fx, serial, action)
        for e in im.events:
            if e.obj == fx.im:
                print("input method: %s" % e.name)
        im.events.clear()
        for e in app.take(fx.app_kb, "key"):
            print(
                "app:    %s key %d" % ("press" if e.args[3] else "release", e.args[2])
            )


def main():
    manual = "--manual" in sys.argv[1:]
    fx = Fixture()
    app = Client("app")
    make_window(app, fx)
    im = Client("im")
    make_input_method(im, fx)
    if not wait_for(app, fx.ti, "enter", 2.0):
        print("note: the text input got no `enter` after the input method appeared")
    app.roundtrip()
    im.roundtrip()
    if manual:
        run_manual(app, im, fx)
        return
    vk = Client("vkbd")
    make_virtual_keyboard(vk, fx, app)
    run_checks(app, im, vk, fx)
    print("%d/%d passed" % (sum(RESULTS), len(RESULTS)))
    sys.exit(0 if all(RESULTS) else 1)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        pass
