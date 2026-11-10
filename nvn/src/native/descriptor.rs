use super::descriptor_slot::Value;
use super::{Error, Outcome, Runtime};
use crate::record::{AttachedTexture, DescriptorPoolRef, TextureSerial};

impl Runtime {
    pub(super) fn descriptor(&mut self, name: &str, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        let x = cpu.x;
        match name {
            "nvnTexturePoolInitialize" | "nvnSamplerPoolInitialize" => {
                let (base, size) = self.pool(x[1])?;
                let count = u32::try_from(x[3]).map_err(|_| Error::Argument)?;
                let limit = if name == "nvnTexturePoolInitialize" {
                    1 << 20
                } else {
                    1 << 12
                };
                if count == 0
                    || count > limit
                    || x[2]
                        .checked_add(u64::from(count) * 32)
                        .is_none_or(|end| end > size)
                    || base
                        .checked_add(x[2])
                        .is_none_or(|address| address % 32 != 0)
                {
                    return Err(Error::Argument);
                }
                let mut bytes = vec![0; 24];
                bytes[..8].copy_from_slice(&x[1].to_le_bytes());
                bytes[8..16].copy_from_slice(&x[2].to_le_bytes());
                bytes[16..20].copy_from_slice(&count.to_le_bytes());
                self.write(x[0], &bytes)?;
                cpu.x[0] = 1;
            }
            "nvnTexturePoolFinalize" | "nvnSamplerPoolFinalize" => self.write(x[0], &[0; 24])?,
            "nvnTexturePoolRegisterTexture" | "nvnTexturePoolRegisterImage" => {
                let pool = self.descriptor_pool(x[0])?;
                let index = u32::try_from(x[1]).map_err(|_| Error::Argument)?;
                if index >= pool.count {
                    return Err(Error::Argument);
                }
                let serial = self.texture_serial(x[2])?;
                let view = self.read_view(x[3])?;
                self.register_descriptor(
                    x[0],
                    pool,
                    index,
                    Value::Texture(AttachedTexture {
                        serial: TextureSerial::new(serial),
                        view,
                    }),
                )?;
            }
            "nvnSamplerPoolRegisterSampler" | "nvnSamplerPoolRegisterSamplerBuilder" => {
                let pool = self.descriptor_pool(x[0])?;
                let index = u32::try_from(x[1]).map_err(|_| Error::Argument)?;
                if index >= pool.count {
                    return Err(Error::Argument);
                }
                let parameters: [u8; 44] = if name.ends_with("Builder") {
                    self.read(x[2].checked_add(8).ok_or(Error::Argument)?, 44)?
                        .try_into()
                        .unwrap()
                } else {
                    let sampler = self.read(x[2], 48)?;
                    if &sampler[..4] != b"SMP\0" {
                        return Err(Error::Object(x[2]));
                    }
                    sampler[4..48].try_into().unwrap()
                };
                self.register_descriptor(x[0], pool, index, Value::Sampler(parameters))?;
            }
            "nvnDeviceGetTextureHandle" => {
                if x[1] >= 1 << 20 || x[2] >= 1 << 12 {
                    return Err(Error::Argument);
                }
                cpu.x[0] = x[1] | x[2] << 20;
            }
            "nvnDeviceGetImageHandle" | "nvnDeviceGetTexelFetchHandle" => {
                if x[1] >= 1 << 20 {
                    return Err(Error::Argument);
                }
                cpu.x[0] = x[1];
            }
            _ => return Err(Error::Unsupported(name.into())),
        }
        self.retire_texture_candidates()?;
        Ok(Outcome::Done)
    }

    pub(super) fn descriptor_pool(&self, address: u64) -> Result<DescriptorPoolRef, Error> {
        let bytes = self.read(address, 24)?;
        let (base, size) = self.pool(super::memory::u64_at(&bytes, 0))?;
        let offset = super::memory::u64_at(&bytes, 8);
        let count = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
        if count == 0
            || offset
                .checked_add(u64::from(count) * 32)
                .is_none_or(|end| end > size)
        {
            return Err(Error::Argument);
        }
        let address = base.checked_add(offset).ok_or(Error::Argument)?;
        if address % 32 != 0 {
            return Err(Error::Argument);
        }
        Ok(DescriptorPoolRef {
            addr: crate::GuestAddr::new(address),
            count,
        })
    }
}
