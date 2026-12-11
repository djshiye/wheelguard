//! The input devices themselves: reading a mouse's event node (what python-evdev's InputDevice does for
//! the daemon) and the virtual mouse on /dev/uinput (UInput.from_device). The only `unsafe` code of the
//! daemon outside the clock and signal helpers is here: the ioctl calls the kernel's evdev and uinput
//! interfaces need, each with a buffer sized for exactly what the kernel writes.

use crate::ev::*;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};

// ioctl request numbers, as the kernel's _IOC() macro builds them (asm-generic layout: x86_64, aarch64,
// riscv64, ...): direction << 30 | size << 16 | type << 8 | number.
const IOC_WRITE: u64 = 1;
const IOC_READ: u64 = 2;
const fn ioc(dir: u64, ty: u8, nr: u64, size: u64) -> u64 {
    (dir << 30) | (size << 16) | ((ty as u64) << 8) | nr
}
const fn eviocgname(len: u64) -> u64 {
    ioc(IOC_READ, b'E', 0x06, len)
}
const fn eviocgkey(len: u64) -> u64 {
    ioc(IOC_READ, b'E', 0x18, len)
}
const fn eviocgbit(ev: u64, len: u64) -> u64 {
    ioc(IOC_READ, b'E', 0x20 + ev, len)
}
const fn eviocgabs(abs: u64) -> u64 {
    ioc(IOC_READ, b'E', 0x40 + abs, 24)
}
const EVIOCGVERSION: u64 = ioc(IOC_READ, b'E', 0x01, 4);
const EVIOCGID: u64 = ioc(IOC_READ, b'E', 0x02, 8);
const EVIOCGEFFECTS: u64 = ioc(IOC_READ, b'E', 0x84, 4);
const EVIOCGRAB: u64 = ioc(IOC_WRITE, b'E', 0x90, 4);
const EVIOCSCLOCKID: u64 = ioc(IOC_WRITE, b'E', 0xa0, 4);
const UI_DEV_CREATE: u64 = ioc(0, b'U', 1, 0);
const UI_DEV_DESTROY: u64 = ioc(0, b'U', 2, 0);
const UI_DEV_SETUP: u64 = ioc(IOC_WRITE, b'U', 3, 92);
const UI_ABS_SETUP: u64 = ioc(IOC_WRITE, b'U', 4, 28);
const UI_SET_EVBIT: u64 = ioc(IOC_WRITE, b'U', 100, 4);
const UI_SET_KEYBIT: u64 = ioc(IOC_WRITE, b'U', 101, 4);
const UI_SET_RELBIT: u64 = ioc(IOC_WRITE, b'U', 102, 4);
const UI_SET_ABSBIT: u64 = ioc(IOC_WRITE, b'U', 103, 4);
const UI_SET_MSCBIT: u64 = ioc(IOC_WRITE, b'U', 104, 4);
const UI_SET_LEDBIT: u64 = ioc(IOC_WRITE, b'U', 105, 4);
const UI_SET_SNDBIT: u64 = ioc(IOC_WRITE, b'U', 106, 4);
const UI_SET_FFBIT: u64 = ioc(IOC_WRITE, b'U', 107, 4);
const UI_SET_PHYS: u64 = ioc(IOC_WRITE, b'U', 108, std::mem::size_of::<usize>() as u64);
const UI_SET_SWBIT: u64 = ioc(IOC_WRITE, b'U', 109, 4);

const BITS_LEN: usize = KEY_MAX as usize / 8 + 1; // python-evdev's code_bits[KEY_MAX/8 + 1]

fn test_bit(bits: &[u8], n: usize) -> bool {
    bits[n / 8] & (1 << (n % 8)) != 0
}

/// ioctl that reads into `buf` (the request's size field must equal buf.len()).
fn ioctl_read(fd: RawFd, req: u64, buf: &mut [u8]) -> io::Result<()> {
    debug_assert_eq!(((req >> 16) & 0x3fff) as usize, buf.len());
    // SAFETY: the request is an _IOR() whose size field is buf.len() (checked above in debug builds and by
    // construction at every call site), so the kernel writes at most buf.len() bytes into our buffer.
    let rc = unsafe { libc::ioctl(fd, req as libc::Ioctl, buf.as_mut_ptr()) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// ioctl that hands the kernel a pointer to `buf`, which it only reads.
fn ioctl_write_ptr(fd: RawFd, req: u64, buf: &[u8]) -> io::Result<()> {
    // SAFETY: the kernel reads at most the request's size from the buffer, which is at least that long
    // (each caller passes a buffer laid out like the kernel struct); it does not keep the pointer.
    let rc = unsafe { libc::ioctl(fd, req as libc::Ioctl, buf.as_ptr()) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// ioctl whose argument is a plain integer (EVIOCGRAB, UI_SET_*BIT) or nothing (UI_DEV_CREATE/DESTROY).
fn ioctl_int(fd: RawFd, req: u64, arg: libc::c_ulong) -> io::Result<()> {
    // SAFETY: these requests take their argument by value; no memory is passed to the kernel.
    let rc = unsafe { libc::ioctl(fd, req as libc::Ioctl, arg) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// What a device can send (python-evdev's capabilities()): for each event type it has, its codes; and the
/// absolute axes' (value, min, max, fuzz, flat, resolution).
#[derive(Clone, Debug, Default)]
pub struct Caps {
    pub types: Vec<(u16, Vec<u16>)>,
    pub abs: Vec<(u16, [i32; 6])>,
}

impl Caps {
    pub fn codes(&self, etype: u16) -> &[u16] {
        self.types
            .iter()
            .find(|t| t.0 == etype)
            .map(|t| &t.1[..])
            .unwrap_or(&[])
    }
    pub fn has(&self, etype: u16, code: u16) -> bool {
        self.codes(etype).contains(&code)
    }
}

pub struct InputDevice {
    file: File,
    pub path: String,
    pub name: String,
    pub vendor: u16,
    pub product: u16,
    pub caps: Caps,
    pub ff_effects: i32,
}

/// Open an event node like python-evdev: read-write if allowed, otherwise read-only; non-blocking.
fn open_node(path: &str) -> io::Result<File> {
    let rw = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path);
    match rw {
        Ok(f) => Ok(f),
        Err(_) => OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path),
    }
}

impl InputDevice {
    pub fn open(path: &str) -> io::Result<InputDevice> {
        let file = open_node(path)?;
        let fd = file.as_raw_fd();
        let mut id = [0u8; 8];
        ioctl_read(fd, EVIOCGID, &mut id)?;
        let vendor = u16::from_ne_bytes([id[2], id[3]]);
        let product = u16::from_ne_bytes([id[4], id[5]]);
        let mut name = [0u8; 256];
        ioctl_read(fd, eviocgname(256), &mut name)?;
        let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        let name = String::from_utf8_lossy(&name[..end]).into_owned();
        let mut ver = [0u8; 4];
        ioctl_read(fd, EVIOCGVERSION, &mut ver)?;
        let caps = read_caps(fd)?;
        let mut eff = [0u8; 4];
        ioctl_read(fd, EVIOCGEFFECTS, &mut eff)?;
        Ok(InputDevice {
            file,
            path: path.to_string(),
            name,
            vendor,
            product,
            caps,
            ff_effects: i32::from_ne_bytes(eff),
        })
    }

    pub fn fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }

    /// Keys and buttons pressed right now (EVIOCGKEY), lowest code first.
    pub fn active_keys(&self) -> io::Result<Vec<u16>> {
        let mut bits = [0u8; BITS_LEN];
        ioctl_read(self.fd(), eviocgkey(BITS_LEN as u64), &mut bits)?;
        Ok((0..KEY_MAX as usize)
            .filter(|&i| test_bit(&bits, i))
            .map(|i| i as u16)
            .collect())
    }

    pub fn grab(&self) -> io::Result<()> {
        ioctl_int(self.fd(), EVIOCGRAB, 1)
    }

    pub fn ungrab(&self) -> io::Result<()> {
        ioctl_int(self.fd(), EVIOCGRAB, 0)
    }

    /// Ask the kernel to stamp this device's events with CLOCK_MONOTONIC.
    pub fn use_monotonic_clock(&self) -> bool {
        let clock = (libc::CLOCK_MONOTONIC as i32).to_ne_bytes();
        ioctl_write_ptr(self.fd(), EVIOCSCLOCKID, &clock).is_ok()
    }

    /// Read waiting events as raw bytes into `buf` (whole events only). Ok(0) when there is nothing right
    /// now; an error (ENODEV) when the mouse is gone.
    pub fn read_raw(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.file.read(buf) {
            Ok(0) => Err(io::Error::from_raw_os_error(libc::ENODEV)),
            Ok(n) => Ok(n - n % EVENT_SIZE),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(0),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(0),
            Err(e) => Err(e),
        }
    }
}

fn read_caps(fd: RawFd) -> io::Result<Caps> {
    let mut evbits = [0u8; EV_MAX as usize / 8 + 1];
    ioctl_read(fd, eviocgbit(0, evbits.len() as u64), &mut evbits)?;
    let mut caps = Caps::default();
    for etype in 0..EV_MAX {
        if !test_bit(&evbits, etype as usize) {
            continue;
        }
        let mut bits = [0u8; BITS_LEN];
        let _ = ioctl_read(fd, eviocgbit(etype as u64, BITS_LEN as u64), &mut bits); // failure: no codes
        let mut codes = Vec::new();
        for code in 0..KEY_MAX {
            if test_bit(&bits, code as usize) {
                codes.push(code);
                if etype == EV_ABS {
                    let mut ai = [0u8; 24];
                    let _ = ioctl_read(fd, eviocgabs(code as u64), &mut ai);
                    let mut v = [0i32; 6];
                    for (i, x) in v.iter_mut().enumerate() {
                        *x = i32::from_ne_bytes(ai[i * 4..i * 4 + 4].try_into().unwrap());
                    }
                    caps.abs.push((code, v));
                }
            }
        }
        caps.types.push((etype, codes));
    }
    Ok(caps)
}

/// Why the virtual mouse could not be made (python-evdev's UInputError, or an OSError).
#[derive(Debug)]
pub enum UInputError {
    /// UInputError(message)
    Message(String),
    /// OSError("could not open uinput device in write mode"), which carries no errno
    OpenFailed,
    Os(io::Error),
}

const UINPUT: &str = "/dev/uinput";
/// python-evdev's default physical path for a UInput device; kept so the virtual mouse looks the same.
const UI_PHYS: &[u8] = b"py-evdev-uinput\0";

/// The virtual mouse.
pub struct UInput {
    file: File,
}

impl UInput {
    /// A virtual device that can send everything `dev` can (UInput.from_device(dev, name=...)): the same
    /// event types and codes except EV_SYN and EV_FF, the same absolute axes, python-evdev's default ids
    /// (bus USB, vendor/product/version 1) and physical path.
    pub fn from_device(dev: &InputDevice, name: &str) -> Result<UInput, UInputError> {
        match std::fs::metadata(UINPUT) {
            Ok(m) if m.file_type().is_char_device() => {}
            _ => {
                return Err(UInputError::Message(format!(
                    "\"{UINPUT}\" does not exist or is not a character device file - verify that the uinput module is loaded"
                )))
            }
        }
        if !writable(UINPUT) {
            return Err(UInputError::Message(format!(
                "\"{UINPUT}\" cannot be opened for writing"
            )));
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(UINPUT)
            .map_err(|_| UInputError::OpenFailed)?;
        let ui = UInput { file };
        ui.setup(dev, name).map_err(UInputError::Os)?;
        Ok(ui)
    }

    fn setup(&self, dev: &InputDevice, name: &str) -> io::Result<()> {
        let fd = self.file.as_raw_fd();
        // UI_SET_PHYS takes a pointer to a NUL-terminated string.
        {
            let p = UI_PHYS.as_ptr();
            // SAFETY: UI_PHYS is a static NUL-terminated string; the kernel copies it (strndup_user) and
            // does not keep the pointer.
            let rc = unsafe { libc::ioctl(fd, UI_SET_PHYS as libc::Ioctl, p) };
            if rc < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        for (etype, codes) in &dev.caps.types {
            if *etype == EV_SYN || *etype == EV_FF {
                continue;
            }
            if codes.is_empty() {
                ioctl_int(fd, UI_SET_EVBIT, *etype as libc::c_ulong)?;
            }
        }
        for (etype, codes) in &dev.caps.types {
            if *etype == EV_SYN || *etype == EV_FF {
                continue;
            }
            let req = match *etype {
                EV_KEY => UI_SET_KEYBIT,
                EV_ABS => UI_SET_ABSBIT,
                EV_REL => UI_SET_RELBIT,
                EV_MSC => UI_SET_MSCBIT,
                EV_SW => UI_SET_SWBIT,
                EV_LED => UI_SET_LEDBIT,
                EV_SND => UI_SET_SNDBIT,
                _ => {
                    if codes.is_empty() {
                        continue;
                    }
                    return Err(io::Error::from_raw_os_error(libc::EINVAL));
                }
            };
            for code in codes {
                ioctl_int(fd, UI_SET_EVBIT, *etype as libc::c_ulong)?;
                ioctl_int(fd, req, *code as libc::c_ulong)?;
            }
        }
        let _ = UI_SET_FFBIT; // EV_FF is never copied (python-evdev filters it out)
        for (code, ai) in &dev.caps.abs {
            // struct uinput_abs_setup { __u16 code; struct input_absinfo absinfo; } (2 bytes of padding)
            let mut buf = [0u8; 28];
            buf[0..2].copy_from_slice(&code.to_ne_bytes());
            for (i, v) in ai.iter().enumerate() {
                buf[4 + i * 4..8 + i * 4].copy_from_slice(&v.to_ne_bytes());
            }
            ioctl_write_ptr(fd, UI_ABS_SETUP, &buf)?;
        }
        // struct uinput_setup { struct input_id id; char name[80]; __u32 ff_effects_max; }
        let mut setup = [0u8; 92];
        setup[0..2].copy_from_slice(&3u16.to_ne_bytes()); // BUS_USB
        setup[2..4].copy_from_slice(&1u16.to_ne_bytes());
        setup[4..6].copy_from_slice(&1u16.to_ne_bytes());
        setup[6..8].copy_from_slice(&1u16.to_ne_bytes());
        let n = name.len().min(79);
        setup[8..8 + n].copy_from_slice(&name.as_bytes()[..n]);
        setup[88..92].copy_from_slice(&(dev.ff_effects as u32).to_ne_bytes());
        ioctl_write_ptr(fd, UI_DEV_SETUP, &setup)?;
        ioctl_int(fd, UI_DEV_CREATE, 0)?;
        Ok(())
    }

    pub fn fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }

    /// One write() of whole events; returns how many bytes the kernel took.
    pub fn write_raw(&mut self, data: &[u8]) -> io::Result<usize> {
        self.file.write(data)
    }
}

impl Drop for UInput {
    fn drop(&mut self) {
        let _ = ioctl_int(self.file.as_raw_fd(), UI_DEV_DESTROY, 0);
    }
}

/// `os.access(path, os.W_OK)`.
fn writable(path: &str) -> bool {
    let c = std::ffi::CString::new(path).unwrap();
    // SAFETY: access() only reads the NUL-terminated path we own for the duration of the call.
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}
