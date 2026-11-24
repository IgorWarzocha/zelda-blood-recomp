//! Optional samples keep their first admitted CPU version without a packed copy.
use super::*;
use memory::{CpuReadGeneration, CpuWriteObservation, GuestAddr, PAGE_SIZE};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

// A live capture may save every page it covers. Separately bound permanent
// synchronous native-watch promotion, including captures no longer retained.
const HISTORY_LIMIT: u64 = 128 << 20;
const PROMOTION_LIMIT: u64 = 256 << 20;

#[derive(Default)]
pub(in crate::graphics::guest_memory::texture) struct HistoryBudget(AtomicU64);

struct Credit {
    budget: Arc<HistoryBudget>,
    charge: u64,
}

impl HistoryBudget {
    fn reserve(self: &Arc<Self>, addr: u64, len: u64) -> Option<Credit> {
        let end = addr.checked_add(len)?.checked_next_multiple_of(PAGE_SIZE)?;
        let pages = end.checked_sub(addr / PAGE_SIZE * PAGE_SIZE)? / PAGE_SIZE;
        // Worst-case original bytes and saved-page/tree ownership.
        let charge = pages.checked_mul(PAGE_SIZE + 512)?.checked_add(1024)?;
        self.0
            .fetch_update(Relaxed, Relaxed, |used| {
                used.checked_add(charge)
                    .filter(|&next| next <= HISTORY_LIMIT)
            })
            .ok()?;
        Some(Credit {
            budget: self.clone(),
            charge,
        })
    }
}

impl Drop for Credit {
    fn drop(&mut self) {
        self.budget.0.fetch_sub(self.charge, Relaxed);
    }
}

pub(super) struct History {
    generation: CpuReadGeneration,
    addr: GuestAddr,
    bytes: u64,
    _credit: Credit,
}

impl History {
    pub(super) fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(super) fn read(&self) -> Result<Arc<Vec<u8>>, BootFault> {
        self.generation
            .read_at_capture(self.addr, self.bytes)
            .map_err(|detail| BootFault::Memory { detail })?
            .ok_or_else(|| fault("NVN sampled image lost its original CPU generation"))
    }
}

impl TextureBinding {
    /// Keep a live shared packed/surface hit before opening a new byte cut.
    /// Only the watch-backed full CPU source can install history instead.
    pub(super) fn capture_sampled_history(
        &self,
        device: &nvn::Preparation,
        state: &mut State,
    ) -> Result<bool, BootFault> {
        let pool = &self.owner.pool;
        let Some(source) = pool.source.filter(|_| !pool.is_virtual()) else {
            return Ok(false);
        };
        let base = add(source, self.storage - pool.address)?;
        let size = self.layout.size;
        let end = add(base, size)?;
        let addr = GuestAddr::new(base);
        let key = self
            .share_key(device)?
            .expect("physical CPU-backed texture key");
        let (existing, budget) = {
            let shared = self.owner.shared.lock().map_err(fault)?;
            (
                shared.has_cpu_candidate(key),
                shared.sampled_history.clone(),
            )
        };
        if existing {
            let mut memory = self
                .owner
                .space
                .lock()
                .map_err(|_| BootFault::Poisoned { what: "memory" })?;
            if memory.cpu_guard().is_some_and(|g| g.overlaps(base, size)) {
                return Ok(false);
            }
            let range = base..end;
            if let Some(bytes) = memory
                .cpu_source_observe(range.clone(), &mut CpuWriteObservation::default())
                .map_err(|detail| BootFault::Memory { detail })?
                && let Some(found) = self
                    .owner
                    .shared
                    .lock()
                    .map_err(fault)?
                    .reuse(key, Some((bytes, range)))
            {
                match found {
                    sharing::Shared::Surface(image) => state.surface = Some(image),
                    sharing::Shared::Packed(seed) => state.captured = Some(seed),
                }
                return Ok(true);
            }
        }
        let Some(credit) = budget.reserve(base, size) else {
            decline("history-budget", size);
            return Ok(false);
        };
        let Some(generation) =
            CpuReadGeneration::capture_cpu_owned(&self.owner.space, addr, size, PROMOTION_LIMIT)
                .map_err(|detail| BootFault::Memory { detail })?
        else {
            decline("source-or-promotion", size);
            return Ok(false);
        };
        let seed = Arc::new(CpuSeed::history(History {
            generation,
            addr,
            bytes: size,
            _credit: credit,
        }));
        platform::frame_trace::event(
            "nvn_sampled_history_capture",
            format_args!("seed={:p} bytes={size}", Arc::as_ptr(&seed)),
        );
        state.captured = Some(seed);
        Ok(true)
    }
}

fn decline(reason: &'static str, bytes: u64) {
    platform::frame_trace::event(
        "nvn_sampled_history_decline",
        format_args!("reason={reason} bytes={bytes}"),
    );
}
