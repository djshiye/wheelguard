"""Run the Python daemon's real session loop on a recorded scenario with a simulated clock.

The twin of the Rust daemon's `wg-replay` tool: both take the same scenario file, drive the daemon's own
run_session(), controller and IPC server, and print the same JSON record of everything that came out
(virtual-mouse events, grabs, log lines, --log lines, messages to the app, the files written).
tests/test_rust_parity.py compares the two.

Usage: python3 tests/replay.py SCENARIO.json WORKDIR
Scenario format: see tests/replay/README.md.
"""
import errno
import json
import logging
import os
import select
import socket
import sys
import types
from collections import deque

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import evdev  # noqa: E402

from wheelguard import daemon  # noqa: E402
from wheelguard.control import POLL_S, Controller  # noqa: E402
from wheelguard.history import History  # noqa: E402
from wheelguard.ipc import Server  # noqa: E402
from wheelguard.power import SuspendWatch  # noqa: E402

DEV_FD = 1000
WALL = 1_797_000_000.5


class Stop(Exception):
    pass


class Sim:
    def __init__(self, sc):
        self.now = float(sc.get("start", 100.0))
        self.end = sc["end"]
        self.steps = deque(sc["steps"])
        self.queue = deque()
        self.keys = list(sc.get("keys") or [])
        self.gone = False
        self.suspends = [tuple(p) for p in sc.get("suspends") or []]
        self.trace = []
        self.clients = []
        self.received = []

    def set_key(self, code, value):
        if value:
            if code not in self.keys:
                self.keys.append(code)
        elif code in self.keys:
            self.keys.remove(code)

    def receive(self):
        for i, c in enumerate(self.clients):
            if c is None:
                continue
            while True:
                try:
                    data = c.recv(65536)
                except (BlockingIOError, OSError):
                    break
                if not data:
                    break
                self.received[i] += data

    def boot(self):
        return self.now + sum(d for at, d in self.suspends if at <= self.now)


class FakeDev:
    def __init__(self, sim, spec):
        self.sim = sim
        self.fd = DEV_FD
        self.name = spec.get("name", "Endgame Gear XM2w 4k v2")
        self.path = spec.get("path", "/dev/input/event7")
        self.info = types.SimpleNamespace(vendor=spec.get("vendor", 0x3367), product=spec.get("product", 0x1970))

    def active_keys(self):
        if self.sim.gone:
            raise OSError(errno.ENODEV, os.strerror(errno.ENODEV))
        return sorted(self.sim.keys)

    def grab(self):
        self.sim.trace.append(["grab"])

    def ungrab(self):
        self.sim.trace.append(["ungrab"])

    def read(self):
        if self.sim.gone:
            raise OSError(errno.ENODEV, os.strerror(errno.ENODEV))
        if not self.sim.queue:
            raise BlockingIOError(errno.EAGAIN, "Resource temporarily unavailable")
        return [evdev.InputEvent(*ev) for ev in self.sim.queue.popleft()]

    def close(self):
        pass


def main():
    with open(sys.argv[1], "rb") as f:
        sc = json.loads(f.read())
    work = sys.argv[2]
    cfg_path = os.path.join(work, "config.json")
    hist_path = os.path.join(work, "history.json")
    if sc.get("config_file") is not None:
        with open(cfg_path, "w") as f:
            f.write(sc["config_file"])
    if sc.get("history_file") is not None:
        with open(hist_path, "w") as f:
            f.write(sc["history_file"])
    sim = Sim(sc)

    class Capture(logging.Handler):
        def emit(self, record):
            sim.trace.append(["log", record.getMessage()])

    lg = logging.getLogger("wheelguard")
    lg.handlers[:] = [Capture()]
    lg.setLevel(logging.INFO)
    lg.propagate = False

    class Out:
        buf = ""

        def write(self, s):
            self.buf += s
            while "\n" in self.buf:
                line, self.buf = self.buf.split("\n", 1)
                sim.trace.append(["out", line])

        def flush(self):
            pass

    real_stdout = sys.stdout
    sys.stdout = Out()

    class FakeUInput:
        def __init__(self):
            pass

        @classmethod
        def from_device(cls, dev, name=None):
            return cls()

        def write(self, etype, code, value):
            sim.trace.append([etype, code, value])

        def syn(self):
            sim.trace.append([0, 0, 0])

        def close(self):
            pass

    clock = lambda: sim.now  # noqa: E731
    try:
        ctl = Controller(sc.get("overrides") or {}, config_path=cfg_path, clock=clock, wall=lambda: WALL,
                         power=SuspendWatch(boottime=sim.boot, monotonic=clock),
                         history=None)
    except ValueError as ex:
        sys.stdout = real_stdout
        print(json.dumps({"result": f"config error: {ex}"}))
        return
    # the real daemon makes its History together with the Controller (after the config is known good)
    ctl.history = History(hist_path, clock=lambda: WALL)
    server = Server(ctl, os.path.join(work, "unused.sock"))

    def service(ctl_, server_, timeout, extra=()):
        t = POLL_S if timeout is None else min(timeout, POLL_S)
        if sim.now >= sim.end:
            raise Stop
        due = sim.steps[0]["t"] if sim.steps else float("inf")
        if due <= sim.now + t:
            sim.now = max(sim.now, due)
            step = sim.steps.popleft()
            if step.get("events") is not None:
                for code, value in step.get("lost") or []:
                    sim.set_key(code, value)
                for ev in step["events"]:
                    if ev[2] == evdev.ecodes.EV_KEY:
                        sim.set_key(ev[3], ev[4])
                if step["events"]:
                    sim.queue.append(step["events"])
            elif step.get("keys") is not None:
                sim.keys = list(step["keys"])
            elif step.get("line") is not None:
                c = step.get("client") or 0
                while len(sim.clients) <= c:
                    sim.clients.append(None)
                    sim.received.append(b"")
                if sim.clients[c] is None:
                    a, b = socket.socketpair()
                    a.setblocking(False)
                    sim.clients[c] = a
                    server.add_client(b)
                sim.clients[c].sendall(step["line"].encode() + b"\n")
            elif step.get("close") is not None:
                sim.receive()
                c = step.get("client") or 0
                if c < len(sim.clients) and sim.clients[c] is not None:
                    sim.clients[c].close()
                    sim.clients[c] = None
            elif step.get("gone") is not None:
                sim.gone = True
        else:
            # a real select() with timeout 0 still lets a moment pass: so does this, at least 1 us
            sim.now = min(sim.now + (t if t > 0 else 1e-6), due)
        fds = server.fds()
        ready = select.select(fds, (), (), 0)[0] if fds else []
        if ready:
            server.service(ready)
        ctl.poll_config()
        sim.receive()
        return [DEV_FD] if (sim.queue or sim.gone) and DEV_FD in extra else []

    daemon.service = service
    daemon.time = types.SimpleNamespace(monotonic=clock, CLOCK_MONOTONIC=1)
    daemon.use_monotonic_clock = lambda dev: True
    daemon.UInput = FakeUInput
    tick_log = daemon.TickLogger(sc.get("log") is True)
    try:
        again = daemon.run_session(FakeDev(sim, sc.get("device") or {}), ctl, server, tick_log)
        result = "again" if again else "done"
    except Stop:
        result = "stop"
    except (OSError, daemon.UInputError) as ex:
        result = f"error: {daemon.describe(ex)}"
    ctl.history.save(durable=True)
    sim.receive()
    files = {}
    for name, path in (("config.json", cfg_path), ("history.json", hist_path)):
        if os.path.exists(path):
            with open(path, "rb") as f:
                files[name] = f.read().decode("utf-8", "replace")
    sys.stdout = real_stdout
    out = {"result": result, "trace": sim.trace, "messages": [b.decode("utf-8", "replace") for b in sim.received],
           "files": files, "end_time": sim.now}
    print(json.dumps(out))


if __name__ == "__main__":
    main()
