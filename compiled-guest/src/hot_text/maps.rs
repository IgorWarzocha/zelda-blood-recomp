use std::{ffi::c_void, fs::Metadata, io, os::unix::fs::MetadataExt, ptr};

use super::{Error, HUGE};

pub(super) const NAME: &str = "[anon:zelda-guest-hot-rx]";
const RX: i32 = libc::PROT_READ | libc::PROT_EXEC;

pub(super) struct Vma {
    pub start: usize,
    pub end: usize,
    pub offset: u64,
    pub huge: usize,
    perms: String,
    major: u32,
    minor: u32,
    inode: u64,
    name: String,
}

impl Vma {
    fn parse(line: &str) -> Option<Self> {
        let mut f = line.split_ascii_whitespace();
        let (lo, hi) = f.next()?.split_once('-')?;
        let perms = f.next()?.to_owned();
        let offset = u64::from_str_radix(f.next()?, 16).ok()?;
        let (major, minor) = f.next()?.split_once(':')?;
        Some(Self {
            start: usize::from_str_radix(lo, 16).ok()?,
            end: usize::from_str_radix(hi, 16).ok()?,
            offset,
            huge: 0,
            perms,
            major: u32::from_str_radix(major, 16).ok()?,
            minor: u32::from_str_radix(minor, 16).ok()?,
            inode: f.next()?.parse().ok()?,
            name: f.next().unwrap_or("").to_owned(),
        })
    }

    pub fn owns_file(&self, file: &Metadata) -> io::Result<bool> {
        if self.perms != "r-xp" || self.inode != file.ino() {
            return Ok(false);
        }
        // Btrfs's superblock device in smaps can differ from stat's
        // subvolume device. Bind the actual map_files owner to the pinned fd.
        let owner = std::fs::read_link(format!(
            "/proc/self/map_files/{:x}-{:x}",
            self.start, self.end,
        ))?;
        let owner = std::fs::metadata(owner)?;
        Ok(owner.ino() == file.ino() && owner.dev() == file.dev())
    }

    pub fn same_file_rx(&self, before: &Self) -> bool {
        self.perms == "r-xp"
            && self.inode == before.inode
            && self.major == before.major
            && self.minor == before.minor
    }

    pub fn named_rx(&self, start: usize, end: usize) -> bool {
        self.start == start
            && self.end == end
            && self.perms == "r-xp"
            && self.inode == 0
            && self.name == NAME
    }
}

pub(super) fn snapshot() -> io::Result<Vec<Vma>> {
    let mut maps: Vec<Vma> = Vec::new();
    for line in std::fs::read_to_string("/proc/self/smaps")?.lines() {
        if let Some(map) = Vma::parse(line) {
            maps.push(map);
        } else if let Some(value) = line.strip_prefix("AnonHugePages:")
            && let Some(map) = maps.last_mut()
        {
            map.huge = value
                .split_ascii_whitespace()
                .next()
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|kib| kib.checked_mul(1024))
                .unwrap_or(0);
        }
    }
    Ok(maps)
}

pub(super) struct Scratch {
    base: usize,
    span: usize,
    pub start: usize,
    len: usize,
    moved: bool,
}

impl Scratch {
    pub fn new(len: usize) -> Result<Self, Error> {
        let span = len + HUGE;
        let raw = unsafe {
            libc::mmap(
                ptr::null_mut(),
                span,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return Err(Error::os("allocate private staging"));
        }
        let base = raw.addr();
        Ok(Self {
            base,
            span,
            start: base.next_multiple_of(HUGE),
            len,
            moved: false,
        })
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // Only used before the staging VMA is sealed.
        unsafe { std::slice::from_raw_parts_mut(self.start as *mut u8, self.len) }
    }

    pub fn seal_and_collapse(&mut self) -> Result<(), Error> {
        let addr = self.start as *mut c_void;
        if unsafe { libc::mprotect(addr, self.len, RX) } != 0 {
            return Err(Error::os("seal staging RX"));
        }
        if unsafe {
            libc::prctl(
                libc::PR_SET_VMA,
                libc::PR_SET_VMA_ANON_NAME,
                self.start,
                self.len,
                c"zelda-guest-hot-rx".as_ptr(),
            )
        } != 0
        {
            return Err(Error::os("name staging RX"));
        }
        if unsafe { libc::madvise(addr, self.len, libc::MADV_COLLAPSE) } != 0 {
            return Err(Error::os("collapse staging RX"));
        }
        Ok(())
    }

    /// Caller owns the destination and can restore its original file VMA.
    pub unsafe fn move_to(&mut self, dest: usize) -> io::Result<()> {
        let result = unsafe {
            libc::mremap(
                self.start as *mut c_void,
                self.len,
                self.len,
                libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED,
                dest as *mut c_void,
            )
        };
        if result == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        self.moved = true;
        Ok(())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let unmap = |start, len| {
            if len != 0 {
                unsafe { libc::munmap(start as *mut c_void, len) };
            }
        };
        if self.moved {
            unmap(self.base, self.start - self.base);
            let tail = self.start + self.len;
            unmap(tail, self.base + self.span - tail);
        } else {
            unmap(self.base, self.span);
        }
    }
}

/// Restore the original bytes at their original file offset and virtual address.
/// The caller may replace only a verified range it exclusively owns.
pub(super) unsafe fn restore(
    fd: i32,
    addr: usize,
    len: usize,
    file_offset: u64,
    replace: bool,
) -> io::Result<()> {
    let fixed = if replace {
        libc::MAP_FIXED
    } else {
        libc::MAP_FIXED_NOREPLACE
    };
    let result = unsafe {
        libc::mmap(
            addr as *mut c_void,
            len,
            RX,
            libc::MAP_PRIVATE | fixed,
            fd,
            file_offset as i64,
        )
    };
    if result == libc::MAP_FAILED {
        Err(io::Error::last_os_error())
    } else if result.addr() != addr {
        unsafe { libc::munmap(result, len) };
        Err(io::Error::other(
            "kernel did not honor the original address",
        ))
    } else {
        Ok(())
    }
}
