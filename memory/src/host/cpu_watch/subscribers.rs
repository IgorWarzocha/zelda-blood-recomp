//! Original CPU observations expire at writes and permission changes in their pages.
use super::*;
use std::sync::{
    Weak,
    atomic::{AtomicBool, Ordering},
};

struct Entry {
    first: usize,
    end: usize,
    prefix_end: usize,
    valid: Weak<AtomicBool>,
}

#[derive(Default)]
pub(in crate::host) struct Subscribers(Vec<Entry>);

impl Subscribers {
    fn insert(&mut self, first: usize, count: usize, valid: &Arc<AtomicBool>) {
        // Registration is cold. Expired consumers retain no mapping or bytes.
        self.0.retain(|entry| {
            entry
                .valid
                .upgrade()
                .is_some_and(|v| v.load(Ordering::Acquire))
        });
        let at = self.0.partition_point(|entry| entry.first < first);
        self.0.insert(
            at,
            Entry {
                first,
                end: first + count,
                prefix_end: 0,
                valid: Arc::downgrade(valid),
            },
        );
        let mut end = 0;
        for entry in &mut self.0 {
            end = end.max(entry.end);
            entry.prefix_end = end;
        }
    }

    pub(in crate::host) fn invalidate(&self, first: usize, count: usize) {
        let end = first.saturating_add(count);
        let at = self.0.partition_point(|entry| entry.first < end);
        for entry in self.0[..at]
            .iter()
            .rev()
            .take_while(|entry| entry.prefix_end > first)
        {
            if entry.end > first
                && let Some(valid) = entry.valid.upgrade()
            {
                valid.store(false, Ordering::Release);
            }
        }
    }

    pub(in crate::host) fn clear(&mut self) {
        for entry in self.0.drain(..) {
            if let Some(valid) = entry.valid.upgrade() {
                valid.store(false, Ordering::Release);
            }
        }
    }
}

impl Drop for Subscribers {
    fn drop(&mut self) {
        self.clear();
    }
}

impl HostMap {
    pub fn subscribe_cpu_write_stamps(
        &mut self,
        stamps: &[CpuWriteStamp],
        valid: &Arc<AtomicBool>,
        observation: &mut CpuWriteObservation,
    ) -> Result<bool, Fail> {
        for stamp in stamps {
            if !self.cpu_write_unchanged_observed(stamp, observation)? {
                valid.store(false, Ordering::Release);
                return Ok(false);
            }
            let (index, first, count) = self.find_span(stamp.addr, stamp.len)?;
            self.maps[index].cpu_readers.insert(first, count, valid);
        }
        Ok(valid.load(Ordering::Acquire))
    }
}
