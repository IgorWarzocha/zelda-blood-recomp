//! Original scalar-layout residency. A composition never owns another complete
//! copy of a wide row set. Content-keyed scalar identity reuses uploaded row
//! buffers across catalogue rebuilds without pinning GraphicsHeapArray owners.
use super::*;
use platform::fast_hash::FastHashMap;
use smallvec::SmallVec;
use std::sync::Weak;

struct Entry {
    id: u64,
    source: Weak<PackedRows>,
    keys: Arc<[u32]>,
    policies: Option<Arc<[u32]>>,
    slice: nvn::PhysicalSlice,
    charge: usize,
    referenced: bool,
}
#[derive(Default)]
pub(super) struct Rows {
    entries: FastHashMap<u64, SmallVec<[Entry; 1]>>,
    order: VecDeque<(u64, u64)>,
    next_id: u64,
    count: usize,
    bytes: usize,
    payload: usize,
    builds: u64,
    lends: u64,
    uploaded: u64,
    lent_bytes: u64,
    refused: u64,
    evicted: u64,
    expired: u64,
    replaced: u64,
}
impl Rows {
    pub fn lend(
        &mut self,
        rows: &Arc<PackedRows>,
        base: u32,
        len: u32,
        device: &nvn::Preparation,
    ) -> Result<(nvn::PhysicalSlice, u64), BootFault> {
        const BUDGET: usize = 128 * 1024 * 1024;
        const MIN_CHARGE: usize = 16 * 1024;
        let hash = rows.hash;
        let mut stale_id = None;
        if let Some(bucket) = self.entries.get_mut(&hash) {
            if let Some(pos) = bucket.iter().position(|entry| {
                entry
                    .source
                    .upgrade()
                    .is_some_and(|owner| Arc::ptr_eq(&owner, rows))
                    || rows.same_content(&entry.keys, entry.policies.as_ref())
            }) {
                if device.owns_physical(&bucket[pos].slice) {
                    let entry = &mut bucket[pos];
                    if !entry
                        .source
                        .upgrade()
                        .is_some_and(|owner| Arc::ptr_eq(&owner, rows))
                    {
                        entry.source = Arc::downgrade(rows);
                        entry.keys = rows.keys.clone();
                        entry.policies = rows.policies.clone();
                    }
                    entry.referenced = true;
                    self.lends += 1;
                    self.lent_bytes += entry.slice.size();
                    return Ok((entry.slice.clone(), 0));
                }
                // A changed device cannot borrow this receipt. Remove its one
                // queue record; ordinary hits and insertions never sweep the index.
                let old = bucket.swap_remove(pos);
                self.replaced += 1;
                self.count -= 1;
                self.bytes -= old.charge;
                self.payload -= old.slice.size() as usize;
                stale_id = Some(old.id);
                if bucket.is_empty() {
                    self.entries.remove(&hash);
                }
            }
        }
        if let Some(old_id) = stale_id
            && let Some(at) = self
                .order
                .iter()
                .position(|&(h, id)| h == hash && id == old_id)
        {
            self.order.remove(at);
        }
        let bytes = rows.direct_table_bytes(base, len);
        let slice = device.retained_constant(&bytes).map_err(fault)?;
        let uploaded = bytes.len() as u64;
        self.builds += 1;
        self.uploaded += uploaded;
        let charge = bytes.len().max(MIN_CHARGE);
        if charge <= BUDGET {
            while self.bytes > BUDGET - charge {
                let (old_hash, old_id) = self.order.pop_front().unwrap();
                let Some(bucket) = self.entries.get_mut(&old_hash) else {
                    continue;
                };
                let Some(pos) = bucket.iter().position(|entry| entry.id == old_id) else {
                    continue;
                };
                let live = bucket[pos].source.strong_count() != 0;
                if std::mem::take(&mut bucket[pos].referenced) && live {
                    self.order.push_back((old_hash, old_id));
                    continue;
                }
                let entry = bucket.swap_remove(pos);
                if bucket.is_empty() {
                    self.entries.remove(&old_hash);
                }
                self.count -= 1;
                self.bytes -= entry.charge;
                self.payload -= entry.slice.size() as usize;
                self.evicted += 1;
                self.expired += u64::from(!live);
            }
            let id = self.next_id;
            self.next_id = id.checked_add(1).expect("directory row clock exhausted");
            self.count += 1;
            self.bytes += charge;
            self.payload += bytes.len();
            self.order.push_back((hash, id));
            self.entries.entry(hash).or_default().push(Entry {
                id,
                source: Arc::downgrade(rows),
                keys: rows.keys.clone(),
                policies: rows.policies.clone(),
                slice: slice.clone(),
                charge,
                referenced: true,
            });
        } else {
            self.refused += 1;
        }
        // Material and physical-use owners retain evicted slices until their
        // actual consumers complete; logical cache pressure cannot recycle them.
        Ok((slice, uploaded))
    }
}
impl std::fmt::Display for Rows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "directory_row_builds={} directory_row_lends={} directory_row_upload_bytes={} directory_row_lent_bytes={} directory_row_entries={} directory_row_bound_bytes={} directory_row_payload_bytes={} directory_row_budget_refusals={} directory_row_pressure_evictions={} directory_row_expired_evictions={} directory_row_replacements={}",
            self.builds,
            self.lends,
            self.uploaded,
            self.lent_bytes,
            self.count,
            self.bytes,
            self.payload,
            self.refused,
            self.evicted,
            self.expired,
            self.replaced
        )
    }
}
