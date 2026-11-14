//! Direct lock donations observed once for one scheduling decision.
use std::collections::HashMap;

use crate::core::PreemptMode;
use crate::id::{Fault, KernelError, ThreadId, WAITERS_BIT, WaitKind};
use crate::phase::Phase;

pub(crate) struct Priorities {
    values: HashMap<ThreadId, (u8, u32)>,
    owners: HashMap<u32, u8>,
}

impl Priorities {
    pub(crate) fn get(&self, id: ThreadId) -> Result<u8, KernelError> {
        let &(raw, handle) = self
            .values
            .get(&id)
            .ok_or(KernelError::Fatal(Fault::NoGuestThread))?;
        Ok(raw.min(*self.owners.get(&handle).expect("candidate owner priority")))
    }
}

impl crate::Kernel {
    pub(crate) fn priorities(
        &self,
        ids: impl IntoIterator<Item = ThreadId>,
    ) -> Result<Priorities, KernelError> {
        let ids = ids.into_iter();
        let mut values = HashMap::with_capacity(ids.size_hint().0);
        let mut owners = HashMap::new();
        let mut counts = [0usize; 256];
        let mut highest = 0u8;
        for id in ids {
            if values.contains_key(&id) {
                continue;
            }
            let thread = self.thread(id)?;
            let raw = thread.priority.raw();
            let handle = thread.handle.raw();
            values.insert(id, (raw, handle));
            // A closed running thread can retain a numeric handle reused by
            // another live thread. Preserve donation to both original records.
            // Each handle tracks the worst candidate, not just one thread id.
            match owners.get(&handle).copied() {
                Some(old) if raw > old => {
                    counts[old as usize] -= 1;
                    counts[raw as usize] += 1;
                    owners.insert(handle, raw);
                }
                None => {
                    counts[raw as usize] += 1;
                    owners.insert(handle, raw);
                }
                _ => {}
            }
            highest = highest.max(raw);
        }
        if values.is_empty()
            || highest == crate::id::PRIORITY_MIN
            || matches!(self.cores.preempt, Some(PreemptMode::Off))
            || self.lock_waiters.is_empty()
        {
            return Ok(Priorities { values, owners });
        }
        // Once every candidate is at least this good, its word is irrelevant.
        // This threshold only decreases, so maintaining it costs O(256) total.
        // Donors are the live lock waiters. One fresh native owner read per mutex.
        let addresses: Vec<u64> = self
            .lock_waiters
            .keys()
            .filter(|&address| address != 0)
            .collect();
        for address in addresses {
            let donors: Vec<_> = self.lock_waiters.ids(address).collect();
            let mut observed = None;
            for id in donors {
                let raw = {
                    let donor = self.thread(id)?;
                    if donor.phase != Phase::Blocked || donor.wait.kind != WaitKind::Lock {
                        continue;
                    }
                    let raw = donor.priority.raw();
                    if raw >= highest {
                        continue;
                    }
                    raw
                };
                let handle = match observed {
                    Some(handle) => handle,
                    None => {
                        let handle = self.words.read_u32(address)? & !WAITERS_BIT;
                        observed = Some(handle);
                        handle
                    }
                };
                let Some(best) = owners.get_mut(&handle) else {
                    continue;
                };
                if raw < *best {
                    counts[*best as usize] -= 1;
                    counts[raw as usize] += 1;
                    *best = raw;
                    while highest != 0 && counts[highest as usize] == 0 {
                        highest -= 1;
                    }
                }
            }
        }
        // No transitive donation and no persistent cache: native guest lock
        // stores may change ownership before the next scheduling operation.
        Ok(Priorities { values, owners })
    }
}
