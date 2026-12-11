//! Linux input event codes (linux/input-event-codes.h) and the kernel's `struct input_event`.

pub const EV_SYN: u16 = 0x00;
pub const EV_KEY: u16 = 0x01;
pub const EV_REL: u16 = 0x02;
pub const EV_ABS: u16 = 0x03;
pub const EV_MSC: u16 = 0x04;
pub const EV_SW: u16 = 0x05;
pub const EV_LED: u16 = 0x11;
pub const EV_SND: u16 = 0x12;
pub const EV_FF: u16 = 0x15;
pub const EV_MAX: u16 = 0x1f;

pub const SYN_REPORT: u16 = 0;
pub const SYN_DROPPED: u16 = 3;

pub const REL_X: u16 = 0x00;
pub const REL_Y: u16 = 0x01;
pub const REL_WHEEL: u16 = 0x08;
pub const REL_WHEEL_HI_RES: u16 = 0x0b;

pub const MSC_SCAN: u16 = 0x04;

pub const KEY_MAX: u16 = 0x2ff;
pub const BTN_MOUSE: u16 = 0x110;
pub const BTN_LEFT: u16 = 0x110;
pub const BTN_RIGHT: u16 = 0x111;
pub const BTN_MIDDLE: u16 = 0x112;
pub const BTN_SIDE: u16 = 0x113;
pub const BTN_EXTRA: u16 = 0x114;
pub const BTN_JOYSTICK: u16 = 0x120;

/// KEY_A .. KEY_Z (scan.LETTER_KEYS).
pub const LETTER_KEYS: [u16; 26] = [
    30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44,
];

/// One event as the filter sees it: (type, code, value), like the Python tuples.
pub type Event = (u16, u16, i32);
/// A frame: the events before a SYN_REPORT (without it).
pub type Frame = Vec<Event>;

/// Size of the kernel's `struct input_event` on 64-bit Linux: a timeval (two longs), type, code, value.
pub const EVENT_SIZE: usize = 24;

/// One raw event as read from an event node: seconds, microseconds, type, code, value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawEvent {
    pub sec: i64,
    pub usec: i64,
    pub etype: u16,
    pub code: u16,
    pub value: i32,
}

impl RawEvent {
    pub fn decode(b: &[u8]) -> RawEvent {
        RawEvent {
            sec: i64::from_ne_bytes(b[0..8].try_into().unwrap()),
            usec: i64::from_ne_bytes(b[8..16].try_into().unwrap()),
            etype: u16::from_ne_bytes(b[16..18].try_into().unwrap()),
            code: u16::from_ne_bytes(b[18..20].try_into().unwrap()),
            value: i32::from_ne_bytes(b[20..24].try_into().unwrap()),
        }
    }
}

/// Appends one event as uinput takes it (the timestamp is ignored by the kernel and left 0).
pub fn pack_event(out: &mut Vec<u8>, etype: u16, code: u16, value: i32) {
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&etype.to_ne_bytes());
    out.extend_from_slice(&code.to_ne_bytes());
    out.extend_from_slice(&value.to_ne_bytes());
}
