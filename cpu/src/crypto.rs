//! CRC32, CRC32C, AES, and SHA helpers from `runtime/simd.h`.
//!
//! The byte tables are the ones in that header. AES here is the AdvSIMD
//! instruction (SubBytes, ShiftRows, MixColumns), not a full cipher round
//! with a key schedule.

#![forbid(unsafe_code)]

use crate::simd::{lane_get, lane_set};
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

static CRC32_TAB: [u32; 256] = [
    0x00000000, 0x77073096, 0xee0e612c, 0x990951ba, 0x076dc419, 0x706af48f, 0xe963a535, 0x9e6495a3,
    0x0edb8832, 0x79dcb8a4, 0xe0d5e91e, 0x97d2d988, 0x09b64c2b, 0x7eb17cbd, 0xe7b82d07, 0x90bf1d91,
    0x1db71064, 0x6ab020f2, 0xf3b97148, 0x84be41de, 0x1adad47d, 0x6ddde4eb, 0xf4d4b551, 0x83d385c7,
    0x136c9856, 0x646ba8c0, 0xfd62f97a, 0x8a65c9ec, 0x14015c4f, 0x63066cd9, 0xfa0f3d63, 0x8d080df5,
    0x3b6e20c8, 0x4c69105e, 0xd56041e4, 0xa2677172, 0x3c03e4d1, 0x4b04d447, 0xd20d85fd, 0xa50ab56b,
    0x35b5a8fa, 0x42b2986c, 0xdbbbc9d6, 0xacbcf940, 0x32d86ce3, 0x45df5c75, 0xdcd60dcf, 0xabd13d59,
    0x26d930ac, 0x51de003a, 0xc8d75180, 0xbfd06116, 0x21b4f4b5, 0x56b3c423, 0xcfba9599, 0xb8bda50f,
    0x2802b89e, 0x5f058808, 0xc60cd9b2, 0xb10be924, 0x2f6f7c87, 0x58684c11, 0xc1611dab, 0xb6662d3d,
    0x76dc4190, 0x01db7106, 0x98d220bc, 0xefd5102a, 0x71b18589, 0x06b6b51f, 0x9fbfe4a5, 0xe8b8d433,
    0x7807c9a2, 0x0f00f934, 0x9609a88e, 0xe10e9818, 0x7f6a0dbb, 0x086d3d2d, 0x91646c97, 0xe6635c01,
    0x6b6b51f4, 0x1c6c6162, 0x856530d8, 0xf262004e, 0x6c0695ed, 0x1b01a57b, 0x8208f4c1, 0xf50fc457,
    0x65b0d9c6, 0x12b7e950, 0x8bbeb8ea, 0xfcb9887c, 0x62dd1ddf, 0x15da2d49, 0x8cd37cf3, 0xfbd44c65,
    0x4db26158, 0x3ab551ce, 0xa3bc0074, 0xd4bb30e2, 0x4adfa541, 0x3dd895d7, 0xa4d1c46d, 0xd3d6f4fb,
    0x4369e96a, 0x346ed9fc, 0xad678846, 0xda60b8d0, 0x44042d73, 0x33031de5, 0xaa0a4c5f, 0xdd0d7cc9,
    0x5005713c, 0x270241aa, 0xbe0b1010, 0xc90c2086, 0x5768b525, 0x206f85b3, 0xb966d409, 0xce61e49f,
    0x5edef90e, 0x29d9c998, 0xb0d09822, 0xc7d7a8b4, 0x59b33d17, 0x2eb40d81, 0xb7bd5c3b, 0xc0ba6cad,
    0xedb88320, 0x9abfb3b6, 0x03b6e20c, 0x74b1d29a, 0xead54739, 0x9dd277af, 0x04db2615, 0x73dc1683,
    0xe3630b12, 0x94643b84, 0x0d6d6a3e, 0x7a6a5aa8, 0xe40ecf0b, 0x9309ff9d, 0x0a00ae27, 0x7d079eb1,
    0xf00f9344, 0x8708a3d2, 0x1e01f268, 0x6906c2fe, 0xf762575d, 0x806567cb, 0x196c3671, 0x6e6b06e7,
    0xfed41b76, 0x89d32be0, 0x10da7a5a, 0x67dd4acc, 0xf9b9df6f, 0x8ebeeff9, 0x17b7be43, 0x60b08ed5,
    0xd6d6a3e8, 0xa1d1937e, 0x38d8c2c4, 0x4fdff252, 0xd1bb67f1, 0xa6bc5767, 0x3fb506dd, 0x48b2364b,
    0xd80d2bda, 0xaf0a1b4c, 0x36034af6, 0x41047a60, 0xdf60efc3, 0xa867df55, 0x316e8eef, 0x4669be79,
    0xcb61b38c, 0xbc66831a, 0x256fd2a0, 0x5268e236, 0xcc0c7795, 0xbb0b4703, 0x220216b9, 0x5505262f,
    0xc5ba3bbe, 0xb2bd0b28, 0x2bb45a92, 0x5cb36a04, 0xc2d7ffa7, 0xb5d0cf31, 0x2cd99e8b, 0x5bdeae1d,
    0x9b64c2b0, 0xec63f226, 0x756aa39c, 0x026d930a, 0x9c0906a9, 0xeb0e363f, 0x72076785, 0x05005713,
    0x95bf4a82, 0xe2b87a14, 0x7bb12bae, 0x0cb61b38, 0x92d28e9b, 0xe5d5be0d, 0x7cdcefb7, 0x0bdbdf21,
    0x86d3d2d4, 0xf1d4e242, 0x68ddb3f8, 0x1fda836e, 0x81be16cd, 0xf6b9265b, 0x6fb077e1, 0x18b74777,
    0x88085ae6, 0xff0f6a70, 0x66063bca, 0x11010b5c, 0x8f659eff, 0xf862ae69, 0x616bffd3, 0x166ccf45,
    0xa00ae278, 0xd70dd2ee, 0x4e048354, 0x3903b3c2, 0xa7672661, 0xd06016f7, 0x4969474d, 0x3e6e77db,
    0xaed16a4a, 0xd9d65adc, 0x40df0b66, 0x37d83bf0, 0xa9bcae53, 0xdebb9ec5, 0x47b2cf7f, 0x30b5ffe9,
    0xbdbdf21c, 0xcabac28a, 0x53b39330, 0x24b4a3a6, 0xbad03605, 0xcdd70693, 0x54de5729, 0x23d967bf,
    0xb3667a2e, 0xc4614ab8, 0x5d681b02, 0x2a6f2b94, 0xb40bbe37, 0xc30c8ea1, 0x5a05df1b, 0x2d02ef8d,
];

static CRC32C_TAB: [u32; 256] = [
    0x00000000, 0xf26b8303, 0xe13b70f7, 0x1350f3f4, 0xc79a971f, 0x35f1141c, 0x26a1e7e8, 0xd4ca64eb,
    0x8ad958cf, 0x78b2dbcc, 0x6be22838, 0x9989ab3b, 0x4d43cfd0, 0xbf284cd3, 0xac78bf27, 0x5e133c24,
    0x105ec76f, 0xe235446c, 0xf165b798, 0x030e349b, 0xd7c45070, 0x25afd373, 0x36ff2087, 0xc494a384,
    0x9a879fa0, 0x68ec1ca3, 0x7bbcef57, 0x89d76c54, 0x5d1d08bf, 0xaf768bbc, 0xbc267848, 0x4e4dfb4b,
    0x20bd8ede, 0xd2d60ddd, 0xc186fe29, 0x33ed7d2a, 0xe72719c1, 0x154c9ac2, 0x061c6936, 0xf477ea35,
    0xaa64d611, 0x580f5512, 0x4b5fa6e6, 0xb93425e5, 0x6dfe410e, 0x9f95c20d, 0x8cc531f9, 0x7eaeb2fa,
    0x30e349b1, 0xc288cab2, 0xd1d83946, 0x23b3ba45, 0xf779deae, 0x05125dad, 0x1642ae59, 0xe4292d5a,
    0xba3a117e, 0x4851927d, 0x5b016189, 0xa96ae28a, 0x7da08661, 0x8fcb0562, 0x9c9bf696, 0x6ef07595,
    0x417b1dbc, 0xb3109ebf, 0xa0406d4b, 0x522bee48, 0x86e18aa3, 0x748a09a0, 0x67dafa54, 0x95b17957,
    0xcba24573, 0x39c9c670, 0x2a993584, 0xd8f2b687, 0x0c38d26c, 0xfe53516f, 0xed03a29b, 0x1f682198,
    0x5125dad3, 0xa34e59d0, 0xb01eaa24, 0x42752927, 0x96bf4dcc, 0x64d4cecf, 0x77843d3b, 0x85efbe38,
    0xdbfc821c, 0x2997011f, 0x3ac7f2eb, 0xc8ac71e8, 0x1c661503, 0xee0d9600, 0xfd5d65f4, 0x0f36e6f7,
    0x61c69362, 0x93ad1061, 0x80fde395, 0x72966096, 0xa65c047d, 0x5437877e, 0x4767748a, 0xb50cf789,
    0xeb1fcbad, 0x197448ae, 0x0a24bb5a, 0xf84f3859, 0x2c855cb2, 0xdeeedfb1, 0xcdbe2c45, 0x3fd5af46,
    0x7198540d, 0x83f3d70e, 0x90a324fa, 0x62c8a7f9, 0xb602c312, 0x44694011, 0x5739b3e5, 0xa55230e6,
    0xfb410cc2, 0x092a8fc1, 0x1a7a7c35, 0xe811ff36, 0x3cdb9bdd, 0xceb018de, 0xdde0eb2a, 0x2f8b6829,
    0x82f63b78, 0x709db87b, 0x63cd4b8f, 0x91a6c88c, 0x456cac67, 0xb7072f64, 0xa457dc90, 0x563c5f93,
    0x082f63b7, 0xfa44e0b4, 0xe9141340, 0x1b7f9043, 0xcfb5f4a8, 0x3dde77ab, 0x2e8e845f, 0xdce5075c,
    0x92a8fc17, 0x60c37f14, 0x73938ce0, 0x81f80fe3, 0x55326b08, 0xa759e80b, 0xb4091bff, 0x466298fc,
    0x1871a4d8, 0xea1a27db, 0xf94ad42f, 0x0b21572c, 0xdfeb33c7, 0x2d80b0c4, 0x3ed04330, 0xccbbc033,
    0xa24bb5a6, 0x502036a5, 0x4370c551, 0xb11b4652, 0x65d122b9, 0x97baa1ba, 0x84ea524e, 0x7681d14d,
    0x2892ed69, 0xdaf96e6a, 0xc9a99d9e, 0x3bc21e9d, 0xef087a76, 0x1d63f975, 0x0e330a81, 0xfc588982,
    0xb21572c9, 0x407ef1ca, 0x532e023e, 0xa145813d, 0x758fe5d6, 0x87e466d5, 0x94b49521, 0x66df1622,
    0x38cc2a06, 0xcaa7a905, 0xd9f75af1, 0x2b9cd9f2, 0xff56bd19, 0x0d3d3e1a, 0x1e6dcdee, 0xec064eed,
    0xc38d26c4, 0x31e6a5c7, 0x22b65633, 0xd0ddd530, 0x0417b1db, 0xf67c32d8, 0xe52cc12c, 0x1747422f,
    0x49547e0b, 0xbb3ffd08, 0xa86f0efc, 0x5a048dff, 0x8ecee914, 0x7ca56a17, 0x6ff599e3, 0x9d9e1ae0,
    0xd3d3e1ab, 0x21b862a8, 0x32e8915c, 0xc083125f, 0x144976b4, 0xe622f5b7, 0xf5720643, 0x07198540,
    0x590ab964, 0xab613a67, 0xb831c993, 0x4a5a4a90, 0x9e902e7b, 0x6cfbad78, 0x7fab5e8c, 0x8dc0dd8f,
    0xe330a81a, 0x115b2b19, 0x020bd8ed, 0xf0605bee, 0x24aa3f05, 0xd6c1bc06, 0xc5914ff2, 0x37faccf1,
    0x69e9f0d5, 0x9b8273d6, 0x88d28022, 0x7ab90321, 0xae7367ca, 0x5c18e4c9, 0x4f48173d, 0xbd23943e,
    0xf36e6f75, 0x0105ec76, 0x12551f82, 0xe03e9c81, 0x34f4f86a, 0xc69f7b69, 0xd5cf889d, 0x27a40b9e,
    0x79b737ba, 0x8bdcb4b9, 0x988c474d, 0x6ae7c44e, 0xbe2da0a5, 0x4c4623a6, 0x5f16d052, 0xad7d5351,
];

static AES_SBOX: [u8; 256] = [
    99, 124, 119, 123, 242, 107, 111, 197, 48, 1, 103, 43, 254, 215, 171, 118, 202, 130, 201, 125,
    250, 89, 71, 240, 173, 212, 162, 175, 156, 164, 114, 192, 183, 253, 147, 38, 54, 63, 247, 204,
    52, 165, 229, 241, 113, 216, 49, 21, 4, 199, 35, 195, 24, 150, 5, 154, 7, 18, 128, 226, 235,
    39, 178, 117, 9, 131, 44, 26, 27, 110, 90, 160, 82, 59, 214, 179, 41, 227, 47, 132, 83, 209, 0,
    237, 32, 252, 177, 91, 106, 203, 190, 57, 74, 76, 88, 207, 208, 239, 170, 251, 67, 77, 51, 133,
    69, 249, 2, 127, 80, 60, 159, 168, 81, 163, 64, 143, 146, 157, 56, 245, 188, 182, 218, 33, 16,
    255, 243, 210, 205, 12, 19, 236, 95, 151, 68, 23, 196, 167, 126, 61, 100, 93, 25, 115, 96, 129,
    79, 220, 34, 42, 144, 136, 70, 238, 184, 20, 222, 94, 11, 219, 224, 50, 58, 10, 73, 6, 36, 92,
    194, 211, 172, 98, 145, 149, 228, 121, 231, 200, 55, 109, 141, 213, 78, 169, 108, 86, 244, 234,
    101, 122, 174, 8, 186, 120, 37, 46, 28, 166, 180, 198, 232, 221, 116, 31, 75, 189, 139, 138,
    112, 62, 181, 102, 72, 3, 246, 14, 97, 53, 87, 185, 134, 193, 29, 158, 225, 248, 152, 17, 105,
    217, 142, 148, 155, 30, 135, 233, 206, 85, 40, 223, 140, 161, 137, 13, 191, 230, 66, 104, 65,
    153, 45, 15, 176, 84, 187, 22,
];

static AES_ISBOX: [u8; 256] = [
    82, 9, 106, 213, 48, 54, 165, 56, 191, 64, 163, 158, 129, 243, 215, 251, 124, 227, 57, 130,
    155, 47, 255, 135, 52, 142, 67, 68, 196, 222, 233, 203, 84, 123, 148, 50, 166, 194, 35, 61,
    238, 76, 149, 11, 66, 250, 195, 78, 8, 46, 161, 102, 40, 217, 36, 178, 118, 91, 162, 73, 109,
    139, 209, 37, 114, 248, 246, 100, 134, 104, 152, 22, 212, 164, 92, 204, 93, 101, 182, 146, 108,
    112, 72, 80, 253, 237, 185, 218, 94, 21, 70, 87, 167, 141, 157, 132, 144, 216, 171, 0, 140,
    188, 211, 10, 247, 228, 88, 5, 184, 179, 69, 6, 208, 44, 30, 143, 202, 63, 15, 2, 193, 175,
    189, 3, 1, 19, 138, 107, 58, 145, 17, 65, 79, 103, 220, 234, 151, 242, 207, 206, 240, 180, 230,
    115, 150, 172, 116, 34, 231, 173, 53, 133, 226, 249, 55, 232, 28, 117, 223, 110, 71, 241, 26,
    113, 29, 41, 197, 137, 111, 183, 98, 14, 170, 24, 190, 27, 252, 86, 62, 75, 198, 210, 121, 32,
    154, 219, 192, 254, 120, 205, 90, 244, 31, 221, 168, 51, 136, 7, 199, 49, 177, 18, 16, 89, 39,
    128, 236, 95, 96, 81, 127, 169, 25, 181, 74, 13, 45, 229, 122, 159, 147, 201, 156, 239, 160,
    224, 59, 77, 174, 42, 245, 176, 200, 235, 187, 60, 131, 83, 153, 97, 23, 43, 4, 126, 186, 119,
    214, 38, 225, 105, 20, 99, 85, 33, 12, 125,
];
