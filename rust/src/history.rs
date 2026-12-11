//! Wheel health over time (history.py): daily totals of wheel ticks and blocked ticks for 90 days in
//! ~/.local/share/wheelguard/history.json, written atomically at most every few minutes while ticks keep
//! coming, when the mouse goes away and on exit. Dates are local dates.

use crate::json::{self, Value};
use crate::util;
use std::collections::BTreeMap;
use std::path::Path;

pub const KEEP_DAYS: i64 = 90;
pub const SAVE_EVERY_S: f64 = 300.0;
const MAX_COUNT: i64 = 1_000_000_000_000;

// ---- calendar arithmetic (proleptic Gregorian, like datetime.date)

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn month_days(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if leap(y) {
                29
            } else {
                28
            }
        }
    }
}

/// Day number (days since 1970-01-01) to "YYYY-MM-DD".
pub fn iso(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

fn digits(s: &[u8]) -> Option<i64> {
    if s.iter().all(|c| c.is_ascii_digit()) {
        Some(s.iter().fold(0, |a, c| a * 10 + (c - b'0') as i64))
    } else {
        None
    }
}

/// `_date(v)`: a 10-character string date.fromisoformat() accepts ("YYYY-MM-DD", or the ISO week date
/// "YYYY-Www-D"), as a day number.
pub fn parse_date(v: &Value) -> Option<i64> {
    let Value::Str(s) = v else { return None };
    if s.len() != 10 || s.iter().any(|&c| c > 0x7f) {
        return None;
    }
    let b: Vec<u8> = s.iter().map(|&c| c as u8).collect();
    let y = digits(&b[0..4])?;
    if b[4] != b'-' || y < 1 {
        return None;
    }
    if b[5] == b'W' {
        let w = digits(&b[6..8])?;
        if b[8] != b'-' {
            return None;
        }
        let d = digits(&b[9..10])?;
        if !(1..=7).contains(&d) {
            return None;
        }
        // datetime._isoweek_to_gregorian
        let jan1 = days_from_civil(y, 1, 1);
        let jan1_wd = (jan1 + 3).rem_euclid(7); // Monday = 0 (1970-01-01 was a Thursday)
        if !(1..53).contains(&w) {
            let long_year = jan1_wd == 3 || (jan1_wd == 2 && leap(y));
            if !(w == 53 && long_year) {
                return None;
            }
        }
        let mut week1_monday = jan1 - jan1_wd;
        if jan1_wd > 3 {
            week1_monday += 7;
        }
        let day = week1_monday + (w - 1) * 7 + (d - 1);
        let (yy, _, _) = civil_from_days(day);
        if !(1..=9999).contains(&yy) {
            return None;
        }
        return Some(day);
    }
    let m = digits(&b[5..7])?;
    let d = digits(&b[8..10])?;
    if b[7] != b'-' || !(1..=12).contains(&m) || d < 1 || d > month_days(y, m) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

/// `_count(v)`: a tick count from the file, or None.
fn count(v: &Value) -> Option<i64> {
    match v {
        Value::Int(i) if *i >= 0 => Some((*i).min(MAX_COUNT)),
        Value::Big(f) if f.is_finite() && *f >= 0.0 => Some(MAX_COUNT),
        Value::Float(f) if f.is_finite() && *f >= 0.0 => Some(if *f >= MAX_COUNT as f64 {
            MAX_COUNT
        } else {
            f.trunc() as i64
        }),
        _ => None,
    }
}

/// Today's local date as a day number, for a calendar time (date.fromtimestamp()).
pub fn local_day(t: f64) -> i64 {
    let secs = t.floor() as libc::time_t;
    // SAFETY: an all-zero `struct tm` is a valid value of a plain C struct of integers (and a null
    // tm_zone pointer); localtime_r only reads `secs` and writes the struct we pass.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers refer to live locals of this frame; localtime_r is the thread-safe variant.
    let ok = unsafe { !libc::localtime_r(&secs, &mut tm).is_null() };
    if !ok {
        return (t / 86400.0).floor() as i64;
    }
    days_from_civil(tm.tm_year as i64 + 1900, tm.tm_mon as i64 + 1, tm.tm_mday as i64)
}

pub struct History {
    pub path: String,
    clock: Box<dyn Fn() -> f64>,
    save_every: f64,
    keep_days: i64,
    /// "YYYY-MM-DD" -> [ticks, dropped]; a BTreeMap iterates in date order like sorted(days.items())
    pub days: BTreeMap<String, [i64; 2]>,
    pub dirty: bool,
    last_save: f64,
}

impl History {
    pub fn new(path: &str, clock: Box<dyn Fn() -> f64>) -> History {
        let now = clock();
        let mut h = History {
            path: path.to_string(),
            clock,
            save_every: SAVE_EVERY_S,
            keep_days: KEEP_DAYS,
            days: BTreeMap::new(),
            dirty: false,
            last_save: now,
        };
        h.load();
        h
    }

    fn today(&self) -> i64 {
        local_day((self.clock)())
    }

    fn prune(&mut self) {
        let today = self.today();
        let oldest = today - (self.keep_days - 1);
        let newest = today + 1;
        let before = self.days.len();
        self.days.retain(|k, _| {
            let d = parse_date(&json::s(k));
            d.is_some_and(|d| oldest <= d && d <= newest)
        });
        if self.days.len() != before {
            self.dirty = true;
        }
    }

    /// Count ticks (and how many of them were blocked) for today.
    pub fn add(&mut self, ticks: i64, dropped: i64) {
        if ticks <= 0 && dropped <= 0 {
            return;
        }
        let key = iso(self.today());
        let day = self.days.entry(key).or_insert([0, 0]);
        day[0] += ticks.max(0);
        day[1] += dropped.max(0);
        self.dirty = true;
    }

    /// The days oldest first as [{"date", "ticks", "dropped"}].
    pub fn to_list(&self) -> Value {
        Value::Array(
            self.days
                .iter()
                .map(|(k, v)| {
                    json::obj(vec![
                        ("date", json::s(k)),
                        ("ticks", Value::Int(v[0])),
                        ("dropped", Value::Int(v[1].min(v[0]))),
                    ])
                })
                .collect(),
        )
    }

    fn load(&mut self) {
        let data = match std::fs::read(&self.path) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                let why = crate::pyfmt::oserror_str(&e, Some(&self.path));
                self.set_aside(&why);
                return;
            }
        };
        let parsed = json::read_text(&data)
            .map_err(|e| e.0)
            .and_then(|t| json::loads_str(&t).map_err(|e| e.0));
        let v = match parsed {
            Ok(v) => v,
            Err(m) => {
                self.set_aside(&m);
                return;
            }
        };
        let rows = match &v {
            Value::Object(o) => match o.get("days") {
                Some(Value::Array(a)) => a.clone(),
                _ => {
                    self.set_aside("not a history file");
                    return;
                }
            },
            _ => {
                self.set_aside("not a history file");
                return;
            }
        };
        for row in rows {
            let Value::Object(o) = row else { continue };
            let d = o.get("date").and_then(parse_date);
            let t = o.get("ticks").and_then(count);
            let dr = o.get("dropped").and_then(count);
            let (Some(d), Some(t), Some(dr)) = (d, t, dr) else {
                continue;
            };
            let day = self.days.entry(iso(d)).or_insert([0, 0]);
            day[0] += t;
            day[1] += dr.min(t);
        }
        self.prune();
    }

    fn set_aside(&self, why: &str) {
        util::log(format!("ignoring history file {}: {}", self.path, why));
        let _ = std::fs::rename(&self.path, format!("{}.corrupt", self.path));
    }

    /// Write the file now (atomically). Returns false, and keeps the data, when that fails.
    pub fn save(&mut self, durable: bool) -> bool {
        if !self.dirty {
            return true;
        }
        self.last_save = (self.clock)();
        self.prune();
        let mut text = String::new();
        json::write_indented(
            &mut text,
            &json::obj(vec![("version", Value::Int(1)), ("days", self.to_list())]),
            1,
            0,
        );
        text.push('\n');
        if let Err(e) = util::atomic_write(Path::new(&self.path), text.as_bytes(), durable) {
            util::log(format!("cannot write {}: {}", self.path, e.to_python()));
            return false;
        }
        self.dirty = false;
        true
    }

    /// Call often: saves when there is something new and the last save is a few minutes old.
    pub fn maybe_save(&mut self) -> bool {
        if self.dirty && (self.clock)() - self.last_save >= self.save_every {
            return self.save(false);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(parse_date(&json::s("2026-11-09")).map(iso), Some("2026-11-09".into()));
        assert_eq!(parse_date(&json::s("2026-02-29")), None);
        assert_eq!(parse_date(&json::s("2024-02-29")).map(iso), Some("2024-02-29".into()));
        assert_eq!(parse_date(&json::s("2026-W45-1")).map(iso), Some("2026-11-02".into()));
        assert_eq!(parse_date(&json::s("2020-W53-7")).map(iso), Some("2021-01-03".into()));
        assert_eq!(parse_date(&json::s("2021-W53-1")), None);
        assert_eq!(parse_date(&json::s("0000-01-01")), None);
    }
}
