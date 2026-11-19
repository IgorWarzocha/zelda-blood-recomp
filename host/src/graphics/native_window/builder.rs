use super::{Call, fault};
use crate::fault::BootFault;

const SIZE: usize = 64;

pub(super) struct Builder {
    pub native: u64,
    pub interval: u32,
    pub active: usize,
    pub textures: Vec<u64>,
}

impl Builder {
    pub fn read(call: &Call<'_>, address: u64) -> Result<Self, BootFault> {
        let b = call.read(address, SIZE)?;
        let count = word(&b, 16) as usize;
        let active = word(&b, 24) as usize;
        let active = if active == 0 { count } else { active };
        if !(2..=4).contains(&count) || !(2..=count).contains(&active) {
            return Err(fault(("NVN window texture counts", count, active)));
        }
        Ok(Self {
            native: wide(&b, 8),
            interval: interval(word(&b, 20) as u64)?,
            active,
            textures: (0..count).map(|i| wide(&b, 32 + i * 8)).collect(),
        })
    }
}

pub(super) fn invoke(call: &mut Call<'_>, op: &str) -> Result<(), BootFault> {
    let x = call.cpu.x;
    let at = |offset| {
        x[0].checked_add(offset)
            .ok_or_else(|| fault("NVN window builder address overflow"))
    };
    match op {
        "SetDefaults" => {
            // SetDevice can precede SetDefaults.
            let mut bytes = [0; SIZE - 8];
            bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
            call.write(at(8)?, &bytes)?;
        }
        "SetDevice" => call.write(x[0], &x[1].to_le_bytes())?,
        "SetNativeWindow" => call.write(at(8)?, &x[1].to_le_bytes())?,
        "SetPresentInterval" => call.write(at(20)?, &interval(x[1])?.to_le_bytes())?,
        "SetNumActiveTextures" => {
            call.write(at(24)?, &(active_count(x[1], 4)? as u32).to_le_bytes())?
        }
        "SetTextures" => {
            let count = x[1] as u32;
            if count > 4 {
                return Err(fault(("NVN window builder texture count", count)));
            }
            if count != 0 {
                call.write(at(32)?, &call.read(x[2], count as usize * 8)?)?;
            }
            call.write(at(16)?, &count.to_le_bytes())?;
        }
        "GetDevice" | "GetNativeWindow" => {
            call.cpu.x[0] = wide(
                &call.read(at(if op == "GetDevice" { 0 } else { 8 })?, 8)?,
                0,
            );
        }
        "GetPresentInterval" | "GetNumTextures" | "GetNumActiveTextures" => {
            let b = call.read(at(16)?, 12)?;
            let count = word(&b, 0);
            call.cpu.x[0] = u64::from(match op {
                "GetPresentInterval" => word(&b, 4),
                "GetNumTextures" => count,
                _ => match word(&b, 8) {
                    0 => count,
                    active => active,
                },
            });
        }
        "GetTexture" => {
            let count = word(&call.read(at(16)?, 4)?, 0).min(4);
            let index = x[1] as u32;
            call.cpu.x[0] = if index < count {
                wide(&call.read(at(32 + u64::from(index) * 8)?, 8)?, 0)
            } else {
                0
            };
        }
        _ => return Err(fault(format!("unsupported native WindowBuilder{op}"))),
    }
    Ok(())
}

pub(super) fn active_count(value: u64, count: usize) -> Result<usize, BootFault> {
    let n = value as u32 as usize;
    if !(2..=count).contains(&n) {
        return Err(fault(("NVN window active texture count", n, count)));
    }
    Ok(n)
}

pub(super) fn interval(value: u64) -> Result<u32, BootFault> {
    let n = value as i32;
    if !(0..=5).contains(&n) {
        return Err(fault(("NVN window present interval", n)));
    }
    Ok(n as u32)
}

fn word(bytes: &[u8], start: usize) -> u32 {
    u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap())
}

fn wide(bytes: &[u8], start: usize) -> u64 {
    u64::from_le_bytes(bytes[start..start + 8].try_into().unwrap())
}
