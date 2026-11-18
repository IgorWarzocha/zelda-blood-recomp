//! Bounded diagnostic history of early graphics plan evictions, never authority.
use super::super::dependencies;
use super::{Key, Miss};
use std::collections::VecDeque;
use std::mem::size_of;
mod words;

const MAX_ENTRIES: usize = 1024;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_LOOKUPS: u64 = 65536;
const MAX_SOURCES: usize = 64;
const MAX_POOLS: usize = 8;

type Pools = (Option<(u64, u32)>, Option<(u64, u32)>);

#[derive(Default)]
struct Counts {
    lookups: u64,
    hits: u64,
    misses: [u64; 5],
    returning: u64,
    same_proof: u64,
    changed_proof: u64,
    stable_source_union_builds: u64,
    stable_other_abi_builds: u64,
    unstable_builds: u64,
    returning_unstable: u64,
    incomplete: u64,
    returning_incomplete: u64,
}

struct Source {
    identity: [u8; 32],
    counts: Counts,
    pools: [Option<Pools>; MAX_POOLS],
    pool_count: usize,
    pool_overflow: u64,
    words: words::Words,
}

struct Ghost {
    source: [u8; 32],
    pools: Pools,
    words: Box<[super::super::handles::Word]>,
    proof: dependencies::Snapshot,
    bytes: usize,
}

impl Ghost {
    fn matches(&self, key: &Key) -> bool {
        self.source == key.source
            && self.pools == (key.texture_pool, key.sampler_pool)
            && self.words.as_ref() == key.words.as_slice()
    }
}

struct Pending {
    source: Option<usize>,
    previous: Option<Ghost>,
}

struct State {
    entries: VecDeque<Ghost>,
    sources: Vec<Source>,
    pending: Option<Pending>,
    counts: Counts,
    base_bytes: usize,
    payload_bytes: usize,
    peak_bytes: usize,
    source_omitted: u64,
    journal_absent: u64,
    retained_evictions: u64,
    overflow: u64,
    oversized: u64,
    other_scope_evictions: u64,
}

pub(super) struct Journal {
    requested: bool,
    closed: bool,
    state: Option<Box<State>>,
}

impl Default for Journal {
    fn default() -> Self {
        Self {
            requested: std::env::var("ZELDA_IMAGE_PLAN_CACHE_JOURNAL").as_deref() == Ok("1"),
            closed: false,
            state: None,
        }
    }
}

impl Journal {
    pub(super) fn requested(&self) -> bool {
        self.requested
    }

    /// None is a shared later/compute/lookahead caller, not a window boundary.
    pub(super) fn begin(&mut self, active: Option<bool>, key: &Key) -> bool {
        if !self.requested || self.closed {
            return false;
        }
        let Some(active) = active else {
            return false;
        };
        if self
            .state
            .as_ref()
            .is_some_and(|s| s.counts.lookups >= MAX_LOOKUPS)
        {
            self.close("lookup-limit");
            return false;
        }
        if !active {
            if self.state.is_some() {
                self.close("phase-closed");
            }
            return false;
        }
        if self.state.is_none() {
            let minimum = size_of::<Self>()
                + size_of::<State>()
                + MAX_ENTRIES * size_of::<Ghost>()
                + MAX_SOURCES * size_of::<Source>();
            if minimum > MAX_BYTES {
                eprintln!(
                    "nvn.image_plan_journal closed reason=container-oversized bytes={minimum} limit={MAX_BYTES}"
                );
                self.closed = true;
                return false;
            }
            let mut state = Box::new(State {
                entries: VecDeque::with_capacity(MAX_ENTRIES),
                sources: Vec::with_capacity(MAX_SOURCES),
                pending: None,
                counts: Default::default(),
                base_bytes: 0,
                payload_bytes: 0,
                peak_bytes: 0,
                source_omitted: 0,
                journal_absent: 0,
                retained_evictions: 0,
                overflow: 0,
                oversized: 0,
                other_scope_evictions: 0,
            });
            state.base_bytes = size_of::<Self>()
                + size_of::<State>()
                + state.entries.capacity() * size_of::<Ghost>()
                + state.sources.capacity() * size_of::<Source>();
            state.peak_bytes = state.base_bytes;
            if state.base_bytes > MAX_BYTES {
                eprintln!(
                    "nvn.image_plan_journal closed reason=container-oversized bytes={} limit={MAX_BYTES}",
                    state.base_bytes
                );
                self.closed = true;
                return false;
            }
            eprintln!(
                "nvn.image_plan_journal opened entries_limit={MAX_ENTRIES} bytes_limit={MAX_BYTES} lookups_limit={MAX_LOOKUPS} words_limit_per_source={} scope=active-early-graphics metadata_only=true extra_guest_reads=false",
                words::LIMIT
            );
            self.state = Some(state);
        }
        let state = self.state.as_mut().unwrap();
        state.abandon();
        let source = state.source(key);
        state.count(source, |c| c.lookups += 1);
        state.pending = Some(Pending {
            source,
            previous: None,
        });
        true
    }

    pub(super) fn hit(&mut self, observed: bool) {
        if let Some(state) = self.observed(observed)
            && let Some(pending) = state.pending.take()
        {
            state.count(pending.source, |c| c.hits += 1);
        }
    }

    pub(super) fn miss(&mut self, observed: bool, key: &Key, miss: Miss) {
        let Some(state) = self.observed(observed) else {
            return;
        };
        let Some(source) = state.pending.as_ref().map(|p| p.source) else {
            return;
        };
        state.count(source, |c| c.misses[miss as usize] += 1);
        if !matches!(miss, Miss::Cold) {
            return;
        }
        if let Some(index) = state.entries.iter().position(|entry| entry.matches(key)) {
            // The payload remains charged while the ordinary build is in flight.
            let previous = state.entries.remove(index).unwrap();
            state.pending.as_mut().unwrap().previous = Some(previous);
            state.count(source, |c| c.returning += 1);
        } else {
            // Absence includes unobserved and overflowed history, not just new keys.
            state.journal_absent += 1;
        }
    }

    pub(super) fn built(
        &mut self,
        observed: bool,
        proof: &dependencies::Dependencies,
        stable: bool,
        abi: &'static str,
    ) {
        let Some(state) = self.observed(observed) else {
            return;
        };
        let Some(pending) = state.pending.take() else {
            return;
        };
        if !stable {
            state.count(pending.source, |c| c.unstable_builds += 1);
        } else {
            let source_union = abi == "source-union-d2";
            state.count(pending.source, |c| {
                c.stable_source_union_builds += u64::from(source_union);
                c.stable_other_abi_builds += u64::from(!source_union);
            });
        }
        if let Some(previous) = pending.previous {
            state.payload_bytes -= previous.bytes;
            if !stable {
                state.count(pending.source, |c| c.returning_unstable += 1);
            } else if previous.proof.matches(proof) {
                state.count(pending.source, |c| c.same_proof += 1);
            } else {
                state.count(pending.source, |c| c.changed_proof += 1);
            }
        }
    }

    pub(super) fn evicted(
        &mut self,
        observed: bool,
        key: &Key,
        proof: &dependencies::Dependencies,
    ) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        if !observed {
            state.other_scope_evictions += 1;
            return;
        }
        let bytes = key
            .words
            .len()
            .saturating_mul(size_of::<super::super::handles::Word>())
            .saturating_add(
                key.words
                    .iter()
                    .map(|word| word.retained_bytes())
                    .sum::<usize>(),
            )
            .saturating_add(proof.snapshot_bytes());
        if bytes > MAX_BYTES.saturating_sub(state.base_bytes) {
            state.oversized += 1;
            return;
        }
        // Replacement of the same remembered key retains only its latest eviction.
        if let Some(index) = state.entries.iter().position(|entry| entry.matches(key)) {
            let previous = state.entries.remove(index).unwrap();
            state.payload_bytes -= previous.bytes;
        }
        while state.entries.len() >= MAX_ENTRIES
            || state.base_bytes + state.payload_bytes + bytes > MAX_BYTES
        {
            let Some(previous) = state.entries.pop_front() else {
                state.oversized += 1;
                return;
            };
            state.payload_bytes -= previous.bytes;
            state.overflow += 1;
        }
        state.entries.push_back(Ghost {
            source: key.source,
            pools: (key.texture_pool, key.sampler_pool),
            words: key.words.as_slice().into(),
            proof: proof.snapshot(),
            bytes,
        });
        state.payload_bytes += bytes;
        state.retained_evictions += 1;
        state.peak_bytes = state.peak_bytes.max(state.base_bytes + state.payload_bytes);
    }

    pub(super) fn recording(&self) -> bool {
        self.state.is_some()
    }

    fn observed(&mut self, observed: bool) -> Option<&mut State> {
        if observed {
            self.state.as_deref_mut()
        } else {
            None
        }
    }

    fn close(&mut self, reason: &str) {
        self.closed = true;
        if let Some(mut state) = self.state.take() {
            state.abandon();
            state.report(reason);
        }
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        if self.state.is_some() {
            self.close("owner-drop");
        }
    }
}

impl State {
    fn count(&mut self, source: Option<usize>, update: impl Fn(&mut Counts)) {
        update(&mut self.counts);
        if let Some(index) = source {
            update(&mut self.sources[index].counts);
        }
    }

    fn source(&mut self, key: &Key) -> Option<usize> {
        let index = if let Some(index) = self.sources.iter().position(|s| s.identity == key.source)
        {
            index
        } else if self.sources.len() < MAX_SOURCES {
            let index = self.sources.len();
            self.sources.push(Source {
                identity: key.source,
                counts: Default::default(),
                pools: [None; MAX_POOLS],
                pool_count: 0,
                pool_overflow: 0,
                words: Default::default(),
            });
            index
        } else {
            self.source_omitted += 1;
            return None;
        };
        let row = &mut self.sources[index];
        row.words.observe(&key.words);
        let pools = (key.texture_pool, key.sampler_pool);
        if !row.pools[..row.pool_count].contains(&Some(pools)) {
            if row.pool_count < MAX_POOLS {
                row.pools[row.pool_count] = Some(pools);
                row.pool_count += 1;
            } else {
                row.pool_overflow += 1;
            }
        }
        Some(index)
    }

    fn abandon(&mut self) {
        if let Some(pending) = self.pending.take() {
            self.count(pending.source, |c| c.incomplete += 1);
            if let Some(previous) = pending.previous {
                self.payload_bytes -= previous.bytes;
                self.count(pending.source, |c| c.returning_incomplete += 1);
            }
        }
    }

    fn report(&self, reason: &str) {
        let c = &self.counts;
        eprintln!(
            "nvn.image_plan_journal closed reason={reason} lookups={} hits={} misses_cold_definitions_mappings_null_race={:?} returning={} same_proof={} changed_proof={} stable_source_union_builds={} stable_other_abi_builds={} unstable_builds={} returning_unstable={} incomplete={} returning_incomplete={} journal_absent={} retained_evictions={} resident_entries={} bytes={} peak_bytes={} overflow={} oversized={} other_scope_evictions={} source_omitted={} exact_key=true exact_dependency_content=true postbuild_observation_not_admission=true",
            c.lookups,
            c.hits,
            c.misses,
            c.returning,
            c.same_proof,
            c.changed_proof,
            c.stable_source_union_builds,
            c.stable_other_abi_builds,
            c.unstable_builds,
            c.returning_unstable,
            c.incomplete,
            c.returning_incomplete,
            self.journal_absent,
            self.retained_evictions,
            self.entries.len(),
            self.base_bytes + self.payload_bytes,
            self.peak_bytes,
            self.overflow,
            self.oversized,
            self.other_scope_evictions,
            self.source_omitted,
        );
        for row in &self.sources {
            use std::fmt::Write;
            let mut source = String::with_capacity(64);
            for byte in row.identity {
                let _ = write!(source, "{byte:02x}");
            }
            let c = &row.counts;
            eprintln!(
                "nvn.image_plan_journal source={source} lookups={} hits={} misses_cold_definitions_mappings_null_race={:?} returning={} same_proof={} changed_proof={} stable_source_union_builds={} stable_other_abi_builds={} unstable_builds={} returning_unstable={} incomplete={} returning_incomplete={} pool_pairs={} pool_pair_overflow_observations={}",
                c.lookups,
                c.hits,
                c.misses,
                c.returning,
                c.same_proof,
                c.changed_proof,
                c.stable_source_union_builds,
                c.stable_other_abi_builds,
                c.unstable_builds,
                c.returning_unstable,
                c.incomplete,
                c.returning_incomplete,
                row.pool_count,
                row.pool_overflow,
            );
            row.words.report(&source);
        }
    }
}
