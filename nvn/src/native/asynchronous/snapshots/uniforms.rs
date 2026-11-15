//! Imported CPU shader inputs: capture, ordered invalidation and packet ownership.
use super::*;

impl Runtime {
    pub(in crate::native) fn queued_native_input_cut(
        &self,
    ) -> Result<Option<NativeInputCut>, Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        Ok(visibility.active.as_ref().map(|packet| NativeInputCut {
            key: (packet.ticket, packet.cpu_epoch),
            lifetime: std::sync::Arc::downgrade(&packet.native_input_lifetime),
        }))
    }

    // A coarse proof of unchanged queued values, not new CPU authority.
    // Mutations advance visibility.epoch; renewal advances cpu_epoch;
    // historical target materialization only appends packet ranges.
    pub(in crate::native) fn queued_input_revision(
        &self,
    ) -> Result<Option<(u64, u64, u64, usize)>, Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        Ok(visibility.active.as_ref().map(|packet| {
            (
                packet.ticket,
                packet.cpu_epoch,
                visibility.epoch,
                packet.ranges.len(),
            )
        }))
    }

    pub(in crate::native::asynchronous) fn capture_uniforms(
        &mut self,
        ranges: Vec<crate::native::replay::Range>,
        storage: Vec<crate::native::replay::Range>,
        fixed: Vec<crate::native::replay::Range>,
    ) -> Result<Packet, Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let mut packet = Packet {
            ticket: 0,
            epoch: visibility.epoch,
            applied_epoch: visibility.epoch,
            cpu_epoch: visibility.cpu_epoch,
            native_input_lifetime: Default::default(),
            ranges: Vec::new(),
            index: index::Index::default(),
            missing_storage: Vec::new(),
            native_roots: roots::Roots::default(),
            target_checkpoint: None,
        };
        drop(visibility);
        let mut intervals = Vec::new();
        for (mut range, uniform, fixed) in ranges
            .into_iter()
            .map(|r| (r, true, false))
            .chain(storage.into_iter().map(|r| (r, false, false)))
            .chain(fixed.into_iter().map(|r| (r, false, true)))
        {
            let original = range;
            if range.address == 0 || (!fixed && range.size == 0) {
                continue;
            }
            let pool = match self.gpu_pool(range.address) {
                Ok(pool) => pool,
                Err(error) if !uniform && storage::missing_memory(&error) => {
                    packet.storage_unavailable(original, error);
                    continue;
                }
                Err(error) if fixed && storage::unavailable_fixed_input(&error) => {
                    packet.storage_unavailable(original, error);
                    continue;
                }
                Err(error) => return Err(error),
            };
            // Physical, virtual, CPU_NO_ACCESS and GPU_NO_ACCESS are not an
            // imported CPU uniform arena. Their bytes follow GPU ordering.
            if pool.flags & 0x309 != 0 || pool.cpu_base.is_none() {
                continue;
            }
            if fixed && range.size == 0 {
                match self.gpu_contiguous(range.address) {
                    Ok(span) => range.size = span.size,
                    Err(error) if storage::unavailable_fixed_input(&error) => {
                        packet.storage_unavailable(original, error);
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
            if !uniform {
                if let Err(error) = self.gpu_spans(range.address, range.size) {
                    if storage::missing_memory(&error)
                        || (fixed && storage::unavailable_fixed_input(&error))
                    {
                        packet.storage_unavailable(original, error);
                        continue;
                    }
                    return Err(error.context(format!(
                        "queued buffer capture candidate {:#x}+{:#x} pool={} generation={}",
                        range.address, range.size, pool.serial, pool.generation
                    )));
                }
            }
            // Storage input lifetime is identical to uniforms, but storage
            // descriptors are not limited to the uniform bank's 64 KiB.
            let length = if uniform {
                range.size.min(65536)
            } else {
                range.size
            };
            let start = range.address & !255;
            let end = range
                .address
                .checked_add(length)
                .and_then(|n| n.checked_add(255))
                .ok_or(Error::Argument)?
                & !255;
            let start = start.max(pool.base);
            let end = end.min(pool.base.checked_add(pool.size).ok_or(Error::Argument)?);
            intervals.push((pool.serial, pool.generation, start, end, !uniform));
        }
        // Pool::spans validates one GPU wrapper at a time. Adjacent native CPU
        // arenas are not one backing, even when their rounded addresses touch.
        // Keep immutable identity through merging; never manufacture a range
        // across separately validated allocations.
        intervals.sort_unstable();
        let mut merged: Vec<(u64, u64, u64, u64, bool)> = Vec::new();
        for (serial, generation, start, end, storage) in intervals {
            if let Some(last) = merged.last_mut() {
                if last.0 == serial && last.1 == generation && start <= last.3 {
                    last.3 = last.3.max(end);
                    last.4 |= storage;
                    continue;
                }
            }
            merged.push((serial, generation, start, end, storage));
        }
        let mut observation = ::memory::CpuWriteObservation::default();
        for (serial, generation, start, end, storage) in merged {
            let spans = self.gpu_spans(start, end - start).map_err(|error| error.context(format!(
                "merged queued capture pool={serial} generation={generation} range={start:#x}+{:#x}",
                end - start
            )))?;
            for span in spans {
                span.cpu_address.ok_or(Error::Argument)?;
                let (mut captured, _) =
                    self.capture_storage_sources(span, &mut observation, "cpu-input-capture")?;
                if !storage {
                    for snapshot in &mut captured {
                        snapshot.cpu_changed.clear();
                    }
                }
                packet.ranges.extend(captured);
            }
        }
        packet.index = index::Index::build(&packet.ranges);
        Ok(packet)
    }

    pub(in crate::native) fn uniform_read(
        &self,
        address: u64,
        size: usize,
    ) -> Result<Vec<u8>, Error> {
        let mut bytes = self.gpu_read(address, size)?;
        for part in self.captured_input_parts(address, size as u64)? {
            let start = usize::try_from(part.output.start).map_err(|_| Error::Argument)?;
            let end = usize::try_from(part.output.end).map_err(|_| Error::Argument)?;
            bytes[start..end].copy_from_slice(&part.bytes[part.offset..part.offset + end - start]);
        }
        Ok(bytes)
    }

    /// Interval metadata only: even a completely invalidated 9.5 MiB storage
    /// capture takes O(snapshot/cut count), never O(descriptor bytes).
    pub(in crate::native) fn captured_input_parts(
        &self,
        address: u64,
        size: u64,
    ) -> Result<Vec<CapturedInputPart>, Error> {
        self.captured_input_parts_with_coverage(address, size)
            .map(|v| v.0)
    }

    pub(in crate::native) fn captured_input_parts_with_coverage(
        &self,
        address: u64,
        size: u64,
    ) -> Result<(Vec<CapturedInputPart>, bool), Error> {
        let spans = self.gpu_spans(address, size)?;
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let mut parts = Vec::new();
        let mut covered = false;
        let Some(packet) = &visibility.active else {
            return Ok((parts, covered));
        };
        let mut base = 0u64;
        for span in spans {
            for i in packet
                .index
                .overlapping(span.serial, span.offset, span.size)
            {
                let snapshot = &packet.ranges[i];
                let lo = span.offset.max(snapshot.offset);
                let hi =
                    (span.offset + span.size).min(snapshot.offset + snapshot.bytes.len() as u64);
                if lo < hi {
                    covered = true;
                    let mut at =
                        usize::try_from(lo - snapshot.offset).map_err(|_| Error::Argument)?;
                    let end = usize::try_from(hi - snapshot.offset).map_err(|_| Error::Argument)?;
                    let mut append = |start: usize, end: usize| {
                        let mut at = start;
                        let mut push = |lo: usize, hi: usize, cpu_changed: bool| {
                            if lo >= hi {
                                return;
                            }
                            let output = base + snapshot.offset + lo as u64 - span.offset;
                            parts.push(CapturedInputPart {
                                output: output..output + (hi - lo) as u64,
                                bytes: snapshot.bytes.bytes.clone(),
                                offset: snapshot.bytes.offset + lo,
                                cpu_changed,
                                completed_gpu: false,
                            });
                        };
                        for changed in &snapshot.cpu_changed {
                            if changed.end <= at || changed.start >= end {
                                continue;
                            }
                            push(at, changed.start.min(end), false);
                            let lo = at.max(changed.start);
                            let hi = end.min(changed.end);
                            push(lo, hi, true);
                            at = hi;
                        }
                        push(at, end, false);
                    };
                    for cut in snapshot.invalid.iter().filter(|cut| cut.start < end) {
                        if cut.end <= at {
                            continue;
                        }
                        append(at, cut.start.min(end));
                        at = at.max(cut.end).min(end);
                    }
                    append(at, end);
                }
            }
            base += span.size;
        }
        parts.sort_unstable_by_key(|p| p.output.start);
        Ok((parts, covered))
    }
}
