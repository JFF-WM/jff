#!/usr/bin/env python3
"""Self-checking client for xdg-overlay-surface-v1, no dependencies.

Opens a target window, exports it over xdg-foreign, and overlays it from a second connection.
Run inside jff: tools/xdg-overlay-test.py
"""

import array, os, select, socket, struct, subprocess, sys, time

RED, GREEN = 0xFFFF0000, 0xFF00FF00


class Conn:
    def __init__(self):
        path = os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"])
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(path)
        self.buf, self.next, self.handlers, self.globals = b"", 2, {}, {}
        self.handlers[1] = lambda op, d: op == 0 and self.on_error(d)
        self.error = None
        self.registry = self.new(self.on_global)
        self.send(1, 1, u(self.registry))
        self.roundtrip()

    def new(self, handler=lambda op, d: None):
        oid, self.next = self.next, self.next + 1
        self.handlers[oid] = handler
        return oid

    def send(self, oid, op, data=b"", fd=None):
        msg = struct.pack("<II", oid, (8 + len(data)) << 16 | op) + data
        anc = [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [fd]))] if fd is not None else []
        self.sock.sendmsg([msg], anc)

    def dispatch(self, timeout=0.05):
        if self.error or not select.select([self.sock], [], [], timeout)[0]:
            return
        data = self.sock.recv(65536)
        if not data:
            self.error = self.error or "disconnected"
        self.buf += data
        while len(self.buf) >= 8:
            oid, word = struct.unpack_from("<II", self.buf)
            size = word >> 16
            if len(self.buf) < size:
                break
            body, self.buf = self.buf[8:size], self.buf[size:]
            self.handlers.get(oid, lambda op, d: None)(word & 0xFFFF, body)

    def on_error(self, d):
        oid, code = struct.unpack_from("<II", d)
        self.error = (oid, code, string(d, 8))

    def roundtrip(self):
        done = []
        cb = self.new(lambda op, d: done.append(1))
        self.send(1, 0, u(cb))
        while not done and not self.error:
            self.dispatch()

    def on_global(self, op, d):
        if op == 0:
            name = struct.unpack_from("<I", d)[0]
            iface = string(d, 4)
            self.globals[iface] = name

    def bind(self, iface, version, handler=lambda op, d: None):
        oid = self.new(handler)
        self.send(self.registry, 0, u(self.globals[iface]) + s(iface) + u(version, oid))
        return oid

    def buffer(self, shm, w, h, colour):
        fd = os.memfd_create("buf")
        os.write(fd, struct.pack("<I", colour) * (w * h))
        pool, buf = self.new(), self.new()
        self.send(shm, 0, u(pool, w * h * 4), fd=fd)
        self.send(pool, 0, u(buf) + struct.pack("<iiiiI", 0, w, h, w * 4, 0))
        os.close(fd)
        return buf


def u(*v):
    return struct.pack("<%dI" % len(v), *v)


def s(text):
    raw = text.encode() + b"\0"
    return u(len(raw)) + raw + b"\0" * (-len(raw) % 4)


def string(d, at):
    n = struct.unpack_from("<I", d, at)[0]
    return d[at + 4 : at + 3 + n].decode()


class Surface:
    def __init__(self, c, compositor, shm):
        self.c, self.shm, self.id = c, shm, c.new()
        c.send(compositor, 0, u(self.id))

    def draw(self, w, h, colour):
        self.c.send(self.id, 1, u(self.c.buffer(self.shm, w, h, colour), 0, 0))
        self.c.send(self.id, 2, struct.pack("<iiii", 0, 0, w, h))
        self.commit()

    def commit(self):
        self.c.send(self.id, 6)


def keyboard_log(c, seat, log):
    kb = c.new()

    def on_key(op, d):
        if op == 1:
            log.append(("enter", struct.unpack_from("<II", d)[1]))
        elif op == 3:
            log.append(("key", struct.unpack_from("<IIII", d)[2]))

    c.handlers[kb] = on_key
    c.send(seat, 1, u(kb))


def pointer_log(c, seat, log):
    ptr = c.new()

    def on_ptr(op, d):
        if op == 3:
            log.append(("button", struct.unpack_from("<IIII", d)[3]))
        elif op == 0:
            log.append(("enter", struct.unpack_from("<II", d)[1]))

    c.handlers[ptr] = on_ptr
    c.send(seat, 0, u(ptr))


def pump(*conns, secs=0.4):
    end = time.time() + secs
    while time.time() < end:
        for c in conns:
            c.dispatch(0.01)


def check(name, ok, detail=""):
    print(("ok   " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""))
    check.failed += not ok


check.failed = 0


def main():
    jff = os.environ.get("JFF_BIN", "jff")

    def msg(*args):
        return subprocess.run([jff, "msg", *map(str, args)], capture_output=True, text=True).stdout

    # target client
    t = Conn()
    comp, shm = t.bind("wl_compositor", 4), t.bind("wl_shm", 1)
    wm = t.bind("xdg_wm_base", 1)
    seat = t.bind("wl_seat", 5)
    tkeys, tptr = [], []
    keyboard_log(t, seat, tkeys)
    pointer_log(t, seat, tptr)
    exporter = t.bind("zxdg_exporter_v2", 1)
    target = Surface(t, comp, shm)
    xdg, top = t.new(), t.new()
    configures = []
    t.handlers[xdg] = lambda op, d: configures.append(struct.unpack("<I", d)[0])
    t.send(wm, 2, u(xdg, target.id))
    t.send(xdg, 1, u(top))
    target.commit()
    t.roundtrip()
    t.send(xdg, 4, u(configures[-1]))
    target.draw(300, 200, RED)
    handle = []
    exported = t.new(lambda op, d: handle.append(string(d, 0)))
    t.send(exporter, 1, u(exported, target.id))
    pump(t)
    check("target exported", bool(handle))

    # overlay client
    o = Conn()
    comp2, shm2 = o.bind("wl_compositor", 4), o.bind("wl_shm", 1)
    seat2 = o.bind("wl_seat", 5)
    okeys, optr = [], []
    keyboard_log(o, seat2, okeys)
    pointer_log(o, seat2, optr)
    manager = o.bind("xdg_overlay_surface_manager_v1", 1)

    def overlay(surface, h):
        events = []

        def on(op, d):
            events.append(("configure",) + struct.unpack("<Iii", d) if op == 0 else ("closed",))

        oid = o.new(on)
        o.send(manager, 1, u(oid, surface.id) + s(h))
        return oid, events

    surf = Surface(o, comp2, shm2)
    ov, events = overlay(surf, handle[0])
    pump(o)
    first = events[0] if events else None
    check("initial configure has content size", bool(first) and first[2:] == (300, 200), events)

    def ack(serial):
        o.send(ov, 1, u(serial))

    ack(first[1])
    o.send(ov, 2, struct.pack("<ii", 10, 20))
    surf.draw(50, 40, GREEN)
    pump(t, o)

    if os.environ.get("SHOTS"):
        subprocess.run(["grim", os.environ["SHOTS"] + "/jff.png"], check=True)
        subprocess.run(["weston-screenshooter"], cwd=os.environ["SHOTS"], env={**os.environ, "WAYLAND_DISPLAY": "host"})

    windows = msg("windows")
    import json

    data = json.loads(windows)
    wins = data if isinstance(data, list) else next(v for v in data.values() if isinstance(v, list))
    w = wins[0]
    print("window:", w)

    def click():
        # centre of the overlay, in desktop coordinates
        msg("move-cursor", w["x"] + 35, w["y"] + 40)
        msg("click", "left")
        pump(t, o)

    optr.clear(); tptr.clear()
    click()
    check("input disabled: click goes to target", any(e[0] == "button" for e in tptr) and not optr, (tptr, optr))

    o.send(ov, 3, u(1))
    surf.commit()
    pump(o)
    optr.clear(); tptr.clear()
    click()
    check("input enabled: click goes to overlay", any(e[0] == "button" for e in optr) and not any(e[0] == "button" for e in tptr), (tptr, optr))

    o.send(ov, 4, u(1))
    surf.commit()
    pump(t, o)
    okeys.clear(); tkeys.clear()
    msg("type-key", "a")
    pump(t, o)
    check("keyboard capture: key goes to overlay", any(e[0] == "key" for e in okeys) and not any(e[0] == "key" for e in tkeys), (tkeys, okeys))

    o.send(ov, 4, u(0))
    surf.commit()
    pump(t, o)
    okeys.clear(); tkeys.clear()
    msg("type-key", "a")
    pump(t, o)
    check("capture off: key goes to target", any(e[0] == "key" for e in tkeys) and not any(e[0] == "key" for e in okeys), (tkeys, okeys))

    # configure match: the target's resize waits for the overlay
    events.clear()
    frames = []
    cb = t.new(lambda op, d: frames.append(1))
    t.send(target.id, 3, u(cb))
    target.draw(400, 250, RED)
    pump(t, o, secs=0.2)
    check("resize sends configure", bool(events) and events[0][2:] == (400, 250), events)
    held = json.loads(msg("windows"))
    held = (held if isinstance(held, list) else next(v for v in held.values() if isinstance(v, list)))[0]
    check("target resize held before ack", held["width"] == 300, held)
    ack(events[0][1])
    surf.draw(60, 40, GREEN)
    pump(t, o, secs=0.15)
    now = json.loads(msg("windows"))
    now = (now if isinstance(now, list) else next(v for v in now.values() if isinstance(v, list)))[0]
    check("target resize applied after ack", now["width"] == 400, now)
    check("not closed after answering", ("closed",) not in events, events)

    # unresponsive overlay
    events.clear()
    target.draw(320, 220, RED)
    pump(t, o, secs=1.0)
    now = json.loads(msg("windows"))
    now = (now if isinstance(now, list) else next(v for v in now.values() if isinstance(v, list)))[0]
    check("timeout releases the target", now["width"] == 320, now)
    check("timeout closes the overlay", ("closed",) in events, events)

    bad = Surface(o, comp2, shm2)
    _, events = overlay(bad, "no-such-handle")
    pump(o)
    check("bad handle: closed", events == [("closed",)], events)

    surf3 = Surface(o, comp2, shm2)
    _, events = overlay(surf3, handle[0])
    pump(o)
    t.send(exported, 0)
    pump(t, o)
    check("revoked handle: closed", ("closed",) in events, events)

    check("no protocol errors", not t.error and not o.error, (t.error, o.error))

    surf4 = Surface(o, comp2, shm2)
    ov4, _ = overlay(surf4, "x")
    o.send(ov4, 1, u(12345))
    pump(o)
    check("unknown serial is an error", o.error and o.error[1] == 1, o.error)
    sys.exit(1 if check.failed else 0)


if __name__ == "__main__":
    main()
