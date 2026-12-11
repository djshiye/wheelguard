//! Config file: ~/.config/wheelguard/config.json (command-line flags override it). Same keys, defaults,
//! validation order and messages as config.py. Internally vendor/product are numbers; on the wire and in
//! the file they are hex strings ("3367").

use crate::json::{self, jstr, jstr_eq, Obj, Value};
use crate::pyfmt;
use crate::util;
use std::cmp::Ordering;
use std::io;
use std::path::Path;

/// A number as Python keeps it in the config: an int, or a float when it has a fraction.
#[derive(Clone, Copy, Debug)]
pub enum Num {
    Int(i64),
    Float(f64),
}

impl Num {
    pub fn f(self) -> f64 {
        match self {
            Num::Int(i) => i as f64,
            Num::Float(f) => f,
        }
    }
    pub fn to_value(self) -> Value {
        match self {
            Num::Int(i) => Value::Int(i),
            Num::Float(f) => Value::Float(f),
        }
    }
    pub fn repr(self) -> String {
        match self {
            Num::Int(i) => i.to_string(),
            Num::Float(f) => pyfmt::float_repr(f),
        }
    }
    /// Python's exact comparison of int and float.
    pub fn cmp(self, other: Num) -> Ordering {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => a.cmp(&b),
            (Num::Float(a), Num::Float(b)) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
            (Num::Int(a), Num::Float(b)) => cmp_int_float(a, b),
            (Num::Float(a), Num::Int(b)) => cmp_int_float(b, a).reverse(),
        }
    }
    pub fn lt(self, o: impl Into<Num>) -> bool {
        self.cmp(o.into()) == Ordering::Less
    }
    pub fn gt(self, o: impl Into<Num>) -> bool {
        self.cmp(o.into()) == Ordering::Greater
    }
    pub fn le(self, o: impl Into<Num>) -> bool {
        self.cmp(o.into()) != Ordering::Greater
    }
    pub fn ge(self, o: impl Into<Num>) -> bool {
        self.cmp(o.into()) != Ordering::Less
    }
    pub fn is_zero(self) -> bool {
        self.f() == 0.0
    }
}

fn cmp_int_float(a: i64, b: f64) -> Ordering {
    if b.is_nan() {
        return Ordering::Equal;
    }
    if b >= 9.223372036854775808e18 {
        return Ordering::Less;
    }
    if b < -9.223372036854775808e18 {
        return Ordering::Greater;
    }
    let fl = b.floor();
    let fi = fl as i64;
    match a.cmp(&fi) {
        Ordering::Equal => {
            if b > fl {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        }
        o => o,
    }
}

impl From<i64> for Num {
    fn from(v: i64) -> Num {
        Num::Int(v)
    }
}
impl From<f64> for Num {
    fn from(v: f64) -> Num {
        Num::Float(v)
    }
}

impl PartialEq for Num {
    fn eq(&self, other: &Num) -> bool {
        self.cmp(*other) == Ordering::Equal
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Repeat,
    Hold,
}
impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Repeat => "repeat",
            Mode::Hold => "hold",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
}
impl Button {
    pub fn as_str(self) -> &'static str {
        match self {
            Button::Left => "left",
            Button::Right => "right",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub enabled: bool,
    pub lock_ms: Num,
    pub pre_ms: Num,
    pub hold_ms: Num,
    pub vendor: u16,
    pub product: u16,
    pub retry_s: Num,
    pub clicklock: bool,
    pub clicklock_ms: Num,
    pub clicklock_mode: Mode,
    pub clicklock_rate: Num,
    pub clicklock_max_s: Num,
    pub clicklock_ignore_drag: bool,
    pub clicklock_drag_counts: Num,
    pub clicklock_button: Button,
    pub debounce_ms: Num,
    pub scroll_speed: Num,
    pub mouse: String,
}

/// The keys in DEFAULTS order (the order of the file, the status and every message).
pub const KEYS: [&str; 18] = [
    "enabled",
    "lock_ms",
    "pre_ms",
    "hold_ms",
    "vendor",
    "product",
    "retry_s",
    "clicklock",
    "clicklock_ms",
    "clicklock_mode",
    "clicklock_rate",
    "clicklock_max_s",
    "clicklock_ignore_drag",
    "clicklock_drag_counts",
    "clicklock_button",
    "debounce_ms",
    "scroll_speed",
    "mouse",
];
pub const MS_KEYS: [&str; 3] = ["lock_ms", "pre_ms", "hold_ms"];
pub const CLICKLOCK_KEYS: [&str; 8] = [
    "clicklock",
    "clicklock_ms",
    "clicklock_mode",
    "clicklock_rate",
    "clicklock_max_s",
    "clicklock_ignore_drag",
    "clicklock_drag_counts",
    "clicklock_button",
];
pub const OVERRIDE_KEYS: [&str; 5] = ["enabled", "pre_ms", "hold_ms", "lock_ms", "clicklock"];
pub const MAX_MS: i64 = 2000;

impl Default for Config {
    fn default() -> Config {
        Config {
            enabled: true,
            lock_ms: Num::Int(300),
            pre_ms: Num::Int(60),
            hold_ms: Num::Int(25),
            vendor: 0x3367,
            product: 0x1970,
            retry_s: Num::Int(2),
            clicklock: false,
            clicklock_ms: Num::Int(5000),
            clicklock_mode: Mode::Repeat,
            clicklock_rate: Num::Int(10),
            clicklock_max_s: Num::Int(600),
            clicklock_ignore_drag: true,
            clicklock_drag_counts: Num::Int(400),
            clicklock_button: Button::Left,
            debounce_ms: Num::Int(0),
            scroll_speed: Num::Int(100),
            mouse: "auto".into(),
        }
    }
}

/// One config value as it appears in the file or a message.
#[derive(Clone, Debug)]
pub enum CVal {
    Bool(bool),
    Num(Num),
    Hex(u16),
    Str(&'static str),
    Mouse(String),
}

impl PartialEq for CVal {
    fn eq(&self, o: &CVal) -> bool {
        match (self, o) {
            (CVal::Bool(a), CVal::Bool(b)) => a == b,
            (CVal::Num(a), CVal::Num(b)) => a == b,
            (CVal::Hex(a), CVal::Hex(b)) => a == b,
            (CVal::Str(a), CVal::Str(b)) => a == b,
            (CVal::Mouse(a), CVal::Mouse(b)) => a == b,
            // Python: True == 1 and False == 0
            (CVal::Bool(a), CVal::Num(b)) | (CVal::Num(b), CVal::Bool(a)) => *b == Num::Int(*a as i64),
            _ => false,
        }
    }
}

impl CVal {
    /// The value in a JSON message (vendor/product as their hex strings, like to_wire).
    pub fn to_wire(&self) -> Value {
        match self {
            CVal::Bool(b) => Value::Bool(*b),
            CVal::Num(n) => n.to_value(),
            CVal::Hex(h) => json::s(&format!("{h:04x}")),
            CVal::Str(s) => json::s(s),
            CVal::Mouse(s) => json::s(s),
        }
    }
    /// The value as it is kept internally (vendor/product as ints), for an override's own JSON.
    pub fn to_internal(&self) -> Value {
        match self {
            CVal::Hex(h) => Value::Int(*h as i64),
            other => other.to_wire(),
        }
    }
    pub fn repr_wire(&self) -> String {
        match self {
            CVal::Bool(b) => {
                if *b {
                    "True".into()
                } else {
                    "False".into()
                }
            }
            CVal::Num(n) => n.repr(),
            CVal::Hex(h) => pyfmt::str_repr(&format!("{h:04x}")),
            CVal::Str(s) => pyfmt::str_repr(s),
            CVal::Mouse(s) => pyfmt::str_repr(s),
        }
    }
}

impl Config {
    pub fn get(&self, key: &str) -> CVal {
        match key {
            "enabled" => CVal::Bool(self.enabled),
            "lock_ms" => CVal::Num(self.lock_ms),
            "pre_ms" => CVal::Num(self.pre_ms),
            "hold_ms" => CVal::Num(self.hold_ms),
            "vendor" => CVal::Hex(self.vendor),
            "product" => CVal::Hex(self.product),
            "retry_s" => CVal::Num(self.retry_s),
            "clicklock" => CVal::Bool(self.clicklock),
            "clicklock_ms" => CVal::Num(self.clicklock_ms),
            "clicklock_mode" => CVal::Str(self.clicklock_mode.as_str()),
            "clicklock_rate" => CVal::Num(self.clicklock_rate),
            "clicklock_max_s" => CVal::Num(self.clicklock_max_s),
            "clicklock_ignore_drag" => CVal::Bool(self.clicklock_ignore_drag),
            "clicklock_drag_counts" => CVal::Num(self.clicklock_drag_counts),
            "clicklock_button" => CVal::Str(self.clicklock_button.as_str()),
            "debounce_ms" => CVal::Num(self.debounce_ms),
            "scroll_speed" => CVal::Num(self.scroll_speed),
            "mouse" => CVal::Mouse(self.mouse.clone()),
            _ => unreachable!("unknown key {key}"),
        }
    }

    /// `C.to_wire(cfg)` as JSON.
    pub fn to_wire(&self) -> Value {
        Value::Object(Obj(KEYS.iter().map(|k| (jstr(k), self.get(k).to_wire())).collect()))
    }

    /// `repr(C.to_wire(cfg))`, for the "config applied" log line.
    pub fn to_wire_repr(&self) -> String {
        let parts: Vec<String> = KEYS
            .iter()
            .map(|k| format!("{}: {}", pyfmt::str_repr(k), self.get(k).repr_wire()))
            .collect();
        format!("{{{}}}", parts.join(", "))
    }
}

/// `_number(key, v)`. An integer too big for an i64 is kept as its float: it can never pass the range
/// checks that follow, and compares the same way on the way there.
fn number(key: &str, v: &Value) -> Result<Num, String> {
    let bad = || Err(format!("{key} must be a number"));
    match v {
        Value::Int(i) => Ok(Num::Int(*i)),
        Value::Big(f) => {
            if f.is_finite() {
                Ok(Num::Float(*f))
            } else {
                bad()
            }
        }
        Value::Float(f) => {
            if !f.is_finite() {
                return bad();
            }
            if f.fract() == 0.0 && f.abs() < 9.2e18 {
                Ok(Num::Int(*f as i64))
            } else {
                Ok(Num::Float(*f))
            }
        }
        _ => bad(),
    }
}

pub fn is_py_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r' | '\x1c'..='\x1f' | '\u{85}' | '\u{a0}' | '\u{1680}'
        | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}')
}

/// Python's `int(s, 16)` (None where Python raises ValueError). Huge values saturate: they are out of
/// range either way.
pub fn py_int_hex(s: &str) -> Option<i128> {
    py_int(s, 16)
}

/// Python's `int(s, base)` for base 16 or 0 (the latter as argparse's `int(s, 0)`), ASCII digits only.
pub fn py_int(s: &str, base: u32) -> Option<i128> {
    let t = s.trim_matches(is_py_space);
    let (neg, mut rest) = match t.chars().next()? {
        '-' => (true, &t[1..]),
        '+' => (false, &t[1..]),
        _ => (false, t),
    };
    let mut base = base;
    let lower = rest.to_ascii_lowercase();
    let mut prefixed = false;
    if (base == 16 && lower.starts_with("0x")) || (base == 0 && lower.starts_with("0x")) {
        base = 16;
        rest = &rest[2..];
        prefixed = true;
    } else if base == 0 && lower.starts_with("0o") {
        base = 8;
        rest = &rest[2..];
        prefixed = true;
    } else if base == 0 && lower.starts_with("0b") {
        base = 2;
        rest = &rest[2..];
        prefixed = true;
    } else if base == 0 {
        base = 10;
        // base 0: a decimal with leading zeros is only allowed when it is all zeros
        let digits: String = rest.chars().filter(|c| *c != '_').collect();
        if digits.len() > 1 && digits.starts_with('0') && digits.chars().any(|c| c != '0') {
            return None;
        }
    }
    if prefixed && rest.starts_with('_') {
        rest = &rest[1..];
    }
    if rest.is_empty() || rest.starts_with('_') || rest.ends_with('_') || rest.contains("__") {
        return None;
    }
    let mut v: i128 = 0;
    for c in rest.chars() {
        if c == '_' {
            continue;
        }
        let d = c.to_digit(base)?;
        if !c.is_ascii() {
            return None;
        }
        v = v.saturating_mul(base as i128).saturating_add(d as i128);
    }
    Some(if neg { -v } else { v })
}

fn usb_id(key: &str, v: &Value) -> Result<u16, String> {
    let hex = || Err(format!("{key} must be a hex string like \"3367\""));
    let n: i128 = match v {
        Value::Str(s) => match py_int_hex(&json::jstr_to_string(s)) {
            Some(n) if !s.iter().any(|&c| char::from_u32(c).is_none()) => n,
            _ => return hex(),
        },
        Value::Int(i) => *i as i128,
        Value::Big(_) => return Err(format!("{key} out of range")),
        _ => return hex(),
    };
    if !(0..=0xffff).contains(&n) {
        return Err(format!("{key} out of range"));
    }
    Ok(n as u16)
}

/// "auto" or "vvvv:pppp" hex IDs (mice.parse_choice).
pub fn parse_choice(v: &str) -> Option<(u16, u16)> {
    let b = v.as_bytes();
    if b.len() != 9 || b[4] != b':' {
        return None;
    }
    let ok = |s: &[u8]| s.iter().all(|c| c.is_ascii_hexdigit());
    if !ok(&b[..4]) || !ok(&b[5..]) {
        return None;
    }
    Some((
        u16::from_str_radix(&v[..4], 16).ok()?,
        u16::from_str_radix(&v[5..], 16).ok()?,
    ))
}

pub fn format_choice(vendor: u16, product: u16) -> String {
    format!("{vendor:04x}:{product:04x}")
}

fn mouse(v: &Value) -> Result<String, String> {
    if let Value::Str(s) = v {
        if jstr_eq(s, "auto") {
            return Ok("auto".into());
        }
        if s.iter().all(|&c| c < 0x80) {
            if let Some((a, b)) = parse_choice(&json::jstr_to_string(s)) {
                return Ok(format_choice(a, b));
            }
        }
    }
    Err("mouse must be \"auto\" or the hex IDs of a mouse like \"3367:1970\"".into())
}

/// Set one key from a JSON value (the body of normalize()'s loop).
fn set_key(cfg: &mut Config, key: &[u32], v: &Value) -> Result<(), String> {
    let k = json::jstr_to_string(key);
    let known = KEYS.iter().any(|x| jstr_eq(key, x));
    if !known {
        return Err(format!("unknown key {}", pyfmt::str_repr_cp(key)));
    }
    let boolean = |v: &Value| match v {
        Value::Bool(b) => Ok(*b),
        _ => Err(format!("{k} must be true or false")),
    };
    match k.as_str() {
        "enabled" => cfg.enabled = boolean(v)?,
        "clicklock" => cfg.clicklock = boolean(v)?,
        "clicklock_ignore_drag" => cfg.clicklock_ignore_drag = boolean(v)?,
        "clicklock_mode" => {
            cfg.clicklock_mode = match v {
                Value::Str(s) if jstr_eq(s, "repeat") => Mode::Repeat,
                Value::Str(s) if jstr_eq(s, "hold") => Mode::Hold,
                _ => return Err("clicklock_mode must be \"repeat\" or \"hold\"".into()),
            }
        }
        "clicklock_button" => {
            cfg.clicklock_button = match v {
                Value::Str(s) if jstr_eq(s, "left") => Button::Left,
                Value::Str(s) if jstr_eq(s, "right") => Button::Right,
                _ => return Err("clicklock_button must be \"left\" or \"right\"".into()),
            }
        }
        "mouse" => cfg.mouse = mouse(v)?,
        "vendor" => cfg.vendor = usb_id("vendor", v)?,
        "product" => cfg.product = usb_id("product", v)?,
        "lock_ms" => cfg.lock_ms = number(&k, v)?,
        "pre_ms" => cfg.pre_ms = number(&k, v)?,
        "hold_ms" => cfg.hold_ms = number(&k, v)?,
        "retry_s" => cfg.retry_s = number(&k, v)?,
        "clicklock_ms" => cfg.clicklock_ms = number(&k, v)?,
        "clicklock_rate" => cfg.clicklock_rate = number(&k, v)?,
        "clicklock_max_s" => cfg.clicklock_max_s = number(&k, v)?,
        "clicklock_drag_counts" => cfg.clicklock_drag_counts = number(&k, v)?,
        "debounce_ms" => cfg.debounce_ms = number(&k, v)?,
        "scroll_speed" => cfg.scroll_speed = number(&k, v)?,
        _ => unreachable!(),
    }
    Ok(())
}

fn between(v: Num, lo: i64, hi: i64) -> bool {
    v.ge(lo) && v.le(hi)
}

fn validate(cfg: &Config) -> Result<(), String> {
    for (k, v) in [
        ("lock_ms", cfg.lock_ms),
        ("pre_ms", cfg.pre_ms),
        ("hold_ms", cfg.hold_ms),
    ] {
        if v.gt(MAX_MS) {
            return Err(format!("{k} must be <= {MAX_MS}"));
        }
    }
    if !(Num::Int(0).lt(cfg.hold_ms) && cfg.hold_ms.lt(cfg.lock_ms)) {
        return Err("need 0 < hold_ms < lock_ms".into());
    }
    if !(Num::Int(0).le(cfg.pre_ms) && cfg.pre_ms.le(cfg.lock_ms)) {
        return Err("need 0 <= pre_ms <= lock_ms".into());
    }
    if !between(cfg.clicklock_ms, 500, 30000) {
        return Err("clicklock_ms must be between 500 and 30000".into());
    }
    if !between(cfg.clicklock_rate, 1, 30) {
        return Err("clicklock_rate must be between 1 and 30".into());
    }
    if !cfg.clicklock_max_s.is_zero() && !between(cfg.clicklock_max_s, 10, 3600) {
        return Err("clicklock_max_s must be 0 (never) or between 10 and 3600".into());
    }
    if !between(cfg.clicklock_drag_counts, 50, 20000) {
        return Err("clicklock_drag_counts must be between 50 and 20000".into());
    }
    if !cfg.debounce_ms.is_zero() && !between(cfg.debounce_ms, 10, 150) {
        return Err("debounce_ms must be 0 (off) or between 10 and 150".into());
    }
    let ss = cfg.scroll_speed;
    if !between(ss, 50, 300) || ss.f().fract() != 0.0 {
        return Err("scroll_speed must be a whole number between 50 and 300".into());
    }
    if !(cfg.retry_s.ge(0.1) && cfg.retry_s.le(3600)) {
        return Err("retry_s must be between 0.1 and 3600".into());
    }
    Ok(())
}

/// Merge `partial` over `base`, validate, return a new full config (normalize()).
pub fn normalize(partial: &Value, base: &Config) -> Result<Config, String> {
    let obj = match partial {
        Value::Object(o) => o,
        _ => return Err("config must be a JSON object".into()),
    };
    normalize_obj(obj, base)
}

pub fn normalize_obj(obj: &Obj, base: &Config) -> Result<Config, String> {
    let mut cfg = base.clone();
    for (k, v) in &obj.0 {
        set_key(&mut cfg, k, v)?;
    }
    validate(&cfg)?;
    Ok(cfg)
}

/// What load() can fail with: the file can't be read (shown like Python's OSError), or it isn't a valid
/// config (the message already starts with the path).
pub enum LoadError {
    Os(io::Error, String),
    Value(String),
}

impl LoadError {
    pub fn message(&self) -> String {
        match self {
            LoadError::Os(e, path) => pyfmt::oserror_str(e, Some(path)),
            LoadError::Value(m) => m.clone(),
        }
    }
}

/// The effective config from the file (defaults for missing keys).
pub fn load(path: &str) -> Result<Config, LoadError> {
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(LoadError::Os(e, path.to_string())),
    };
    let text = json::read_text(&data).map_err(|e| LoadError::Value(format!("{path}: {}", e.0)))?;
    let v = json::loads_str(&text).map_err(|e| LoadError::Value(format!("{path}: {}", e.0)))?;
    normalize(&v, &Config::default()).map_err(|m| LoadError::Value(format!("{path}: {m}")))
}

/// Write the config atomically (temp file in the same directory, then rename), like config.save.
pub fn save(cfg: &Config, path: &str, fsync: bool) -> Result<(), util::WriteError> {
    let mut text = String::new();
    json::write_indented(&mut text, &cfg.to_wire(), 2, 0);
    text.push('\n');
    util::atomic_write(Path::new(path), text.as_bytes(), fsync)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn norm(text: &str) -> Result<Config, String> {
        normalize(&json::loads_str(&jstr(text)).unwrap(), &Config::default())
    }

    #[test]
    fn validation_messages() {
        assert_eq!(norm("{\"x\":1}").unwrap_err(), "unknown key 'x'");
        assert_eq!(norm("{\"lock_ms\":true}").unwrap_err(), "lock_ms must be a number");
        assert_eq!(norm("{\"hold_ms\":300}").unwrap_err(), "need 0 < hold_ms < lock_ms");
        assert_eq!(
            norm("{\"vendor\":\"zz\"}").unwrap_err(),
            "vendor must be a hex string like \"3367\""
        );
        assert_eq!(norm("{\"vendor\":\"10000\"}").unwrap_err(), "vendor out of range");
        assert_eq!(
            norm("{\"retry_s\":0.05}").unwrap_err(),
            "retry_s must be between 0.1 and 3600"
        );
        assert_eq!(norm("{\"lock_ms\":1e400}").unwrap_err(), "lock_ms must be a number");
        assert_eq!(
            norm("{\"scroll_speed\":150.5}").unwrap_err(),
            "scroll_speed must be a whole number between 50 and 300"
        );
        assert_eq!(norm("{\"lock_ms\":300.0}").unwrap().lock_ms, Num::Int(300));
        assert!(matches!(norm("{\"lock_ms\":300.0}").unwrap().lock_ms, Num::Int(300)));
        assert_eq!(norm("{\"vendor\":\" 0x_33_67 \"}").unwrap().vendor, 0x3367);
        assert_eq!(norm("{\"mouse\":\"046D:C094\"}").unwrap().mouse, "046d:c094");
    }

    #[test]
    fn repr_line() {
        let r = Config::default().to_wire_repr();
        assert!(r.starts_with("{'enabled': True, 'lock_ms': 300, 'pre_ms': 60, 'hold_ms': 25, 'vendor': '3367'"));
        assert!(r.ends_with("'scroll_speed': 100, 'mouse': 'auto'}"));
    }
}
