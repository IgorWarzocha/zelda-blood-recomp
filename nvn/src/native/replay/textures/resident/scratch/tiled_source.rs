//! A dedicated tiled source survives unrelated readback/scatter conversions.
use super::*;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

// The regular retained workspace can consume half of the bridge budget.
// Preserve at least another quarter for retiring and transient allocations.
const CAPACITY: u64 = BUDGET / 4;

#[derive(PartialEq, Eq)]
pub(in crate::native::replay::textures) struct TiledSource {
    pub(in crate::native::replay::textures) owner: u64,
    pub(in crate::native::replay::textures) image: u64,
    pub(in crate::native::replay::textures) generation: u64,
    pub(in crate::native::replay::textures) levels: BTreeSet<(u32, u32)>,
}

#[derive(Default)]
enum Buffer {
    #[default]
    Unallocated,
    Ready {
        id: u64,
        bytes: u64,
    },
    Oversized,
}

#[derive(Default)]
pub(super) struct Slot {
    buffer: Buffer,
    source: Option<TiledSource>,
}

impl Slot {
    pub(super) fn bytes(&self) -> u64 {
        match self.buffer {
            Buffer::Ready { bytes, .. } => bytes,
            _ => 0,
        }
    }
}

impl Executor {
    pub(in crate::native::replay::textures) fn tiled_replica_buffer(
        &mut self,
        source: &TiledSource,
        bytes: u64,
    ) -> Result<Option<(u64, bool)>, Error> {
        if bytes > CAPACITY {
            report("oversized", bytes);
            return Ok(None);
        }
        if matches!(self.bridge_scratch.tiled_source.buffer, Buffer::Unallocated) {
            let buffer = self.id()?;
            self.gpu
                .create_buffer(buffer, CAPACITY)
                .map_err(Error::Renderer)?;
            let allocated = match self.gpu.buffer_allocation_bytes(buffer) {
                Ok(bytes) => bytes,
                Err(error) => {
                    self.gpu.destroy_buffer(buffer).map_err(Error::Renderer)?;
                    return Err(Error::Renderer(error));
                }
            };
            if allocated > CAPACITY {
                self.gpu.destroy_buffer(buffer).map_err(Error::Renderer)?;
                self.bridge_scratch.tiled_source.buffer = Buffer::Oversized;
                report("allocation-over-cap", allocated);
                return Ok(None);
            }
            self.bridge_scratch.tiled_source.buffer = Buffer::Ready {
                id: buffer,
                bytes: allocated,
            };
        }
        let slot = &mut self.bridge_scratch.tiled_source;
        let Buffer::Ready { id: buffer, .. } = slot.buffer else {
            return Ok(None);
        };
        let reuse = slot.source.as_ref() == Some(source);
        if !reuse {
            if let Some(prior) = &slot.source
                && prior.image == source.image
                && prior.owner == source.owner
            {
                if prior.generation == source.generation {
                    report("different-levels", bytes);
                } else {
                    report("new-generation", bytes);
                }
            }
            // Clear the witness before recording a new fill. The Vulkan
            // ledger orders it after all earlier detiles that read the slot.
            slot.source = None;
        } else {
            report("reuse", bytes);
        }
        Ok(Some((buffer, reuse)))
    }

    pub(in crate::native::replay::textures) fn commit_tiled_replica_source(
        &mut self,
        source: TiledSource,
        bytes: u64,
    ) {
        self.bridge_scratch.tiled_source.source = Some(source);
        report("recorded", bytes);
    }
}

fn report(route: &str, bytes: u64) {
    static REUSES: AtomicU64 = AtomicU64::new(0);
    static RECORDS: AtomicU64 = AtomicU64::new(0);
    static NEW_GENERATIONS: AtomicU64 = AtomicU64::new(0);
    static DIFFERENT_LEVELS: AtomicU64 = AtomicU64::new(0);
    static FALLBACKS: AtomicU64 = AtomicU64::new(0);
    let count = match route {
        "reuse" => &REUSES,
        "recorded" => &RECORDS,
        "new-generation" => &NEW_GENERATIONS,
        "different-levels" => &DIFFERENT_LEVELS,
        _ => &FALLBACKS,
    }
    .fetch_add(1, Relaxed)
        + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: tiled replica source route={route} count={count} source_bytes={bytes}; replica detiles use the ordinary queued buffer dependencies"
        );
    }
}
