//! Carry old CPU proofs only through our own checked canonical store boundary.
use super::*;
use crate::native::virtual_pool::{PublishPage, PublishRenewal};
use std::collections::BTreeSet;

pub(in crate::native::replay::pools::shadow) struct Renewals {
    keys: Vec<(u64, usize)>,
    pub sources: Vec<PublishRenewal>,
}

impl Cache {
    pub(in crate::native::replay::pools::shadow) fn renewals(
        &self,
        shadow: &Shadow,
        pages: &[PublishPage<'_>],
    ) -> Result<Renewals, Error> {
        let changed: BTreeSet<_> = pages
            .iter()
            .filter(|p| p.gpu != p.previous_gpu)
            .map(|p| shadow.page_start(p.offset as usize))
            .collect();
        let ids: BTreeSet<_> = changed
            .iter()
            .filter_map(|page| self.pages.get(page))
            .flat_map(|ids| ids.iter().copied())
            .collect();
        let mut result = Renewals {
            keys: Vec::new(),
            sources: Vec::new(),
        };
        for (id, index) in ids {
            let envelope = self.entries.get(&id).ok_or(Error::Argument)?;
            let fragment = envelope
                .source
                .fragments
                .get(index)
                .ok_or(Error::Argument)?;
            if let Some(proof) = &fragment.proof {
                result.keys.push((id, index));
                result.sources.push(PublishRenewal {
                    offset: fragment.range.start as u64,
                    size: fragment.range.len() as u64,
                    proof: proof.clone(),
                });
            }
        }
        Ok(result)
    }

    pub(in crate::native::replay::pools::shadow) fn renew(
        &mut self,
        requests: Renewals,
        renewed: Vec<(usize, ::memory::CpuSourceStamp)>,
    ) -> Result<(), Error> {
        if !requests.keys.is_empty() {
            report(requests.keys.len(), renewed.len());
        }
        for (index, proof) in renewed {
            let &(id, fragment) = requests.keys.get(index).ok_or(Error::Argument)?;
            self.entries
                .get_mut(&id)
                .ok_or(Error::Argument)?
                .source
                .fragments
                .get_mut(fragment)
                .ok_or(Error::Argument)?
                .proof = Some(proof);
        }
        Ok(())
    }
}

fn report(requested: usize, renewed: usize) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static VALIDATED: AtomicU64 = AtomicU64::new(0);
    static STALE: AtomicU64 = AtomicU64::new(0);
    let calls = CALLS.fetch_add(1, Relaxed) + 1;
    VALIDATED.fetch_add(renewed as u64, Relaxed);
    STALE.fetch_add((requested - renewed) as u64, Relaxed);
    if calls.is_power_of_two() {
        eprintln!(
            "nvn: retired output canonical proof handoffs={calls} validated_fragments={} unrenewed_fragments={}; original proof checked before own store, post-store proof under same AddressSpace lock, not native CPU acknowledgement",
            VALIDATED.load(Relaxed),
            STALE.load(Relaxed)
        );
    }
}
