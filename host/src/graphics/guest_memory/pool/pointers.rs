//! Revoke pointer-selection receipts only where the buffer directory changed.
//! Query points also witness absence. Weak watchers retain no recipe or pool.
use super::*;
use std::{
    ops::Range,
    sync::{Mutex, Weak},
};

const MAX_POINTS: usize = 65_536;
const MAX_WATCHERS: usize = 262_144;
static QUERIES: AtomicU64 = AtomicU64::new(0);
static CHANGES: AtomicU64 = AtomicU64::new(0);
static REVOKED: AtomicU64 = AtomicU64::new(0);
static UNRELATED: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct Observers(Mutex<Points>);

#[derive(Default)]
struct Points {
    at: BTreeMap<u64, Vec<Weak<AtomicBool>>>,
    watchers: usize,
    visits: usize,
}

impl Points {
    fn prune(&mut self) {
        let mut live = 0;
        self.at.retain(|_, values| {
            values.retain(|value| {
                value
                    .upgrade()
                    .is_some_and(|value| value.load(Ordering::Acquire))
            });
            live += values.len();
            !values.is_empty()
        });
        self.watchers = live;
        self.visits = 0;
    }
}

impl Observers {
    pub(in crate::graphics::guest_memory) fn observe(&self, at: u64, proof: &Arc<AtomicBool>) {
        QUERIES.fetch_add(1, Ordering::Relaxed);
        if !proof.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut points) = self.0.lock() else {
            proof.store(false, Ordering::Release);
            return;
        };
        points.visits += 1;
        if points.visits >= points.at.len().max(4096) {
            points.prune();
        }
        let weak = Arc::downgrade(proof);
        if points
            .at
            .get(&at)
            .is_some_and(|values| values.iter().any(|value| Weak::ptr_eq(value, &weak)))
        {
            return;
        }
        if points.watchers >= MAX_WATCHERS
            || (points.at.len() >= MAX_POINTS && !points.at.contains_key(&at))
        {
            points.prune();
            if points.watchers >= MAX_WATCHERS
                || (points.at.len() >= MAX_POINTS && !points.at.contains_key(&at))
            {
                // Refuse reuse, never accept an incomplete witness.
                proof.store(false, Ordering::Release);
                REFUSED.fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
        points.at.entry(at).or_default().push(weak);
        points.watchers += 1;
    }

    pub(super) fn invalidate(&self, range: Range<u64>) -> Result<(), BootFault> {
        let mut points = self.0.lock().map_err(fault)?;
        let observed = points.watchers != 0;
        let mut revoked = 0;
        let mut removed = 0;
        for (_, values) in points.at.extract_if(range, |_, _| true) {
            removed += values.len();
            for value in values {
                if let Some(value) = value.upgrade() {
                    revoked += u64::from(value.swap(false, Ordering::AcqRel));
                }
            }
        }
        points.watchers -= removed;
        REVOKED.fetch_add(revoked, Ordering::Relaxed);
        UNRELATED.fetch_add(u64::from(observed && removed == 0), Ordering::Relaxed);
        let changes = CHANGES.fetch_add(1, Ordering::Relaxed) + 1;
        if changes % 1024 == 0 || changes.is_power_of_two() {
            platform::frame_trace::event(
                "nvn_pointer_witness",
                format_args!(
                    "queries={} buffer_changes={changes} revoked_witnesses={} range_misses={} refused={} pool_points={} pool_watchers={}",
                    QUERIES.load(Ordering::Relaxed),
                    REVOKED.load(Ordering::Relaxed),
                    UNRELATED.load(Ordering::Relaxed),
                    REFUSED.load(Ordering::Relaxed),
                    points.at.len(),
                    points.watchers,
                ),
            );
            if changes.is_power_of_two() {
                eprintln!(
                    "nvn: exact pointer witnesses buffer_changes={changes} revoked={} range_misses={} refused={}; CPU stamps and exact pool retirement unchanged",
                    REVOKED.load(Ordering::Relaxed),
                    UNRELATED.load(Ordering::Relaxed),
                    REFUSED.load(Ordering::Relaxed),
                );
            }
        }
        Ok(())
    }
}
