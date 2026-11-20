//! Optional inline upload snapshots live only as long as exact ordered
//! physical provenance names them, including surviving copies.
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
};

const CLASS_MAX: usize = 4 * 1024;
const LIVE_LIMIT: usize = 32 << 20;

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct SmallSeeds(Arc<Budget>);

#[derive(Default)]
struct Budget {
    live: AtomicUsize,
    peak: AtomicUsize,
    refused: AtomicU64,
}

#[derive(Clone)]
pub(in crate::graphics::guest_memory) enum SmallSeed {
    NotSmall,
    BudgetFull,
    Kept(Arc<Payload>),
}

pub(in crate::graphics::guest_memory) struct Payload {
    data: Vec<u8>,
    budget: Arc<Budget>,
}

impl Drop for Payload {
    fn drop(&mut self) {
        self.budget.live.fetch_sub(self.data.capacity(), Relaxed);
    }
}

impl SmallSeeds {
    pub fn retain(&self, data: Vec<u8>) -> SmallSeed {
        let bytes = data.capacity();
        if bytes > CLASS_MAX {
            return SmallSeed::NotSmall;
        }
        let room = self.0.live.fetch_update(Relaxed, Relaxed, |live| {
            (live + bytes <= LIVE_LIMIT).then_some(live + bytes)
        });
        let Ok(previous) = room else {
            let refused = self.0.refused.fetch_add(1, Relaxed) + 1;
            if refused.is_power_of_two() {
                eprintln!(
                    "nvn.small_seed_budget refusals={refused} live={} limit={LIVE_LIMIT}",
                    self.0.live.load(Relaxed)
                );
            }
            return SmallSeed::BudgetFull;
        };
        let held = previous + bytes;
        let peak = self.0.peak.fetch_max(held, Relaxed);
        if held >= 1 << 20 && held.next_power_of_two() > peak.next_power_of_two() {
            platform::frame_trace::event(
                "nvn_small_seed_live",
                format_args!("live={held} limit={LIVE_LIMIT}"),
            );
        }
        SmallSeed::Kept(Arc::new(Payload {
            data,
            budget: self.0.clone(),
        }))
    }
}

impl SmallSeed {
    pub(super) fn read(&self, offset: u64, out: &mut [u8]) -> Option<()> {
        let Self::Kept(payload) = self else {
            return None;
        };
        let start = usize::try_from(offset).ok()?;
        let bytes = payload.data.get(start..start.checked_add(out.len())?)?;
        out.copy_from_slice(bytes);
        Some(())
    }

    pub(super) fn status(&self) -> &'static str {
        match self {
            Self::NotSmall => "outside_class",
            Self::BudgetFull => "budget_full",
            Self::Kept(_) => "outside_capture",
        }
    }

    pub(super) fn present(&self) -> bool {
        matches!(self, Self::Kept(_))
    }
}
