use std::{
    collections::BTreeMap,
    panic::Location,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

type Key = (u32, &'static Location<'static>);
struct Counts {
    owners: BTreeMap<Key, (u64, u64)>,
    last: Instant,
}
static COUNTS: LazyLock<Option<Mutex<Counts>>> = LazyLock::new(|| {
    (std::env::var_os("ZELDA_GPU_MEMORY_AUDIT").as_deref() == Some("1".as_ref())).then(|| {
        Mutex::new(Counts {
            owners: Default::default(),
            last: Instant::now(),
        })
    })
});

/// Counts explicit native allocations through physical free, not logical eviction or OS residency.
pub(super) struct Charge {
    key: Key,
    size: u64,
}
impl Charge {
    pub(super) fn new(heap: u32, site: &'static Location<'static>, size: u64) -> Option<Self> {
        let key = (heap, site);
        let mut counts = COUNTS.as_ref()?.lock().unwrap();
        let live = counts.owners.entry(key).or_default();
        live.0 += size;
        live.1 += 1;
        if counts.last.elapsed() >= Duration::from_secs(2) {
            counts.last = Instant::now();
            for ((heap, site), (bytes, objects)) in &counts.owners {
                if *objects != 0 {
                    eprintln!("nvn.heap heap={heap} site={site} bytes={bytes} objects={objects}");
                }
            }
        }
        Some(Self { key, size })
    }
}
impl Drop for Charge {
    fn drop(&mut self) {
        let mut counts = COUNTS.as_ref().unwrap().lock().unwrap();
        let live = counts.owners.get_mut(&self.key).unwrap();
        live.0 -= self.size;
        live.1 -= 1;
    }
}
