//! Independent completed publications share one canonical observation/store pass.
use super::baseline::{Cause, Traffic};
use super::*;

struct Merge<'a> {
    writer: u64,
    range: Range<usize>,
    bytes: &'a [u8],
    seeds: Vec<Seed>,
}

impl Shadow {
    pub(in crate::native::replay::pools) fn apply_batch(
        &self,
        runtime: &Runtime,
        inputs: &[(u64, &[u8])],
    ) -> Result<(), Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let result = (|| {
            let mut at = 0;
            while at < inputs.len() {
                let mut group = Vec::new();
                let mut bytes = 0;
                let mut last_page = None;
                let mut ordered_boundary = false;
                while at < inputs.len() && group.len() < 64 {
                    let (writer, payload) = inputs[at];
                    let publication = state
                        .publications
                        .get(&writer)
                        .filter(|p| p.submitted)
                        .ok_or(Error::Argument)?;
                    let range = &publication.range;
                    if range.is_empty() || range.len() != payload.len() {
                        return Err(Error::Argument);
                    }
                    if publication
                        .seeded_inputs
                        .iter()
                        .any(|s| s.range.start < range.start || s.range.end > range.end)
                    {
                        return Err(
                            Error::Argument.context("publication seed escapes its original range")
                        );
                    }
                    let first = self.page_start(range.start);
                    // A whole-page proof and seeded baseline cannot be split
                    // between group members. Descending ranges also stay ordered.
                    if last_page.is_some_and(|last| first <= last) {
                        ordered_boundary = true;
                        break;
                    }
                    if !group.is_empty() && bytes + payload.len() > 32 * 1024 * 1024 {
                        break;
                    }
                    last_page = Some(self.page_start(range.end - 1));
                    bytes += payload.len();
                    group.push(Merge {
                        writer,
                        range: range.clone(),
                        bytes: payload,
                        seeds: publication.seeded_inputs.clone(),
                    });
                    at += 1;
                }
                self.publish_group(runtime, &mut state, &group, ordered_boundary)?;
            }
            Ok(())
        })();
        if result.is_err() {
            state.faulted = true;
            self.faulted
                .store(true, std::sync::atomic::Ordering::Release);
        }
        result
    }

    fn publish_group(
        &self,
        runtime: &Runtime,
        state: &mut State,
        group: &[Merge<'_>],
        ordered_boundary: bool,
    ) -> Result<(), Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "buffer-publication",
            "disjoint-publications",
        );
        let mut sources = Vec::new();
        for item in group {
            for seed in &item.seeds {
                if let SeedAuthority::ImageProducer(source) = &seed.authority
                    && !sources.iter().any(|old| Arc::ptr_eq(old, source))
                {
                    sources.push(source.clone());
                }
            }
        }
        for item in group {
            self.apply_seeded_inputs(state, &item.seeds, Cause::FrozenSeed)?;
        }
        let mut fragments = Vec::new();
        let mut pages = Vec::new();
        for (owner, item) in group.iter().enumerate() {
            let mut lo = item.range.start;
            while lo < item.range.end {
                let page = self.page_start(lo);
                let baseline = state.pages.get(&page).ok_or(Error::Argument)?;
                let hi = (page + baseline.canonical.len()).min(item.range.end);
                if hi <= lo {
                    return Err(Error::Argument.context("canonical batch made no page progress"));
                }
                let part = lo - page..hi - page;
                pages.push(crate::native::virtual_pool::PublishPage {
                    offset: lo as u64,
                    expected: &baseline.canonical[part.clone()],
                    previous_gpu: &baseline.gpu[part],
                    gpu: &item.bytes[lo - item.range.start..hi - item.range.start],
                    ownership_proof: baseline.ownership_proof.as_ref(),
                });
                fragments.push((owner, page, lo, hi));
                lo = hi;
            }
        }
        // Existing backing implementation validates every changed page's
        // original proof and all current bytes before any group store.
        let plan = crate::native::virtual_pool::PublishPlan::new(&pages)?;
        let changed_pages = if matches!(self.backing, BackingLease::Guest { .. }) {
            // Ascending disjoint publication groups hold only one fragment per
            // page. Use the same plan for both proof stores; physical backing
            // carries no native CPU proof to renew.
            plan.changed_indices()
                .map(|index| fragments[index].1)
                .collect()
        } else {
            Vec::new()
        };
        let renewals = state.completed.renewals(&changed_pages)?;
        let resident_renewals = state.resident.renewals(self, &changed_pages);
        let resident_keys: Vec<_> = resident_renewals.iter().map(|r| r.0).collect();
        let completed_count = renewals.sources.len();
        let requests: Vec<_> = renewals
            .sources
            .iter()
            .map(|r| crate::native::virtual_pool::PublishRenewal {
                offset: r.offset,
                size: r.size,
                proof: r.proof.clone(),
            })
            .chain(resident_renewals.into_iter().map(|r| r.1))
            .collect();
        let applied = self.backing.publish_gpu_pages(plan, &requests).map_err(|error| {
            let publications: Vec<_> = group.iter().take(4)
                .map(|item| (item.writer, item.range.clone(), item.seeds.len()))
                .collect();
            let inherited: Vec<_> = sources.iter().take(4)
                .map(|source| (source.serial, source.generation)).collect();
            error.context(format!(
                "canonical buffer publication backing_serial={} pool_object={:#x} cpu_base={:?} storage_bytes={} publications_first4_id_range_seed_count={publications:x?} omitted_publications={} inherited_image_producers_first4={inherited:x?}",
                self.span.serial, self.span.pool, self.span.cpu_address, self.span.storage_size,
                group.len().saturating_sub(publications.len()),
            ))
        })?;
        drop(pages);
        let mut completed_renewed = Vec::new();
        for (index, proof) in applied.renewed {
            if index < completed_count {
                completed_renewed.push((index, proof));
            } else {
                let key = *resident_keys
                    .get(index - completed_count)
                    .ok_or(Error::Argument)?;
                state.resident.renew(key, proof)?;
            }
        }
        state.completed.renew(renewals, completed_renewed)?;
        timing.advance("per-publication-baselines");
        let mut published: Vec<Vec<(u64, u64)>> = (0..group.len()).map(|_| Vec::new()).collect();
        let mut traffic = Traffic::default();
        for applied in applied.pages {
            let &(owner, page, lo, hi) = fragments.get(applied.index).ok_or(Error::Argument)?;
            let item = &group[owner];
            let baseline = state.pages.get_mut(&page).ok_or(Error::Argument)?;
            let gpu = &item.bytes[lo - item.range.start..hi - item.range.start];
            baseline.canonical.merge_gpu(
                lo - page..hi - page,
                &baseline.gpu[lo - page..hi - page],
                gpu,
                &mut traffic,
            )?;
            baseline
                .gpu
                .write(lo - page..hi - page, gpu, &mut traffic)?;
            if let Some(proof) = applied.proof {
                baseline.ownership_proof = Some(proof);
                state
                    .page_index
                    .ownership
                    .insert(page..page + baseline.canonical.len());
            }
            let ranges = &mut published[owner];
            if let Some(last) = ranges
                .last_mut()
                .filter(|last| last.0 + last.1 == lo as u64)
            {
                last.1 += (hi - lo) as u64;
            } else {
                ranges.push((lo as u64, (hi - lo) as u64));
            }
        }
        traffic.report(Cause::Publication);
        let observed: Vec<_> = group.iter().map(|item| item.range.clone()).collect();
        self.invalidate_page_observations(state, &observed);
        // Publish versions in original destination order before retaining a
        // fresh source envelope which may span several adjacent publications.
        for ranges in &published {
            runtime.note_buffer_publication_ranges(self.span.serial, ranges)?;
        }
        runtime.retain_published_cpu_sources(self.span.serial, applied.sources)?;
        for item in group {
            // Both consumers retain the same immutable, fault-checked native
            // payload. Allocate only if either admits it; keep their independent
            // lineage/proof checks and lifetime/charge accounting unchanged.
            let mut payload = None;
            self.retain_packet_generations(
                state,
                item.writer,
                &item.range,
                item.bytes,
                &mut payload,
            )?;
            self.retain_completed(
                state,
                item.writer,
                item.range.clone(),
                item.bytes,
                &mut payload,
            )?;
        }
        timing.advance("writer-retirement-and-page-cleanup");
        let ids: std::collections::HashSet<_> = group.iter().map(|p| p.writer).collect();
        state
            .writers
            .retain(|w| !w.publication.is_some_and(|id| ids.contains(&id)));
        state.writer_index.invalidate();
        for item in group {
            state.publications.remove(&item.writer);
        }
        // Derived from ALL live writers after retirement, not a second ledger
        // which freeze, splitting, input copies or transfers could leave stale.
        let mut owned: Vec<_> = state.writers.iter().map(|w| w.range.clone()).collect();
        union(&mut owned);
        let mut cursor = 0;
        for (_, page, _, _) in &fragments {
            let baseline = state.pages.get_mut(page).ok_or(Error::Argument)?;
            let end = page + baseline.canonical.len();
            while cursor < owned.len() && owned[cursor].end <= *page {
                cursor += 1;
            }
            if cursor == owned.len() || owned[cursor].start >= end {
                baseline.ownership_proof = None;
                state.page_index.ownership.remove(&(*page..end));
            }
        }
        timing.resource(
            group.len() as u64,
            group.iter().map(|p| p.bytes.len() as u64).sum(),
        );
        report(group.len(), fragments.len(), ordered_boundary);
        Ok(())
    }
}

fn report(destinations: usize, pages: usize, ordered: bool) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static GROUPS: AtomicU64 = AtomicU64::new(0);
    static DESTINATIONS: AtomicU64 = AtomicU64::new(0);
    static PAGES: AtomicU64 = AtomicU64::new(0);
    static MULTI: AtomicU64 = AtomicU64::new(0);
    static ORDERED: AtomicU64 = AtomicU64::new(0);
    DESTINATIONS.fetch_add(destinations as u64, Relaxed);
    PAGES.fetch_add(pages as u64, Relaxed);
    MULTI.fetch_add(u64::from(destinations > 1), Relaxed);
    ORDERED.fetch_add(u64::from(ordered), Relaxed);
    let groups = GROUPS.fetch_add(1, Relaxed) + 1;
    if groups.is_power_of_two() {
        eprintln!(
            "nvn: canonical publication groups={groups} destinations={} pages={} multi_groups={} ordered_page_boundaries={}; exact Shadow and original publication proofs/seeds, live-writer union cleanup, no extra GPU wait",
            DESTINATIONS.load(Relaxed),
            PAGES.load(Relaxed),
            MULTI.load(Relaxed),
            ORDERED.load(Relaxed)
        );
    }
}
