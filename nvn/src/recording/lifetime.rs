//! When a finished copy is freed.
//!
//! Adding control memory releases every copy whose byte overlaps that range.
//! A copy whose `used_at` is still ahead of the replay cursor stays allocated
//! until a later release or asynchronous prepare sweeps it. Copies tagged
//! with no control memory have an empty range and are never released.

use super::table::{COPY_PAGE_SHIFT, Inner, Recordings, Slot};
use crate::record::{Body, CommandHandle, Error};

impl Recordings {
    pub(crate) fn release_control(&self, lo: u64, hi: u64) {
        if hi <= lo {
            return;
        }
        self.lock().release(lo, hi, self.replayed());
    }
}

impl Inner {
    pub(super) fn release(&mut self, lo: u64, hi: u64, replayed: u64) {
        self.sweep(replayed);
        let first = lo >> COPY_PAGE_SHIFT;
        let last = (hi - 1) >> COPY_PAGE_SHIFT;
        let mut page = first;
        loop {
            let ids = self.pages.get(&page).cloned().unwrap_or_default();
            let mut kept = Vec::new();
            for id in ids {
                let Some(slot) = self.slots.get(&id) else {
                    continue;
                };
                if !(slot.lo < hi && lo < slot.hi) {
                    kept.push(id);
                    continue;
                }
                let used_at = slot.used_at;
                if used_at > replayed {
                    if let Some(slot) = self.slots.get_mut(&id) {
                        slot.live = false;
                    }
                    self.zombies.push(id);
                } else {
                    self.slots.remove(&id);
                }
            }
            if kept.is_empty() {
                self.pages.remove(&page);
            } else {
                self.pages.insert(page, kept);
            }
            if page == last {
                break;
            }
            page += 1;
        }
    }

    pub(super) fn sweep(&mut self, replayed: u64) {
        let pending = std::mem::take(&mut self.zombies);
        for id in pending {
            let finished = self
                .slots
                .get(&id)
                .map(|slot| slot.used_at <= replayed)
                .unwrap_or(true);
            if finished {
                self.slots.remove(&id);
            } else {
                self.zombies.push(id);
            }
        }
    }

    pub(super) fn insert_zombie(
        &mut self,
        records: Vec<Body>,
        bytes: u64,
        deferred: u8,
        used_at: u64,
    ) -> u64 {
        let id = self.alloc_id();
        let records: std::sync::Arc<[Body]> = records.into();
        let leases = self.texture_owners.records(&records);
        let block = std::sync::Arc::new(super::blocks::Block::new(records.clone(), leases.clone()));
        self.slots.insert(
            id,
            Slot {
                _texture_leases: leases,
                block,
                records,
                bytes,
                hw_bytes: 0,
                used_at,
                deferred,
                live: false,
                lo: 0,
                hi: 0,
            },
        );
        self.zombies.push(id);
        id
    }

    /// Clone when an earlier submit has not been replayed and the copy may
    /// still contain deferred operands. The same submit number reuses nothing
    /// from a previous pass, so each handle in one submit is considered alone.
    pub(super) fn clone_or_reuse(
        &mut self,
        original: CommandHandle,
        now: u64,
        replayed: u64,
    ) -> Result<(CommandHandle, CommandHandle), Error> {
        let id = original.value();
        let decision = {
            let slot = self
                .slots
                .get(&id)
                .filter(|slot| slot.live)
                .ok_or(Error::NotLive)?;
            if slot.used_at > replayed && slot.used_at != now && slot.deferred != 1 {
                Some((slot.records.to_vec(), slot.bytes, slot.deferred))
            } else {
                None
            }
        };
        if let Some((records, bytes, deferred)) = decision {
            let new_id = self.insert_zombie(records, bytes, deferred, now);
            Ok((CommandHandle::new(new_id), original))
        } else {
            match self.slots.get_mut(&id) {
                Some(slot) => {
                    slot.used_at = now;
                    Ok((original, original))
                }
                None => Err(Error::NotLive),
            }
        }
    }
}
