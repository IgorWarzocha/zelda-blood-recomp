//! Safe Rust wrapper around Blood `cpu_crypto` (scalar-only, zero `_setjmp` trap guards).

use crate::ensure_thread;

unsafe extern "C" {
    fn zb_cpu_crc32(acc: u32, value: u64, bytes: i32) -> u32;
    fn zb_cpu_crc32c(acc: u32, value: u64, bytes: i32) -> u32;
    fn zb_cpu_aes(
        op: i32,
        d_lo: u64,
        d_hi: u64,
        n_lo: u64,
        n_hi: u64,
        out_lo: *mut u64,
        out_hi: *mut u64,
    );
    fn zb_cpu_sha1hash(
        op: i32,
        d_lo: u64,
        d_hi: u64,
        n_w0: u32,
        m_lo: u64,
        m_hi: u64,
        out_lo: *mut u64,
        out_hi: *mut u64,
    );
    fn zb_cpu_sha256hash(
        part1: u32,
        d_lo: u64,
        d_hi: u64,
        n_lo: u64,
        n_hi: u64,
        m_lo: u64,
        m_hi: u64,
        out_lo: *mut u64,
        out_hi: *mut u64,
    );
    fn zb_cpu_sha_misc(
        op: i32,
        d_lo: u64,
        d_hi: u64,
        n_lo: u64,
        n_hi: u64,
        m_lo: u64,
        m_hi: u64,
        out_lo: *mut u64,
        out_hi: *mut u64,
    );
}

#[inline]
pub fn crc32(acc: u32, value: u64, bytes: i32) -> u32 {
    ensure_thread();
    unsafe { zb_cpu_crc32(acc, value, bytes) }
}

#[inline]
pub fn crc32c(acc: u32, value: u64, bytes: i32) -> u32 {
    ensure_thread();
    unsafe { zb_cpu_crc32c(acc, value, bytes) }
}

#[inline]
pub fn aes(op: i32, d: u128, n: u128) -> u128 {
    ensure_thread();
    let (mut lo, mut hi) = (0u64, 0u64);
    unsafe {
        zb_cpu_aes(
            op,
            d as u64,
            (d >> 64) as u64,
            n as u64,
            (n >> 64) as u64,
            &mut lo,
            &mut hi,
        );
    }
    u128::from(lo) | (u128::from(hi) << 64)
}

#[inline]
pub fn sha1hash(op: i32, d: u128, n_w0: u32, m: u128) -> u128 {
    ensure_thread();
    let (mut lo, mut hi) = (0u64, 0u64);
    unsafe {
        zb_cpu_sha1hash(
            op,
            d as u64,
            (d >> 64) as u64,
            n_w0,
            m as u64,
            (m >> 64) as u64,
            &mut lo,
            &mut hi,
        );
    }
    u128::from(lo) | (u128::from(hi) << 64)
}

#[inline]
pub fn sha256hash(part1: bool, d: u128, n: u128, m: u128) -> u128 {
    ensure_thread();
    let (mut lo, mut hi) = (0u64, 0u64);
    unsafe {
        zb_cpu_sha256hash(
            u32::from(part1),
            d as u64,
            (d >> 64) as u64,
            n as u64,
            (n >> 64) as u64,
            m as u64,
            (m >> 64) as u64,
            &mut lo,
            &mut hi,
        );
    }
    u128::from(lo) | (u128::from(hi) << 64)
}

#[inline]
pub fn sha_misc(op: i32, d: u128, n: u128, m: u128) -> u128 {
    ensure_thread();
    let (mut lo, mut hi) = (0u64, 0u64);
    unsafe {
        zb_cpu_sha_misc(
            op,
            d as u64,
            (d >> 64) as u64,
            n as u64,
            (n >> 64) as u64,
            m as u64,
            (m >> 64) as u64,
            &mut lo,
            &mut hi,
        );
    }
    u128::from(lo) | (u128::from(hi) << 64)
}
