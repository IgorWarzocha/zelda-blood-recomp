//! Replace only a profile-qualified guest RX prefix before publishing the DSO.

mod elf;
mod maps;
mod proof;

use std::{
    fs::File,
    io::{self, Read},
    os::{fd::AsRawFd, unix::fs::FileExt},
    path::{Path, PathBuf},
    time::Instant,
};

use crate::RunError;
use maps::{Scratch, Vma};
use proof::Stamp;

const HUGE: usize = 2 * 1024 * 1024;
// One private prefix per loaded image. Bound both retained anonymous RX
// and the optional startup work independently of available RAM.
const LIMIT: usize = 16 * HUGE;
const BASE_PAGE: u64 = 4096;

struct Plan {
    sha: String,
    build_id: String,
    offset: u64,
    vaddr: usize,
    filesz: u64,
    len: usize,
}

impl Plan {
    fn read(path: &Path) -> Result<Self, Error> {
        let mut text = String::new();
        File::open(path)?.take(513).read_to_string(&mut text)?;
        let tokens: Vec<_> = text.split_ascii_whitespace().collect();
        let ["ZELDAHOT01", sha, build_id, offset, vaddr, filesz, len] = tokens.as_slice() else {
            return Err(Error::decline("invalid ordered RX sidecar"));
        };
        fn hex(s: &str, length: usize) -> bool {
            s.len() == length
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }
        if text.len() > 512 || !hex(sha, 64) || !hex(build_id, 40) {
            return Err(Error::decline("invalid ordered ELF identity"));
        }
        let number =
            |s| u64::from_str_radix(s, 16).map_err(|_| Error::decline("invalid RX geometry"));
        let offset = number(offset)?;
        let vaddr = number(vaddr)? as usize;
        let filesz = number(filesz)?;
        let len = number(len)? as usize;
        if !offset.is_multiple_of(HUGE as u64)
            || !vaddr.is_multiple_of(HUGE)
            || !(HUGE..=LIMIT).contains(&len)
            || !len.is_multiple_of(HUGE)
            || filesz <= len as u64
            || offset
                .checked_add(filesz)
                .is_none_or(|end| end > i64::MAX as u64)
        {
            return Err(Error::decline("unbounded or unaligned ordered RX prefix"));
        }
        Ok(Self {
            sha: (*sha).to_owned(),
            build_id: (*build_id).to_owned(),
            offset,
            vaddr,
            filesz,
            len,
        })
    }
}

enum Error {
    Fallback(String),
    Fatal(String),
}

impl Error {
    fn decline(detail: &str) -> Self {
        Self::Fallback(detail.into())
    }
    fn os(operation: &str) -> Self {
        Self::Fallback(format!("{operation}: {}", io::Error::last_os_error()))
    }
    fn fatal(detail: impl std::fmt::Display) -> Self {
        Self::Fatal(detail.to_string())
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Fallback(error.to_string())
    }
}

/// Caller owns this not-yet-published DSO and guarantees immutable file bytes.
pub(super) unsafe fn prepare(
    dso: &Path,
    profile: &Path,
    describe: usize,
    hash: impl FnOnce(&Path) -> io::Result<String>,
    headroom: impl Fn() -> Option<u64>,
) -> Result<(), RunError> {
    let result = (|| {
        let dso = dso.canonicalize()?;
        if dso.extension().is_none_or(|ext| ext != "so") {
            return Ok(());
        }
        let sidecar = dso.with_extension("so.hot-rx");
        match sidecar.symlink_metadata() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
            Ok(meta) if !meta.is_file() => {
                return Err(Error::decline("not a regular hot-RX sidecar"));
            }
            Ok(_) => {}
        }
        unsafe { install(&dso, &sidecar, profile, describe, hash, headroom) }
    })();
    match result {
        Ok(()) => Ok(()),
        Err(Error::Fallback(reason)) => {
            eprintln!("guest-hot-text: ordinary RX ({reason})");
            Ok(())
        }
        Err(Error::Fatal(reason)) => Err(RunError::Load(format!(
            "hot RX ownership lost before guest publication: {reason}"
        ))),
    }
}

fn ordinary_requested() -> Result<bool, Error> {
    if std::env::var_os("ZELDA_GUEST_ORDINARY_RX").as_deref() == Some("1".as_ref()) {
        return Ok(true);
    }
    let status = std::fs::read_to_string("/proc/self/status")?;
    let tracer = status
        .lines()
        .find_map(|s| s.strip_prefix("TracerPid:"))
        .and_then(|s| s.trim().parse::<u32>().ok())
        .ok_or_else(|| Error::decline("unavailable debugger status"))?;
    Ok(tracer != 0)
}

fn require_headroom(available: Option<u64>, required: usize) -> Result<u64, Error> {
    let available = available.ok_or_else(|| Error::decline("host memory headroom unavailable"))?;
    if available < required as u64 {
        return Err(Error::Fallback(format!(
            "hot RX staging needs {required} bytes of headroom, only {available} available"
        )));
    }
    Ok(available)
}

unsafe fn install(
    dso: &Path,
    sidecar: &Path,
    profile: &Path,
    describe: usize,
    hash: impl FnOnce(&Path) -> io::Result<String>,
    headroom: impl Fn() -> Option<u64>,
) -> Result<(), Error> {
    if ordinary_requested()? {
        return Err(Error::decline(
            "ordinary mapping requested by launch or active debugger",
        ));
    }
    if unsafe { libc::sysconf(libc::_SC_PAGESIZE) } != BASE_PAGE as libc::c_long {
        return Err(Error::decline("unexpected Linux base page size"));
    }
    let plan = Plan::read(sidecar)?;
    let file = File::open(dso)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() < plan.offset + plan.filesz {
        return Err(Error::decline("not the retained regular ELF"));
    }
    elf::validate(&file, &plan)?;
    let fd = file.as_raw_fd();
    let stamp = Stamp::from_metadata(&metadata);
    // Verify the pinned inode, never a second lookup of the launch path.
    let verified = Instant::now();
    let pinned = PathBuf::from(format!("/proc/self/fd/{fd}"));
    if !proof::verify(profile, &file, &pinned, &plan.sha, stamp, hash)? {
        return Err(Error::decline(
            "DSO SHA-256 does not match the ordered sidecar",
        ));
    }
    let verify_us = verified.elapsed().as_micros();
    let staging = Instant::now();
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    if unsafe { libc::dladdr(describe as *const _, &mut info) } == 0 {
        return Err(Error::decline("guest loader object unavailable"));
    }
    let Some(start) = info.dli_fbase.addr().checked_add(plan.vaddr) else {
        return Err(Error::decline("invalid ELF load bias"));
    };
    let rounded = plan.filesz.next_multiple_of(BASE_PAGE) as usize;
    let Some(map_end) = start.checked_add(rounded) else {
        return Err(Error::decline("invalid live RX extent"));
    };
    let end = start + plan.len;
    let geometry = |m: &Vma| m.start == start && m.end == map_end && m.offset == plan.offset;
    let before = maps::snapshot()?
        .into_iter()
        .find(geometry)
        .ok_or_else(|| Error::decline("no live VMA for the ordered RX segment"))?;
    if !start.is_multiple_of(HUGE)
        || !(start..map_end).contains(&describe)
        || !before.owns_file(&metadata)?
    {
        return Err(Error::decline(
            "live executable VMA does not match the ordered ELF",
        ));
    }
    let original = |m: &Vma| geometry(m) && m.same_file_rx(&before);
    // A retained proof may leave the file cold. Bound its prefix faults,
    // populated base pages and replacement without relying on cache reclaim.
    // The alignment padding stays untouched.
    let staging_available = require_headroom(headroom(), 3 * plan.len)?;
    let mut scratch = Scratch::new(plan.len)?;
    file.read_exact_at(scratch.bytes_mut(), plan.offset)?;
    // Only file-identical immutable instructions may move. A relocated text
    // byte, software breakpoint, or replaced file invalidates admission.
    let live = unsafe { std::slice::from_raw_parts(start as *const u8, plan.len) };
    if scratch.bytes_mut() != live || Stamp::from_metadata(&file.metadata()?) != stamp {
        return Err(Error::decline(
            "live RX bytes differ from the retained file",
        ));
    }
    let collapse_available = require_headroom(headroom(), plan.len)?;
    scratch.seal_and_collapse()?;
    if !maps::snapshot()?
        .iter()
        .any(|m| m.named_rx(scratch.start, scratch.start + plan.len) && m.huge == plan.len)
    {
        return Err(Error::decline("staging VMA has no complete 2 MiB backing"));
    }
    if ordinary_requested()?
        || !maps::snapshot()?.iter().any(original)
        || Stamp::from_metadata(&file.metadata()?) != stamp
    {
        return Err(Error::decline(
            "original RX ownership changed before replacement",
        ));
    }
    // Linux may unmap the destination even on MREMAP_FIXED failure. From
    // this point, a plain error-to-fallback conversion would be unsound.
    let moved = unsafe { scratch.move_to(start) };
    let live = maps::snapshot().map_err(Error::fatal)?;
    let suffix = live.iter().any(|m| {
        m.start == end
            && m.end == map_end
            && m.offset == plan.offset + plan.len as u64
            && m.same_file_rx(&before)
    });
    if let Err(error) = moved {
        if !live.iter().any(original) {
            if !suffix || live.iter().any(|m| m.start < end && m.end > start) {
                return Err(Error::fatal("unexpected VMA in failed move destination"));
            }
            unsafe { maps::restore(fd, start, plan.len, plan.offset, false) }
                .map_err(Error::fatal)?;
        }
        return Err(Error::Fallback(format!(
            "fixed move failed (original RX restored): {error}"
        )));
    }
    let own = live.iter().find(|m| m.named_rx(start, end));
    if !suffix || own.is_none() {
        return Err(Error::fatal(
            "moved prefix or original suffix not accounted for",
        ));
    }
    if own.is_some_and(|m| m.huge != plan.len) {
        unsafe { maps::restore(fd, start, plan.len, plan.offset, true) }.map_err(Error::fatal)?;
        return Err(Error::decline(
            "move split the huge pages (original RX restored)",
        ));
    }
    eprintln!(
        "guest-hot-text: active sha256={} build_id={} start={:#x} end={:#x} file_offset={:#x} elf_vaddr={:#x} anon_huge_bytes={} verify_us={verify_us} staging_us={} staging_headroom_bytes={staging_available} collapse_headroom_bytes={collapse_available}",
        plan.sha,
        plan.build_id,
        start,
        end,
        plan.offset,
        plan.vaddr,
        plan.len,
        staging.elapsed().as_micros(),
    );
    Ok(())
}
