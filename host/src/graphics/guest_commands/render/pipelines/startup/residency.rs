//! Keep prepared driver handles while the startup working set fits. The
//! process and heap deltas include other startup allocations as well as PSOs.
use nvn::Device;
use platform::memory::{memory_headroom, resident_bytes};

pub(super) struct Residency {
    ceilings: Option<(u64, u64)>,
    checked: usize,
    room: bool,
}

impl Residency {
    pub fn new(device: &Device) -> Self {
        let ceilings = (|| {
            let rss = resident_bytes()?;
            let available = memory_headroom()?.available_bytes;
            let [used, budget] = device.local_memory_budget()?;
            Some((
                rss.saturating_add((available / 16).min(1024 << 20)),
                used.saturating_add((budget.saturating_sub(used) / 48).min(256 << 20)),
            ))
        })();
        if ceilings.is_none() {
            eprintln!(
                "nvn: missing host/device headroom for graphics startup residency; retaining at most 128 prepared handles"
            );
        }
        Self {
            ceilings,
            checked: 0,
            room: true,
        }
    }

    pub fn retain(&mut self, device: &Device, installed: usize) -> bool {
        let Some((rss_max, local_max)) = self.ceilings else {
            return installed < 128;
        };
        if self.checked.is_multiple_of(32) {
            self.room = resident_bytes().is_some_and(|rss| rss < rss_max)
                && device.local_memory_budget().is_some_and(|[used, budget]| {
                    used < local_max.min(budget.saturating_sub(budget / 5))
                });
        }
        self.checked += 1;
        self.room
    }
}
