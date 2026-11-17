//! Call-local mapping geometry; every source and ownership observation stays fresh.
use super::*;
use crate::native::virtual_pool::Span;

pub(in crate::native) struct InputGeometry {
    address: u64,
    size: u64,
    generation: u64,
    spans: Vec<Span>,
}

impl InputGeometry {
    pub(in crate::native) fn spans(&self) -> &[Span] {
        &self.spans
    }
}

impl Runtime {
    /// The optional caller's checked logical start and complete physical span
    /// belong to this exact range. Only unchanged mapping reuses that structure.
    pub(in crate::native) fn input_geometry(
        &self,
        address: u64,
        size: u64,
        prepared: Option<(u64, Span)>,
    ) -> Result<InputGeometry, Error> {
        let catalog = self.pool_catalog()?;
        let current = prepared.filter(|(generation, span)| {
            *generation == catalog.mapping_generation() && span.size == size
        });
        let spans = match current {
            Some((_, span)) => vec![span],
            None => catalog.spans(address, size).map_err(|error| {
                error.context(format!("resolve GPU range {address:#x}+{size:#x}"))
            })?,
        };
        let geometry = InputGeometry {
            address,
            size,
            generation: catalog.mapping_generation(),
            spans,
        };
        drop(catalog);
        if prepared.is_some() {
            observe_prepared(current.is_some());
        }
        Ok(geometry)
    }

    pub(in crate::native) fn captured_input_parts_mapped(
        &self,
        geometry: &InputGeometry,
    ) -> Result<Vec<CapturedInputPart>, Error> {
        // A remap retains ordinary fresh resolution and its typed failures.
        // No catalogue guard crosses the following visibility observation.
        if self.pool_catalog()?.mapping_generation() != geometry.generation {
            return self.captured_input_parts(geometry.address, geometry.size);
        }
        self.captured_input_parts_in_spans(&geometry.spans)
            .map(|value| value.0)
    }
}

fn observe_prepared(reused: bool) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static REQUESTS: AtomicU64 = AtomicU64::new(0);
    static REUSED: AtomicU64 = AtomicU64::new(0);
    REUSED.fetch_add(u64::from(reused), Relaxed);
    let requests = REQUESTS.fetch_add(1, Relaxed) + 1;
    if requests.is_power_of_two() {
        eprintln!(
            "nvn: prepared input geometry requests={requests} reused={}; same-generation checked logical start and complete physical span; fresh source, ownership and CPU input selection retained",
            REUSED.load(Relaxed),
        );
    }
}
