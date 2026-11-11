//! Imported CPU uniforms: capture, ordered invalidation and packet ownership.
use super::*;

impl Runtime {
    pub(in crate::native::asynchronous) fn capture_uniforms(
        &self,
        ranges: Vec<crate::native::replay::Range>,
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
        };
        drop(visibility);
        let mut intervals = Vec::new();
        for range in ranges {
            if range.address == 0 || range.size == 0 {
                continue;
            }
            let pool = self.gpu_pool(range.address)?;
            // Physical, virtual, CPU_NO_ACCESS and GPU_NO_ACCESS are not an
            // imported CPU uniform arena. Their bytes follow GPU ordering.
            if pool.flags & 0x309 != 0 || pool.cpu_base.is_none() {
                continue;
            }
            let length = range.size.min(65536);
            let start = range.address & !255;
            let end = range
                .address
                .checked_add(length)
                .and_then(|n| n.checked_add(255))
                .ok_or(Error::Argument)?
                & !255;
            let start = start.max(pool.base);
            let end = end.min(pool.base.checked_add(pool.size).ok_or(Error::Argument)?);
            intervals.push((start, end));
        }
        intervals.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (start, end) in intervals {
            if let Some(last) = merged.last_mut() {
                if start <= last.1 {
                    last.1 = last.1.max(end);
                    continue;
                }
            }
            merged.push((start, end));
        }
        for (start, end) in merged {
            for span in self.gpu_spans(start, end - start)? {
                span.cpu_address.ok_or(Error::Argument)?;
                packet.ranges.push(Snapshot {
                    serial: span.serial,
                    offset: span.offset,
                    bytes: self.gpu_storage_read(span.serial, span.offset, span.size as usize)?,
                    valid: vec![true; span.size as usize],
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
                            if r.valid[src + i] {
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
                        if snapshot.valid[src + i] {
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
                r.bytes = self.gpu_storage_read(r.serial, r.offset, r.bytes.len())?;
                r.valid.fill(true);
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
