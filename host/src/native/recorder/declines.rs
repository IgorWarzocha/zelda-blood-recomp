//! Plain receiving-callback counters. Formatting stays on the host FP path.
use crate::graphics::native_backend::recorder_service::Decline;

#[derive(Default)]
pub(super) struct Declines {
    contended: u64,
    no_current: u64,
    different_current: u64,
    revoked: u64,
    closed: u64,
    capacity: u64,
    arguments: u64,
    segment: u64,
}

impl Declines {
    pub(super) fn note(&mut self, why: Decline) {
        let count = match why {
            Decline::Contended => &mut self.contended,
            Decline::NoCurrent => &mut self.no_current,
            Decline::DifferentCurrent => &mut self.different_current,
            Decline::Retired => &mut self.revoked,
            Decline::Closed => &mut self.closed,
            Decline::Capacity => &mut self.capacity,
            Decline::Arguments => &mut self.arguments,
            Decline::SegmentFull => &mut self.segment,
        };
        *count = count.saturating_add(1);
    }
}

impl std::fmt::Display for Declines {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Keep the original aggregate fields for comparable capture deltas.
        // Each hot decline increments only its specific plain counter.
        let retired = self
            .no_current
            .saturating_add(self.different_current)
            .saturating_add(self.revoked)
            .saturating_add(self.closed);
        write!(
            f,
            "contended={} retired={retired} capacity={} arguments={} segment_full={} no_current={} different_current={} revoked={} closed={}",
            self.contended,
            self.capacity,
            self.arguments,
            self.segment,
            self.no_current,
            self.different_current,
            self.revoked,
            self.closed,
        )
    }
}
