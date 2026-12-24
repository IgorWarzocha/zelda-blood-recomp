//! Safe Rust bridge to `libzelda_blood.a`.
//!
//! All foreign-thread runtime registration and trap inspection live here so
//! domain crates and `host` stay clean of raw `extern "C"` boilerplate.

use std::ffi::CStr;
use std::os::raw::c_char;

unsafe extern "C" {
    fn blood_thread_enter() -> i32;
    fn blood_thread_leave();
    fn blood_last_trap_code() -> i32;
    fn blood_last_trap_msg() -> *const c_char;
    fn zb_abi_version() -> u32;
}

struct ThreadGuard;

impl ThreadGuard {
    #[inline]
    fn enter() -> Self {
        // SAFETY: Registers this foreign OS thread's exit hook with Blood's
        // staticlib runtime once per thread. Paired with `blood_thread_leave`
        // in `Drop` when the thread exits.
        let rc = unsafe { blood_thread_enter() };
        debug_assert_eq!(rc, 0, "blood_thread_enter failed with {rc}");
        Self
    }
}

impl Drop for ThreadGuard {
    fn drop(&mut self) {
        // SAFETY: Pairs with `blood_thread_enter` on the same OS thread.
        unsafe { blood_thread_leave() };
    }
}

thread_local! {
    static THREAD_GUARD: ThreadGuard = ThreadGuard::enter();
}

/// Ensures the calling OS thread is registered with the Blood runtime.
///
/// Cheap TLS fast path after first touch on a thread.
#[inline(always)]
pub fn ensure_thread() {
    THREAD_GUARD.with(|_| ());
}

/// Returns the last Blood trap code and message on the calling thread, if any.
#[cold]
pub fn last_trap() -> Option<(i32, String)> {
    // SAFETY: Queries thread-local trap state owned by Blood's staticlib runtime.
    let code = unsafe { blood_last_trap_code() };
    if code == 0 {
        return None;
    }
    let msg = unsafe {
        let ptr = blood_last_trap_msg();
        if ptr.is_null() {
            String::new()
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    };
    Some((code, msg))
}

/// Asserts no Blood trap fired on the calling thread (debug builds only).
#[inline(always)]
pub fn debug_check_trap(context: &str) {
    if cfg!(debug_assertions)
        && let Some((code, msg)) = last_trap()
    {
        panic!("blood trap in {context}: code={code} msg={msg}");
    }
}

/// Always asserts no Blood trap fired on the calling thread.
#[inline(always)]
pub fn check_trap(context: &str) {
    // SAFETY: Queries thread-local trap code (0 on success).
    let code = unsafe { blood_last_trap_code() };
    if code != 0 {
        let msg = last_trap().map(|(_, m)| m).unwrap_or_default();
        panic!("blood trap in {context}: code={code} msg={msg}");
    }
}

/// Returns the ABI version compiled into `libzelda_blood.a`.
pub fn abi_version() -> u32 {
    ensure_thread();
    // SAFETY: Pure C-ABI query with no pointers or aliasing constraints.
    let v = unsafe { zb_abi_version() };
    check_trap("zb_abi_version");
    v
}

pub mod audio_dsp;
pub mod cfg;
pub mod cpu_crypto;
pub mod cpu_fp;
pub mod hazards;
pub mod map_index;
pub mod memory_regions;
pub mod rt_module;
pub mod shader_banks;
pub mod tiling;
