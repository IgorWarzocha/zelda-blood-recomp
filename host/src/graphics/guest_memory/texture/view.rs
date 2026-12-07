use super::*;
use std::ops::Range;

#[derive(Clone, Copy, Default, Eq, Hash, PartialEq)]
pub(in crate::graphics::guest_memory) struct View(pub [u8; 16]);

impl View {
    /// Canonicalize disabled override fields and unused trailing padding so
    /// stack-uninitialized NVNtextureView bytes never spuriously miss caches.
    #[inline]
    pub fn from_bytes(mut bytes: [u8; 16]) -> Self {
        let flags = bytes[0];
        bytes[0] = (flags & 0x3f) | if flags & 32 != 0 { flags & 0xc0 } else { 0 };
        if flags & 1 == 0 {
            bytes[1] = 0;
            bytes[2] = 0;
        }
        if flags & 8 == 0 {
            bytes[3] = 0;
        }
        if flags & 2 == 0 {
            bytes[4..8].fill(0);
        }
        if flags & 4 == 0 {
            bytes[8] = 0;
            bytes[9] = 0;
        }
        if flags & 16 == 0 {
            bytes[10..14].fill(0);
        }
        bytes[14] = 0;
        bytes[15] = 0;
        Self(bytes)
    }

    pub fn target(self, default: u32) -> u32 {
        if self.0[0] & 8 != 0 {
            self.0[3].into()
        } else {
            default
        }
    }

    pub fn format(self, default: u32) -> u32 {
        if self.0[0] & 4 != 0 {
            u16_at(&self.0, 8).into()
        } else {
            default
        }
    }

    pub fn swizzle(self, default: [u8; 4]) -> [u8; 4] {
        if self.0[0] & 16 != 0 {
            self.0[10..14].try_into().unwrap()
        } else {
            default
        }
    }

    pub fn depth_stencil(self, default: u32) -> u32 {
        if self.0[0] & 32 != 0 {
            (self.0[0] >> 6).into()
        } else {
            default
        }
    }

    pub fn levels(self, available: u32, default_count: u32) -> Result<Range<u32>, BootFault> {
        if self.0[0] & 1 != 0 {
            range(self.0[1].into(), self.0[2].into(), available)
        } else {
            range(0, default_count, available)
        }
    }

    pub fn layers(self, available: u32) -> Result<Range<u32>, BootFault> {
        if self.0[0] & 2 != 0 {
            range(
                u16_at(&self.0, 4).into(),
                u16_at(&self.0, 6).into(),
                available,
            )
        } else {
            range(0, 0, available)
        }
    }

    pub fn offset(self, desc: &TexDesc, layout: &Layout) -> Result<u64, BootFault> {
        let level = self.levels(desc.level_count(), 0)?.start;
        let layer = self.layers(layout.layers)?.start;
        if desc.target == 10 || (level == 0 && layer == 0) {
            return Ok(0);
        }
        Ok(layout
            .level_geometry(desc, level, layer)
            .map_err(fault)?
            .base)
    }
}

fn range(start: u32, count: u32, len: u32) -> Result<Range<u32>, BootFault> {
    let end = if count == 0 {
        Some(len)
    } else {
        start.checked_add(count)
    };
    if let Some(end) = end.filter(|&end| start < end && end <= len) {
        Ok(start..end)
    } else {
        Err(fault((
            "NVN texture view subresource range",
            start,
            count,
            len,
        )))
    }
}

pub(super) fn read(call: &Call<'_>, address: u64) -> Result<View, BootFault> {
    if address == 0 {
        Ok(View::default())
    } else {
        Ok(View::from_bytes(
            call.read(address, 16)?.try_into().unwrap(),
        ))
    }
}

pub(super) fn get_swizzle(registers: &[u64]) -> Result<[u8; 4], BootFault> {
    let mut selectors = [0; 4];
    for (byte, &reg) in selectors.iter_mut().zip(registers) {
        if reg > 5 {
            return Err(fault(("NVN texture swizzle selector", reg)));
        }
        *byte = reg as u8;
    }
    Ok(selectors)
}

pub(super) fn put_swizzle(
    call: &Call<'_>,
    addresses: &[u64],
    selectors: [u8; 4],
) -> Result<(), BootFault> {
    for (&address, selector) in addresses.iter().zip(selectors) {
        call.write(address, &u32::from(selector).to_le_bytes())?;
    }
    Ok(())
}

pub(in crate::graphics::guest_memory) fn sdk(
    call: &mut Call<'_>,
    op: &str,
) -> Result<(), BootFault> {
    let x = call.cpu.x;
    if op == "SetDefaults" {
        return call.write(x[0], &[0; 16]);
    }
    let mut b = read(call, x[0])?.0;
    match op {
        "SetLevels" if x[1] <= u8::MAX.into() && x[2] <= u8::MAX.into() => {
            b[0] |= 1;
            b[1] = x[1] as u8;
            b[2] = x[2] as u8;
        }
        "SetLayers" if x[1] <= u16::MAX.into() && x[2] <= u16::MAX.into() => {
            b[0] |= 2;
            b[4..6].copy_from_slice(&(x[1] as u16).to_le_bytes());
            b[6..8].copy_from_slice(&(x[2] as u16).to_le_bytes());
        }
        "SetFormat" if x[1] <= u16::MAX.into() => {
            b[0] |= 4;
            b[8..10].copy_from_slice(&(x[1] as u16).to_le_bytes());
        }
        "SetTarget" if x[1] <= 10 => {
            b[0] |= 8;
            b[3] = x[1] as u8;
        }
        "SetSwizzle" => {
            b[0] |= 16;
            b[10..14].copy_from_slice(&get_swizzle(&x[1..5])?);
        }
        "SetDepthStencilMode" if x[1] < 2 => b[0] = (b[0] & 63) | 32 | ((x[1] as u8) << 6),
        "Compare" => {
            call.cpu.x[0] = u64::from(b == read(call, x[1])?.0);
            return Ok(());
        }
        "GetLevels"
        | "GetLayers"
        | "GetFormat"
        | "GetTarget"
        | "GetSwizzle"
        | "GetDepthStencilMode" => {
            let flag = match op {
                "GetLevels" => 1,
                "GetLayers" => 2,
                "GetFormat" => 4,
                "GetTarget" => 8,
                "GetSwizzle" => 16,
                _ => 32,
            };
            if b[0] & flag == 0 {
                call.cpu.x[0] = 0;
                return Ok(());
            }
            let words: &[u32] = match flag {
                1 => &[b[1].into(), b[2].into()],
                2 => &[u16_at(&b, 4).into(), u16_at(&b, 6).into()],
                4 => &[u16_at(&b, 8).into()],
                8 => &[b[3].into()],
                16 => &[b[10].into(), b[11].into(), b[12].into(), b[13].into()],
                _ => &[(b[0] >> 6).into()],
            };
            for (address, value) in x[1..].iter().zip(words) {
                call.write(*address, &value.to_le_bytes())?;
            }
            call.cpu.x[0] = 1;
            return Ok(());
        }
        _ => {
            return Err(unsupported(
                &format!("nvnTextureView{op}"),
                "view operation or argument",
            ));
        }
    }
    call.write(x[0], &b)
}
