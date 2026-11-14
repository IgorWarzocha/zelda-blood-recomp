//! Exact CPU releases retain bytes, not permission to reread a later arena.
use super::*;
use crate::native::virtual_pool::PoolInfo;

#[derive(Clone)]
pub(super) struct Release {
    object: u64,
    pool: PoolInfo,
    snapshot: Snapshot,
}

impl Release {
    fn slice(&self, start: u64, end: u64) -> Self {
        let mut release = self.clone();
        let snapshot = &mut release.snapshot;
        let lo = (start - snapshot.offset) as usize;
        let hi = (end - snapshot.offset) as usize;
        snapshot.offset = start;
        snapshot.bytes.offset += lo;
        snapshot.bytes.size = hi - lo;
        if let Some(proof) = &mut snapshot.cpu_proof {
            proof.address += lo as u64;
        }
        snapshot.cpu_changed = snapshot
            .cpu_changed
            .iter()
            .filter_map(|range| {
                let start = range.start.max(lo);
                let end = range.end.min(hi);
                (start < end).then(|| start - lo..end - lo)
            })
            .collect();
        release
    }
}

impl Runtime {
    pub(in crate::native) fn release_mapped_cpu_range(
        &self,
        object: u64,
        offset: u64,
        size: u64,
    ) -> Result<(), Error> {
        if size == 0 {
            return Ok(());
        }
        let pool = self.pool_info(object)?;
        // Device-only and virtual backing retain their existing GPU path.
        if pool.cpu_base.is_none() || pool.flags & 0x309 != 0 {
            return Ok(());
        }
        let spans = vec![
            self.pool_catalog()?
                .storage_span(pool.serial, offset, size)?,
        ];
        let mut captured = Vec::new();
        let mut observation = ::memory::CpuWriteObservation::default();
        for span in &spans {
            if !self.pointer_capture_cpu_owned(&[*span])? {
                continue;
            }
            let (snapshots, _) =
                self.capture_storage_sources(*span, &mut observation, "cpu-mapped-release")?;
            if self.pointer_capture_cpu_owned(&[*span])? {
                captured.extend(snapshots.into_iter().filter(|s| s.cpu_proof.is_some()));
            }
        }
        let mut visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        // Even an opaque new flush supersedes old authority in its exact range.
        let mut retained = Vec::new();
        for old in visibility.flushed.drain(..) {
            let mut pieces = vec![old];
            for span in &spans {
                let mut next = Vec::new();
                for piece in pieces {
                    let start = piece.snapshot.offset;
                    let end = start + piece.snapshot.bytes.len() as u64;
                    if piece.snapshot.serial != span.serial
                        || end <= span.offset
                        || start >= span.offset + span.size
                    {
                        next.push(piece);
                        continue;
                    }
                    if start < span.offset {
                        next.push(piece.slice(start, span.offset));
                    }
                    if end > span.offset + span.size {
                        next.push(piece.slice(span.offset + span.size, end));
                    }
                }
                pieces = next;
            }
            retained.extend(pieces);
        }
        retained.extend(captured.into_iter().map(|snapshot| Release {
            object,
            pool,
            snapshot,
        }));
        visibility.flushed = retained;
        Ok(())
    }

    pub(in crate::native) fn retire_mapped_cpu_releases(&self, serial: u64) -> Result<(), Error> {
        self.asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .flushed
            .retain(|release| release.pool.serial != serial);
        Ok(())
    }

    pub(super) fn capture_mapped_cpu_releases(&self, packet: &mut Packet) -> Result<(), Error> {
        let releases = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .flushed
            .clone();
        let mut observation = ::memory::CpuWriteObservation::default();
        for release in releases {
            let snapshot = &release.snapshot;
            let pool = release.pool;
            if !self.pool_info(release.object).is_ok_and(|live| {
                live.serial == pool.serial
                    && live.generation == pool.generation
                    && live.cpu_base == pool.cpu_base
                    && live.size == pool.size
                    && live.flags == pool.flags
            }) {
                continue;
            }
            let Some(proof) = &snapshot.cpu_proof else {
                continue;
            };
            let size = snapshot.bytes.len() as u64;
            let spans =
                vec![
                    self.pool_catalog()?
                        .storage_span(snapshot.serial, snapshot.offset, size)?,
                ];
            if !self.pointer_capture_cpu_owned(&spans)?
                || self.canonical_source_version(snapshot.serial, snapshot.offset, size)?
                    != snapshot.canonical_version
            {
                continue;
            }
            let unchanged = self
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged_observed(&proof.stamp, &mut observation)
                .map_err(|error| {
                    Error::Unsupported(format!("mapped release generation: {error:?}"))
                })?;
            if unchanged
                && self.pointer_capture_cpu_owned(&spans)?
                && self.canonical_source_version(snapshot.serial, snapshot.offset, size)?
                    == snapshot.canonical_version
            {
                for span in spans {
                    for (offset, size) in packet.target_gaps(span) {
                        packet
                            .ranges
                            .push(release.slice(offset, offset + size).snapshot);
                    }
                }
            }
        }
        packet.index = index::Index::build(&packet.ranges);
        Ok(())
    }
}
