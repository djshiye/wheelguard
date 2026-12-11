//! IPC server (ipc.py): newline-delimited JSON over a Unix stream socket, single-threaded and driven by
//! the daemon's poll loop. Client sockets are non-blocking and writes are never buffered: a client that
//! can't take a whole message right now is disconnected, so a stalled app can't slow the input path.

use crate::control::{ClientId, Controller, Internal};
use crate::json::{self, jstr_eq, Value};
use crate::pyfmt;
use crate::util::{self, log};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};

pub const MAX_CLIENTS: usize = 32;
const ACCEPT_PAUSE_S: f64 = 1.0;
const MAX_LINE: usize = 64 * 1024;
const MICE_MAX_AGE: f64 = 30.0;

/// Why the server could not start (main() exits with "wheelguard: ...").
pub enum StartError {
    AlreadyRunning(String),
    Os(String),
}

pub struct Client {
    pub id: ClientId,
    pub sock: UnixStream,
    buf: Vec<u8>,
    pub subscribed: bool,
}

pub struct Server {
    pub path: String,
    listener: Option<UnixListener>,
    pub clients: Vec<Client>,
    deferred: Option<Vec<Vec<u8>>>,
    full_logged: bool,
    accept_paused_until: Option<f64>,
    next_id: ClientId,
    clock: fn() -> f64,
}

fn line_bytes(v: &Value) -> Vec<u8> {
    let mut s = json::dumps(v);
    s.push('\n');
    s.into_bytes()
}

fn error_msg(m: &str) -> Value {
    json::obj(vec![("type", json::s("error")), ("message", json::s(m))])
}

/// Make `path` free for bind(): unlink a stale socket, refuse if a daemon answers on it.
fn claim_path(path: &str) -> Result<(), StartError> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(StartError::Os(pyfmt::oserror_str(&e, Some(path)))),
    };
    if !meta.file_type().is_socket() {
        return Err(StartError::Os(format!("{path} exists and is not a socket")));
    }
    match UnixStream::connect(path) {
        Ok(_) => Err(StartError::AlreadyRunning(format!(
            "another wheelguard daemon is already listening on {path}"
        ))),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ECONNREFUSED) | Some(libc::ENOENT)) => {
            log(format!("removing stale socket {path}"));
            let _ = std::fs::remove_file(path);
            Ok(())
        }
        Err(_) => Err(StartError::AlreadyRunning(format!("cannot probe {path}"))),
    }
}

impl Server {
    pub fn new(path: String, clock: fn() -> f64) -> Server {
        Server {
            path,
            listener: None,
            clients: Vec::new(),
            deferred: None,
            full_logged: false,
            accept_paused_until: None,
            next_id: 1,
            clock,
        }
    }

    pub fn start(&mut self) -> Result<(), StartError> {
        claim_path(&self.path)?;
        // SAFETY: umask only swaps the process's file-creation mask; restored right after bind().
        let old = unsafe { libc::umask(0o177) };
        let bound = UnixListener::bind(&self.path);
        // SAFETY: as above.
        unsafe { libc::umask(old) };
        let listener = bound.map_err(|e| StartError::Os(pyfmt::oserror_str(&e, None)))?;
        std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| StartError::Os(pyfmt::oserror_str(&e, Some(&self.path))))?;
        // SAFETY: listen() on our own listening socket only changes its backlog (8, as in ipc.py).
        unsafe { libc::listen(listener.as_raw_fd(), 8) };
        listener
            .set_nonblocking(true)
            .map_err(|e| StartError::Os(pyfmt::oserror_str(&e, None)))?;
        self.listener = Some(listener);
        log(format!("listening on {}", self.path));
        Ok(())
    }

    pub fn close(&mut self, ctl: &mut Controller) {
        while !self.clients.is_empty() {
            let id = self.clients[0].id;
            self.drop_client(ctl, id);
        }
        if self.listener.take().is_some() {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// What to poll on: the clients, then the listener (unless accepting is paused).
    pub fn fds(&mut self, out: &mut Vec<RawFd>) {
        if let Some(until) = self.accept_paused_until {
            if (self.clock)() >= until {
                self.accept_paused_until = None;
            }
        }
        out.extend(self.clients.iter().map(|c| c.sock.as_raw_fd()));
        if let Some(l) = &self.listener {
            if self.accept_paused_until.is_none() {
                out.push(l.as_raw_fd());
            }
        }
    }

    /// Handle the fds from `fds()` that poll reported readable.
    pub fn service(&mut self, ctl: &mut Controller, readable: &[RawFd]) {
        for &fd in readable {
            if self.listener.as_ref().is_some_and(|l| l.as_raw_fd() == fd) {
                self.accept(ctl);
            } else if let Some(c) = self.clients.iter().find(|c| c.sock.as_raw_fd() == fd) {
                let id = c.id;
                self.read(ctl, id);
            }
        }
    }

    fn accept(&mut self, ctl: &mut Controller) {
        loop {
            let Some(l) = &self.listener else { return };
            match l.accept() {
                Ok((sock, _)) => {
                    if self.clients.len() >= MAX_CLIENTS {
                        if !self.full_logged {
                            log(format!(
                                "{MAX_CLIENTS} connections open; refusing new ones until some close"
                            ));
                            self.full_logged = true;
                        }
                        drop(sock);
                        continue;
                    }
                    self.add_client(ctl, sock);
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => return,
                Err(e) => {
                    log(format!(
                        "accept failed: {}; not taking new connections for {:.0} s",
                        pyfmt::oserror_str(&e, None),
                        ACCEPT_PAUSE_S
                    ));
                    self.accept_paused_until = Some((self.clock)() + ACCEPT_PAUSE_S);
                    return;
                }
            }
        }
    }

    pub fn add_client(&mut self, ctl: &mut Controller, sock: UnixStream) -> ClientId {
        let _ = sock.set_nonblocking(true);
        let id = self.next_id;
        self.next_id += 1;
        self.clients.push(Client {
            id,
            sock,
            buf: Vec::new(),
            subscribed: false,
        });
        self.update_listening(ctl);
        id
    }

    fn update_listening(&self, ctl: &mut Controller) {
        ctl.listening = self.deferred.is_some() || self.clients.iter().any(|c| c.subscribed);
    }

    fn drop_client(&mut self, ctl: &mut Controller, id: ClientId) {
        let Some(i) = self.clients.iter().position(|c| c.id == id) else {
            return;
        };
        self.clients.remove(i); // closes the socket
        self.full_logged = false;
        self.update_listening(ctl);
        ctl.client_gone(id);
        self.flush(ctl);
    }

    fn read(&mut self, ctl: &mut Controller, id: ClientId) {
        let mut buf = [0u8; 4096];
        let n = {
            let Some(c) = self.clients.iter_mut().find(|c| c.id == id) else {
                return;
            };
            match c.sock.read(&mut buf) {
                Ok(n) => n,
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => return,
                Err(_) => 0,
            }
        };
        if n == 0 {
            self.drop_client(ctl, id);
            return;
        }
        if let Some(c) = self.clients.iter_mut().find(|c| c.id == id) {
            c.buf.extend_from_slice(&buf[..n]);
        }
        loop {
            let line = {
                let Some(c) = self.clients.iter_mut().find(|c| c.id == id) else {
                    return;
                };
                let Some(pos) = c.buf.iter().position(|&b| b == b'\n') else {
                    break;
                };
                let line: Vec<u8> = c.buf[..pos].to_vec();
                c.buf.drain(..=pos);
                line
            };
            if line.iter().any(|b| !b" \t\n\r\x0b\x0c".contains(b)) {
                self.line(ctl, id, &line);
            }
        }
        if self
            .clients
            .iter()
            .find(|c| c.id == id)
            .is_some_and(|c| c.buf.len() > MAX_LINE)
        {
            self.drop_client(ctl, id);
        }
    }

    /// Send one whole message or disconnect the client. Never blocks.
    fn send(&mut self, ctl: &mut Controller, id: ClientId, data: &[u8]) -> bool {
        let Some(c) = self.clients.iter_mut().find(|c| c.id == id) else {
            return false;
        };
        let sent = match c.sock.write(data) {
            Ok(n) => n,
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => 0,
            Err(_) => {
                self.drop_client(ctl, id);
                return false;
            }
        };
        if sent != data.len() {
            log("dropping client: send buffer full");
            self.drop_client(ctl, id);
            return false;
        }
        true
    }

    /// Send an encoded event to every subscribed client (or keep it for after the reply to a command).
    fn publish(&mut self, ctl: &mut Controller, data: Vec<u8>) {
        if let Some(d) = self.deferred.as_mut() {
            d.push(data);
            return;
        }
        let ids: Vec<ClientId> = self.clients.iter().filter(|c| c.subscribed).map(|c| c.id).collect();
        for id in ids {
            if self.clients.iter().any(|c| c.id == id && c.subscribed) {
                self.send(ctl, id, &data);
            }
        }
    }

    /// Send what the controller published since the last call, in order.
    pub fn flush(&mut self, ctl: &mut Controller) {
        while !ctl.out.is_empty() {
            let events = std::mem::take(&mut ctl.out);
            for e in events {
                self.publish(ctl, e);
            }
        }
    }

    fn line(&mut self, ctl: &mut Controller, id: ClientId, line: &[u8]) {
        self.flush(ctl);
        let msg = match json::loads_bytes(line) {
            Ok(v) => v,
            Err(_) => {
                self.send(ctl, id, &line_bytes(&error_msg("invalid JSON")));
                return;
            }
        };
        self.deferred = Some(Vec::new());
        self.update_listening(ctl);
        let reply = match self.dispatch(ctl, id, &msg) {
            Ok(r) => r,
            Err(Internal(m)) => {
                log(format!(
                    "command failed: {}",
                    pyfmt::str_repr(&String::from_utf8_lossy(line))
                ));
                log(format!("ValueError: {m}"));
                error_msg("internal error")
            }
        };
        // what was published while the command ran goes out after its reply
        let mut events = self.deferred.take().unwrap_or_default();
        events.append(&mut ctl.out);
        self.update_listening(ctl);
        self.send(ctl, id, &line_bytes(&reply));
        for e in events {
            self.publish(ctl, e);
        }
        self.flush(ctl);
    }

    /// Run one command; returns the direct reply. Status events go out via the controller's queue.
    fn dispatch(&mut self, ctl: &mut Controller, id: ClientId, msg: &Value) -> Result<Value, Internal> {
        let cmd = match msg {
            Value::Object(o) => match o.get("cmd") {
                Some(Value::Str(s)) => s.clone(),
                _ => return Ok(error_msg("expected an object with a \"cmd\" string")),
            },
            _ => return Ok(error_msg("expected an object with a \"cmd\" string")),
        };
        let Value::Object(o) = msg else { unreachable!() };
        let arg = |k: &str| o.get(k).cloned().unwrap_or(Value::Null);
        let is = |name: &str| jstr_eq(&cmd, name);
        let err: Option<String> = if is("status") {
            ctl.refresh_mice(MICE_MAX_AGE);
            return Ok(ctl.status());
        } else if is("subscribe") {
            if let Some(c) = self.clients.iter_mut().find(|c| c.id == id) {
                c.subscribed = true;
            }
            self.update_listening(ctl);
            ctl.refresh_mice(MICE_MAX_AGE);
            return Ok(ctl.status());
        } else if is("history") {
            return Ok(json::obj(vec![
                ("type", json::s("history")),
                ("days", ctl.history_days()),
            ]));
        } else if is("mice") {
            ctl.refresh_mice(MICE_MAX_AGE);
            return Ok(json::obj(vec![("type", json::s("mice")), ("mice", ctl.mice_value())]));
        } else if is("set") {
            ctl.set_config(&arg("config"))?
        } else if is("override") {
            ctl.set_override(&arg("config"), Some(id))?
        } else if is("pause") {
            ctl.set_paused(&arg("on"))
        } else if is("reload") {
            ctl.reload()
        } else if is("clicklock_stop") {
            ctl.stop_clicklock("asked to stop");
            None
        } else if is("reset_stats") {
            ctl.reset_stats();
            None
        } else {
            let mut m = String::from("unknown command: ");
            m.push_str(&json::jstr_to_string(&cmd));
            // keep lone surrogates exactly as Python would send them
            let mut v = json::jstr("unknown command: ");
            v.extend_from_slice(&cmd);
            return Ok(json::obj(vec![("type", json::s("error")), ("message", Value::Str(v))]));
        };
        Ok(match err {
            Some(m) if !m.is_empty() => error_msg(&m),
            _ => json::obj(vec![("type", json::s("ok"))]),
        })
    }
}

pub fn clock_monotonic() -> f64 {
    util::monotonic()
}
