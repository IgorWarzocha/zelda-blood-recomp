use super::super::{Outcome, Runtime, memory::u64_at};
use super::mapping::Request;
use super::*;

impl Runtime {
    pub(in crate::native) fn pool_api(
        &mut self,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<Option<Outcome>, Error> {
        let x = cpu.x;
        let object = x[0];
        let mut result = None;
        match name {
            "nvnMemoryPoolBuilderSetDefaults" => {
                self.write(object, &[0; 32])?;
            }
            "nvnMemoryPoolBuilderSetDevice" => self.write(object, &x[1].to_le_bytes())?,
            "nvnMemoryPoolBuilderSetStorage" => {
                let mut bytes = [0; 16];
                bytes[..8].copy_from_slice(&x[1].to_le_bytes());
                bytes[8..].copy_from_slice(&x[2].to_le_bytes());
                self.write(object.checked_add(8).ok_or(Error::Argument)?, &bytes)?;
            }
            "nvnMemoryPoolBuilderSetFlags" => self.write(
                object.checked_add(24).ok_or(Error::Argument)?,
                &(x[1] as u32).to_le_bytes(),
            )?,
            "nvnMemoryPoolBuilderGetDevice" => result = Some(u64_at(&self.read(object, 8)?, 0)),
            "nvnMemoryPoolBuilderGetMemory" => result = Some(u64_at(&self.read(object, 16)?, 8)),
            "nvnMemoryPoolBuilderGetSize" => result = Some(u64_at(&self.read(object, 24)?, 16)),
            "nvnMemoryPoolBuilderGetFlags" => {
                result = Some(u32::from_le_bytes(
                    self.read(object.checked_add(24).ok_or(Error::Argument)?, 4)?
                        .try_into()
                        .unwrap(),
                ) as u64)
            }
            "nvnMemoryPoolInitialize" => {
                self.materialize_pool_textures(object)?;
                let builder = self.read(x[1], 32)?;
                let guest = u64_at(&builder, 8);
                let size = u64_at(&builder, 16);
                let flags = u32::from_le_bytes(builder[24..28].try_into().unwrap());
                let pool = match self.pool_catalog()?.prepare(guest, size, flags) {
                    Ok(pool) => pool,
                    Err(Error::Argument) => {
                        cpu.x[0] = 0;
                        return Ok(Some(Outcome::Done));
                    }
                    Err(error) => return Err(error),
                };
                if let Storage::Guest(base) = pool.storage {
                    let memory = self.memory.lock().map_err(|_| missing(base, size))?;
                    if !memory.readable(::memory::GuestAddr::new(base), size) {
                        return Err(missing(base, size));
                    }
                }
                let info = pool.info;
                self.prepare_native_pool_generations(info)?;
                let mut bytes = [0; 56];
                bytes[..4].copy_from_slice(b"POOL");
                bytes[4..8].copy_from_slice(&flags.to_le_bytes());
                bytes[8..16].copy_from_slice(&info.base.to_le_bytes());
                bytes[16..24].copy_from_slice(&size.to_le_bytes());
                bytes[24..32].copy_from_slice(&guest.to_le_bytes());
                if info.base >= GPU_BASE {
                    bytes[40..48].copy_from_slice(&size.to_le_bytes());
                }
                self.write(object, &bytes)?;
                self.pool_catalog_mut()?.install(object, pool)?;
                self.objects
                    .insert(object, super::super::objects::Object::Pool);
                result = Some(1);
            }
            "nvnMemoryPoolFinalize" => {
                self.materialize_pool_textures(object)?;
                // Finalize is idempotent, including a never-initialized pool.
                if self.read(object, 4)? != b"POOL" {
                    return Ok(Some(Outcome::Done));
                }
                self.pool_info(object)?;
                let generation = self
                    .pool_catalog()?
                    .generation
                    .checked_add(1)
                    .ok_or(Error::Argument)?;
                let mut bytes = self.read(object, 56)?;
                let game_mem = u64_at(&bytes, 24);
                bytes[..4].fill(0);
                bytes[8..16].copy_from_slice(&game_mem.to_le_bytes());
                bytes[40..48].fill(0);
                self.write(object, &bytes)?;
                self.pool_catalog_mut()?.remove_at(object, generation)?;
                self.objects.remove(&object);
            }
            "nvnMemoryPoolMapVirtual" => {
                if !self.native_gpu_guard_active() {
                    self.materialize_pool_textures(object)?;
                }
                let count = x[1] as u32 as i32;
                let virtual_target = self.pool_info(object).is_ok_and(|p| p.flags & VIRTUAL != 0);
                if !virtual_target || count < 0 || count != 0 && x[2] == 0 {
                    result = Some(0);
                } else {
                    let size = (count as usize).checked_mul(40).ok_or(Error::Argument)?;
                    let bytes = if size == 0 {
                        Vec::new()
                    } else {
                        // Reject an unreadable request range before allocating
                        // its snapshot; count is an untrusted guest int.
                        let memory = self.memory.lock().map_err(|_| missing(x[2], size as u64))?;
                        if !memory.readable(::memory::GuestAddr::new(x[2]), size as u64) {
                            return Err(missing(x[2], size as u64));
                        }
                        drop(memory);
                        self.read(x[2], size)?
                    };
                    let requests: Vec<_> = bytes
                        .chunks_exact(40)
                        .map(|r| Request {
                            physical_pool: u64_at(r, 0),
                            physical_offset: u64_at(r, 8),
                            virtual_offset: u64_at(r, 16),
                            size: u64_at(r, 24),
                        })
                        .collect();
                    if self.native_gpu_guard_active() {
                        let info = self.pool_info(object)?;
                        if requests.iter().all(|r| {
                            r.virtual_offset
                                .checked_add(r.size)
                                .is_some_and(|end| end <= info.size)
                        }) {
                            let ranges = requests
                                .iter()
                                .map(|r| {
                                    Ok((
                                        info.base
                                            .checked_add(r.virtual_offset)
                                            .ok_or(Error::Argument)?,
                                        r.size,
                                    ))
                                })
                                .collect::<Result<Vec<_>, Error>>()?;
                            self.materialize_mapped_textures(&ranges)?;
                        }
                    }
                    result = Some(match self.pool_catalog_mut()?.map(object, &requests) {
                        Ok(()) => 1,
                        Err(Error::Argument | Error::Object(_)) => 0,
                        Err(error) => return Err(error),
                    });
                }
            }
            "nvnMemoryPoolMap" => {
                let bytes = self.read(object, 8)?;
                let flags = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
                result = Some(if &bytes[..4] != b"POOL" || flags & CPU_NO_ACCESS != 0 {
                    0
                } else {
                    self.pool_info(object)?.cpu_base.unwrap_or(0)
                });
            }
            "nvnMemoryPoolGetBufferAddress" => {
                // The guest probes a zero-initialized embedded pool before
                // Initialize. Like the reference pool_t.mem accessor, read the
                // ABI field; only backing operations require a live registry.
                let address = object.checked_add(8).ok_or(Error::Argument)?;
                result = Some(u64_at(&self.read(address, 8)?, 0));
            }
            "nvnMemoryPoolGetSize" => {
                result = Some(u64_at(
                    &self.read(object.checked_add(16).ok_or(Error::Argument)?, 8)?,
                    0,
                ));
            }
            "nvnMemoryPoolGetFlags" => {
                result = Some(u64::from(u32::from_le_bytes(
                    self.read(object.checked_add(4).ok_or(Error::Argument)?, 4)?
                        .try_into()
                        .unwrap(),
                )));
            }
            _ => return Ok(None),
        }
        if let Some(result) = result {
            cpu.x[0] = result;
        }
        Ok(Some(Outcome::Done))
    }
}
