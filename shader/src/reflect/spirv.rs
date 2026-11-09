//! Interface locations and workgroup size from the SPIR-V module.

use crate::types::{IoSlot, LOCATION_SLOTS, Locations, ScalarType, Stage};

pub(crate) struct Interface {
    pub inputs: Locations,
    pub outputs: Locations,
    pub local_size: [u32; 3],
    pub geometry_position: u32,
}

pub(crate) fn reflect_spirv(words: &[u32], stage: Stage, portable: bool) -> Interface {
    let mut interface = Interface {
        inputs: Locations::default(),
        outputs: Locations::default(),
        local_size: [1, 1, 1],
        geometry_position: 0,
    };
    if words.len() < 5 {
        return interface;
    }
    let bound = words[3].min(1 << 20) as usize;
    let mut loc = vec![0i32; bound];
    let mut packed = vec![0u8; bound];
    let mut scalar = vec![0u8; bound];
    let mut comps = vec![0u8; bound];
    let mut width = vec![0u8; bound];
    let mut span = vec![0u8; bound];
    let mut length = vec![0u8; bound];
    let mut element_span = vec![0u8; bound];
    let mut pointee = vec![0u32; bound];
    let mut posdesc = vec![0u8; bound];
    let mut poshas = vec![0u8; bound];
    let mut posvar = vec![0u8; bound];
    let mut posmember = vec![0u32; bound];
    let mut i = 5usize;
    while i < words.len() {
        let op = words[i] & 0xffff;
        let len = (words[i] >> 16) as usize;
        if len == 0 || i + len > words.len() {
            break;
        }
        let a = &words[i + 1..i + len];
        let id = if a.is_empty() { 0 } else { a[0] as usize };
        if op == 16 && a.len() >= 5 && a[1] == 17 {
            interface.local_size = [a[2], a[3], a[4]];
        } else if op == 71 && a.len() >= 3 && id < bound {
            if a[1] == 30 {
                loc[id] = if a[2] < 32 { a[2] as i32 + 1 } else { 0 };
            } else if a[1] == 31 {
                packed[id] = 1;
            } else if portable && a[1] == 11 && a[2] == 0 {
                posvar[id] = 1;
            }
            if portable && a[1] == 30 && a[2] >= 32 {
                interface.geometry_position |= 4;
            }
        } else if portable && op == 72 && a.len() >= 4 && id < bound && a[2] == 11 && a[3] == 0 {
            posmember[id] = if posmember[id] == 0 && (a[1] as usize) < bound.saturating_sub(1) {
                a[1] + 1
            } else {
                u32::MAX
            };
        } else if op == 21 && a.len() >= 3 && id < bound {
            scalar[id] = if a[2] != 0 { 1 } else { 2 };
            comps[id] = 1;
            width[id] = if a[1] <= u8::MAX as u32 {
                a[1] as u8
            } else {
                0
            };
            span[id] = 1;
        } else if op == 22 && a.len() >= 2 && id < bound {
            scalar[id] = 0;
            comps[id] = 1;
            width[id] = if a[1] <= u8::MAX as u32 {
                a[1] as u8
            } else {
                0
            };
            span[id] = 1;
        } else if op == 23 && a.len() >= 3 && id < bound && (a[1] as usize) < bound {
            let component = a[1] as usize;
            scalar[id] = scalar[component];
            comps[id] = a[2] as u8;
            width[id] = width[component];
            span[id] = u8::from(span[component] != 0 && (2..=4).contains(&a[2]));
            if portable && scalar[id] == 0 && width[id] == 32 && a[2] == 4 {
                posdesc[id] = 1;
            }
        } else if portable && op == 30 && id < bound && posmember[id] != 0 {
            poshas[id] = 1;
            let member = posmember[id] as usize;
            if member < a.len() && (a[member] as usize) < bound && posdesc[a[member] as usize] == 1
            {
                posdesc[id] = 2;
            }
        } else if op == 43 && a.len() >= 3 && (a[0] as usize) < bound && (a[1] as usize) < bound {
            let ty = a[0] as usize;
            let value = a[2];
            let signed_ok = scalar[ty] == 2 || value >> 31 == 0;
            let wide_ok =
                a.len() >= 4 && (scalar[ty] == 2 || a[3] >> 31 == 0) && (value != 0 || a[3] != 0);
            if scalar[ty] != 0
                && comps[ty] == 1
                && ((width[ty] == 32 && a.len() == 3 && value != 0 && signed_ok)
                    || (width[ty] == 64 && a.len() == 4 && wide_ok))
            {
                length[a[1] as usize] =
                    if (width[ty] == 64 && a.get(3).copied().unwrap_or(0) != 0) || value > 32 {
                        32
                    } else {
                        value as u8
                    };
            }
        } else if op == 28 && a.len() >= 3 && id < bound && (a[1] as usize) < bound {
            let element = a[1] as usize;
            scalar[id] = scalar[element];
            comps[id] = comps[element];
            width[id] = width[element];
            if width[id] == 32 && (a[2] as usize) < bound {
                element_span[id] = span[element];
                let slots = span[element] as u32 * length[a[2] as usize] as u32;
                span[id] = slots.min(32) as u8;
            }
            if portable {
                poshas[id] = poshas[element];
                if (a[2] as usize) < bound
                    && length[a[2] as usize] == 3
                    && matches!(posdesc[element], 1 | 2)
                {
                    posdesc[id] = posdesc[element].saturating_mul(4);
                }
            }
        } else if op == 32 && a.len() >= 3 && id < bound {
            pointee[id] = a[2];
        } else if op == 59 && a.len() >= 3 {
            let ty = a[0] as usize;
            let var = a[1] as usize;
            let storage = a[2];
            if portable && matches!(storage, 1 | 3) && var < bound && ty < bound {
                let pointed = pointee.get(ty).copied().unwrap_or(0) as usize;
                let pointed = if pointed < bound { pointed } else { 0 };
                if posvar[var] != 0 || poshas[pointed] != 0 {
                    let bit = if storage == 1 { 1 } else { 2 };
                    let expected = if posvar[var] != 0 {
                        if storage == 1 { 4 } else { 1 }
                    } else if storage == 1 {
                        8
                    } else {
                        2
                    };
                    if posdesc[pointed] != expected || interface.geometry_position & bit != 0 {
                        interface.geometry_position |= 4;
                    } else {
                        interface.geometry_position |= bit;
                    }
                }
            }
            if matches!(storage, 1 | 3)
                && var < bound
                && ty < bound
                && loc[var] > 0
                && loc[var] <= 32
            {
                let location = loc[var] as usize - 1;
                let pointed = pointee.get(ty).copied().unwrap_or(0) as usize;
                let pointed = if pointed < bound { pointed } else { 0 };
                let io = IoSlot {
                    scalar: match scalar[pointed] {
                        1 => ScalarType::Sint,
                        2 => ScalarType::Uint,
                        _ => ScalarType::Float,
                    },
                    comps: if comps[pointed] == 0 {
                        4
                    } else {
                        comps[pointed]
                    },
                    packed: packed[var],
                    scalar_bits: width[pointed],
                };
                let mut slots = span[pointed] as u32;
                if portable {
                    let bad_span = if storage == 1 {
                        slots != 3 || element_span[pointed] != 1
                    } else {
                        slots != 1 || element_span[pointed] != 0
                    };
                    let mask = if storage == 1 {
                        interface.inputs.mask
                    } else {
                        interface.outputs.mask
                    };
                    if bad_span || mask & (1 << location) != 0 {
                        interface.geometry_position |= 4;
                    }
                }
                if slots != 0
                    && element_span[pointed] != 0
                    && ((storage == 1 && stage == Stage::Geometry)
                        || (storage == 3 && stage == Stage::Mesh))
                {
                    slots = element_span[pointed] as u32;
                }
                let mut slot = location;
                let mut left = slots;
                while left > 0 && slot < LOCATION_SLOTS {
                    if storage == 1 {
                        interface.inputs.mask |= 1 << slot;
                        interface.inputs.slots[slot] = io;
                    } else {
                        interface.outputs.mask |= 1 << slot;
                        interface.outputs.slots[slot] = io;
                    }
                    slot += 1;
                    left -= 1;
                }
            }
        }
        i += len;
    }
    interface
}
