//! A full comparison page can borrow from a dense immutable seed.
use std::sync::{
    Arc, Weak,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

// Bound whole historical allocations, not just visible slices. A lease
// survives past its seed and releases charge with its last comparison page.
const LIMIT: usize = 64 << 20;
static CHARGED: AtomicUsize = AtomicUsize::new(0);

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
        let result = CHARGED
            .try_update(Relaxed, Relaxed, |old| {
                old.checked_add(capacity).filter(|&next| next <= LIMIT)
            })
            .ok()
            .map(|_| {
                Arc::new(Lease {
                    bytes: bytes.clone(),
                })
            });
        self.selected = Some((Arc::downgrade(bytes), result.clone()));
        result
    }
}
