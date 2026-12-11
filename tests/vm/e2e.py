"""Real-kernel test and benchmark of both daemons, run as root inside a throw-away VM (tests/vm/run.sh).

A stand-in mouse is created with uinput (the XM2w 4k's IDs); the daemon under test runs as an ordinary user
with access to just that node and /dev/uinput, grabs it, and writes to its own virtual mouse, which this
script reads. Both daemons get the same moves and must produce the same events and log lines. Then each is
timed on a stream of reports: CPU per report and memory.

Prints one JSON object on the last line. Never run this on a real desktop: it creates input devices.
"""
import json
import os
import pwd
import re
import select
import socket
import struct
import subprocess
import sys
import threading
import time

SHARE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, f"{SHARE}/pylib")

import evdev  # noqa: E402
from evdev import UInput, ecodes as e  # noqa: E402
USER = "wg"
EV = struct.Struct("llHHi")
CAPS = {
    e.EV_KEY: [e.BTN_LEFT, e.BTN_RIGHT, e.BTN_MIDDLE, e.BTN_SIDE, e.BTN_EXTRA],
    e.EV_REL: [e.REL_X, e.REL_Y, e.REL_HWHEEL, e.REL_WHEEL, e.REL_WHEEL_HI_RES, e.REL_HWHEEL_HI_RES],
    e.EV_MSC: [e.MSC_SCAN],
}
DAEMONS = {
    "python": ["/usr/bin/python3", "-sP", f"{SHARE}/src/wheelguard-daemon"],
    "rust": [f"{SHARE}/bin/wheelguard-daemon"],
}


def sh(*cmd):
    subprocess.run(cmd, check=True)


def grant(path):
    """What the udev rule's uaccess tag does on a desktop: read/write for the user, nobody else."""
    os.chown(path, -1, __import__("grp").getgrnam(USER).gr_gid)
    os.chmod(path, 0o660)


class Mouse:
    """The stand-in mouse."""

    def __init__(self):
        self.ui = UInput(CAPS, name="Endgame Gear XM2w 4k v2", vendor=0x3367, product=0x1970, version=0x111,
                         bustype=e.BUS_USB)
        time.sleep(0.3)
        self.path = self.ui.device.path
        grant(self.path)

    def frame(self, *events):
        data = b"".join(EV.pack(0, 0, t, c, v) for t, c, v in events) + EV.pack(0, 0, e.EV_SYN, e.SYN_REPORT, 0)
        os.write(self.ui.fd, data)

    def wheel(self, sign):
        self.frame((e.EV_REL, e.REL_WHEEL, sign), (e.EV_REL, e.REL_WHEEL_HI_RES, 120 * sign))

    def button(self, code, value):
        self.frame((e.EV_MSC, e.MSC_SCAN, 0x90001 + code - e.BTN_LEFT), (e.EV_KEY, code, value))

    def close(self):
        self.ui.close()


class Daemon:
    def __init__(self, kind, home):
        self.kind = kind
        pw = pwd.getpwnam(USER)
        self.runtime = f"{home}/run"
        os.makedirs(self.runtime, exist_ok=True)
        os.makedirs(f"{home}/cfg/wheelguard", exist_ok=True)
        sh("chown", "-R", f"{USER}:{USER}", home)
        os.chmod(self.runtime, 0o700)
        self.log_path = f"{home}/daemon.log"
        env = {"HOME": home, "XDG_RUNTIME_DIR": self.runtime, "XDG_CONFIG_HOME": f"{home}/cfg",
               "XDG_DATA_HOME": f"{home}/data", "PATH": "/usr/bin:/bin", "LC_ALL": "C.UTF-8",
               "PYTHONPATH": f"{SHARE}/pylib"}
        self.log = open(self.log_path, "wb")
        self.proc = subprocess.Popen(["setpriv", f"--reuid={pw.pw_uid}", f"--regid={pw.pw_gid}", "--init-groups",
                                      *DAEMONS[kind]], env=env, stdout=self.log, stderr=subprocess.STDOUT)
        self.sock = f"{self.runtime}/wheelguard.sock"

    def lines(self):
        with open(self.log_path, "rb") as f:
            return f.read().decode(errors="replace").splitlines()

    def wait_log(self, pattern, count=1, timeout=120):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            if sum(1 for l in self.lines() if re.search(pattern, l)) >= count:
                return
            if self.proc.poll() is not None:
                break
            time.sleep(0.05)
        raise RuntimeError(f"{self.kind}: no '{pattern}' in log:\n" + "\n".join(self.lines()))

    def command(self, msg):
        s = socket.socket(socket.AF_UNIX)
        s.settimeout(30)
        s.connect(self.sock)
        s.sendall(json.dumps(msg).encode() + b"\n")
        reply = s.makefile("rb").readline()
        s.close()
        return json.loads(reply)

    def cpu_seconds(self):
        pid = self.child_pid()
        with open(f"/proc/{pid}/stat") as f:
            fields = f.read().rsplit(")", 1)[1].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")

    def child_pid(self):
        return self.proc.pid             # setpriv execs the daemon in place

    def memory(self):
        out = {}
        with open(f"/proc/{self.child_pid()}/status") as f:
            for line in f:
                k, _, v = line.partition(":")
                if k in ("VmRSS", "VmHWM"):
                    out[k] = int(v.split()[0])
        return out

    def stop(self):
        self.proc.terminate()
        self.proc.wait(timeout=60)
        self.log.close()
        return self.proc.returncode


class Reader(threading.Thread):
    """Collects what the daemon's virtual mouse sends."""

    def __init__(self):
        super().__init__(daemon=True)
        self.events = []
        self.dev = None
        for _ in range(200):
            for p in evdev.list_devices():
                d = evdev.InputDevice(p)
                if d.name == "wheelguard Endgame Gear":
                    self.dev = d
                    break
                d.close()
            if self.dev:
                break
            time.sleep(0.05)
        if self.dev is None:
            raise RuntimeError("virtual mouse not found")
        self.stopped = False
        self.start()

    def run(self):
        while not self.stopped:
            r, _, _ = select.select([self.dev.fd], [], [], 0.1)
            if r:
                try:
                    for ev in self.dev.read():
                        self.events.append((ev.type, ev.code, ev.value))
                except OSError:
                    return

    def quiet(self, seconds=0.6):
        n = -1
        while n != len(self.events):
            n = len(self.events)
            time.sleep(seconds)

    def stop(self):
        self.stopped = True
        self.join(2)


def normalize(lines, home):
    out = []
    for l in lines:
        l = l.replace(home, "HOME")
        l = re.sub(r"/dev/input/event\d+", "/dev/input/eventN", l)
        if "no instant device detection" in l or "screen" in l.lower() or "gdbus" in l:
            continue
        out.append(l)
    return out


def functional(kind):
    home = f"/home/{USER}/{kind}"
    result = {}
    # 1. A button held when the daemon starts: it must wait, and grab only after the release.
    mouse = Mouse()
    mouse.button(e.BTN_LEFT, 1)
    d = Daemon(kind, home)
    d.wait_log("waiting for the mouse buttons to be released")
    time.sleep(1.0)
    mouse.button(e.BTN_LEFT, 0)
    d.wait_log("^filtering ")
    rd = Reader()
    # 2. Scrolling with bounces, clicks, movement.
    for _ in range(6):
        mouse.wheel(-1)
        time.sleep(0.015)
    mouse.wheel(+1)                         # 15 ms after a down tick: inside the 60 ms window, dropped
    time.sleep(0.03)
    for _ in range(3):
        mouse.wheel(-1)
        time.sleep(0.015)
    time.sleep(0.6)                         # the lock expires
    mouse.wheel(+1)
    time.sleep(0.05)
    mouse.button(e.BTN_RIGHT, 1)
    time.sleep(0.1)
    mouse.button(e.BTN_RIGHT, 0)
    for i in range(50):
        mouse.frame((e.EV_REL, e.REL_X, i % 5 - 2), (e.EV_REL, e.REL_Y, 1))
        time.sleep(0.002)
    rd.quiet()
    # 3. Click-Lock (Hold mode is timing-proof: the button simply stays down until the next click).
    st = d.command({"cmd": "set", "config": {"clicklock": True, "clicklock_mode": "hold", "clicklock_ms": 1000}})
    assert st == {"type": "ok"}, st
    time.sleep(0.3)
    mouse.button(e.BTN_LEFT, 1)
    time.sleep(1.6)
    mouse.button(e.BTN_LEFT, 0)             # stays down for the desktop
    time.sleep(0.5)
    mouse.button(e.BTN_LEFT, 1)             # the next click ends it
    time.sleep(0.1)
    mouse.button(e.BTN_LEFT, 0)
    rd.quiet()
    status = d.command({"cmd": "status"})
    result["stats"] = {k: status["stats"][k] for k in ("ticks", "passed", "dropped")}
    # 4. Unplug and plug back in: picked up again by itself.
    rd.stop()
    mouse.close()
    d.wait_log("session ended: mouse disconnected")
    mouse = Mouse()
    d.wait_log("^filtering ", count=2)
    rd2 = Reader()
    mouse.wheel(-1)
    time.sleep(0.05)
    mouse.button(e.BTN_MIDDLE, 1)
    mouse.button(e.BTN_MIDDLE, 0)
    rd2.quiet()
    rd2.stop()
    rc = d.stop()
    mouse.close()
    result["events"] = rd.events
    result["events_after_replug"] = rd2.events
    result["log"] = normalize(d.lines(), home)
    result["exit"] = rc
    return result


def bench(kind, rate, seconds, per_write):
    """`rate` reports a second for `seconds`, `per_write` reports per write (as they reach the kernel)."""
    home = f"/home/{USER}/bench-{kind}-{rate}"
    mouse = Mouse()
    d = Daemon(kind, home)
    d.wait_log("^filtering ")
    rd = Reader()
    time.sleep(1.0)
    cpu0 = d.cpu_seconds()
    total = rate * seconds
    frame = EV.pack(0, 0, e.EV_REL, e.REL_X, 1) + EV.pack(0, 0, e.EV_REL, e.REL_Y, -1) + EV.pack(0, 0, 0, 0, 0)
    t0 = time.monotonic()
    sent = 0
    while sent < total:
        os.write(mouse.ui.fd, frame * per_write)
        sent += per_write
        delay = t0 + sent / rate - time.monotonic()
        if delay > 0:
            time.sleep(delay)
    took = time.monotonic() - t0
    rd.quiet(1.0)
    cpu = d.cpu_seconds() - cpu0
    mem = d.memory()
    got = sum(1 for ev in rd.events if ev == (e.EV_SYN, e.SYN_REPORT, 0))
    rd.stop()
    d.stop()
    mouse.close()
    return {"daemon": kind, "rate": rate, "reports": total, "delivered": got, "seconds": round(took, 2),
            "cpu_s": round(cpu, 3), "cpu_us_per_report": round(cpu / total * 1e6, 2), "rss_kb": mem.get("VmRSS"),
            "peak_rss_kb": mem.get("VmHWM")}


def service_check():
    """The packaged way: the user service with its sandbox (seccomp filter, read-only system, no network),
    first the Rust daemon, then the rollback switch to the Python one."""
    pw = pwd.getpwnam(USER)
    sh("install", "-m", "0755", f"{SHARE}/bin/wheelguard-daemon", "/usr/libexec/wheelguard-daemon")
    with open("/usr/libexec/wheelguard-daemon-python", "w") as f:
        f.write("#!/usr/bin/python3 -sP\nimport sys\nsys.argv[0] = '/usr/libexec/wheelguard-daemon'\n"
                f"sys.path[:0] = ['{SHARE}/src', '{SHARE}/pylib']\n"
                "from wheelguard.daemon import main\nsys.exit(main())\n")
    os.chmod("/usr/libexec/wheelguard-daemon-python", 0o755)
    sh("install", "-D", "-m", "0644", f"{SHARE}/wheelguard.service", "/etc/systemd/user/wheelguard.service")
    sh("loginctl", "enable-linger", USER)
    sock = f"/run/user/{pw.pw_uid}/wheelguard.sock"
    for _ in range(100):
        if os.path.exists(f"/run/user/{pw.pw_uid}/bus"):
            break
        time.sleep(0.5)
    user = ["systemctl", "--user", "-M", f"{USER}@"]
    result = {}
    mouse = Mouse()
    for kind in ("rust", "python"):
        if kind == "python":
            drop = f"/home/{USER}/.config/systemd/user/wheelguard.service.d"
            os.makedirs(drop, exist_ok=True)
            with open(f"{drop}/rollback.conf", "w") as f:
                f.write("[Service]\nEnvironment=WHEELGUARD_DAEMON=python\n")
            sh("chown", "-R", f"{USER}:{USER}", f"/home/{USER}/.config")
            sh(*user, "daemon-reload")
        if os.path.exists(sock):
            os.unlink(sock)
        sh(*user, "restart", "wheelguard.service")
        st = None
        for _ in range(240):
            time.sleep(0.5)
            try:
                s = socket.socket(socket.AF_UNIX)
                s.settimeout(10)
                s.connect(sock)
                s.sendall(b'{"cmd":"status"}\n')
                st = json.loads(s.makefile("rb").readline())
                s.close()
                if st.get("connected"):
                    break
            except OSError:
                pass
        active = subprocess.run([*user, "is-active", "wheelguard.service"], capture_output=True, text=True).stdout.strip()
        pid = subprocess.run([*user, "show", "-p", "MainPID", "--value", "wheelguard.service"], capture_output=True,
                             text=True).stdout.strip()
        try:
            exe = os.readlink(f"/proc/{pid}/exe")
        except OSError:
            exe = None
        journal = subprocess.run(["journalctl", f"_UID={pw.pw_uid}", "-o", "cat", "--no-pager", "-n", "30"],
                                 capture_output=True, text=True).stdout.splitlines()
        result[kind] = {"active": active, "exe": exe, "connected": bool(st and st.get("connected")),
                        "device": st and st.get("device"), "journal": journal[-12:]}
        sh(*user, "stop", "wheelguard.service")
    mouse.close()
    return result


def main():
    phases = (sys.argv[1] if len(sys.argv) > 1 else "functional,service,bench").split(",")
    subprocess.run(["useradd", "-m", USER], stderr=subprocess.DEVNULL)
    grant("/dev/uinput")
    out = {"kernel": os.uname().release}
    if "functional" in phases:
        runs = {k: functional(k) for k in ("python", "rust")}
        out["functional"] = runs
        out["functional_identical"] = runs["python"] == runs["rust"]
    if "service" in phases:
        # Ubuntu (since 24.04) keeps unprivileged user namespaces from programs without an AppArmor
        # profile, which also stops a user service's sandbox from being set up. Fedora has no such rule.
        subprocess.run(["sysctl", "-w", "kernel.apparmor_restrict_unprivileged_userns=0"], capture_output=True)
        try:
            out["service"] = service_check()
        except Exception as ex:             # report it; the benchmark still runs
            out["service"] = {"error": repr(ex)}
    if "bench" in phases:
        out["bench"] = []
        for rate, secs, per in ((1000, 10, 1), (8000, 5, 8)):
            for kind in ("python", "rust"):
                out["bench"].append(bench(kind, rate, secs, per))
    print(json.dumps(out))


if __name__ == "__main__":
    main()
