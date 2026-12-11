"""The daemon as a running program, through its real socket: the Python daemon and the Rust daemon side by side.

- The IPC tests of test_ipc.py run again against each live daemon (the ones that reach into the daemon's
  internals are skipped there: they keep running in-process in test_ipc.py).
- Differential tests send both daemons the same command lines, start-up arguments and files and require
  byte-identical replies, log lines and exit codes.

No mouse is involved (the container has none): both daemons wait for one, answer the app, and write their files.
The Rust half needs the binary built (cargo build --release in rust/); see test_rust_parity.py for the switches.
"""
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tests"))

import test_ipc as ipc_tests  # noqa: E402
from test_rust_parity import REQUIRE, rust_bin  # noqa: E402

RUST = rust_bin("wheelguard-daemon")
PYTHON = [sys.executable, str(ROOT / "wheelguard-daemon")]
DAEMONS = {"python": PYTHON, "rust": [RUST] if RUST else None}


class Daemon:
    """One daemon process with its own home, config, data and runtime folders."""

    def __init__(self, cmd, args=(), home=None, files=None):
        self.home = home or tempfile.mkdtemp(prefix="wg-live-")
        self.env = dict(os.environ, HOME=self.home, XDG_CONFIG_HOME=f"{self.home}/cfg",
                        XDG_DATA_HOME=f"{self.home}/data", XDG_RUNTIME_DIR=self.home, LC_ALL="C.UTF-8", TZ="UTC")
        self.env.pop("WHEELGUARD_DAEMON", None)
        self.cfg_path = Path(self.home) / "cfg" / "wheelguard" / "config.json"
        self.hist_path = Path(self.home) / "data" / "wheelguard" / "history.json"
        self.sock = os.path.join(self.home, "wheelguard.sock")
        for rel, text in (files or {}).items():
            p = Path(self.home) / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(text)
        self.proc = subprocess.Popen([*cmd, *args], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def wait_ready(self):
        for _ in range(200):
            if os.path.exists(self.sock) or self.proc.poll() is not None:
                break
            time.sleep(0.02)
        time.sleep(0.1)         # let it log its first search

    def connect(self):
        s = socket.socket(socket.AF_UNIX)
        s.settimeout(2)
        s.connect(self.sock)
        return s

    def stop(self, sig=signal.SIGTERM):
        if self.proc.poll() is None:
            self.proc.send_signal(sig)
        out, err = self.proc.communicate(timeout=10)
        return self.proc.returncode, out.decode(), err.decode()

    def cleanup(self):
        if self.proc.poll() is None:
            self.proc.kill()
            self.proc.communicate()
        shutil.rmtree(self.home, ignore_errors=True)


class _Internal:
    def __getattr__(self, name):
        raise unittest.SkipTest("reaches into the daemon's internals (covered in-process by test_ipc.py)")

    def __setattr__(self, name, value):
        self.__getattr__(name)


class Live:
    """Replaces test_ipc.Harness: the same helpers, over the live daemon's socket."""
    daemon_cmd = None

    def setUp(self):
        if self.daemon_cmd is None:
            if REQUIRE:
                self.fail("Rust daemon not built")
            self.skipTest("Rust daemon not built")
        self.d = Daemon(self.daemon_cmd)
        self.addCleanup(self.d.cleanup)
        self.d.wait_ready()
        self.cfg_path = self.d.cfg_path
        self.cfg_path.parent.mkdir(parents=True, exist_ok=True)
        self.ctl = self.server = _Internal()

    def connect(self):
        c = self.d.connect()
        self.addCleanup(c.close)
        return c

    def pump(self):
        time.sleep(0.15)


def live(base, name, cmd):
    return type(f"{name}{base.__name__}", (Live, base), {"daemon_cmd": cmd, "__module__": __name__})


for _name, _cmd in (("Python", PYTHON), ("Rust", DAEMONS["rust"])):
    for _base in (ipc_tests.Commands, ipc_tests.Robustness, ipc_tests.Clients):
        _cls = live(_base, f"Live{_name}", _cmd)
        globals()[_cls.__name__] = _cls
del _name, _cmd, _base, _cls


def _norm(text, home):
    text = text.replace(home, "HOME")
    return re.sub(r'"since":[0-9.e+-]+', '"since":X', text)


@unittest.skipUnless(RUST or REQUIRE, "Rust daemon not built")
class Differential(unittest.TestCase):
    """Same input to both daemons, byte-identical output."""

    def both(self, lines=(), args=(), files=None, sig=signal.SIGTERM, home_name="wg-diff"):
        results = []
        for cmd in (PYTHON, [RUST]):
            home = os.path.join(tempfile.gettempdir(), home_name)      # the same path for both: it is logged
            shutil.rmtree(home, ignore_errors=True)
            os.mkdir(home)
            d = Daemon(cmd, args, home=home, files=files)
            try:
                d.wait_ready()
                replies = []
                if d.proc.poll() is None and lines:
                    c = d.connect()
                    f = c.makefile("rb")
                    for line in lines:
                        c.sendall(line.encode() + b"\n")
                        replies.append(f.readline().decode())
                    c.close()
                    time.sleep(0.2)
                rc, out, err = d.stop(sig)
                saved = {}
                for p in (d.cfg_path, d.hist_path):
                    if p.exists():
                        saved[p.name] = p.read_text()
                results.append(([_norm(r, home) for r in replies], rc, _norm(out, home), _norm(err, home), saved))
            finally:
                d.cleanup()
        self.assertEqual(results[0], results[1])
        return results[0]

    def test_commands(self):
        r = self.both([
            '{"cmd":"status"}', '{"cmd":"set","config":{"lock_ms":120,"clicklock":true}}', '{"cmd":"history"}',
            'garbage', '{"cmd":"mice"}', '{"cmd":"nope"}', '{"cmd":"override","config":{"enabled":false}}',
            '{"cmd":"status"}', '{"cmd":"override","config":{"lock_ms":5}}', '{"cmd":"pause","on":true}',
            '{"cmd":"status"}', '{"cmd":"pause","on":false}', '{"cmd":"reset_stats"}', '{"cmd":"clicklock_stop"}',
            '{"cmd":"reload"}', '{"cmd":"set","config":{"mouse":"046d:c547","debounce_ms":20}}', '{"cmd":"status"}',
            '{"cmd":"set","config":{"lock_ms":1' + "0" * 400 + '}}', "[" * 4000, '"\\ud800"',
            '{"cmd":"set","config":{"scroll_speed":250,"scroll_speed":120}}', '{"cmd":"subscribe"}',
        ])
        self.assertIn("config applied", r[3])
        self.assertIn('"scroll_speed": 120', r[4]["config.json"])

    def test_bad_files_at_start(self):
        r = self.both(['{"cmd":"status"}', '{"cmd":"history"}'], files={
            "cfg/wheelguard/config.json": '{"lock_ms": 300, "pre_ms": "x"',
            "data/wheelguard/history.json": '{"version": 1, "days": [{"date": "2026-11-09", "ticks": 5, "dropped": 1}, 7]}',
        })
        self.assertIn("ignoring config", r[3])

    def test_config_from_file_and_flags(self):
        self.both(['{"cmd":"status"}'], args=["--lock-ms", "250", "--retry=0.5", "--log", "--vendor", "0x046d"],
                  files={"cfg/wheelguard/config.json": '{"hold_ms": 30, "clicklock": true, "clicklock_mode": "hold"}'})

    def test_sigint(self):
        rc = self.both(['{"cmd":"status"}'], sig=signal.SIGINT)[1]
        self.assertEqual(rc, 0)

    def test_command_line_errors_and_help(self):
        for args in (["--help"], ["-h"], ["-hx"], ["--l"], ["--lock-ms"], ["--lock-ms", "abc"], ["--vendor", "zz"],
                     ["foo"], ["--log=1"], ["--bogus", "x"], ["--lock-ms", "-5"], ["--lock-ms", "5000"],
                     ["--lock-ms", "-5e3"], ["--retry", "0"], ["--retry", "nan"], ["--pre-ms", "1_0", "--hold-ms", "80"],
                     ["--vendor", "0x1_0000"], ["--product", "-1"], ["--lock-ms=", "1"], ["--", "x"], ["-"],
                     ["--lock-ms", "1", "--lock-ms", "x"], ["--h"], ["--he"], ["--vendor", "010"]):
            with self.subTest(args=args):
                rc = self.both(args=args)[1]
                self.assertIn(rc, (0, 2))

    def test_second_daemon_is_refused(self):
        home = os.path.join(tempfile.gettempdir(), "wg-diff-two")
        results = []
        for cmd in (PYTHON, [RUST]):
            shutil.rmtree(home, ignore_errors=True)
            os.mkdir(home)
            first = Daemon(PYTHON, home=home)
            try:
                first.wait_ready()
                second = Daemon(cmd, home=home)
                rc, out, err = second.stop() if second.proc.wait(timeout=10) is not None else (None, "", "")
                results.append((rc, err.replace(home, "HOME")))
                self.assertTrue(os.path.exists(first.sock))
            finally:
                first.cleanup()
        self.assertEqual(results[0], results[1])
        self.assertEqual(results[0][0], 1)


@unittest.skipUnless(RUST or REQUIRE, "Rust daemon not built")
class RustSocket(unittest.TestCase):
    def test_socket_mode_stale_socket_and_cleanup(self):
        home = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, home, True)
        stale = socket.socket(socket.AF_UNIX)
        stale.bind(os.path.join(home, "wheelguard.sock"))
        stale.close()
        d = Daemon([RUST], home=home)
        self.addCleanup(d.cleanup)
        d.wait_ready()
        self.assertEqual(os.stat(d.sock).st_mode & 0o777, 0o600)
        c = d.connect()
        c.sendall(b'{"cmd":"status"}\n')
        self.assertEqual(json.loads(c.makefile("rb").readline())["type"], "status")
        c.close()
        rc, out, err = d.stop()
        self.assertEqual(rc, 0)
        self.assertIn("removing stale socket", err)
        self.assertFalse(os.path.exists(d.sock))

    def test_rollback_switch_runs_the_python_daemon(self):
        """WHEELGUARD_DAEMON=python hands over to the Python daemon (here: a stand-in that prints its args)."""
        home = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, home, True)
        fake = os.path.join(home, "py-daemon")
        Path(fake).write_text('#!/bin/sh\necho "python daemon $*"\n')
        os.chmod(fake, 0o755)
        env = dict(os.environ, WHEELGUARD_DAEMON="python", WHEELGUARD_DAEMON_PYTHON=fake)
        p = subprocess.run([RUST, "--log", "--retry", "3"], env=env, capture_output=True, timeout=10)
        self.assertEqual(p.stdout.decode(), "python daemon --log --retry 3\n")


if __name__ == "__main__":
    unittest.main()
