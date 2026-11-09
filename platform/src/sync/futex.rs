//! `FUTEX_WAIT` / `FUTEX_WAKE` with `FUTEX_PRIVATE_FLAG`, as `linux.c` issues them.

const FUTEX_PRIVATE: libc::c_int = 128;

pub const WAIT: libc::c_int = 0;
pub const WAKE: libc::c_int = 1;

pub fn wait(word: *const u32, val: u32, timeout: *const libc::timespec) -> libc::c_long {
    call(word, WAIT, val, timeout)
}

pub fn wake(word: *const u32, count: u32) {
    call(word, WAKE, count, std::ptr::null());
}

fn call(
    word: *const u32,
    op: libc::c_int,
    val: u32,
    timeout: *const libc::timespec,
) -> libc::c_long {
    unsafe {
        libc::syscall(
            libc::SYS_futex,
            word,
            op | FUTEX_PRIVATE,
            val,
            timeout,
            0usize,
            0u32,
        )
    }
}
