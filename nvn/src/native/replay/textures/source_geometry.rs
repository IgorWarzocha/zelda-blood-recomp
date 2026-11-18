//! Operation-local handoff of immutable layout and mapped backing only.
use super::*;
use crate::native::{texture, virtual_pool::Span};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(in crate::native::replay) struct PreflightGeometry {
    definition: Arc<texture::Texture>,
    layout: layout::Layout,
    mapping: u64,
    spans: Arc<Vec<Span>>,
}

pub(super) enum Spans {
    Current(Vec<Span>),
    Preflight(Arc<Vec<Span>>),
}

impl Spans {
    pub(super) fn as_slice(&self) -> &[Span] {
        match self {
            Self::Current(spans) => spans,
            Self::Preflight(spans) => spans.as_slice(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Consumer {
    AliasAdmission,
    CanonicalBatch,
}

impl Executor {
    pub(super) fn remember_texture_source_geometry(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        definition: &Arc<texture::Texture>,
    ) -> Result<(layout::Layout, Arc<Vec<Span>>), Error> {
        let layout = layout::layout(&definition.desc).map_err(texture_error)?;
        let storage = definition.storage;
        let (mapping, spans) = {
            let catalog = runtime.pool_catalog()?;
            let spans = catalog.spans(storage, layout.size).map_err(|error| {
                error.context(format!("resolve GPU range {storage:#x}+{:#x}", layout.size))
            })?;
            (catalog.mapping_generation(), spans)
        };
        let spans = Arc::new(spans);
        self.operation_textures.source_geometry.insert(
            serial,
            PreflightGeometry {
                definition: definition.clone(),
                layout,
                mapping,
                spans: spans.clone(),
            },
        );
        Ok((layout, spans))
    }

    pub(super) fn texture_source_geometry(
        &self,
        runtime: &Runtime,
        serial: u64,
        definition: &Arc<texture::Texture>,
        consumer: Consumer,
    ) -> Result<(layout::Layout, Spans), Error> {
        if let Some(prepared) = self.operation_textures.source_geometry.get(&serial) {
            if !Arc::ptr_eq(&prepared.definition, definition) {
                report(&DEFINITION_FALLBACKS);
            } else if runtime.pool_catalog()?.mapping_generation() != prepared.mapping {
                report(&MAPPING_FALLBACKS);
            } else {
                // Identity pins the original layout and exact storage range;
                // the catalogue generation proves only its address geometry.
                report(match consumer {
                    Consumer::AliasAdmission => &ALIAS_USES,
                    Consumer::CanonicalBatch => &BATCH_USES,
                });
                return Ok((prepared.layout, Spans::Preflight(prepared.spans.clone())));
            }
        }
        let layout = layout::layout(&definition.desc).map_err(texture_error)?;
        let spans = runtime.gpu_spans(definition.storage, layout.size)?;
        Ok((layout, Spans::Current(spans)))
    }
}

static ALIAS_USES: AtomicU64 = AtomicU64::new(0);
static BATCH_USES: AtomicU64 = AtomicU64::new(0);
static DEFINITION_FALLBACKS: AtomicU64 = AtomicU64::new(0);
static MAPPING_FALLBACKS: AtomicU64 = AtomicU64::new(0);

fn report(counter: &AtomicU64) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ENABLED
        .get_or_init(|| std::env::var("ZELDA_NATIVE_ADMISSION_DIAGNOSTICS").as_deref() == Ok("1"))
    {
        return;
    }
    let count = counter.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: preflight image geometry alias_uses={} canonical_batch_uses={} definition_fallbacks={} mapping_fallbacks={}; uses skip a live span resolution, not source or view admission",
            ALIAS_USES.load(Relaxed),
            BATCH_USES.load(Relaxed),
            DEFINITION_FALLBACKS.load(Relaxed),
            MAPPING_FALLBACKS.load(Relaxed),
        );
    }
}
