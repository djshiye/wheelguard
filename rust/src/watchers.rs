//! The three things the daemon keeps an eye on besides the mouse: suspend (power.py), new input devices
//! (hotplug.py) and the screen locking (screenwatch.py).

use crate::util;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::process::{Child, Command, Stdio};

// ================================================================================ suspend

const JUMP_S: f64 = 3.0;
const STALL_S: f64 = 15.0;

/// Notices that the computer was suspended (CLOCK_BOOTTIME ran ahead of CLOCK_MONOTONIC) or that the
/// loop stalled for a long time.
pub trait Power {
    fn poll(&mut self) -> bool;
}

pub struct SuspendWatch {
    mono: Box<dyn Fn() -> f64>,
    boot: Box<dyn Fn() -> f64>,
    last_mono: f64,
    last_slept: f64,
}

impl SuspendWatch {
    pub fn new() -> SuspendWatch {
        SuspendWatch::with_clocks(Box::new(util::monotonic), Box::new(util::boottime))
    }

    /// With stand-in clocks (the replay harness).
    pub fn with_clocks(mono: Box<dyn Fn() -> f64>, boot: Box<dyn Fn() -> f64>) -> SuspendWatch {
        let m = mono();
        let slept = boot() - m;
        SuspendWatch {
            mono,
            boot,
            last_mono: m,
            last_slept: slept,
        }
    }
}

impl Default for SuspendWatch {
    fn default() -> Self {
        Self::new()
    }
}

impl Power for SuspendWatch {
    fn poll(&mut self) -> bool {
        let mono = (self.mono)();
        let slept = (self.boot)() - mono;
        let jumped = slept - self.last_slept > JUMP_S;
        let stalled = mono - self.last_mono > STALL_S;
        self.last_mono = mono;
        self.last_slept = slept;
        jumped || stalled
    }
}

// ================================================================================ hotplug

pub const INPUT_DIR: &str = "/dev/input";
const SYSFS_INPUT: &str = "/sys/class/input";
const IN_ATTRIB: u32 = 0x0000_0004;
const IN_CREATE: u32 = 0x0000_0100;
const IN_MOVED_TO: u32 = 0x0000_0080;

/// Wakes the daemon when something changes in /dev/input (inotify).
pub struct DeviceWatcher {
    file: File,
    path: String,
}

impl DeviceWatcher {
    /// A watcher on /dev/input, or None if inotify can't be used here.
    pub fn open() -> Option<DeviceWatcher> {
        Self::open_at(INPUT_DIR)
    }

    pub fn open_at(path: &str) -> Option<DeviceWatcher> {
        // SAFETY: inotify_init1 takes only flags and returns a new descriptor or -1.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            let e = io::Error::last_os_error();
            util::log(format!(
                "no instant device detection ([Errno {}] inotify_init1 failed); searching every few seconds instead",
                e.raw_os_error().unwrap_or(0)
            ));
            return None;
        }
        // SAFETY: fd is a fresh descriptor that nothing else owns; the File closes it exactly once.
        let file = unsafe { File::from_raw_fd(fd) };
        let c = std::ffi::CString::new(path).unwrap();
        // SAFETY: inotify_add_watch reads the NUL-terminated path for the duration of the call only.
        let wd = unsafe { libc::inotify_add_watch(fd, c.as_ptr(), IN_CREATE | IN_ATTRIB | IN_MOVED_TO) };
        if wd < 0 {
            let e = io::Error::last_os_error();
            util::log(format!(
                "no instant device detection ([Errno {}] cannot watch {path}); searching every few seconds instead",
                e.raw_os_error().unwrap_or(0)
            ));
            return None;
        }
        Some(DeviceWatcher {
            file,
            path: path.to_string(),
        })
    }

    pub fn fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }

    /// Read pending notifications; true if any concerns an event node that is still there and is not
    /// Wheelguard's own virtual mouse.
    pub fn drain(&mut self) -> bool {
        let mut names: Vec<Vec<u8>> = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match self.file.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    for name in event_names(&buf[..n]) {
                        if !names.contains(&name) {
                            names.push(name);
                        }
                    }
                }
            }
        }
        names.iter().any(|n| !is_own_or_gone(&self.path, n))
    }
}

/// The event* node names in raw inotify records.
pub fn event_names(data: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut off = 0;
    while off + 16 <= data.len() {
        let len = u32::from_ne_bytes(data[off + 12..off + 16].try_into().unwrap()) as usize;
        off += 16;
        let end = (off + len).min(data.len());
        let raw = &data[off..end];
        let name = raw.split(|&b| b == 0).next().unwrap_or(&[]);
        off += len;
        if name.starts_with(b"event") {
            out.push(name.to_vec());
        }
    }
    out
}

fn is_own_or_gone(path: &str, name: &[u8]) -> bool {
    let n = String::from_utf8_lossy(name);
    if std::fs::metadata(format!("{path}/{n}")).is_err() {
        return true;
    }
    match File::open(format!("{SYSFS_INPUT}/{n}/device/name")) {
        Ok(f) => {
            let mut buf = Vec::new();
            let _ = f.take(1024).read_to_end(&mut buf);
            let text = String::from_utf8_lossy(&buf);
            text.chars()
                .take(256)
                .collect::<String>()
                .starts_with(crate::mice::UI_PREFIX)
        }
        Err(_) => false,
    }
}

// ================================================================================ screen lock

const RETRY_S: f64 = 30.0;
const RETRY_MAX_S: f64 = 1800.0;
const SETTLED_S: f64 = 60.0;
const MAX_PENDING: usize = 64 * 1024;
const COMMAND: [&str; 7] = [
    "gdbus",
    "monitor",
    "--session",
    "--dest",
    "org.gnome.ScreenSaver",
    "--object-path",
    "/org/gnome/ScreenSaver",
];

/// Watches org.gnome.ScreenSaver through `gdbus monitor`, so a running Click-Lock ends when the screen
/// locks even while the app isn't running.
pub struct ScreenWatch {
    proc_: Option<Child>,
    buf: Vec<u8>,
    retry_at: f64,
    delay: f64,
    started: f64,
    clock: fn() -> f64,
    command: Vec<String>,
}

impl ScreenWatch {
    pub fn new() -> ScreenWatch {
        Self::with(COMMAND.iter().map(|s| s.to_string()).collect(), util::monotonic)
    }

    pub fn with(command: Vec<String>, clock: fn() -> f64) -> ScreenWatch {
        let mut w = ScreenWatch {
            proc_: None,
            buf: Vec::new(),
            retry_at: 0.0,
            delay: RETRY_S,
            started: 0.0,
            clock,
            command,
        };
        w.start();
        w
    }

    /// Start the watcher unless it runs or was tried too recently. Never fails.
    pub fn start(&mut self) {
        if self.proc_.is_some() || (self.clock)() < self.retry_at {
            return;
        }
        self.started = (self.clock)();
        self.retry_at = self.started + self.delay;
        let spawned = Command::new(&self.command[0])
            .args(&self.command[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("LC_ALL", "C")
            .spawn();
        match spawned {
            Ok(child) => {
                if let Some(out) = child.stdout.as_ref() {
                    set_nonblocking(out.as_raw_fd());
                }
                self.proc_ = Some(child);
                self.buf.clear();
            }
            Err(e) => {
                util::log(format!(
                    "not watching the screen lock ({})",
                    crate::pyfmt::oserror_strerror(&e)
                ));
                self.retry_at = f64::INFINITY;
            }
        }
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.proc_
            .as_ref()
            .and_then(|p| p.stdout.as_ref())
            .map(|o| o.as_raw_fd())
    }

    /// Read what the watcher said; true if the screen locked.
    pub fn drain(&mut self) -> bool {
        let mut locked = false;
        let mut ended = false;
        {
            let Some(out) = self.proc_.as_mut().and_then(|p| p.stdout.as_mut()) else {
                return false;
            };
            let mut chunk = [0u8; 4096];
            loop {
                match out.read(&mut chunk) {
                    Ok(0) => {
                        ended = true;
                        break;
                    }
                    Ok(n) => {
                        self.buf.extend_from_slice(&chunk[..n]);
                        let mut parts: Vec<Vec<u8>> = self.buf.split(|&b| b == b'\n').map(|p| p.to_vec()).collect();
                        self.buf = parts.pop().unwrap_or_default();
                        locked = locked || parts.iter().any(|l| is_locked_line(l));
                        if self.buf.len() > MAX_PENDING {
                            self.buf.clear();
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        ended = true;
                        break;
                    }
                }
            }
        }
        if ended {
            self.ended();
        }
        locked
    }

    fn ended(&mut self) {
        let worked = (self.clock)() - self.started >= SETTLED_S;
        self.delay = if worked {
            RETRY_S
        } else {
            RETRY_MAX_S.min(self.delay * 2.0)
        };
        self.retry_at = (self.clock)() + self.delay;
        self.close();
    }

    pub fn close(&mut self) {
        let Some(mut child) = self.proc_.take() else { return };
        drop(child.stdout.take());
        // terminate, wait up to a second, then kill (Popen.terminate / wait(timeout=1) / kill)
        // SAFETY: kill() only sends a signal to our own child's pid, which we have not reaped yet.
        unsafe {
            libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
        }
        let deadline = util::monotonic() + 1.0;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if util::monotonic() < deadline => std::thread::sleep(std::time::Duration::from_millis(5)),
                _ => break,
            }
        }
        let _ = child.kill();
        let deadline = util::monotonic() + 1.0;
        while util::monotonic() < deadline {
            if let Ok(Some(_)) | Err(_) = child.try_wait() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

impl Default for ScreenWatch {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ScreenWatch {
    fn drop(&mut self) {
        self.close();
    }
}

fn is_locked_line(line: &[u8]) -> bool {
    const A: &[u8] = b"org.gnome.ScreenSaver.ActiveChanged (true)";
    const B: &[u8] = b"org.gnome.ScreenSaver.ActiveChanged (true,)";
    line.windows(A.len()).any(|w| w == A) || line.windows(B.len()).any(|w| w == B)
}

fn set_nonblocking(fd: RawFd) {
    // SAFETY: fcntl F_GETFL/F_SETFL on a descriptor we own; no memory is passed.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_lines() {
        assert!(is_locked_line(
            b"/org/gnome/ScreenSaver: org.gnome.ScreenSaver.ActiveChanged (true,)"
        ));
        assert!(!is_locked_line(
            b"/org/gnome/ScreenSaver: org.gnome.ScreenSaver.ActiveChanged (false,)"
        ));
    }

    #[test]
    fn names() {
        let mut rec = Vec::new();
        for name in [&b"event5"[..], b"js0"] {
            rec.extend_from_slice(&1i32.to_ne_bytes());
            rec.extend_from_slice(&IN_CREATE.to_ne_bytes());
            rec.extend_from_slice(&0u32.to_ne_bytes());
            rec.extend_from_slice(&16u32.to_ne_bytes());
            let mut n = name.to_vec();
            n.resize(16, 0);
            rec.extend_from_slice(&n);
        }
        assert_eq!(event_names(&rec), vec![b"event5".to_vec()]);
    }
}
