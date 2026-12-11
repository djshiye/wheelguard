//! Which mice Wheelguard knows (mice.py) and finding mice with a scroll wheel (scan.py).

use crate::config::{format_choice, parse_choice};
use crate::ev::*;
use crate::evdev::{Caps, InputDevice};
use crate::json::{self, Value};
use crate::known_mice::KNOWN;
use std::io;

pub const UI_PREFIX: &str = "wheelguard";
pub const SKIP_NAMES: [&str; 3] = ["Keyboard", "Consumer Control", "System Control"];
pub const ALLOWED_RULES: &str = "/etc/udev/rules.d/71-wheelguard-allowed-mice.rules";
const MAX_ALLOWED: usize = 16;

/// (model name, connection) of a supported mouse.
pub fn identify(vendor: u16, product: u16) -> Option<(&'static str, &'static str)> {
    KNOWN
        .iter()
        .find(|k| k.0 == vendor && k.1 == product)
        .map(|k| (k.2, k.3))
}

pub fn known_ids() -> impl Iterator<Item = (u16, u16)> {
    KNOWN.iter().map(|k| (k.0, k.1))
}

fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// Drop a doubled vendor prefix: "Endgame Gear Endgame Gear HS Dongle" -> "Endgame Gear HS Dongle".
pub fn pretty_name(name: &str) -> String {
    let words: Vec<&str> = name.split(is_py_space).filter(|w| !w.is_empty()).collect();
    for n in (1..=words.len() / 2).rev() {
        if words[..n] == words[n..2 * n] {
            return words[n..].join(" ");
        }
    }
    words.join(" ")
}

/// Python's str.splitlines().
fn splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let b: Vec<(usize, char)> = s.char_indices().collect();
    let mut i = 0;
    while i < b.len() {
        let (pos, c) = b[i];
        let brk = matches!(
            c,
            '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
        if brk {
            out.push(&s[start..pos]);
            let mut next = pos + c.len_utf8();
            if c == '\r' && i + 1 < b.len() && b[i + 1].1 == '\n' {
                next += 1;
                i += 1;
            }
            start = next;
        }
        i += 1;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// The "vvvv:pppp" ids of the mice the user allowed ("Allow this mouse"), in file order.
pub fn allowed_ids(path: &str) -> Vec<String> {
    let Ok(data) = std::fs::read(path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&data);
    // f.read(65536) in text mode: at most that many characters, after universal newlines
    let text: String = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .take(65536)
        .collect();
    let mut out: Vec<String> = Vec::new();
    for line in splitlines(&text) {
        if line.trim_start_matches(is_py_space).starts_with('#') {
            continue;
        }
        if let Some(id) = rule_match(line) {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out.truncate(MAX_ALLOWED);
    out
}

/// The first `ATTRS{id/vendor}=="vvvv", ATTRS{id/product}=="pppp"` in a line (lower-case hex only).
fn rule_match(line: &str) -> Option<String> {
    const A: &str = "ATTRS{id/vendor}==\"";
    const B: &str = "\", ATTRS{id/product}==\"";
    let hex4 = |s: &str| s.len() >= 4 && s.as_bytes()[..4].iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
    let mut from = 0;
    while let Some(i) = line[from..].find(A) {
        let at = from + i + A.len();
        let rest = &line[at..];
        if hex4(rest) && rest[4..].starts_with(B) {
            let p = &rest[4 + B.len()..];
            if hex4(p) && p[4..].starts_with('"') {
                return Some(format!("{}:{}", &rest[..4], &p[..4]));
            }
        }
        from = from + i + 1;
    }
    None
}

pub fn allowed_mice() -> Vec<(u16, u16)> {
    allowed_ids(ALLOWED_RULES)
        .iter()
        .filter_map(|i| parse_choice(i))
        .collect()
}

/// The event nodes, as `sorted(glob.glob("/dev/input/event*"))`.
pub fn event_nodes() -> Vec<String> {
    let mut out: Vec<String> = match std::fs::read_dir("/dev/input") {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("event"))
            .map(|n| format!("/dev/input/{n}"))
            .collect(),
        Err(_) => Vec::new(),
    };
    out.sort();
    out
}

/// What sysfs says about an event node without opening it (scan.sysfs_probe).
pub enum Probe {
    /// a node with a scroll wheel: (name, vendor, product)
    Wheel(String, i64, i64),
    /// certainly not a mouse we could use
    No,
    /// sysfs can't be read
    Unknown,
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

pub fn sysfs_probe(path: &str) -> Probe {
    let base_name = path.rsplit('/').next().unwrap_or(path);
    let base = format!("/sys/class/input/{base_name}/device");
    let attr = |name: &str| -> Result<String, ()> {
        let data = std::fs::read(format!("{base}/{name}")).map_err(|_| ())?;
        let text = String::from_utf8(data).map_err(|_| ())?;
        Ok(py_strip(&text.replace("\r\n", "\n").replace('\r', "\n")).to_string())
    };
    let run = || -> Result<Probe, ()> {
        let name = attr("name")?;
        let rel = attr("capabilities/rel")?;
        let rel = if rel.is_empty() { "0".to_string() } else { rel };
        let skip = SKIP_NAMES.iter().any(|n| name.contains(n)) || name.starts_with(UI_PREFIX);
        if skip {
            return Ok(Probe::No);
        }
        let bits = crate::config::py_int_hex(&rel).ok_or(())?;
        if (bits >> REL_WHEEL) & 1 != 1 {
            return Ok(Probe::No);
        }
        let v = crate::config::py_int_hex(&attr("id/vendor")?).ok_or(())?;
        let p = crate::config::py_int_hex(&attr("id/product")?).ok_or(())?;
        Ok(Probe::Wheel(name, v as i64, p as i64))
    };
    run().unwrap_or(Probe::Unknown)
}

pub fn has_letter_keys(caps: &Caps) -> bool {
    let keys = caps.codes(EV_KEY);
    LETTER_KEYS.iter().any(|k| keys.contains(k))
}

/// A node that must never be grabbed because it may be a keyboard (scan.keyboard_like).
pub fn keyboard_like(vendor: u16, product: u16, caps: &Caps) -> bool {
    has_letter_keys(caps) && identify(vendor, product).is_none()
}

/// One entry of the status "mice" list (scan.entry).
pub struct MouseEntry {
    pub name: String,
    pub device: String,
    pub vendor: i64,
    pub product: i64,
    pub supported: bool,
    pub connection: Option<&'static str>,
    pub accessible: bool,
}

impl MouseEntry {
    pub fn new(name: &str, vendor: i64, product: i64, accessible: bool) -> MouseEntry {
        let known = if (0..=0xffff).contains(&vendor) && (0..=0xffff).contains(&product) {
            identify(vendor as u16, product as u16)
        } else {
            None
        };
        let pretty = pretty_name(name);
        MouseEntry {
            name: match known {
                Some((m, _)) => m.to_string(),
                None if !pretty.is_empty() => pretty.clone(),
                None => "Mouse".into(),
            },
            device: pretty,
            vendor,
            product,
            supported: known.is_some(),
            connection: known.map(|k| k.1),
            accessible,
        }
    }

    pub fn to_value(&self) -> Value {
        json::obj(vec![
            ("name", json::s(&self.name)),
            ("device", json::s(&self.device)),
            ("vendor", json::s(&format!("{:04x}", self.vendor))),
            ("product", json::s(&format!("{:04x}", self.product))),
            ("supported", Value::Bool(self.supported)),
            (
                "connection",
                match self.connection {
                    Some(c) => json::s(c),
                    None => Value::Null,
                },
            ),
            ("accessible", Value::Bool(self.accessible)),
        ])
    }
}

fn is_permission(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM))
}

/// Every connected mouse with a scroll wheel, one entry per vendor/product, supported ones first.
pub fn list_mice() -> Vec<MouseEntry> {
    let mut found: Vec<((i64, i64), (String, bool))> = Vec::new();
    let set = |found: &mut Vec<((i64, i64), (String, bool))>, key: (i64, i64), val: (String, bool), only_new: bool| {
        if let Some(slot) = found.iter_mut().find(|f| f.0 == key) {
            if !only_new {
                slot.1 = val;
            }
        } else {
            found.push((key, val));
        }
    };
    for path in event_nodes() {
        if matches!(sysfs_probe(&path), Probe::No) {
            continue;
        }
        let dev = match InputDevice::open(&path) {
            Ok(d) => d,
            Err(e) if is_permission(&e) => {
                if let Probe::Wheel(name, v, p) = sysfs_probe(&path) {
                    set(&mut found, (v, p), (name, false), true);
                }
                continue;
            }
            Err(_) => continue,
        };
        let name = dev.name.clone();
        if !SKIP_NAMES.iter().any(|n| name.contains(n))
            && !name.starts_with(UI_PREFIX)
            && dev.caps.has(EV_REL, REL_WHEEL)
            && !keyboard_like(dev.vendor, dev.product, &dev.caps)
        {
            set(&mut found, (dev.vendor as i64, dev.product as i64), (name, true), false);
        }
    }
    let mut out: Vec<MouseEntry> = found
        .iter()
        .map(|((v, p), (n, ok))| MouseEntry::new(n, *v, *p, *ok))
        .collect();
    out.sort_by(|a, b| {
        (
            !a.supported,
            a.name.to_lowercase(),
            format!("{:04x}", a.vendor),
            format!("{:04x}", a.product),
        )
            .cmp(&(
                !b.supported,
                b.name.to_lowercase(),
                format!("{:04x}", b.vendor),
                format!("{:04x}", b.product),
            ))
    });
    out
}

pub fn ident_string(vendor: u16, product: u16) -> String {
    format_choice(vendor, product)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty() {
        assert_eq!(
            pretty_name("Endgame Gear Endgame Gear HS Dongle"),
            "Endgame Gear HS Dongle"
        );
        assert_eq!(pretty_name("  Logitech   PRO X "), "Logitech PRO X");
        assert_eq!(pretty_name(""), "");
    }

    #[test]
    fn rules() {
        assert_eq!(
            rule_match(
                "SUBSYSTEM==\"input\", ATTRS{id/vendor}==\"1234\", ATTRS{id/product}==\"abcd\", TAG+=\"uaccess\""
            ),
            Some("1234:abcd".into())
        );
        assert_eq!(
            rule_match("ATTRS{id/vendor}==\"12AB\", ATTRS{id/product}==\"abcd\""),
            None
        );
    }
}
