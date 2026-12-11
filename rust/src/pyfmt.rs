//! Formatting exactly as Python does it, so every message, log line and file comes out byte for byte
//! like the Python daemon's: float repr, `%g`, `round()`, str repr and OSError text.

/// Shortest round-trip digits of a finite, non-zero |x| and the decimal point position
/// (value = 0.DIGITS * 10^decpt), like CPython's _Py_dg_dtoa mode 0.
fn shortest_digits(x: f64) -> (String, i32) {
    let s = format!("{:e}", x.abs()); // e.g. "1.2345e3", "5e-324"
    let (mant, exp) = s.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let digits = digits.trim_end_matches('0').to_string();
    let digits = if digits.is_empty() { "0".to_string() } else { digits };
    (digits, exp + 1)
}

/// Python's `repr(float)`.
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let sign = if x.is_sign_negative() { "-" } else { "" };
    if x == 0.0 {
        return format!("{sign}0.0");
    }
    let (digits, decpt) = shortest_digits(x);
    let n = digits.len() as i32;
    let body = if decpt <= -4 || decpt > 16 {
        let exp = decpt - 1;
        let mant = if n == 1 {
            digits.clone()
        } else {
            format!("{}.{}", &digits[..1], &digits[1..])
        };
        format!("{mant}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    } else if decpt <= 0 {
        format!("0.{}{}", "0".repeat((-decpt) as usize), digits)
    } else if decpt >= n {
        format!("{}{}.0", digits, "0".repeat((decpt - n) as usize))
    } else {
        format!("{}.{}", &digits[..decpt as usize], &digits[decpt as usize..])
    };
    format!("{sign}{body}")
}

/// JSON's spelling of a float (json.dumps with allow_nan): repr, or NaN / Infinity / -Infinity.
pub fn float_json(x: f64) -> String {
    if x.is_nan() {
        "NaN".into()
    } else if x.is_infinite() {
        if x > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        }
    } else {
        float_repr(x)
    }
}

/// Python's `"%g" % x` (and `f"{x:g}"`): 6 significant digits, trailing zeros removed.
pub fn fmt_g(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let e = format!("{:.5e}", x); // correctly rounded to 6 significant digits, e.g. "-1.23457e6"
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if (-4..6).contains(&exp) {
        let s = format!("{:.*}", (5 - exp) as usize, x);
        strip_zeros(&s)
    } else {
        let m = strip_zeros(mant);
        format!("{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

fn strip_zeros(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s.to_string()
    }
}

/// Python's `round(x, ndigits)` for a float: correctly rounded to ndigits decimals (ties to even on
/// the exact binary value), then back to the nearest float.
pub fn py_round(x: f64, ndigits: usize) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return x;
    }
    let r: f64 = format!("{:.*}", ndigits, x).parse().unwrap();
    if r == 0.0 && x.is_sign_negative() {
        -0.0
    } else {
        r
    }
}

/// Python's `str.isprintable()` for one code point, as far as it matters here (best effort for the
/// rarest categories: unassigned code points are treated as printable).
fn printable(c: u32) -> bool {
    if c < 0x20 || c == 0x7f {
        return false;
    }
    if c < 0x7f {
        return true;
    }
    let ranges: &[(u32, u32)] = &[
        (0x80, 0xa0),
        (0xad, 0xad),
        (0x600, 0x605),
        (0x61c, 0x61c),
        (0x6dd, 0x6dd),
        (0x70f, 0x70f),
        (0x890, 0x891),
        (0x8e2, 0x8e2),
        (0x1680, 0x1680),
        (0x180e, 0x180e),
        (0x2000, 0x200f),
        (0x2028, 0x202f),
        (0x205f, 0x2064),
        (0x2066, 0x206f),
        (0x3000, 0x3000),
        (0xd800, 0xf8ff),
        (0xfdd0, 0xfdef),
        (0xfeff, 0xfeff),
        (0xfff9, 0xfffb),
        (0x110bd, 0x110bd),
        (0x110cd, 0x110cd),
        (0x13430, 0x1343f),
        (0x1bca0, 0x1bca3),
        (0x1d173, 0x1d17a),
        (0xe0001, 0xe0001),
        (0xe0020, 0xe007f),
        (0xf0000, 0x10ffff),
    ];
    if c & 0xfffe == 0xfffe {
        return false; // the two noncharacters at the end of every plane
    }
    !ranges.iter().any(|&(a, b)| a <= c && c <= b)
}

/// Python's `repr(str)` of a string given as code points (lone surrogates included).
pub fn str_repr_cp(cps: &[u32]) -> String {
    let has_single = cps.contains(&('\'' as u32));
    let has_double = cps.contains(&('"' as u32));
    let quote = if has_single && !has_double { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for &c in cps {
        if c == quote as u32 || c == '\\' as u32 {
            out.push('\\');
            out.push(char::from_u32(c).unwrap());
        } else if c == '\t' as u32 {
            out.push_str("\\t");
        } else if c == '\n' as u32 {
            out.push_str("\\n");
        } else if c == '\r' as u32 {
            out.push_str("\\r");
        } else if c < 0x20 || c == 0x7f {
            out.push_str(&format!("\\x{c:02x}"));
        } else if c < 0x7f {
            out.push(char::from_u32(c).unwrap());
        } else if printable(c) {
            out.push(char::from_u32(c).unwrap());
        } else if c <= 0xff {
            out.push_str(&format!("\\x{c:02x}"));
        } else if c <= 0xffff {
            out.push_str(&format!("\\u{c:04x}"));
        } else {
            out.push_str(&format!("\\U{c:08x}"));
        }
    }
    out.push(quote);
    out
}

/// Python's `repr()` of an ordinary Rust string.
pub fn str_repr(s: &str) -> String {
    let cps: Vec<u32> = s.chars().map(|c| c as u32).collect();
    str_repr_cp(&cps)
}

/// The C library's message for an errno (what Python's `ex.strerror` holds).
pub fn strerror(errno: i32) -> String {
    let s = std::io::Error::from_raw_os_error(errno).to_string();
    match s.rfind(" (os error ") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

/// `str(OSError)` for an error from the operating system: "[Errno 13] Permission denied", with
/// ": '<filename>'" when Python would know the file.
pub fn oserror_str(err: &std::io::Error, filename: Option<&str>) -> String {
    match err.raw_os_error() {
        Some(n) => match filename {
            Some(f) => format!("[Errno {n}] {}: {}", strerror(n), str_repr(f)),
            None => format!("[Errno {n}] {}", strerror(n)),
        },
        None => err.to_string(),
    }
}

/// `ex.strerror or ex` for an OSError.
pub fn oserror_strerror(err: &std::io::Error) -> String {
    match err.raw_os_error() {
        Some(n) => strerror(n),
        None => err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repr_matches_python() {
        let cases: &[(f64, &str)] = &[
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (300.0, "300.0"),
            (0.1, "0.1"),
            (5231.234, "5231.234"),
            (1729400000.0, "1729400000.0"),
            (1e16, "1e+16"),
            (1e15, "1000000000000000.0"),
            (123456789012345678.0, "1.2345678901234568e+17"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (2.5, "2.5"),
            (1e22, "1e+22"),
            (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (12.5, "12.5"),
            (-3.25, "-3.25"),
        ];
        for &(x, want) in cases {
            assert_eq!(float_repr(x), want, "{x}");
        }
    }

    #[test]
    fn g_matches_python() {
        let cases: &[(f64, &str)] = &[
            (300.0, "300"),
            (25.5, "25.5"),
            (1234567.0, "1.23457e+06"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (5.0, "5"),
            (0.5, "0.5"),
            (600.0, "600"),
            (999999.5, "1e+06"),
            (123456.0, "123456"),
            (0.25, "0.25"),
            (2.0, "2"),
            (100000.0, "100000"),
        ];
        for &(x, want) in cases {
            assert_eq!(fmt_g(x), want, "{x}");
        }
    }

    #[test]
    fn round_matches_python() {
        assert_eq!(py_round(5231.2345, 3), 5231.234); // the binary value is just below the tie
        assert_eq!(py_round(2.675, 2), 2.67);
        assert_eq!(py_round(12.25, 1), 12.2);
        assert_eq!(py_round(12.35, 1), 12.3); // 12.35 is 12.3499999...
    }

    #[test]
    fn str_repr_matches_python() {
        assert_eq!(str_repr("vendor"), "'vendor'");
        assert_eq!(str_repr("it's"), "\"it's\"");
        assert_eq!(str_repr("a'b\"c"), "'a\\'b\"c'");
        assert_eq!(str_repr("tab\there\n"), "'tab\\there\\n'");
        assert_eq!(str_repr("\u{7f}\u{80}\u{e9}"), "'\\x7f\\x80\u{e9}'");
        assert_eq!(str_repr_cp(&[0xd800]), "'\\ud800'");
    }
}
