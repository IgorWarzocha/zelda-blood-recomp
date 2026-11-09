//! Asynchronous userfaultfd write protection (Linux 6.7). Without it,
//! [`written_pages`] reports the range as untracked.

use std::sync::atomic::{AtomicI32, Ordering};

use super::table;
use crate::{Address, Result, os};

const WRITTEN: u64 = 1 << 1;
const PRESENT: u64 = 1 << 3;
const SWAPPED: u64 = 1 << 4;
const PFNZERO: u64 = 1 << 5;
const WP_MATCHING: u64 = 1 << 0;
const CHECK_ASYNC: u64 = 1 << 1;
const UFFD_API: u64 = 170;
const WP_ASYNC: u64 = 1 << 15;
const WP_UNPOPULATED: u64 = 1 << 13;
const USER_MODE_ONLY: libc::c_int = 1;
const REGISTER_WP: u64 = 1 << 1;

static WW: AtomicI32 = AtomicI32::new(-1);
static PM: AtomicI32 = AtomicI32::new(-1);

pub(crate) fn open() {
    if WW.load(Ordering::Acquire) >= 0 || PM.load(Ordering::Acquire) >= 0 {
        return;
    }
    let fd = unsafe {
        libc::syscall(
            libc::SYS_userfaultfd,
            libc::O_CLOEXEC | libc::O_NONBLOCK | USER_MODE_ONLY,
        )
    };
    if fd < 0 {
        note("no asynchronous userfaultfd write protection");
        return;
    }
    let mut api = UffdioApi {
        api: UFFD_API,
        features: WP_ASYNC | WP_UNPOPULATED,
        ioctls: 0,
    };
    if unsafe {
        libc::ioctl(
            fd as libc::c_int,
            iowr(0xAA, 0x3F, std::mem::size_of::<UffdioApi>() as u64) as libc::Ioctl,
            &mut api,
        )
    } != 0
    {
        note("no asynchronous userfaultfd write protection");
        unsafe { libc::close(fd as libc::c_int) };
        return;
    }
    let pm = unsafe {
        libc::open(
            c"/proc/self/pagemap".as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC,
        )
    };
    if pm < 0 {
        unsafe { libc::close(fd as libc::c_int) };
        return;
    }
    PM.store(pm, Ordering::Release);
    WW.store(fd as libc::c_int, Ordering::Release);
}

pub(crate) fn arm(addr: u64, len: u64) {
    let fd = WW.load(Ordering::Acquire);
    if fd < 0 {
        return;
    }
    let mut reg = UffdioRegister {
        start: addr,
        len,
        mode: REGISTER_WP,
        ioctls: 0,
    };
    if unsafe {
        libc::ioctl(
            fd,
            iowr(0xAA, 0, std::mem::size_of::<UffdioRegister>() as u64) as libc::Ioctl,
            &mut reg,
        )
    } != 0
    {
        let err = std::io::Error::last_os_error();
        eprintln!("platform: write watch over {addr:#x}+{len:#x} failed ({err})");
    }
}

/// Pages of a watched reservation written since the last reset, in address order.
/// `Ok(None)` when writes to the range are not tracked.
pub fn written_pages(
    addr: Address,
    len: u64,
    max_pages: usize,
    reset: bool,
) -> Result<Option<Vec<Address>>> {
    if max_pages == 0 || len == 0 {
        return Ok(Some(Vec::new()));
    }
    let pm = PM.load(Ordering::Acquire);
    if WW.load(Ordering::Acquire) < 0 || pm < 0 {
        return Ok(None);
    }
    let mut pages = Vec::new();
    let mut at = addr.raw();
    let end = addr.raw().saturating_add(len);
    let mut regions = [PageRegion {
        start: 0,
        end: 0,
        categories: 0,
    }; 256];
    while at < end && pages.len() < max_pages {
        let mut arg = PmScanArg {
            size: std::mem::size_of::<PmScanArg>() as u64,
            flags: if reset { WP_MATCHING | CHECK_ASYNC } else { 0 },
            start: at,
            end,
            walk_end: 0,
            vec: regions.as_mut_ptr() as u64,
            vec_len: 256,
            max_pages: (max_pages - pages.len()) as u64,
            category_inverted: PFNZERO,
            category_mask: WRITTEN | PFNZERO,
            category_anyof_mask: PRESENT | SWAPPED,
            return_mask: WRITTEN,
        };
        let count =
            unsafe { libc::ioctl(pm, iowr(b'f' as u64, 16, arg.size) as libc::Ioctl, &mut arg) };
        if count < 0 {
            return Ok(None);
        }
        let count = count.max(0) as usize;
        for region in regions.iter().take(count.min(regions.len())) {
            let mut page = region.start;
            while page < region.end && pages.len() < max_pages {
                pages.push(Address::from_raw(page));
                page += table::PAGE;
            }
        }
        if arg.walk_end <= at {
            break;
        }
        at = arg.walk_end;
    }
    Ok(Some(pages))
}

fn note(what: &str) {
    let err = std::io::Error::last_os_error();
    eprintln!("platform: {what} ({err}): written memory is not tracked");
}

const fn iowr(ty: u64, nr: u64, size: u64) -> u64 {
    (3 << 30) | (size << 16) | (ty << 8) | nr
}

#[repr(C)]
struct UffdioApi {
    api: u64,
    features: u64,
    ioctls: u64,
}

#[repr(C)]
struct UffdioRegister {
    start: u64,
    len: u64,
    mode: u64,
    ioctls: u64,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct PageRegion {
    start: u64,
    end: u64,
    categories: u64,
}

#[repr(C)]
struct PmScanArg {
    size: u64,
    flags: u64,
    start: u64,
    end: u64,
    walk_end: u64,
    vec: u64,
    vec_len: u64,
    max_pages: u64,
    category_inverted: u64,
    category_mask: u64,
    category_anyof_mask: u64,
    return_mask: u64,
}
