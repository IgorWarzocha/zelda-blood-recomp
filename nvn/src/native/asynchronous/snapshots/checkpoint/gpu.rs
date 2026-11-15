//! Original pending GPU generations bridge CPU-history exclusions and retirement.
use super::*;
use crate::native::{asynchronous::CapturedInputPart, replay::pools::GpuGeneration};
pub(super) type Generations = HashMap<u64, Vec<Arc<GpuGeneration>>>;

pub(super) struct Cut {
    pub generations: Generations,
    pub cpu_owned: Vec<(u64, u64)>,
}

impl Runtime {
    pub(super) fn capture_packet_gpu_generations(&self, pools: &[PoolInfo]) -> Result<Cut, Error> {
        let mut cpu_owned = self.captured_gpu_metadata_ownership()?;
        let owners = self.asynchronous.writers.buffer_owner_snapshot()?;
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
    ) -> Result<Vec<CapturedInputPart>, Error> {
        let pool = self.gpu_pool(range.address)?;
        let spans = self.gpu_spans(range.address, range.size)?;
        let checkpoint = {
            let visibility = self
                .asynchronous
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            visibility
                .active
                .as_ref()
                .and_then(|packet| packet.target_checkpoint.clone())
        };
        let Some(checkpoint) = checkpoint else {
            return Ok(Vec::new());
        };
        if !checkpoint.contains(pool) {
            return Ok(Vec::new());
        }
        let mut parts = Vec::new();
        for (i, span) in spans.iter().enumerate() {
            if spans[..i]
                .iter()
                .any(|previous| previous.serial == span.serial)
            {
                continue;
            }
            if let Some(generations) = checkpoint.gpu.get(&span.serial) {
                for generation in generations {
                    parts.extend(generation.inputs(self, &spans)?);
                }
            }
        }
        if !self
            .gpu_pool(pool.base)
            .is_ok_and(|current| checkpoint.contains(current))
        {
            return Ok(Vec::new());
        }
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
        Ok(parts)
    }
}
