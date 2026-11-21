//! Reuse the exact admitted bytes and their original CPU observation witness.
//! Batched direct rows and guarded chained hops never perform extra reads.
use super::*;

#[derive(Default)]
pub(super) struct Captures(BTreeMap<(u64, usize), Option<Vec<u8>>>);

impl Captures {
    pub(super) fn read(
        &mut self,
        resources: &Resources,
        address: u64,
        size: usize,
        witness: &mut PointerWitness,
    ) -> Result<Option<&[u8]>, BootFault> {
        let data = match self.0.entry((address, size)) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(resources.pointer_capture(address, size, witness)?)
            }
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
        };
        Ok(data.as_deref())
    }

    pub(super) fn word(
        &mut self,
        resources: &Resources,
        history: &mut PointerHistory,
        address: u64,
        size: usize,
        at: usize,
        witness: &mut PointerWitness,
    ) -> Result<Option<(u64, bool)>, BootFault> {
        let fresh = self
            .read(resources, address, size, witness)?
            .and_then(|d| d.get(at..at + 8))
            .map(|p| u64::from_le_bytes(p.try_into().unwrap()));
        resources.select_pointer(history, address + at as u64, fresh)
    }
}
