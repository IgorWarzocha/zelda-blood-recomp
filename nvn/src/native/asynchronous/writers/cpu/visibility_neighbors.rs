//! Batch already-guarded buffer neighbors without extending the consumer's
//! reservation, fault prerequisites or authority over native PTEs.
use super::*;

const WINDOW: u64 = 64 * ::memory::PAGE_SIZE;
type Range = (u64, u64);

impl Runtime {
    pub(in crate::native::asynchronous) fn reserve_visibility_neighbors(
        &self,
        access: &CpuAccess,
        ranges: &[(u64, u64)],
    ) -> Result<Option<(CpuAccess, Vec<Range>)>, Error> {
        // Keep speculative readback bounded for bulk accesses. Only an active
        // renderer owner can add dirty bytes or revoke pages for a new writer.
        if ranges.len() > 2 || self.replay_in_flight() {
            return Ok(None);
        }
        let Some(guard) = self
            .shared
            .memory
            .lock()
            .map_err(|_| Error::Argument)?
            .cpu_guard()
        else {
            return Ok(None);
        };
        let candidates = ranges
            .iter()
            .filter_map(|&(start, size)| {
                let end = start.checked_add(size)?;
                let (run_start, run_end, _) = guard.generation_run(start)?;
                let window = start & !(WINDOW - 1);
                (end <= run_end).then_some((
                    (window.max(run_start), start),
                    (end, window.saturating_add(WINDOW).min(run_end)),
                ))
            })
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            return Ok(None);
        }
        let mut state = access.coordinator.lock()?;
        state.healthy()?;
        let original = state.accesses.get(&access.id).ok_or(Error::Argument)?;
        // Guard generations group retained writes, not unresolved producers.
        // An extra range may never widen this consumer's ordering dependency.
        if original.after.is_some() || original.publication_retentions != 0 {
            return Ok(None);
        }
        let clear = |range| {
            state.intervals.latest([range], None).is_none()
                && state.publications.latest([range], None).is_none()
                && state.resident_textures.latest([range], None).is_none()
                && !state.canonical_read_conflict(&[range])
                && !state
                    .accesses
                    .values()
                    .any(|a| a.ranges.iter().any(|&held| overlaps(held, range)))
        };
        let mut selected = Vec::new();
        for (left, right) in candidates {
            for ((start, end), left) in [(left, true), (right, false)] {
                if start >= end {
                    continue;
                }
                // If an unrelated reservation clips the window, try the
                // adjacent quarter, then the nearest page, without waiting.
                let mut tried = 0;
                for pages in [64, 16, 1] {
                    let bytes = pages * ::memory::PAGE_SIZE;
                    let bytes = bytes.min(end - start);
                    if bytes == tried {
                        continue;
                    }
                    tried = bytes;
                    let range = if left {
                        (end - bytes, end)
                    } else {
                        (start, start + bytes)
                    };
                    if clear(range) {
                        selected.push(range);
                        break;
                    }
                }
            }
        }
        if selected.is_empty() {
            return Ok(None);
        }
        selected.sort_unstable();
        let id = state.next_access.checked_add(1).ok_or(Error::Argument)?;
        state.next_access = id;
        state.accesses.insert(
            id,
            Access {
                ranges: selected.clone(),
                after: None,
                visibility_attention: None,
                prefix_visibility: PrefixVisibility::None,
                consumer_alive: true,
                publication_retentions: 0,
            },
        );
        drop(state);
        let lease = CpuAccess {
            coordinator: access.coordinator.clone(),
            id,
            epoch: None,
            initial_visibility: false,
            publish_on_release: false,
        };
        Ok(Some((lease, selected)))
    }
}
