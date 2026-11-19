//! Queue-owned immutable bound geometry and fresh diagnostic observations.
use super::{Mappings, n};
use crate::native::DeviceSession;
use crate::native::{
    provenance::RangeFacts,
    replay::Range,
    virtual_pool::{PoolInfo, Span},
};
use std::{fmt, sync::Arc};
mod capture;
pub(super) use capture::CapturedBindings;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    layout: n::DriverLayout,
    uniforms: usize,
    storage: usize,
}

#[derive(Clone)]
struct Entry {
    key: Key,
    generation: Option<u64>,
    geometry: Arc<Geometry>,
}

#[derive(Clone, Default)]
pub(in crate::native::replay) struct Cache {
    entry: Option<Entry>,
}

pub(in crate::native::replay) struct Geometry {
    bounds: Vec<Bound>,
}

impl Geometry {
    pub(in crate::native::replay) fn len(&self) -> usize {
        self.bounds.len()
    }
}

#[derive(Clone)]
pub(super) struct Bound {
    pub(super) kind: &'static str,
    pub(super) slot: usize,
    driver_byte: u32,
    pub(super) guest_start: u64,
    pub(super) guest_end_exclusive: Option<u64>,
    pub(super) bytes: u64,
    pool: Option<PoolInfo>,
    first_span: Option<Span>,
}

impl Cache {
    pub(in crate::native::replay) fn retained(&self) -> usize {
        self.entry.as_ref().map_or(0, |entry| entry.geometry.len())
    }

    // Caller owns this stage's actual buffer bindings and drops this cache on
    // every unequal UBO/SSBO rebind, including register and lookahead routes.
    // Returns the immutable geometry, reuse, and missing-catalogue observation.
    pub(in crate::native::replay) fn select(
        &mut self,
        runtime: &DeviceSession,
        mappings: &mut Mappings,
        layout: n::DriverLayout,
        uniforms: &[Range],
        storage: &[Range],
    ) -> (Arc<Geometry>, bool, bool) {
        let key = Key {
            layout,
            uniforms: uniforms.len(),
            storage: storage.len(),
        };
        let cached = self.entry.as_ref().filter(|entry| entry.key == key);
        let count = cached.map_or_else(
            || {
                uniforms
                    .iter()
                    .chain(storage)
                    .filter(|range| range.address != 0 && range.size != 0)
                    .count()
            },
            |entry| entry.geometry.len(),
        );
        if count == 0 {
            if let Some(entry) = cached {
                return (entry.geometry.clone(), true, false);
            }
            let geometry = Arc::new(Geometry { bounds: Vec::new() });
            self.entry = Some(Entry {
                key,
                generation: None,
                geometry: geometry.clone(),
            });
            return (geometry, false, false);
        }
        // Every nonempty reuse observes the live catalogue under its read loan.
        // Release this loan before the caller takes a fresh visibility snapshot.
        let catalog = runtime.pool_catalog().ok();
        let generation = catalog.as_ref().map(|catalog| catalog.mapping_generation());
        if let (Some(entry), Some(generation)) = (cached, generation) {
            if entry.generation == Some(generation) {
                return (entry.geometry.clone(), true, false);
            }
        }
        let mut bounds = Vec::with_capacity(count);
        for (kind, start, ranges) in [
            ("uniform", layout.root_end(), uniforms),
            ("storage", layout.storage_start(), storage),
        ] {
            for (slot, range) in ranges.iter().enumerate() {
                if range.address == 0 || range.size == 0 {
                    continue;
                }
                let mapping = catalog
                    .as_ref()
                    .and_then(|catalog| mappings.lookup(catalog, range.address));
                bounds.push(Bound {
                    kind,
                    slot,
                    driver_byte: start + slot as u32 * 16,
                    guest_start: range.address,
                    guest_end_exclusive: range.address.checked_add(range.size),
                    bytes: range.size,
                    pool: mapping.map(|(pool, _)| pool),
                    first_span: mapping.and_then(|(_, span)| span),
                });
            }
        }
        drop(catalog);
        let geometry = Arc::new(Geometry { bounds });
        // A failed catalogue loan must produce this operation's missing facts,
        // never an old success or a reusable missing-generation stamp.
        if generation.is_some() {
            self.entry = Some(Entry {
                key,
                generation,
                geometry: geometry.clone(),
            });
        }
        (geometry, false, generation.is_none())
    }
}

pub(super) struct Observed {
    geometry: Arc<Geometry>,
    facts: Option<Box<Facts>>,
}

// Fresh observations belong to this command, but must not inflate every move
// of NativeContext before its final Arc owner is installed.
struct Facts {
    provenance: [Option<RangeFacts>; 4],
    error: Option<String>,
}

impl Observed {
    pub(super) fn new(runtime: &DeviceSession, geometry: Arc<Geometry>) -> Self {
        let spans: [Option<Span>; 4] = std::array::from_fn(|index| {
            let bound = geometry.bounds.get(index)?;
            let mut span = bound.first_span?;
            span.size = span.size.min(bound.bytes);
            Some(span)
        });
        let facts = if spans.iter().any(Option::is_some) {
            let (provenance, error) = match runtime.resource_provenances(spans) {
                Ok(facts) => (facts, None),
                Err(error) => (std::array::from_fn(|_| None), Some(format!("{error:?}"))),
            };
            Some(Box::new(Facts { provenance, error }))
        } else {
            None
        };
        Self { geometry, facts }
    }

    pub(super) fn len(&self) -> usize {
        self.geometry.len()
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, Bound> {
        self.geometry.bounds.iter()
    }
}

struct DiagnosticBound<'a> {
    bound: &'a Bound,
    provenance: Option<&'a RangeFacts>,
    error: Option<&'a String>,
}

impl fmt::Debug for DiagnosticBound<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bound = self.bound;
        f.debug_struct("Bound")
            .field("kind", &bound.kind)
            .field("slot", &bound.slot)
            .field("driver_byte", &bound.driver_byte)
            .field("guest_start", &bound.guest_start)
            .field("guest_end_exclusive", &bound.guest_end_exclusive)
            .field("bytes", &bound.bytes)
            .field("pool", &bound.pool)
            .field("first_span", &bound.first_span)
            .field("provenance", &self.provenance)
            .field("provenance_error", &self.error)
            .finish()
    }
}

impl fmt::Debug for Observed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(
                self.geometry
                    .bounds
                    .iter()
                    .enumerate()
                    .map(|(index, bound)| DiagnosticBound {
                        bound,
                        provenance: self
                            .facts
                            .as_ref()
                            .and_then(|facts| facts.provenance.get(index))
                            .and_then(Option::as_ref),
                        error: (index < 4 && bound.first_span.is_some())
                            .then(|| self.facts.as_ref().and_then(|facts| facts.error.as_ref()))
                            .flatten(),
                    }),
            )
            .finish()
    }
}
