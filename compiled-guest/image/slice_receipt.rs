//! Standalone cold writer linked only into an explicitly instrumented DSO.
#![no_std]
use core::{
    arch::asm,
    ffi::{c_char, c_int, c_void},
    mem::MaybeUninit,
};

#[repr(C)]
struct Timespec {
    sec: i64,
    nsec: i64,
}

unsafe extern "C" {
    fn getenv(name: *const c_char) -> *const c_char;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn write(fd: c_int, data: *const c_void, len: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn clock_gettime(clock: c_int, ts: *mut Timespec) -> c_int;
    fn __errno_location() -> *mut c_int;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cg_publish_slice_receipt(snapshot: *const [u8; 80]) {
    // libc errors/status belong to the original executing guest worker.
    let (errno, mxcsr) = unsafe {
        let mut mxcsr = 0u32;
        asm!("stmxcsr [{}]", in(reg) &mut mxcsr, options(nostack, preserves_flags));
        let errno = *__errno_location();
        (errno, mxcsr)
    };
    let ok = unsafe { publish(snapshot) };
    if !ok {
        let error = b"guest slice receipt failed (check ZELDA_SLICE_RECEIPT and output path)\n";
        unsafe { write(2, error.as_ptr().cast(), error.len()) };
    }
    unsafe {
        *__errno_location() = errno;
        asm!("ldmxcsr [{}]", in(reg) &mxcsr, options(nostack, preserves_flags, readonly));
    }
}

unsafe fn publish(snapshot: *const [u8; 80]) -> bool {
    // Linux x86-64 constants; exclusive creation avoids a stale sample or
    // an existing target. One winner writes one bounded private record.
    const CLOCK_MONOTONIC: c_int = 1;
    const OUTPUT_FLAGS: c_int = 0o1 | 0o100 | 0o200 | 0o2000000;
    let path = unsafe { getenv(c"ZELDA_SLICE_RECEIPT".as_ptr()) };
    if path.is_null() {
        return false;
    }
    let mut timestamp = MaybeUninit::uninit();
    if unsafe { clock_gettime(CLOCK_MONOTONIC, timestamp.as_mut_ptr()) } != 0 {
        return false;
    }
    let time = unsafe { timestamp.assume_init() };
    let monotonic_ns = time.sec * 1_000_000_000 + time.nsec;
    let mut record = [0u8; 88];
    record[..80].copy_from_slice(unsafe { &*snapshot });
    record[80..].copy_from_slice(&monotonic_ns.to_le_bytes());
    let fd = unsafe { open(path, OUTPUT_FLAGS, 0o600 as c_int) };
    if fd < 0 {
        return false;
    }
    let bytes = unsafe { write(fd, record.as_ptr().cast(), record.len()) };
    let closed = unsafe { close(fd) };
    bytes == record.len() as isize && closed == 0
}
