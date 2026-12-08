use super::*;
use memory::GuestAddr;

impl Resources {
    pub(in crate::graphics::guest_memory) fn pool_call(
        &mut self,
        device: &mut nvn::Device,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<bool, BootFault> {
        let x = call.cpu.x;
        let obj = x[0];
        let result = match name {
            "nvnMemoryPoolInitialize" => {
                self.space
                    .get_or_insert_with(|| crate::active::with_rest(|r| r.space.clone()));
                let b = call.read(x[1], 32)?;
                let installed = self.pools.install(
                    device,
                    call,
                    obj,
                    u64_at(&b, 8),
                    u64_at(&b, 16),
                    u32_at(&b, 24),
                )?;
                if installed {
                    self.descriptors.install_backing(self.pools.serial);
                }
                Some(installed as u64)
            }
            "nvnMemoryPoolFinalize" => {
                let _ = device.flush_direct_if_pending().map_err(fault)?;
                if let Some(p) =
                    self.pools
                        .remove(device, call, obj, &mut self.descriptors)?
                {
                    self.aliases.retire_pool(p.serial);
                }
                None
            }
            "nvnMemoryPoolMap" => Some(
                self.pools
                    .entries
                    .get(obj)?
                    .and_then(|p| p.cpu())
                    .unwrap_or(0),
            ),
            "nvnMemoryPoolMapVirtual" => {
                Some(
                    self.pools
                        .map_virtual(device, call, obj, x[2], x[1], &self.aliases)?
                        as u64,
                )
            }
            "nvnBufferFlushMappedRange"
            | "nvnBufferInvalidateMappedRange"
            | "nvnMemoryPoolFlushMappedRange"
            | "nvnMemoryPoolInvalidateMappedRange" => {
                let buffer = name.starts_with("nvnBuffer");
                let (pool, offset, size) = if buffer {
                    let (object, pool_serial, offset, size) =
                        self.pools.buffers.lookup(None, obj)?;
                    let live = self.pools.get(object)?;
                    if live.serial != pool_serial {
                        return Err(fault(("NVN buffer backing has been replaced", obj)));
                    }
                    (live, offset, size)
                } else {
                    let p = self.pools.get(obj)?;
                    let size = p.size;
                    (p, 0, size)
                };
                fit(x[1], x[2], size)?;
                if pool.cpu().is_some() && pool.native.is_some() && x[2] != 0 {
                    pool.ensure_backed(offset + x[1], x[2])?;
                    let start = pool.range(offset + x[1], x[2])?;
                    let local_offset = start - pool.address;
                    let local_range = local_offset..local_offset + x[2];
                    if name.contains("Invalidate") {
                        let aliases = &self.aliases;
                        let synced = device
                            .record_direct(|r| {
                                aliases
                                    .sync_pool_range_to_raw(r, pool.serial, local_range.clone())
                                    .map_err(|e| nvn::Error::Invalid(Box::leak(e.to_string().into_boxed_str())))
                            })
                            .map_err(fault)?;
                        if synced || !pool.is_direct_coherent() {
                            if let Some(sub) = device.flush_direct_if_pending().map_err(fault)? {
                                device.wait(&sub).map_err(fault)?;
                            }
                            if !pool.is_direct_coherent() {
                                let slice = pool.physical(local_offset, x[2])?;
                                let bytes = device
                                    .begin_read_physical_ranges(&[slice])
                                    .map_err(fault)?
                                    .finish()
                                    .map_err(fault)?;
                                crate::active::with_space(|s| s.write(GuestAddr::new(start), &bytes))
                                    .map_err(|detail| BootFault::Memory { detail })?;
                            }
                        }
                    } else if pool.is_direct_coherent() {
                        self.aliases.mark_cpu_flush(pool.serial, local_range);
                    } else {
                        let mut bytes = vec![0u8; length(x[2])?];
                        crate::active::with_space(|s| s.read(GuestAddr::new(start), &mut bytes))
                            .map_err(|detail| BootFault::Memory { detail })?;
                        let slice = pool.physical(local_offset, x[2])?;
                        device
                            .record_direct(|r| r.upload_physical(&slice, &bytes))
                            .map_err(fault)?;
                        device.flush_direct().map_err(fault)?;
                        self.aliases.mark_cpu_flush(pool.serial, local_range);
                    }
                }
                None
            }
            "nvnMemoryPoolSetDebugLabel" => None,
            _ => return Ok(false),
        };
        if let Some(result) = result {
            call.cpu.x[0] = result;
        }
        Ok(true)
    }
}
