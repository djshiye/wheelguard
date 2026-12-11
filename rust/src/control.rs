//! Daemon state shared by the input path and the IPC server (control.py): live config, filter, counters,
//! status. No device or socket access here. Events for subscribers are queued in `out` (already encoded,
//! in the order Python's publish() would have sent them) and sent by the server right after each call.

use crate::buttons::{ClickDebounce, ClickLock, ClickLockSettings, ScrollSpeed};
use crate::config::{self, CVal, Config, LoadError, Num, CLICKLOCK_KEYS, OVERRIDE_KEYS};
use crate::ev::*;
use crate::filter::{flush_frames, process_frame, tick_sign, Decision, Kind, WheelFilter};
use crate::history::History;
use crate::json::{self, jstr, jstr_eq, Obj, Value};
use crate::mice::{self, MouseEntry};
use crate::pyfmt;
use crate::util::log;
use crate::watchers::Power;
use std::os::unix::fs::MetadataExt;
use std::rc::Rc;

pub const POLL_S: f64 = 2.0;
const MICE_MIN_GAP_S: f64 = 3.0;
const HOUSEKEEPING_S: f64 = 0.25;
const PROTECTION_KEYS: [&str; 3] = ["pre_ms", "hold_ms", "lock_ms"];
const BUTTON_NAMES: [(u16, &str); 5] = [
    (BTN_LEFT, "left"),
    (BTN_RIGHT, "right"),
    (BTN_MIDDLE, "middle"),
    (BTN_SIDE, "back"),
    (BTN_EXTRA, "forward"),
];

pub fn version() -> &'static str {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| {
        let src = include_str!("../../wheelguard/__init__.py");
        src.split('"').nth(1).unwrap_or("0").to_string()
    })
}

#[derive(Clone, Debug)]
pub struct Stats {
    pub ticks: i64,
    pub passed: i64,
    pub dropped: i64,
    pub debounced: i64,
    pub debounced_by: [i64; 5],
    pub since: f64,
}

impl Stats {
    fn new(since: f64) -> Stats {
        Stats {
            ticks: 0,
            passed: 0,
            dropped: 0,
            debounced: 0,
            debounced_by: [0; 5],
            since,
        }
    }
}

/// Identifies the client that owns a temporary override (Python compares the client objects).
pub type ClientId = u64;

/// The outcome of a command that Python would have let raise (the IPC server answers "internal error").
pub struct Internal(pub String);

pub struct Controller {
    pub config_path: String,
    overrides: Obj,
    clock: Rc<dyn Fn() -> f64>,
    wall: Rc<dyn Fn() -> f64>,
    pub connected: bool,
    pub device: Option<String>,
    pub ident: Option<String>,
    pub model: Option<&'static str>,
    pub connection: Option<&'static str>,
    pub error: Option<String>,
    pub stats: Stats,
    pub override_: Vec<(String, CVal)>,
    pub override_owner: Option<ClientId>,
    pub paused: bool,
    pub wake: bool,
    pub file_cfg: Config,
    pub cfg: Config,
    power: Box<dyn Power>,
    mouse_lister: Option<fn() -> Vec<MouseEntry>>,
    pub history: Option<History>,
    pub mice: Vec<MouseEntry>,
    mice_at: Option<f64>,
    mice_stale: bool,
    pub restart_requested: bool,
    /// the "mouse" setting as scan.selected() reports it ("auto" unless it is an ID pair)
    pub selected: String,
    pub wf: WheelFilter,
    pub cl: ClickLock,
    pub deb: ClickDebounce,
    pub scroll: ScrollSpeed,
    outbox: Vec<Frame>,
    outbox_decisions: Vec<Decision>,
    prev_t: Option<f64>,
    housekeeping_at: Option<f64>,
    mtime: Option<i128>,
    next_poll: f64,
    /// encoded events waiting to go to the subscribers
    pub out: Vec<Vec<u8>>,
    /// someone would receive a published event right now (a subscriber, or a command is running)
    pub listening: bool,
}

fn new_filter(cfg: &Config) -> WheelFilter {
    WheelFilter::new(cfg.lock_ms.f(), cfg.pre_ms.f(), cfg.hold_ms.f())
}

fn clicklock_args(c: &Config) -> ClickLockSettings {
    ClickLockSettings {
        enabled: c.clicklock,
        hold_ms: c.clicklock_ms,
        mode: c.clicklock_mode,
        rate: c.clicklock_rate,
        max_s: c.clicklock_max_s,
        ignore_drag: c.clicklock_ignore_drag,
        drag_counts: c.clicklock_drag_counts,
        button: c.clicklock_button,
    }
}

fn selected_of(mouse: &str) -> String {
    if config::parse_choice(mouse).is_some() {
        mouse.to_string()
    } else {
        "auto".into()
    }
}

pub struct ControllerParts {
    pub overrides: Obj,
    pub config_path: String,
    pub clock: Rc<dyn Fn() -> f64>,
    pub wall: Rc<dyn Fn() -> f64>,
    pub power: Box<dyn Power>,
    pub mouse_lister: Option<fn() -> Vec<MouseEntry>>,
    /// made after the config is known to be valid, like Python's Controller makes its History
    pub history: Option<Box<dyn FnOnce() -> History>>,
}

impl Controller {
    /// Err: the command-line flags don't make a valid config (argparse's error).
    pub fn new(p: ControllerParts) -> Result<Controller, String> {
        let file_cfg = match config::load(&p.config_path) {
            Ok(c) => c,
            Err(e) => {
                log(format!("ignoring config: {}", e.message()));
                Config::default()
            }
        };
        let cfg = config::normalize_obj(&p.overrides, &file_cfg)?;
        let history = p.history.map(|f| f());
        let now = (p.clock)();
        let since = (p.wall)();
        let mut c = Controller {
            config_path: p.config_path,
            overrides: p.overrides,
            clock: p.clock,
            wall: p.wall,
            connected: false,
            device: None,
            ident: None,
            model: None,
            connection: None,
            error: Some("mouse not found".into()),
            stats: Stats::new(since),
            override_: Vec::new(),
            override_owner: None,
            paused: false,
            wake: false,
            file_cfg,
            selected: selected_of(&cfg.mouse),
            wf: new_filter(&cfg),
            cl: ClickLock::new(&clicklock_args(&cfg)),
            deb: ClickDebounce::new(cfg.debounce_ms),
            scroll: ScrollSpeed::new(cfg.scroll_speed),
            cfg,
            power: p.power,
            mouse_lister: p.mouse_lister,
            history,
            mice: Vec::new(),
            mice_at: None,
            mice_stale: false,
            restart_requested: false,
            outbox: Vec::new(),
            outbox_decisions: Vec::new(),
            prev_t: None,
            housekeeping_at: None,
            mtime: None,
            next_poll: now + POLL_S,
            out: Vec::new(),
            listening: false,
        };
        c.mtime = c.stat_mtime();
        Ok(c)
    }

    fn now(&self) -> f64 {
        (self.clock)()
    }

    // ------------------------------------------------------------------ publishing

    fn publish(&mut self, msg: &Value) {
        if self.listening {
            let mut s = String::with_capacity(256);
            json::write_value(&mut s, msg);
            s.push('\n');
            self.out.push(s.into_bytes());
        }
    }

    fn publish_status(&mut self) {
        if self.listening {
            let st = self.status();
            self.publish(&st);
        }
    }

    // ------------------------------------------------------------------ status

    pub fn override_value(&self) -> Value {
        Value::Object(Obj(self
            .override_
            .iter()
            .map(|(k, v)| (jstr(k), v.to_internal()))
            .collect()))
    }

    pub fn status(&self) -> Value {
        let s = &self.stats;
        let by = Value::Object(Obj(BUTTON_NAMES
            .iter()
            .enumerate()
            .map(|(i, (_, n))| (jstr(n), Value::Int(s.debounced_by[i])))
            .collect()));
        let stats = json::obj(vec![
            ("ticks", Value::Int(s.ticks)),
            ("passed", Value::Int(s.passed)),
            ("dropped", Value::Int(s.dropped)),
            ("debounced", Value::Int(s.debounced)),
            ("debounced_by", by),
            ("since", Value::Float(s.since)),
        ]);
        let st = |v: Option<&'static str>| v.map(json::s).unwrap_or(Value::Null);
        json::obj(vec![
            ("type", json::s("status")),
            ("version", json::s(version())),
            ("connected", Value::Bool(self.connected)),
            ("device", json::opt_s(&self.device)),
            ("ident", json::opt_s(&self.ident)),
            ("model", st(self.model)),
            ("connection", st(self.connection)),
            ("error", json::opt_s(&self.error)),
            ("config", self.cfg.to_wire()),
            ("override", self.override_value()),
            ("paused", Value::Bool(self.paused)),
            ("stats", stats),
            ("mice", self.mice_value()),
            ("clicklock_active", Value::Bool(self.cl.active())),
        ])
    }

    pub fn mice_value(&self) -> Value {
        Value::Array(self.mice.iter().map(|m| m.to_value()).collect())
    }

    pub fn history_days(&self) -> Value {
        match &self.history {
            Some(h) => h.to_list(),
            None => Value::Array(vec![]),
        }
    }

    pub fn invalidate_mice(&mut self) {
        self.mice_stale = true;
    }

    pub fn refresh_mice(&mut self, max_age: f64) {
        let now = self.now();
        let Some(lister) = self.mouse_lister else { return };
        if let Some(at) = self.mice_at {
            let age = now - at;
            if age < MICE_MIN_GAP_S || (age < max_age && !self.mice_stale) {
                return;
            }
        }
        self.mice_at = Some(now);
        self.mice_stale = false;
        self.mice = lister();
    }

    pub fn set_device(
        &mut self,
        connected: bool,
        device: Option<String>,
        error: Option<String>,
        ident: Option<(u16, u16)>,
    ) {
        let known = match (connected, ident) {
            (true, Some((v, p))) => mice::identify(v, p),
            _ => None,
        };
        let (model, connection) = (known.map(|k| k.0), known.map(|k| k.1));
        let changed = (connected, &device, &error, model, connection)
            != (self.connected, &self.device, &self.error, self.model, self.connection);
        self.connected = connected;
        self.device = device;
        self.error = error;
        self.ident = match (connected, ident) {
            (true, Some((v, p))) => Some(config::format_choice(v, p)),
            _ => None,
        };
        self.model = model;
        self.connection = connection;
        if !connected {
            self.reset_filter();
            if let Some(h) = self.history.as_mut() {
                h.save(false);
            }
        }
        if changed {
            self.invalidate_mice();
            self.publish_status();
        }
    }

    // ------------------------------------------------------------------ input path

    pub fn reset_filter(&mut self) {
        self.wf = new_filter(&self.cfg);
        self.cl.reset();
        self.deb.reset();
        self.scroll.reset();
        self.outbox.clear();
        self.outbox_decisions.clear();
        self.prev_t = None;
    }

    /// The earliest deadline: when handle_flush() must run next.
    pub fn next_deadline(&self) -> Option<f64> {
        let mut best = if self.wf.held.is_none() {
            None
        } else {
            self.wf.deadline()
        };
        if self.cl.locked || self.cl.pressed_at.is_some() {
            if let Some(due) = self.cl.deadline() {
                if best.is_none_or(|b| due < b) {
                    best = Some(due);
                }
            }
        }
        if !self.deb.held.is_empty() {
            let due = self.deb.deadline().unwrap();
            if best.is_none_or(|b| due < b) {
                best = Some(due);
            }
        }
        best
    }

    fn debounced_releases(&mut self, items: Vec<(f64, Frame)>) -> (Vec<Frame>, bool) {
        let mut frames = Vec::new();
        let mut changed = false;
        for (t, events) in items {
            let (lock_frames, rest, ch) = self.cl.process(&events, t);
            frames.extend(lock_frames);
            if !rest.is_empty() {
                frames.push(rest);
            }
            changed = changed || ch;
        }
        (frames, changed)
    }

    fn take_outbox(&mut self) -> (Vec<Frame>, Vec<Decision>) {
        (
            std::mem::take(&mut self.outbox),
            std::mem::take(&mut self.outbox_decisions),
        )
    }

    /// Run one frame through the filter. `write` gets the frames to emit before any counting or publishing.
    pub fn handle_frame<W: FnMut(&[Frame])>(&mut self, events: Frame, t: f64, write: &mut W) -> Vec<Decision> {
        if self.outbox.is_empty() && self.deb.held.is_empty() && self.cl.pressed_at.is_none() && !self.cl.locked {
            if events.iter().all(|ev| ev.0 == EV_REL && ev.1 <= REL_Y) {
                if !events.is_empty() {
                    write(std::slice::from_ref(&events));
                }
                return Vec::new();
            }
        }
        let (mut frames, mut decisions) = self.take_outbox();
        let due = self.deb.flush(t);
        let (up_frames, mut lock_changed) = self.debounced_releases(due);
        frames.extend(up_frames);
        let (events, fixed) = self.deb.process(&events, t);
        let (lock_frames, events, changed) = self.cl.process(&events, t);
        frames.extend(lock_frames);
        lock_changed = lock_changed || changed;
        let (f, d) = if self.cfg.enabled {
            process_frame(&mut self.wf, &events, t)
        } else {
            let f = if events.is_empty() {
                vec![]
            } else {
                vec![events.clone()]
            };
            let sign = tick_sign(&events);
            let mut d = vec![];
            if sign != 0 {
                let gap = self.prev_t.map(|p| (t - p) * 1000.0);
                self.prev_t = Some(t);
                d.push(Decision {
                    kind: Kind::Pass,
                    t,
                    sign,
                    gap_ms: gap,
                    held: false,
                    reason: "filter disabled",
                });
            }
            (f, d)
        };
        frames.extend(f);
        decisions.extend(d);
        if !frames.is_empty() {
            self.send(frames, write);
        }
        self.record(&decisions);
        if fixed > 0 {
            self.stats.debounced += fixed;
            let codes = self.deb.merged_codes.clone();
            for code in codes {
                if let Some(i) = BUTTON_NAMES.iter().position(|b| b.0 == code) {
                    self.stats.debounced_by[i] += 1;
                }
            }
            self.publish_status();
        }
        if lock_changed {
            self.clicklock_changed();
        }
        decisions
    }

    /// Release an expired hold (and anything left over from a config change).
    pub fn handle_flush<W: FnMut(&[Frame])>(&mut self, now: f64, write: &mut W) -> Vec<Decision> {
        if let Some(at) = self.housekeeping_at {
            if now < at
                && self.outbox.is_empty()
                && self.wf.held.is_none()
                && self.deb.held.is_empty()
                && self.cl.pressed_at.is_none()
                && !self.cl.locked
            {
                return Vec::new();
            }
        }
        self.housekeeping_at = Some(now + HOUSEKEEPING_S);
        if self.power.poll() {
            self.stop_clicklock("the computer was suspended");
        }
        let (mut frames, mut decisions) = self.take_outbox();
        let due = self.deb.flush(now);
        let (frames_up, mut lock_changed) = self.debounced_releases(due);
        frames.extend(frames_up);
        let (lock_frames, changed) = self.cl.flush(now);
        frames.extend(lock_frames);
        lock_changed = lock_changed || changed;
        if self.cfg.enabled {
            let (f, d) = flush_frames(&mut self.wf, now);
            frames.extend(f);
            decisions.extend(d);
        }
        if !frames.is_empty() {
            self.send(frames, write);
        }
        self.record(&decisions);
        if let Some(h) = self.history.as_mut() {
            h.maybe_save();
        }
        if lock_changed {
            self.clicklock_changed();
        }
        decisions
    }

    fn send<W: FnMut(&[Frame])>(&mut self, frames: Vec<Frame>, write: &mut W) {
        let frames = if self.scroll.active() {
            self.scroll.frames(frames)
        } else {
            frames
        };
        if frames.is_empty() {
            return;
        }
        write(&frames);
    }

    /// End a running Click-Lock from outside the input path. Returns true if one was running.
    pub fn stop_clicklock(&mut self, reason: &str) -> bool {
        let (frames, was_active) = self.cl.stop();
        self.outbox.extend(frames);
        if was_active {
            log(format!("click-lock released ({reason})"));
            self.publish_status();
        }
        was_active
    }

    fn clicklock_changed(&mut self) {
        if !self.cl.active() && self.cl.timed_out {
            log(format!(
                "click-lock released (safety timer, {} s)",
                pyfmt::fmt_g(self.cl.max_s.f())
            ));
        } else {
            log(format!(
                "click-lock {}",
                if self.cl.active() { "engaged" } else { "released" }
            ));
        }
        self.publish_status();
    }

    fn record(&mut self, decisions: &[Decision]) {
        let (mut ticks, mut dropped) = (0i64, 0i64);
        for d in decisions {
            if !d.held {
                self.stats.ticks += 1;
                ticks += 1;
            }
            match d.kind {
                Kind::Emit | Kind::Pass => self.stats.passed += 1,
                Kind::Drop => {
                    self.stats.dropped += 1;
                    dropped += 1;
                }
                Kind::Hold => {}
            }
            if self.listening {
                let mut s = String::with_capacity(96);
                s.push_str("{\"type\":\"tick\",\"t\":");
                s.push_str(&pyfmt::float_json(pyfmt::py_round(d.t, 3)));
                s.push_str(",\"sign\":");
                s.push_str(&d.sign.to_string());
                s.push_str(",\"kind\":\"");
                s.push_str(d.kind.as_str());
                s.push_str("\",\"held\":");
                s.push_str(if d.held { "true" } else { "false" });
                s.push_str(",\"gap_ms\":");
                match d.gap_ms {
                    None => s.push_str("null"),
                    Some(g) => s.push_str(&pyfmt::float_json(pyfmt::py_round(g, 1))),
                }
                s.push_str("}\n");
                self.out.push(s.into_bytes());
            }
        }
        if ticks != 0 || dropped != 0 {
            if let Some(h) = self.history.as_mut() {
                h.add(ticks, dropped);
            }
        }
    }

    // ------------------------------------------------------------------ config

    fn stat_mtime(&self) -> Option<i128> {
        std::fs::metadata(&self.config_path)
            .ok()
            .map(|m| m.mtime() as i128 * 1_000_000_000 + m.mtime_nsec() as i128)
    }

    fn override_obj(&self) -> Obj {
        Obj(self.override_.iter().map(|(k, v)| (jstr(k), v.to_internal())).collect())
    }

    fn effective(&mut self, file_cfg: &Config) -> Result<Config, String> {
        let mut base = file_cfg.clone();
        if !self.override_.is_empty() {
            match config::normalize_obj(&self.override_obj(), file_cfg) {
                Ok(c) => base = c,
                Err(_) => {
                    log("temporary settings no longer fit the saved ones; dropped");
                    self.override_.clear();
                    self.override_owner = None;
                }
            }
        }
        config::normalize_obj(&self.overrides, &base)
    }

    /// Make file_cfg (plus an override and the flags) the live config. Err: Python's ValueError.
    fn apply(&mut self, file_cfg: Config) -> Result<bool, String> {
        let new = self.effective(&file_cfg)?;
        self.file_cfg = file_cfg;
        if new == self.cfg {
            return Ok(false);
        }
        let old = std::mem::replace(&mut self.cfg, new.clone());
        let differs = |k: &str| old.get(k) != new.get(k);
        if ["enabled", "lock_ms", "pre_ms", "hold_ms"].iter().any(|k| differs(k)) {
            if self.wf.held.is_some() {
                let (f, d) = flush_frames(&mut self.wf, f64::INFINITY);
                self.outbox.extend(f);
                self.outbox_decisions.extend(d);
            }
            self.wf = new_filter(&self.cfg);
            self.prev_t = None;
        }
        if differs("debounce_ms") {
            self.deb.configure(new.debounce_ms);
            let items = self.deb.drain();
            let (frames, _) = self.debounced_releases(items);
            self.outbox.extend(frames);
        }
        if differs("scroll_speed") {
            self.scroll.configure(new.scroll_speed);
        }
        if CLICKLOCK_KEYS.iter().any(|k| differs(k)) {
            if differs("clicklock_button") {
                let (frames, was_active) = self.cl.stop();
                self.outbox.extend(frames);
                self.cl.reset();
                if was_active {
                    log("click-lock released (its button changed)");
                }
            }
            self.cl.configure(&clicklock_args(&self.cfg));
            if !new.clicklock || differs("clicklock_mode") {
                let (frames, was_active) = self.cl.stop();
                self.outbox.extend(frames);
                if was_active {
                    log("click-lock released (switched off)");
                }
            }
        }
        self.selected = selected_of(&new.mouse);
        if self.connected && ["mouse", "vendor", "product"].iter().any(|k| differs(k)) {
            self.restart_requested = true;
        }
        log(format!("config applied: {}", new.to_wire_repr()));
        Ok(true)
    }

    /// Re-read config.json. Returns None or an error message; the live config is kept on error.
    pub fn reload(&mut self) -> Option<String> {
        self.mtime = self.stat_mtime();
        let loaded = config::load(&self.config_path).map_err(|e| match e {
            LoadError::Os(..) => e.message(),
            LoadError::Value(m) => m,
        });
        let changed = loaded.and_then(|c| self.apply(c));
        match changed {
            Err(m) => {
                log(format!("config reload failed: {m}"));
                Some(m)
            }
            Ok(changed) => {
                if changed {
                    self.publish_status();
                }
                None
            }
        }
    }

    /// Validate, merge, write atomically and apply. Ok(None) or Ok(Some(error message)).
    pub fn set_config(&mut self, partial: &Value) -> Result<Option<String>, Internal> {
        let mut merged: Option<Obj> = None;
        if let Value::Object(p) = partial {
            if PROTECTION_KEYS.iter().any(|k| p.contains(k)) {
                let mut m = Obj::default();
                for k in PROTECTION_KEYS {
                    if let Some((_, v)) = self.override_.iter().find(|(ok, _)| ok == k) {
                        m.insert(jstr(k), v.to_internal());
                    }
                }
                for (k, v) in &p.0 {
                    m.insert(k.clone(), v.clone());
                }
                merged = Some(m);
            }
        }
        let partial_v = match &merged {
            Some(m) => Value::Object(m.clone()),
            None => partial.clone(),
        };
        let new_file = match config::normalize(&partial_v, &self.file_cfg) {
            Ok(c) => c,
            Err(m) => return Ok(Some(m)),
        };
        if let Err(m) = config::normalize_obj(&self.overrides, &new_file) {
            return Ok(Some(m));
        }
        if let Err(e) = config::save(&new_file, &self.config_path, false) {
            let strerror = e.strerror();
            return Ok(Some(format!("cannot write {}: {}", self.config_path, strerror)));
        }
        self.mtime = self.stat_mtime();
        if let Value::Object(p) = &partial_v {
            for (k, _) in &p.0 {
                self.override_.retain(|(ok, _)| !jstr_eq(k, ok));
            }
        }
        if self.override_.is_empty() {
            self.override_owner = None;
        }
        if let Err(m) = self.apply(new_file) {
            return Err(Internal(m));
        }
        self.publish_status();
        Ok(None)
    }

    /// Temporary settings on top of the saved ones (OVERRIDE_KEYS only), replacing any earlier set.
    pub fn set_override(&mut self, partial: &Value, owner: Option<ClientId>) -> Result<Option<String>, Internal> {
        let Value::Object(p) = partial else {
            return Ok(Some("config must be a JSON object".into()));
        };
        for (k, _) in &p.0 {
            if !OVERRIDE_KEYS.iter().any(|o| jstr_eq(k, o)) {
                return Ok(Some(format!("{} cannot be set temporarily", pyfmt::str_repr_cp(k))));
            }
        }
        let full = match config::normalize_obj(p, &self.file_cfg) {
            Ok(c) => c,
            Err(m) => return Ok(Some(m)),
        };
        if let Err(m) = config::normalize_obj(&self.overrides, &full) {
            return Ok(Some(m));
        }
        let new: Vec<(String, CVal)> =
            p.0.iter()
                .map(|(k, _)| {
                    let k = json::jstr_to_string(k);
                    let v = full.get(&k);
                    (k, v)
                })
                .collect();
        let same = new.len() == self.override_.len()
            && new
                .iter()
                .all(|(k, v)| self.override_.iter().any(|(ok, ov)| ok == k && ov == v));
        self.override_owner = if new.is_empty() { None } else { owner };
        self.override_ = new;
        if !same {
            let file_cfg = self.file_cfg.clone();
            if let Err(m) = self.apply(file_cfg) {
                return Err(Internal(m));
            }
            self.publish_status();
        }
        Ok(None)
    }

    /// A client disconnected: its temporary settings end with it.
    pub fn client_gone(&mut self, owner: ClientId) {
        if !self.override_.is_empty() && self.override_owner == Some(owner) {
            log("temporary settings ended (their client disconnected)");
            if let Err(Internal(m)) = self.set_override(&Value::Object(Obj::default()), None) {
                log(format!("config reload failed: {m}"));
            }
        }
    }

    pub fn set_paused(&mut self, on: &Value) -> Option<String> {
        let Value::Bool(on) = on else {
            return Some("on must be true or false".into());
        };
        if *on != self.paused {
            self.paused = *on;
            self.wake = true;
            log(if *on { "paused" } else { "resumed" });
            self.publish_status();
        }
        None
    }

    pub fn reset_stats(&mut self) {
        self.stats = Stats::new((self.wall)());
        self.publish_status();
    }

    /// Call often; checks the config file's mtime about every POLL_S seconds.
    pub fn poll_config(&mut self) {
        let now = self.now();
        if now < self.next_poll {
            return;
        }
        self.next_poll = now + POLL_S;
        if self.stat_mtime() != self.mtime {
            log("config.json changed, reloading");
            self.reload();
        }
    }

    pub fn retry_s(&self) -> f64 {
        self.cfg.retry_s.f()
    }

    pub fn num(&self, n: Num) -> f64 {
        n.f()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_matches_the_package() {
        // the status message carries wheelguard/__init__.py's version; Cargo.toml must say the same
        assert_eq!(super::version(), env!("CARGO_PKG_VERSION"));
    }
}
