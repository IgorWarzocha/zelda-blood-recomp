//! A source batch shares cold execution, not exact requests or live products.
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

type Fingerprint = [u8; 32];
type Completion = Result<Fingerprint, String>;

#[derive(Default)]
pub(in super::super) struct RecipeClaims {
    entries: Mutex<HashMap<[u8; 32], Option<Completion>>>,
    completed: Condvar,
}

pub(super) enum Claim {
    Owner,
    Shared(Fingerprint),
}

impl RecipeClaims {
    pub(super) fn claim(&self, key: [u8; 32], cancel: &AtomicBool) -> Result<Claim, String> {
        let mut entries = self.entries.lock().map_err(|_| "compute claims poisoned")?;
        if cancel.load(Ordering::Acquire) {
            return Err("native CPU preparation cancelled".into());
        }
        if let Entry::Vacant(entry) = entries.entry(key) {
            entry.insert(None);
            return Ok(Claim::Owner);
        }
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err("native CPU preparation cancelled".into());
            }
            if let Some(result) = &entries[&key] {
                return result.clone().map(Claim::Shared);
            }
            // Session cancellation (including a panicking owner caught by the
            // supervisor) does not signal this condvar.
            (entries, _) = self
                .completed
                .wait_timeout(entries, Duration::from_millis(100))
                .map_err(|_| "compute claims poisoned")?;
        }
    }

    pub(super) fn finish(&self, key: [u8; 32], result: Completion) -> Result<(), String> {
        let mut entries = self.entries.lock().map_err(|_| "compute claims poisoned")?;
        let pending = entries
            .get_mut(&key)
            .filter(|result| result.is_none())
            .ok_or("invalid compute claim completion")?;
        // Keep only the receipt through batch join. A worker can miss the
        // store just before the owner publishes, then claim after it finishes.
        *pending = Some(result);
        drop(entries);
        self.completed.notify_all();
        Ok(())
    }
}
