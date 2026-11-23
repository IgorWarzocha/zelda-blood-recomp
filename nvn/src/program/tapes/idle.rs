//! Retired executable capacity. In-flight leases never enter this budget.
use super::{Template, WORK, exact, identity};
use crate::retirement::pressure::{Charge, TAPE_BYTES, TAPE_OWNERS};
use ash::vk::Handle;
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Weak},
};

const MIB: u64 = 1 << 20;
const BASE: u64 = 256 * MIB;
const STEP: u64 = 128 * MIB;
const GROWTH_SAMPLES: u8 = 3;

// A prior physical replay is an admission priority, never a validity proof.
// Preserve a probationary window for changed and first-seen fixed states.
pub(super) type Recency = (bool, u64, u64, u64);
const FIRST_PROTECTED: Recency = (true, 0, 0, 0);

pub(super) struct Idle {
    pub(super) rows: HashMap<u64, Vec<Template>>,
    pub(super) exact: HashMap<exact::Key, Recency>,
    pub(super) clock: u64,
    pub(super) active: HashMap<u64, Vec<Weak<identity::Identity>>>,
    pub(super) live: u64,
    pub(super) largest: u64,
    recency: BTreeSet<Recency>,
    limit: u64,
    pub(super) bytes: u64,
    pub(super) must_reclaim: Option<Arc<Charge>>,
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

impl Default for Idle {
    fn default() -> Self {
        Self {
            rows: HashMap::new(),
            exact: HashMap::new(),
            clock: 0,
            active: HashMap::new(),
            live: 0,
            largest: 0,
            recency: BTreeSet::new(),
            limit: BASE,
            bytes: 0,
            must_reclaim: None,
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
    pub(super) fn give(&mut self, template: Template) -> Vec<Template> {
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
        if let Some(pending) = self.must_reclaim.as_ref().filter(|charge| charge.live()) {
            let added = template.private_bytes()
                + template
                    .identity
                    .charges
                    .iter()
                    .filter(|(owner, _)| !self.shared.contains_key(owner))
                    .map(|(_, bytes)| bytes)
                    .sum::<u64>();
            // A return may use remaining credit, but cannot transfer another
            // eviction burst to its caller while the worker owns this cohort.
            if self.bytes + added > self.limit.min(TAPE_BYTES - pending.bytes)
                || self.recency.len() >= TAPE_OWNERS - pending.owners
            {
                self.unretained += 1;
                return vec![template];
            }
        }
        self.returned += 1;
        self.add_charge(&template);
        let recency = template.recency();
        self.recency.insert(recency);
        if let Some(exact) = &template.exact {
            self.exact.insert(exact.key.clone(), recency);
        }
        self.rows.entry(template.hash).or_default().push(template);
        self.trim()
    }

    pub(super) fn refresh(&mut self, sample: Option<[u64; 2]>) -> Vec<Template> {
        let old = self.limit;
        self.limit = match sample {
            None => {
                self.growth_samples = 0;
                BASE
            }
            Some([used, budget]) => {
                // Keep room for new batches and image residency while
                // granting a bounded part of the measured spare heap.
                let reserve = (budget / 12).max(768 * MIB);
                let spare = budget.saturating_sub(used);
                if spare < reserve {
                    self.growth_samples = 0;
                    self.limit.saturating_sub((reserve - spare).max(STEP))
                } else {
                    let target = if !self.recency.is_empty() && self.bytes >= self.limit * 7 / 8 {
                        TAPE_BYTES
                    } else {
                        BASE
                    };
                    if self.limit < target && spare - reserve >= STEP * 2 {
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
                    "previous={old} capacity={} idle={} protected_private={} entries={} trimmed={} heap_used={used} heap_budget={budget}",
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
        self.limit = 0;
        self.growth_samples = 0;
        self.trim()
    }

    fn trim(&mut self) -> Vec<Template> {
        // Logical revocation cannot return physical admission credit.
        let pending = self.must_reclaim.as_ref().filter(|c| c.live());
        let cap = self.limit.min(TAPE_BYTES - pending.map_or(0, |c| c.bytes));
        let count = TAPE_OWNERS - pending.map_or(0, |c| c.owners);
        let mut discarded = Vec::new();
        while self.bytes > cap || self.recency.len() > count {
            let protected = self.protected_bytes > cap * 3 / 4;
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

    pub(super) fn remove(&mut self, template: &Template) {
        self.remove_charge(template);
        let recency = template.recency();
        self.recency.remove(&recency);
        if let Some(exact) = &template.exact
            && self.exact.get(&exact.key) == Some(&recency)
        {
            self.exact.remove(&exact.key);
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
