//! wg-replay: run the daemon's real session loop (daemon::run_session, the controller, the IPC server)
//! on a recorded scenario with a simulated clock, and print everything it did as JSON.
//!
//! tests/replay.py does the same with the Python daemon; tests/test_rust_parity.py compares the two.
//! Usage: wg-replay SCENARIO.json [WORKDIR]   (WORKDIR holds config.json and history.json)
//! Test tool only: it is not installed and touches no device.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::RawFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use wheelguard_daemon::control::{Controller, ControllerParts, POLL_S};
use wheelguard_daemon::daemon::{self, Core, Dev, End, Env, Out, Stop, TickLogger};
use wheelguard_daemon::ev::{Frame, RawEvent, EV_KEY};
use wheelguard_daemon::history::History;
use wheelguard_daemon::ipc::Server;
use wheelguard_daemon::json::{self, jstr, Obj, Value};
use wheelguard_daemon::util;
use wheelguard_daemon::watchers::SuspendWatch;

const DEV_FD: RawFd = 1000;
const WALL: f64 = 1_797_000_000.5;

fn get<'a>(o: &'a Obj, k: &str) -> Option<&'a Value> {
    o.get(k).filter(|v| !matches!(v, Value::Null))
}

fn num(v: &Value) -> f64 {
    match v {
        Value::Int(i) => *i as f64,
        Value::Float(f) => *f,
        _ => panic!("number expected"),
    }
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Int(i) => *i,
        _ => panic!("integer expected"),
    }
}

fn arr(v: &Value) -> &Vec<Value> {
    match v {
        Value::Array(a) => a,
        _ => panic!("array expected"),
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::Str(s) => json::jstr_to_string(s),
        _ => panic!("string expected"),
    }
}

enum Step {
    Events(Vec<RawEvent>, Vec<(u16, i32)>),
    Keys(Vec<u16>),
    Line(usize, String),
    Close(usize),
    Gone,
}

/// Everything the simulation shares between the clock, the device, the virtual mouse and the clients.
struct Sim {
    now: f64,
    end: f64,
    steps: VecDeque<(f64, Step)>,
    queue: VecDeque<Vec<RawEvent>>,
    keys: Vec<u16>,
    gone: bool,
    suspends: Vec<(f64, f64)>,
    trace: Vec<Value>,
    clients: Vec<Option<UnixStream>>,
    received: Vec<Vec<u8>>,
}

type Shared = Rc<RefCell<Sim>>;

impl Sim {
    fn drain_logs(&mut self) {
        for line in util::capture_take() {
            let (kind, msg) = line.split_at(3);
            self.trace.push(Value::Array(vec![json::s(kind), json::s(&msg[2..])]));
        }
    }

    fn push(&mut self, v: Vec<Value>) {
        self.drain_logs();
        self.trace.push(Value::Array(v));
    }

    fn set_key(&mut self, code: u16, value: i32) {
        if value != 0 {
            if !self.keys.contains(&code) {
                self.keys.push(code);
            }
        } else {
            self.keys.retain(|&c| c != code);
        }
    }

    fn receive(&mut self) {
        let mut buf = [0u8; 65536];
        for (i, c) in self.clients.iter_mut().enumerate() {
            let Some(sock) = c else { continue };
            loop {
                match sock.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => self.received[i].extend_from_slice(&buf[..n]),
                    Err(_) => break,
                }
            }
        }
    }
}

struct SimEnv {
    sim: Shared,
}

fn readable_now(fds: &[RawFd]) -> Vec<RawFd> {
    let mut p: Vec<libc::pollfd> = fds
        .iter()
        .map(|&fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    // SAFETY: poll() reads/writes exactly p.len() entries of our own Vec; timeout 0 never blocks.
    unsafe { libc::poll(p.as_mut_ptr(), p.len() as libc::nfds_t, 0) };
    p.iter()
        .filter(|x| x.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0)
        .map(|x| x.fd)
        .collect()
}

impl Env for SimEnv {
    fn monotonic(&mut self) -> f64 {
        self.sim.borrow().now
    }

    fn service(&mut self, core: &mut Core, timeout: Option<f64>, extra: &[RawFd]) -> Result<Vec<RawFd>, Stop> {
        let t = timeout.map_or(POLL_S, |t| t.min(POLL_S));
        {
            let mut sim = self.sim.borrow_mut();
            if sim.now >= sim.end {
                return Err(Stop);
            }
            let due = sim.steps.front().map(|s| s.0).unwrap_or(f64::INFINITY);
            if due <= sim.now + t {
                sim.now = sim.now.max(due);
                let (_, step) = sim.steps.pop_front().unwrap();
                match step {
                    Step::Events(evs, lost) => {
                        for &(code, value) in &lost {
                            sim.set_key(code, value);
                        }
                        for e in &evs {
                            if e.etype == EV_KEY {
                                sim.set_key(e.code, e.value);
                            }
                        }
                        if !evs.is_empty() {
                            sim.queue.push_back(evs);
                        }
                    }
                    Step::Keys(k) => sim.keys = k,
                    Step::Gone => sim.gone = true,
                    Step::Line(c, line) => {
                        while sim.clients.len() <= c {
                            sim.clients.push(None);
                            sim.received.push(Vec::new());
                        }
                        if sim.clients[c].is_none() {
                            let (a, b) = UnixStream::pair().unwrap();
                            a.set_nonblocking(true).unwrap();
                            sim.clients[c] = Some(a);
                            drop(sim);
                            core.server.add_client(&mut core.ctl, b);
                            core.flush();
                            sim = self.sim.borrow_mut();
                        }
                        let mut data = line.into_bytes();
                        data.push(b'\n');
                        sim.clients[c].as_mut().unwrap().write_all(&data).unwrap();
                    }
                    Step::Close(c) => {
                        sim.receive();
                        if let Some(s) = sim.clients.get_mut(c) {
                            *s = None;
                        }
                    }
                }
            } else {
                // a real select() with timeout 0 still lets a moment pass: so does this, at least 1 us
                sim.now = (sim.now + if t > 0.0 { t } else { 1e-6 }).min(due);
            }
        }
        let mut fds = Vec::new();
        core.server.fds(&mut fds);
        let ready = readable_now(&fds);
        if !ready.is_empty() {
            core.server.service(&mut core.ctl, &ready);
        }
        core.ctl.poll_config();
        core.flush();
        let mut sim = self.sim.borrow_mut();
        sim.receive();
        let dev_ready = (!sim.queue.is_empty() || sim.gone) && extra.contains(&DEV_FD);
        Ok(if dev_ready { vec![DEV_FD] } else { vec![] })
    }
}

struct SimDev {
    sim: Shared,
    name: String,
    path: String,
    ident: (u16, u16),
}

fn gone() -> io::Error {
    io::Error::from_raw_os_error(libc::ENODEV)
}

impl Dev for SimDev {
    fn fd(&self) -> RawFd {
        DEV_FD
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn path(&self) -> &str {
        &self.path
    }
    fn ident(&self) -> (u16, u16) {
        self.ident
    }
    fn active_keys(&mut self) -> io::Result<Vec<u16>> {
        let sim = self.sim.borrow();
        if sim.gone {
            return Err(gone());
        }
        let mut k = sim.keys.clone();
        k.sort();
        Ok(k)
    }
    fn grab(&mut self) -> io::Result<()> {
        self.sim.borrow_mut().push(vec![json::s("grab")]);
        Ok(())
    }
    fn ungrab(&mut self) -> io::Result<()> {
        self.sim.borrow_mut().push(vec![json::s("ungrab")]);
        Ok(())
    }
    fn use_monotonic_clock(&mut self) -> bool {
        true
    }
    fn read_events(&mut self, out: &mut Vec<RawEvent>) -> io::Result<()> {
        let mut sim = self.sim.borrow_mut();
        if sim.gone {
            return Err(gone());
        }
        if let Some(batch) = sim.queue.pop_front() {
            out.extend(batch);
        }
        Ok(())
    }
}

struct SimOut {
    sim: Shared,
}

impl Out for SimOut {
    fn write_frames(&mut self, frames: &[Frame]) -> io::Result<()> {
        self.write_each(frames)
    }
    fn write_each(&mut self, frames: &[Frame]) -> io::Result<()> {
        let mut sim = self.sim.borrow_mut();
        for f in frames {
            for &(t, c, v) in f {
                sim.push(vec![Value::Int(t as i64), Value::Int(c as i64), Value::Int(v as i64)]);
            }
            sim.push(vec![Value::Int(0), Value::Int(0), Value::Int(0)]);
        }
        Ok(())
    }
}

fn parse_steps(v: &Value) -> VecDeque<(f64, Step)> {
    let mut out = VecDeque::new();
    for s in arr(v) {
        let Value::Object(o) = s else {
            panic!("step must be an object")
        };
        let t = num(get(o, "t").expect("step without t"));
        let step = if let Some(evs) = get(o, "events") {
            let evs = arr(evs)
                .iter()
                .map(|e| {
                    let e = arr(e);
                    RawEvent {
                        sec: int(&e[0]),
                        usec: int(&e[1]),
                        etype: int(&e[2]) as u16,
                        code: int(&e[3]) as u16,
                        value: int(&e[4]) as i32,
                    }
                })
                .collect();
            let lost = get(o, "lost")
                .map(|l| {
                    arr(l)
                        .iter()
                        .map(|p| (int(&arr(p)[0]) as u16, int(&arr(p)[1]) as i32))
                        .collect()
                })
                .unwrap_or_default();
            Step::Events(evs, lost)
        } else if let Some(k) = get(o, "keys") {
            Step::Keys(arr(k).iter().map(|c| int(c) as u16).collect())
        } else if let Some(line) = get(o, "line") {
            Step::Line(get(o, "client").map_or(0, int) as usize, text(line))
        } else if get(o, "close").is_some() {
            Step::Close(get(o, "client").map_or(0, int) as usize)
        } else if get(o, "gone").is_some() {
            Step::Gone
        } else {
            panic!("unknown step");
        };
        out.push_back((t, step));
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let scenario = std::fs::read(&args[1]).expect("cannot read the scenario");
    let work = args.get(2).cloned().unwrap_or_else(|| ".".into());
    let Value::Object(sc) = json::loads_bytes(&scenario).expect("bad scenario JSON") else {
        panic!("object expected")
    };
    let cfg_path = format!("{work}/config.json");
    let hist_path = format!("{work}/history.json");
    if let Some(t) = get(&sc, "config_file") {
        std::fs::write(&cfg_path, text(t)).unwrap();
    }
    if let Some(t) = get(&sc, "history_file") {
        std::fs::write(&hist_path, text(t)).unwrap();
    }
    let start = get(&sc, "start").map_or(100.0, num);
    let suspends: Vec<(f64, f64)> = get(&sc, "suspends")
        .map(|s| arr(s).iter().map(|p| (num(&arr(p)[0]), num(&arr(p)[1]))).collect())
        .unwrap_or_default();
    let sim: Shared = Rc::new(RefCell::new(Sim {
        now: start,
        end: num(get(&sc, "end").expect("end")),
        steps: parse_steps(get(&sc, "steps").expect("steps")),
        queue: VecDeque::new(),
        keys: get(&sc, "keys")
            .map(|k| arr(k).iter().map(|c| int(c) as u16).collect())
            .unwrap_or_default(),
        gone: false,
        suspends,
        trace: Vec::new(),
        clients: Vec::new(),
        received: Vec::new(),
    }));
    util::capture_start();
    let overrides = match get(&sc, "overrides") {
        Some(Value::Object(o)) => o.clone(),
        _ => Obj::default(),
    };
    let (s1, s2, s3) = (sim.clone(), sim.clone(), sim.clone());
    let clock: Rc<dyn Fn() -> f64> = Rc::new(move || s1.borrow().now);
    let mono = move || s2.borrow().now;
    let boot = move || {
        let s = s3.borrow();
        s.now
            + s.suspends
                .iter()
                .filter(|(at, _)| *at <= s.now)
                .map(|(_, d)| d)
                .sum::<f64>()
    };
    let hp = hist_path.clone();
    let parts = ControllerParts {
        overrides,
        config_path: cfg_path.clone(),
        clock: clock.clone(),
        wall: Rc::new(|| WALL),
        power: Box::new(SuspendWatch::with_clocks(Box::new(mono), Box::new(boot))),
        mouse_lister: None,
        history: Some(Box::new(move || History::new(&hp, Box::new(|| WALL)))),
    };
    let ctl = match Controller::new(parts) {
        Ok(c) => c,
        Err(m) => {
            println!(
                "{}",
                json::dumps(&json::obj(vec![("result", json::s(&format!("config error: {m}")))]))
            );
            return;
        }
    };
    let server = Server::new(format!("{work}/unused.sock"), util::monotonic);
    let mut core = Core { ctl, server };
    let dev_spec = match get(&sc, "device") {
        Some(Value::Object(o)) => o.clone(),
        _ => Obj::default(),
    };
    let dev = SimDev {
        sim: sim.clone(),
        name: get(&dev_spec, "name").map_or("Endgame Gear XM2w 4k v2".into(), text),
        path: get(&dev_spec, "path").map_or("/dev/input/event7".into(), text),
        ident: (
            get(&dev_spec, "vendor").map_or(0x3367, int) as u16,
            get(&dev_spec, "product").map_or(0x1970, int) as u16,
        ),
    };
    let tick_log = TickLogger {
        enabled: get(&sc, "log").is_some_and(|v| matches!(v, Value::Bool(true))),
    };
    let mut env = SimEnv { sim: sim.clone() };
    let mut watcher = None;
    let out_sim = sim.clone();
    let result = daemon::run_session(
        dev,
        move |_| Ok(SimOut { sim: out_sim }),
        &mut core,
        &mut env,
        &tick_log,
        &mut watcher,
        None,
    );
    let result = match result {
        Ok(true) => "again".to_string(),
        Ok(false) => "done".to_string(),
        Err(End::Stop) => "stop".to_string(),
        Err(End::Err(e)) => format!("error: {}", daemon::describe(&e)),
    };
    if let Some(h) = core.ctl.history.as_mut() {
        h.save(true);
    }
    let mut s = sim.borrow_mut();
    s.drain_logs();
    s.receive();
    let mut files = Obj::default();
    for (name, path) in [("config.json", &cfg_path), ("history.json", &hist_path)] {
        if let Ok(b) = std::fs::read(path) {
            files.insert(jstr(name), json::s(&String::from_utf8_lossy(&b)));
        }
    }
    let msgs: Vec<Value> = s
        .received
        .iter()
        .map(|b| json::s(&String::from_utf8_lossy(b)))
        .collect();
    let out = json::obj(vec![
        ("result", json::s(&result)),
        ("trace", Value::Array(std::mem::take(&mut s.trace))),
        ("messages", Value::Array(msgs)),
        ("files", Value::Object(files)),
        ("end_time", Value::Float(s.now)),
    ]);
    let mut o = io::stdout().lock();
    o.write_all(json::dumps(&out).as_bytes()).unwrap();
    o.write_all(b"\n").unwrap();
}
