//! A full comparison page can borrow from a dense immutable seed.
use crate::native::fast_map::FastMap;
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

// Bound whole historical allocations, not just visible slices. A lease
// survives past its seed and releases charge with its last comparison page.
const LIMIT: usize = 256 << 20;
const MAX_OWNERS: usize = 32_768;
static CHARGED: AtomicUsize = AtomicUsize::new(0);
static OWNERS: OnceLock<Mutex<FastMap<usize, Weak<Lease>>>> = OnceLock::new();

pub(super) fn charge() -> usize {
    CHARGED.load(Relaxed)
}

pub(super) struct Lease {
    pub(super) bytes: Arc<Vec<u8>>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        CHARGED.fetch_sub(self.bytes.capacity(), Relaxed);
    }
}

fn retain_owner(bytes: &Arc<Vec<u8>>) -> Option<Arc<Lease>> {
    let key = Arc::as_ptr(bytes) as usize;
    let mut owners = OWNERS.get_or_init(Mutex::default).lock().ok()?;
    if let Some(already_charged) = owners.get(&key).and_then(Weak::upgrade) {
        // A live lease owns the allocation, so an address cannot ABA on hit.
        drop(owners);
        observe(true);
        return Some(already_charged);
    }
    if owners.len() >= MAX_OWNERS {
        owners.retain(|_, owner| owner.strong_count() != 0);
        if owners.len() >= MAX_OWNERS {
            return None;
        }
    }
    CHARGED
        .try_update(Relaxed, Relaxed, |old| {
            old.checked_add(bytes.capacity())
                .filter(|&next| next <= LIMIT)
        })
        .ok()?;
    let owner = Arc::new(Lease {
        bytes: bytes.clone(),
    });
    owners.insert(key, Arc::downgrade(&owner));
    drop(owners);
    observe(false);
    Some(owner)
}

fn observe(shared: bool) {
    static ADOPTED: AtomicUsize = AtomicUsize::new(0);
    static SHARED: AtomicUsize = AtomicUsize::new(0);
    SHARED.fetch_add(usize::from(shared), Relaxed);
    let count = ADOPTED.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: dense comparison source leases={count} shared={} physical_bytes={} budget_bytes={LIMIT}; lifetime follows the last page, not its seed",
            SHARED.load(Relaxed),
            charge(),
        );
    }
}

#[derive(Default)]
pub(in crate::native::replay::pools::shadow) struct Adoption {
    span: usize,
    selected: Option<(Weak<Vec<u8>>, Option<Arc<Lease>>)>,
}

impl Adoption {
    pub(in crate::native::replay::pools::shadow) fn dense_seed(span: usize) -> Self {
        Self {
            span,
            selected: None,
        }
    }

    pub(super) fn lease(&mut self, bytes: &Arc<Vec<u8>>) -> Option<Arc<Lease>> {
        let capacity = bytes.capacity();
        if capacity > self.span.saturating_mul(2) {
            return None;
        }
        if let Some((previous, result)) = &self.selected
            && previous.as_ptr() == Arc::as_ptr(bytes)
        {
            return result.clone();
        }
        let result = retain_owner(bytes);
        self.selected = Some((Arc::downgrade(bytes), result.clone()));
        result
    }
}
