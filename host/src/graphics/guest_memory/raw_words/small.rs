//! Optional inline upload snapshots live only as long as exact ordered
//! physical provenance names them, including surviving copies.
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

const CLASS_MAX: usize = 4 * 1024;
const LIVE_LIMIT: usize = 32 << 20;

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct SmallSeeds(Arc<Budget>);

#[derive(Default)]
struct Budget {
    live: AtomicUsize,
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
        let room = self.0.live.try_update(Relaxed, Relaxed, |live| {
            (live + bytes <= LIVE_LIMIT).then_some(live + bytes)
        });
        if room.is_err() {
            return SmallSeed::BudgetFull;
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
