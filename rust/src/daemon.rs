//! The daemon proper (daemon.py): find the mouse, grab it only while every button is up, run each report
//! through the filters and write the result to the virtual mouse, and keep answering the app meanwhile.
//!
//! The session loop is generic over the device, the virtual mouse and the "environment" (clock and
//! poll), so the replay harness runs exactly this code with a simulated clock and recorded events.

use crate::control::{Controller, POLL_S};
use crate::ev::*;
use crate::evdev::{InputDevice, UInput, UInputError};
use crate::filter::{Decision, Kind};
use crate::ipc::Server;
use crate::mice::{self, Probe};
use crate::pyfmt;
use crate::util::{self, log};
use crate::watchers::{DeviceWatcher, ScreenWatch};
use std::collections::BTreeSet;
use std::io;
use std::os::fd::RawFd;

pub const SESSION_LOG_S: f64 = 5.0;
pub const UI_NAME: &str = "wheelguard Endgame Gear";
pub const SETTLE_S: f64 = 0.25;
pub const SLOW_S: f64 = 0.25;
pub const READ_EVENTS: usize = 256;

pub struct Core {
    pub ctl: Controller,
    pub server: Server,
}

impl Core {
    /// Send what the controller published.
    pub fn flush(&mut self) {
        self.server.flush(&mut self.ctl);
    }
}

/// The daemon must stop now (SIGTERM / SIGINT, or the end of a replay).
#[derive(Debug)]
pub struct Stop;

/// The clock and the poll() round of the main loop.
pub trait Env {
    fn monotonic(&mut self) -> f64;
    /// One poll round over the IPC sockets plus `extra`; serves the clients, polls the config file and
    /// returns the readable fds among `extra`.
    fn service(&mut self, core: &mut Core, timeout: Option<f64>, extra: &[RawFd]) -> Result<Vec<RawFd>, Stop>;
}

/// The mouse's event node.
pub trait Dev {
    fn fd(&self) -> RawFd;
    fn name(&self) -> &str;
    fn path(&self) -> &str;
    fn ident(&self) -> (u16, u16);
    fn active_keys(&mut self) -> io::Result<Vec<u16>>;
    fn grab(&mut self) -> io::Result<()>;
    fn ungrab(&mut self) -> io::Result<()>;
    fn use_monotonic_clock(&mut self) -> bool;
    /// The events waiting right now (none: an empty list); an error when the mouse is gone.
    fn read_events(&mut self, out: &mut Vec<RawEvent>) -> io::Result<()>;
}

/// The virtual mouse.
pub trait Out {
    /// Every event of every frame, a SYN_REPORT after each frame.
    fn write_frames(&mut self, frames: &[Frame]) -> io::Result<()>;
    /// The same, one write per event (the last-resort path and the release on the way out).
    fn write_each(&mut self, frames: &[Frame]) -> io::Result<()>;
}

/// Why a session ended with an error.
#[derive(Debug)]
pub enum SessErr {
    Os(io::Error),
    UInput(UInputError),
}

impl From<io::Error> for SessErr {
    fn from(e: io::Error) -> SessErr {
        SessErr::Os(e)
    }
}

pub enum End {
    Err(SessErr),
    Stop,
}

impl From<Stop> for End {
    fn from(_: Stop) -> End {
        End::Stop
    }
}

impl From<io::Error> for End {
    fn from(e: io::Error) -> End {
        End::Err(SessErr::Os(e))
    }
}

/// Human-readable reason for a failed session (describe()).
pub fn describe(ex: &SessErr) -> String {
    match ex {
        SessErr::UInput(UInputError::Message(m)) => {
            if m.contains("cannot be opened for writing") {
                "permission denied: /dev/uinput".into()
            } else {
                m.clone()
            }
        }
        SessErr::UInput(UInputError::OpenFailed) => "could not open uinput device in write mode".into(),
        SessErr::UInput(UInputError::Os(e)) | SessErr::Os(e) => match e.raw_os_error() {
            Some(libc::EACCES) | Some(libc::EPERM) => "permission denied: /dev/uinput".into(),
            Some(libc::ENODEV) => "mouse disconnected".into(),
            _ => pyfmt::oserror_str(e, None),
        },
    }
}

pub struct TickLogger {
    pub enabled: bool,
}

impl TickLogger {
    pub fn log(&self, decisions: &[Decision]) {
        if !self.enabled {
            return;
        }
        for d in decisions {
            if !d.held && d.kind == Kind::Emit && d.reason != "confirmed by second reversal" {
                continue;
            }
            let gap = match d.gap_ms {
                None => "first".to_string(),
                Some(g) => format!("{g:.1}ms"),
            };
            let what = match d.kind {
                Kind::Emit => "RELEASE",
                Kind::Drop => "DROP",
                Kind::Hold => "HOLD",
                Kind::Pass => continue,
            };
            util::out_line(format!(
                "{:.3} {:<7} {:<4} gap={} ({})",
                d.t,
                what,
                if d.sign > 0 { "up" } else { "down" },
                gap,
                d.reason
            ));
        }
    }
}

/// Which keys/buttons a stream of EV_KEY events leaves pressed.
#[derive(Default)]
pub struct KeyState {
    pub down: BTreeSet<u16>,
}

impl KeyState {
    pub fn update(&mut self, frame: &[Event]) {
        for &(t, c, v) in frame {
            if t == EV_KEY {
                if v != 0 {
                    self.down.insert(c);
                } else {
                    self.down.remove(&c);
                }
            }
        }
    }
}

/// Turns raw events into frames, resynchronising the button state after SYN_DROPPED (see daemon.py's
/// FrameReader for the kernel details this follows).
#[derive(Default)]
pub struct FrameReader {
    state: KeyState,
    frame: Frame,
    skipping: bool,
    stale_keys: bool,
}

impl FrameReader {
    pub fn next_batch(&mut self) {
        self.stale_keys = false;
    }

    pub fn feed<K: FnMut() -> io::Result<Vec<u16>>>(
        &mut self,
        etype: u16,
        code: u16,
        value: i32,
        keys_now: &mut K,
    ) -> Option<Frame> {
        if etype == EV_SYN {
            if code == SYN_DROPPED {
                self.frame.clear();
                self.skipping = true;
            } else if code == SYN_REPORT {
                if self.skipping {
                    self.skipping = false;
                    self.frame.clear();
                    return self.resync(keys_now);
                }
                if self.frame.is_empty() {
                    return None;
                }
                let frame = std::mem::take(&mut self.frame);
                self.state.update(&frame);
                return Some(frame);
            }
            return None;
        }
        if self.skipping {
            return None;
        }
        if self.stale_keys && (etype == EV_KEY || (etype == EV_MSC && code == MSC_SCAN)) {
            return None;
        }
        self.frame.push((etype, code, value));
        None
    }

    fn resync<K: FnMut() -> io::Result<Vec<u16>>>(&mut self, keys_now: &mut K) -> Option<Frame> {
        let actual: BTreeSet<u16> = match keys_now() {
            Ok(k) => k.into_iter().collect(),
            Err(_) => return None,
        };
        self.stale_keys = true;
        let mut fix: Frame = self.state.down.difference(&actual).map(|&c| (EV_KEY, c, 0)).collect();
        fix.extend(actual.difference(&self.state.down).map(|&c| (EV_KEY, c, 1)));
        if fix.is_empty() {
            return None;
        }
        log("events dropped by the kernel; button state re-read from the mouse");
        self.state.update(&fix);
        Some(fix)
    }
}

// ------------------------------------------------------------------------------------ the real devices

impl Dev for InputDevice {
    fn fd(&self) -> RawFd {
        InputDevice::fd(self)
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn path(&self) -> &str {
        &self.path
    }
    fn ident(&self) -> (u16, u16) {
        (self.vendor, self.product)
    }
    fn active_keys(&mut self) -> io::Result<Vec<u16>> {
        InputDevice::active_keys(self)
    }
    fn grab(&mut self) -> io::Result<()> {
        InputDevice::grab(self)
    }
    fn ungrab(&mut self) -> io::Result<()> {
        InputDevice::ungrab(self)
    }
    fn use_monotonic_clock(&mut self) -> bool {
        InputDevice::use_monotonic_clock(self)
    }
    fn read_events(&mut self, out: &mut Vec<RawEvent>) -> io::Result<()> {
        let mut buf = [0u8; READ_EVENTS * EVENT_SIZE];
        let n = self.read_raw(&mut buf)?;
        out.extend(buf[..n].chunks_exact(EVENT_SIZE).map(RawEvent::decode));
        Ok(())
    }
}

/// Writes frames to the virtual mouse with one system call for all of them (FrameWriter); if the kernel
/// ever refuses that, it goes back to one write per event for good. Every event is always written.
pub struct FrameWriter {
    pub ui: UInput,
    batched: bool,
    buf: Vec<u8>,
}

impl FrameWriter {
    pub fn new(ui: UInput) -> FrameWriter {
        FrameWriter {
            ui,
            batched: true,
            buf: Vec::with_capacity(64 * EVENT_SIZE),
        }
    }
}

fn write_one(ui: &mut UInput, etype: u16, code: u16, value: i32) -> io::Result<()> {
    let mut b = Vec::with_capacity(EVENT_SIZE);
    pack_event(&mut b, etype, code, value);
    ui.write_raw(&b).map(|_| ())
}

impl Out for FrameWriter {
    fn write_frames(&mut self, frames: &[Frame]) -> io::Result<()> {
        if !self.batched {
            return self.write_each(frames);
        }
        self.buf.clear();
        for f in frames {
            for &(t, c, v) in f {
                pack_event(&mut self.buf, t, c, v);
            }
            pack_event(&mut self.buf, EV_SYN, SYN_REPORT, 0);
        }
        let mut done = match self.ui.write_raw(&self.buf) {
            Ok(n) => n,
            Err(e) if e.raw_os_error() == Some(libc::EINVAL) => {
                log(format!(
                    "writing whole frames to the virtual mouse failed ({}); writing event by event",
                    pyfmt::oserror_str(&e, None)
                ));
                self.batched = false;
                return self.write_each(frames);
            }
            Err(e) => return Err(e),
        };
        done -= done % EVENT_SIZE;
        while done < self.buf.len() {
            let end = done + EVENT_SIZE;
            let chunk = self.buf[done..end].to_vec();
            self.ui.write_raw(&chunk)?;
            done = end;
        }
        Ok(())
    }

    fn write_each(&mut self, frames: &[Frame]) -> io::Result<()> {
        for f in frames {
            for &(t, c, v) in f {
                write_one(&mut self.ui, t, c, v)?;
            }
            write_one(&mut self.ui, EV_SYN, SYN_REPORT, 0)?;
        }
        Ok(())
    }
}

// ------------------------------------------------------------------------------------ finding the mouse

/// Automatic's search order: the configured mouse, the supported mice, then the mice the user allowed.
fn wanted(vendor: u16, product: u16) -> Vec<(u16, u16)> {
    let mut ids = vec![(vendor, product)];
    for k in mice::known_ids() {
        if !ids.contains(&k) {
            ids.push(k);
        }
    }
    for k in mice::allowed_mice() {
        if !ids.contains(&k) {
            ids.push(k);
        }
    }
    ids
}

fn in_ids(ids: &[(u16, u16)], v: i64, p: i64) -> bool {
    ids.iter().any(|&(a, b)| a as i64 == v && b as i64 == p)
}

/// The wheel-bearing event node of the mouse to filter, or why there is none (discover()).
pub fn discover(vendor: u16, product: u16, selected: &str) -> (Option<InputDevice>, Option<String>) {
    let pinned = crate::config::parse_choice(selected);
    let ids = match pinned {
        Some(p) => vec![p],
        None => wanted(vendor, product),
    };
    let mut denied: Option<String> = None;
    let mut best: Option<((usize, u8), InputDevice)> = None;
    for path in mice::event_nodes() {
        let probe = mice::sysfs_probe(&path);
        match &probe {
            Probe::No => continue,
            Probe::Wheel(_, v, p) if !in_ids(&ids, *v, *p) => continue,
            _ => {}
        }
        let dev = match InputDevice::open(&path) {
            Ok(d) => d,
            Err(e) if matches!(e.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM)) => {
                if denied.is_none() {
                    let info = match probe {
                        Probe::Wheel(..) => probe,
                        _ => mice::sysfs_probe(&path),
                    };
                    if let Probe::Wheel(_, v, p) = info {
                        if in_ids(&ids, v, p) {
                            denied = Some(path.clone());
                        }
                    }
                }
                continue;
            }
            Err(_) => continue,
        };
        let ident = (dev.vendor, dev.product);
        let name = dev.name.clone();
        if ids.contains(&ident)
            && !mice::SKIP_NAMES.iter().any(|n| name.contains(n))
            && !name.starts_with(mice::UI_PREFIX)
            && dev.caps.has(EV_REL, REL_WHEEL)
            && !mice::keyboard_like(ident.0, ident.1, &dev.caps)
        {
            let rank = (
                ids.iter().position(|&i| i == ident).unwrap(),
                if dev.caps.has(EV_KEY, BTN_LEFT) { 0 } else { 1 },
            );
            if best.as_ref().is_none_or(|b| rank < b.0) {
                best = Some((rank, dev));
                continue;
            }
        }
        drop(dev);
    }
    if let Some((_, dev)) = best {
        return (Some(dev), None);
    }
    if let Some(d) = denied {
        return (None, Some(format!("permission denied: {d}")));
    }
    (
        None,
        Some(
            if pinned.is_some() {
                "selected mouse not found"
            } else {
                "mouse not found"
            }
            .into(),
        ),
    )
}

// ------------------------------------------------------------------------------------ waiting helpers

/// Wait `seconds` while still answering IPC clients; ends early SETTLE_S after an input device appears,
/// or at once when a client pauses or resumes.
pub fn idle<E: Env>(
    core: &mut Core,
    env: &mut E,
    seconds: f64,
    watcher: &mut Option<DeviceWatcher>,
) -> Result<(), Stop> {
    let mut end = env.monotonic() + seconds;
    let extra: Vec<RawFd> = watcher.as_ref().map(|w| vec![w.fd()]).unwrap_or_default();
    loop {
        let left = end - env.monotonic();
        if left <= 0.0 {
            break;
        }
        let readable = env.service(core, Some(left), &extra)?;
        if !readable.is_empty() {
            if let Some(w) = watcher.as_mut() {
                if w.drain() {
                    core.ctl.invalidate_mice();
                    end = end.min(env.monotonic() + SETTLE_S);
                }
            }
        }
        if core.ctl.wake {
            return Ok(());
        }
    }
    Ok(())
}

/// Read and forget every event queued for us so far (the desktop has had them already).
pub fn drain<D: Dev>(dev: &mut D) -> io::Result<()> {
    let mut evs = Vec::new();
    loop {
        evs.clear();
        dev.read_events(&mut evs)?;
        if evs.is_empty() {
            return Ok(());
        }
    }
}

/// Don't grab the mouse while a button (or key) is held. Ok(false): a client paused the daemon meanwhile.
pub fn wait_for_buttons_up<D: Dev, E: Env>(dev: &mut D, core: &mut Core, env: &mut E) -> Result<bool, End> {
    let mut logged = false;
    while !dev.active_keys()?.is_empty() {
        if core.ctl.paused {
            return Ok(false);
        }
        if !logged {
            log("waiting for the mouse buttons to be released before taking over the mouse");
            logged = true;
        }
        let fd = dev.fd();
        if !env.service(core, Some(POLL_S), &[fd])?.is_empty() {
            drain(dev)?;
        }
    }
    Ok(true)
}

/// Grab the mouse at a moment when no button is held, checking once more after the grab.
pub fn grab_when_buttons_up<D: Dev, E: Env>(dev: &mut D, core: &mut Core, env: &mut E) -> Result<bool, End> {
    loop {
        if !wait_for_buttons_up(dev, core, env)? {
            return Ok(false);
        }
        drain(dev)?;
        dev.grab()?;
        if dev.active_keys()?.is_empty() {
            return Ok(true);
        }
        log("a mouse button went down while taking over the mouse; waiting for its release");
        dev.ungrab()?;
    }
}

// ------------------------------------------------------------------------------------ the session

/// Grab dev and filter until it disappears or we are stopped. Ok(true): the mouse choice changed or the
/// daemon was paused (the caller looks again at once).
pub fn run_session<D: Dev, O: Out, E: Env>(
    mut dev: D,
    make_ui: impl FnOnce(&D) -> Result<O, SessErr>,
    core: &mut Core,
    env: &mut E,
    tick_log: &TickLogger,
    watcher: &mut Option<DeviceWatcher>,
    lockwatch: Option<&mut ScreenWatch>,
) -> Result<bool, End> {
    let mut ui = make_ui(&dev).map_err(End::Err)?; // virtual device first, only then grab
    let mut grabbed = false;
    let kernel_stamps = dev.use_monotonic_clock();
    let mut out = KeyState::default();
    let result = session_loop(
        &mut dev,
        &mut ui,
        &mut out,
        &mut grabbed,
        kernel_stamps,
        core,
        env,
        tick_log,
        watcher,
        lockwatch,
    );
    // Never leave a button pressed behind us.
    if !out.down.is_empty() {
        let frame: Frame = out.down.iter().map(|&c| (EV_KEY, c, 0)).collect();
        let _ = ui.write_each(&[frame]);
    }
    if grabbed {
        let _ = dev.ungrab();
    }
    drop(ui);
    drop(dev);
    core.flush();
    result
}

#[allow(clippy::too_many_arguments)]
fn session_loop<D: Dev, O: Out, E: Env>(
    dev: &mut D,
    ui: &mut O,
    out: &mut KeyState,
    grabbed: &mut bool,
    kernel_stamps: bool,
    core: &mut Core,
    env: &mut E,
    tick_log: &TickLogger,
    watcher: &mut Option<DeviceWatcher>,
    mut lockwatch: Option<&mut ScreenWatch>,
) -> Result<bool, End> {
    if !grab_when_buttons_up(dev, core, env)? {
        return Ok(true);
    }
    *grabbed = true;
    let ident = dev.ident();
    if let Some(pinned) = crate::config::parse_choice(&core.ctl.cfg.mouse) {
        if pinned != ident {
            log("mouse choice changed, switching");
            return Ok(true);
        }
    }
    {
        let c = &core.ctl.cfg;
        let cl = if c.clicklock {
            format!(
                "after {}s ({})",
                pyfmt::fmt_g(c.clicklock_ms.f() / 1000.0),
                c.clicklock_mode.as_str()
            )
        } else {
            "off".into()
        };
        log(format!(
            "filtering {} ({}), lock={}ms pre={}ms hold={}ms, click-lock {}",
            dev.name(),
            dev.path(),
            pyfmt::fmt_g(c.lock_ms.f()),
            pyfmt::fmt_g(c.pre_ms.f()),
            pyfmt::fmt_g(c.hold_ms.f()),
            cl
        ));
    }
    core.ctl.reset_filter();
    core.ctl.restart_requested = false;
    core.ctl
        .set_device(true, Some(dev.name().to_string()), None, Some(ident));
    core.flush();
    let mut reader = FrameReader::default();
    let dev_fd = dev.fd();
    let watch_fd = watcher.as_ref().map(|w| w.fd());
    let mut lock_fd: Option<RawFd> = None;
    let mut extra: Option<Vec<RawFd>> = None;
    let mut slow_at = 0.0;
    let mut events: Vec<RawEvent> = Vec::with_capacity(READ_EVENTS);
    let mut write_err: Option<io::Error> = None;
    loop {
        if core.ctl.paused {
            return Ok(true);
        }
        if core.ctl.restart_requested {
            core.ctl.restart_requested = false;
            log("mouse choice changed, switching");
            core.ctl.set_device(false, None, Some("switching mouse".into()), None);
            core.flush();
            return Ok(true);
        }
        let now = env.monotonic();
        if let Some(lw) = lockwatch.as_deref_mut() {
            if now >= slow_at {
                slow_at = now + SLOW_S;
                lw.start();
                if lw.fd() != lock_fd {
                    lock_fd = lw.fd();
                    extra = None;
                }
            }
        }
        if extra.is_none() {
            extra = Some([Some(dev_fd), watch_fd, lock_fd].into_iter().flatten().collect());
        }
        let timeout = core.ctl.next_deadline().map(|d| f64::max(d - now, 0.0));
        let readable = env.service(core, timeout, extra.as_ref().unwrap())?;
        let mut mouse = false;
        for fd in readable {
            if fd == dev_fd {
                mouse = true;
            } else if Some(fd) == watch_fd {
                if watcher.as_mut().is_some_and(|w| w.drain()) {
                    core.ctl.invalidate_mice();
                }
            } else if Some(fd) == lock_fd {
                if let Some(lw) = lockwatch.as_deref_mut() {
                    if lw.drain() {
                        core.ctl.stop_clicklock("the screen locked");
                        core.flush();
                    }
                    if lw.fd() != lock_fd {
                        lock_fd = lw.fd();
                        extra = None;
                    }
                }
            }
        }
        let mut write = |frames: &[Frame]| {
            if write_err.is_none() {
                if let Err(e) = ui.write_frames(frames) {
                    write_err = Some(e);
                }
            }
            for f in frames {
                out.update(f);
            }
        };
        if mouse {
            reader.next_batch();
            let read_at = env.monotonic();
            events.clear();
            dev.read_events(&mut events)?;
            for i in 0..events.len() {
                let ev = events[i];
                let mut keys_now = || dev.active_keys();
                if let Some(frame) = reader.feed(ev.etype, ev.code, ev.value, &mut keys_now) {
                    let t = if kernel_stamps {
                        ev.sec as f64 + ev.usec as f64 / 1000000.0
                    } else {
                        read_at
                    };
                    let decisions = core.ctl.handle_frame(frame, t, &mut write);
                    if !decisions.is_empty() {
                        tick_log.log(&decisions);
                    }
                    if !core.ctl.out.is_empty() {
                        core.flush();
                    }
                }
            }
        }
        let now = env.monotonic();
        let decisions = core.ctl.handle_flush(now, &mut write);
        if !decisions.is_empty() {
            tick_log.log(&decisions);
        }
        if !core.ctl.out.is_empty() {
            core.flush();
        }
        if let Some(e) = write_err.take() {
            return Err(End::Err(SessErr::Os(e)));
        }
    }
}

// ------------------------------------------------------------------------------------ the main loop

/// The daemon's main loop (main() after start-up). Returns when told to stop.
pub fn main_loop<E: Env>(
    core: &mut Core,
    env: &mut E,
    tick_log: &TickLogger,
    watcher: &mut Option<DeviceWatcher>,
    lockwatch: &mut ScreenWatch,
) -> Result<(), Stop> {
    let mut last_err: Option<String> = None;
    loop {
        core.ctl.wake = false;
        if core.ctl.paused {
            core.ctl.set_device(false, None, Some("paused".into()), None);
            core.flush();
            last_err = None;
            idle(core, env, POLL_S, watcher)?;
            continue;
        }
        lockwatch.drain();
        lockwatch.start();
        let (vendor, product) = (core.ctl.cfg.vendor, core.ctl.cfg.product);
        let selected = core.ctl.selected.clone();
        let (dev, err) = discover(vendor, product, &selected);
        match dev {
            None => {
                let err = err.unwrap();
                core.ctl.set_device(false, None, Some(err.clone()), None);
                core.flush();
                if Some(&err) != last_err.as_ref() {
                    log(format!("{err} ({vendor:04x}:{product:04x}), waiting"));
                    last_err = Some(err);
                }
            }
            Some(dev) => {
                let started = env.monotonic();
                let make_ui = |d: &InputDevice| {
                    UInput::from_device(d, UI_NAME)
                        .map(FrameWriter::new)
                        .map_err(SessErr::UInput)
                };
                match run_session(dev, make_ui, core, env, tick_log, watcher, Some(lockwatch)) {
                    Ok(again) => {
                        last_err = None;
                        if again {
                            continue;
                        }
                    }
                    Err(End::Stop) => return Err(Stop),
                    Err(End::Err(ex)) => {
                        let msg = describe(&ex);
                        if Some(&msg) != last_err.as_ref() || env.monotonic() - started >= SESSION_LOG_S {
                            log(format!("session ended: {msg}; retrying"));
                        }
                        core.ctl.set_device(false, None, Some(msg.clone()), None);
                        core.flush();
                        last_err = Some(msg);
                    }
                }
            }
        }
        let retry = core.ctl.retry_s();
        idle(core, env, retry, watcher)?;
    }
}
