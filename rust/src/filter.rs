//! The bounce filter for scroll-wheel ticks (core.py) and its frame-level glue (frames.py). Pure: no I/O
//! and no clock of its own, the same decisions for the same (time, direction) input as the Python code.

use crate::ev::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Emit,
    Drop,
    Hold,
    Pass,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Emit => "emit",
            Kind::Drop => "drop",
            Kind::Hold => "hold",
            Kind::Pass => "pass",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub kind: Kind,
    pub t: f64,
    pub sign: i32,
    pub gap_ms: Option<f64>,
    pub held: bool,
    pub reason: &'static str,
}

fn dec(kind: Kind, t: f64, sign: i32, gap_ms: Option<f64>, held: bool, reason: &'static str) -> Decision {
    Decision {
        kind,
        t,
        sign,
        gap_ms,
        held,
        reason,
    }
}

pub struct WheelFilter {
    lock: f64,
    pre: f64,
    hold: f64,
    lock_dir: i32,
    last_t: f64,
    /// (t, sign, gap_ms) of the held reversal, if any.
    pub held: Option<(f64, i32, Option<f64>)>,
    prev_t: Option<f64>,
    /// The wheel events of the held reversal (frames.py keeps them on the filter as `held_events`).
    held_events: Option<Frame>,
}

impl WheelFilter {
    pub fn new(lock_ms: f64, pre_ms: f64, hold_ms: f64) -> WheelFilter {
        WheelFilter {
            lock: lock_ms / 1000.0,
            pre: pre_ms / 1000.0,
            hold: hold_ms / 1000.0,
            lock_dir: 0,
            last_t: 0.0,
            held: None,
            prev_t: None,
            held_events: None,
        }
    }

    /// When the held tick must be released, or None.
    pub fn deadline(&self) -> Option<f64> {
        self.held.map(|h| h.0 + self.hold)
    }

    pub fn flush(&mut self, now: f64, out: &mut Vec<Decision>) {
        let Some((t, sign, gap)) = self.held else { return };
        if now < t + self.hold {
            return;
        }
        self.held = None;
        self.lock_dir = sign;
        self.last_t = t;
        out.push(dec(Kind::Emit, t, sign, gap, true, "hold expired, direction switched"));
    }

    pub fn feed(&mut self, t: f64, sign: i32) -> Vec<Decision> {
        let mut out = Vec::with_capacity(2);
        self.flush(t, &mut out);
        let gap = self.prev_t.map(|p| (t - p) * 1000.0);
        self.prev_t = Some(t);

        if self.lock_dir == 0 || t - self.last_t >= self.lock {
            if let Some((ht, hs, hg)) = self.held.take() {
                if hs == sign {
                    out.push(dec(Kind::Emit, ht, hs, hg, true, "confirmed by second reversal"));
                } else {
                    out.push(dec(Kind::Drop, ht, hs, hg, true, "bounce (direction resumed)"));
                }
            }
            self.lock_dir = sign;
            self.last_t = t;
            out.push(dec(Kind::Emit, t, sign, gap, false, "no lock"));
            return out;
        }
        if sign == self.lock_dir {
            if let Some((ht, hs, hg)) = self.held.take() {
                out.push(dec(Kind::Drop, ht, hs, hg, true, "bounce (lock direction resumed)"));
            }
            self.last_t = t;
            out.push(dec(Kind::Emit, t, sign, gap, false, "lock direction"));
            return out;
        }
        // Reversal.
        if let Some((ht, hs, hg)) = self.held.take() {
            self.lock_dir = sign;
            self.last_t = t;
            out.push(dec(Kind::Emit, ht, hs, hg, true, "confirmed by second reversal"));
            out.push(dec(Kind::Emit, t, sign, gap, false, "confirmed by second reversal"));
            return out;
        }
        if t - self.last_t < self.pre {
            out.push(dec(Kind::Drop, t, sign, gap, false, "reversal right after lock tick"));
            return out;
        }
        self.held = Some((t, sign, gap));
        out.push(dec(Kind::Hold, t, sign, gap, false, "reversal held"));
        out
    }
}

/// Direction (+1/-1) of the vertical wheel tick in a frame, or 0 if there is none.
pub fn tick_sign(events: &[Event]) -> i32 {
    let (mut wheel, mut hires) = (0i32, 0i32);
    for &(t, c, v) in events {
        if t != EV_REL {
            continue;
        }
        if c == REL_WHEEL {
            wheel = v;
        } else if c == REL_WHEEL_HI_RES {
            hires = v;
        }
    }
    let v = if wheel != 0 { wheel } else { hires };
    v.signum()
}

fn is_wheel(ev: &Event) -> bool {
    ev.0 == EV_REL && (ev.1 == REL_WHEEL || ev.1 == REL_WHEEL_HI_RES)
}

/// Own frame for a held tick that is being let through.
pub fn release_frame(sign: i32) -> Frame {
    vec![(EV_REL, REL_WHEEL_HI_RES, 120 * sign), (EV_REL, REL_WHEEL, sign)]
}

fn held_frames(wf: &mut WheelFilter, decisions: &[Decision], out: &mut Vec<Frame>) {
    for d in decisions {
        if d.held {
            let held = wf.held_events.take();
            if d.kind == Kind::Emit {
                match held {
                    Some(h) if !h.is_empty() => out.push(h),
                    _ => out.push(release_frame(d.sign)),
                }
            }
        }
    }
}

/// Run one frame (stamped t) through the filter: (frames to write, decisions).
pub fn process_frame(wf: &mut WheelFilter, events: &[Event], t: f64) -> (Vec<Frame>, Vec<Decision>) {
    let sign = tick_sign(events);
    if sign == 0 {
        return (
            if events.is_empty() {
                vec![]
            } else {
                vec![events.to_vec()]
            },
            vec![],
        );
    }
    let decisions = wf.feed(t, sign);
    let mut frames = Vec::new();
    held_frames(wf, &decisions, &mut frames);
    let current = decisions.iter().find(|d| !d.held).unwrap().kind;
    if current == Kind::Hold {
        wf.held_events = Some(events.iter().copied().filter(is_wheel).collect());
    }
    if current == Kind::Emit {
        frames.push(events.to_vec());
    } else {
        let rest: Frame = events.iter().copied().filter(|e| !is_wheel(e)).collect();
        if !rest.is_empty() {
            frames.push(rest);
        }
    }
    (frames, decisions)
}

/// Release an expired hold.
pub fn flush_frames(wf: &mut WheelFilter, now: f64) -> (Vec<Frame>, Vec<Decision>) {
    let mut decisions = Vec::new();
    wf.flush(now, &mut decisions);
    let mut frames = Vec::new();
    held_frames(wf, &decisions, &mut frames);
    (frames, decisions)
}
