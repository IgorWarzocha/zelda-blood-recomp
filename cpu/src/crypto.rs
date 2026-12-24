//! CRC32, CRC32C, AES, and SHA helpers backed by `blood/cpu_crypto`.

#![forbid(unsafe_code)]

use crate::state::Cpu;

/// `simd_crc`. `bytes` is 1, 2, 4, or 8. The low byte of `value` is consumed first.
pub fn simd_crc(table: &[u32; 256], mut acc: u32, value: u64, bytes: i32) -> u32 {
    for i in 0..bytes {
        let byte = (value >> (8 * i)) as u8;
        acc = table[usize::from(acc as u8 ^ byte)] ^ (acc >> 8);
    }
    acc
}

/// `CRC32`.
pub fn crc32(acc: u32, value: u64, bytes: i32) -> u32 {
    blood_ffi::cpu_crypto::crc32(acc, value, bytes)
}

/// `CRC32C`.
pub fn crc32c(acc: u32, value: u64, bytes: i32) -> u32 {
    blood_ffi::cpu_crypto::crc32c(acc, value, bytes)
}

/// `sv_aes`. `op` 0 AESE, 1 AESD, 2 AESMC, 3 AESIMC.
pub fn sv_aes(cpu: &mut Cpu, op: i32, d: i32, n: i32) {
    let out = blood_ffi::cpu_crypto::aes(op, cpu.vreg(d), cpu.vreg(n));
    cpu.set_vreg(d, out);
}

/// `sv_sha1hash`. `op` 0 SHA1C, 1 SHA1P, 2 SHA1M.
pub fn sv_sha1hash(cpu: &mut Cpu, op: i32, d: i32, n: i32, m: i32) {
    let out = blood_ffi::cpu_crypto::sha1hash(op, cpu.vreg(d), cpu.vreg(n) as u32, cpu.vreg(m));
    cpu.set_vreg(d, out);
}

/// `sv_sha256hash`. `part1` selects SHA256H; otherwise SHA256H2.
pub fn sv_sha256hash(cpu: &mut Cpu, part1: bool, d: i32, n: i32, m: i32) {
    let out = blood_ffi::cpu_crypto::sha256hash(part1, cpu.vreg(d), cpu.vreg(n), cpu.vreg(m));
    cpu.set_vreg(d, out);
}

/// `sv_sha_misc`. `op` 0 SHA1SU0, 1 SHA1SU1, 2 SHA256SU0, 3 SHA256SU1, 4 SHA1H.
pub fn sv_sha_misc(cpu: &mut Cpu, op: i32, d: i32, n: i32, m: i32) {
    let out = blood_ffi::cpu_crypto::sha_misc(op, cpu.vreg(d), cpu.vreg(n), cpu.vreg(m));
    cpu.set_vreg(d, out);
}
