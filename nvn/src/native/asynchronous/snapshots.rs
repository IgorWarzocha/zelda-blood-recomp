//! Imported CPU uniform ranges, captured before the guest API returns.
use super::*;
#[derive(Default)]
pub(super) struct Visibility {
    epoch: u64,
    writes: Vec<(u64, u64, u64, u64)>,
    // Current GPU mutation intervals per live physical backing. Disjoint
    // neighbours do not invalidate a source; this is not mutation history.
    texture_sources: HashMap<u64, super::source_versions::Versions>,
    pub(super) active: Option<Packet>,
    cpu_epoch: u64,
    events: HashMap<u64, u64>,
    gpu_events: HashMap<u64, ReplayEpoch>,
    owners: HashMap<u64, u64>,
}
#[derive(Default)]
pub(super) struct Packet {
    epoch: u64,
    cpu_epoch: u64,
    ranges: Vec<Snapshot>,
}
struct Snapshot {
    serial: u64,
    offset: u64,
    bytes: Vec<u8>,
    valid: Vec<bool>,
}
impl Snapshot {
    fn invalidate(&mut self, offset: u64, size: u64) {
        let lo = self.offset.max(offset);
        let hi = (self.offset + self.bytes.len() as u64).min(offset.saturating_add(size));
        if lo < hi {
            self.valid[(lo - self.offset) as usize..(hi - self.offset) as usize].fill(false);
        }
    }
}
impl Packet {
    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }
    pub(super) fn len(&self) -> usize {
        self.ranges.iter().map(|r| r.bytes.len()).sum()
    }
}
fn overlaps(a: u64, n: u64, b: u64, m: u64) -> bool {
    a < b.saturating_add(m) && b < a.saturating_add(n)
}
impl Visibility {
    fn written(&mut self, aliases: &[crate::native::virtual_pool::Span]) -> Result<(), Error> {
        self.invalidated(aliases)?;
        for alias in aliases {
            self.texture_sources
                .entry(alias.serial)
                .or_default()
                .write(alias.offset, alias.size, self.epoch)?;
        }
        Ok(())
    }

    /// Ordered GPU content invalidates captured CPU inputs immediately, but
    /// this does not claim that canonical guest bytes have been written back.
    fn invalidated(&mut self, aliases: &[crate::native::virtual_pool::Span]) -> Result<(), Error> {
        self.epoch = self.epoch.checked_add(1).ok_or(Error::Argument)?;
        let epoch = self.epoch;
        for alias in aliases {
            self.writes
                .push((epoch, alias.serial, alias.offset, alias.size));
            if let Some(packet) = &mut self.active {
                for range in &mut packet.ranges {
                    if range.serial == alias.serial
                        && overlaps(
                            range.offset,
                            range.bytes.len() as u64,
                            alias.offset,
                            alias.size,
                        )
                    {
                        range.invalidate(alias.offset, alias.size);
                    }
                }
            }
        }
        Ok(())
    }
}
impl Runtime {
    pub(in crate::native) fn attach_event(&self, address: u64, attach: bool) -> Result<(), Error> {
        let mut v = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        if attach {
            let count = v.owners.entry(address).or_default();
            *count = count.checked_add(1).ok_or(Error::Argument)?;
        } else if let Some(count) = v.owners.get_mut(&address) {
            *count -= 1;
            if *count == 0 {
                v.owners.remove(&address);
                v.events.remove(&address);
                v.gpu_events.remove(&address);
            }
        }
        Ok(())
    }
    pub(super) fn capture_uniforms(
        &self,
        ranges: Vec<super::super::replay::Range>,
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
    pub(in crate::native) fn note_gpu_write(
        &self,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<(), Error> {
        self.note_gpu_write_ranges(serial, &[(offset, size)])
    }

    /// Publish one completed canonical mutation batch. Alias discovery is per
    /// backing batch, not per changed byte/page; gaps remain unmodified and do
    /// not invalidate unrelated source ranges. All intervals share one epoch.
    pub(in crate::native) fn note_gpu_write_ranges(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        let aliases = self.gpu_write_range_aliases(serial, ranges)?;
        if aliases.is_empty() {
            return Ok(());
        }
        self.asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .written(&aliases)
    }

    pub(in crate::native) fn invalidate_gpu_uniform_ranges(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        let aliases = self.gpu_write_range_aliases(serial, ranges)?;
        if aliases.is_empty() {
            return Ok(());
        }
        self.asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .invalidated(&aliases)
    }

    fn gpu_write_range_aliases(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
    ) -> Result<Vec<crate::native::virtual_pool::Span>, Error> {
        let mut ranges = ranges
            .iter()
            .filter(|(_, size)| *size != 0)
            .map(|&(start, size)| Ok((start, start.checked_add(size).ok_or(Error::Argument)?)))
            .collect::<Result<Vec<_>, Error>>()?;
        if ranges.is_empty() {
            return Ok(Vec::new());
        }
        ranges.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (lo, hi) in ranges {
            if let Some(last) = merged.last_mut().filter(|last| lo <= last.1) {
                last.1 = last.1.max(hi);
            } else {
                merged.push((lo, hi));
            }
        }
        let start = merged[0].0;
        let end = merged.last().ok_or(Error::Argument)?.1;
        let source = self
            .pool_catalog()?
            .storage_span(serial, start, end - start)?;
        let aliases = self.gpu_write_alias_spans(serial, start, end - start)?;
        let mut clipped = Vec::new();
        for alias in aliases {
            let relative = match (source.cpu_address, alias.cpu_address) {
                (Some(base), Some(address)) => address.checked_sub(base).ok_or(Error::Argument)?,
                (None, None) if alias.serial == serial => {
                    alias.offset.checked_sub(start).ok_or(Error::Argument)?
                }
                _ => return Err(Error::Argument),
            };
            let alias_start = start.checked_add(relative).ok_or(Error::Argument)?;
            let alias_end = alias_start.checked_add(alias.size).ok_or(Error::Argument)?;
            for &(lo, hi) in &merged {
                let lo = lo.max(alias_start);
                let hi = hi.min(alias_end);
                if lo < hi {
                    let delta = lo - alias_start;
                    clipped.push(crate::native::virtual_pool::Span {
                        offset: alias.offset.checked_add(delta).ok_or(Error::Argument)?,
                        size: hi - lo,
                        cpu_address: alias.cpu_address.map(|address| address + delta),
                        ..alias
                    });
                }
            }
        }
        if clipped.is_empty() {
            return Err(Error::Argument);
        }
        Ok(clipped)
    }
    pub(in crate::native) fn texture_source_version(
        &self,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<u64, Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        visibility
            .texture_sources
            .get(&serial)
            .map_or(Ok(0), |v| v.version(offset, size))
    }

    pub(in crate::native) fn prune_texture_source_versions(&self) -> Result<(), Error> {
        let live = self.live_pool_serials()?;
        self.asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .texture_sources
            .retain(|serial, _| live.contains(serial));
        Ok(())
    }
    pub(in crate::native) fn signal_event_word(
        &self,
        address: u64,
        mode: crate::record::EventSignalMode,
        value: u32,
        producer: Option<ReplayEpoch>,
    ) -> Result<(), Error> {
        if producer.is_none() {
            self.publish_cpu_sources();
        }
        let aliases = if producer.is_some() {
            self.gpu_cpu_word_spans(address, 4)?
        } else {
            Vec::new()
        };
        let mut v = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let cpu_epoch = if producer.is_none() {
            v.cpu_epoch.checked_add(1).ok_or(Error::Argument)?
        } else {
            v.cpu_epoch
        };
        if producer.is_some() {
            v.written(&aliases)?;
        }
        // Source invalidation, provenance, and the release word share this
        // lock. No observer can pair a new source version with the old word.
        self.event_write_atomic(address, mode, value)?;
        if let Some(epoch) = producer {
            v.gpu_events.insert(address, epoch);
        } else {
            v.cpu_epoch = cpu_epoch;
            v.events.insert(address, cpu_epoch);
            v.gpu_events.remove(&address);
        }
        Ok(())
    }
    pub(in crate::native) fn event_snapshot(
        &self,
        address: u64,
    ) -> Result<super::super::events::word::Snapshot, Error> {
        let v = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        Ok(super::super::events::word::Snapshot {
            value: self.event_read_atomic(address)?,
            cpu_epoch: v.events.get(&address).copied().unwrap_or(0),
            gpu_epoch: v.gpu_events.get(&address).copied(),
        })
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
    pub(super) fn adopt_packet(&self, mut p: Packet) -> Result<(), Error> {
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
    pub(super) fn release_packet(&self) -> Result<Packet, Error> {
        self.asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .active
            .take()
            .ok_or(Error::Argument)
    }
    pub(super) fn prune_writes(&self) -> Result<(), Error> {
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
