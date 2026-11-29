use super::*;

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
                    if let Some(range) = self.pools.get(obj)?.physical_range() {
                        // A native program can retain the old allocation
                        // after SDK retirement. A reused BDA starts clean.
                        self.aliases.retire(range);
                    }
                }
                Some(installed as u64)
            }
            "nvnMemoryPoolFinalize" => {
                if let Some(p) = self.pools.entries.get(obj)?
                    && self.observe(call, [(p.address, p.size)], true)?
                {
                    return Ok(true);
                }
                if let Some(pool) = self.pools.entries.get(obj)? {
                    self.retire_launch_plans(&pool)?;
                }
                if let Some(p) = self
                    .pools
                    .remove(device, call, obj, &mut self.descriptors)?
                {
                    self.coherence.retire(p.serial)?;
                    if p.is_direct_coherent() {
                        self.coherence
                            .authority
                            .clear_direct_writes(p.address..add(p.address, p.size)?)?;
                    }
                    self.images.retire_imports(p.serial)?;
                    if let Some(range) = p.physical_range() {
                        self.aliases.retire(range);
                    }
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
                        .map_virtual(device, call, obj, x[2], x[1], &self.images)?
                        as u64,
                )
            }
            "nvnBufferFlushMappedRange"
            | "nvnBufferInvalidateMappedRange"
            | "nvnMemoryPoolFlushMappedRange"
            | "nvnMemoryPoolInvalidateMappedRange" => {
                let buffer = name.starts_with("nvnBuffer");
                let (pool, offset, size) = if buffer {
                    let (object, pool_serial, offset, size) = {
                        let directory = self.pools.buffers.lock()?;
                        let b = directory
                            .buffer(obj)
                            .ok_or_else(|| fault(("unknown NVN buffer", obj)))?;
                        (b.object, b.pool.serial, b.offset, b.size)
                    };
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
                    let start = pool.range(offset + x[1], x[2])?;
                    if name.contains("Invalidate") {
                        self.invalidate_cpu_range(call, start, x[2])?;
                    } else {
                        self.coherence.upload(
                            &mut self.aliases,
                            device,
                            &pool,
                            start,
                            x[2],
                        )?;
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
