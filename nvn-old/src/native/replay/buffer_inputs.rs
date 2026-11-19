//! Demand-linked buffer sources. Never inspect a future command to decide
//! whether the current range has a producer. Only empty dependencies are
//! retained; the selected physical consumer still owns its bytes and hazards.
use super::{Error, Executor, Range};
use crate::native::DeviceSession;
use crate::native::{
    asynchronous::Declarations,
    fast_map::FastMap,
    source_receipt::{Owner, Receipt},
    virtual_pool::Span,
};
use std::collections::VecDeque;

const LINKS: usize = 8192;
const TILE: u64 = 65536;

#[derive(Default)]
pub(super) struct Inputs {
    clean: FastMap<Span, Owner>,
    order: VecDeque<Span>,
    geometry: FastMap<(u64, u64), Span>,
    mapping: Option<(u64, Receipt)>,
    uses: u64,
    warm: u64,
    linked: u64,
    exact: u64,
}

/// The enclosing tile is only a no-producer query. No byte in its padding
/// is read, declared resident or added to a CPU or GPU publication.
fn tile(s: Span) -> Span {
    let lo = s.offset & !(TILE - 1);
    let hi = lo.saturating_add(TILE).min(s.storage_size);
    if s.size == 0 || s.offset.checked_add(s.size).is_none_or(|end| end > hi) {
        return s;
    }
    let address = match s.cpu_address {
        Some(at) => match at
            .checked_sub(s.offset - lo)
            .filter(|base| base.checked_add(hi - lo).is_some())
        {
            Some(base) => Some(base),
            None => return s,
        },
        None => None,
    };
    Span {
        offset: lo,
        size: hi - lo,
        cpu_address: address,
        ..s
    }
}

impl Inputs {
    fn keep(&mut self, span: Span, link: Owner) {
        if !self.clean.contains_key(&span) {
            if self.clean.len() == LINKS {
                self.clean
                    .remove(&self.order.pop_front().expect("live input links"));
            }
            self.order.push_back(span);
        }
        self.clean.insert(span, link);
    }

    fn ready(&self, span: Span) -> bool {
        self.clean.get(&span).is_some_and(|owner| owner.0.current())
    }

    fn observed(&mut self, warm: bool, linked: bool, exact: bool) {
        self.uses += 1;
        self.warm += u64::from(warm);
        self.linked += u64::from(linked);
        self.exact += u64::from(exact);
        if self.uses.is_power_of_two() {
            eprintln!(
                "nvn: buffer stream requests={} warm_no_producer={} newly_linked={} exact_fallback={} (no forward command scan)",
                self.uses, self.warm, self.linked, self.exact
            );
        }
    }

    pub(super) fn resolve(
        &mut self,
        runtime: &DeviceSession,
        range: Range,
        prepared: Option<(u64, Span)>,
        declarations: Option<&Declarations>,
        require_original: bool,
    ) -> Result<Option<(u64, Span)>, Error> {
        let key = (range.address, range.size);
        let selected = |generation, geometry: &FastMap<_, _>| {
            prepared
                .filter(|p| p.0 == generation)
                .map(|p| p.1)
                .or_else(|| geometry.get(&key).copied())
        };
        if let Some((generation, receipt)) = &self.mapping
            && !runtime.shared.virtual_pools.is_poisoned()
            && receipt.current()
        {
            if require_original && prepared.is_some_and(|p| p.0 != *generation) {
                return Ok(None);
            }
            if let Some(span) = selected(*generation, &self.geometry) {
                return Ok(Some((*generation, span)));
            }
        }
        let catalog = runtime.pool_catalog()?;
        let generation = catalog.mapping_generation();
        if self
            .mapping
            .as_ref()
            .is_none_or(|old| old.0 != generation || !old.1.current())
        {
            self.geometry.clear();
            self.mapping = Some((generation, catalog.mapping_receipt()));
        }
        if require_original && prepared.is_some_and(|p| p.0 != generation) {
            return Ok(None);
        }
        let span = match selected(generation, &self.geometry)
            .or_else(|| declarations?.span(generation, range))
        {
            Some(span) => span,
            None => Executor::resolve_source_span(&catalog, range)?,
        };
        // A supplied narrowed mapping is an operation witness, not an ordinary
        // lookup of this logical tuple (especially for an unsized original).
        if prepared.is_none() {
            if self.geometry.len() >= LINKS {
                self.geometry.clear();
            }
            self.geometry.insert(key, span);
        }
        Ok(Some((generation, span)))
    }
}

impl Executor {
    pub(super) fn linked_buffer_source(
        &mut self,
        runtime: &DeviceSession,
        span: Span,
    ) -> Result<bool, Error> {
        if !runtime.phase.recording()
            || self.command_cursor.is_none()
            || span.size == 0
            || self.memory.pools.get(&span.serial).is_none()
        {
            return Ok(false);
        }
        self.memory.pools.ensure_healthy(runtime)?;
        let broad = tile(span);
        if self.buffer_inputs.ready(broad) || (span != broad && self.buffer_inputs.ready(span)) {
            self.buffer_inputs.observed(true, false, false);
            return Ok(true);
        }
        for (i, key) in [broad, span].into_iter().enumerate() {
            if i == 1 && span == broad {
                break;
            }
            if self.memory.backings.has_overlap(&[key]) || self.memory.pools.has_distinct_alias(key)
            {
                continue;
            }
            let owner = Owner::default();
            if !runtime.link_buffer_publications(key, &owner.0)? {
                continue;
            }
            self.memory.backings.subscribe(key, &owner.0);
            self.memory.pools.subscribe_source(key, &owner.0);
            if owner.0.current() {
                self.buffer_inputs.keep(key, owner);
                self.buffer_inputs.observed(false, true, i == 1);
                return Ok(true);
            }
        }
        self.buffer_inputs.observed(false, false, false);
        Ok(false)
    }
}
