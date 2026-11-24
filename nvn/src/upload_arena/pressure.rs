//! Reclaim arena ownership only. No registry entry pins a device or a buffer.
use super::{Buffer, Pages};
use std::sync::{Arc, Mutex, Weak};

#[derive(Default)]
pub(crate) struct Registry(Mutex<Vec<Weak<Mutex<Pages>>>>);

impl Registry {
    pub(super) fn register(&self, owner: &Arc<Mutex<Pages>>) {
        let mut owners = self.0.lock().unwrap_or_else(|p| p.into_inner());
        owners.retain(|owner| owner.strong_count() != 0);
        owners.push(Arc::downgrade(owner));
    }

    pub(crate) fn reclaim_idle(&self) -> (usize, u64) {
        let owners = {
            let mut index = self.0.lock().unwrap_or_else(|p| p.into_inner());
            index.retain(|owner| owner.strong_count() != 0);
            index.iter().filter_map(Weak::upgrade).collect::<Vec<_>>()
        };
        let mut retired = Vec::new();
        for owner in owners {
            if let Ok(mut pages) = owner.try_lock() {
                pages.take_idle(&mut retired);
            }
        }
        // Buffer destruction and allocation lease release must not run under
        // a registry or arena lock. A concurrent retained witness is harmless:
        // we only discard our ownership, never claim live backing was freed.
        let count = retired.len();
        let bytes = retired.iter().map(|buffer| buffer.size).sum();
        drop(retired);
        (count, bytes)
    }
}

impl Pages {
    fn take_idle(&mut self, retired: &mut Vec<Arc<Buffer>>) {
        for current in &mut self.current {
            if current.as_ref().is_some_and(|p| Arc::strong_count(&p.buffer) == 1) {
                retired.push(current.take().unwrap().buffer);
            }
        }
        let mut bytes = 0u64;
        self.retired.retain(|buffer| {
            if Arc::strong_count(buffer) == 1 {
                bytes += buffer.size;
                retired.push(buffer.clone());
                false
            } else {
                true
            }
        });
        self.retired_bytes -= bytes;
    }
}
