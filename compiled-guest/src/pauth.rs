/*
 * ARM v8.3-PAuth Operations
 * Copyright (c) 2019 Linaro, Ltd.
 *
 * This library is free software; you can redistribute it and/or
 * modify it under the terms of the GNU Lesser General Public
 * License as published by the Free Software Foundation; either
 * version 2.1 of the License, or (at your option) any later version.
 *
 * This library is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU
 * Lesser General Public License for more details.
 *
 * You should have received a copy of the GNU Lesser General Public
 * License along with this library; if not, see <http://www.gnu.org/licenses/>.
 */

// Rust adaptation of runtime/pauth.c: QEMU v9.2.0
// target/arm/tcg/pauth_helper.c @ ae35f033b874c627d81d51070187fbf55f0bf1a7.
// Modified 2026-11-10: ported to Rust with only the zero-key QARMA5 PACGA path
// required by the lifted SDK. Full LGPL-2.1 text: `compiled-guest/LICENSE-LGPL-2.1`.

const CELL: [u8; 16] = [13, 6, 11, 0, 7, 12, 1, 10, 8, 3, 14, 5, 2, 9, 4, 15];
const INV_CELL: [u8; 16] = [3, 6, 12, 9, 14, 11, 1, 4, 8, 13, 7, 2, 5, 0, 10, 15];
const TWEAK: [u8; 16] = [4, 5, 6, 7, 11, 2, 3, 8, 12, 13, 14, 15, 0, 1, 10, 9];
const SUB: [u8; 16] = [11, 6, 8, 15, 12, 0, 9, 14, 3, 7, 4, 5, 13, 2, 1, 10];
const INV_SUB: [u8; 16] = [5, 14, 13, 8, 10, 11, 1, 9, 2, 6, 15, 0, 4, 12, 7, 3];
const RC: [u64; 5] = [
    0,
    0x1319_8a2e_0370_7344,
    0xa409_3822_299f_31d0,
    0x082e_fa98_ec4e_6c89,
    0x4528_21e6_38d0_1377,
];

fn shuffle(value: u64, permutation: &[u8; 16]) -> u64 {
    permutation.iter().enumerate().fold(0, |out, (dst, &src)| {
        out | ((value >> (4 * src)) & 15) << (4 * dst)
    })
}

fn substitute(value: u64, table: &[u8; 16]) -> u64 {
    (0..16).fold(0, |out, index| {
        out | u64::from(table[((value >> (4 * index)) & 15) as usize]) << (4 * index)
    })
}

fn tweak(value: u64, inverse: bool) -> u64 {
    let mut out = 0;
    for (dst, &src) in TWEAK.iter().enumerate() {
        let (from, to) = if inverse {
            (dst, src as usize)
        } else {
            (src as usize, dst)
        };
        let mut cell = (value >> (4 * from)) & 15;
        if (0xd894u32 >> dst) & 1 != 0 {
            cell = if inverse {
                ((cell << 1) & 15) | ((cell & 1) ^ (cell >> 3))
            } else {
                (cell >> 1) | (((cell ^ (cell >> 1)) & 1) << 3)
            };
        }
        out |= cell << (4 * to);
    }
    out
}

fn rotate(cell: u64, count: u32) -> u64 {
    ((cell << count) | (cell >> (4 - count))) & 15
}

fn multiply(value: u64) -> u64 {
    let mut out = 0;
    for b in (0..16).step_by(4) {
        let a = (value >> b) & 15;
        let d = (value >> (b + 16)) & 15;
        let h = (value >> (b + 32)) & 15;
        let l = (value >> (b + 48)) & 15;
        let t0 = rotate(h, 1) ^ rotate(d, 2) ^ rotate(a, 1);
        let t1 = rotate(l, 1) ^ rotate(d, 1) ^ rotate(a, 2);
        let t2 = rotate(l, 2) ^ rotate(h, 1) ^ rotate(a, 1);
        let t3 = rotate(l, 1) ^ rotate(h, 2) ^ rotate(d, 1);
        out |= (t3 << b) | (t2 << (b + 16)) | (t1 << (b + 32)) | (t0 << (b + 48));
    }
    out
}

/// QARMA5 with the reference runtime's fixed zero APGA key. This is not the
/// console secret key or a security boundary. Tags persist across threads and
/// nested calls so the SDK can authenticate its own setjmp/longjmp records.
pub fn pacga(data: u64, modifier: u64) -> u64 {
    let mut value = data;
    let mut running = modifier;
    for (round, constant) in RC.iter().enumerate() {
        value ^= running ^ constant;
        if round != 0 {
            value = multiply(shuffle(value, &CELL));
        }
        value = substitute(value, &SUB);
        running = tweak(running, false);
    }
    value ^= running;
    value = substitute(multiply(shuffle(value, &CELL)), &SUB);
    value = multiply(shuffle(value, &CELL));
    value = substitute(shuffle(value, &INV_CELL), &INV_SUB);
    value = shuffle(multiply(value), &INV_CELL);
    value ^= running;
    for (round, constant) in RC.iter().rev().enumerate() {
        value = substitute(value, &INV_SUB);
        if round < 4 {
            value = shuffle(multiply(value), &INV_CELL);
        }
        running = tweak(running, true);
        value ^= constant ^ running ^ 0xc0ac_29b7_c97c_50dd;
    }
    value & 0xffff_ffff_0000_0000
}
