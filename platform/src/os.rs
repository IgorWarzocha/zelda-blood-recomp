//! Linux calls shared by the platform modules.

use std::ffi::CStr;

use crate::{Error, Result};

pub fn errno() -> i32 {
    unsafe { *libc::__errno_location() }
}

pub fn last_error() -> Error {
    Error::Os(errno())
}

pub fn fail<T>() -> Result<T> {
    Err(last_error())
}

/// `rc == 0` is success. A `-1` return uses `errno`.
pub fn posix(rc: libc::c_int) -> Result<()> {
    if rc == 0 { Ok(()) } else { fail() }
}

pub fn clock_ns(clock: libc::clockid_t) -> Result<u64> {
    let mut time = unsafe { std::mem::zeroed() };
    posix(unsafe { libc::clock_gettime(clock, &mut time) })?;
    Ok((time.tv_sec as u64).wrapping_mul(1_000_000_000) + time.tv_nsec as u64)
}

pub fn timespec_from_ns(ns: u64) -> libc::timespec {
    libc::timespec {
        tv_sec: (ns / 1_000_000_000) as libc::time_t,
        tv_nsec: (ns % 1_000_000_000) as libc::c_long,
    }
}

pub fn cstr_lossy(text: &CStr) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(text.to_bytes())
}
