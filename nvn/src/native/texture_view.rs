use super::memory::CpuMemory;
use super::{Error, Outcome, Runtime};
use crate::record::TextureView;

pub(in crate::native) fn subresource_range(
    base: u32,
    count: u32,
    available: u32,
) -> Result<std::ops::Range<u32>, Error> {
    if base >= available {
        return Err(Error::Argument);
    }
    // NVN count zero selects every remaining subresource, not an empty view.
    let end = if count == 0 {
        available
    } else {
        base.checked_add(count)
            .filter(|end| *end <= available)
            .ok_or(Error::Argument)?
    };
    Ok(base..end)
}

impl Runtime {
    pub(super) fn texture_view(&self, name: &str, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        set_view(&CpuMemory(&self.shared.memory), name, cpu).map(|()| Outcome::Done)
    }

    pub(super) fn read_view(&self, address: u64) -> Result<Option<TextureView>, Error> {
        if address == 0 {
            return Ok(None);
        }
        let b = self.read(address, 16)?;
        Ok(Some(TextureView {
            base_level: b[1],
            levels: b[2],
            target: b[3],
            min_layer: u16::from_le_bytes([b[4], b[5]]),
            layers: u16::from_le_bytes([b[6], b[7]]),
            format: u16::from_le_bytes([b[8], b[9]]),
            swizzle: b[10..14].try_into().unwrap(),
            depth_stencil_mode: b[0] >> 6,
            set_levels: b[0] & 1 != 0,
            set_layers: b[0] & 2 != 0,
            set_format: b[0] & 4 != 0,
            set_target: b[0] & 8 != 0,
            set_swizzle: b[0] & 16 != 0,
            set_depth_stencil_mode: b[0] & 32 != 0,
        }))
    }

    pub(super) fn texture_serial(&self, address: u64) -> Result<u64, Error> {
        let serial = self.texture_object_serial(address)?;
        self.shared
            .textures
            .contains_key(&serial)
            .then_some(serial)
            .ok_or(Error::Object(address))
    }

    pub(super) fn texture_object_definition(
        &self,
        address: u64,
    ) -> Result<(u64, std::sync::Arc<super::texture::Texture>), Error> {
        let serial = self.texture_object_serial(address)?;
        Ok((
            serial,
            self.shared
                .textures
                .get(&serial)
                .ok_or(Error::Object(address))?,
        ))
    }

    fn texture_object_serial(&self, address: u64) -> Result<u64, Error> {
        let bytes = self.read(address, 128)?;
        if &bytes[..4] != b"TEX\0" {
            return Err(Error::Object(address));
        }
        Ok(super::memory::u64_at(&bytes, 120))
    }
}

pub(super) fn set_view(memory: &CpuMemory<'_>, name: &str, cpu: &cpu::Cpu) -> Result<(), Error> {
    let x = cpu.x;
    if name == "nvnTextureViewSetDefaults" {
        memory.write(x[0], &[0; 16])?;
        return Ok(());
    }
    let mut bytes = memory.read(x[0], 16)?;
    match name {
        "nvnTextureViewSetLevels" => {
            bytes[0] |= 1;
            bytes[1] = x[1] as u8;
            bytes[2] = x[2] as u8;
        }
        "nvnTextureViewSetLayers" => {
            bytes[0] |= 2;
            bytes[4..6].copy_from_slice(&(x[1] as u16).to_le_bytes());
            bytes[6..8].copy_from_slice(&(x[2] as u16).to_le_bytes());
        }
        "nvnTextureViewSetFormat" => {
            bytes[0] |= 4;
            bytes[8..10].copy_from_slice(&(x[1] as u16).to_le_bytes());
        }
        "nvnTextureViewSetTarget" => {
            bytes[0] |= 8;
            bytes[3] = x[1] as u8;
        }
        "nvnTextureViewSetSwizzle" => {
            bytes[0] |= 16;
            for (byte, value) in bytes[10..14].iter_mut().zip(&x[1..5]) {
                if *value > 5 {
                    return Err(Error::Argument);
                }
                *byte = *value as u8;
            }
        }
        "nvnTextureViewSetDepthStencilMode" => {
            bytes[0] = (bytes[0] & 63) | 32 | ((x[1] as u8 & 3) << 6);
        }
        _ => return Err(Error::Unsupported(name.into())),
    }
    memory.write(x[0], &bytes)?;
    Ok(())
}
