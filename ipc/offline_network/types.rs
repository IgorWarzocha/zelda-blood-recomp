/// Linux errno numbers used by the C socket override, including `EAGAIN` = 11.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Errno {
    Badf = 9,
    Again = 11,
    Fault = 14,
    Inval = 22,
    Mfile = 24,
    Notsock = 88,
    Opnotsupp = 95,
    Netdown = 100,
}

impl Errno {
    pub const fn code(self) -> i32 {
        self as i32
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollFd {
    pub fd: i32,
    pub events: u16,
    pub revents: u16,
}

const _: () = assert!(std::mem::size_of::<PollFd>() == 8);

/// Guest pointer class for calls that distinguish null from an unmapped range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestRef<'a, T: ?Sized> {
    Null,
    Fault,
    Mapped(&'a T),
}

#[derive(Debug, PartialEq, Eq)]
pub enum GuestMut<'a, T: ?Sized> {
    Null,
    Fault,
    Mapped(&'a mut T),
}

/// Value returned in `x0`, and the errno write when the C helper sets one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoResult {
    pub value: i64,
    /// `Some` when this call stored errno. `None` leaves the previous errno.
    pub errno: Option<i32>,
}

impl IoResult {
    pub(crate) fn value(value: i64) -> Self {
        Self { value, errno: None }
    }

    pub(crate) fn error(errno: Errno) -> Self {
        Self {
            value: -1,
            errno: Some(errno.code()),
        }
    }
}

pub const FD_BASE: i32 = 3;
pub const FD_COUNT: usize = 256;
pub const POLL_MAX: usize = 1024;
pub const POLL_IN: u16 = 1;
pub const POLL_OUT: u16 = 4;
pub const POLL_NVAL: u16 = 32;
pub const POLL_RDNORM: u16 = 64;
pub const NONBLOCK: u32 = 0x800;

/// `nnsocketGetAddrInfo` when the output pointer is missing or not writable.
pub const AI_FAULT: i64 = 4;
/// SDK `AiErrno::Again`. The offline resolver never calls host DNS.
pub const AI_AGAIN: i64 = 2;
