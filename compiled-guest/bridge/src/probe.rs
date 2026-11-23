//! Optional live FP-lane census; same file layout as the migration control.
use std::{
    ptr,
    sync::atomic::{AtomicPtr, AtomicU64, Ordering},
};

const ROUTES: usize = 6;
const SHAPES: usize = 3;
const OPS: usize = 15;
const MASKS: usize = 16;

#[repr(C)]
struct Probe {
    magic: [u8; 8],
    div_census: u64,
    rows: [[[[AtomicU64; MASKS]; OPS]; SHAPES]; ROUTES],
}

const _: () = assert!(size_of::<Probe>() == 8 * (2 + ROUTES * SHAPES * OPS * MASKS));
static PROBE: AtomicPtr<Probe> = AtomicPtr::new(ptr::null_mut());

#[used]
#[unsafe(link_section = ".init_array")]
static OPEN: unsafe extern "C" fn() = open;

#[used]
#[unsafe(link_section = ".fini_array")]
static CLOSE: unsafe extern "C" fn() = close;

unsafe extern "C" fn open() {
    let path = libc::getenv(c"ZELDA_CG_FP_LANES".as_ptr());
    if path.is_null() || *path == 0 {
        return;
    }
    let fd = libc::open(
        path,
        libc::O_RDWR | libc::O_CLOEXEC | libc::O_CREAT | libc::O_EXCL,
        0o600 as libc::mode_t,
    );
    if fd < 0 {
        libc::perror(c"ZELDA_CG_FP_LANES open".as_ptr());
        return;
    }
    if libc::ftruncate(fd, size_of::<Probe>() as libc::off_t) == 0 {
        let mapping = libc::mmap(
            ptr::null_mut(),
            size_of::<Probe>(),
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            0,
        );
        if mapping == libc::MAP_FAILED {
            libc::perror(c"ZELDA_CG_FP_LANES mmap".as_ptr());
        } else {
            let probe = mapping.cast::<Probe>();
            (*probe).div_census = 1;
            (*probe).magic = *b"CGFPLN1\0";
            PROBE.store(probe, Ordering::Release);
        }
    } else {
        libc::perror(c"ZELDA_CG_FP_LANES size".as_ptr());
    }
    libc::close(fd);
}

unsafe extern "C" fn close() {
    let probe = PROBE.swap(ptr::null_mut(), Ordering::AcqRel);
    if !probe.is_null() {
        libc::munmap(probe.cast(), size_of::<Probe>());
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_fp_lane_observe(route: u32, shape: u32, op: u32, mask: u32) {
    let probe = PROBE.load(Ordering::Acquire);
    if !probe.is_null() {
        (*probe).rows[route as usize][shape as usize][op as usize][mask as usize]
            .fetch_add(1, Ordering::Relaxed);
    }
}
