//! Preparation hypotheses, checked products, admission and installation differ.
use super::*;

#[derive(Default)]
pub(super) struct Counts {
    pub attempted: usize,
    pub products_checked: usize,
    pub checked_unsubmitted: usize,
    pub already_installed: usize,
    pub duplicate_keys: usize,
    pub submitted: usize,
    pub admission_observed: usize,
    pub installed: usize,
    pub unavailable: usize,
    pub cancelled_uninstalled: usize,
    pub stop: &'static str,
}

impl Counts {
    pub fn report(&self, label: &str, total: usize, limit: usize, started: Instant) {
        eprintln!(
            "nvn: {label} preparation selected={total} attempted={} checked_products={} checked_unsubmitted={} already_installed={} duplicate_keys={} submitted={} admission_observed={} owner_installed={} unavailable={} cancelled_uninstalled={} unattempted={} stop={} submission_limit={limit} budget_ms={} elapsed_ms={} outstanding_limit=1; ordinary owner installation alone publishes readiness, every admitted or raced native call joined",
            self.attempted,
            self.products_checked,
            self.checked_unsubmitted,
            self.already_installed,
            self.duplicate_keys,
            self.submitted,
            self.admission_observed,
            self.installed,
            self.unavailable,
            self.cancelled_uninstalled,
            total - self.attempted,
            self.stop,
            BUDGET.as_millis(),
            started.elapsed().as_millis(),
        );
    }
}
