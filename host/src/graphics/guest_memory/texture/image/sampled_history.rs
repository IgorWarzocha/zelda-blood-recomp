//! Optional samples keep their first admitted CPU version without a packed copy.
use super::*;
use memory::{CpuReadGeneration, CpuWriteObservation, GuestAddr, PAGE_SIZE};
use std::mem::MaybeUninit;
use std::{
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

// Charge for the worst case (every page copied), not only pages written so far.
// Forest reaches a 1.6 GiB source cohort with more than 8 GiB below memory.high.
const HISTORY_LIMIT: u64 = 1 << 30;
const BASE_HISTORY: u64 = 128 << 20;
// Keep headroom for the host and distinct packed upload bank. In first use an
// original generation and its new mapped upload may briefly coexist.
const HEADROOM_RESERVE: u64 = 4 << 30;

#[derive(Default)]
pub(in crate::graphics::guest_memory::texture) struct HistoryBudget {
    charged_bytes: AtomicU64,
    ceiling: AtomicU64,
    headroom_at: Mutex<Option<Instant>>,
    samples: AtomicU64,
}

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
        if self.charged_bytes.load(Relaxed).saturating_add(charge) > BASE_HISTORY {
            self.refresh_ceiling();
        }
        self.charged_bytes
            .try_update(Relaxed, Relaxed, |used| {
                let ceiling = self.ceiling.load(Relaxed).max(BASE_HISTORY);
                used.checked_add(charge).filter(|&next| next <= ceiling)
            })
            .ok()?;
        Some(Credit {
            budget: self.clone(),
            charge,
        })
    }

    fn refresh_ceiling(&self) {
        let Ok(mut sampled) = self.headroom_at.try_lock() else {
            return;
        };
        let now = Instant::now();
        if sampled.is_some_and(|last| now.duration_since(last) < Duration::from_millis(250)) {
            return;
        }
        // Outside the address-space and native allocation owners.
        let supported = platform::memory::memory_headroom().map_or(0, |pressure| {
            pressure
                .available_bytes
                .saturating_sub(HEADROOM_RESERVE)
                .min(HISTORY_LIMIT)
        });
        self.ceiling.store(supported, Relaxed);
        *sampled = Some(now);
    }

    pub(in crate::graphics::guest_memory::texture) fn report(
        &self,
        space: &crate::map::SharedSpace,
    ) {
        if !self.samples.fetch_add(1, Relaxed).is_multiple_of(32) {
            return;
        }
        let Some((promoted_bytes, copied_bytes)) = space
            .try_lock()
            .ok()
            .and_then(|memory| memory.cpu_read_generation_usage())
        else {
            return;
        };
        let charged_bytes = self.charged_bytes.load(Relaxed);
        let ceiling = self.ceiling.load(Relaxed).max(BASE_HISTORY);
        platform::frame_trace::event(
            "nvn_sampled_history_usage",
            format_args!(
                "charged_bytes={charged_bytes} ceiling={ceiling} promoted_bytes={promoted_bytes} physical_cow_copied_bytes={copied_bytes}"
            ),
        );
    }
}

impl Drop for Credit {
    fn drop(&mut self) {
        self.budget.charged_bytes.fetch_sub(self.charge, Relaxed);
    }
}

pub(super) struct History {
    generation: CpuReadGeneration,
    addr: GuestAddr,
    bytes: u64,
    serial: u64,
    _credit: Credit,
}

impl History {
    pub(super) fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(super) fn fill<'out>(
        &self,
        out: &'out mut [MaybeUninit<u8>],
    ) -> Result<&'out [u8], BootFault> {
        if out.len() as u64 != self.bytes {
            return Err(fault("NVN sampled history destination changed size"));
        }
        self.generation
            .read_at_capture_into(self.addr, out)
            .map_err(|detail| BootFault::Memory { detail })?
            .ok_or_else(|| fault("NVN sampled image lost its original CPU generation"))
    }

    pub(super) fn read(&self) -> Result<Arc<Vec<u8>>, BootFault> {
        self.generation
            .read_at_capture(self.addr, self.bytes)
            .map_err(|detail| BootFault::Memory { detail })?
            .ok_or_else(|| fault("NVN sampled image lost its original CPU generation"))
    }

    pub(super) fn report_read(&self, route: &'static str, placement: &'static str) {
        platform::frame_trace::event(
            "nvn_sampled_history_read",
            format_args!(
                "history={} bytes={} route={route} placement={placement}",
                self.serial, self.bytes
            ),
        );
    }
}

impl Drop for History {
    fn drop(&mut self) {
        if platform::frame_trace::event_enabled("nvn_sampled_history_retire") {
            platform::frame_trace::event(
                "nvn_sampled_history_retire",
                format_args!(
                    "history={} bytes={} saved_logical_bytes={}",
                    self.serial,
                    self.bytes,
                    self.generation.saved_bytes(),
                ),
            );
        }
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
        let want_storage = self.is_storage();
        let (key, _) = self
            .share_key_for(device, want_storage)?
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
                    sharing::Shared::Surface(image) => {
                        state.surface = Some(image);
                        state.surface_has_storage = self.records_storage(want_storage)?;
                    }
                    sharing::Shared::Packed(seed) => state.captured = Some(seed),
                }
                return Ok(true);
            }
        }
        let Some(credit) = budget.reserve(base, size) else {
            decline("history-budget", size);
            return Ok(false);
        };
        let generation = match CpuReadGeneration::capture_cpu_owned(
            &self.owner.space,
            addr,
            size,
            memory::CPU_SYNC_WATCH_BUDGET_BYTES,
        ) {
            Ok(Some(generation)) => generation,
            Ok(None) => {
                decline("source-or-promotion", size);
                return Ok(false);
            }
            Err(_) => {
                // History was not admitted. Keep the original checked read
                // and its fault, instead of making a watch error a guest one.
                decline("watch-error", size);
                return Ok(false);
            }
        };
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        let serial = SERIAL.fetch_add(1, Relaxed);
        let seed = Arc::new(CpuSeed::history(History {
            generation,
            addr,
            bytes: size,
            serial,
            _credit: credit,
        }));
        platform::frame_trace::event(
            "nvn_sampled_history_capture",
            format_args!(
                "history={serial} seed={:p} bytes={size}",
                Arc::as_ptr(&seed)
            ),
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
