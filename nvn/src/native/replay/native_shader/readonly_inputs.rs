//! One operation may read complete CPU snapshots without seeding a mutable pool.
use super::*;
use crate::native::{
    asynchronous::CapturedInputPart, replay::readonly_storage::InputPlan, virtual_pool::Span,
};
use crate::record::AttachedTexture;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy)]
pub(in crate::native::replay) enum InputKind {
    Constant,
    Global,
    Vertex,
    Index,
}

pub(in crate::native::replay) struct ReadOnlyInputs {
    command: (u64, u64, usize),
    mapping: u64,
    attachments: Vec<Span>,
}

impl ReadOnlyInputs {
    pub(in crate::native::replay) fn new(
        executor: &Executor,
        runtime: &Runtime,
        products: &[StageProduct],
        attachments: &[AttachedTexture],
        attachment_mapping: Option<u64>,
    ) -> Result<Option<Self>, Error> {
        let Some(command) = executor.command_cursor else {
            return Ok(None);
        };
        // Every original stage participates, including unresolved global and
        // opaque image alternatives. Private roots/faults are separate owners.
        let readonly = !products.is_empty()
            && products.iter().all(|stage| {
                let analysis = &stage.product.source_plan.analysis;
                (analysis.global_access | stage.product.artifact.interface.global_access)
                    & n::ACCESS_WRITE
                    == 0
                    && analysis
                        .images
                        .iter()
                        .all(|image| image.access & n::ACCESS_WRITE == 0)
            });
        report_command(readonly);
        if !readonly {
            return Ok(None);
        }
        let mapping = runtime.pool_catalog()?.mapping_generation();
        if attachment_mapping.is_some_and(|original| original != mapping) {
            return Ok(None);
        }
        let mut backing = Vec::new();
        for attached in attachments {
            let texture = runtime
                .textures
                .get(&attached.serial.value())
                .ok_or(Error::Object(attached.serial.value()))?;
            let layout = crate::native::texture_layout::layout(&texture.desc).map_err(|error| {
                Error::Unsupported(format!("readonly attachment layout: {error:?}"))
            })?;
            match runtime.gpu_spans(texture.storage, layout.size) {
                Ok(spans) => backing.extend(spans),
                // A partial attachment view does not prove its entire envelope.
                Err(error) if unavailable_memory(&error) => return Ok(None),
                Err(error) => return Err(error),
            }
        }
        if mapping != runtime.pool_catalog()?.mapping_generation() {
            return Ok(None);
        }
        Ok(Some(Self {
            command,
            mapping,
            attachments: backing,
        }))
    }

    /// Called after current counter/image/alias and health admission. Only
    /// an actual pool consumer needs its protection and residency tail.
    /// The immutable owner grants no source proof to that pool or packet.
    pub(in crate::native::replay) fn binding(
        &self,
        executor: &mut Executor,
        runtime: &Runtime,
        kind: InputKind,
        original: (u64, u64, u64),
        plan: &InputPlan,
        transients: &mut Vec<u64>,
    ) -> Result<Option<(u64, u64, u64)>, Error> {
        self.binding_selected(
            executor,
            runtime,
            kind,
            original,
            plan.single_cpu_input(original.2),
            transients,
        )
    }

    /// Admission already checked the original complete CPU selection's cut,
    /// mapping and source revision after this consumer's logical source gates.
    pub(super) fn selected_binding(
        &self,
        executor: &mut Executor,
        runtime: &Runtime,
        kind: InputKind,
        original: (u64, u64, u64),
        part: &CapturedInputPart,
        transients: &mut Vec<u64>,
    ) -> Result<Option<(u64, u64, u64)>, Error> {
        self.binding_selected(executor, runtime, kind, original, Some(part), transients)
    }

    fn binding_selected(
        &self,
        executor: &mut Executor,
        runtime: &Runtime,
        kind: InputKind,
        original: (u64, u64, u64),
        part: Option<&CapturedInputPart>,
        transients: &mut Vec<u64>,
    ) -> Result<Option<(u64, u64, u64)>, Error> {
        let mut timing = super::super::phase_profile::Span::begin(
            "immutable-input-binding",
            "operation-proof",
        );
        timing.resource(original.0, original.2);
        if Some(self.command) != executor.command_cursor
            || self.mapping != runtime.pool_catalog()?.mapping_generation()
        {
            return miss(kind, 2);
        }
        // Ordered scalar discovery has its own copy-lineage invalidation and
        // whole-operation restart contract. Keep that exact path unchanged.
        if executor.native_pointer_reads.contains_command(self.command) {
            return miss(kind, 4);
        }
        let Some(part) = part.filter(|part| {
            original.2 != 0 && !part.completed_gpu && part.output == (0..original.2)
        }) else {
            return miss(kind, 1);
        };
        timing.advance("attachment-proof");
        let pool = executor
            .pools
            .by_id(original.0)
            .ok_or(Error::Object(original.0))?;
        let span = Span {
            offset: original.1,
            size: original.2,
            cpu_address: pool
                .shadow
                .span
                .cpu_address
                .map(|base| base.checked_add(original.1).ok_or(Error::Argument))
                .transpose()?,
            ..pool.shadow.span
        };
        if self
            .attachments
            .iter()
            .any(|target| overlaps(&span, target))
        {
            return miss(kind, 3);
        }
        timing.advance("immutable-chunks");
        let Some(binding) = executor.immutable_input_binding(part, transients)? else {
            return miss(kind, 5);
        };
        timing.advance("physical-alignment");
        // The old pool address is only an alignment reference, not an actual
        // consumer. The renderer returns a comparison and still requires full
        // residency before exposing the selected chunk's address.
        if !executor
            .gpu
            .buffer_binding_alignment_matches(original, binding, 256)
            .map_err(Error::Renderer)?
        {
            return miss(kind, 6);
        }
        // Cache eviction during later stage preparation puts this ID in this
        // command's transients. The actual consumer declares its buffer use
        // before destruction can defer physical recycling through that body.
        report(kind, 0, binding.2);
        Ok(Some(binding))
    }
}

fn overlaps(a: &Span, b: &Span) -> bool {
    let intersects = |x: u64, y: u64| x < y.saturating_add(b.size) && y < x.saturating_add(a.size);
    (a.serial == b.serial && intersects(a.offset, b.offset))
        || a.cpu_address
            .zip(b.cpu_address)
            .is_some_and(|(x, y)| intersects(x, y))
}

fn miss(kind: InputKind, reason: usize) -> Result<Option<(u64, u64, u64)>, Error> {
    report(kind, reason, 0);
    Ok(None)
}

fn report_command(readonly: bool) {
    static COMMANDS: AtomicU64 = AtomicU64::new(0);
    static READONLY: AtomicU64 = AtomicU64::new(0);
    READONLY.fetch_add(u64::from(readonly), Relaxed);
    let commands = COMMANDS.fetch_add(1, Relaxed) + 1;
    if commands.is_power_of_two() {
        eprintln!(
            "nvn: immutable input command proofs commands={commands} no_shader_writes={}; all active sources, attachment aliases and current input authority checked separately",
            READONLY.load(Relaxed),
        );
    }
}

fn report(kind: InputKind, reason: usize, bytes: u64) {
    static COUNTS: [[AtomicU64; 7]; 4] = [const { [const { AtomicU64::new(0) }; 7] }; 4];
    static ATTEMPTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
    static BYTES: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
    let index = kind as usize;
    let counts = &COUNTS[index];
    counts[reason].fetch_add(1, Relaxed);
    BYTES[index].fetch_add(bytes, Relaxed);
    let attempts = ATTEMPTS[index].fetch_add(1, Relaxed) + 1;
    if attempts.is_power_of_two() {
        let kind = ["constant", "global", "vertex", "index"][index];
        eprintln!(
            "nvn: direct immutable inputs kind={kind} attempts={attempts} selected={} selected_bytes={} seed_calls_bypassed={} authority_fallbacks={} mapping_fallbacks={} attachment_fallbacks={} scalar_fallbacks={} chunk_fallbacks={} alignment_fallbacks={}; selected bindings, not measured copy commands or completion; no pool or packet-source grant",
            counts[0].load(Relaxed),
            BYTES[index].load(Relaxed),
            counts[0].load(Relaxed),
            counts[1].load(Relaxed),
            counts[2].load(Relaxed),
            counts[3].load(Relaxed),
            counts[4].load(Relaxed),
            counts[5].load(Relaxed),
            counts[6].load(Relaxed),
        );
    }
}
