//! Integer argument qualification shared by ordinary and retained SDK routes.
use super::{BootFault, fault};
use crate::graphics::guest_shaders::Range;

#[derive(Clone, Copy)]
pub(super) enum Invalid {
    Count(u64, usize),
    Overflow,
    UniformSize,
    BufferSlot,
    DescriptorSlot,
    VertexSlot,
    PatchSize,
}

impl Invalid {
    pub(super) fn fault(self) -> BootFault {
        match self {
            Self::Count(raw, max) => fault(("invalid NVN entry count", raw, max)),
            Self::Overflow => fault("NVN address overflow"),
            Self::UniformSize => fault("NVN uniform buffer exceeds the 64 KiB limit"),
            Self::BufferSlot => fault("invalid NVN buffer slot"),
            Self::DescriptorSlot => fault("invalid NVN descriptor slot"),
            Self::VertexSlot => fault("invalid NVN vertex buffer slot"),
            Self::PatchSize => fault("NVN tessellation patch must contain vertices"),
        }
    }
}

pub(super) fn count(raw: u64, max: usize) -> Result<usize, Invalid> {
    usize::try_from(raw as i32)
        .ok()
        .filter(|&n| n <= max)
        .ok_or(Invalid::Count(raw, max))
}

pub(super) fn add(address: u64, offset: u64) -> Result<u64, Invalid> {
    address.checked_add(offset).ok_or(Invalid::Overflow)
}

pub(super) fn buffer(address: u64, size: u64, uniform: bool) -> Result<Range, Invalid> {
    let size = if uniform {
        let size = add(size, 255)? & !255;
        if size > 65536 {
            return Err(Invalid::UniformSize);
        }
        size
    } else {
        size
    };
    add(address, size)?;
    Ok(Range { address, size })
}
