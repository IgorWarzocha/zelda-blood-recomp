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
                if let Some(p) = self.pools.entries.get(&obj)
                    && self.observe(call, [(p.address, p.size)], true)?
                {
                    return Ok(true);
                }
                if let Some(p) = self
                    .pools
                    .remove(device, call, obj, &mut self.descriptors)?
                {
                    self.coherence.retire(p.serial);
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
                    .get(&obj)
                    .and_then(|p| p.cpu())
                    .unwrap_or(0),
            ),
            "nvnMemoryPoolMapVirtual" => {
                Some(self.pools.map_virtual(device, call, obj, x[2], x[1])? as u64)
            }
            "nvnBufferInitialize" => {
                let b = call.read(x[1], 32)?;
                let object = u64_at(&b, 8);
                let pool = self.pools.get(object)?.clone();
                let offset = u64_at(&b, 16);
                let size = u64_at(&b, 24);
                pool.range(offset, size)?;
                let mut bytes = [0; 32];
                bytes[..4].copy_from_slice(b"BUF\0");
                bytes[8..].copy_from_slice(&b[8..]);
                call.write(obj, &bytes)?;
                self.pools.drop_buffer(obj)?;
                pool.change_buffers(pool.address + offset..pool.address + offset + size)?;
                pool.largest_buffer.fetch_max(size, Ordering::Relaxed);
                if *TRACE_OWNERS {
                    eprintln!(
                        "nvn.buffer_owner install object={obj:x} pool={} address={:x} bytes={size:x}",
                        pool.serial,
                        pool.address + offset
                    );
                }
                self.pools
                    .buffer_starts
                    .entry(pool.address + offset)
                    .or_default()
                    .insert(obj);
                self.pools.buffers.insert(
                    obj,
                    Buffer {
                        incarnation: Arc::new(()),
                        pool,
                        object,
                        offset,
                        size,
                    },
                );
                Some(1)
            }
            "nvnBufferFinalize" => {
                call.write(obj, &[0; 4])?;
                self.pools.drop_buffer(obj)?;
                None
            }
            "nvnBufferGetAddress"
            | "nvnBufferMap"
            | "nvnBufferGetSize"
            | "nvnBufferGetMemoryPool"
            | "nvnBufferGetMemoryOffset"
            | "nvnBufferGetDebugID"
            | "nvnBufferFlushMappedRange"
            | "nvnBufferInvalidateMappedRange"
            | "nvnMemoryPoolFlushMappedRange"
            | "nvnMemoryPoolInvalidateMappedRange" => {
                let buffer = name.starts_with("nvnBuffer");
                let (pool, object, offset, size) = if buffer {
                    let b = self
                        .pools
                        .buffers
                        .get(&obj)
                        .ok_or_else(|| fault(("unknown NVN buffer", obj)))?;
                    let live = self.pools.get(b.object)?;
                    if live.serial != b.pool.serial {
                        return Err(fault(("NVN buffer backing has been replaced", obj)));
                    }
                    (live.clone(), b.object, b.offset, b.size)
                } else {
                    let p = self.pools.get(obj)?.clone();
                    let size = p.size;
                    (p, obj, 0, size)
                };
                match name {
                    "nvnBufferGetAddress" => Some(pool.range(offset, size)?),
                    "nvnBufferGetSize" => Some(size),
                    "nvnBufferGetMemoryPool" => Some(object),
                    "nvnBufferGetMemoryOffset" => Some(offset),
                    "nvnBufferGetDebugID" => Some(obj),
                    "nvnBufferMap" => Some(pool.cpu().map_or(0, |a| a + offset)),
                    _ => {
                        fit(x[1], x[2], size)?;
                        if pool.cpu().is_some() && pool.native.is_some() && x[2] != 0 {
                            let start = pool.range(offset + x[1], x[2])?;
                            if name.contains("Invalidate") {
                                self.observe(call, [(start, x[2])], false)?;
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
                }
            }
            "nvnMemoryPoolSetDebugLabel" | "nvnBufferSetDebugLabel" => None,
            _ => return Ok(false),
        };
        if let Some(result) = result {
            call.cpu.x[0] = result;
        }
        Ok(true)
    }
}
