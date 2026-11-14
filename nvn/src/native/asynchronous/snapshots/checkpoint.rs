//! Queue generations for exact CPU leaves selected later by real GPU pointers.
use super::*;
use crate::native::{
    replay::Range,
    virtual_pool::{PoolInfo, Span},
};
use std::sync::Arc;

pub(super) struct Checkpoint {
    native: ::memory::CpuWriteCheckpoint,
    pools: Vec<PoolInfo>,
    epoch: u64,
}

impl Checkpoint {
    pub(super) fn retained_len(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.native.retained_len()
            + self.pools.capacity() * std::mem::size_of::<PoolInfo>()
    }

    fn contains(&self, pool: PoolInfo) -> bool {
        self.pools
            .binary_search_by_key(&pool.serial, |pool| pool.serial)
            .ok()
            .is_some_and(|i| {
                let queued = self.pools[i];
                queued.generation == pool.generation
                    && queued.base == pool.base
                    && queued.size == pool.size
                    && queued.cpu_base == pool.cpu_base
                    && queued.flags == pool.flags
            })
    }
}

impl Packet {
    pub(super) fn target_gaps(&self, span: Span) -> Vec<(u64, u64)> {
        let end = span.offset + span.size;
        let mut valid = Vec::new();
        for i in self.index.overlapping(span.serial, span.offset, span.size) {
            let snapshot = &self.ranges[i];
            let mut at = span.offset.max(snapshot.offset);
            let limit = end.min(snapshot.offset + snapshot.bytes.len() as u64);
            for cut in &snapshot.invalid {
                let lo = snapshot.offset + cut.start as u64;
                let hi = snapshot.offset + cut.end as u64;
                if hi <= at || lo >= limit {
                    continue;
                }
                if at < lo {
                    valid.push((at, lo.min(limit)));
                }
                at = at.max(hi).min(limit);
            }
            if at < limit {
                valid.push((at, limit));
            }
        }
        valid.sort_unstable();
        let mut gaps = Vec::new();
        let mut at = span.offset;
        for (lo, hi) in valid.into_iter().chain(std::iter::once((end, end))) {
            if at < lo {
                gaps.push((at, lo - at));
            }
            at = at.max(hi);
        }
        gaps
    }
}

impl Runtime {
    pub(in crate::native::asynchronous) fn checkpoint_native_targets(
        &self,
        packet: &mut Packet,
        roots: &[NativeRoot],
    ) -> Result<(), Error> {
        if !roots
            .iter()
            .any(|root| root.deferred.is_some() && root.range.is_none())
        {
            return Ok(());
        }
        self.capture_mapped_cpu_releases(packet)?;
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "cpu-pointer-checkpoint",
            "native-import-generations",
        );
        let epoch = self.input_capture_epoch()?;
        let pools = self.pool_catalog()?.imported_gpu_pools();
        timing.resource(0, pools.iter().map(|pool| pool.size).sum());
        let ranges: Vec<_> = pools
            .iter()
            .map(|pool| (::memory::GuestAddr::new(pool.cpu_base.unwrap()), pool.size))
            .collect();
        let native = self
            .memory
            .lock()
            .map_err(|_| Error::Argument)?
            .cpu_write_checkpoint(&ranges);
        match native {
            Ok(native) => {
                packet.target_checkpoint = Some(Arc::new(Checkpoint {
                    native,
                    pools,
                    epoch,
                }))
            }
            Err(error) => {
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!(
                    "nvn: native imported-pool queue checkpoint unavailable: {error:?}; late-selected CPU leaves retain the executed guard"
                ));
            }
        }
        Ok(())
    }

    pub(in crate::native) fn capture_unchanged_queued_target(
        &self,
        range: Range,
    ) -> Result<bool, Error> {
        if self.capture_released_queued_target(range)? {
            return Ok(true);
        }
        let pool = self.gpu_pool(range.address)?;
        let spans = self.gpu_spans(range.address, range.size)?;
        let (ticket, cpu_epoch, layout_len, checkpoint, gaps) = {
            let visibility = self
                .asynchronous
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            let Some(packet) = &visibility.active else {
                return Ok(false);
            };
            let Some(checkpoint) = packet.target_checkpoint.clone() else {
                return Ok(false);
            };
            if !checkpoint.contains(pool) {
                return Ok(false);
            }
            let mut gaps = Vec::new();
            for &span in &spans {
                for (offset, size) in packet.target_gaps(span) {
                    gaps.push(Span {
                        offset,
                        size,
                        cpu_address: span.cpu_address.map(|base| base + offset - span.offset),
                        ..span
                    });
                }
            }
            (
                packet.ticket,
                packet.cpu_epoch,
                packet.ranges.len(),
                checkpoint,
                gaps,
            )
        };
        if gaps.is_empty() {
            return Ok(true);
        }
        if !self.queued_target_unchanged(&checkpoint, pool, &spans)? {
            return Ok(false);
        }
        let mut snapshots = Vec::new();
        let mut observation = ::memory::CpuWriteObservation::default();
        for span in gaps {
            let (captured, _) =
                self.capture_storage_sources(span, &mut observation, "cpu-queued-target")?;
            if captured.iter().any(|source| {
                source.cpu_proof.is_none() || source.canonical_version > checkpoint.epoch
            }) {
                return Ok(false);
            }
            snapshots.extend(captured);
        }
        if !self.queued_target_unchanged(&checkpoint, pool, &spans)? {
            return Ok(false);
        }
        let mut visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        if !Self::queued_target_canonical(&visibility, &checkpoint, &spans)? {
            return Ok(false);
        }
        let Some(packet) = &mut visibility.active else {
            return Ok(false);
        };
        if packet.ticket != ticket
            || packet.cpu_epoch != cpu_epoch
            || packet.ranges.len() != layout_len
            || !packet
                .target_checkpoint
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &checkpoint))
        {
            return Ok(false);
        }
        packet.ranges.extend(snapshots);
        packet.index = index::Index::build(&packet.ranges);
        use std::sync::atomic::{AtomicU64, Ordering};
        static CAPTURED: AtomicU64 = AtomicU64::new(0);
        let count = CAPTURED.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: checkpoint-backed queued target captures={count} ticket={ticket} address={:#x} bytes={}; native CPU pages, canonical generation and original mapping unchanged since queue capture",
                range.address, range.size
            );
        }
        Ok(true)
    }

    fn queued_target_canonical(
        visibility: &Visibility,
        checkpoint: &Checkpoint,
        spans: &[Span],
    ) -> Result<bool, Error> {
        for span in spans {
            // Canonical versions are global visibility epochs. A fresh equal
            // version around this read alone cannot prove the queued bytes.
            let version = visibility
                .canonical_sources
                .get(&span.serial)
                .map_or(Ok(0), |versions| versions.version(span.offset, span.size))?;
            if version > checkpoint.epoch {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn queued_target_unchanged(
        &self,
        checkpoint: &Checkpoint,
        original: PoolInfo,
        spans: &[Span],
    ) -> Result<bool, Error> {
        if !self
            .gpu_pool(original.base)
            .is_ok_and(|current| current.serial == original.serial && checkpoint.contains(current))
            || !self.pointer_capture_cpu_owned(spans)?
        {
            return Ok(false);
        }
        {
            let visibility = self
                .asynchronous
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            if !Self::queued_target_canonical(&visibility, checkpoint, spans)? {
                return Ok(false);
            }
        }
        let mut memory = self.memory.lock().map_err(|_| Error::Argument)?;
        for span in spans {
            let Some(address) = span.cpu_address else {
                return Ok(false);
            };
            if !memory
                .cpu_write_unchanged_since(
                    &checkpoint.native,
                    ::memory::GuestAddr::new(address),
                    span.size,
                )
                .map_err(|error| {
                    Error::Unsupported(format!("queued native target generation: {error:?}"))
                })?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
