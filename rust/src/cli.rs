//! The command line, parsed exactly as daemon.py's argparse parser does (Python 3.14): the same options,
//! abbreviations, `--opt=value` forms, error texts and exit codes, and the same help text.
//!
//! Only what this one parser can meet is implemented: optional arguments taking one value, one flag, -h.

use crate::config::{is_py_space, py_int};
use crate::json::{jstr, Obj, Value};
use crate::pyfmt::str_repr;

const USAGE: &str = "usage: {prog} [-h] [--lock-ms LOCK_MS] [--pre-ms PRE_MS]
{pad}[--hold-ms HOLD_MS] [--vendor VENDOR]
{pad}[--product PRODUCT] [--retry RETRY_S] [--log]
";

const HELP_BODY: &str = "
Drop bouncing (wrong-direction) scroll-wheel ticks.

options:
  -h, --help         show this help message and exit
  --lock-ms LOCK_MS  direction lock expires after this long without ticks
                     (default 300)
  --pre-ms PRE_MS    reversals this soon after a lock-direction tick are
                     dropped (default 60)
  --hold-ms HOLD_MS  other reversals are held this long before being let
                     through (default 25)
  --vendor VENDOR    USB vendor id (default 0x3367)
  --product PRODUCT  USB product id (default 0x1970)
  --retry RETRY_S    seconds between device searches (default 2)
  --log              print every dropped/held/released reversal with its gap
";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Help,
    Float,
    Int0,
    Flag,
}

/// (option string, kind, config key)
const OPTIONS: &[(&str, Kind, &str)] = &[
    ("-h", Kind::Help, ""),
    ("--help", Kind::Help, ""),
    ("--lock-ms", Kind::Float, "lock_ms"),
    ("--pre-ms", Kind::Float, "pre_ms"),
    ("--hold-ms", Kind::Float, "hold_ms"),
    ("--vendor", Kind::Int0, "vendor"),
    ("--product", Kind::Int0, "product"),
    ("--retry", Kind::Float, "retry_s"),
    ("--log", Kind::Flag, ""),
];

/// The order of config.DEFAULTS, in which main() builds the overrides.
const KEY_ORDER: &[&str] = &["lock_ms", "pre_ms", "hold_ms", "vendor", "product", "retry_s"];

/// What the command line asked for.
#[derive(Debug, Default)]
pub struct Args {
    /// The command-line overrides of the config, in config.DEFAULTS order.
    pub overrides: Obj,
    pub log: bool,
}

/// How parsing ended without arguments to run with.
#[derive(Debug, PartialEq)]
pub enum Exit {
    /// Print to stdout, exit 0 (--help).
    Help(String),
    /// Print to stderr, exit 2 (argparse's error()).
    Error(String),
}

pub fn prog_name(argv0: &str) -> String {
    argv0.rsplit('/').next().unwrap_or(argv0).to_string()
}

pub fn usage(prog: &str) -> String {
    let pad = " ".repeat("usage: ".len() + prog.chars().count() + 1);
    USAGE.replace("{prog}", prog).replace("{pad}", &pad)
}

pub fn help(prog: &str) -> String {
    format!("{}{}", usage(prog), HELP_BODY)
}

/// argparse's `error()`: the usage, then "prog: error: message".
pub fn error_text(prog: &str, msg: &str) -> String {
    format!("{}{prog}: error: {msg}\n", usage(prog))
}

fn action_name(kind: Kind, opt: &str) -> String {
    if kind == Kind::Help {
        "-h/--help".into()
    } else {
        opt.to_string()
    }
}

/// Python's `float(s)` for ASCII text (None where Python raises ValueError).
pub fn py_float(s: &str) -> Option<f64> {
    let t = s.trim_matches(is_py_space);
    if t.is_empty() || !t.is_ascii() {
        return None;
    }
    let b = t.as_bytes();
    let mut clean = String::with_capacity(t.len());
    for (i, &c) in b.iter().enumerate() {
        if c == b'_' {
            // allowed only between two digits
            let ok = i > 0 && i + 1 < b.len() && b[i - 1].is_ascii_digit() && b[i + 1].is_ascii_digit();
            if !ok {
                return None;
            }
            continue;
        }
        clean.push(c as char);
    }
    let body = clean.strip_prefix(['+', '-']).unwrap_or(&clean);
    let lower = body.to_ascii_lowercase();
    if matches!(lower.as_str(), "inf" | "infinity" | "nan") {
        let neg = clean.starts_with('-');
        let v = if lower == "nan" { f64::NAN } else { f64::INFINITY };
        return Some(if neg { -v } else { v });
    }
    // what Rust accepts beyond Python's grammar: nothing for digits/dot/exponent forms, but be strict anyway
    if !body
        .bytes()
        .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        return None;
    }
    clean.parse::<f64>().ok()
}

/// How one argument string is classified (argparse's _parse_optional).
enum Class {
    Positional,
    /// (option index or None for an unknown option, option string, sep, explicit argument)
    Optional(Vec<(Option<usize>, String, Option<String>, Option<String>)>),
}

fn find(opt: &str) -> Option<usize> {
    OPTIONS.iter().position(|o| o.0 == opt)
}

fn negative_number(s: &str) -> bool {
    // Python 3.14: re.match(r'-\.?\d', s) (Python's \d also matches other scripts' digits; ASCII here)
    let b = s.as_bytes();
    b.first() == Some(&b'-')
        && match b.get(1) {
            Some(b'.') => b.get(2).is_some_and(|c| c.is_ascii_digit()),
            Some(c) => c.is_ascii_digit(),
            None => false,
        }
}

fn classify(arg: &str) -> Class {
    if arg.is_empty() || !arg.starts_with('-') {
        return Class::Positional;
    }
    if let Some(i) = find(arg) {
        return Class::Optional(vec![(Some(i), arg.into(), None, None)]);
    }
    if arg.chars().count() == 1 {
        return Class::Positional;
    }
    if let Some((opt, explicit)) = arg.split_once('=') {
        if let Some(i) = find(opt) {
            return Class::Optional(vec![(Some(i), opt.into(), Some("=".into()), Some(explicit.into()))]);
        }
    }
    let mut tuples = Vec::new();
    let second_dash = arg[1..].starts_with('-');
    let (prefix, sep, explicit) = match arg.split_once('=') {
        Some((p, e)) => (p, Some("=".to_string()), Some(e.to_string())),
        None => (arg, None, None),
    };
    if second_dash {
        for (i, o) in OPTIONS.iter().enumerate() {
            if o.0.starts_with(prefix) {
                tuples.push((Some(i), o.0.to_string(), sep.clone(), explicit.clone()));
            }
        }
    } else {
        let mut cut = arg.char_indices().nth(2).map(|(i, _)| i).unwrap_or(arg.len());
        if !arg.is_char_boundary(cut) {
            cut = arg.len();
        }
        let (short, short_explicit) = arg.split_at(cut);
        for (i, o) in OPTIONS.iter().enumerate() {
            if o.0 == short {
                tuples.push((
                    Some(i),
                    o.0.to_string(),
                    Some(String::new()),
                    Some(short_explicit.to_string()),
                ));
            } else if o.0.starts_with(prefix) {
                tuples.push((Some(i), o.0.to_string(), sep.clone(), explicit.clone()));
            }
        }
    }
    if !tuples.is_empty() {
        return Class::Optional(tuples);
    }
    if negative_number(arg) || arg.contains(' ') {
        return Class::Positional;
    }
    Class::Optional(vec![(None, arg.into(), None, None)])
}

/// Parse argv (without the program name) as `ap.parse_args()` does.
pub fn parse(prog: &str, argv: &[String]) -> Result<Args, Exit> {
    let err = |m: String| Exit::Error(error_text(prog, &m));
    // 'O' option, 'A' argument, '-' the first "--" (everything after it is an argument)
    let mut pattern: Vec<char> = Vec::with_capacity(argv.len());
    let mut classes: Vec<Option<Vec<(Option<usize>, String, Option<String>, Option<String>)>>> = Vec::new();
    let mut after_dashes = false;
    for a in argv {
        if after_dashes {
            pattern.push('A');
            classes.push(None);
        } else if a == "--" {
            pattern.push('-');
            classes.push(None);
            after_dashes = true;
        } else {
            match classify(a) {
                Class::Positional => {
                    pattern.push('A');
                    classes.push(None);
                }
                Class::Optional(t) => {
                    pattern.push('O');
                    classes.push(Some(t));
                }
            }
        }
    }
    let mut values: Vec<(&'static str, Value)> = Vec::new();
    let mut log = false;
    let mut extras: Vec<String> = Vec::new();
    let max_opt = classes.iter().rposition(|c| c.is_some());
    let mut i = 0;
    // take one action (argparse's take_action), in the order the options were consumed
    let take = |kind: Kind,
                opt: &str,
                key: &'static str,
                arg: Option<&str>,
                values: &mut Vec<(&'static str, Value)>,
                log: &mut bool|
     -> Result<(), Exit> {
        match kind {
            Kind::Help => Err(Exit::Help(help(prog))),
            Kind::Flag => {
                *log = true;
                Ok(())
            }
            Kind::Float => {
                let s = arg.unwrap_or("");
                match py_float(s) {
                    Some(f) => {
                        values.push((key, Value::Float(f)));
                        Ok(())
                    }
                    None => Err(err(format!(
                        "argument {}: invalid float value: {}",
                        action_name(kind, opt),
                        str_repr(s)
                    ))),
                }
            }
            Kind::Int0 => {
                let s = arg.unwrap_or("");
                match py_int(s, 0) {
                    Some(n) => {
                        let v = if let Ok(n) = i64::try_from(n) {
                            Value::Int(n)
                        } else {
                            Value::Big(n as f64)
                        };
                        values.push((key, v));
                        Ok(())
                    }
                    None => Err(err(format!(
                        "argument {}: invalid <lambda> value: {}",
                        action_name(kind, opt),
                        str_repr(s)
                    ))),
                }
            }
        }
    };
    if let Some(max_opt) = max_opt {
        while i <= max_opt {
            if classes[i].is_none() {
                // arguments before the next option: no positionals here, so they are extras
                let next = (i..=max_opt).find(|&j| classes[j].is_some()).unwrap();
                extras.extend(argv[i..next].iter().cloned());
                i = next;
            }
            let tuples = classes[i].clone().unwrap();
            if tuples.len() > 1 {
                let names: Vec<&str> = tuples.iter().map(|t| t.1.as_str()).collect();
                return Err(err(format!(
                    "ambiguous option: {} could match {}",
                    argv[i],
                    names.join(", ")
                )));
            }
            let (mut idx, mut opt, mut sep, mut explicit) = tuples.into_iter().next().unwrap();
            let mut actions: Vec<(Kind, String, &'static str, Option<String>)> = Vec::new();
            let stop;
            loop {
                let Some(k) = idx else {
                    extras.push(argv[i].clone());
                    stop = i + 1;
                    break;
                };
                let (_, kind, key) = OPTIONS[k];
                let nargs = if matches!(kind, Kind::Float | Kind::Int0) { 1 } else { 0 };
                if let Some(ex) = explicit.clone() {
                    if nargs == 0 && !opt[1..].starts_with('-') && !ex.is_empty() {
                        if sep.as_deref() == Some("=") || ex.starts_with('-') {
                            return Err(err(format!(
                                "argument {}: ignored explicit argument {}",
                                action_name(kind, &opt),
                                str_repr(&ex)
                            )));
                        }
                        actions.push((kind, opt.clone(), key, None));
                        let first = ex.chars().next().unwrap();
                        let next_opt = format!("-{first}");
                        if let Some(j) = find(&next_opt) {
                            idx = Some(j);
                            opt = next_opt;
                            let tail = &ex[first.len_utf8()..];
                            if tail.is_empty() {
                                sep = None;
                                explicit = None;
                            } else if let Some(t) = tail.strip_prefix('=') {
                                sep = Some("=".into());
                                explicit = Some(t.into());
                            } else {
                                sep = Some(String::new());
                                explicit = Some(tail.into());
                            }
                        } else {
                            extras.push(format!("-{ex}"));
                            stop = i + 1;
                            break;
                        }
                    } else if nargs == 1 {
                        actions.push((kind, opt.clone(), key, Some(ex)));
                        stop = i + 1;
                        break;
                    } else {
                        return Err(err(format!(
                            "argument {}: ignored explicit argument {}",
                            action_name(kind, &opt),
                            str_repr(&ex)
                        )));
                    }
                } else {
                    let start = i + 1;
                    if nargs == 1 {
                        if pattern.get(start) != Some(&'A') {
                            return Err(err(format!(
                                "argument {}: expected one argument",
                                action_name(kind, &opt)
                            )));
                        }
                        actions.push((kind, opt.clone(), key, Some(argv[start].clone())));
                        stop = start + 1;
                    } else {
                        actions.push((kind, opt.clone(), key, None));
                        stop = start;
                    }
                    break;
                }
            }
            for (kind, opt, key, arg) in actions {
                take(kind, &opt, key, arg.as_deref(), &mut values, &mut log)?;
            }
            i = stop;
        }
    }
    extras.extend(argv[i.min(argv.len())..].iter().cloned());
    if !extras.is_empty() {
        return Err(err(format!("unrecognized arguments: {}", extras.join(" "))));
    }
    let mut overrides = Obj::default();
    for key in KEY_ORDER {
        // the last occurrence wins (argparse stores each in turn)
        if let Some((_, v)) = values.iter().rev().find(|(k, _)| k == key) {
            overrides.insert(jstr(key), v.clone());
        }
    }
    Ok(Args { overrides, log })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Args, Exit> {
        parse(
            "wheelguard-daemon",
            &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    }

    fn error(args: &[&str]) -> String {
        match run(args) {
            Err(Exit::Error(e)) => e.lines().last().unwrap().to_string(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn errors() {
        assert_eq!(
            error(&["--l"]),
            "wheelguard-daemon: error: ambiguous option: --l could match --lock-ms, --log"
        );
        assert_eq!(
            error(&["--lock-ms"]),
            "wheelguard-daemon: error: argument --lock-ms: expected one argument"
        );
        assert_eq!(
            error(&["--lock-ms", "abc"]),
            "wheelguard-daemon: error: argument --lock-ms: invalid float value: 'abc'"
        );
        assert_eq!(
            error(&["--vendor", "zz"]),
            "wheelguard-daemon: error: argument --vendor: invalid <lambda> value: 'zz'"
        );
        assert_eq!(error(&["foo"]), "wheelguard-daemon: error: unrecognized arguments: foo");
        assert_eq!(
            error(&["--log=1"]),
            "wheelguard-daemon: error: argument --log: ignored explicit argument '1'"
        );
        assert_eq!(
            error(&["--bogus", "x"]),
            "wheelguard-daemon: error: unrecognized arguments: --bogus x"
        );
    }

    #[test]
    fn values() {
        let a = run(&["--lock-ms=-5", "--ven", "0x10", "--log", "--retry", "1_0"]).unwrap();
        assert!(a.log);
        assert_eq!(
            crate::json::dumps(&Value::Object(a.overrides)),
            "{\"lock_ms\":-5.0,\"vendor\":16,\"retry_s\":10.0}"
        );
        assert!(matches!(run(&["-hx"]), Err(Exit::Help(_))));
        assert_eq!(py_float(" 1e3 "), Some(1000.0));
        assert_eq!(py_float("1__0"), None);
        assert!(py_float("-NaN").unwrap().is_nan());
    }

    #[test]
    fn help_text() {
        assert!(help("wheelguard-daemon").starts_with(
            "usage: wheelguard-daemon [-h] [--lock-ms LOCK_MS] [--pre-ms PRE_MS]\n                         [--hold-ms HOLD_MS]"
        ));
    }
}
