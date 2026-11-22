//! Original scalar-layout residency. A composition never owns another complete
//! copy of a wide row set. Weak identity prevents a recycled pointer from lending it.
use super::*;
use std::collections::HashMap;
use std::sync::Weak;

struct Entry {
    source: Weak<PackedRows>,
    slice: nvn::PhysicalSlice,
    charge: usize,
    referenced: bool,
}
#[derive(Default)]
pub(super) struct Rows {
    entries: HashMap<usize, Entry>,
    order: VecDeque<usize>,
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
        device: &nvn::Preparation,
    ) -> Result<(nvn::PhysicalSlice, u64), BootFault> {
        const BUDGET: usize = 64 * 1024 * 1024;
        const MIN_CHARGE: usize = 16 * 1024;
        let key = Arc::as_ptr(rows) as usize;
        if let Some(entry) = self.entries.get_mut(&key) {
            if entry
                .source
                .upgrade()
                .is_some_and(|owner| Arc::ptr_eq(&owner, rows))
                && device.owns_physical(&entry.slice)
            {
                entry.referenced = true;
                self.lends += 1;
                self.lent_bytes += entry.slice.size();
                return Ok((entry.slice.clone(), 0));
            }
            // A changed device or dead incarnation cannot borrow this receipt.
            // This rare replacement removes its one queue record; ordinary hits
            // and insertions never sweep the whole index.
            self.replaced += 1;
            let old = self.entries.remove(&key).unwrap();
            self.bytes -= old.charge;
            self.payload -= old.slice.size() as usize;
            if let Some(at) = self.order.iter().position(|&old| old == key) {
                self.order.remove(at);
            }
        }
        let bytes = rows.resident_bytes();
        let slice = device.retained_constant(&bytes).map_err(fault)?;
        let uploaded = bytes.len() as u64;
        self.builds += 1;
        self.uploaded += uploaded;
        let charge = bytes.len().max(MIN_CHARGE);
        if charge <= BUDGET {
            while self.bytes > BUDGET - charge {
                let old = self.order.pop_front().unwrap();
                let entry = self.entries.get_mut(&old).unwrap();
                let live = entry.source.strong_count() != 0;
                if std::mem::take(&mut entry.referenced) && live {
                    self.order.push_back(old);
                    continue;
                }
                let entry = self.entries.remove(&old).unwrap();
                self.bytes -= entry.charge;
                self.payload -= entry.slice.size() as usize;
                self.evicted += 1;
                self.expired += u64::from(!live);
            }
            self.bytes += charge;
            self.payload += bytes.len();
            self.order.push_back(key);
            self.entries.insert(
                key,
                Entry {
                    source: Arc::downgrade(rows),
                    slice: slice.clone(),
                    charge,
                    referenced: true,
                },
            );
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
            self.entries.len(),
            self.bytes,
            self.payload,
            self.refused,
            self.evicted,
            self.expired,
            self.replaced
        )
    }
}
