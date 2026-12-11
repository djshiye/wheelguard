"""Parity: the Rust daemon must do exactly what the Python daemon does.

Both daemons' real session loops are fed the same event streams and app commands (tests/replay_scenarios.py)
with a simulated clock: tests/replay.py runs the Python one, the `wg-replay` tool the Rust one. Everything
that comes out is compared byte for byte: every event written to the virtual mouse (in order), grabs and
releases, every log and --log line, every message to the app, and the config and history files.

Needs the Rust tools built (cargo build --release in rust/). Set WHEELGUARD_RUST_BIN to the folder holding
wg-replay and wheelguard-daemon to use another build; set WHEELGUARD_REQUIRE_RUST=1 to fail instead of
skipping when they are missing (CI does).
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tests"))

import replay_scenarios  # noqa: E402


def rust_bin(name):
    folders = [os.environ.get("WHEELGUARD_RUST_BIN")] if os.environ.get("WHEELGUARD_RUST_BIN") else []
    folders += [ROOT / "rust" / "target" / "release", ROOT / "rust" / "target" / "debug"]
    for folder in folders:
        p = Path(folder) / name
        if p.is_file() and os.access(p, os.X_OK):
            return str(p)
    return None


REPLAY = rust_bin("wg-replay")
REQUIRE = os.environ.get("WHEELGUARD_REQUIRE_RUST") == "1"
ENV = dict(os.environ, TZ="UTC", LC_ALL="C.UTF-8")


def run_both(scenario):
    results = []
    with tempfile.TemporaryDirectory() as tmp:
        sc_path = os.path.join(tmp, "scenario.json")
        with open(sc_path, "w") as f:
            json.dump(scenario, f)
        for cmd in ([sys.executable, str(ROOT / "tests" / "replay.py")], [REPLAY]):
            work = os.path.join(tmp, "work")         # the same path for both: it shows up in log lines
            if os.path.isdir(work):
                shutil.rmtree(work)
            os.mkdir(work)
            p = subprocess.run([*cmd, sc_path, work], capture_output=True, env=ENV, timeout=600)
            if p.returncode != 0:
                raise AssertionError(f"{cmd[-1]} failed:\n{p.stderr.decode(errors='replace')[-3000:]}")
            results.append(json.loads(p.stdout))
    return results


def first_difference(a, b):
    for i, (x, y) in enumerate(zip(a, b, strict=False)):
        if x != y:
            return i, x, y
    return min(len(a), len(b)), a[len(b):][:1], b[len(a):][:1]


@unittest.skipUnless(REPLAY or REQUIRE, "Rust tools not built (cargo build --release in rust/)")
class Parity(unittest.TestCase):
    def check(self, name, scenario):
        py, rs = run_both(scenario)
        self.assertEqual(py["result"], rs["result"], name)
        if py["trace"] != rs["trace"]:
            i, x, y = first_difference(py["trace"], rs["trace"])
            ctx = py["trace"][max(0, i - 5):i]
            self.fail(f"{name}: output differs at item {i} of {len(py['trace'])}/{len(rs['trace'])}:\n"
                      f"  before: {ctx}\n  python: {x}\n  rust:   {y}")
        self.assertEqual(py["messages"], rs["messages"], name)
        self.assertEqual(py["files"], rs["files"], name)
        self.assertEqual(py["end_time"], rs["end_time"], name)
        return py

    def test_scenarios(self):
        count = int(os.environ.get("WHEELGUARD_PARITY_RANDOM", "20"))
        for name, sc in replay_scenarios.all_scenarios(count).items():
            with self.subTest(name):
                out = self.check(name, sc)
                self.assertTrue(out["trace"] or out["result"] != "stop", f"{name} produced nothing")


if __name__ == "__main__":
    unittest.main()
