//! Bounded extra proof work shared by all large domains of one evaluator.
pub(super) const MAX_DOMAIN_POINTS: u64 = 1_048_576;
const POINT_VISITS: u64 = 16_777_216;
const TABLE_SLOTS: usize = 65_536;

/// Extended abstract-domain work, not shader execution or transferred bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScalarDomainWork {
    pub attempts: u64,
    pub completed: u64,
    pub budget_fallbacks: u64,
    pub unavailable: u64,
    pub points_started: u64,
    pub point_visits: u64,
    /// Additional scalar value slots allocated while extended work is active.
    pub table_slots: u64,
    pub max_domain_points: u64,
}

impl ScalarDomainWork {
    pub fn accumulate(&mut self, other: Self) {
        self.attempts = self.attempts.saturating_add(other.attempts);
        self.completed = self.completed.saturating_add(other.completed);
        self.budget_fallbacks = self.budget_fallbacks.saturating_add(other.budget_fallbacks);
        self.unavailable = self.unavailable.saturating_add(other.unavailable);
        self.points_started = self.points_started.saturating_add(other.points_started);
        self.point_visits = self.point_visits.saturating_add(other.point_visits);
        self.table_slots = self.table_slots.saturating_add(other.table_slots);
        self.max_domain_points = self.max_domain_points.max(other.max_domain_points);
    }
}

pub(super) struct Streaming {
    remaining_visits: u64,
    remaining_slots: usize,
    active: bool,
    exhausted: bool,
    work: ScalarDomainWork,
}

impl Default for Streaming {
    fn default() -> Self {
        Self {
            remaining_visits: POINT_VISITS,
            remaining_slots: TABLE_SLOTS,
            active: false,
            exhausted: false,
            work: ScalarDomainWork::default(),
        }
    }
}

impl Streaming {
    pub(super) fn begin(&mut self, points: u64) -> bool {
        // Variable envelopes are fully resolved before this attempt starts;
        // point execution cannot recursively start another domain attempt.
        debug_assert!(!self.active);
        self.work.attempts += 1;
        self.work.max_domain_points = self.work.max_domain_points.max(points);
        if self.remaining_visits == 0 {
            self.work.budget_fallbacks += 1;
            return false;
        }
        self.active = true;
        self.exhausted = false;
        true
    }

    pub(super) fn active(&self) -> bool {
        self.active
    }

    pub(super) fn exhausted(&self) -> bool {
        self.active && self.exhausted
    }

    pub(super) fn start_point(&mut self) {
        if self.active {
            self.work.points_started += 1;
        }
    }

    pub(super) fn visit(&mut self) -> bool {
        if !self.active {
            return true;
        }
        if self.remaining_visits == 0 {
            self.exhausted = true;
            return false;
        }
        self.remaining_visits -= 1;
        self.work.point_visits += 1;
        true
    }

    pub(super) fn reserve_table(&mut self, slots: usize) -> bool {
        if !self.active {
            return true;
        }
        if slots > self.remaining_slots {
            return false;
        }
        self.remaining_slots -= slots;
        self.work.table_slots += slots as u64;
        true
    }

    /// Return true only for exhaustion, which requires the interval fallback.
    pub(super) fn finish(&mut self, complete: bool) -> bool {
        debug_assert!(self.active);
        self.active = false;
        if self.exhausted {
            self.work.budget_fallbacks += 1;
        } else if complete {
            self.work.completed += 1;
        } else {
            self.work.unavailable += 1;
        }
        self.exhausted
    }

    pub(super) fn take_work(&mut self) -> ScalarDomainWork {
        // Work reports may be drained between terms; limits are never reset.
        std::mem::take(&mut self.work)
    }
}
