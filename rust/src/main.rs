//! `wheelguard-daemon`: start-up and shutdown (daemon.py's main()), the real poll() loop and signals.

use std::io::Write;
use std::os::fd::RawFd;
use std::os::unix::process::CommandExt;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use wheelguard_daemon::cli::{self, Exit};
use wheelguard_daemon::control::{Controller, ControllerParts, POLL_S};
use wheelguard_daemon::daemon::{self, Core, Env, Stop, TickLogger};
use wheelguard_daemon::history::History;
use wheelguard_daemon::ipc::{Server, StartError};
use wheelguard_daemon::mice;
use wheelguard_daemon::util;
use wheelguard_daemon::watchers::{DeviceWatcher, ScreenWatch, SuspendWatch};

/// The rollback switch: with WHEELGUARD_DAEMON=python the previous (Python) daemon runs instead.
const PYTHON_DAEMON: &str = match option_env!("WHEELGUARD_PYTHON_DAEMON") {
    Some(p) => p,
    None => "/usr/libexec/wheelguard-daemon-python",
};

const PROG: &str = "wheelguard-daemon";

// ------------------------------------------------------------------------------------------ signals

static STOP: AtomicBool = AtomicBool::new(false);
static WAKE_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(_sig: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
    let fd = WAKE_FD.load(Ordering::SeqCst);
    if fd >= 0 {
        let b = 1u8;
        // SAFETY: write() is async-signal-safe; one byte from a stack variable into our own non-blocking
        // pipe (a full pipe already wakes poll(), so a failed write loses nothing).
        unsafe { libc::write(fd, (&b as *const u8).cast(), 1) };
    }
}

/// SIGTERM and SIGINT end the daemon cleanly (Python: SystemExit / KeyboardInterrupt). The handler only
/// sets a flag and writes to a pipe that the poll loop watches, so no signal is ever missed or acted on
/// half-way through a mouse report.
fn install_signals() -> std::io::Result<RawFd> {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: pipe2 writes two fds into the array we own.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    WAKE_FD.store(fds[1], Ordering::SeqCst);
    for sig in [libc::SIGTERM, libc::SIGINT] {
        // SAFETY: a zeroed sigaction is a valid "no flags, empty mask" value; the handler above is an
        // extern "C" fn that only touches atomics and calls write().
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_signal as *const () as libc::sighandler_t;
            libc::sigemptyset(&mut sa.sa_mask);
            if libc::sigaction(sig, &sa, std::ptr::null_mut()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(fds[0])
}

// ------------------------------------------------------------------------------------------ poll loop

/// Python's select() timeout: seconds to whole nanoseconds rounding up, then to microseconds rounding up.
fn timeout_ns(seconds: f64) -> i64 {
    let ns = (seconds * 1e9).ceil();
    let ns = if ns > i64::MAX as f64 / 2.0 {
        i64::MAX / 2
    } else {
        ns as i64
    };
    (ns + 999) / 1000 * 1000
}

struct RealEnv {
    sig_fd: RawFd,
    pollfds: Vec<libc::pollfd>,
    server_fds: Vec<RawFd>,
}

impl Env for RealEnv {
    fn monotonic(&mut self) -> f64 {
        util::monotonic()
    }

    /// daemon.py's service(): one select() round over `extra` plus the IPC sockets.
    fn service(&mut self, core: &mut Core, timeout: Option<f64>, extra: &[RawFd]) -> Result<Vec<RawFd>, Stop> {
        if STOP.load(Ordering::SeqCst) {
            return Err(Stop);
        }
        let timeout = match timeout {
            None => POLL_S,
            Some(t) => t.min(POLL_S),
        };
        self.server_fds.clear();
        core.server.fds(&mut self.server_fds);
        self.pollfds.clear();
        for &fd in extra
            .iter()
            .chain(self.server_fds.iter())
            .chain(std::iter::once(&self.sig_fd))
        {
            self.pollfds.push(libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
        }
        let deadline = util::monotonic() + timeout;
        let mut left_ns = timeout_ns(timeout);
        loop {
            let ts = libc::timespec {
                tv_sec: (left_ns / 1_000_000_000) as libc::time_t,
                tv_nsec: (left_ns % 1_000_000_000) as _,
            };
            // SAFETY: ppoll reads/writes exactly pollfds.len() entries of our own Vec and reads the
            // timespec on this stack frame; a null sigmask leaves the signal mask alone.
            let n = unsafe {
                libc::ppoll(
                    self.pollfds.as_mut_ptr(),
                    self.pollfds.len() as libc::nfds_t,
                    &ts,
                    std::ptr::null(),
                )
            };
            if n >= 0 {
                break;
            }
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EINTR) {
                util::log(format!("poll failed: {e}"));
                break;
            }
            if STOP.load(Ordering::SeqCst) {
                return Err(Stop);
            }
            left_ns = timeout_ns((deadline - util::monotonic()).max(0.0));
        }
        if STOP.load(Ordering::SeqCst) {
            return Err(Stop);
        }
        // select() counts hang-ups and errors as readable
        let ready = |p: &libc::pollfd| p.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0;
        let n_extra = extra.len();
        let mine: Vec<RawFd> = self.pollfds[..n_extra]
            .iter()
            .filter(|p| ready(p))
            .map(|p| p.fd)
            .collect();
        let theirs: Vec<RawFd> = self.pollfds[n_extra..self.pollfds.len() - 1]
            .iter()
            .filter(|p| ready(p))
            .map(|p| p.fd)
            .collect();
        if !theirs.is_empty() {
            core.server.service(&mut core.ctl, &theirs);
        }
        core.ctl.poll_config();
        core.flush();
        Ok(mine)
    }
}

// ------------------------------------------------------------------------------------------ start-up

/// WHEELGUARD_DAEMON=python: hand over to the Python daemon (kept for one release, for rollback).
/// WHEELGUARD_DAEMON_PYTHON names it where it is installed elsewhere (default: PYTHON_DAEMON).
fn maybe_run_python() {
    if std::env::var_os("WHEELGUARD_DAEMON").is_some_and(|v| v == "python") {
        let path = std::env::var_os("WHEELGUARD_DAEMON_PYTHON").unwrap_or_else(|| PYTHON_DAEMON.into());
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        let err = std::process::Command::new(&path).args(&args).exec();
        util::log(format!(
            "wheelguard: cannot start the Python daemon {}: {err}; using this one",
            path.to_string_lossy()
        ));
    }
}

fn save_history(core_or_ctl: &mut Controller) {
    if let Some(h) = core_or_ctl.history.as_mut() {
        h.save(true);
    }
}

fn main() {
    maybe_run_python();
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let args = match cli::parse(PROG, &argv) {
        Ok(a) => a,
        Err(Exit::Help(text)) => {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(text.as_bytes());
            let _ = out.flush();
            std::process::exit(0);
        }
        Err(Exit::Error(text)) => {
            let _ = std::io::stderr().lock().write_all(text.as_bytes());
            std::process::exit(2);
        }
    };
    let history_path = util::history_path();
    let parts = ControllerParts {
        overrides: args.overrides,
        config_path: util::config_path(),
        clock: Rc::new(util::monotonic),
        wall: Rc::new(util::wall),
        power: Box::new(SuspendWatch::new()),
        mouse_lister: Some(mice::list_mice),
        history: Some(Box::new(move || History::new(&history_path, Box::new(util::wall)))),
    };
    let mut ctl = match Controller::new(parts) {
        Ok(c) => c,
        Err(msg) => {
            let _ = std::io::stderr()
                .lock()
                .write_all(cli::error_text(PROG, &msg).as_bytes());
            std::process::exit(2);
        }
    };
    let sig_fd = match install_signals() {
        Ok(fd) => fd,
        Err(e) => {
            eprintln!("wheelguard: cannot set up signal handling: {e}");
            std::process::exit(1);
        }
    };
    let mut server = Server::new(util::socket_path(), util::monotonic);
    if let Err(e) = server.start() {
        let msg = match e {
            StartError::AlreadyRunning(m) => format!("wheelguard: {m}"),
            StartError::Os(m) => format!("wheelguard: cannot create socket {}: {m}", server.path),
        };
        let _ = std::io::stderr().lock().write_all(format!("{msg}\n").as_bytes());
        save_history(&mut ctl); // Python's atexit hook runs on sys.exit() too
        std::process::exit(1);
    }
    let tick_log = TickLogger { enabled: args.log };
    let mut watcher = DeviceWatcher::open();
    let mut lockwatch = ScreenWatch::new();
    let mut core = Core { ctl, server };
    let mut env = RealEnv {
        sig_fd,
        pollfds: Vec::with_capacity(8),
        server_fds: Vec::with_capacity(8),
    };
    let _ = daemon::main_loop(&mut core, &mut env, &tick_log, &mut watcher, &mut lockwatch);
    drop(watcher);
    lockwatch.close();
    core.server.close(&mut core.ctl);
    save_history(&mut core.ctl);
}
