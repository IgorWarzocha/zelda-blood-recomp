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
    pub offset: u16,
    pub tid: u32,
    pub address: u64,
    pub write: bool,
    pub write_protect: bool,
    pub synchronous: bool,
}

pub(super) fn poll_events(fds: [RawFd; 2]) -> io::Result<[bool; 2]> {
    let mut pollfds = fds.map(|fd| PollFd {
        fd,
        events: 1,
        revents: 0,
    });
    if unsafe { poll(pollfds.as_mut_ptr(), pollfds.len(), 50) } < 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::Interrupted {
            Ok([false; 2])
        } else {
            Err(error)
        };
    }
    if pollfds.iter().any(|entry| entry.revents & !1 != 0) {
        return Err(io::Error::other("native CPU guard fd closed or failed"));
    }
    Ok(pollfds.map(|entry| entry.revents != 0))
}

// Take one bounded batch from the original ready context. The history owner
// must cover this nonblocking read and admission so migration cannot stand
// between dequeuing a fault and attaching it to its original registration.
pub(super) fn read_events(fd: RawFd, synchronous: bool) -> io::Result<Vec<Event>> {
    let mut messages = [0u8; 32 * 32];
    let count = unsafe { read(fd, messages.as_mut_ptr().cast(), messages.len()) };
    if count < 0 {
        let error = io::Error::last_os_error();
        if matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        ) {
            return Ok(Vec::new());
        }
        return Err(error);
    }
    if count == 0 || count as usize > messages.len() || count % 32 != 0 {
        return Err(io::Error::other("unexpected native CPU guard event size"));
    }
    messages[..count as usize]
        .chunks_exact(32)
        .map(|message| decode_event(message, synchronous))
        .collect()
}

fn decode_event(message: &[u8], synchronous: bool) -> io::Result<Event> {
    if message[0] != 0x12 {
        return Err(io::Error::other("unexpected native CPU guard event"));
    }
    let flags = u64::from_ne_bytes(message[8..16].try_into().expect("flags"));
    let address = u64::from_ne_bytes(message[16..24].try_into().expect("address"));
    if flags & (2 | 4) == 0 {
        return Err(io::Error::other(
            "native CPU guard received unsupported non-minor/non-WP fault",
        ));
    }
    Ok(Event {
        offset: (address % super::PAGE_SIZE) as u16,
        tid: u32::from_ne_bytes(message[24..28].try_into().expect("pagefault ptid")),
        address: address & !(super::PAGE_SIZE - 1),
        write: flags & 1 != 0,
        write_protect: flags & 2 != 0,
        synchronous,
    })
}

/// Install the page write-protected *before* waking its faulting instruction.
pub(super) fn resume(fd: RawFd, address: u64) -> io::Result<()> {
    resume_impl(fd, address, true)
}

pub(super) fn resume_write(fd: RawFd, address: u64) -> io::Result<()> {
    resume_impl(fd, address, false)
}

fn resume_impl(fd: RawFd, address: u64, protected: bool) -> io::Result<()> {
    if let Err(error) = install(fd, address, super::PAGE_SIZE, protected) {
        // A serviced duplicate can already have a PTE but still need a wake.
        if error.raw_os_error() != Some(17) {
            return Err(error);
        }
        wake(fd, address, super::PAGE_SIZE)?;
    }
    Ok(())
}

pub(super) fn wake(fd: RawFd, start: u64, len: u64) -> io::Result<()> {
    let range = [start, len];
    let request = ((2u64 << 30) | (16 << 16) | (0xaa << 8) | 2) as c_ulong;
    if unsafe { ioctl(fd, request, range.as_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Only the faulting prefix is mandatory. Crossing a VMA boundary or a hole
/// can reject a longer CONTINUE even when its first page is admissible.
pub(super) fn resume_run(fd: RawFd, start: u64, len: u64) -> io::Result<u64> {
    match install(fd, start, len, true) {
        Ok(count) if count != 0 => Ok(count),
        _ => {
            resume(fd, start)?;
            Ok(super::PAGE_SIZE)
        }
    }
}

fn install(fd: RawFd, address: u64, len: u64, protected: bool) -> io::Result<u64> {
    let mut request = Continue {
        start: address,
        len,
        mode: if protected { 2 } else { 0 },
        mapped: 0,
    };
    let number = ((3u64 << 30) | (32 << 16) | (0xaa << 8) | 7) as c_ulong;
    let result = unsafe { ioctl(fd, number, &mut request) };
    if result < 0 && request.mapped <= 0 {
        return Err(io::Error::last_os_error());
    }
    // CONTINUE reports a successfully installed prefix in mapped even when
    // EAGAIN says the full range could not be installed. Preserve that progress.
    let mapped = request.mapped as u64;
    if mapped == 0 || mapped > len || mapped % super::PAGE_SIZE != 0 {
        return Err(io::Error::other("invalid UFFDIO_CONTINUE byte count"));
    }
    Ok(mapped)
}
