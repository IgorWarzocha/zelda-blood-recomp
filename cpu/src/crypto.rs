//! CRC32, CRC32C, AES, and SHA helpers from `runtime/simd.h`.
//!
//! The byte tables are the ones in that header. AES here is the AdvSIMD
//! instruction (SubBytes, ShiftRows, MixColumns), not a full cipher round
//! with a key schedule.

#![forbid(unsafe_code)]

use crate::simd_view::{lane_get, lane_set};
use crate::state::Cpu;
use crate::tables::{AES_ISBOX, AES_SBOX, CRC32C_TAB, CRC32_TAB};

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
    simd_crc(&CRC32_TAB, acc, value, bytes)
}

/// `CRC32C`.
pub fn crc32c(acc: u32, value: u64, bytes: i32) -> u32 {
    simd_crc(&CRC32C_TAB, acc, value, bytes)
}

fn xtime(value: u8) -> u8 {
    let shifted = value << 1;
    let reduce = (value >> 7).wrapping_mul(0x1b);
    shifted ^ reduce
}

fn aes_mul(value: u8, factor: u8) -> u8 {
    let x2 = xtime(value);
    let x4 = xtime(x2);
    let x8 = xtime(x4);
    x8 ^ (if factor & 4 != 0 { x4 } else { 0 })
        ^ (if factor & 2 != 0 { x2 } else { 0 })
        ^ (if factor & 1 != 0 { value } else { 0 })
}

/// `sv_aes`. `op` 0 AESE, 1 AESD, 2 AESMC, 3 AESIMC.
pub fn sv_aes(cpu: &mut Cpu, op: i32, d: i32, n: i32) {
    let mixed = if op < 2 {
        cpu.vreg(d) ^ cpu.vreg(n)
    } else {
        cpu.vreg(n)
    };
    let state = mixed.to_le_bytes();
    let mut out = [0u8; 16];
    if op == 0 {
        for i in 0..16 {
            out[i] = AES_SBOX[usize::from(state[(i + 4 * (i & 3)) & 15])];
        }
    } else if op == 1 {
        for i in 0..16 {
            out[i] = AES_ISBOX[usize::from(state[(i.wrapping_sub(4 * (i & 3))) & 15])];
        }
    } else {
        for col in 0..4 {
            let column = &state[4 * col..4 * col + 4];
            for row in 0..4 {
                let a0 = column[row];
                let a1 = column[(row + 1) & 3];
                let a2 = column[(row + 2) & 3];
                let a3 = column[(row + 3) & 3];
                out[4 * col + row] = if op == 2 {
                    xtime(a0) ^ xtime(a1) ^ a1 ^ a2 ^ a3
                } else {
                    aes_mul(a0, 14) ^ aes_mul(a1, 11) ^ aes_mul(a2, 13) ^ aes_mul(a3, 9)
                };
            }
        }
    }
    cpu.set_vreg(d, u128::from_le_bytes(out));
}

fn words(value: u128) -> [u32; 4] {
    [
        lane_get(value, 2, 0) as u32,
        lane_get(value, 2, 1) as u32,
        lane_get(value, 2, 2) as u32,
        lane_get(value, 2, 3) as u32,
    ]
}

fn store_words(cpu: &mut Cpu, index: i32, words: [u32; 4]) {
    let mut value = 0u128;
    for (lane, word) in words.into_iter().enumerate() {
        lane_set(&mut value, 2, lane as u32, u64::from(word));
    }
    cpu.set_vreg(index, value);
}

fn rol32(value: u32, shift: u32) -> u32 {
    value.rotate_left(shift)
}

fn ror32(value: u32, shift: u32) -> u32 {
    value.rotate_right(shift)
}

/// `sv_sha1hash`. `op` 0 SHA1C, 1 SHA1P, 2 SHA1M.
pub fn sv_sha1hash(cpu: &mut Cpu, op: i32, d: i32, n: i32, m: i32) {
    let mut x = words(cpu.vreg(d));
    let w = words(cpu.vreg(m));
    let mut y = lane_get(cpu.vreg(n), 2, 0) as u32;
    for round in 0..4 {
        let choice = if op == 0 {
            ((x[2] ^ x[3]) & x[1]) ^ x[3]
        } else if op == 1 {
            x[1] ^ x[2] ^ x[3]
        } else {
            (x[1] & x[2]) | ((x[1] | x[2]) & x[3])
        };
        y = y
            .wrapping_add(rol32(x[0], 5))
            .wrapping_add(choice)
            .wrapping_add(w[round]);
        x[1] = rol32(x[1], 30);
        let top = x[3];
        x[3] = x[2];
        x[2] = x[1];
        x[1] = x[0];
        x[0] = y;
        y = top;
    }
    store_words(cpu, d, x);
}

/// `sv_sha256hash`. `part1` selects SHA256H; otherwise SHA256H2.
pub fn sv_sha256hash(cpu: &mut Cpu, part1: bool, d: i32, n: i32, m: i32) {
    let (mut x, mut y) = if part1 {
        (words(cpu.vreg(d)), words(cpu.vreg(n)))
    } else {
        (words(cpu.vreg(n)), words(cpu.vreg(d)))
    };
    let w = words(cpu.vreg(m));
    for round in 0..4 {
        let choose = ((y[1] ^ y[2]) & y[0]) ^ y[2];
        let majority = (x[0] & x[1]) | ((x[0] | x[1]) & x[2]);
        let t1 = y[3]
            .wrapping_add(ror32(y[0], 6) ^ ror32(y[0], 11) ^ ror32(y[0], 25))
            .wrapping_add(choose)
            .wrapping_add(w[round]);
        x[3] = t1.wrapping_add(x[3]);
        y[3] = t1
            .wrapping_add(ror32(x[0], 2) ^ ror32(x[0], 13) ^ ror32(x[0], 22))
            .wrapping_add(majority);
        let saved = y[3];
        y[3] = y[2];
        y[2] = y[1];
        y[1] = y[0];
        y[0] = x[3];
        x[3] = x[2];
        x[2] = x[1];
        x[1] = x[0];
        x[0] = saved;
    }
    store_words(cpu, d, if part1 { x } else { y });
}

/// `sv_sha_misc`. `op` 0 SHA1SU0, 1 SHA1SU1, 2 SHA256SU0, 3 SHA256SU1, 4 SHA1H.
pub fn sv_sha_misc(cpu: &mut Cpu, op: i32, d: i32, n: i32, m: i32) {
    let a = words(cpu.vreg(d));
    let b = words(cpu.vreg(n));
    let k = words(cpu.vreg(m));
    let result = match op {
        0 => {
            let t = [a[2], a[3], b[0], b[1]];
            [
                t[0] ^ a[0] ^ k[0],
                t[1] ^ a[1] ^ k[1],
                t[2] ^ a[2] ^ k[2],
                t[3] ^ a[3] ^ k[3],
            ]
        }
        1 => {
            let t = [a[0] ^ b[1], a[1] ^ b[2], a[2] ^ b[3], a[3]];
            let mut r = [
                rol32(t[0], 1),
                rol32(t[1], 1),
                rol32(t[2], 1),
                rol32(t[3], 1),
            ];
            r[3] ^= rol32(t[0], 2);
            r
        }
        2 => {
            let t = [a[1], a[2], a[3], b[0]];
            let mut r = [0u32; 4];
            for i in 0..4 {
                r[i] = (ror32(t[i], 7) ^ ror32(t[i], 18) ^ (t[i] >> 3)).wrapping_add(a[i]);
            }
            r
        }
        3 => {
            let t0 = [b[1], b[2], b[3], k[0]];
            let mut r = [0u32; 4];
            for round in 0..4 {
                let x = if round < 2 {
                    k[round + 2]
                } else {
                    r[round - 2]
                };
                r[round] = (ror32(x, 17) ^ ror32(x, 19) ^ (x >> 10))
                    .wrapping_add(a[round])
                    .wrapping_add(t0[round]);
            }
            r
        }
        _ => {
            cpu.set_vreg(d, u128::from(rol32(b[0], 30)));
            return;
        }
    };
    store_words(cpu, d, result);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc32_bits(mut acc: u32, bytes: &[u8]) -> u32 {
        for &byte in bytes {
            acc ^= u32::from(byte);
            for _ in 0..8 {
                acc = if acc & 1 == 1 {
                    (acc >> 1) ^ 0xedb8_8320
                } else {
                    acc >> 1
                };
            }
        }
        acc
    }

    fn crc32c_bits(mut acc: u32, bytes: &[u8]) -> u32 {
        for &byte in bytes {
            acc ^= u32::from(byte);
            for _ in 0..8 {
                acc = if acc & 1 == 1 {
                    (acc >> 1) ^ 0x82f6_3b78
                } else {
                    acc >> 1
                };
            }
        }
        acc
    }

    #[test]
    fn crc_matches_the_reflected_polynomial() {
        let data = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        let mut wide = 0u64;
        for (i, byte) in data.into_iter().enumerate() {
            wide |= u64::from(byte) << (8 * i);
        }
        assert_eq!(crc32(0, wide, 8), crc32_bits(0, &data));
        assert_eq!(
            crc32c(0x1234_5678, wide, 8),
            crc32c_bits(0x1234_5678, &data)
        );
        assert_eq!(crc32(0, 0x01, 1), 0x7707_3096);
    }

    #[test]
    fn aese_of_zero_is_the_sbox_and_mix_columns_of_one() {
        let mut cpu = Cpu::new();
        sv_aes(&mut cpu, 0, 0, 1);
        assert!(cpu.vreg(0).to_le_bytes().iter().all(|byte| *byte == 0x63));

        cpu.set_vreg(1, 1);
        sv_aes(&mut cpu, 2, 0, 1);
        assert_eq!(&cpu.vreg(0).to_le_bytes()[..4], &[2, 1, 1, 3]);
    }

    #[test]
    fn sha1h_rotates_the_low_word() {
        let mut cpu = Cpu::new();
        cpu.set_vreg(2, 1);
        sv_sha_misc(&mut cpu, 4, 0, 2, 3);
        assert_eq!(cpu.vreg(0), u128::from(1u32.rotate_left(30)));
    }
}
