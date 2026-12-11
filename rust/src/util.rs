//! Small shared pieces: clocks, logging, paths as Python spells them, atomic file writes.

use crate::pyfmt;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

// ------------------------------------------------------------------------------------------ clocks

fn clock_secs(clock: libc::clockid_t) -> f64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: clock_gettime only writes the timespec we pass, which lives on this stack frame; the
    // clocks used here (MONOTONIC, BOOTTIME, REALTIME) always exist on Linux.
    let rc = unsafe { libc::clock_gettime(clock, &mut ts) };
    assert_eq!(rc, 0, "clock_gettime failed");
    // CPython's _PyTime_AsSecondsDouble: whole seconds are converted exactly, the rest via the
    // nanosecond count, so every time value is the same float as Python's.
    let ns = ts.tv_sec as i64 * 1_000_000_000 + ts.tv_nsec as i64;
    if ns % 1_000_000_000 == 0 {
        (ns / 1_000_000_000) as f64
    } else {
        ns as f64 / 1e9
    }
}

/// `time.monotonic()`: the clock the mouse's events are stamped with (see use_monotonic_clock).
pub fn monotonic() -> f64 {
    clock_secs(libc::CLOCK_MONOTONIC)
}

/// `time.clock_gettime(time.CLOCK_BOOTTIME)`: keeps counting while the computer sleeps.
pub fn boottime() -> f64 {
    clock_secs(libc::CLOCK_BOOTTIME)
}

/// `time.time()`: the calendar clock (only for the "since" of the counters and the history's dates).
pub fn wall() -> f64 {
    clock_secs(libc::CLOCK_REALTIME)
}

// ------------------------------------------------------------------------------------------ logging

/// Where log lines and the `--log` tick lines go: stderr / stdout, or, for the replay harness, a list.
static CAPTURE: Mutex<Option<Vec<String>>> = Mutex::new(None);

/// The daemon's log (Python's logging with format "%(message)s" on stderr).
pub fn log(msg: impl AsRef<str>) {
    let msg = msg.as_ref();
    if let Ok(mut cap) = CAPTURE.lock() {
        if let Some(lines) = cap.as_mut() {
            lines.push(format!("log: {msg}"));
            return;
        }
    }
    let mut line = String::with_capacity(msg.len() + 1);
    line.push_str(msg);
    line.push('\n');
    let _ = io::stderr().lock().write_all(line.as_bytes());
}

/// A `print(..., flush=True)` line on stdout (the `--log` option).
pub fn out_line(msg: impl AsRef<str>) {
    let msg = msg.as_ref();
    if let Ok(mut cap) = CAPTURE.lock() {
        if let Some(lines) = cap.as_mut() {
            lines.push(format!("out: {msg}"));
            return;
        }
    }
    let mut out = io::stdout().lock();
    let _ = out.write_all(msg.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

/// Collect log and stdout lines instead of printing them (the replay harness).
pub fn capture_start() {
    *CAPTURE.lock().unwrap() = Some(Vec::new());
}

pub fn capture_take() -> Vec<String> {
    CAPTURE.lock().unwrap().as_mut().map(std::mem::take).unwrap_or_default()
}

// ------------------------------------------------------------------------------------------ paths

fn env(name: &str) -> Option<String> {
    std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())
}

/// `str(pathlib.Path(p))`: duplicate slashes and "." parts dropped, a trailing slash removed.
pub fn pathlib_str(p: &str) -> String {
    let root = if p.starts_with("//") && !p.starts_with("///") {
        "//"
    } else if p.starts_with('/') {
        "/"
    } else {
        ""
    };
    let parts: Vec<&str> = p.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    let joined = parts.join("/");
    if root.is_empty() && joined.is_empty() {
        ".".into()
    } else {
        format!("{root}{joined}")
    }
}

/// `Path.home()` (os.path.expanduser("~")).
pub fn home() -> String {
    match env("HOME") {
        Some(h) => {
            let h = h.trim_end_matches('/');
            if h.is_empty() {
                "/".into()
            } else {
                h.to_string()
            }
        }
        None => {
            let uid = getuid().to_string();
            if let Ok(passwd) = std::fs::read_to_string("/etc/passwd") {
                for line in passwd.lines() {
                    let f: Vec<&str> = line.split(':').collect();
                    if f.len() >= 6 && f[2] == uid {
                        let h = f[5].trim_end_matches('/');
                        return if h.is_empty() { "/".into() } else { h.to_string() };
                    }
                }
            }
            "~".into()
        }
    }
}

fn join(a: &str, b: &str) -> String {
    if a.is_empty() || a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    }
}

/// config.CONFIG_PATH: Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "wheelguard" / "config.json"
pub fn config_path() -> String {
    let base = env("XDG_CONFIG_HOME").unwrap_or_else(|| join(&home(), ".config"));
    pathlib_str(&join(&join(&base, "wheelguard"), "config.json"))
}

/// history.HISTORY_PATH: Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local" / "share") / ...
pub fn history_path() -> String {
    let base = match env("XDG_DATA_HOME") {
        Some(v) if !v.is_empty() => v,
        _ => join(&join(&home(), ".local"), "share"),
    };
    pathlib_str(&join(&join(&base, "wheelguard"), "history.json"))
}

/// ipc.socket_path(): $XDG_RUNTIME_DIR (or /run/user/UID) joined with the socket name.
pub fn socket_path() -> String {
    let runtime = match env("XDG_RUNTIME_DIR") {
        Some(v) if !v.is_empty() => v,
        _ => format!("/run/user/{}", getuid()),
    };
    join(&runtime, "wheelguard.sock")
}

pub fn getuid() -> u32 {
    // SAFETY: getuid has no arguments, cannot fail and touches no memory of ours.
    unsafe { libc::getuid() }
}

// ------------------------------------------------------------------------------------------ files

/// Why an atomic write failed, with the file name(s) Python's OSError would show.
#[derive(Debug)]
pub struct WriteError {
    pub err: io::Error,
    pub filename: Option<String>,
    pub filename2: Option<String>,
}

impl WriteError {
    /// `str(ex)` of Python's OSError.
    pub fn to_python(&self) -> String {
        match (self.err.raw_os_error(), &self.filename, &self.filename2) {
            (Some(n), Some(a), Some(b)) => {
                format!(
                    "[Errno {n}] {}: {} -> {}",
                    pyfmt::strerror(n),
                    pyfmt::str_repr(a),
                    pyfmt::str_repr(b)
                )
            }
            _ => pyfmt::oserror_str(&self.err, self.filename.as_deref()),
        }
    }
    /// `ex.strerror or ex`.
    pub fn strerror(&self) -> String {
        match self.err.raw_os_error() {
            Some(n) => pyfmt::strerror(n),
            None => self.to_python(),
        }
    }
}

impl From<WriteError> for io::Error {
    fn from(w: WriteError) -> io::Error {
        w.err
    }
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn tmp_name(prefix: &str) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
    let mut x = (wall() * 1e9) as u64
        ^ ((std::process::id() as u64) << 32)
        ^ TMP_COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(0x9e3779b97f4a7c15);
    let mut s = String::from(prefix);
    for _ in 0..8 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.push(CHARS[(x % CHARS.len() as u64) as usize] as char);
    }
    s.push_str(".tmp");
    s
}

/// Write `data` to `path` atomically, like config.save / History.save: parent folders created, a temp
/// file (mode 0600, then 0644) in the same folder, optionally flushed to disk, then renamed over `path`.
pub fn atomic_write(path: &Path, data: &[u8], fsync: bool) -> Result<(), WriteError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let pstr = parent.to_string_lossy().into_owned();
    if let Err(err) = std::fs::create_dir_all(parent) {
        return Err(WriteError {
            err,
            filename: Some(pstr),
            filename2: None,
        });
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut attempt = 0;
    let (mut file, tmp) = loop {
        let tmp = parent.join(tmp_name(&format!("{name}.")));
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
        {
            Ok(f) => break (f, tmp),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && attempt < 100 => attempt += 1,
            Err(err) => {
                return Err(WriteError {
                    err,
                    filename: Some(tmp.to_string_lossy().into_owned()),
                    filename2: None,
                })
            }
        }
    };
    let tstr = tmp.to_string_lossy().into_owned();
    let result = (|| -> Result<(), WriteError> {
        let fail = |err: io::Error| WriteError {
            err,
            filename: None,
            filename2: None,
        };
        file.write_all(data).map_err(fail)?;
        if fsync {
            file.sync_all().map_err(fail)?;
        }
        drop(file);
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)).map_err(|err| WriteError {
            err,
            filename: Some(tstr.clone()),
            filename2: None,
        })?;
        std::fs::rename(&tmp, path).map_err(|err| WriteError {
            err,
            filename: Some(tstr.clone()),
            filename2: Some(path.to_string_lossy().into_owned()),
        })?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pathlib() {
        assert_eq!(
            pathlib_str("/home/u//.config/./wheelguard/config.json"),
            "/home/u/.config/wheelguard/config.json"
        );
        assert_eq!(pathlib_str("wheelguard/config.json"), "wheelguard/config.json");
        assert_eq!(pathlib_str("//x/y/"), "//x/y");
        assert_eq!(pathlib_str("///x"), "/x");
    }
}
