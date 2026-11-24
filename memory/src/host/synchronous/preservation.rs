//! Select pending owners once per interval, then copy each original page once.
use super::{
    PAGE_SIZE, Synchronous,
    generations::{Owner, Pending, PendingGenerations},
    round_end,
};
use crate::host::{HostMap, cpu_io::READ_BATCH_LIMIT};
use std::{collections::BTreeMap, io, sync::Arc};

struct Run {
    start: u64,
    end: u64,
    owners: Vec<Owner>,
}

struct Page<'a> {
    address: u64,
    source: u64,
    bytes: Vec<u8>,
    owners: &'a [Owner],
}

/// Resolve owner changes at interval boundaries, never by searching every
/// generation for every page. The common single-interval path skips this sweep.
fn runs(pending: &[Pending]) -> Vec<Run> {
    let mut events = Vec::with_capacity(pending.len() * 2);
    for (i, range) in pending.iter().enumerate() {
        events.push((range.start, true, i));
        events.push((range.end, false, i));
    }
    events.sort_unstable();
    let mut owners = BTreeMap::<u64, Owner>::new();
    let mut result = Vec::new();
    let mut at = 0;
    let mut next = 0;
    while let Some(&(position, _, _)) = events.get(next) {
        if at < position && !owners.is_empty() {
            result.push(Run {
                start: at,
                end: position,
                owners: owners.values().cloned().collect(),
            });
        }
        while let Some(&(event, begins, index)) = events.get(next) {
            if event != position {
                break;
            }
            let owner = &pending[index].owner;
            if begins {
                owners.insert(owner.id, owner.clone());
            } else {
                owners.remove(&owner.id);
            }
            next += 1;
        }
        at = position;
    }
    result
}

fn preserve_batch(registry: &mut PendingGenerations, pages: &mut Vec<Page<'_>>) -> io::Result<u64> {
    if pages.is_empty() {
        return Ok(0);
    }
    {
        let mut copies: Vec<_> = pages
            .iter_mut()
            .map(|page| {
                (
                    page.source,
                    &mut page.bytes.spare_capacity_mut()[..PAGE_SIZE as usize],
                )
            })
            .collect();
        HostMap::read_many(&mut copies)?;
    }
    // A failed or partial read grants no saved-page authority. Publish all
    // original bytes before retiring any intervals from this complete batch.
    for page in pages.iter_mut() {
        // The complete read above initialized every output, not a prefix.
        unsafe { page.bytes.set_len(PAGE_SIZE as usize) };
        let bytes = Arc::new(std::mem::take(&mut page.bytes));
        for owner in page.owners {
            owner.generation.save(page.address, bytes.clone())?;
        }
    }
    // Page order already describes contiguous owner runs. Do not construct
    // another per-owner map and range vectors merely to rediscover those runs.
    let mut at = 0;
    while at < pages.len() {
        let first = &pages[at];
        let mut end = first.address + PAGE_SIZE;
        at += 1;
        while let Some(next) = pages.get(at)
            && next.address == end
            && std::ptr::eq(next.owners, first.owners)
        {
            end += PAGE_SIZE;
            at += 1;
        }
        for owner in first.owners {
            registry.saved(owner.id, first.address, end);
        }
    }
    let copied = pages.len() as u64 * PAGE_SIZE;
    pages.clear();
    Ok(copied)
}

impl Synchronous {
    /// Preserves old bytes only. This releases no WP, creates no CPU admission,
    /// native dirty epoch, canonical publication or physical GPU completion.
    pub(super) fn preserve(&mut self, addr: u64, size: u64) -> io::Result<()> {
        if size == 0 {
            return Ok(());
        }
        let end = addr
            .checked_add(size)
            .ok_or_else(|| io::Error::other("COW write overflow"))?;
        let pending = self
            .generations
            .intersections(addr & !(PAGE_SIZE - 1), round_end(end)?);
        match pending.as_slice() {
            [] => Ok(()),
            [only] => self.copy_runs(std::iter::once((
                only.start,
                only.end,
                std::slice::from_ref(&only.owner),
            ))),
            _ => {
                let runs = runs(&pending);
                self.copy_runs(
                    runs.iter()
                        .map(|run| (run.start, run.end, run.owners.as_slice())),
                )
            }
        }
    }

    fn copy_runs<'a>(
        &mut self,
        runs: impl Iterator<Item = (u64, u64, &'a [Owner])>,
    ) -> io::Result<()> {
        let mut pages = Vec::with_capacity(READ_BATCH_LIMIT);
        for (start, end, owners) in runs {
            // Capture registers only after these exact page ranges have been
            // promoted. Promotion is permanent; saved intervals only shrink.
            debug_assert!(self.covers(start, end));
            for address in (start..end).step_by(PAGE_SIZE as usize) {
                let source = owners
                    .last()
                    .expect("pending COW owner")
                    .generation
                    .page_source(address)
                    .expect("pending CPU page retains its original capture mapping");
                pages.push(Page {
                    address,
                    source,
                    bytes: Vec::with_capacity(PAGE_SIZE as usize),
                    owners,
                });
                if pages.len() == READ_BATCH_LIMIT {
                    self.copied_generation_bytes +=
                        preserve_batch(&mut self.generations, &mut pages)?;
                }
            }
        }
        self.copied_generation_bytes += preserve_batch(&mut self.generations, &mut pages)?;
        Ok(())
    }
}
