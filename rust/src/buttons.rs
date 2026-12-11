//! Click debounce ("Double-click fix", debounce.py), Click-Lock (clicklock.py) and scroll speed
//! (scrollspeed.py). Pure like the filter: events and timestamps in, events out, decisions identical to
//! the Python code's. See the Python modules for the behaviour in words.

use crate::config::{Button, Mode, Num};
use crate::ev::*;

// ================================================================================ Double-click fix

pub const DEBOUNCE_BUTTONS: [u16; 5] = [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA];

pub struct ClickDebounce {
    window: f64,
    /// buttons the desktop has been told are pressed
    down: Vec<u16>,
    /// button -> time of its release that is being held back, in insertion order (a Python dict)
    pub held: Vec<(u16, f64)>,
    /// the buttons whose bounce the last process() merged
    pub merged_codes: Vec<u16>,
}

impl ClickDebounce {
    pub fn new(window_ms: Num) -> ClickDebounce {
        let mut d = ClickDebounce {
            window: 0.0,
            down: Vec::new(),
            held: Vec::new(),
            merged_codes: Vec::new(),
        };
        d.configure(window_ms);
        d
    }

    pub fn configure(&mut self, window_ms: Num) {
        self.window = f64::max(0.0, window_ms.f()) / 1000.0;
    }

    pub fn reset(&mut self) {
        self.down.clear();
        self.held.clear();
    }

    pub fn deadline(&self) -> Option<f64> {
        if self.held.is_empty() {
            return None;
        }
        let m = self.held.iter().map(|h| h.1).fold(f64::INFINITY, f64::min);
        Some(m + self.window)
    }

    fn discard_down(&mut self, code: u16) {
        self.down.retain(|&c| c != code);
    }

    /// The held releases whose window is over at `now`, as [(release time, [event])], oldest first.
    pub fn flush(&mut self, now: f64) -> Vec<(f64, Frame)> {
        if self.held.is_empty() {
            return Vec::new();
        }
        let mut due: Vec<(f64, u16)> = self
            .held
            .iter()
            .filter(|&&(_, t)| now < t || now - t >= self.window)
            .map(|&(c, t)| (t, c))
            .collect();
        due.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.cmp(&b.1))
        });
        let mut out = Vec::with_capacity(due.len());
        for (t, code) in due {
            self.held.retain(|h| h.0 != code);
            self.discard_down(code);
            out.push((t, vec![(EV_KEY, code, 0)]));
        }
        out
    }

    pub fn drain(&mut self) -> Vec<(f64, Frame)> {
        self.flush(f64::INFINITY)
    }

    /// One frame at time t: (events to pass on, bounces merged).
    pub fn process(&mut self, events: &[Event], t: f64) -> (Frame, i64) {
        let mut out: Frame = self.flush(t).into_iter().flat_map(|(_, evs)| evs).collect();
        self.merged_codes.clear();
        if !events.iter().any(|e| e.0 == EV_KEY && DEBOUNCE_BUTTONS.contains(&e.1)) {
            out.extend_from_slice(events);
            return (out, 0);
        }
        let mut merged = 0;
        let mut swallowed = false;
        for &ev in events {
            let (etype, code, value) = ev;
            if etype != EV_KEY || !DEBOUNCE_BUTTONS.contains(&code) {
                out.push(ev);
                continue;
            }
            if value == 1 {
                if let Some(i) = self.held.iter().position(|h| h.0 == code) {
                    self.held.remove(i);
                    merged += 1;
                    self.merged_codes.push(code);
                    swallowed = true;
                    continue;
                }
                if !self.down.contains(&code) {
                    self.down.push(code);
                }
                out.push(ev);
            } else if value == 0 {
                if self.down.contains(&code) && self.window > 0.0 {
                    if self.held.iter().any(|h| h.0 == code) {
                        swallowed = true;
                        continue;
                    }
                    self.held.push((code, t));
                    swallowed = true;
                    continue;
                }
                self.discard_down(code);
                out.push(ev);
            } else {
                out.push(ev);
            }
        }
        if swallowed {
            out.retain(|e| !(e.0 == EV_MSC && e.1 == MSC_SCAN));
        }
        (out, merged)
    }
}

// ================================================================================ Click-Lock

pub const DRAG_COUNTS: i64 = 400;

pub struct ClickLock {
    pub button: u16,
    phys_down: bool,
    virtual_down: bool,
    pub locked: bool,
    pub pressed_at: Option<f64>,
    stop_pending: bool,
    next_t: Option<f64>,
    locked_at: Option<f64>,
    qualified_at: Option<f64>,
    pub timed_out: bool,
    moved_x: i64,
    moved_y: i64,
    enabled: bool,
    hold: f64,
    mode: Mode,
    half: f64,
    ignore_drag: bool,
    drag_counts: Num,
    /// the safety timer in seconds (0 = none), as Python keeps it (for the "%g" in the log)
    pub max_s: Num,
}

pub struct ClickLockSettings {
    pub enabled: bool,
    pub hold_ms: Num,
    pub mode: Mode,
    pub rate: Num,
    pub max_s: Num,
    pub ignore_drag: bool,
    pub drag_counts: Num,
    pub button: Button,
}

impl ClickLock {
    pub fn new(s: &ClickLockSettings) -> ClickLock {
        let mut c = ClickLock {
            button: BTN_LEFT,
            phys_down: false,
            virtual_down: false,
            locked: false,
            pressed_at: None,
            stop_pending: false,
            next_t: None,
            locked_at: None,
            qualified_at: None,
            timed_out: false,
            moved_x: 0,
            moved_y: 0,
            enabled: false,
            hold: 5.0,
            mode: Mode::Repeat,
            half: 0.05,
            ignore_drag: true,
            drag_counts: Num::Int(DRAG_COUNTS),
            max_s: Num::Int(0),
        };
        c.configure(s);
        c
    }

    pub fn configure(&mut self, s: &ClickLockSettings) {
        self.button = match s.button {
            Button::Left => BTN_LEFT,
            Button::Right => BTN_RIGHT,
        };
        self.enabled = s.enabled;
        self.hold = s.hold_ms.f() / 1000.0;
        self.mode = s.mode;
        // max(1, rate): the int 1 when rate is below it
        let rate = if Num::Int(1).ge(s.rate) && Num::Int(1) != s.rate {
            1.0
        } else {
            s.rate.f()
        };
        self.half = 0.5 / rate;
        self.ignore_drag = s.ignore_drag;
        // max(1, drag_counts or DRAG_COUNTS)
        let dc = if s.drag_counts.is_zero() {
            Num::Int(DRAG_COUNTS)
        } else {
            s.drag_counts
        };
        self.drag_counts = if Num::Int(1).gt(dc) { Num::Int(1) } else { dc };
        // max(0, max_s or 0)
        self.max_s = if s.max_s.gt(0) { s.max_s } else { Num::Int(0) };
        if !self.enabled {
            self.pressed_at = None;
        }
    }

    fn key(&self, value: i32) -> Frame {
        vec![(EV_KEY, self.button, value)]
    }

    pub fn active(&self) -> bool {
        self.locked
    }

    pub fn deadline(&self) -> Option<f64> {
        if self.locked {
            let limit = if self.max_s.is_zero() {
                None
            } else {
                self.locked_at.map(|l| l + self.max_s.f())
            };
            return match (limit, self.next_t) {
                (None, n) => n,
                (Some(l), None) => Some(l),
                (Some(l), Some(n)) => Some(if n <= l { n } else { l }),
            };
        }
        self.pressed_at.map(|p| p + self.hold)
    }

    /// One frame at time t: (frames to write first, the frame itself, whether `active` changed).
    pub fn process(&mut self, events: &[Event], t: f64) -> (Vec<Frame>, Frame, bool) {
        let (mut frames, mut changed) = self.flush(t);
        if self.pressed_at.is_some() && self.phys_down && self.ignore_drag && self.mode == Mode::Repeat {
            self.track_motion(events);
        }
        if self.locked
            && events
                .iter()
                .any(|e| e.0 == EV_KEY && e.1 != self.button && e.2 == 1 && (BTN_MOUSE..BTN_JOYSTICK).contains(&e.1))
        {
            let (stop_frames, _) = self.stop();
            frames.extend(stop_frames);
            changed = true;
        }
        let Some(idx) = events.iter().position(|e| e.0 == EV_KEY && e.1 == self.button) else {
            return (frames, events.to_vec(), changed);
        };
        let value = events[idx].2;
        let mut out: Option<i32> = None;
        if value == 1 {
            self.phys_down = true;
            if self.locked {
                self.locked = false;
                self.next_t = None;
                self.stop_pending = true;
                changed = true;
                if self.mode == Mode::Repeat && self.virtual_down {
                    out = Some(0);
                    self.virtual_down = false;
                }
            } else {
                out = Some(1);
                self.virtual_down = true;
                self.pressed_at = if self.enabled { Some(t) } else { None };
                self.moved_x = 0;
                self.moved_y = 0;
            }
        } else if value == 0 {
            self.phys_down = false;
            self.pressed_at = None;
            if self.stop_pending {
                self.stop_pending = false;
                if self.virtual_down {
                    out = Some(0);
                    self.virtual_down = false;
                }
            } else if self.locked && self.qualified_at.is_some_and(|q| t < q) {
                self.locked = false;
                self.next_t = None;
                self.locked_at = None;
                self.qualified_at = None;
                changed = true;
                if self.virtual_down {
                    out = Some(0);
                    self.virtual_down = false;
                }
            } else if !self.locked {
                out = Some(0);
                self.virtual_down = false;
            }
        } else if !self.locked && !self.stop_pending {
            out = Some(value);
        }
        let mut rest = events.to_vec();
        match out {
            None => {
                rest.remove(idx);
                rest.retain(|e| !(e.0 == EV_MSC && e.1 == MSC_SCAN));
            }
            Some(v) => rest[idx] = (EV_KEY, self.button, v),
        }
        (frames, rest, changed)
    }

    fn track_motion(&mut self, events: &[Event]) {
        for &(t, c, v) in events {
            if t == EV_REL && c == REL_X {
                self.moved_x += v as i64;
            } else if t == EV_REL && c == REL_Y {
                self.moved_y += v as i64;
            }
        }
        let dist = (self.moved_x as f64).hypot(self.moved_y as f64);
        if Num::Float(dist).gt(self.drag_counts) {
            self.pressed_at = None;
        }
    }

    pub fn flush(&mut self, now: f64) -> (Vec<Frame>, bool) {
        let mut frames = Vec::new();
        let mut changed = false;
        if self.locked && !self.max_s.is_zero() {
            if let Some(l) = self.locked_at {
                if now >= l + self.max_s.f() {
                    let (f, _) = self.stop();
                    self.timed_out = true;
                    return (f, true);
                }
            }
        }
        if !self.locked && self.phys_down && self.pressed_at.is_some_and(|p| now >= p + self.hold) {
            self.qualified_at = Some(self.pressed_at.unwrap() + self.hold);
            self.locked = true;
            self.pressed_at = None;
            changed = true;
            self.locked_at = Some(now);
            self.timed_out = false;
            if self.mode == Mode::Repeat {
                frames.push(self.key(0));
                self.virtual_down = false;
                self.next_t = Some(now + self.half);
            }
        } else if self.locked && self.next_t.is_some_and(|n| now >= n) {
            self.virtual_down = !self.virtual_down;
            frames.push(self.key(if self.virtual_down { 1 } else { 0 }));
            let mut n = self.next_t.unwrap() + self.half;
            if n <= now {
                n = now + self.half;
            }
            self.next_t = Some(n);
        }
        (frames, changed)
    }

    pub fn stop(&mut self) -> (Vec<Frame>, bool) {
        let was = self.locked;
        self.locked = false;
        self.next_t = None;
        self.pressed_at = None;
        self.locked_at = None;
        self.qualified_at = None;
        let mut frames = Vec::new();
        if !self.stop_pending && self.virtual_down != self.phys_down {
            self.virtual_down = self.phys_down;
            frames.push(self.key(if self.phys_down { 1 } else { 0 }));
        }
        (frames, was)
    }

    pub fn reset(&mut self) {
        self.phys_down = false;
        self.virtual_down = false;
        self.locked = false;
        self.stop_pending = false;
        self.pressed_at = None;
        self.next_t = None;
        self.locked_at = None;
        self.qualified_at = None;
    }
}

// ================================================================================ Scroll speed

pub const SCROLL_DEFAULT: i64 = 100;
const NOTCH: i64 = 120;

pub struct ScrollSpeed {
    percent: i64,
    part: i64,
    notch: i64,
}

impl ScrollSpeed {
    pub fn new(percent: Num) -> ScrollSpeed {
        let mut s = ScrollSpeed {
            percent: SCROLL_DEFAULT,
            part: 0,
            notch: 0,
        };
        s.configure(percent);
        s
    }

    pub fn configure(&mut self, percent: Num) {
        // int(percent or DEFAULT)
        let p = if percent.is_zero() {
            SCROLL_DEFAULT
        } else {
            percent.f().trunc() as i64
        };
        if p != self.percent {
            self.percent = p;
            self.reset();
        }
    }

    pub fn active(&self) -> bool {
        self.percent != SCROLL_DEFAULT
    }

    pub fn reset(&mut self) {
        self.part = 0;
        self.notch = 0;
    }

    fn scale(&mut self, hires: i64) -> (i64, i64) {
        if (hires > 0) != (self.notch > 0 || self.part > 0) && (self.notch != 0 || self.part != 0) {
            self.reset();
        }
        let total = hires * self.percent + self.part;
        let out = (total as f64 / 100.0) as i64; // int(total / 100): true division, then toward zero
        self.part = total - out * 100;
        self.notch += out;
        let notches = (self.notch as f64 / NOTCH as f64) as i64;
        self.notch -= notches * NOTCH;
        (out, notches)
    }

    pub fn frame(&mut self, events: Frame) -> Frame {
        let (mut wheel, mut hires) = (None, None);
        for &(t, c, v) in &events {
            if t == EV_REL {
                if c == REL_WHEEL {
                    wheel = Some(v);
                } else if c == REL_WHEEL_HI_RES {
                    hires = Some(v);
                }
            }
        }
        if wheel.is_none() && hires.is_none() {
            return events;
        }
        let input = match hires {
            Some(h) => h as i64,
            None => wheel.unwrap() as i64 * NOTCH,
        };
        let (out_hires, out_wheel) = self.scale(input);
        let mut rest: Frame = events
            .into_iter()
            .filter(|e| !(e.0 == EV_REL && (e.1 == REL_WHEEL || e.1 == REL_WHEEL_HI_RES)))
            .collect();
        if out_hires != 0 {
            rest.push((EV_REL, REL_WHEEL_HI_RES, out_hires as i32));
        }
        if out_wheel != 0 {
            rest.push((EV_REL, REL_WHEEL, out_wheel as i32));
        }
        rest
    }

    pub fn frames(&mut self, frames: Vec<Frame>) -> Vec<Frame> {
        if self.percent == SCROLL_DEFAULT {
            return frames;
        }
        frames
            .into_iter()
            .map(|f| self.frame(f))
            .filter(|f| !f.is_empty())
            .collect()
    }
}
