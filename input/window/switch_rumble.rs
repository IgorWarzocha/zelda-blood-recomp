//! Switch HD rumble packet for a Pro Controller or Joy-Con.
//!
//! Amplitude tables and the neutral value are from SDL 3.4
//! `EncodeRumbleHighAmplitude`, `EncodeRumbleLowAmplitude`, `SetNeutralRumble`,
//! and `EncodeRumble` (`src/joystick/hidapi/SDL_hidapi_switch.c`). That code is
//! Copyright (C) 1997-2025 Sam Lantinga <slouken@libsdl.org>, contributed by
//! Valve Corporation, under the zlib licence. The notice is kept below.
//! Frequency bytes are computed from Hz; SDL uses fixed values. Frequency
//! codes follow dekuNukem's `rumble_data_table.md`.
//!
//! Altered from SDL: the tables are lookups, and each band's frequency is the
//! game's Hz. Upstream of this shape: dkb-pc-recomp
//! `2bd3be705bdc7188e4fa6a7555da5326201af636`.

// This software is provided 'as-is', without any express or implied warranty.
// In no event will the authors be held liable for any damages arising from
// the use of this software.
//
// Permission is granted to anyone to use this software for any purpose,
// including commercial applications, and to alter it and redistribute it
// freely, subject to the following restrictions:
//
// 1. The origin of this software must not be misrepresented; you must not
//    claim that you wrote the original software. If you use this software in
//    a product, an acknowledgment in the product documentation would be
//    appreciated but is not required.
// 2. Altered source versions must be plainly marked as such, and must not be
//    misrepresented as being the original software.
// 3. This notice may not be removed or altered from any source distribution.

const HIGH_AMP: [[u16; 2]; 101] = [
    [0, 0x0],
    [514, 0x2],
    [775, 0x4],
    [921, 0x6],
    [1096, 0x8],
    [1303, 0x0a],
    [1550, 0x0c],
    [1843, 0x0e],
    [2192, 0x10],
    [2606, 0x12],
    [3100, 0x14],
    [3686, 0x16],
    [4383, 0x18],
    [5213, 0x1a],
    [6199, 0x1c],
    [7372, 0x1e],
    [7698, 0x20],
    [8039, 0x22],
    [8395, 0x24],
    [8767, 0x26],
    [9155, 0x28],
    [9560, 0x2a],
    [9984, 0x2c],
    [10426, 0x2e],
    [10887, 0x30],
    [11369, 0x32],
    [11873, 0x34],
    [12398, 0x36],
    [12947, 0x38],
    [13520, 0x3a],
    [14119, 0x3c],
    [14744, 0x3e],
    [15067, 0x40],
    [15397, 0x42],
    [15734, 0x44],
    [16079, 0x46],
    [16431, 0x48],
    [16790, 0x4a],
    [17158, 0x4c],
    [17534, 0x4e],
    [17918, 0x50],
    [18310, 0x52],
    [18711, 0x54],
    [19121, 0x56],
    [19540, 0x58],
    [19967, 0x5a],
    [20405, 0x5c],
    [20851, 0x5e],
    [21308, 0x60],
    [21775, 0x62],
    [22251, 0x64],
    [22739, 0x66],
    [23236, 0x68],
    [23745, 0x6a],
    [24265, 0x6c],
    [24797, 0x6e],
    [25340, 0x70],
    [25894, 0x72],
    [26462, 0x74],
    [27041, 0x76],
    [27633, 0x78],
    [28238, 0x7a],
    [28856, 0x7c],
    [29488, 0x7e],
    [30134, 0x80],
    [30794, 0x82],
    [31468, 0x84],
    [32157, 0x86],
    [32861, 0x88],
    [33581, 0x8a],
    [34316, 0x8c],
    [35068, 0x8e],
    [35836, 0x90],
    [36620, 0x92],
    [37422, 0x94],
    [38242, 0x96],
    [39079, 0x98],
    [39935, 0x9a],
    [40809, 0x9c],
    [41703, 0x9e],
    [42616, 0xa0],
    [43549, 0xa2],
    [44503, 0xa4],
    [45477, 0xa6],
    [46473, 0xa8],
    [47491, 0xaa],
    [48531, 0xac],
    [49593, 0xae],
    [50679, 0xb0],
    [51789, 0xb2],
    [52923, 0xb4],
    [54082, 0xb6],
    [55266, 0xb8],
    [56476, 0xba],
    [57713, 0xbc],
    [58977, 0xbe],
    [60268, 0xc0],
    [61588, 0xc2],
    [62936, 0xc4],
    [64315, 0xc6],
    [65535, 0xc8],
];

const LOW_AMP: [[u16; 2]; 101] = [
    [0, 0x0040],
    [514, 0x8040],
    [775, 0x0041],
    [921, 0x8041],
    [1096, 0x0042],
    [1303, 0x8042],
    [1550, 0x0043],
    [1843, 0x8043],
    [2192, 0x0044],
    [2606, 0x8044],
    [3100, 0x0045],
    [3686, 0x8045],
    [4383, 0x0046],
    [5213, 0x8046],
    [6199, 0x0047],
    [7372, 0x8047],
    [7698, 0x0048],
    [8039, 0x8048],
    [8395, 0x0049],
    [8767, 0x8049],
    [9155, 0x004a],
    [9560, 0x804a],
    [9984, 0x004b],
    [10426, 0x804b],
    [10887, 0x004c],
    [11369, 0x804c],
    [11873, 0x004d],
    [12398, 0x804d],
    [12947, 0x004e],
    [13520, 0x804e],
    [14119, 0x004f],
    [14744, 0x804f],
    [15067, 0x0050],
    [15397, 0x8050],
    [15734, 0x0051],
    [16079, 0x8051],
    [16431, 0x0052],
    [16790, 0x8052],
    [17158, 0x0053],
    [17534, 0x8053],
    [17918, 0x0054],
    [18310, 0x8054],
    [18711, 0x0055],
    [19121, 0x8055],
    [19540, 0x0056],
    [19967, 0x8056],
    [20405, 0x0057],
    [20851, 0x8057],
    [21308, 0x0058],
    [21775, 0x8058],
    [22251, 0x0059],
    [22739, 0x8059],
    [23236, 0x005a],
    [23745, 0x805a],
    [24265, 0x005b],
    [24797, 0x805b],
    [25340, 0x005c],
    [25894, 0x805c],
    [26462, 0x005d],
    [27041, 0x805d],
    [27633, 0x005e],
    [28238, 0x805e],
    [28856, 0x005f],
    [29488, 0x805f],
    [30134, 0x0060],
    [30794, 0x8060],
    [31468, 0x0061],
    [32157, 0x8061],
    [32861, 0x0062],
    [33581, 0x8062],
    [34316, 0x0063],
    [35068, 0x8063],
    [35836, 0x0064],
    [36620, 0x8064],
    [37422, 0x0065],
    [38242, 0x8065],
    [39079, 0x0066],
    [39935, 0x8066],
    [40809, 0x0067],
    [41703, 0x8067],
    [42616, 0x0068],
    [43549, 0x8068],
    [44503, 0x0069],
    [45477, 0x8069],
    [46473, 0x006a],
    [47491, 0x806a],
    [48531, 0x006b],
    [49593, 0x806b],
    [50679, 0x006c],
    [51789, 0x806c],
    [52923, 0x006d],
    [54082, 0x806d],
    [55266, 0x006e],
    [56476, 0x806e],
    [57713, 0x006f],
    [58977, 0x806f],
    [60268, 0x0070],
    [61588, 0x8070],
    [62936, 0x0071],
    [64315, 0x8071],
    [65535, 0x0072],
];

const NEUTRAL: [u8; 4] = [0x00, 0x01, 0x40, 0x40];

/// One side: low amplitude, low Hz, high amplitude, high Hz. Amplitudes are 0..1.
pub fn encode(side: [f32; 4]) -> [u8; 4] {
    let low = unit(side[0]);
    let high = unit(side[2]);
    let high_amp = lookup(&HIGH_AMP, amplitude_code(high)) as u8;
    let low_amp = lookup(&LOW_AMP, amplitude_code(low));
    if high_amp == 0 && low_amp == 0x0040 {
        return NEUTRAL;
    }
    let high_freq = ((freq_code(side[3], 0x60, 0xdf) - 0x60) * 4) as u16;
    let low_freq = (freq_code(side[1], 0x40, 0xbf) - 0x40) as u8;
    [
        (high_freq & 0xff) as u8,
        high_amp | ((high_freq >> 8) as u8 & 0x01),
        low_freq | ((low_amp >> 8) as u8 & 0x80),
        (low_amp & 0xff) as u8,
    ]
}

/// Ten-byte output report: type `0x10`, a counter SDL overwrites, then both sides.
pub fn packet(sides: [[f32; 4]; 2]) -> [u8; 10] {
    let left = encode(sides[0]);
    let right = encode(sides[1]);
    [
        0x10, 0, left[0], left[1], left[2], left[3], right[0], right[1], right[2], right[3],
    ]
}

fn lookup(table: &[[u16; 2]], amplitude: u16) -> u16 {
    table
        .iter()
        .find(|row| amplitude <= row[0])
        .map(|row| row[1])
        .unwrap_or(table[table.len() - 1][1])
}

fn amplitude_code(unit: f32) -> u16 {
    (unit * 65535.0).round() as u16
}

/// `round(log2(f / 10) * 32)`, clamped to the field.
fn freq_code(hz: f32, lo: i32, hi: i32) -> i32 {
    let hz = if hz > 1.0 { hz } else { 1.0 };
    let code = ((hz / 10.0).log2() * 32.0).round() as i32;
    code.clamp(lo, hi)
}

fn unit(value: f32) -> f32 {
    if value > 0.0 { value.min(1.0) } else { 0.0 }
}
