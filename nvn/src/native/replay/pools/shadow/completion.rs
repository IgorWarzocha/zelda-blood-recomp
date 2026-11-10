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
            if self.canonical_host.is_some() {
                // Other canonical aliases publish outside this mirror. First
                // discard their stale proof, then acknowledge only our own
                // already-resident VRAM output below. Never refresh CPU stamps
                // here: doing so could hide same-value/ABA guest stores.
                self.reconcile_mirror_version(runtime, &mut state)?;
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
            if self.canonical_host.is_some() {
                self.advance_mirror_version(runtime, &mut state)?;
            }
            state.writers.retain(|w| w.publication != Some(writer));
            state.publications.remove(&writer);
            Ok(())
        })();
        if result.is_err() {
            state.faulted = true;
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
            if range.len() != bytes.len() {
                return Err(Error::Argument);
            }
            // Completion order supplies the previous GPU baseline even when
            // several later writes were submitted before this callback ran.
            let mut published: Vec<(u64, u64)> = Vec::new();
            let mut lo = range.start;
            while lo < range.end {
                let page = self.page_start(lo);
                let baseline = state.pages.get_mut(&page).ok_or(Error::Argument)?;
                let hi = (page + baseline.canonical.len()).min(range.end);
                let part = lo - page..hi - page;
                let gpu = &bytes[lo - range.start..hi - range.start];
                let (written, next_proof) = self.backing.publish_gpu(
                    lo as u64,
                    &baseline.canonical[part.clone()],
                    &baseline.gpu[part.clone()],
                    gpu,
                    baseline.ownership_proof.as_ref(),
                )?;
                for changed in &written {
                    baseline.canonical[part.start + changed.start..part.start + changed.end]
                        .copy_from_slice(&gpu[changed.clone()]);
                }
                if !written.is_empty() {
                    // An empty mask means publish_gpu already proved this
                    // fragment equals the previous GPU baseline. Do not copy
                    // that unchanged fragment back onto itself.
                    baseline.gpu[part].copy_from_slice(gpu);
                    // Cache invalidation may conservatively cover this owned
                    // page fragment; canonical copies above remain exact byte
                    // masks. Never scan all pool aliases once per changed byte
                    // run or accumulate a new version epoch for each such run.
                    if let Some(last) = published
                        .last_mut()
                        .filter(|last| last.0 + last.1 == lo as u64)
                    {
                        last.1 += (hi - lo) as u64;
                    } else {
                        published.push((lo as u64, (hi - lo) as u64));
                    }
                }
                if let Some(proof) = next_proof {
                    baseline.ownership_proof = Some(proof);
                }
                // A proof covering excluded bytes cannot hide CPU stores
                // once this producer releases them. No fresh whole-pool stamp.
                baseline.proof = None;
                lo = hi;
            }
            runtime.note_gpu_write_ranges(self.span.serial, &published)?;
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
        }
        result
    }
}
