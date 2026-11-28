//! Process identity, environment, and replacing this process.

use std::{ffi::CString, io::Write};

use crate::{Address, Result, os};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModuleAt {
    pub name: String,
    pub base: Address,
}

/// Ends the process at once. Other threads stop, and `atexit` handlers do not run.
pub fn exit(code: i32) -> Result<()> {
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    unsafe {
        libc::fflush(stdio_out());
        libc::fflush(stdio_err());
        libc::_exit(code);
    }
}

/// Starts this executable again with the same arguments and replaces this process.
pub fn reexec() -> Result<()> {
    let argv = Argv::current();
    unsafe {
        libc::fflush(stdio_out());
        libc::fflush(stdio_err());
        libc::execv(
            c"/proc/self/exe".as_ptr(),
            argv.ptr() as *const *const libc::c_char,
        );
        libc::_exit(70);
    }
}

/// `None` removes the variable.
pub fn set_env(name: &str, value: Option<&str>) -> Result<()> {
    let name = os::c_path(name)?;
    let rc = match value {
        Some(value) => {
            let value = os::c_path(value)?;
            unsafe { libc::setenv(name.as_ptr(), value.as_ptr(), 1) }
        }
        None => unsafe { libc::unsetenv(name.as_ptr()) },
    };
    os::posix(rc)
}

/// UTF-8 value. Unset, empty, or too long for `out` is [`None`].
pub fn env(name: &str, out: &mut [u8]) -> Result<Option<usize>> {
    let name = os::c_path(name)?;
    let value = unsafe { libc::getenv(name.as_ptr()) };
    if value.is_null() {
        return Ok(None);
    }
    let bytes = unsafe { std::ffi::CStr::from_ptr(value) }.to_bytes();
    if bytes.is_empty() || bytes.len() >= out.len() {
        return Ok(None);
    }
    out[..bytes.len()].copy_from_slice(bytes);
    out[bytes.len()] = 0;
    Ok(Some(bytes.len()))
}

pub fn process_id() -> Result<u32> {
    Ok(os::pid())
}

/// Cryptographically random bytes.
pub fn random(out: &mut [u8]) -> Result<()> {
    let mut rest = out;
    while !rest.is_empty() {
        let n = unsafe { libc::getrandom(rest.as_mut_ptr() as *mut libc::c_void, rest.len(), 0) };
        if n < 0 && os::errno() == libc::EINTR {
            continue;
        }
        if n <= 0 {
            return os::fail();
        }
        rest = &mut rest[n as usize..];
    }
    Ok(())
}

pub fn exe_path(out: &mut [u8]) -> Result<()> {
    if out.len() < 2 {
        return Err(crate::Error::TooLong);
    }
    let n = unsafe {
        libc::readlink(
            c"/proc/self/exe".as_ptr(),
            out.as_mut_ptr() as *mut libc::c_char,
            out.len() - 1,
        )
    };
    if n <= 0 || n as usize >= out.len() - 1 {
        return Err(crate::Error::Unavailable);
    }
    out[n as usize] = 0;
    Ok(())
}

pub fn exe_base() -> Result<Address> {
    let mut info = unsafe { std::mem::zeroed() };
    if unsafe { libc::dladdr(exe_base as *const libc::c_void, &mut info) } == 0 {
        return Ok(Address::from_raw(0));
    }
    Ok(Address::from_raw(info.dli_fbase as u64))
}

/// Module holding `addr`: file name without directories, and its load address.
pub fn module_of(addr: Address) -> Result<Option<ModuleAt>> {
    let mut info = unsafe { std::mem::zeroed() };
    if unsafe { libc::dladdr(addr.raw() as *const libc::c_void, &mut info) } == 0
        || info.dli_fname.is_null()
    {
        return Ok(None);
    }
    let full = unsafe { std::ffi::CStr::from_ptr(info.dli_fname) };
    let name = os::cstr_lossy(full);
    let name = name.rsplit('/').next().unwrap_or(&name).to_string();
    Ok(Some(ModuleAt {
        name,
        base: Address::from_raw(info.dli_fbase as u64),
    }))
}

unsafe extern "C" {
    static mut stdout: *mut libc::FILE;
    static mut stderr: *mut libc::FILE;
}

pub(crate) fn stdio_out() -> *mut libc::FILE {
    unsafe { std::ptr::addr_of!(stdout).read() }
}

pub(crate) fn stdio_err() -> *mut libc::FILE {
    unsafe { std::ptr::addr_of!(stderr).read() }
}

pub(crate) fn environ() -> *mut *mut libc::c_char {
    unsafe { std::ptr::addr_of!(libc::environ).read() }
}

// Retain the original argument strings through exec or spawn.
pub(crate) struct Argv {
    args: Vec<CString>,
    ptrs: Vec<*mut libc::c_char>,
}

impl Argv {
    pub(crate) fn current() -> Self {
        let bytes = std::fs::read("/proc/self/cmdline").unwrap_or_default();
        let bytes = &bytes[..bytes.len().min(16383)];
        let mut args = Vec::new();
        for part in bytes.split(|byte| *byte == 0) {
            if part.is_empty() || args.len() == 255 {
                continue;
            }
            if let Ok(text) = CString::new(part) {
                args.push(text);
            }
        }
        let mut ptrs: Vec<*mut libc::c_char> = args
            .iter()
            .map(|arg| arg.as_ptr() as *mut libc::c_char)
            .collect();
        ptrs.push(std::ptr::null_mut());
        Self { args, ptrs }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.args.is_empty()
    }

    pub(crate) fn ptr(&self) -> *const *mut libc::c_char {
        self.ptrs.as_ptr()
    }
}
