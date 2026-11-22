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
    registers: u64,
    graphics: u64,
    deferred: u64,
    missing_mask: u64,
    mask: u64,
    bindings: u64,
    table: u64,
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
            Decline::SharedRegisters => &mut self.registers,
            Decline::SharedGraphics => &mut self.graphics,
            Decline::DeferredBindings => &mut self.deferred,
            Decline::MissingMask => &mut self.missing_mask,
            Decline::SharedMask => &mut self.mask,
            Decline::SharedBindings => &mut self.bindings,
            Decline::SharedTable => &mut self.table,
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
        let shared = self
            .registers
            .saturating_add(self.graphics)
            .saturating_add(self.deferred)
            .saturating_add(self.missing_mask)
            .saturating_add(self.mask)
            .saturating_add(self.bindings)
            .saturating_add(self.table);
        write!(
            f,
            "contended={} retired={retired} capacity={} arguments={} shared={shared} no_current={} different_current={} revoked={} closed={} shared_registers={} shared_graphics={} deferred_bindings={} missing_mask={} shared_mask={} shared_bindings={} shared_table={}",
            self.contended,
            self.capacity,
            self.arguments,
            self.no_current,
            self.different_current,
            self.revoked,
            self.closed,
            self.registers,
            self.graphics,
            self.deferred,
            self.missing_mask,
            self.mask,
            self.bindings,
            self.table,
        )
    }
}
