//! Synchronous minor-fault operations on the existing async write-watch fd.
use std::io;
use std::os::fd::RawFd;
use std::os::raw::{c_int, c_ulong, c_void};

#[repr(C)]
struct Continue {
    start: u64,
    len: u64,
    mode: u64,
    mapped: i64,
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn poll(fds: *mut PollFd, count: usize, timeout: c_int) -> c_int;
    fn read(fd: c_int, buffer: *mut c_void, size: usize) -> isize;
}

pub(super) struct Event {
    pub address: u64,
    pub write: bool,
    pub write_protect: bool,
}

pub(super) fn event(fds: [RawFd; 2]) -> io::Result<Option<Event>> {
    let mut pollfds = fds.map(|fd| PollFd {
        fd,
        events: 1,
        revents: 0,
    });
    if unsafe { poll(pollfds.as_mut_ptr(), pollfds.len(), 50) } < 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::Interrupted {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let Some(pollfd) = pollfds.iter().find(|pollfd| pollfd.revents != 0) else {
        return Ok(None);
    };
    if pollfd.revents & !1 != 0 {
        return Err(io::Error::other("native CPU guard fd closed or failed"));
    }
    let mut message = [0u8; 32];
    let count = unsafe { read(pollfd.fd, message.as_mut_ptr().cast(), message.len()) };
    if count < 0 {
        let error = io::Error::last_os_error();
        return if matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        ) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    if count != 32 || message[0] != 0x12 {
        return Err(io::Error::other("unexpected native CPU guard event"));
    }
    let flags = u64::from_ne_bytes(message[8..16].try_into().expect("flags"));
    let address = u64::from_ne_bytes(message[16..24].try_into().expect("address"));
    if flags & (2 | 4) == 0 {
        return Err(io::Error::other(
            "native CPU guard received unsupported non-minor/non-WP fault",
        ));
    }
    Ok(Some(Event {
        address: address & !(super::PAGE_SIZE - 1),
        write: flags & 1 != 0,
        write_protect: flags & 2 != 0,
    }))
}

/// Install the page write-protected *before* waking its faulting instruction.
pub(super) fn resume(fd: RawFd, address: u64) -> io::Result<()> {
    resume_impl(fd, address, true)
}

pub(super) fn resume_write(fd: RawFd, address: u64) -> io::Result<()> {
    resume_impl(fd, address, false)
}

fn resume_impl(fd: RawFd, address: u64, protected: bool) -> io::Result<()> {
    let mut request = Continue {
        start: address,
        len: super::PAGE_SIZE,
        mode: if protected { 2 } else { 0 },
        mapped: 0,
    };
    let number = ((3u64 << 30) | (32 << 16) | (0xaa << 8) | 7) as c_ulong;
    if unsafe { ioctl(fd, number, &mut request) } < 0 {
        let error = io::Error::last_os_error();
        // Another serviced event can refer to this same physical page. EEXIST
        // proves the PTE is already installed; it does not publish GPU bytes.
        if error.raw_os_error() != Some(17) {
            return Err(error);
        }
        let range = [address, super::PAGE_SIZE];
        let wake = ((2u64 << 30) | (16 << 16) | (0xaa << 8) | 2) as c_ulong;
        if unsafe { ioctl(fd, wake, range.as_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
