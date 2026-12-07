//! A recorded draw site retains its source program; each execution supplies operands.
use super::*;
use crate::graphics::{
    guest_memory::{DescriptorPool, ReadResources},
    native_backend::Preparation,
};
use std::sync::{Mutex, RwLock, Weak};
mod executable;
mod fragment_lead {
    //! Nominate executable types, never a material, a native view or a packet.
    use super::*;

    impl State {
        pub(in crate::graphics) fn has_fragment_product(&self, source: &n::Source) -> bool {
            let identity = source.identity();
            thread_local! {
                static KNOWN_COMPILED: std::cell::RefCell<platform::fast_hash::FastHashSet<[u8; 32]>> =
                    std::cell::RefCell::new(platform::fast_hash::FastHashSet::default());
            }
            if KNOWN_COMPILED.with(|cell| cell.borrow().contains(&identity)) {
                return true;
            }
            let compilation = self.compilation.lock().unwrap();
            let has = compilation.products.get(&identity).is_some_and(|products| {
                products
                    .iter()
                    .any(|product| product.artifact.strong_count() != 0)
            });
            drop(compilation);
            if has {
                KNOWN_COMPILED.with(|cell| {
                    let mut set = cell.borrow_mut();
                    if set.len() < 4096 {
                        set.insert(identity);
                    }
                });
            }
            has
        }

        pub(in crate::graphics) fn preview_fragment(
            &self,
            procedure: &StageProcedure,
            resources: &ReadResources,
            bindings: &dyn BindingRead,
            launch: Launch,
            textures: Option<&DescriptorPool>,
            samplers: Option<&DescriptorPool>,
            gpu: &nvn::GpuCaps,
            records: &nvn::RecordingPool,
        ) {
            let template = &procedure.program;
            let program = &template.program;
            let analysis = &program.analysis;
            if analysis.program.stage != n::Stage::Fragment
                || !(1..=96).contains(&analysis.images.len())
            {
                return;
            }
            let source = &template.source;
            let Ok(words) = procedure
                .site
                .preview_words(source, program, bindings, launch)
            else {
                return;
            };
            // Only recorded words and the frozen submission descriptor book can
            // type this projection. A GPU-derived word stays opaque; it can lend
            // an existing complete sampled catalogue but cannot create one here.
            let pools = Pools::new(resources, textures, samplers, records).compile_only();
            let Ok(stamps) = pools.stamps(program.descriptors) else {
                return;
            };
            let witnesses = stamps.map(|stamp| stamp.map(|stamp| stamp.witness()));
            let caps = startup::ShaderCaps::from(gpu);
            let Ok(layout) = Descriptors::select(
                source.identity(),
                analysis,
                &words,
                &pools,
                &self.recipes.catalogues,
                &witnesses,
                gpu.null_descriptor,
                caps.sampled_limit,
            ) else {
                return;
            };
            let (readonly_constant_banks, qualified_constant_banks) =
                program.banks.policy.project(launch, gpu);
            let mut spec = n::Specialization {
                readonly_constant_banks,
                qualified_constant_banks,
                ..Default::default()
            };
            if let Some(interface) = &template.graphics {
                interface.specialize(n::Stage::Fragment, &mut spec);
            }
            layout.specialize(&mut spec);
            let Ok(spec) = caps.specialize(source, spec) else {
                return;
            };
            if let Ok(request) = n::ExecutableRequest::new(source.clone(), spec) {
                self.shader_lead.fragment(request);
            }
        }
    }
}
mod geometry;
mod invocation;
mod program;
mod registry;
mod selection;
mod sites;
pub(in crate::graphics) use invocation::{StageInvocation, StageInvocationRequest, StagePackets};
pub(super) use registry::Registry;
pub(in crate::graphics) use selection::StageSite;
pub(in crate::graphics) use sites::{StageProcedure, StageProcedures};

pub(in crate::graphics) struct StageTemplate {
    source: Arc<n::Source>,
    graphics: Option<Arc<GraphicsInterface>>,
    program: Arc<program::Program>,
    executables: RwLock<executable::Executables>,
    packets: resident::TemplateCache,
    materials: selection::TemplateMaterials,
    counts: Arc<registry::Counts>,
}

impl StageTemplate {
    /// The original compiled stage owns this IO proof. Changes in other stages
    /// do not replace this procedure's publication owner.
    fn qualifies(
        &self,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
    ) -> bool {
        Arc::ptr_eq(&self.source, source)
            && match (&self.graphics, graphics) {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    Arc::ptr_eq(a, b) || a.same_stage(b, self.program.analysis.program.stage)
                }
                _ => false,
            }
    }

    pub(in crate::graphics) fn scene_origin_reader(&self) -> bool {
        self.program.scene_origin_reader
    }
}

impl State {
    pub(in crate::graphics) fn stage_template(
        &self,
        source: Arc<n::Source>,
        graphics: Option<Arc<GraphicsInterface>>,
    ) -> Result<Arc<StageTemplate>, BootFault> {
        self.recipes
            .templates
            .get(source, graphics, &self.recipes.scalar_programs)
    }

    pub(in crate::graphics) fn capture_template(
        &self,
        template: &Arc<StageTemplate>,
        device: &mut Preparation,
        resources: &ReadResources,
        input: StageInvocationRequest<'_>,
        records: &nvn::RecordingPool,
    ) -> Result<StageInvocation, BootFault> {
        let source = &template.source;
        self.recipes.requested(&self.stable)?;
        let program = &template.program;
        let directory = Pools::new(resources, input.textures, input.samplers, records);
        let scope = resources.descriptor_scope();
        let dir_ids = directory.identities(program.descriptors);
        let (
            geometry::Capture {
                banks,
                words,
                words_hash,
                sparse,
                windows,
                bound_loan,
            },
            site_hit,
            cold_site,
        ) = input.site.capture_and_lend(
            source,
            program,
            input.bindings,
            input.launch,
            dir_ids,
            device.caps().null_descriptor,
            scope,
        )?;
        let selected = if let Some(selected) = site_hit {
            if platform::frame_trace::configured() {
                template
                    .counts
                    .indexed_material_lends
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            selected
        } else if let Some(selected) = template.materials.lend(
            &words,
            words_hash,
            dir_ids,
            device.caps().null_descriptor,
            scope,
        ) {
            if !cold_site {
                input.site.remember(&selected, scope, &words);
            }
            if platform::frame_trace::configured() {
                template
                    .counts
                    .indexed_material_lends
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            selected
        } else {
            let selected = self.recipes.select_material(
                source,
                &program.analysis,
                program.descriptors,
                words.clone(),
                words_hash,
                &directory,
                device.caps(),
                Some(&program.qualification),
            )?;
            if !cold_site {
                input.site.remember(&selected, scope, &words);
            }
            template
                .materials
                .remember(&selected, scope, &words, words_hash);
            selected
        };
        let (readonly, base_qualified) = program.banks.policy.project(input.launch, device.caps());
        let user_mask = program.user_cbuf_mask;
        let valid_users = if base_qualified & user_mask != 0 {
            resident::user_banks_qualified(&banks, &program.user_cbuf_extents, device)
        } else {
            0
        };
        let qualified = (base_qualified & !user_mask) | (base_qualified & valid_users);
        let constant_policy = (readonly, qualified);
        let executable = template.executable(
            &selected.material,
            &self.compilation,
            &self.artifact_touch_epoch,
            constant_policy,
            device.caps(),
        )?;
        if platform::frame_trace::configured() {
            use std::sync::atomic::Ordering::Relaxed;
            template
                .counts
                .bound_loans
                .fetch_add(u64::from(bound_loan), Relaxed);
            template
                .counts
                .geometry_loans
                .fetch_add(u64::from(bound_loan), Relaxed);
            if sparse.banks != 0 {
                template
                    .counts
                    .sparse_banks
                    .fetch_add(sparse.banks, Relaxed);
                template
                    .counts
                    .sparse_dense_bytes
                    .fetch_add(sparse.dense_bytes, Relaxed);
                template
                    .counts
                    .sparse_words
                    .fetch_add(sparse.words, Relaxed);
            }
            template.counts.invocation_captures.fetch_add(1, Relaxed);
        }
        let operands = resident::Operands { banks, windows };
        Ok(StageInvocation::new(
            template.clone(),
            executable,
            constant_policy,
            selected,
            scope.clone(),
            operands,
            input.words,
            input.launch,
            input.site.clone(),
        ))
    }
}
