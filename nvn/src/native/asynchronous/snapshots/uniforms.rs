//! Imported CPU shader inputs: capture, ordered invalidation and packet ownership.
use super::*;

impl Runtime {
    pub(in crate::native::asynchronous) fn capture_uniforms(
        &mut self,
        ranges: Vec<crate::native::replay::Range>,
        storage: Vec<crate::native::replay::Range>,
    ) -> Result<Packet, Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let mut packet = Packet {
            epoch: visibility.epoch,
            cpu_epoch: visibility.cpu_epoch,
            ranges: Vec::new(),
            missing_storage: Vec::new(),
        };
        drop(visibility);
        let mut intervals = Vec::new();
        for (range, uniform) in ranges
            .into_iter()
            .map(|r| (r, true))
            .chain(storage.into_iter().map(|r| (r, false)))
        {
            if range.address == 0 || range.size == 0 {
                continue;
            }
            let pool = match self.gpu_pool(range.address) {
                Ok(pool) => pool,
                Err(error) if !uniform && storage::missing_memory(&error) => {
                    packet.storage_unavailable(range, error);
                    continue;
                }
                Err(error) => return Err(error),
            };
            // Physical, virtual, CPU_NO_ACCESS and GPU_NO_ACCESS are not an
            // imported CPU uniform arena. Their bytes follow GPU ordering.
            if pool.flags & 0x309 != 0 || pool.cpu_base.is_none() {
                continue;
            }
            if !uniform {
                if let Err(error) = self.gpu_spans(range.address, range.size) {
                    if storage::missing_memory(&error) {
                        packet.storage_unavailable(range, error);
                        continue;
                    }
                    return Err(error);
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
            intervals.push((start, end, !uniform));
        }
        intervals.sort_unstable();
        let mut merged: Vec<(u64, u64, bool)> = Vec::new();
        for (start, end, storage) in intervals {
            if let Some(last) = merged.last_mut() {
                if start <= last.1 {
                    last.1 = last.1.max(end);
                    last.2 |= storage;
                    continue;
                }
            }
            merged.push((start, end, storage));
        }
        let mut observation = ::memory::CpuWriteObservation::default();
        for (start, end, storage) in merged {
            for span in self.gpu_spans(start, end - start)? {
                span.cpu_address.ok_or(Error::Argument)?;
                packet.ranges.push(Snapshot {
                    serial: span.serial,
                    offset: span.offset,
                    bytes: if storage {
                        self.capture_storage_source(span, &mut observation)?
                    } else {
                        std::sync::Arc::new(self.gpu_storage_read(
                            span.serial,
                            span.offset,
                            span.size as usize,
                        )?)
                    },
                    valid: Vec::new(),
                    all_valid: true,
                });
            }
        }
        Ok(packet)
    }

    pub(in crate::native) fn uniform_read(
        &self,
        address: u64,
        size: usize,
    ) -> Result<Vec<u8>, Error> {
        let mut bytes = self.gpu_read(address, size)?;
        let spans = self.gpu_spans(address, size as u64)?;
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        if let Some(packet) = &visibility.active {
            let mut base = 0usize;
            for span in spans {
                for r in &packet.ranges {
                    if r.serial != span.serial {
                        continue;
                    }
                    let lo = span.offset.max(r.offset);
                    let hi = (span.offset + span.size).min(r.offset + r.bytes.len() as u64);
                    if lo < hi {
                        let dst = base + (lo - span.offset) as usize;
                        let src = (lo - r.offset) as usize;
                        let n = (hi - lo) as usize;
                        for i in 0..n {
                            if r.all_valid || r.valid[src + i] {
                                bytes[dst + i] = r.bytes[src + i];
                            }
                        }
                    }
                }
                base += span.size as usize;
            }
        }
        Ok(bytes)
    }

    /// Preserve each still-valid captured byte independently. Uncovered bytes
    /// come from the ordered GPU owner, never a later canonical CPU recapture.
    pub(in crate::native) fn captured_uniform(
        &self,
        address: u64,
        size: usize,
    ) -> Result<(Vec<u8>, Vec<bool>), Error> {
        let spans = self.gpu_spans(address, size as u64)?;
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let mut bytes = vec![0; size];
        let mut covered = vec![false; size];
        let Some(packet) = &visibility.active else {
            return Ok((bytes, covered));
        };
        let mut base = 0usize;
        for span in spans {
            for snapshot in &packet.ranges {
                if snapshot.serial != span.serial {
                    continue;
                }
                let lo = span.offset.max(snapshot.offset);
                let hi =
                    (span.offset + span.size).min(snapshot.offset + snapshot.bytes.len() as u64);
                if lo < hi {
                    let dst = base + (lo - span.offset) as usize;
                    let src = (lo - snapshot.offset) as usize;
                    let len = (hi - lo) as usize;
                    for i in 0..len {
                        if snapshot.all_valid || snapshot.valid[src + i] {
                            bytes[dst + i] = snapshot.bytes[src + i];
                            covered[dst + i] = true;
                        }
                    }
                }
            }
            base += span.size as usize;
        }
        Ok((bytes, covered))
    }

    /// Fast immutable source witness; retaining the Arc prevents identity reuse.
    /// Return only a fully valid, contiguous captured interval. Mixed inputs
    /// still use per-byte composition, never a later CPU recapture.
    pub(in crate::native) fn captured_storage_source(
        &self,
        address: u64,
        size: u64,
    ) -> Result<Option<(std::sync::Arc<Vec<u8>>, usize)>, Error> {
        let spans = self.gpu_spans(address, size)?;
        let [span] = spans.as_slice() else {
            return Ok(None);
        };
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let Some(packet) = &visibility.active else {
            return Ok(None);
        };
        for r in &packet.ranges {
            if r.serial != span.serial || span.offset < r.offset {
                continue;
            }
            let start = usize::try_from(span.offset - r.offset).map_err(|_| Error::Argument)?;
            let end = start
                .checked_add(usize::try_from(size).map_err(|_| Error::Argument)?)
                .ok_or(Error::Argument)?;
            if end <= r.bytes.len() && (r.all_valid || r.valid[start..end].iter().all(|v| *v)) {
                return Ok(Some((r.bytes.clone(), start)));
            }
        }
        Ok(None)
    }

    pub(in crate::native) fn acquire_uniforms(&self, epoch: u64) -> Result<(), Error> {
        let mut v = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let read_epoch = v.epoch;
        let Some(p) = &v.active else {
            return Ok(());
        };
        if epoch <= p.cpu_epoch {
            return Ok(());
        }
        let mut p = v.active.take().ok_or(Error::Argument)?;
        drop(v);
        // Never hold visibility across AddressSpace/backing reads. A GPU write
        // during the copy remains in history and invalidates its exact aliases.
        let refreshed = (|| {
            for r in &mut p.ranges {
                r.bytes = std::sync::Arc::new(self.gpu_storage_read(
                    r.serial,
                    r.offset,
                    r.bytes.len(),
                )?);
                r.valid.clear();
                r.all_valid = true;
            }
            Ok(())
        })();
        let mut v = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        for &(written, serial, offset, size) in &v.writes {
            if written > read_epoch {
                for r in &mut p.ranges {
                    if r.serial == serial && overlaps(r.offset, r.bytes.len() as u64, offset, size)
                    {
                        r.invalidate(offset, size);
                    }
                }
            }
        }
        if refreshed.is_ok() {
            p.cpu_epoch = epoch;
            p.epoch = read_epoch;
        }
        v.active = Some(p);
        refreshed
    }

    pub(in crate::native::asynchronous) fn adopt_packet(&self, mut p: Packet) -> Result<(), Error> {
        let mut v = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        for &(epoch, serial, offset, size) in &v.writes {
            if epoch > p.epoch {
                for r in &mut p.ranges {
                    if r.serial == serial && overlaps(r.offset, r.bytes.len() as u64, offset, size)
                    {
                        r.invalidate(offset, size);
                    }
                }
            }
        }
        v.active = Some(p);
        Ok(())
    }

    pub(in crate::native::asynchronous) fn release_packet(&self) -> Result<Packet, Error> {
        self.asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .active
            .take()
            .ok_or(Error::Argument)
    }

    pub(in crate::native::asynchronous) fn prune_writes(&self) -> Result<(), Error> {
        let oldest = self
            .asynchronous
            .queues
            .values()
            .flat_map(|q| q.iter())
            .map(|j| j.packet.epoch)
            .chain(self.asynchronous.recording_packet_epoch)
            .min();
        let mut v = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        if let Some(epoch) = oldest {
            v.writes.retain(|w| w.0 > epoch);
        } else {
            v.writes.clear();
        }
        Ok(())
    }
}
