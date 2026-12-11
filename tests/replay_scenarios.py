"""Scenarios for the Python/Rust parity test (tests/test_rust_parity.py): recorded-style event streams and
app commands, fed to both daemons by tests/replay.py and the Rust `wg-replay` tool.

Every scenario is a dict (see tests/replay.py for the fields). The hand-written ones cover the cases that
matter most (bounce, Click-Lock, the Double-click fix, scroll speed, SYN_DROPPED, 8 kHz, hotplug-style
disconnects, suspend, settings changed mid-click); the seeded random ones mix everything, valid and not.
"""
import json
import random

EV_SYN, EV_KEY, EV_REL, EV_MSC = 0, 1, 2, 4
SYN_REPORT, SYN_DROPPED = 0, 3
REL_X, REL_Y, REL_HWHEEL, REL_WHEEL, REL_WHEEL_HI_RES, REL_HWHEEL_HI_RES = 0, 1, 6, 8, 11, 12
MSC_SCAN = 4
BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA = 272, 273, 274, 275, 276
LATENCY = 0.0002     # how long after its kernel time stamp the daemon gets to read a report


def stamp(t):
    usec = int(round(t * 1e6))
    return usec // 1_000_000, usec % 1_000_000


class Builder:
    def __init__(self, start=100.0):
        self.steps = []
        self.t = start

    def frame(self, t, events, lost=None, syn=True, batch=None):
        sec, usec = stamp(t)
        evs = [[sec, usec, et, code, val] for et, code, val in events]
        if syn:
            evs.append([sec, usec, EV_SYN, SYN_REPORT, 0])
        step = {"t": round(t + LATENCY, 6), "events": evs}
        if lost:
            step["lost"] = lost
        if batch is not None:
            batch["events"].extend(evs)
            return batch
        self.steps.append(step)
        return step

    def wheel(self, t, sign, hires=True):
        evs = [(EV_REL, REL_WHEEL, sign)]
        if hires:
            evs.append((EV_REL, REL_WHEEL_HI_RES, 120 * sign))
        return self.frame(t, evs)

    def button(self, t, code, value, scan=True):
        evs = [(EV_MSC, MSC_SCAN, 0x90001 + code - BTN_LEFT)] if scan else []
        evs.append((EV_KEY, code, value))
        return self.frame(t, evs)

    def motion(self, t, dx, dy):
        return self.frame(t, [(EV_REL, REL_X, dx), (EV_REL, REL_Y, dy)])

    def cmd(self, t, msg, client=0):
        self.steps.append({"t": round(t, 6), "client": client,
                           "line": msg if isinstance(msg, str) else json.dumps(msg)})

    def close(self, t, client=0):
        self.steps.append({"t": round(t, 6), "client": client, "close": True})

    def done(self, **kw):
        self.steps.sort(key=lambda s: s["t"])      # stable: same-time steps keep their order
        sc = {"start": 100.0, "end": self.steps[-1]["t"] + 3.0 if self.steps else 105.0, "steps": self.steps}
        sc.update(kw)
        return sc


def bounce():
    b = Builder()
    b.cmd(100.01, {"cmd": "subscribe"})
    t = 100.5
    # steady scrolling down with bounces at many gaps: inside pre, inside hold, confirmed reversals
    for gap_ms in (5, 20, 40, 59, 61, 80, 120, 200, 299, 301, 400):
        for _ in range(4):
            b.wheel(t, -1)
            t += 0.012
        b.wheel(t + gap_ms / 1000.0 - 0.012, +1)
        t += gap_ms / 1000.0 + 0.03
    # real direction change: two ups in quick succession (second reversal confirms)
    for _ in range(6):
        b.wheel(t, -1)
        t += 0.01
    b.wheel(t + 0.07, +1)
    b.wheel(t + 0.08, +1)
    t += 0.5
    # low-res only wheel and horizontal wheel pass through
    b.frame(t, [(EV_REL, REL_WHEEL, -1)])
    b.frame(t + 0.01, [(EV_REL, REL_HWHEEL, 1), (EV_REL, REL_HWHEEL_HI_RES, 120)])
    b.cmd(t + 0.5, {"cmd": "status"}, client=1)
    b.cmd(t + 0.6, {"cmd": "history"}, client=1)
    return b.done(log=True)


def clicklock_repeat():
    b = Builder()
    b.cmd(100.01, {"cmd": "subscribe"})
    b.button(100.5, BTN_LEFT, 1)
    for i in range(30):
        b.motion(100.6 + i * 0.1, 1, 0)
    b.button(106.5, BTN_LEFT, 0)              # held 6 s: Click-Lock engaged at 5 s, repeat mode
    b.button(108.0, BTN_LEFT, 1)              # a click ends it
    b.button(108.05, BTN_LEFT, 0)
    b.button(109.0, BTN_LEFT, 1)
    b.button(115.0, BTN_LEFT, 0)
    b.cmd(116.0, {"cmd": "clicklock_stop"}, client=1)
    return b.done(config_file=json.dumps({"clicklock": True, "clicklock_rate": 7}), log=True)


def clicklock_hold_drag():
    b = Builder()
    b.cmd(100.01, {"cmd": "subscribe"})
    b.button(100.5, BTN_LEFT, 1)
    for i in range(80):                        # dragging: the movement counts toward ignore_drag
        b.motion(100.55 + i * 0.01, 7, -3)
    b.button(106.0, BTN_LEFT, 0)
    b.button(107.0, BTN_LEFT, 1)
    b.button(113.0, BTN_LEFT, 0)               # engaged (hold mode): button stays down
    b.button(114.0, BTN_LEFT, 1)
    b.button(114.1, BTN_LEFT, 0)
    b.button(115.0, BTN_RIGHT, 1)
    b.button(121.0, BTN_RIGHT, 0)
    return b.done(config_file=json.dumps({"clicklock": True, "clicklock_mode": "hold", "clicklock_ms": 4000,
                                          "clicklock_max_s": 3, "clicklock_button": "right"}))


def clicklock_safety():
    b = Builder()
    b.button(100.5, BTN_RIGHT, 1)
    b.button(102.0, BTN_RIGHT, 0)
    b.cmd(102.5, {"cmd": "set", "config": {"clicklock_max_s": 2}})
    b.button(103.0, BTN_RIGHT, 1)
    b.button(104.0, BTN_RIGHT, 0)
    return b.done(config_file=json.dumps({"clicklock": True, "clicklock_button": "right", "clicklock_ms": 1000,
                                          "clicklock_max_s": 0}), end=112.0)


def debounce():
    b = Builder()
    b.cmd(100.01, {"cmd": "subscribe"})
    t = 100.5
    for gap in (0.002, 0.005, 0.009, 0.011, 0.03, 0.08):
        b.button(t, BTN_LEFT, 1)
        b.button(t + 0.04, BTN_LEFT, 0)
        b.button(t + 0.04 + gap, BTN_LEFT, 1)  # chatter: a second press right after the release
        b.button(t + 0.1 + gap, BTN_LEFT, 0)
        t += 0.5
    for code in (BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA):
        b.button(t, code, 1)
        b.button(t + 0.01, code, 0)
        b.button(t + 0.013, code, 1)
        b.button(t + 0.05, code, 0)
        t += 0.3
    b.cmd(t + 0.2, {"cmd": "status"}, client=1)
    return b.done(config_file=json.dumps({"debounce_ms": 10}))


def scroll_speed():
    b = Builder()
    t = 100.5
    for _ in range(10):
        b.wheel(t, -1)
        t += 0.02
    b.cmd(t, {"cmd": "set", "config": {"scroll_speed": 40}})
    t += 0.1
    for _ in range(10):
        b.wheel(t, 1)
        t += 0.02
    b.frame(t, [(EV_REL, REL_WHEEL_HI_RES, 30)])
    b.frame(t + 0.01, [(EV_REL, REL_WHEEL_HI_RES, 30), (EV_REL, REL_X, 3)])
    b.frame(t + 0.02, [(EV_REL, REL_WHEEL_HI_RES, 60)])
    return b.done(config_file=json.dumps({"scroll_speed": 250}), log=True)


def config_mid_hold():
    b = Builder()
    b.cmd(100.01, {"cmd": "subscribe"})
    t = 100.5
    for _ in range(3):
        b.wheel(t, -1)
        t += 0.01
    b.wheel(t + 0.065, 1)                      # held (past pre, inside hold)
    b.cmd(t + 0.07, {"cmd": "set", "config": {"hold_ms": 200, "lock_ms": 500}}, client=1)
    b.wheel(t + 0.3, -1)
    b.cmd(t + 0.4, {"cmd": "override", "config": {"enabled": False, "pre_ms": 10}}, client=2)
    b.wheel(t + 0.5, 1)
    b.wheel(t + 0.51, -1)
    b.cmd(t + 0.6, {"cmd": "set", "config": {"enabled": True}}, client=1)
    b.close(t + 0.7, client=2)                 # the override ends with its client
    b.cmd(t + 0.8, {"cmd": "override", "config": {"hold_ms": 5000}}, client=3)
    b.cmd(t + 0.9, {"cmd": "override", "config": {}}, client=3)
    b.cmd(t + 1.0, {"cmd": "set", "config": {"nope": 1}}, client=1)
    b.cmd(t + 1.1, "this is not json", client=1)
    b.cmd(t + 1.2, {"cmd": "frobnicate"}, client=1)
    b.cmd(t + 1.3, {"cmd": "reset_stats"}, client=1)
    b.cmd(t + 1.4, {"cmd": "reload"}, client=1)
    b.cmd(t + 1.5, {"cmd": "mice"}, client=1)
    b.button(t + 1.6, BTN_LEFT, 1)
    b.cmd(t + 1.7, {"cmd": "set", "config": {"clicklock": True, "clicklock_ms": 500}}, client=1)
    b.button(t + 3.0, BTN_LEFT, 0)
    return b.done(log=True)


def syn_dropped():
    b = Builder()
    b.button(100.5, BTN_LEFT, 1)
    # overflow: SYN_DROPPED, the release lost, then a partial frame and a report
    sec, usec = stamp(100.6)
    b.steps.append({"t": 100.6002, "events": [[sec, usec, EV_REL, REL_X, 5], [sec, usec, EV_SYN, SYN_DROPPED, 0],
                                               [sec, usec, EV_REL, REL_X, 9], [sec, usec, EV_SYN, SYN_REPORT, 0],
                                               [sec, usec, EV_KEY, BTN_RIGHT, 1], [sec, usec, EV_SYN, SYN_REPORT, 0]],
                    "lost": [[BTN_LEFT, 0]]})
    b.button(100.7, BTN_RIGHT, 0)
    b.wheel(100.8, -1)
    sec, usec = stamp(100.9)
    b.steps.append({"t": 100.9002, "events": [[sec, usec, EV_SYN, SYN_DROPPED, 0], [sec, usec, EV_SYN, SYN_REPORT, 0]],
                    "lost": [[BTN_MIDDLE, 1]]})
    b.button(101.0, BTN_MIDDLE, 0)
    # a frame cut in half by the end of a read
    sec, usec = stamp(101.1)
    b.steps.append({"t": 101.1002, "events": [[sec, usec, EV_KEY, BTN_SIDE, 1]]})
    b.steps.append({"t": 101.1004, "events": [[sec, usec, EV_SYN, SYN_REPORT, 0]]})
    b.button(101.2, BTN_SIDE, 0)
    return b.done(log=True)


def khz8():
    """8000 reports a second for 2 s: motion, with wheel ticks and clicks mixed in, several per read."""
    b = Builder()
    t0 = 100.5
    batch = None
    for i in range(16000):
        t = t0 + i / 8000.0
        if i % 4 == 0:                         # the daemon reads 4 reports at a time
            batch = None
        if i % 800 == 400:
            evs = [(EV_REL, REL_WHEEL, -1 if (i // 800) % 5 else 1), (EV_REL, REL_WHEEL_HI_RES, -120 if (i // 800) % 5 else 120)]
        elif i % 3000 == 1000:
            evs = [(EV_MSC, MSC_SCAN, 0x90001), (EV_KEY, BTN_LEFT, 1)]
        elif i % 3000 == 1400:
            evs = [(EV_MSC, MSC_SCAN, 0x90001), (EV_KEY, BTN_LEFT, 0)]
        else:
            evs = [(EV_REL, REL_X, (i % 7) - 3), (EV_REL, REL_Y, (i % 5) - 2)]
        batch = b.frame(t, evs, batch=batch)
    return b.done(config_file=json.dumps({"clicklock": True, "debounce_ms": 10}))


def wait_for_release():
    b = Builder()
    b.button(100.5, BTN_LEFT, 0)               # was held at start: only now may the mouse be grabbed
    b.wheel(100.6, -1)
    b.cmd(100.7, {"cmd": "status"})
    return b.done(keys=[BTN_LEFT])


def paused_while_waiting():
    b = Builder()
    b.cmd(101.0, {"cmd": "pause", "on": True})
    return b.done(keys=[BTN_RIGHT], end=110.0)


def gone():
    b = Builder()
    b.button(100.5, BTN_LEFT, 1)
    b.wheel(100.6, -1)
    b.steps.append({"t": 100.7, "gone": True})
    return b.done(config_file=json.dumps({"clicklock": True}))


def pause_mid_session():
    b = Builder()
    b.cmd(100.01, {"cmd": "subscribe"})
    b.button(100.5, BTN_MIDDLE, 1)
    b.cmd(100.6, {"cmd": "pause", "on": True}, client=1)
    return b.done()


def mouse_switch():
    b = Builder()
    b.wheel(100.5, -1)
    b.cmd(100.6, {"cmd": "set", "config": {"mouse": "046d:c547"}})
    return b.done()


def suspend():
    b = Builder()
    b.button(100.5, BTN_LEFT, 1)
    b.button(106.0, BTN_LEFT, 0)               # Click-Lock engaged (repeat)
    b.motion(108.0, 1, 1)
    return b.done(config_file=json.dumps({"clicklock": True}), suspends=[[107.0, 600.0]], end=112.0)


def bad_files():
    b = Builder()
    b.wheel(100.5, -1)
    b.cmd(100.6, {"cmd": "history"})
    return b.done(config_file='{"lock_ms": 300, "pre_ms": "x"', history_file='{"version": 1, "days": [{"date": "x"}]}')


def odd_config():
    b = Builder()
    b.wheel(100.5, -1)
    b.cmd(100.6, {"cmd": "status"})
    b.cmd(100.7, '{"cmd": "set", "config": {"lock_ms": 1e400}}')
    b.cmd(100.8, '{"cmd": "set", "config": {"lock_ms": NaN}}')
    b.cmd(100.9, '{"cmd": "set", "config": {"lock_ms": 250.5, "hold_ms": 1e1}}')
    b.cmd(101.0, '{"cmd": "set", "config": {"retry_s": 0.05}}')
    b.cmd(101.1, '{"cmd": "set", "config": {"clicklock_mode": "toggle"}}')
    b.cmd(101.2, '{"cmd": "set", "config": {"enabled": 1}}')
    b.cmd(101.3, '{"cmd": "set", "config": {"pre_ms": true}}')
    b.cmd(101.4, '{"cmd": "set", "config": {"pre_ms": 30, "pre_ms": 40}}')
    b.cmd(101.5, '{"cmd": "set", "config": {"\\ud800": 1}}')
    b.cmd(101.6, '[1, 2, 3]')
    b.cmd(101.7, '{"cmd": "set"}')
    b.cmd(101.8, '{"cmd": "status"}  ')
    b.cmd(101.9, '  ')
    b.cmd(102.0, '{"cmd": "pause", "on": "yes"}')
    b.cmd(102.1, '{"cmd": "set", "config": {"lock_ms": 12345678901234567890123}}')
    b.cmd(102.2, '{"cmd": "set", "config": {"vendor": "0x046D", "product": "c547"}}')
    return b.done(config_file='{"lock_ms": 300.0, "hold_ms": 1e1, "mouse": "3367:1970", "extra": true}',
                  overrides={"retry_s": 5})


HAND = [bounce, clicklock_repeat, clicklock_hold_drag, clicklock_safety, debounce, scroll_speed, config_mid_hold,
        syn_dropped, khz8, wait_for_release, paused_while_waiting, gone, pause_mid_session, mouse_switch, suspend,
        bad_files, odd_config]


# ------------------------------------------------------------------------------------------ random mixes

SETS = [
    {"lock_ms": 200}, {"pre_ms": 30}, {"hold_ms": 50}, {"enabled": False}, {"enabled": True},
    {"clicklock": True}, {"clicklock": False}, {"clicklock_mode": "hold"}, {"clicklock_mode": "repeat"},
    {"clicklock_ms": 500}, {"clicklock_rate": 30}, {"clicklock_max_s": 1}, {"clicklock_ignore_drag": False},
    {"clicklock_drag_counts": 5}, {"clicklock_button": "right"}, {"clicklock_button": "left"},
    {"debounce_ms": 15}, {"debounce_ms": 0}, {"debounce_ms": 4}, {"scroll_speed": 300}, {"scroll_speed": 100}, {"scroll_speed": 25},
    {"hold_ms": 9999}, {"lock_ms": -1}, {"mouse": "auto"}, {"retry_s": 1.5}, {"bogus": 1}, {"scroll_speed": 7},
]


def random_mix(seed):
    rnd = random.Random(seed)
    b = Builder()
    b.cmd(100.01, {"cmd": "subscribe"})
    t = 100.2
    held = set()
    for _ in range(rnd.randint(300, 900)):
        t += rnd.choice((0.000125, 0.001, 0.004, 0.008, 0.02, 0.05, 0.3, 1.2))
        r = rnd.random()
        if r < 0.35:
            b.wheel(t, rnd.choice((-1, -1, -1, 1)), hires=rnd.random() < 0.8)
        elif r < 0.55:
            b.motion(t, rnd.randint(-20, 20), rnd.randint(-20, 20))
        elif r < 0.75:
            code = rnd.choice((BTN_LEFT, BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA))
            value = 0 if code in held else 1
            (held.discard if value == 0 else held.add)(code)
            b.button(t, code, value, scan=rnd.random() < 0.7)
        elif r < 0.85:
            msg = rnd.choice((
                {"cmd": "set", "config": rnd.choice(SETS)},
                {"cmd": "override", "config": rnd.choice(({"enabled": False}, {"pre_ms": 5}, {}, {"clicklock": True},
                                                          {"debounce_ms": 3}))},
                {"cmd": "status"}, {"cmd": "reset_stats"}, {"cmd": "clicklock_stop"}, {"cmd": "history"},
                {"cmd": "reload"}, "garbage",
            ))
            b.cmd(t, msg, client=rnd.randint(0, 3))
        elif r < 0.88:
            b.close(t, client=rnd.randint(1, 3))
        elif r < 0.92:
            sec, usec = stamp(t)
            lost = []
            for code in list(held):
                if rnd.random() < 0.5:
                    held.discard(code)
                    lost.append([code, 0])
            b.steps.append({"t": round(t + LATENCY, 6),
                            "events": [[sec, usec, EV_REL, REL_X, 1], [sec, usec, EV_SYN, SYN_DROPPED, 0],
                                       [sec, usec, EV_SYN, SYN_REPORT, 0]], "lost": lost})
        else:
            t += rnd.choice((0.5, 3.0, 7.0))
    return b.done(log=rnd.random() < 0.5, config_file=json.dumps({"clicklock": rnd.random() < 0.5,
                                                                   "debounce_ms": rnd.choice((0, 12))}),
                  suspends=[[t / 2 + 50, 100.0]] if rnd.random() < 0.3 else [])


def all_scenarios(random_count=20):
    out = {f.__name__: f() for f in HAND}
    for seed in range(random_count):
        out[f"random_{seed}"] = random_mix(seed)
    return out
