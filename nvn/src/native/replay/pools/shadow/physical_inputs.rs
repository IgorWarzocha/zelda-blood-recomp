//! Device-only backing has exact canonical mutations, not a CPU page watch.
use super::baseline::{Bytes, Cause, Traffic};
use super::coverage::Ranges;
use super::publication::{append_upload, copy_changed, uncovered};
use super::*;
use crate::native::virtual_pool::Physical;

#[derive(Default)]
pub(super) struct Comparisons {
    cut: u64,
    equal: Ranges,
}

impl Comparisons {
    pub(super) fn invalidate(&mut self, range: &Range<usize>) {
        self.equal.remove(range);
    }
}

impl Shadow {
    pub(super) fn prepare_physical_comparison(
        &self,
        storage: &Physical,
        state: &mut State,
        plan: &pages::Plan,
        blocked: &[Range<usize>],
        uploads: &mut Vec<vk::BufferUpload>,
    ) -> Result<(), Error> {
        let comparisons = &mut state.physical_inputs;
        let Comparisons { cut, equal } = comparisons;
        storage.consume_changes(cut, |lo, hi| {
            // State belongs to this exact lease, whose size fits usize.
            equal.remove(&(lo as usize..hi as usize));
        })?;
        let needed = &plan.reads;
        if needed.is_empty() {
            return Ok(());
        }
        // Only unknown C bytes can affect the prologue. Earlier GPU owners
        // still mask actual uploads. A new writer also consumes its C value
        // beneath protected input, and an uninitialized page needs both C/G.
        let mut selected = Vec::new();
        for range in needed {
            for missing in uncovered(range.clone(), comparisons.equal.as_slice()) {
                selected.extend(
                    uncovered(missing.clone(), blocked).map(|part| self.page_envelope(&part)),
                );
                let first = plan
                    .ownership
                    .partition_point(|owner| owner.end <= missing.start);
                selected.extend(
                    plan.ownership[first..]
                        .iter()
                        .take_while(|owner| owner.start < missing.end)
                        .map(|owner| {
                            self.page_envelope(
                                &(owner.start.max(missing.start)..owner.end.min(missing.end)),
                            )
                        }),
                );
                selected.extend(
                    uncovered(missing, state.page_index.complete.as_slice())
                        .map(|part| self.page_envelope(&part)),
                );
            }
        }
        union(&mut selected);
        let mut traffic = Traffic::default();
        let mut bytes_read = 0;
        let mut pages = self.iter_pages(&selected).peekable();
        while let Some(first) = pages.next() {
            let mut end = first.end;
            let mut batch = vec![first];
            let start = batch[0].start;
            while pages
                .peek()
                .is_some_and(|page| page.start == end && page.end - start <= 1024 * 1024)
            {
                let page = pages.next().unwrap();
                end = page.end;
                batch.push(page);
            }
            let bytes = Arc::new(storage.comparison_bytes(start..end)?.to_vec());
            bytes_read += end - start;
            for page in batch {
                let parts = || uncovered(page.clone(), blocked);
                let current = &bytes[page.start - start..page.end - start];
                if let Some(baseline) = state.pages.get_mut(&page.start) {
                    for part in parts() {
                        for unknown in uncovered(part.clone(), comparisons.equal.as_slice()) {
                            copy_changed(
                                baseline,
                                &bytes,
                                start,
                                page.start,
                                unknown,
                                uploads,
                                &mut traffic,
                            )?;
                        }
                        comparisons.equal.insert(part);
                    }
                    if super::canonical_input::intersects(&page, &plan.ownership)
                        && !comparisons.equal.covers(&page)
                    {
                        // Refresh C underneath protected G just like the
                        // original physical first-writer path.
                        for part in uncovered(page.clone(), comparisons.equal.as_slice()) {
                            let relative = part.start - page.start..part.end - page.start;
                            if baseline.canonical[relative.clone()] != current[relative.clone()] {
                                baseline.canonical.write(
                                    relative.clone(),
                                    &current[relative],
                                    &mut traffic,
                                )?;
                            }
                        }
                        comparisons.equal.insert(page);
                    }
                } else {
                    let (canonical, gpu) = Bytes::equal_pair(current.to_vec());
                    state.pages.insert(
                        page.start,
                        Baseline {
                            canonical,
                            canonical_input: None,
                            gpu,
                            proof: None,
                            ownership_proof: None,
                        },
                    );
                    for part in parts() {
                        append_upload(
                            uploads,
                            part.start as u64,
                            &bytes,
                            part.start - start..part.end - start,
                        )?;
                    }
                    state.page_index.complete.insert(page.clone());
                    comparisons.equal.insert(page);
                }
            }
        }
        report(needed.iter().map(Range::len).sum(), bytes_read);
        traffic.report(Cause::Prologue);
        Ok(())
    }
}

fn report(candidate_bytes: usize, captured_bytes: usize) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static PREPARATIONS: AtomicU64 = AtomicU64::new(0);
    static CONSIDERED: AtomicU64 = AtomicU64::new(0);
    static CAPTURED: AtomicU64 = AtomicU64::new(0);
    CONSIDERED.fetch_add(candidate_bytes as u64, Relaxed);
    CAPTURED.fetch_add(captured_bytes as u64, Relaxed);
    let n = PREPARATIONS.fetch_add(1, Relaxed) + 1;
    if n.is_power_of_two() {
        eprintln!(
            "nvn: device-only canonical input preparations={n} candidate_page_bytes={} read_bytes={}; exact changed comparison intervals, no GPU authority or publication inferred",
            CONSIDERED.load(Relaxed),
            CAPTURED.load(Relaxed),
        );
    }
}
