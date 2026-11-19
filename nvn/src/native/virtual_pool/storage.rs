use super::*;

impl Pools {
    pub(in crate::native) fn imported_gpu_pools(&self) -> std::sync::Arc<[PoolInfo]> {
        self.imported.clone()
    }

    pub(in crate::native) fn imported_cpu_ranges(&self) -> std::sync::Arc<[(u64, u64)]> {
        self.imported_cpu_ranges.clone()
    }

    pub(in crate::native) fn info(&self, object: u64) -> Result<PoolInfo, Error> {
        self.entries
            .get(&object)
            .map(|p| p.info)
            .ok_or(Error::Object(object))
    }

    fn allocate_address(&self, size: u64) -> Result<u64, Error> {
        let mut ranges: Vec<_> = self
            .entries
            .values()
            .filter(|p| p.info.base >= GPU_BASE)
            .map(|p| (p.info.base, p.info.size))
            .collect();
        ranges.sort_unstable();
        let mut at = GPU_BASE;
        for (base, length) in ranges {
            if size <= base - at {
                return Ok(at);
            }
            at = base.checked_add(length).ok_or(Error::Argument)?;
        }
        if size <= GPU_BASE + GPU_SIZE - at {
            Ok(at)
        } else {
            Err(Error::Unsupported("GPU address window exhausted".into()))
        }
    }

    // Prepare without changing allocator state: publishing the guest object
    // may fail, in which case the old allocation and all its mappings survive.
    pub(super) fn prepare(&self, guest: u64, size: u64, flags: u32) -> Result<Pool, Error> {
        if size == 0 || guest.checked_add(size).is_none() || flags & 0x300 == 0x300 {
            return Err(Error::Argument);
        }
        let physical = flags & PHYSICAL != 0;
        let virtual_ = flags & VIRTUAL != 0;
        if (physical || virtual_) && size % PAGE != 0 {
            return Err(Error::Argument);
        }
        if virtual_ && (guest != 0 || flags & CPU_NO_ACCESS == 0) {
            return Err(Error::Argument);
        }
        if !virtual_ && (guest == 0 || guest + size > GPU_BASE) {
            return Err(Error::Argument);
        }
        let base = if (physical || virtual_) && flags & CPU_NO_ACCESS != 0 {
            self.allocate_address(size)?
        } else {
            guest
        };
        let serial = self.serial.checked_add(1).ok_or(Error::Argument)?;
        let generation = self.generation.checked_add(1).ok_or(Error::Argument)?;
        let storage = if virtual_ {
            Storage::Virtual(extents::Extents::default())
        } else if physical {
            // This is a real allocation, initially zeroed once, not an unmapped
            // page fallback. CPU-invisible game_mem is never dereferenced.
            let length = usize::try_from(size).map_err(|_| Error::Argument)?;
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(length).map_err(|_| {
                Error::Unsupported(format!(
                    "physical pool allocation of {size:#x} bytes failed"
                ))
            })?;
            bytes.resize(length, 0);
            Storage::Physical(std::sync::Arc::new(Mutex::new(Physical::new(bytes))))
        } else {
            Storage::Guest(guest)
        };
        Ok(Pool {
            info: PoolInfo {
                serial,
                generation,
                base,
                size,
                flags,
                cpu_base: (flags & CPU_NO_ACCESS == 0).then_some(guest),
            },
            storage,
        })
    }

    pub(super) fn install(&mut self, object: u64, pool: Pool) -> Result<(), Error> {
        self.invalidate_mapping_readers();
        self.remove_at(object, pool.info.generation)?;
        self.mapping_changes
            .write(pool.info.base, pool.info.size, pool.info.generation)?;
        self.serial = pool.info.serial;
        self.generation = pool.info.generation;
        self.gpu_runs.insert(pool.info, object);
        self.entries.insert(object, pool);
        self.rebuild_indexes();
        Ok(())
    }

    pub(super) fn remove_at(&mut self, object: u64, generation: u64) -> Result<(), Error> {
        self.invalidate_mapping_readers();
        let Some(old) = self.entries.remove(&object) else {
            return Ok(());
        };
        self.gpu_runs.remove(old.info, object);
        self.mapping_changes
            .write(old.info.base, old.info.size, generation)?;
        // Retirement cannot leave a page attached to a new allocation at the
        // same object address. C vk_pool_fini likewise unmaps these aliases.
        for pool in self.entries.values_mut() {
            if let Storage::Virtual(extents) = &mut pool.storage {
                if extents.retire(old.info.serial) {
                    pool.info.generation = generation;
                    self.mapping_changes
                        .write(pool.info.base, pool.info.size, generation)?;
                }
            }
        }
        self.generation = generation;
        self.rebuild_indexes();
        Ok(())
    }

    fn rebuild_indexes(&mut self) {
        self.cpu_ranges.clear();
        self.serial_objects.clear();
        let mut imported = Vec::new();
        for (&object, pool) in &self.entries {
            let info = pool.info;
            self.serial_objects.insert(info.serial, object);
            if info.flags & 0x309 == 0 && info.cpu_base.is_some() && info.size != 0 {
                imported.push(info);
            }
            // Guest storage can alias other imports even when the wrapper's
            // CPU_NO_ACCESS flag prevents ordinary CPU operand classification.
            let cpu_base = match pool.storage {
                Storage::Guest(base) => Some(base),
                _ => info.cpu_base,
            };
            if let Some(base) = cpu_base {
                self.cpu_ranges.push(AddressRange {
                    base,
                    end: base + info.size,
                    object,
                    prefix_end: 0,
                });
            }
        }
        imported.sort_unstable_by_key(|pool| pool.serial);
        let mut ranges: Vec<_> = imported
            .iter()
            .filter_map(|pool| pool.cpu_base.map(|base| (base, base + pool.size)))
            .collect();
        ranges.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
        for (start, end) in ranges {
            if let Some(last) = merged.last_mut().filter(|last| start <= last.1) {
                last.1 = last.1.max(end);
            } else {
                merged.push((start, end));
            }
        }
        self.imported_cpu_ranges = merged.into();
        self.imported = imported.into();
        self.cpu_ranges
            .sort_unstable_by_key(|range| (range.base, range.object));
        let mut end = 0;
        for range in &mut self.cpu_ranges {
            end = end.max(range.end);
            range.prefix_end = end;
        }
    }

    pub(in crate::native) fn find(&self, address: u64) -> Result<(u64, PoolInfo), Error> {
        self.find_owner(address)
            .map(|(object, pool, _)| (object, pool.info))
    }

    pub(in crate::native) fn find_optional(
        &self,
        address: u64,
    ) -> Result<Option<(u64, PoolInfo)>, Error> {
        Ok(self
            .find_owner_optional(address)?
            .map(|(object, pool, _)| (object, pool.info)))
    }

    pub(super) fn find_owner(&self, address: u64) -> Result<(u64, &Pool, u64), Error> {
        self.find_owner_optional(address)?
            .ok_or_else(|| self.describe_missing(address))
    }

    pub(super) fn find_owner_optional(
        &self,
        address: u64,
    ) -> Result<Option<(u64, &Pool, u64)>, Error> {
        let Some((object, end)) = self.gpu_runs.owner(address)? else {
            return Ok(None);
        };
        let pool = self.entries.get(&object).ok_or(Error::Object(object))?;
        Ok(Some((object, pool, end)))
    }

    #[cold]
    pub(super) fn describe_missing(&self, address: u64) -> Error {
        let mut covering: Option<(u64, PoolInfo)> = None;
        let mut lower: Option<(u64, PoolInfo)> = None;
        let mut upper: Option<(u64, PoolInfo)> = None;
        for (&object, pool) in &self.entries {
            let p = pool.info;
            if p.base <= address {
                if address - p.base < p.size && covering.is_none_or(|(old, _)| object < old) {
                    covering = Some((object, p));
                }
                // max_by_key chose the last object on a tied lower base.
                if lower.is_none_or(|(old_object, old)| (old.base, old_object) < (p.base, object)) {
                    lower = Some((object, p));
                }
            } else if upper
                .is_none_or(|(old_object, old)| (p.base, object) < (old.base, old_object))
            {
                // min_by_key chose the first object on a tied upper base.
                upper = Some((object, p));
            }
        }
        let describe = |entry: Option<(u64, PoolInfo)>| {
            entry.map(|(object, p)| {
                format!(
                    "object={object:#x}, serial={}, base={:#x}, size={:#x}, flags={:#x}, cpu={:?}",
                    p.serial, p.base, p.size, p.flags, p.cpu_base
                )
            })
        };
        missing(address, 1).context(format!(
            "no GPU-visible pool; live={}, covering={:?}, nearest_lower={:?}, nearest_upper={:?}",
            self.entries.len(),
            describe(covering),
            describe(lower),
            describe(upper)
        ))
    }

    pub(in crate::native) fn storage_span(
        &self,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<Span, Error> {
        let &object = self
            .serial_objects
            .get(&serial)
            .ok_or_else(|| Error::Unsupported(format!("retired pool backing {serial}")))?;
        let pool = &self.entries[&object];
        bounds(offset, size, pool.info.size)?;
        let cpu_address = match pool.storage {
            Storage::Guest(base) => Some(base + offset),
            Storage::Physical(_) => None,
            Storage::Virtual(_) => return Err(Error::Argument),
        };
        Ok(Span {
            serial,
            pool: object,
            offset,
            size,
            storage_size: pool.info.size,
            cpu_address,
        })
    }
}
