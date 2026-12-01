//! Resolve declared buffer-owner windows into physical uses for coherency,
//! image aliasing, and buffer hazards. Global shader VA translation lives in
//! the device's persistent 2-level GPU page table.
use super::*;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Mutex;

#[derive(Default)]
struct FastHash(u64);

impl Hasher for FastHash {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let v = u64::from_ne_bytes(chunk.try_into().unwrap());
            self.0 = (self.0 ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        for &b in chunks.remainder() {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.write_u64(u64::from(i));
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHash>>;

#[derive(Default)]
pub(super) struct Windows {
    current: Option<Arc<Resolved>>,
    proof: MappingProof,
    rows: Rows,
    ranges: FastMap<Range, Admission>,
}

struct Admission {
    proof: MappingProof,
    mapped: mappings::WindowMapping,
}

pub(super) struct Resolved {
    input: Arc<[roots::Window]>,
    pub uses: nvn::PhysicalInputs,
    pub holes: Vec<nvn::MapVacancy>,
}

const SMALL_DEDUP_CAP: usize = 32;
const MAX_CACHED_ROWS: usize = 64;

enum RangeDedup {
    Disjoint,
    Small {
        entries: [(Range, usize); SMALL_DEDUP_CAP],
        len: usize,
    },
    Map(FastMap<Range, usize>),
}

impl RangeDedup {
    fn new(disjoint: bool, hint: usize) -> Self {
        if disjoint {
            Self::Disjoint
        } else if hint <= SMALL_DEDUP_CAP {
            Self::Small {
                entries: [(Range { address: 0, size: 0 }, 0); SMALL_DEDUP_CAP],
                len: 0,
            }
        } else {
            Self::Map(FastMap::with_capacity_and_hasher(hint, Default::default()))
        }
    }

    #[inline]
    fn record(
        &mut self,
        range: Range,
        slice: PhysicalSlice,
        write: bool,
        uses: &mut Vec<PhysicalUse>,
        piece_uses: &mut usize,
    ) {
        match self {
            Self::Disjoint => {
                *piece_uses += 1;
                uses.push(PhysicalUse {
                    range: slice,
                    write,
                    read_role: nvn::PhysicalReadRole::Storage,
                });
            }
            Self::Small { entries, len } => {
                for &(existing, index) in &entries[..*len] {
                    if existing == range {
                        uses[index].write |= write;
                        return;
                    }
                }
                let index = uses.len();
                *piece_uses += 1;
                uses.push(PhysicalUse {
                    range: slice,
                    write,
                    read_role: nvn::PhysicalReadRole::Storage,
                });
                if *len < SMALL_DEDUP_CAP {
                    entries[*len] = (range, index);
                    *len += 1;
                } else {
                    let mut map =
                        FastMap::with_capacity_and_hasher(SMALL_DEDUP_CAP * 2, Default::default());
                    for &(existing, idx) in &entries[..*len] {
                        map.insert(existing, idx);
                    }
                    map.insert(range, index);
                    *self = Self::Map(map);
                }
            }
            Self::Map(map) => {
                let index = *map.entry(range).or_insert_with(|| {
                    let index = uses.len();
                    *piece_uses += 1;
                    uses.push(PhysicalUse {
                        range: slice,
                        write,
                        read_role: nvn::PhysicalReadRole::Storage,
                    });
                    index
                });
                uses[index].write |= write;
            }
        }
    }
}

impl Windows {
    fn empty() -> Arc<Resolved> {
        static EMPTY: std::sync::OnceLock<Arc<Resolved>> = std::sync::OnceLock::new();
        EMPTY
            .get_or_init(|| {
                Arc::new(Resolved {
                    input: Arc::default(),
                    uses: nvn::PhysicalInputs::default(),
                    holes: Vec::new(),
                })
            })
            .clone()
    }

    pub fn bind(
        &mut self,
        input: &Arc<[roots::Window]>,
        shared: &SharedWindows,
        device: &Device,
    ) -> Result<Arc<Resolved>, BootFault> {
        if input.is_empty() {
            return Ok(Self::empty());
        }
        let mut work = Work::new(device);
        if let Some(current) = &self.current
            && (Arc::ptr_eq(&current.input, input) || current.input.as_ref() == input.as_ref())
            && self
                .proof
                .current(device, current.uses.iter(), &[], &current.holes)
        {
            work.product_lends = 1;
            return Ok(current.clone());
        }
        self.current = None;
        // Cold stage sites share one product per exact window definition.
        let key = SharedWindows::key(input);
        if let Some((current, proof)) = shared.lend(key, input, device) {
            work.product_lends = 1;
            self.proof = proof.clone();
            self.current = Some(current.clone());
            return Ok(current);
        }
        let proof = MappingProof::capture(device);
        let mut prior = std::mem::take(&mut self.ranges);
        let mut ranges = FastMap::<Range, Admission>::default();
        let mut rows = std::mem::take(&mut self.rows);
        rows.begin();
        let disjoint = input.windows(2).all(|pair| {
            let first = pair[0].range;
            first
                .address
                .checked_add(first.size)
                .is_some_and(|end| end <= pair[1].range.address)
        });
        let mut uses = Vec::<PhysicalUse>::with_capacity(input.len());
        let mut holes = Vec::new();
        let mut dedup = RangeDedup::new(disjoint, input.len());
        for window in input.iter() {
            let piece_uses = &mut work.piece_uses;
            let write = window.access & n::ACCESS_WRITE != 0;
            if let Some(slice) = rows.bind(device, window.range) {
                work.row_loans += 1;
                dedup.record(window.range, slice, write, &mut uses, piece_uses);
                continue;
            }
            use std::collections::hash_map::Entry;
            let mapping = match ranges.entry(window.range) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let admission = if let Some(old) = prior.remove(&window.range)
                        && old.proof.current_with(device, &old.mapped.holes, || {
                            old.mapped.mappings_current()
                        }) {
                        work.exact_lends += 1;
                        old
                    } else {
                        work.coverage_queries += 1;
                        Admission {
                            proof: MappingProof::capture(device),
                            mapped: mappings::WindowMapping::resolve(device, window.range)?,
                        }
                    };
                    let mapped = match admission.mapped.into_span(device) {
                        Ok((row, slice)) => {
                            rows.admit(row);
                            work.row_admissions += 1;
                            dedup.record(window.range, slice, write, &mut uses, piece_uses);
                            continue;
                        }
                        Err(mapped) => mapped,
                    };
                    holes.extend_from_slice(&mapped.holes);
                    entry.insert(Admission {
                        proof: admission.proof,
                        mapped,
                    })
                }
            };
            for span in mapping
                .mapped
                .binding_spans()
                .iter()
                .filter(|span| span.current(device))
            {
                rows.admit(span.clone());
                work.row_admissions += 1;
            }
            for (range, slice) in mapping.mapped.pieces() {
                dedup.record(range, slice.clone(), write, &mut uses, piece_uses);
            }
        }
        self.proof = proof.clone();
        let current = Arc::new(Resolved {
            input: input.clone(),
            uses: uses.into(),
            holes,
        });
        work.product_builds = 1;
        shared.publish(key, &current, proof, device);
        self.current = Some(current.clone());
        self.rows = rows.finish(device);
        self.ranges = ranges;
        Ok(current)
    }
}

/// Resolved window products shared by every stage site, keyed by the exact
/// declared window definition. A lend still requires the product's own
/// mapping proof at the consumer's cut; revoked or vacancy-filled products
/// are dropped at that observer. Shards follow mapping removals so dead
/// mapping owners are released without waiting for capacity eviction.
const SHARED_SHARDS: usize = 32;
const SHARED_SHARD_ENTRIES: usize = 192;

pub(in crate::graphics::guest_shaders::resident) struct SharedWindows {
    shards: [Mutex<Shard>; SHARED_SHARDS],
}

#[derive(Default)]
struct Shard {
    entries: FastMap<u64, SharedProduct>,
    tick: u64,
    swept: u64,
}

struct SharedProduct {
    resolved: Arc<Resolved>,
    proof: MappingProof,
    last_used: u64,
}

impl Default for SharedWindows {
    fn default() -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::default()),
        }
    }
}

impl SharedWindows {
    fn key(input: &[roots::Window]) -> u64 {
        let mut hash = FastHash::default();
        hash.write_u64(input.len() as u64);
        for window in input {
            hash.write_u64(window.range.address);
            hash.write_u64(window.range.size);
            hash.write_u32(window.access);
        }
        hash.finish()
    }

    fn shard(&self, key: u64) -> std::sync::MutexGuard<'_, Shard> {
        let index = (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 59) as usize % SHARED_SHARDS;
        self.shards[index]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lend(
        &self,
        key: u64,
        input: &Arc<[roots::Window]>,
        device: &Device,
    ) -> Option<(Arc<Resolved>, MappingProof)> {
        let mut guard = self.shard(key);
        let shard = &mut *guard;
        shard.tick += 1;
        let tick = shard.tick;
        let std::collections::hash_map::Entry::Occupied(mut slot) = shard.entries.entry(key) else {
            return None;
        };
        let product = slot.get_mut();
        let resolved = &product.resolved;
        if !(Arc::ptr_eq(&resolved.input, input) || resolved.input.as_ref() == input.as_ref()) {
            return None;
        }
        // A consumer admitted before this product's cut cannot use it, but
        // that says nothing about the product. Keep it for later consumers.
        if !product.proof.admitted_by(device) {
            return None;
        }
        if resolved
            .uses
            .iter()
            .next()
            .is_none_or(|usage| device.owns_physical(&usage.range))
            && product
                .proof
                .current(device, resolved.uses.iter(), &[], &resolved.holes)
        {
            product.last_used = tick;
            return Some((resolved.clone(), product.proof.clone()));
        }
        slot.remove();
        None
    }

    fn publish(&self, key: u64, resolved: &Arc<Resolved>, proof: MappingProof, device: &Device) {
        let mut guard = self.shard(key);
        let shard = &mut *guard;
        shard.tick += 1;
        let revision = device.mapping_revision();
        if shard.swept != revision {
            shard.entries.retain(|_, product| {
                product
                    .resolved
                    .uses
                    .iter()
                    .all(|usage| usage.range.mappings_current())
                    && product.resolved.holes.iter().all(nvn::MapVacancy::current)
            });
            shard.swept = revision;
        }
        if shard.entries.len() >= SHARED_SHARD_ENTRIES && !shard.entries.contains_key(&key) {
            let mut ticks: Vec<u64> = shard.entries.values().map(|p| p.last_used).collect();
            let (_, threshold, _) = ticks.select_nth_unstable(SHARED_SHARD_ENTRIES / 4);
            let threshold = *threshold;
            shard.entries.retain(|_, product| product.last_used > threshold);
        }
        shard.entries.insert(
            key,
            SharedProduct {
                resolved: resolved.clone(),
                proof,
                last_used: shard.tick,
            },
        );
    }
}

/// Bounded valid-`BindingSpan` cache (cap `MAX_CACHED_ROWS`), evicting revoked
/// spans first and oldest spans only when over capacity.
#[derive(Default)]
struct Rows {
    entries: Vec<Row>,
    tick: u64,
}
struct Row {
    binding: nvn::BindingSpan,
    last_used: u64,
    furthest: usize,
}

impl Rows {
    fn begin(&mut self) {
        self.tick = self.tick.wrapping_add(1);
    }

    fn bind(&mut self, device: &Device, range: Range) -> Option<PhysicalSlice> {
        let requested_end = range.address.checked_add(range.size)?;
        if range.size == 0 {
            return None;
        }
        loop {
            let end = self
                .entries
                .partition_point(|row| row.binding.start() <= range.address);
            let index = self.entries.get(end.checked_sub(1)?)?.furthest;
            let row = &mut self.entries[index];
            if row.binding.end() < requested_end {
                return None;
            }
            if let Some(slice) = row.binding.bind(device, range.address, range.size) {
                row.last_used = self.tick;
                return Some(slice);
            }
            // Bounds already fit. This exact owner was revoked or absent at
            // the consumer's cut. Reopen it without walking unrelated spans.
            self.entries.remove(index);
            self.repair(index);
        }
    }

    fn admit(&mut self, binding: nvn::BindingSpan) {
        let start = binding.start();
        let row = Row {
            binding,
            last_used: self.tick,
            furthest: 0,
        };
        let index = match self
            .entries
            .binary_search_by_key(&start, |row| row.binding.start())
        {
            Ok(index) => {
                self.entries[index] = row;
                index
            }
            Err(index) => {
                self.entries.insert(index, row);
                index
            }
        };
        self.repair(index);
    }

    // Overlapping affine runs can start inside a longer original run. Keep
    // the longest eligible end directly, without scanning earlier candidates.
    fn repair(&mut self, start: usize) {
        let mut furthest = if start == 0 {
            0
        } else {
            self.entries[start - 1].furthest
        };
        for index in start..self.entries.len() {
            if self.entries[index].binding.end() > self.entries[furthest].binding.end() {
                furthest = index;
            }
            self.entries[index].furthest = furthest;
        }
    }

    fn finish(mut self, device: &Device) -> Self {
        if self.entries.len() > MAX_CACHED_ROWS {
            self.entries.retain(|row| row.binding.current(device));
            while self.entries.len() > MAX_CACHED_ROWS {
                let oldest = self
                    .entries
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, row)| row.last_used)
                    .map(|(i, _)| i)
                    .unwrap();
                self.entries.remove(oldest);
            }
            self.repair(0);
        }
        self
    }
}

/// Accumulate actual work with this metadata worker's preparation counters.
struct Work<'a> {
    device: &'a Device,
    product_lends: usize,
    product_builds: usize,
    row_loans: usize,
    coverage_queries: usize,
    exact_lends: usize,
    row_admissions: usize,
    piece_uses: usize,
}
impl<'a> Work<'a> {
    fn new(device: &'a Device) -> Self {
        Self {
            device,
            product_lends: 0,
            product_builds: 0,
            row_loans: 0,
            coverage_queries: 0,
            exact_lends: 0,
            row_admissions: 0,
            piece_uses: 0,
        }
    }
}
impl Drop for Work<'_> {
    fn drop(&mut self) {
        self.device.window_work([
            self.product_lends,
            self.product_builds,
            self.row_loans,
            self.coverage_queries,
            self.exact_lends,
            self.row_admissions,
            self.piece_uses,
            0,
        ]);
    }
}
