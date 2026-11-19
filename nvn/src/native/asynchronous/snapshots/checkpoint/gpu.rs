//! Original pending GPU generations bridge CPU-history exclusions and retirement.
use super::*;
use crate::native::DeviceSession;
use crate::native::{
    asynchronous::{CapturedInputPart, InputGeometry},
    replay::pools::GpuGeneration,
};
pub(super) type Generations = HashMap<u64, Vec<Arc<GpuGeneration>>>;

pub(super) struct Cut {
    pub generations: Generations,
    pub cpu_owned: Vec<(u64, u64)>,
}

#[derive(Debug)]
#[allow(dead_code)]
pub(in crate::native) struct TargetFacts {
    checkpoint_epoch: u64,
    mapping_matches: bool,
    capture: &'static str,
    cpu_history: Vec<(u64, u64)>,
    gpu: Vec<crate::native::replay::pools::GpuGenerationFacts>,
}

impl DeviceSession {
    /// Called only for an unavailable scalar. No guest bytes, waits or new proof.
    pub(in crate::native) fn queued_native_target_facts(
        &self,
        range: Range,
    ) -> Result<Option<TargetFacts>, Error> {
        let pool = self.gpu_pool(range.address)?;
        let spans = self.gpu_spans(range.address, range.size)?;
        let checkpoint = self
            .shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .active
            .as_ref()
            .and_then(|packet| packet.target_checkpoint.clone());
        let Some(checkpoint) = checkpoint else {
            return Ok(None);
        };
        let mut cpu_history = Vec::new();
        if let Capture::History(history) = &checkpoint.capture {
            for span in &spans {
                if let Some(address) = span.cpu_address {
                    cpu_history.extend(
                        history
                            .covered_ranges(::memory::GuestAddr::new(address), span.size)
                            .map_err(|_| Error::Argument)?
                            .into_iter()
                            .map(|(address, size)| (address.get(), size)),
                    );
                }
            }
        }
        let mut gpu = Vec::new();
        for span in &spans {
            if let Some(generations) = checkpoint.gpu.get(&span.serial) {
                for generation in generations {
                    gpu.push(generation.diagnostic_coverage(*span)?);
                }
            }
        }
        Ok(Some(TargetFacts {
            checkpoint_epoch: checkpoint.epoch,
            mapping_matches: checkpoint.contains(pool),
            capture: match &checkpoint.capture {
                Capture::History(_) => "history",
                Capture::Unchanged(_) => "unchanged",
            },
            cpu_history,
            gpu,
        }))
    }

    pub(super) fn capture_packet_gpu_generations(&self, pools: &[PoolInfo]) -> Result<Cut, Error> {
        let mut cpu_owned = self.captured_gpu_metadata_ownership()?;
        let owners = self.shared.sync.writers.buffer_owner_snapshot()?;
        let mut generations = Generations::new();
        for owner in owners {
            if let Some(cut) = owner.capture_generation(self, pools)? {
                cpu_owned.extend(cut.cpu_owned);
                if let Some(generation) = cut.gpu {
                    generations.entry(cut.serial).or_default().push(generation);
                }
            }
        }
        Ok(Cut {
            generations,
            cpu_owned,
        })
    }

    pub(in crate::native) fn captured_gpu_generation_inputs(
        &self,
        range: Range,
        geometry: &InputGeometry,
        gaps: &[Span],
    ) -> Result<PacketGpuInputs, Error> {
        let checkpoint = {
            let visibility = self
                .shared
                .sync
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            visibility
                .active
                .as_ref()
                .and_then(|packet| packet.target_checkpoint.clone())
        };
        let Some(checkpoint) = checkpoint else {
            return Ok(PacketGpuInputs::Gaps(Vec::new()));
        };
        let Some(pool) = self.checkpoint_input_pool(geometry)? else {
            return Ok(PacketGpuInputs::Gaps(Vec::new()));
        };
        if !checkpoint.contains(pool) {
            return Ok(PacketGpuInputs::Gaps(Vec::new()));
        }
        // A single generation has disjoint output fragments. Clipping cannot
        // reorder them. Competing generations keep original output positions
        // and arbitration, including ties, before the planner claims holes.
        let project = !geometry.spans().iter().any(|span| {
            checkpoint
                .gpu
                .get(&span.serial)
                .is_some_and(|generations| generations.len() > 1)
        });
        let spans = if project { gaps } else { geometry.spans() };
        let mut parts = Vec::new();
        let mut selected = crate::native::fast_map::FastMap::default();
        for span in spans {
            if let Some(generations) = checkpoint.gpu.get(&span.serial) {
                if selected.insert(span.serial, ()).is_none() {
                    for generation in generations {
                        parts.extend(generation.inputs(self, spans)?);
                    }
                }
            }
        }
        // The planner closes this mapping witness after all fallback tiers.
        parts.sort_unstable_by_key(|part| part.output.start);
        if !parts.is_empty() {
            use std::sync::atomic::{AtomicU64, Ordering};
            static USED: AtomicU64 = AtomicU64::new(0);
            let count = USED.fetch_add(1, Ordering::Relaxed) + 1;
            if count.is_power_of_two() {
                eprintln!(
                    "nvn: packet-original GPU generation inputs={count} address={:#x} bytes={} parts={}; original mapping, native version and captured/frozen copy lineage; immutable checked output, not current CPU authority",
                    range.address,
                    range.size,
                    parts.len()
                );
            }
        }
        Ok(if project {
            PacketGpuInputs::Gaps(parts)
        } else {
            PacketGpuInputs::Original(parts)
        })
    }
}

pub(in crate::native) enum PacketGpuInputs {
    Gaps(Vec<CapturedInputPart>),
    Original(Vec<CapturedInputPart>),
}
