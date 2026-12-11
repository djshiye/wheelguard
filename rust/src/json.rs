//! JSON exactly like Python's `json` module (the C scanner of CPython 3.13/3.14): the same accepted
//! documents (NaN/Infinity, lone surrogates, big integers, duplicate keys), the same error messages with
//! their line/column/char positions, and the same output (ensure_ascii, float repr, key order).

use crate::pyfmt;

/// A Python `str`: code points, lone surrogates allowed.
pub type JStr = Vec<u32>;

pub fn jstr(s: &str) -> JStr {
    s.chars().map(|c| c as u32).collect()
}

pub fn jstr_eq(a: &[u32], b: &str) -> bool {
    a.len() == b.chars().count() && a.iter().zip(b.chars()).all(|(x, y)| *x == y as u32)
}

pub fn jstr_to_string(s: &[u32]) -> String {
    s.iter().map(|&c| char::from_u32(c).unwrap_or('\u{fffd}')).collect()
}

#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    /// An integer outside i64, as Python keeps it; only its nearest float matters (it may be infinite).
    Big(f64),
    Float(f64),
    Str(JStr),
    Array(Vec<Value>),
    Object(Obj),
}

/// A JSON object as Python's dict keeps it: insertion order, a repeated key keeps its first place and
/// takes the last value.
#[derive(Clone, Debug, Default)]
pub struct Obj(pub Vec<(JStr, Value)>);

impl Obj {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(k, _)| jstr_eq(k, key)).map(|(_, v)| v)
    }
    pub fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
    pub fn insert(&mut self, key: JStr, value: Value) {
        if let Some(slot) = self.0.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        } else {
            self.0.push((key, value));
        }
    }
}

// ------------------------------------------------------------------------------------------ decoding

/// How decoding bytes into text failed (Python's UnicodeDecodeError), with its message.
#[derive(Debug)]
pub struct DecodeError(pub String);

fn utf8_error(codec: &str, b: &[u8], start: usize, end: usize, reason: &str) -> DecodeError {
    if end - start == 1 {
        DecodeError(format!(
            "'{codec}' codec can't decode byte 0x{:02x} in position {start}: {reason}",
            b[start]
        ))
    } else {
        DecodeError(format!(
            "'{codec}' codec can't decode bytes in position {start}-{}: {reason}",
            end - 1
        ))
    }
}

/// UTF-8 to code points like CPython's decoder (errors "strict", or "surrogatepass" which lets encoded
/// surrogates through), with CPython's error positions and wording.
pub fn decode_utf8(b: &[u8], surrogatepass: bool) -> Result<JStr, DecodeError> {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    let n = b.len();
    while i < n {
        let c = b[i];
        if c < 0x80 {
            out.push(c as u32);
            i += 1;
            continue;
        }
        let cont = |j: usize| j < n && (0x80..=0xbf).contains(&b[j]);
        if (0xc2..=0xdf).contains(&c) {
            if i + 1 >= n {
                return Err(utf8_error("utf-8", b, i, n, "unexpected end of data"));
            }
            if !cont(i + 1) {
                return Err(utf8_error("utf-8", b, i, i + 1, "invalid continuation byte"));
            }
            out.push(((c as u32 & 0x1f) << 6) | (b[i + 1] as u32 & 0x3f));
            i += 2;
        } else if (0xe0..=0xef).contains(&c) {
            // second byte range depends on the first (no overlongs; ED A0..BF are surrogates)
            let (lo, hi) = match c {
                0xe0 => (0xa0, 0xbf),
                0xed => (0x80, 0x9f),
                _ => (0x80, 0xbf),
            };
            if surrogatepass && c == 0xed && i + 2 < n && (0xa0..=0xbf).contains(&b[i + 1]) && cont(i + 2) {
                out.push(((c as u32 & 0x0f) << 12) | ((b[i + 1] as u32 & 0x3f) << 6) | (b[i + 2] as u32 & 0x3f));
                i += 3;
                continue;
            }
            if i + 1 >= n {
                return Err(utf8_error("utf-8", b, i, n, "unexpected end of data"));
            }
            if !(lo..=hi).contains(&b[i + 1]) {
                if surrogatepass && c == 0xed && (0xa0..=0xbf).contains(&b[i + 1]) && i + 2 >= n {
                    return Err(utf8_error("utf-8", b, i, n, "unexpected end of data"));
                }
                return Err(utf8_error("utf-8", b, i, i + 1, "invalid continuation byte"));
            }
            if i + 2 >= n {
                return Err(utf8_error("utf-8", b, i, n, "unexpected end of data"));
            }
            if !cont(i + 2) {
                return Err(utf8_error("utf-8", b, i, i + 2, "invalid continuation byte"));
            }
            out.push(((c as u32 & 0x0f) << 12) | ((b[i + 1] as u32 & 0x3f) << 6) | (b[i + 2] as u32 & 0x3f));
            i += 3;
        } else if (0xf0..=0xf4).contains(&c) {
            let (lo, hi) = match c {
                0xf0 => (0x90, 0xbf),
                0xf4 => (0x80, 0x8f),
                _ => (0x80, 0xbf),
            };
            if i + 1 >= n {
                return Err(utf8_error("utf-8", b, i, n, "unexpected end of data"));
            }
            if !(lo..=hi).contains(&b[i + 1]) {
                return Err(utf8_error("utf-8", b, i, i + 1, "invalid continuation byte"));
            }
            if i + 2 >= n {
                return Err(utf8_error("utf-8", b, i, n, "unexpected end of data"));
            }
            if !cont(i + 2) {
                return Err(utf8_error("utf-8", b, i, i + 2, "invalid continuation byte"));
            }
            if i + 3 >= n {
                return Err(utf8_error("utf-8", b, i, n, "unexpected end of data"));
            }
            if !cont(i + 3) {
                return Err(utf8_error("utf-8", b, i, i + 3, "invalid continuation byte"));
            }
            out.push(
                ((c as u32 & 0x07) << 18)
                    | ((b[i + 1] as u32 & 0x3f) << 12)
                    | ((b[i + 2] as u32 & 0x3f) << 6)
                    | (b[i + 3] as u32 & 0x3f),
            );
            i += 4;
        } else {
            return Err(utf8_error("utf-8", b, i, i + 1, "invalid start byte"));
        }
    }
    Ok(out)
}

fn decode_utf16(b: &[u8], big: bool) -> Result<JStr, DecodeError> {
    if b.len() % 2 != 0 {
        return Err(DecodeError("truncated data".into()));
    }
    let units: Vec<u32> = b
        .chunks(2)
        .map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) } as u32)
        .collect();
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        if (0xd800..0xdc00).contains(&u) && i + 1 < units.len() && (0xdc00..0xe000).contains(&units[i + 1]) {
            out.push(0x10000 + ((u - 0xd800) << 10) + (units[i + 1] - 0xdc00));
            i += 2;
        } else {
            out.push(u); // surrogatepass
            i += 1;
        }
    }
    Ok(out)
}

fn decode_utf32(b: &[u8], big: bool) -> Result<JStr, DecodeError> {
    if b.len() % 4 != 0 {
        return Err(DecodeError("truncated data".into()));
    }
    let mut out = Vec::with_capacity(b.len() / 4);
    for c in b.chunks(4) {
        let v = if big {
            u32::from_be_bytes([c[0], c[1], c[2], c[3]])
        } else {
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        };
        if v > 0x10ffff {
            return Err(DecodeError("code point not in range(0x110000)".into()));
        }
        out.push(v);
    }
    Ok(out)
}

/// `json.loads(bytes)`'s first step: guess the encoding like json.detect_encoding and decode with
/// "surrogatepass".
pub fn decode_json_bytes(b: &[u8]) -> Result<JStr, DecodeError> {
    if b.starts_with(&[0, 0, 0xfe, 0xff]) {
        return decode_utf32(&b[4..], true);
    }
    if b.starts_with(&[0xff, 0xfe, 0, 0]) {
        return decode_utf32(&b[4..], false);
    }
    if b.starts_with(&[0xfe, 0xff]) {
        return decode_utf16(&b[2..], true);
    }
    if b.starts_with(&[0xff, 0xfe]) {
        return decode_utf16(&b[2..], false);
    }
    if b.starts_with(&[0xef, 0xbb, 0xbf]) {
        return decode_utf8(&b[3..], true);
    }
    if b.len() >= 4 {
        if b[0] == 0 {
            return if b[1] != 0 {
                decode_utf16(b, true)
            } else {
                decode_utf32(b, true)
            };
        }
        if b[1] == 0 {
            return if b[2] != 0 || b[3] != 0 {
                decode_utf16(b, false)
            } else {
                decode_utf32(b, false)
            };
        }
    } else if b.len() == 2 {
        if b[0] == 0 {
            return decode_utf16(b, true);
        }
        if b[1] == 0 {
            return decode_utf16(b, false);
        }
    }
    decode_utf8(b, true)
}

/// Python's text-mode read (`Path.read_text()`): strict UTF-8, then universal newlines ("\r\n" and a
/// lone "\r" become "\n").
pub fn read_text(b: &[u8]) -> Result<JStr, DecodeError> {
    let raw = decode_utf8(b, false)?;
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == '\r' as u32 {
            out.push('\n' as u32);
            if i + 1 < raw.len() && raw[i + 1] == '\n' as u32 {
                i += 1;
            }
        } else {
            out.push(raw[i]);
        }
        i += 1;
    }
    Ok(out)
}

// ------------------------------------------------------------------------------------------ parsing

/// Why a document was refused, with the message Python's exception would carry.
#[derive(Debug)]
pub struct ParseError(pub String);

const MAX_DEPTH: usize = 9998; // CPython 3.13's C recursion limit, as reached from json.loads
const INT_MAX_STR_DIGITS: usize = 4300;

enum Fail {
    Stop(usize),
    Msg(&'static str, usize),
    Other(String),
}

struct Parser<'a> {
    s: &'a [u32],
    depth: usize,
}

fn is_ws(c: u32) -> bool {
    c == ' ' as u32 || c == '\t' as u32 || c == '\n' as u32 || c == '\r' as u32
}

fn hexval(c: u32) -> Option<u32> {
    match char::from_u32(c)? {
        d @ '0'..='9' => Some(d as u32 - '0' as u32),
        d @ 'a'..='f' => Some(d as u32 - 'a' as u32 + 10),
        d @ 'A'..='F' => Some(d as u32 - 'A' as u32 + 10),
        _ => None,
    }
}

impl<'a> Parser<'a> {
    fn at(&self, i: usize) -> u32 {
        self.s[i]
    }
    fn len(&self) -> usize {
        self.s.len()
    }
    fn skip_ws(&self, mut i: usize) -> usize {
        while i < self.len() && is_ws(self.at(i)) {
            i += 1;
        }
        i
    }

    fn scanstring(&self, end: usize) -> Result<(JStr, usize), Fail> {
        let begin = end - 1;
        let len = self.len();
        let mut end = end;
        let mut out: JStr = Vec::new();
        loop {
            let mut next = end;
            let mut c = 0u32;
            while next < len {
                c = self.at(next);
                if c == '"' as u32 || c == '\\' as u32 {
                    break;
                }
                if c <= 0x1f {
                    return Err(Fail::Msg("Invalid control character at", next));
                }
                next += 1;
            }
            if next >= len {
                c = if len > 0 && next > end { self.at(next - 1) } else { 0 };
                let _ = c;
                return Err(Fail::Msg("Unterminated string starting at", begin));
            }
            out.extend_from_slice(&self.s[end..next]);
            next += 1;
            if c == '"' as u32 {
                return Ok((out, next));
            }
            if next == len {
                return Err(Fail::Msg("Unterminated string starting at", begin));
            }
            let c = self.at(next);
            if c != 'u' as u32 {
                end = next + 1;
                let ch = match char::from_u32(c) {
                    Some('"') => '"' as u32,
                    Some('\\') => '\\' as u32,
                    Some('/') => '/' as u32,
                    Some('b') => 8,
                    Some('f') => 12,
                    Some('n') => 10,
                    Some('r') => 13,
                    Some('t') => 9,
                    _ => return Err(Fail::Msg("Invalid \\escape", end - 2)),
                };
                out.push(ch);
            } else {
                next += 1;
                end = next + 4;
                if end > len {
                    return Err(Fail::Msg("Invalid \\uXXXX escape", next - 1));
                }
                let mut v = 0u32;
                while next < end {
                    match hexval(self.at(next)) {
                        Some(d) => v = (v << 4) | d,
                        None => return Err(Fail::Msg("Invalid \\uXXXX escape", end - 5)),
                    }
                    next += 1;
                }
                if (0xd800..=0xdbff).contains(&v)
                    && end + 6 < len
                    && self.at(next) == '\\' as u32
                    && self.at(next + 1) == 'u' as u32
                {
                    next += 2;
                    let mut v2 = 0u32;
                    end += 6;
                    while next < end {
                        match hexval(self.at(next)) {
                            Some(d) => v2 = (v2 << 4) | d,
                            None => return Err(Fail::Msg("Invalid \\uXXXX escape", end - 5)),
                        }
                        next += 1;
                    }
                    if (0xdc00..=0xdfff).contains(&v2) {
                        v = 0x10000 + (((v - 0xd800) << 10) | (v2 - 0xdc00));
                    } else {
                        end -= 6;
                    }
                }
                out.push(v);
            }
        }
    }

    fn object(&mut self, mut idx: usize) -> Result<(Value, usize), Fail> {
        let len = self.len();
        let mut obj = Obj::default();
        idx = self.skip_ws(idx);
        if idx >= len || self.at(idx) != '}' as u32 {
            loop {
                if idx >= len || self.at(idx) != '"' as u32 {
                    return Err(Fail::Msg("Expecting property name enclosed in double quotes", idx));
                }
                let (key, next) = self.scanstring(idx + 1)?;
                idx = self.skip_ws(next);
                if idx >= len || self.at(idx) != ':' as u32 {
                    return Err(Fail::Msg("Expecting ':' delimiter", idx));
                }
                idx = self.skip_ws(idx + 1);
                let (val, next) = self.scan_once(idx)?;
                obj.insert(key, val);
                idx = self.skip_ws(next);
                if idx < len && self.at(idx) == '}' as u32 {
                    break;
                }
                if idx >= len || self.at(idx) != ',' as u32 {
                    return Err(Fail::Msg("Expecting ',' delimiter", idx));
                }
                let comma = idx;
                idx = self.skip_ws(idx + 1);
                if idx < len && self.at(idx) == '}' as u32 {
                    return Err(Fail::Msg("Illegal trailing comma before end of object", comma));
                }
            }
        }
        Ok((Value::Object(obj), idx + 1))
    }

    fn array(&mut self, mut idx: usize) -> Result<(Value, usize), Fail> {
        let len = self.len();
        let mut items = Vec::new();
        idx = self.skip_ws(idx);
        if idx >= len || self.at(idx) != ']' as u32 {
            loop {
                let (val, next) = self.scan_once(idx)?;
                items.push(val);
                idx = self.skip_ws(next);
                if idx < len && self.at(idx) == ']' as u32 {
                    break;
                }
                if idx >= len || self.at(idx) != ',' as u32 {
                    return Err(Fail::Msg("Expecting ',' delimiter", idx));
                }
                let comma = idx;
                idx = self.skip_ws(idx + 1);
                if idx < len && self.at(idx) == ']' as u32 {
                    return Err(Fail::Msg("Illegal trailing comma before end of array", comma));
                }
            }
        }
        Ok((Value::Array(items), idx + 1))
    }

    fn matches(&self, idx: usize, word: &str) -> bool {
        let w: Vec<u32> = word.chars().map(|c| c as u32).collect();
        idx + w.len() <= self.len() && self.s[idx..idx + w.len()] == w[..]
    }

    fn number(&self, start: usize) -> Result<(Value, usize), Fail> {
        let s = self.s;
        let end_idx = self.len() as isize - 1;
        let digit = |i: usize| (('0' as u32)..=('9' as u32)).contains(&s[i]);
        let mut idx = start;
        if s[idx] == '-' as u32 {
            idx += 1;
            if idx as isize > end_idx {
                return Err(Fail::Stop(start));
            }
        }
        if (('1' as u32)..=('9' as u32)).contains(&s[idx]) {
            idx += 1;
            while (idx as isize) <= end_idx && digit(idx) {
                idx += 1;
            }
        } else if s[idx] == '0' as u32 {
            idx += 1;
        } else {
            return Err(Fail::Stop(start));
        }
        let mut is_float = false;
        if (idx as isize) < end_idx && s[idx] == '.' as u32 && digit(idx + 1) {
            is_float = true;
            idx += 2;
            while (idx as isize) <= end_idx && digit(idx) {
                idx += 1;
            }
        }
        if (idx as isize) < end_idx && (s[idx] == 'e' as u32 || s[idx] == 'E' as u32) {
            let e_start = idx;
            idx += 1;
            if (idx as isize) < end_idx && (s[idx] == '-' as u32 || s[idx] == '+' as u32) {
                idx += 1;
            }
            while (idx as isize) <= end_idx && digit(idx) {
                idx += 1;
            }
            if digit(idx - 1) {
                is_float = true;
            } else {
                idx = e_start;
            }
        }
        let text: String = s[start..idx].iter().map(|&c| char::from_u32(c).unwrap()).collect();
        if is_float {
            return Ok((Value::Float(text.parse::<f64>().unwrap()), idx));
        }
        let ndigits = text.trim_start_matches('-').len();
        if ndigits > INT_MAX_STR_DIGITS {
            return Err(Fail::Other(format!(
                "Exceeds the limit ({INT_MAX_STR_DIGITS} digits) for integer string conversion: value has {ndigits} digits; use sys.set_int_max_str_digits() to increase the limit"
            )));
        }
        match text.parse::<i64>() {
            Ok(v) => Ok((Value::Int(v), idx)),
            Err(_) => Ok((Value::Big(text.parse::<f64>().unwrap()), idx)),
        }
    }

    fn scan_once(&mut self, idx: usize) -> Result<(Value, usize), Fail> {
        if idx >= self.len() {
            return Err(Fail::Stop(idx));
        }
        let c = self.at(idx);
        match char::from_u32(c) {
            Some('"') => {
                let (s, end) = self.scanstring(idx + 1)?;
                return Ok((Value::Str(s), end));
            }
            Some('{') | Some('[') => {
                let what = if c == '{' as u32 { "object" } else { "array" };
                if self.depth >= MAX_DEPTH {
                    return Err(Fail::Other(format!(
                        "maximum recursion depth exceeded while decoding a JSON {what} from a unicode string"
                    )));
                }
                self.depth += 1;
                let r = if c == '{' as u32 {
                    self.object(idx + 1)
                } else {
                    self.array(idx + 1)
                };
                self.depth -= 1;
                return r;
            }
            Some('n') if self.matches(idx, "null") => return Ok((Value::Null, idx + 4)),
            Some('t') if self.matches(idx, "true") => return Ok((Value::Bool(true), idx + 4)),
            Some('f') if self.matches(idx, "false") => return Ok((Value::Bool(false), idx + 5)),
            Some('N') if self.matches(idx, "NaN") => return Ok((Value::Float(f64::NAN), idx + 3)),
            Some('I') if self.matches(idx, "Infinity") => return Ok((Value::Float(f64::INFINITY), idx + 8)),
            Some('-') if self.matches(idx, "-Infinity") => return Ok((Value::Float(f64::NEG_INFINITY), idx + 9)),
            _ => {}
        }
        self.number(idx)
    }
}

fn position(s: &[u32], pos: usize) -> (usize, usize) {
    let nl = '\n' as u32;
    let lineno = s[..pos.min(s.len())].iter().filter(|&&c| c == nl).count() + 1;
    let colno = match s[..pos.min(s.len())].iter().rposition(|&c| c == nl) {
        Some(i) => pos - i,
        None => pos + 1,
    };
    (lineno, colno)
}

fn decode_error(s: &[u32], msg: &str, pos: usize) -> ParseError {
    let (l, c) = position(s, pos);
    ParseError(format!("{msg}: line {l} column {c} (char {pos})"))
}

/// `json.loads(str)`.
pub fn loads_str(s: &[u32]) -> Result<Value, ParseError> {
    if s.first() == Some(&0xfeff) {
        return Err(decode_error(s, "Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
    }
    loads_decoded(s)
}

fn loads_decoded(s: &[u32]) -> Result<Value, ParseError> {
    let mut p = Parser { s, depth: 0 };
    let idx = p.skip_ws(0);
    match p.scan_once(idx) {
        Ok((v, end)) => {
            let end = p.skip_ws(end);
            if end != s.len() {
                return Err(decode_error(s, "Extra data", end));
            }
            Ok(v)
        }
        Err(Fail::Stop(i)) => Err(decode_error(s, "Expecting value", i)),
        Err(Fail::Msg(m, i)) => Err(decode_error(s, m, i)),
        Err(Fail::Other(m)) => Err(ParseError(m)),
    }
}

/// `json.loads(bytes)`: any failure (bad encoding included) is a ValueError in Python.
pub fn loads_bytes(b: &[u8]) -> Result<Value, ParseError> {
    match decode_json_bytes(b) {
        Ok(s) => loads_decoded(&s),
        Err(DecodeError(m)) => Err(ParseError(m)),
    }
}

// ------------------------------------------------------------------------------------------ encoding

/// `json.dumps(str)` with ensure_ascii.
pub fn write_str(out: &mut String, s: &[u32]) {
    out.push('"');
    for &c in s {
        match c {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x0a => out.push_str("\\n"),
            0x0d => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            0x20..=0x7e => out.push(char::from_u32(c).unwrap()),
            0x10000.. => {
                let v = c - 0x10000;
                out.push_str(&format!("\\u{:04x}\\u{:04x}", 0xd800 | (v >> 10), 0xdc00 | (v & 0x3ff)));
            }
            _ => out.push_str(&format!("\\u{c:04x}")),
        }
    }
    out.push('"');
}

pub fn write_rstr(out: &mut String, s: &str) {
    if s.bytes().all(|b| (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\') {
        out.push('"');
        out.push_str(s);
        out.push('"');
    } else {
        write_str(out, &jstr(s));
    }
}

/// Compact encoding (separators "," and ":"), as the IPC messages are written.
pub fn write_value(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(i) => out.push_str(&i.to_string()),
        Value::Big(f) => out.push_str(&format!("{f:.0}")),
        Value::Float(f) => out.push_str(&pyfmt::float_json(*f)),
        Value::Str(s) => write_str(out, s),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(out, x);
            }
            out.push(']');
        }
        Value::Object(o) => {
            out.push('{');
            for (i, (k, x)) in o.0.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_str(out, k);
                out.push(':');
                write_value(out, x);
            }
            out.push('}');
        }
    }
}

/// `json.dump(v, f, indent=N)` (Python's pure-Python encoder layout).
pub fn write_indented(out: &mut String, v: &Value, indent: usize, level: usize) {
    match v {
        Value::Array(a) if !a.is_empty() => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&" ".repeat(indent * (level + 1)));
                write_indented(out, x, indent, level + 1);
            }
            out.push('\n');
            out.push_str(&" ".repeat(indent * level));
            out.push(']');
        }
        Value::Object(o) if !o.0.is_empty() => {
            out.push('{');
            for (i, (k, x)) in o.0.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&" ".repeat(indent * (level + 1)));
                write_str(out, k);
                out.push_str(": ");
                write_indented(out, x, indent, level + 1);
            }
            out.push('\n');
            out.push_str(&" ".repeat(indent * level));
            out.push('}');
        }
        _ => write_value(out, v),
    }
}

pub fn dumps(v: &Value) -> String {
    let mut s = String::new();
    write_value(&mut s, v);
    s
}

/// Builds an object in order, for the messages the daemon writes.
pub fn obj(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(Obj(pairs.into_iter().map(|(k, v)| (jstr(k), v)).collect()))
}

pub fn s(v: &str) -> Value {
    Value::Str(jstr(v))
}

pub fn opt_s(v: &Option<String>) -> Value {
    match v {
        Some(x) => s(x),
        None => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(text: &str) -> String {
        loads_str(&jstr(text)).unwrap_err().0
    }

    #[test]
    fn messages() {
        assert_eq!(err(""), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(err("{\"a\": }"), "Expecting value: line 1 column 7 (char 6)");
        assert_eq!(err("{\"a\" 1}"), "Expecting ':' delimiter: line 1 column 6 (char 5)");
        assert_eq!(
            err("[1,]"),
            "Illegal trailing comma before end of array: line 1 column 3 (char 2)"
        );
        assert_eq!(
            err("{\"a\":1,}"),
            "Illegal trailing comma before end of object: line 1 column 7 (char 6)"
        );
        assert_eq!(err("{} x"), "Extra data: line 1 column 4 (char 3)");
        assert_eq!(err("{\n\"a\":\"\\x\"}"), "Invalid \\escape: line 2 column 6 (char 7)");
        assert_eq!(
            err("\"abc"),
            "Unterminated string starting at: line 1 column 1 (char 0)"
        );
        assert_eq!(
            err("{a}"),
            "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"
        );
    }

    #[test]
    fn values() {
        let v = loads_str(&jstr(
            "{\"b\":1,\"a\":2,\"b\":3,\"x\":[1.0,1e400,-0,NaN],\"s\":\"\\ud83d\\ude00\\ud800\"}",
        ))
        .unwrap();
        let mut out = String::new();
        write_value(&mut out, &v);
        assert_eq!(
            out,
            "{\"b\":3,\"a\":2,\"x\":[1.0,Infinity,0,NaN],\"s\":\"\\ud83d\\ude00\\ud800\"}"
        );
    }
}
