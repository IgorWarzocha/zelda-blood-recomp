//! Call-local mapping geometry; every source and ownership observation stays fresh.
use super::*;
use crate::native::DeviceSession;
use crate::native::virtual_pool::{PoolInfo, ResolvedRange, Span};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(in crate::native) struct InputGeometry {
    address: u64,
    size: u64,
    generation: u64,
    spans: PhysicalSpans,
}

enum PhysicalSpans {
    One(Span),
    Split(Vec<Span>),
}

impl PhysicalSpans {
    fn resolve(range: ResolvedRange<'_>) -> Result<Self, Error> {
        match range.single_span() {
            Some(span) => Ok(Self::One(span)),
            None => range.spans().map(Self::Split),
        }
    }
}

impl InputGeometry {
    pub(in crate::native) fn spans(&self) -> &[Span] {
        match &self.spans {
            PhysicalSpans::One(span) => std::slice::from_ref(span),
            PhysicalSpans::Split(spans) => spans,
        }
    }

    pub(in crate::native) fn single_witness(&self) -> Option<(u64, Span)> {
        let [span] = self.spans() else {
            return None;
        };
        (span.size == self.size).then_some((self.generation, *span))
    }
}

impl DeviceSession {
    pub(in crate::native) fn probe_input_geometry(
        &self,
        address: u64,
        size: u64,
    ) -> Result<Option<InputGeometry>, Error> {
        let catalog = self.pool_catalog()?;
        let Some(range) = catalog.probe_range(address, size)? else {
            return Ok(None);
        };
        Ok(Some(InputGeometry {
            address,
            size,
            generation: catalog.mapping_generation(),
            spans: PhysicalSpans::resolve(range)?,
        }))
    }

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
            Some((_, span)) => PhysicalSpans::One(span),
            None => {
                let context = |error: Error| {
                    error.context(format!("resolve GPU range {address:#x}+{size:#x}"))
                };
                catalog
                    .resolve_range(address, size)
                    .and_then(PhysicalSpans::resolve)
                    .map_err(context)?
            }
        };
        let geometry = InputGeometry {
            address,
            size,
            generation: catalog.mapping_generation(),
            spans,
        };
        drop(catalog);
        if current.is_some() {
            observe_prepared();
        }
        Ok(geometry)
    }

    pub(in crate::native) fn input_geometry_current(
        &self,
        geometry: &InputGeometry,
    ) -> Result<bool, Error> {
        Ok(self.pool_catalog()?.mapping_generation() == geometry.generation)
    }

    pub(in crate::native::asynchronous) fn checkpoint_input_pool(
        &self,
        geometry: &InputGeometry,
    ) -> Result<Option<PoolInfo>, Error> {
        let catalog = self.pool_catalog()?;
        if catalog.mapping_generation() != geometry.generation {
            return Ok(None);
        }
        let (_, pool) = catalog.find(geometry.address)?;
        // Preserve the checkpoint's original unambiguous base-owner gate.
        if geometry.address != pool.base
            && !catalog
                .find(pool.base)
                .is_ok_and(|(_, base)| base.serial == pool.serial)
        {
            return Ok(None);
        }
        Ok(Some(pool))
    }

    pub(in crate::native) fn reuse_paired_input_geometry(
        &self,
        address: u64,
        size: u64,
        geometry: &InputGeometry,
    ) -> Result<bool, Error> {
        let contiguous = geometry.address == address
            && geometry.size == size
            && matches!(geometry.spans(), [span] if span.size == size);
        let matched =
            contiguous && self.pool_catalog()?.mapping_generation() == geometry.generation;
        observe_pair(contiguous, matched);
        Ok(matched)
    }

    pub(in crate::native) fn captured_input_parts_mapped(
        &self,
        geometry: &InputGeometry,
        owners: &[std::ops::Range<u64>],
    ) -> Result<Option<Vec<CapturedInputPart>>, Error> {
        // CPU selection and its live writer mask must share physical geometry.
        // The caller restarts both observations after a remap.
        // No catalogue guard crosses the following visibility observation.
        if !self.input_geometry_current(geometry)? {
            return Ok(None);
        }
        self.captured_input_parts_in_spans(
            geometry.spans(),
            Some(owners),
            Some(geometry.generation),
        )
        .map(|value| Some(value.0))
    }
}

fn observe_prepared() {
    static REPORTED: std::sync::Once = std::sync::Once::new();
    REPORTED.call_once(|| {
        eprintln!(
            "nvn: prepared input geometry reused; same-generation checked logical start and complete physical span; fresh source, ownership and CPU input selection retained"
        );
    });
}

fn observe_pair(contiguous: bool, matched: bool) {
    static PAIRS: AtomicU64 = AtomicU64::new(0);
    static MATCHED: AtomicU64 = AtomicU64::new(0);
    static REMAPPED: AtomicU64 = AtomicU64::new(0);
    if matched {
        MATCHED.fetch_add(1, Relaxed);
    } else if contiguous {
        REMAPPED.fetch_add(1, Relaxed);
    }
    let pairs = PAIRS.fetch_add(1, Relaxed) + 1;
    if pairs.is_power_of_two() {
        let matched = MATCHED.load(Relaxed);
        let remapped = REMAPPED.load(Relaxed);
        eprintln!("nvn: queued input geometry pairs={pairs} matched={matched} remapped={remapped}");
    }
}
