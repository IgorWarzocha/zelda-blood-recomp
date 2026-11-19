//! Queue generations for exact CPU leaves selected later by real GPU pointers.
use crate::native::DeviceSession;
mod gpu;
pub(in crate::native) use gpu::PacketGpuInputs;
mod history;
use super::*;
use crate::native::{
    replay::Range,
    virtual_pool::{PoolInfo, Span},
};
use std::sync::Arc;

pub(super) struct Checkpoint {
    capture: Capture,
    canonical: HashMap<u64, crate::native::range_versions::Versions>,
    pools: Arc<[PoolInfo]>,
    epoch: u64,
    gpu: gpu::Generations,
}

enum Capture {
    History(::memory::CpuReadGeneration),
    Unchanged(::memory::CpuWriteCheckpoint),
}

impl Checkpoint {
    pub(super) fn retained_len(&self, sources: &mut std::collections::HashSet<usize>) -> usize {
        std::mem::size_of::<Self>()
            + match &self.capture {
                Capture::History(generation) => generation.retained_len(),
                Capture::Unchanged(native) => native.retained_len(),
            }
            + self
                .canonical
                .values()
                .map(crate::native::range_versions::Versions::retained_len)
                .sum::<usize>()
            + self.canonical.capacity()
                * std::mem::size_of::<(u64, crate::native::range_versions::Versions)>()
            + self.pools.len() * std::mem::size_of::<PoolInfo>()
            + self.gpu.capacity()
                * std::mem::size_of::<(u64, Vec<Arc<crate::native::replay::pools::GpuGeneration>>)>(
                )
            + self
                .gpu
                .values()
                .map(|generations| {
                    generations.capacity()
                        * std::mem::size_of::<Arc<crate::native::replay::pools::GpuGeneration>>()
                        + generations
                            .iter()
                            .map(|generation| generation.retained_len(sources))
                            .sum::<usize>()
                })
                .sum::<usize>()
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

impl DeviceSession {
    pub(in crate::native::asynchronous) fn checkpoint_native_targets(
        &self,
        packet: &mut Packet,
    ) -> Result<(), Error> {
        if !packet.native_roots.has_deferred_targets() {
            return Ok(());
        }
        self.checkpoint_native_packet(packet)
    }

    pub(super) fn checkpoint_native_packet(&self, packet: &mut Packet) -> Result<(), Error> {
        packet.target_checkpoint = None;
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "cpu-pointer-checkpoint",
            "native-import-generations",
        );
        let epoch = self.input_capture_epoch()?;
        let (pools, cpu_ranges) = {
            let catalog = self.pool_catalog()?;
            (catalog.imported_gpu_pools(), catalog.imported_cpu_ranges())
        };
        timing.resource(0, cpu_ranges.iter().map(|(lo, hi)| hi - lo).sum());
        // Subscribe while each real owner still holds its pending writers.
        // Completion may then retire those writers before CPU scopes exclude
        // their bytes; the original packet still retains their GPU generation.
        let gpu::Cut {
            generations: gpu,
            cpu_owned,
        } = self.capture_packet_gpu_generations(&pools)?;
        let scopes = self.cpu_generation_scopes(&cpu_ranges, cpu_owned);
        let canonical = {
            let visibility = self
                .shared
                .sync
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            pools
                .iter()
                .filter_map(|pool| {
                    visibility
                        .canonical_sources
                        .get(&pool.serial)
                        .map(|versions| (pool.serial, versions.clone()))
                })
                .collect()
        };
        let generation = ::memory::CpuReadGeneration::new(self.shared.memory.clone(), &scopes);
        match generation {
            Ok(generation) => {
                packet.target_checkpoint = Some(Arc::new(Checkpoint {
                    capture: Capture::History(generation),
                    canonical,
                    pools,
                    epoch,
                    gpu,
                }));
                return Ok(());
            }
            Err(error) => {
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!(
                    "nvn: scoped native CPU generation history unavailable: {error:?}; late-selected leaves require unchanged native checkpoint proof"
                ));
            }
        }
        let ranges: Vec<_> = cpu_ranges
            .iter()
            .map(|&(lo, hi)| (::memory::GuestAddr::new(lo), hi - lo))
            .collect();
        let native = self
            .shared
            .memory
            .lock()
            .map_err(|_| Error::Argument)?
            .cpu_write_checkpoint(&ranges);
        match native {
            Ok(native) => {
                packet.target_checkpoint = Some(Arc::new(Checkpoint {
                    capture: Capture::Unchanged(native),
                    canonical: HashMap::new(),
                    pools,
                    epoch,
                    gpu,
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
        if let Some(available) = self.capture_historical_queued_target(range)? {
            return Ok(available);
        }
        let pool = self.gpu_pool(range.address)?;
        let spans = self.gpu_spans(range.address, range.size)?;
        let (ticket, cpu_epoch, layout_len, checkpoint, gaps) = {
            let visibility = self
                .shared
                .sync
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
            .shared
            .sync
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
        packet.index.append(&packet.ranges);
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
                .shared
                .sync
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            if !Self::queued_target_canonical(&visibility, checkpoint, spans)? {
                return Ok(false);
            }
        }
        let Capture::Unchanged(native) = &checkpoint.capture else {
            return Ok(false);
        };
        let mut memory = self.shared.memory.lock().map_err(|_| Error::Argument)?;
        for span in spans {
            let Some(address) = span.cpu_address else {
                return Ok(false);
            };
            if !memory
                .cpu_write_unchanged_since(native, ::memory::GuestAddr::new(address), span.size)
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
