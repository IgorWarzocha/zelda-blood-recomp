//! Experimental VRAM input residency: native-store proof, never byte comparison.
use super::{BackingLease, Error, Runtime, Shadow, State, union};
use std::{collections::BTreeMap, ops::Range};

const CHUNK: usize = 64 * 1024;
const MAX_CHUNKS: usize = 1024;
const MAX_RUNS: usize = 32;

#[derive(Default)]
pub(super) struct Mirror {
    version: u64,
    chunks: BTreeMap<usize, Chunk>,
}

struct Chunk {
    proof: ::memory::CpuWriteStamp,
    // Exact initialized bytes; chunk stamps must never imply that untouched
    // allocation bytes or excluded submitted writers were uploaded.
    resident: Vec<Range<usize>>,
}

impl Shadow {
    pub(in crate::native::replay::pools) fn observe_mirror_version(
        &self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        if self.canonical_host.is_none() {
            return Ok(());
        }
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        self.reconcile_mirror_version(runtime, &mut state)
    }

    pub(super) fn reconcile_mirror_version(
        &self,
        runtime: &Runtime,
        state: &mut State,
    ) -> Result<(), Error> {
        let version = runtime.texture_source_version(self.span.serial, 0, self.span.size)?;
        if state.mirror.version != version {
            state.mirror.chunks.clear();
            state.mirror.version = version;
        }
        Ok(())
    }

    pub(super) fn advance_mirror_version(
        &self,
        runtime: &Runtime,
        state: &mut State,
    ) -> Result<(), Error> {
        state.mirror.version =
            runtime.texture_source_version(self.span.serial, 0, self.span.size)?;
        Ok(())
    }

    pub(super) fn mirror_copies(
        &self,
        state: &mut State,
        host: u64,
        touched: Vec<Range<usize>>,
        blocked: &[Range<usize>],
    ) -> Result<Vec<(u64, u64, u64)>, Error> {
        let mut inputs = Vec::new();
        for range in touched {
            gaps(range, blocked, &mut inputs);
        }
        union(&mut inputs);
        let BackingLease::Guest { memory, base, .. } = &self.backing else {
            return Err(Error::Argument);
        };
        let mut chunks = Vec::new();
        for range in &inputs {
            let mut lo = range.start / CHUNK * CHUNK;
            while lo < range.end {
                chunks.push(lo..(lo + CHUNK).min(self.span.size as usize));
                lo += CHUNK;
            }
        }
        chunks.sort_unstable_by_key(|range| range.start);
        chunks.dedup_by_key(|range| range.start);
        let mut coverage = chunks.clone();
        union(&mut coverage);
        let mut observation = ::memory::CpuWriteObservation::default();
        let mut memory = memory.lock().map_err(|_| Error::Argument)?;
        // One native watch harvest per contiguous coarse coverage run, not
        // one ioctl per page or cache entry. All comparisons share this scan.
        for range in coverage {
            memory
                .cpu_write_stamp_observed(
                    ::memory::GuestAddr::new(*base + range.start as u64),
                    range.len() as u64,
                    &mut observation,
                )
                .map_err(|_| Error::Argument)?;
        }
        let mut copies = Vec::new();
        for range in chunks {
            let unchanged = match state.mirror.chunks.get(&range.start) {
                Some(chunk) => memory
                    .cpu_write_unchanged_observed(&chunk.proof, &mut observation)
                    .map_err(|_| Error::Argument)?,
                None => false,
            };
            if !unchanged {
                state.mirror.chunks.remove(&range.start);
                if let Some(proof) = memory
                    .cpu_write_stamp_observed(
                        ::memory::GuestAddr::new(*base + range.start as u64),
                        range.len() as u64,
                        &mut observation,
                    )
                    .map_err(|_| Error::Argument)?
                {
                    if state.mirror.chunks.len() >= MAX_CHUNKS {
                        state.mirror.chunks.pop_first();
                    }
                    state.mirror.chunks.insert(
                        range.start,
                        Chunk {
                            proof,
                            resident: Vec::new(),
                        },
                    );
                } else {
                    static REPORT: std::sync::Once = std::sync::Once::new();
                    REPORT.call_once(|| eprintln!("nvn: EXPERIMENT VRAM input CPU watch unavailable; copying exact touched inputs conservatively"));
                }
            }
            let chunk = state.mirror.chunks.get_mut(&range.start);
            let mut missing = Vec::new();
            for input in &inputs {
                let lo = range.start.max(input.start);
                let hi = range.end.min(input.end);
                if lo < hi {
                    gaps(
                        lo..hi,
                        chunk.as_ref().map_or(&[], |c| c.resident.as_slice()),
                        &mut missing,
                    );
                }
            }
            for part in &missing {
                copies.push(part.clone());
            }
            if let Some(chunk) = chunk {
                chunk.resident.extend(missing);
                union(&mut chunk.resident);
                if chunk.resident.len() > MAX_RUNS {
                    // Fragmentation costs a later copy, never a guessed-valid
                    // hole. Metadata is bounded independently of frame count.
                    chunk.resident.clear();
                }
            }
        }
        union(&mut copies);
        let reused = inputs.iter().map(Range::len).sum::<usize>()
            - copies.iter().map(Range::len).sum::<usize>();
        if reused != 0 {
            static REPORT: std::sync::Once = std::sync::Once::new();
            REPORT.call_once(|| eprintln!("nvn: EXPERIMENT VRAM canonical input reuse active; batched native CPU write proof avoided {reused} bytes of DMA in first reused submission"));
        }
        Ok(copies
            .into_iter()
            .map(|r| (host, r.start as u64, r.len() as u64))
            .collect())
    }
}

fn gaps(range: Range<usize>, occupied: &[Range<usize>], result: &mut Vec<Range<usize>>) {
    let mut lo = range.start;
    for owner in occupied
        .iter()
        .filter(|r| r.start < range.end && range.start < r.end)
    {
        let hi = owner.start.min(range.end);
        if lo < hi {
            result.push(lo..hi);
        }
        lo = lo.max(owner.end).min(range.end);
    }
    if lo < range.end {
        result.push(lo..range.end);
    }
}
