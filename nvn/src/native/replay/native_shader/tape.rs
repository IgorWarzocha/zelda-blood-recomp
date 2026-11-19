//! Whole-stage physical inputs for one compatible ordered draw group. A
//! template owns no old fault slot and never follows a retired allocation.
use super::*;
use crate::native::{
    asynchronous::NativeRootSelection, replay::textures::SampledSource, virtual_pool::Span,
};

const MAX_INPUTS: usize = 96;

#[derive(Default)]
pub(in crate::native::replay) struct Bakes {
    ready: Option<Batch>,
    direct: bool,
    baked: u64,
    consumed: u64,
    candidates: u64,
    qualified: u64,
}

struct Batch {
    scope: Scope,
    body: Option<vk::Recorded>,
    stages: Vec<Box<Stage>>,
}

pub(in crate::native::replay) struct Scope {
    identity: Identity,
    globals: Vec<Option<NativeRootSelection>>,
    expected: Vec<(Arc<metadata::Product>, Arc<images::Plan>)>,
}

#[derive(PartialEq, Eq)]
struct Identity {
    group: usize,
    mapping: u64,
    definitions: u64,
    publications: u64,
    banks: u64,
    driver: [u32; 6],
    alpha: (u32, u32),
    versions: ((u64, u64), Vec<u64>),
}

pub(super) struct Stage {
    product: Arc<metadata::Product>,
    image_plan: Arc<images::Plan>,
    root: n::RootState,
    uses: Vec<vk::NativeBufferUse>,
    images: g::ImageBindings,
    sampled: Vec<SampledSource>,
    spans: Vec<n::MemorySpan>,
    hints: Vec<n::MemorySpan>,
}

impl Bakes {
    pub(in crate::native::replay) fn observe(&mut self, qualified: bool) {
        self.candidates += 1;
        self.qualified += u64::from(qualified);
        if self.candidates.is_power_of_two() {
            eprintln!(
                "nvn: ordered draw tape candidates={} qualified={} physical_bakes={} reused_rows={}; exact stage/descriptor/source identity, independent roots and fault tickets",
                self.candidates, self.qualified, self.baked, self.consumed,
            );
        }
    }

    pub(in crate::native::replay) fn command(&mut self, direct: bool, binding_only: bool) {
        self.direct = direct;
        if !direct && !binding_only {
            self.cut();
        }
    }

    pub(in crate::native::replay) fn eligible(&self) -> bool {
        self.direct
    }

    pub(in crate::native::replay) fn cut(&mut self) {
        self.ready = None;
    }

    pub(in crate::native::replay) fn seal_draw(&mut self, recorded: Option<vk::Recorded>) {
        if let Some(batch) = &mut self.ready {
            if batch.body.is_none() {
                batch.body = recorded;
            } else if !batch
                .body
                .zip(recorded)
                .is_some_and(|(old, new)| old.same_body(new))
            {
                self.cut();
            }
        }
    }
}

impl Executor {
    pub(in crate::native::replay) fn stage_tape_scope(
        &self,
        runtime: &Runtime,
        products: &[StageProduct],
        readonly: &ReadOnlyInputs,
        group: usize,
        serials: impl Iterator<Item = u64>,
    ) -> Result<Option<(Scope, Vec<Span>)>, Error> {
        if self.audit.enabled()
            || runtime.frame_dump.is_some()
            || self.scene_graph_active()
            || self.graphics.snapshot_has_predicate()
            || platform::frame_trace::event_enabled("native_stage_source")
        {
            return Ok(None);
        }
        let Some((_, _, cursor)) = self.command_cursor else {
            return Ok(None);
        };
        self.pools.ensure_healthy(runtime)?;
        let mut globals = Vec::with_capacity(products.len());
        for (input, serial) in products.iter().zip(serials) {
            let analysis = &input.product.source_plan.analysis;
            if analysis.global_access == 0 {
                if input.product.artifact.interface.global_access != 0 {
                    return Ok(None);
                }
                globals.push(None);
            } else {
                let Some(snapshot) = runtime.queued_native_root_snapshot(
                    serial,
                    analysis.program.stage.nvn_index(),
                    Some(cursor),
                )?
                else {
                    return Ok(None);
                };
                if snapshot.roots.prepared_globals().is_none() {
                    return Ok(None);
                }
                globals.push(Some(snapshot.roots));
            }
        }
        if globals.len() != products.len() {
            return Ok(None);
        }
        let catalog = runtime.pool_catalog()?;
        let mapping = catalog.mapping_generation();
        if !readonly.mapping_matches(mapping) {
            return Ok(None);
        }
        let mut spans = Vec::new();
        for (input, globals) in products.iter().zip(&globals) {
            let product = &input.product;
            let analysis = &product.source_plan.analysis;
            let info = analysis.program;
            let stage = info.stage.nvn_index();
            if !images::immutable_inputs(analysis)
                || input.image_plan.tape_sampled_images().is_none()
                || !matches!(info.stage, n::Stage::Vertex | n::Stage::Fragment)
                || storage_fault::NativeContext::detail_requested(
                    runtime,
                    product.identity,
                    info.stage,
                    product.specialization.fault_capture,
                )?
            {
                return Ok(None);
            }
            for constant in &product.artifact.interface.constants {
                let bank = usize::from(constant.bank);
                if !(3..=16).contains(&bank) {
                    continue;
                }
                let range = self.ubos[stage][bank - 3];
                if range.size == 0 || range.address == 0 {
                    continue;
                }
                let Some(span) = catalog
                    .probe_range(range.address, range.size)?
                    .and_then(|range| range.single_span())
                else {
                    return Ok(None);
                };
                if spans.len() == MAX_INPUTS || !readonly.disjoint(&span) {
                    return Ok(None);
                }
                spans.push(span);
            }
            if let Some(globals) = globals {
                let Some(reads) = globals
                    .prepared_globals()
                    .and_then(|plan| plan.tape_reads(mapping))
                else {
                    return Ok(None);
                };
                for span in reads {
                    if spans.len() == MAX_INPUTS || !readonly.disjoint(&span) {
                        return Ok(None);
                    }
                    spans.push(span);
                }
            }
        }
        drop(catalog);
        let Some(versions) = runtime.draw_tape_sources(&spans)? else {
            return Ok(None);
        };
        let expected = products
            .iter()
            .map(|input| (input.product.clone(), input.image_plan.clone()))
            .collect();
        Ok(Some((
            Scope {
                globals,
                expected,
                identity: Identity {
                    group,
                    mapping,
                    definitions: runtime.descriptors.generation(),
                    publications: runtime.input_dependency_generation(),
                    banks: self.native_bank_bytes.revision(),
                    driver: self.graphics.native_driver_words(0),
                    alpha: self.graphics.native_alpha_state(),
                    versions,
                },
            },
            spans,
        )))
    }

    pub(super) fn capture_tape_stage(
        &mut self,
        runtime: &Runtime,
        product: &Arc<metadata::Product>,
        image_plan: &Arc<images::Plan>,
        root: &n::RootState,
        uses: &[vk::NativeBufferUse],
        images: &g::ImageBindings,
        spans: &[n::MemorySpan],
        hints: &[n::MemorySpan],
    ) -> Result<Option<Stage>, Error> {
        // The ordinary materializer chose immutable chunks (or immutable host
        // banks/maps). Native pool G would need continuing range protection and
        // an original copy-lineage lease, not just a stable buffer address.
        if hints.len() > 1024
            || uses
                .iter()
                .any(|usage| usage.write || self.pools.by_id(usage.buffer).is_some())
        {
            return Ok(None);
        }
        let Some(serials) = image_plan.tape_sampled_images() else {
            return Ok(None);
        };
        if serials.len() > MAX_INPUTS {
            return Ok(None);
        }
        let mut sampled = Vec::with_capacity(serials.len());
        for &serial in serials {
            let Some(source) = self.tape_sampled_source(runtime, serial)? else {
                return Ok(None);
            };
            sampled.push(source);
        }
        Ok(Some(Stage {
            product: product.clone(),
            image_plan: image_plan.clone(),
            root: root.clone(),
            uses: uses.to_vec(),
            images: images.clone(),
            sampled,
            spans: spans.to_vec(),
            hints: hints.to_vec(),
        }))
    }

    pub(in crate::native::replay) fn take_stage_bake(
        &mut self,
        runtime: &Runtime,
        scope: &Scope,
        spans: &[Span],
        products: &[StageProduct],
        readonly: &ReadOnlyInputs,
        serials: impl Iterator<Item = u64>,
        transients: &mut Vec<u64>,
    ) -> Result<Option<Vec<Prepared>>, Error> {
        let Some(batch) = self.draw_bakes.ready.take() else {
            return Ok(None);
        };
        if !batch.scope.matches(scope)
            || !batch
                .body
                .zip(self.gpu.recorded())
                .is_some_and(|(old, new)| old.same_body(new))
            || batch.stages.len() != products.len()
            || !batch.stages.iter().zip(products).all(|(stage, input)| {
                Arc::ptr_eq(&stage.product, &input.product)
                    && Arc::ptr_eq(&stage.image_plan, &input.image_plan)
            })
        {
            return Ok(None);
        }
        // No fallible allocations or GPU work on behalf of an unqualified row.
        // Beyond this point all retained owners are current, including images
        // that might have changed at the ordinary attachment boundary.
        for stage in &batch.stages {
            for usage in &stage.uses {
                if self
                    .gpu
                    .buffer_device_address(usage.buffer, usage.offset, usage.size)
                    .is_err()
                {
                    return Ok(None);
                }
            }
            for source in &stage.sampled {
                if !readonly.disjoint(source.span())
                    || !self.tape_sampled_current(runtime, source).unwrap_or(false)
                {
                    return Ok(None);
                }
            }
        }
        if !scope.current(runtime, spans).unwrap_or(false) {
            return Ok(None);
        }
        let mut prepared = Vec::with_capacity(batch.stages.len());
        for stage in &batch.stages {
            // Later ordinary fixed/image work can evict an immutable chunk.
            // It follows this draw's transients, never an earlier copy prefix.
            for usage in &stage.uses {
                self.retain_tape_input(usage.buffer)?;
            }
            for source in &stage.sampled {
                self.protect_tape_sampled(source);
            }
        }
        for (serial, stage) in serials.zip(&batch.stages) {
            prepared.push(self.instantiate_tape_stage(runtime, serial, stage, transients)?);
        }
        self.draw_bakes.consumed += 1;
        self.draw_bakes.ready = Some(batch);
        Ok(Some(prepared))
    }

    fn instantiate_tape_stage(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        stage: &Stage,
        transients: &mut Vec<u64>,
    ) -> Result<Prepared, Error> {
        let product = &stage.product;
        let info = product.source_plan.analysis.program;
        let slot = info.stage.nvn_index();
        let mut fault_context = storage_fault::NativeContext::new(
            runtime,
            &mut self.native_fault_mappings,
            &self.native_bank_bytes,
            serial,
            info,
            &self.ubos[slot][..usize::from(info.driver.uniform_buffers)],
            &self.ssbos[slot][..usize::from(info.driver.storage_buffers)],
            storage_fault::NativeRecording {
                command: self.producer_command,
                replay_epoch: runtime.active_replay_epoch().ok(),
                recorded: self.gpu.recorded(),
            },
            false,
        );
        let mut root = stage.root.clone();
        let arena = state_arena::Banks::new().finish(&stage.hints, &stage.spans, false)?;
        let root_allocation::RootAllocation {
            buffer: state,
            address,
            fault_offset: offset,
            size,
        } = self.allocate_native_stage_root(&arena, &mut root)?;
        transients.push(state);
        let mut uses = stage.uses.clone();
        uses.push(vk::NativeBufferUse {
            buffer: state,
            offset: 0,
            size,
            write: true,
            stages: flags(info.stage),
        });
        fault_context.allocation(state, size, address, offset, &root, &stage.spans, &uses);
        let fault = storage_fault::native_check(
            state,
            offset,
            portable_stage(info.stage),
            product.identity,
            fault_context,
            false,
        );
        let mut diagnostic_constants =
            crate::native::frame_dump::physical::Constants::new(runtime, product.identity);
        diagnostic_constants.internal(state, address, size, &root);
        self.note_scene_fork_preparation(false, root.constants[0].bytes != 0);
        Ok(Prepared {
            product: product.clone(),
            root: address,
            state_specialization: state_specialization::snapshot(info.stage, &root),
            state,
            uses,
            images: stage.images.clone(),
            written: Vec::new(),
            image_writes: Vec::new(),
            fault,
            driver: None,
            diagnostic_constants,
            scene_graph: None,
            diagnostic_image_plan: None,
            snapshot: None,
            tape: None,
        })
    }

    pub(in crate::native::replay) fn remember_stage_bake(
        &mut self,
        runtime: &Runtime,
        scope: Scope,
        spans: &[Span],
        readonly: &ReadOnlyInputs,
        stages: &mut [Prepared],
    ) -> Result<(), Error> {
        let body = self.gpu.recorded();
        if !scope.current(runtime, spans)? {
            return Ok(());
        }
        let Some(stages) = stages
            .iter_mut()
            .map(|stage| stage.tape.take())
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(());
        };
        if !stages
            .iter()
            .zip(&scope.expected)
            .all(|(stage, (product, plan))| {
                Arc::ptr_eq(&stage.product, product) && Arc::ptr_eq(&stage.image_plan, plan)
            })
            || !stages
                .iter()
                .flat_map(|stage| &stage.sampled)
                .all(|source| readonly.disjoint(source.span()))
        {
            return Ok(());
        }
        self.draw_bakes.baked += 1;
        self.draw_bakes.ready = Some(Batch {
            scope,
            body,
            stages,
        });
        Ok(())
    }
}

impl Scope {
    fn matches(&self, current: &Self) -> bool {
        self.identity == current.identity
            && self.globals.len() == current.globals.len()
            && self
                .globals
                .iter()
                .zip(&current.globals)
                .all(|(a, b)| match (a, b) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a
                        .prepared_globals()
                        .zip(b.prepared_globals())
                        .is_some_and(|(a, b)| a.same_tape_plan(b)),
                    _ => false,
                })
    }

    fn current(&self, runtime: &Runtime, spans: &[Span]) -> Result<bool, Error> {
        let identity = &self.identity;
        let mapping = runtime.pool_catalog()?.mapping_generation();
        Ok(runtime.descriptors.generation() == identity.definitions
            && runtime.input_dependency_generation() == identity.publications
            && mapping == identity.mapping
            && runtime.draw_tape_sources(spans)?.as_ref() == Some(&identity.versions))
    }
}
