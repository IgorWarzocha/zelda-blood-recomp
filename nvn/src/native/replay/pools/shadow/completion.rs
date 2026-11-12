//! Immutable snapshots merge at the canonical publication boundary.
use super::{Error, Runtime, Shadow};

impl Shadow {
    /// Called only behind a real Completed proof for the host-release barrier.
    /// The GPU already wrote canonical RAM. Advance metadata, not bytes.
    pub(in crate::native::replay::pools) fn apply_canonical(
        &self,
        runtime: &Runtime,
        writer: u64,
    ) -> Result<(), Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let result = (|| {
            if !self.canonical {
                return Err(Error::Argument);
            }
            let range = state
                .publications
                .get(&writer)
                .filter(|p| p.submitted)
                .ok_or(Error::Argument)?
                .range
                .clone();
            let super::BackingLease::Guest { memory, base, .. } = &self.backing else {
                return Err(Error::Argument);
            };
            memory
                .lock()
                .map_err(|_| Error::Argument)?
                .note_external_write(
                    ::memory::GuestAddr::new(
                        base.checked_add(range.start as u64)
                            .ok_or(Error::Argument)?,
                    ),
                    range.len() as u64,
                )
                .map_err(|_| Error::Argument)?;
            runtime.note_gpu_write_ranges(
                self.span.serial,
                &[(range.start as u64, range.len() as u64)],
            )?;
            state.writers.retain(|w| w.publication != Some(writer));
            state.publications.remove(&writer);
            Ok(())
        })();
        if result.is_err() {
            state.faulted = true;
            self.faulted
                .store(true, std::sync::atomic::Ordering::Release);
        }
        result
    }

    pub(in crate::native::replay::pools) fn apply(
        &self,
        runtime: &Runtime,
        writer: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let result = (|| {
            let publication = state
                .publications
                .get(&writer)
                .filter(|p| p.submitted)
                .ok_or(Error::Argument)?;
            let range = publication.range.clone();
            let seeded_inputs = publication.seeded_inputs.clone();
            if range.len() != bytes.len() {
                return Err(Error::Argument);
            }
            self.apply_seeded_inputs(&mut state, &seeded_inputs)?;
            // Completion order supplies the previous GPU baseline even when
            // several later writes were submitted before this callback ran.
            let mut fragments = Vec::new();
            let mut pages = Vec::new();
            let mut lo = range.start;
            while lo < range.end {
                let page = self.page_start(lo);
                let baseline = state.pages.get(&page).ok_or(Error::Argument)?;
                let hi = (page + baseline.canonical.len()).min(range.end);
                if hi <= lo {
                    return Err(
                        Error::Argument.context("canonical publication made no page progress")
                    );
                }
                let part = lo - page..hi - page;
                pages.push(crate::native::virtual_pool::PublishPage {
                    offset: lo as u64,
                    expected: &baseline.canonical[part.clone()],
                    previous_gpu: &baseline.gpu[part],
                    gpu: &bytes[lo - range.start..hi - range.start],
                    ownership_proof: baseline.ownership_proof.as_ref(),
                });
                fragments.push((page, lo, hi));
                lo = hi;
            }
            let applied = self.backing.publish_gpu_pages(&pages)?;
            drop(pages);
            let mut published: Vec<(u64, u64)> = Vec::new();
            for applied in applied.pages {
                let &(page, lo, hi) = fragments.get(applied.index).ok_or(Error::Argument)?;
                let baseline = state.pages.get_mut(&page).ok_or(Error::Argument)?;
                let gpu = &bytes[lo - range.start..hi - range.start];
                crate::native::virtual_pool::merge_gpu_bytes(
                    &mut baseline.canonical[lo - page..hi - page],
                    &baseline.gpu[lo - page..hi - page],
                    gpu,
                )?;
                baseline.gpu[lo - page..hi - page].copy_from_slice(gpu);
                if let Some(proof) = applied.proof {
                    baseline.ownership_proof = Some(proof);
                }
                // Version metadata may cover the changed page fragment; the
                // canonical stores above still preserve every byte-mask hole.
                if let Some(last) = published
                    .last_mut()
                    .filter(|last| last.0 + last.1 == lo as u64)
                {
                    last.1 += (hi - lo) as u64;
                } else {
                    published.push((lo as u64, (hi - lo) as u64));
                }
            }
            for (page, _, _) in fragments {
                // A proof covering excluded bytes cannot hide CPU stores
                // once this producer releases them. No fresh whole-pool stamp.
                state.pages.get_mut(&page).ok_or(Error::Argument)?.proof = None;
            }
            runtime.note_gpu_write_ranges(self.span.serial, &published)?;
            runtime.retain_published_cpu_sources(self.span.serial, applied.sources)?;
            state.writers.retain(|w| w.publication != Some(writer));
            state.publications.remove(&writer);
            let mut lo = range.start;
            while lo < range.end {
                let page = self.page_start(lo);
                let end = page + state.pages[&page].canonical.len();
                let still_owned = state
                    .writers
                    .iter()
                    .any(|writer| writer.range.start < end && page < writer.range.end);
                if !still_owned {
                    state
                        .pages
                        .get_mut(&page)
                        .ok_or(Error::Argument)?
                        .ownership_proof = None;
                }
                lo = end.min(range.end);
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
}
