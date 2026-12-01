//! Retired executable capacity. In-flight leases never enter this budget.
use super::{Stream, Template, WORK, identity};
use crate::{
    retirement::pressure::{Charge, TAPE_BYTES},
    timestamp::Engine,
};
use ash::vk::Handle;
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    sync::{Arc, Weak},
};

const ADMISSION_HISTORY: usize = 2048;

const MIB: u64 = 1 << 20;
const BASE: u64 = 192 * MIB;
const STEP: u64 = 64 * MIB;
const GROWTH_SAMPLES: u8 = 2;
const HOST_RESERVE: u64 = 4 << 30;

// A prior physical replay is an admission priority, never a validity proof.
// Preserve a probationary window for changed and first-seen fixed states.
pub(super) type Recency = (bool, u64, u64, u64);
const FIRST_PROTECTED: Recency = (true, 0, 0, 0);

// Equal sealed source occurrences with no live replacements lend the
// already-recorded tape and operands. The idle index retains no Source.
pub(super) type SourceKey = Arc<[u64]>;

pub(super) fn exact_key<'a>(streams: impl Iterator<Item = Stream<'a>>) -> Option<Vec<u64>> {
    streams
        .map(|stream| {
            (stream.bridges.is_empty()
                && stream.launches.is_empty()
                && stream.gate.is_none()
                && stream.report_cuts.is_empty())
            .then_some(stream.source.identity)
        })
        .collect()
}

pub(super) struct Idle {
    pub(super) rows: HashMap<u64, Vec<Template>>,
    pub(super) exact: HashMap<SourceKey, Recency>,
    pub(super) clock: u64,
    // Only borrowed/recorded templates. Idle identities already have rows.
    pub(super) in_flight: HashMap<u64, Vec<Weak<identity::Identity>>>,
    // 2-hit structural hash admission filter: prevents one-shot frustum-culled
    // draw islands from allocating a VkCommandPool and recording cold tapes.
    seen_hashes: HashSet<u64>,
    seen_order: VecDeque<u64>,
    pub(super) live: u64,
    pub(super) largest: u64,
    recency: BTreeSet<Recency>,
    limit: u64,
    pub(super) bytes: u64,
    reclaiming: Option<(Arc<Charge>, ReclaimBytes)>,
    growth_samples: u8,
    protected_bytes: u64,
    shared: HashMap<usize, (usize, u64)>,
    fixed_bytes: u64,
    returned: u64,
    evicted: u64,
    unretained: u64,
    expired: u64,
    physical_returns: u64,
    expired_classes: [u64; 5],
}

#[derive(Default)]
pub(super) struct ReclaimBytes {
    private: u64,
    shared: HashMap<usize, u64>,
    // Shared charges do not disappear if their last idle member is lent
    // while a physically retiring cohort still uses them.
    exclusive: u64,
}

impl ReclaimBytes {
    pub(super) fn marginal(&self) -> u64 {
        self.private + self.exclusive
    }
}

impl Default for Idle {
    fn default() -> Self {
        Self {
            rows: HashMap::new(),
            exact: HashMap::new(),
            clock: 0,
            in_flight: HashMap::new(),
            seen_hashes: HashSet::new(),
            seen_order: VecDeque::new(),
            live: 0,
            largest: 0,
            recency: BTreeSet::new(),
            limit: BASE,
            bytes: 0,
            reclaiming: None,
            growth_samples: 0,
            protected_bytes: 0,
            shared: HashMap::new(),
            fixed_bytes: 0,
            returned: 0,
            evicted: 0,
            unretained: 0,
            expired: 0,
            physical_returns: 0,
            expired_classes: [0; 5],
        }
    }
}

impl Idle {
    /// Returns `true` if this structural hash has already been observed before
    /// (admitting it for tape recording on its 2nd+ occurrence). On first sight
    /// it records the hash in a bounded FIFO and returns `false`.
    pub(super) fn admit_cold(&mut self, hash: u64) -> bool {
        if self.seen_hashes.contains(&hash) {
            return true;
        }
        if self.seen_order.len() >= ADMISSION_HISTORY
            && let Some(oldest) = self.seen_order.pop_front()
        {
            self.seen_hashes.remove(&oldest);
        }
        self.seen_hashes.insert(hash);
        self.seen_order.push_back(hash);
        false
    }

    pub(super) fn take_exact(&mut self, key: &[u64], engine: &Arc<Engine>) -> Option<Template> {
        let (_, _, hash, command) = *self.exact.get(key)?;
        let rows = self.rows.get_mut(&hash)?;
        let at = rows.iter().position(|row| {
            row.command.buffer().as_raw() == command
                && row
                    ._engine
                    .as_ref()
                    .is_some_and(|old| Arc::ptr_eq(old, engine))
        })?;
        let tape = rows.swap_remove(at);
        if rows.is_empty() {
            self.rows.remove(&hash);
        }
        self.remove(&tape);
        self.lend(&tape);
        Some(tape)
    }

    pub(super) fn lend(&mut self, template: &Template) {
        self.in_flight
            .entry(template.hash)
            .or_default()
            .push(Arc::downgrade(&template.identity));
    }

    pub(super) fn end_loan(&mut self, template: &Template) {
        if let Some(rows) = self.in_flight.get_mut(&template.hash) {
            rows.retain(|row| row.as_ptr() != Arc::as_ptr(&template.identity));
            if rows.is_empty() {
                self.in_flight.remove(&template.hash);
            }
        }
    }

    pub(super) fn give(&mut self, template: Template) -> Vec<Template> {
        self.end_loan(&template);
        self.physical_returns += u64::from(template.physically_retired);
        let expired = template.identity.expired();
        if expired != 0 {
            self.note_expired(expired);
            return vec![template];
        }
        if template.total_bytes() > self.limit {
            self.unretained += 1;
            return vec![template];
        }
        if let Some((_, pending)) = self.reclaiming.as_ref().filter(|(charge, _)| charge.live()) {
            let mut idle = self.bytes + template.private_bytes();
            let mut combined = idle + pending.marginal();
            for &(owner, bytes) in &template.identity.charges {
                if !self.shared.contains_key(&owner) {
                    idle += bytes;
                    combined +=
                        bytes.saturating_sub(pending.shared.get(&owner).copied().unwrap_or(0));
                }
            }
            // A return may use remaining credit, but cannot transfer another
            // eviction burst to its caller while the worker owns this cohort.
            if idle > self.limit || combined > TAPE_BYTES {
                self.unretained += 1;
                return vec![template];
            }
        }
        self.returned += 1;
        self.add_charge(&template);
        let recency = template.recency();
        self.recency.insert(recency);
        if let Some(exact) = &template.exact {
            self.exact.insert(exact.clone(), recency);
        }
        self.rows.entry(template.hash).or_default().push(template);
        self.trim()
    }

    pub(super) fn refresh(&mut self, sample: Option<[u64; 2]>, host: Option<u64>) -> Vec<Template> {
        self.reclaiming = None;
        let old = self.limit;
        let host_shortage = host.map_or(0, |available| HOST_RESERVE.saturating_sub(available));
        self.limit = match sample {
            None => {
                self.growth_samples = 0;
                if host_shortage != 0 {
                    self.limit.min(BASE).saturating_sub(host_shortage.max(STEP))
                } else {
                    BASE
                }
            }
            Some([used, budget]) => {
                // Keep room for new batches and image residency without
                // thrashing hot tapes whenever VRAM sits ~1 GiB below budget.
                let reserve = 384 * MIB;
                let spare = budget.saturating_sub(used);
                let shortage = reserve.saturating_sub(spare).max(host_shortage);
                if shortage != 0 {
                    self.growth_samples = 0;
                    let reduced = self.limit.saturating_sub(shortage.min(STEP));
                    if host_shortage == 0 && spare >= 256 * MIB {
                        reduced.max(384 * MIB)
                    } else {
                        reduced
                    }
                } else {
                    let target = if !self.recency.is_empty() && self.bytes >= self.limit * 3 / 4 {
                        TAPE_BYTES
                    } else {
                        BASE
                    };
                    if self.limit < target
                        && spare - reserve >= STEP
                        && host.is_some_and(|available| available >= HOST_RESERVE + STEP)
                    {
                        self.growth_samples += 1;
                        if self.growth_samples == GROWTH_SAMPLES {
                            self.growth_samples = 0;
                            (self.limit + STEP).min(target)
                        } else {
                            self.limit
                        }
                    } else {
                        self.growth_samples = 0;
                        self.limit
                    }
                }
            }
        };
        let discarded = self.trim();
        if platform::frame_trace::event_enabled("nvn_tape_retention") {
            let [used, budget] = sample.unwrap_or_default();
            platform::frame_trace::event(
                "nvn_tape_retention",
                format_args!(
                    "previous={old} capacity={} idle={} protected_private={} entries={} trimmed={} heap_used={used} heap_budget={budget} host_available={host:?}",
                    self.limit,
                    self.bytes,
                    self.protected_bytes,
                    self.recency.len(),
                    discarded.len(),
                ),
            );
        }
        discarded
    }

    pub(super) fn evict_for_allocation(&mut self) -> Vec<Template> {
        self.reclaiming = None;
        self.limit = 0;
        self.growth_samples = 0;
        self.trim()
    }

    fn trim(&mut self) -> Vec<Template> {
        let mut discarded = Vec::new();
        while self.bytes > self.limit {
            let protected = self.protected_bytes > self.limit * 3 / 4;
            let &(_, _, hash, command) = if protected {
                self.recency.range(FIRST_PROTECTED..).next().unwrap()
            } else {
                self.recency.first().unwrap()
            };
            let rows = self.rows.get_mut(&hash).unwrap();
            let index = rows
                .iter()
                .position(|row| row.command.buffer().as_raw() == command)
                .unwrap();
            let tape = rows.swap_remove(index);
            if rows.is_empty() {
                self.rows.remove(&hash);
            }
            self.remove(&tape);
            self.evicted += 1;
            discarded.push(tape);
        }
        discarded
    }

    pub(super) fn reclaim_bytes(&self, discarded: &[Template]) -> ReclaimBytes {
        let mut charge = ReclaimBytes::default();
        for template in discarded {
            charge.private += template.private_bytes();
            for &(owner, bytes) in &template.identity.charges {
                if let std::collections::hash_map::Entry::Vacant(entry) = charge.shared.entry(owner)
                {
                    entry.insert(bytes);
                    if !self.shared.contains_key(&owner) {
                        charge.exclusive += bytes;
                    }
                }
            }
        }
        charge
    }

    pub(super) fn retain_reclaim(&mut self, worker: Arc<Charge>, bytes: ReclaimBytes) {
        self.reclaiming = Some((worker, bytes));
    }

    pub(super) fn remove(&mut self, template: &Template) {
        self.remove_charge(template);
        let recency = template.recency();
        self.recency.remove(&recency);
        if let Some(exact) = &template.exact
            && self.exact.get(exact) == Some(&recency)
        {
            self.exact.remove(exact);
        }
    }

    fn add_charge(&mut self, template: &Template) {
        let private = template.private_bytes();
        self.bytes += private;
        self.protected_bytes += if template.protected { private } else { 0 };
        for &(owner, bytes) in &template.identity.charges {
            let charge = self.shared.entry(owner).or_insert((0, bytes));
            if charge.0 == 0 {
                self.bytes += bytes;
                self.fixed_bytes += bytes;
                if let Some((_, pending)) = &mut self.reclaiming
                    && let Some(&amount) = pending.shared.get(&owner)
                {
                    pending.exclusive -= amount;
                }
            }
            charge.0 += 1;
        }
    }

    fn remove_charge(&mut self, template: &Template) {
        let private = template.private_bytes();
        self.bytes -= private;
        self.protected_bytes -= if template.protected { private } else { 0 };
        for &(owner, _) in &template.identity.charges {
            let charge = self.shared.get_mut(&owner).unwrap();
            charge.0 -= 1;
            if charge.0 == 0 {
                self.bytes -= charge.1;
                self.fixed_bytes -= charge.1;
                self.shared.remove(&owner);
                if let Some((_, pending)) = &mut self.reclaiming
                    && let Some(&amount) = pending.shared.get(&owner)
                {
                    pending.exclusive += amount;
                }
            }
        }
    }

    pub(super) fn report(&mut self, work: &mut [u64; WORK]) {
        work[26] = std::mem::take(&mut self.evicted);
        work[27] = std::mem::take(&mut self.returned);
        work[28] = std::mem::take(&mut self.unretained);
        work[29] = self.bytes;
        work[30] = self.largest;
        work[31] = self.live;
        work[32] = std::mem::take(&mut self.expired);
        work[33] = std::mem::take(&mut self.physical_returns);
        work[34..39].copy_from_slice(&std::mem::take(&mut self.expired_classes));
        work[39] = self.fixed_bytes;
    }

    pub(super) fn note_expired(&mut self, classes: u8) {
        self.expired += 1;
        for (bit, count) in self.expired_classes.iter_mut().enumerate() {
            *count += u64::from(classes & (1 << bit) != 0);
        }
    }
}

impl Template {
    fn recency(&self) -> Recency {
        (
            self.protected,
            self.last_use,
            self.hash,
            self.command.buffer().as_raw(),
        )
    }
}
