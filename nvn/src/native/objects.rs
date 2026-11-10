//! Guest object layouts from runtime/nvn_obj.h. Builders remain copyable by
//! guest memcpy: their authoritative fields are never kept in host maps.
use super::memory::u64_at;
use super::{Error, Outcome, Runtime};

#[derive(Debug)]
pub(super) enum Object {
    Pool,
}

impl Runtime {
    pub(super) fn object(&mut self, name: &str, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        let x = cpu.x;
        let address = x[0];
        let mut result = None;
        match name {
            "nvnDeviceBuilderSetDefaults" => self.write(address, &[0; 4])?,
            "nvnDeviceBuilderSetFlags" => self.write(address, &(x[1] as u32).to_le_bytes())?,
            "nvnDeviceBuilderGetFlags" => {
                result = Some(u32::from_le_bytes(self.read(address, 4)?.try_into().unwrap()) as u64)
            }
            "nvnDeviceInitialize" => {
                let flags = self.read(x[1], 4)?;
                let mut object = vec![0; 32];
                object[..4].copy_from_slice(b"DEV\0");
                object[4..8].copy_from_slice(&flags);
                self.write(address, &object)?;
                result = Some(1);
            }
            "nvnDeviceFinalize" | "nvnBufferFinalize" => {
                self.write(address, &[0; 4])?;
                self.objects.remove(&address);
            }
            "nvnBufferBuilderSetDefaults" => self.write(address, &[0; 32])?,
            "nvnBufferBuilderSetDevice" => self.write(address, &x[1].to_le_bytes())?,
            "nvnBufferBuilderSetStorage" => {
                let mut storage = Vec::new();
                for value in &x[1..4] {
                    storage.extend_from_slice(&value.to_le_bytes());
                }
                self.write(address.checked_add(8).ok_or(Error::Argument)?, &storage)?;
            }
            "nvnBufferInitialize" => {
                let builder = self.read(x[1], 32)?;
                let pool_address = u64_at(&builder, 8);
                let (base, size) = self.pool(pool_address)?;
                let offset = u64_at(&builder, 16);
                let length = u64_at(&builder, 24);
                if offset.checked_add(length).is_none_or(|end| end > size) {
                    return Err(Error::Argument);
                }
                // buf_t: magic/padding, pool, signed offset, size.
                let mut buffer = vec![0; 32];
                buffer[..4].copy_from_slice(b"BUF\0");
                base.checked_add(offset).ok_or(Error::Argument)?;
                buffer[8..16].copy_from_slice(&pool_address.to_le_bytes());
                buffer[16..24].copy_from_slice(&offset.to_le_bytes());
                buffer[24..32].copy_from_slice(&length.to_le_bytes());
                self.write(address, &buffer)?;
                result = Some(1);
            }
            "nvnBufferMap" | "nvnBufferGetAddress" => {
                let bytes = self.read(address, 32)?;
                let pool_address = u64_at(&bytes, 8);
                let pool = self.pool_info(pool_address)?;
                let base = if name == "nvnBufferMap" {
                    pool.cpu_base
                } else {
                    Some(pool.base)
                };
                result = Some(match base {
                    Some(base) => base
                        .checked_add(u64_at(&bytes, 16))
                        .ok_or(Error::Argument)?,
                    None => 0,
                });
            }
            "nvnBufferGetSize" => result = Some(u64_at(&self.read(address, 32)?, 24)),
            "nvnBufferGetMemoryPool" => result = Some(u64_at(&self.read(address, 32)?, 8)),
            "nvnBufferGetMemoryOffset" => result = Some(u64_at(&self.read(address, 32)?, 16)),
            _ => return Err(Error::Unsupported(name.into())),
        }
        if let Some(result) = result {
            cpu.x[0] = result;
        }
        Ok(Outcome::Done)
    }

    pub(super) fn pool(&self, address: u64) -> Result<(u64, u64), Error> {
        let pool = self.pool_info(address)?;
        Ok((pool.base, pool.size))
    }
}
