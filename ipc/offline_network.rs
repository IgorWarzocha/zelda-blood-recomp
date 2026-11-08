//! Offline network overrides.
//!
//! `runtime/ov_socket.c` serves `nn::socket` without opening a host socket,
//! DNS lookup, or external connection. `runtime/ov_nsd.c` has no service
//! environment. `runtime/ov_ssl.c` does not start a TLS session.

pub const SOURCES: &[&str] = &[
    "runtime/ov_socket.c",
    "runtime/ov_nsd.c",
    "runtime/ov_ssl.c",
];

/// `nn::nsd` result when no service environment is configured (module 141, description 7).
pub const NSD_UNAVAILABLE: crate::ResultCode = crate::ResultCode::from_parts(141, 7);
/// `nn::ssl` result when no SSL service session exists (module 123, description 101).
pub const SSL_NOT_INITIALIZED: crate::ResultCode = crate::ResultCode::from_parts(123, 101);

pub const ENVIRONMENT_IDENTIFIER_LEN: usize = 8;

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

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollFd {
    pub fd: i32,
    pub events: u16,
    pub revents: u16,
}

const _: () = assert!(std::mem::size_of::<PollFd>() == 8);

pub fn install() -> Result<(), crate::Error> {
    Err(crate::Error::Unimplemented)
}
