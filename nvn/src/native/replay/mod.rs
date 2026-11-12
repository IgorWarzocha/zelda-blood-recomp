//! GPU recording and submission behind asynchronous guest queues. Physical and
//! canonical completion is owned independently; ordinary operations do not wait.
mod answers;
mod audit;
mod benchmark;
mod bindings;
mod bindless;
mod blit;
mod buffer_transfer;
mod buffer_visibility;
mod compute;
mod compute_source;
pub(in crate::native) mod counter;
mod descriptors;
mod events;
mod graphics;
mod graphics_source;
mod images;
mod indirect;
pub(in crate::native) mod native_shader;
pub(super) mod phase_profile;
pub(in crate::native) mod pools;
mod preflight;
mod preparation;
mod present;
mod progress;
mod provenance;
mod queue_state;
mod readonly_storage;
mod retire;
mod source_variants;
mod storage;
pub(in crate::native) mod storage_fault;
mod texels;
pub(super) mod textures;
mod transfer;
mod world_preparation;
pub use benchmark::{CapturedPreparation, prepare_captured_pipelines};
pub use progress::ReplayProgress;

use super::{Error, Runtime};
use crate::record::Body;
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Clone, Copy, Default)]
pub(super) struct Range {
    pub address: u64,
    pub size: u64,
}

pub(super) struct Executor {
    audit: audit::Audit,
    texture_owners: crate::texture_lifetime::Owners,
    gpu: vk::GameRenderer,
    shaders: shader::ShaderService,
    native_compiler: shader::native::Compiler,
    native_fault_source: Option<[u8; 32]>,
    native_pipelines: HashMap<Vec<u8>, u64>,
    native_pipeline_counts: [u64; 2],
    native_directories: native_shader::images::Directories,
    native_constants: native_shader::constants::Constants,
    native_texel_views: HashMap<(u64, u64, u64, u64, i32), u64>,
    native_mesh_pairs:
        HashMap<([u8; 32], Option<[u8; 32]>), std::sync::Arc<shader::native::Source>>,
    native_mesh_arguments: Option<u64>,
    compute_sources: compute_source::Sources,
    graphics_sources: graphics_source::Sources,
    installed: HashMap<shader::CacheKey, u64>,
    graphics_pipelines: HashMap<Vec<u8>, u64>,
    preparation_capture_only: bool,
    pipeline_recipes: graphics::Recipes,
    preparation: Option<preparation::Screen>,
    pools: HashMap<u64, pools::Pool>,
    readonly_storage: readonly_storage::Cache,
    next_id: u64,
    program: Option<u64>,
    producer_command: Option<crate::native::provenance::Command>,
    producer_compute_key: Option<shader::CacheKey>,
    producer_native_sources: Vec<(shader::native::Stage, [u8; 32])>,
    producer_native_draw: Option<std::sync::Arc<crate::native::provenance::NativeDraw>>,
    visual_capture: Option<provenance::visual::Capture>,
    ubos: [[Range; 18]; 8],
    ssbos: [[Range; 16]; 8],
    roots: [[[u32; 64]; 8]; 8],
    storage_alignment: u32,
    faulted: bool,
    textures: HashMap<u64, textures::Texture>,
    texture_cache: textures::TextureCache,
    texture_coverage: HashMap<[u32; 14], std::sync::Arc<[std::ops::Range<usize>]>>,
    // Only eligible physical image owners, so source binds need not scan the
    // entire sampled-texture catalog to resolve deferred aliases.
    texture_residents: HashSet<u64>,
    graphics: graphics::State,
    viewport_size: [f32; 2],
    point_size: f32,
    storage_addresses: Vec<u8>,
    images: images::Images,
    bindless: bindless::Tables,
    window_origin_upper: bool,
    depth_minus_w: bool,
    queues: HashMap<u64, queue_state::QueueState>,
    pending: HashMap<u64, progress::Pending>,
    copy_strides: [u64; 2],
    counter_reports: std::collections::VecDeque<counter::Report>,
    submitted_counters: Option<counter::Submitted>,
    release_events: Vec<crate::record::SignalEvent>,
    release_epoch: Option<crate::native::ReplayEpoch>,
    recording_mode: u32,
    reported_draw: bool,
    reported_dispatch: bool,
    recorded_buffer_writebacks: Vec<pools::RecordedBufferWriteback>,
    image_writebacks: Vec<textures::ImageWriteback>,
    recorded_image_writebacks: Vec<textures::RecordedImageWriteback>,
    buffer_writebacks: Vec<pools::BufferWriteback>,
    recorded_storage_faults: Vec<storage_fault::Recorded>,
    storage_faults: Vec<storage_fault::Submitted>,
    operation_textures: Vec<u64>,
    source_observation: ::memory::CpuWriteObservation,
    source_epoch: u64,
    cpu_materialization_required: bool,
    cpu_buffer_reads: Vec<crate::native::virtual_pool::Span>,
    canonical_release_pending: bool,
    recording_budget_yield: bool,
}

impl Runtime {
    /// Called by the host during the real game run, never by a model check.
    pub fn open_renderer(&mut self, translator: &Path, cache: &Path) -> Result<(), Error> {
        self.open_renderer_on(translator, cache, &[], |_| 0)
    }

    pub fn open_renderer_on(
        &mut self,
        translator: &Path,
        cache: &Path,
        extensions: &[&str],
        create_surface: impl FnOnce(u64) -> u64,
    ) -> Result<(), Error> {
        self.open_renderer_configured_on(
            translator,
            cache,
            extensions,
            create_surface,
            || Ok(None),
            |_| Ok(()),
            false,
        )
    }

    /// Prepare real sources and retained native pipelines before guest replay.
    /// The host supplies its live window size/close state and archive discovery;
    /// preparation UI frames are explicitly not guest gameplay frames.
    pub fn open_renderer_preparing_on(
        &mut self,
        translator: &Path,
        cache: &Path,
        extensions: &[&str],
        create_surface: impl FnOnce(u64) -> u64,
        window: impl FnMut() -> Result<Option<[u32; 2]>, Error> + Send + 'static,
        prepare_sources: impl FnOnce(
            &mut dyn FnMut(usize, usize) -> Result<(), Error>,
        ) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.open_renderer_configured_on(
            translator,
            cache,
            extensions,
            create_surface,
            window,
            prepare_sources,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_renderer_configured_on(
        &mut self,
        translator: &Path,
        cache: &Path,
        extensions: &[&str],
        create_surface: impl FnOnce(u64) -> u64,
        window: impl FnMut() -> Result<Option<[u32; 2]>, Error> + Send + 'static,
        prepare_sources: impl FnOnce(
            &mut dyn FnMut(usize, usize) -> Result<(), Error>,
        ) -> Result<(), Error>,
        prepare_archives: bool,
    ) -> Result<(), Error> {
        if self.renderer.is_some() {
            return Err(Error::Argument);
        }
        self.frame_dump = super::frame_dump::FrameDump::from_env()?;
        phase_profile::initialize();
        let gpu = vk::GameRenderer::open_with_surface_cache(
            extensions,
            create_surface,
            Some(&cache.join("vulkan-pipelines")),
        )
        .map_err(Error::Renderer)?;
        self.renderer = Some(Executor::open(
            gpu,
            translator,
            cache,
            self.texture_owners.clone(),
            Box::new(window),
            prepare_sources,
            prepare_archives,
        )?);
        Ok(())
    }

    pub fn finish(&self) -> Result<(), Error> {
        self.ensure_replay_healthy()?;
        if !self.order_done(self.issued_ticket()) {
            return Err(Error::Unsupported("GPU work remains queued".into()));
        }
        match &self.renderer {
            Some(executor) if !executor.faulted && executor.pending.is_empty() => Ok(()),
            _ => Err(Error::Unsupported("no completed GPU replay".into())),
        }
    }

    pub fn finish_queue(&self, queue: u64) -> Result<(), Error> {
        self.ensure_replay_healthy()?;
        self.device_modes(queue)?;
        if !self.ticket_done(self.last_ticket(queue)) {
            return Err(Error::Unsupported("GPU queue work remains queued".into()));
        }
        self.renderer
            .as_ref()
            .ok_or_else(|| Error::Unsupported("GPU replay is not initialized".into()))?
            .queue_idle(queue)
    }

    pub(super) fn reset_queue(&mut self, queue: u64) -> Result<(), Error> {
        if let Some(mut renderer) = self.renderer.take() {
            let result = renderer.reset_queue(queue);
            self.renderer = Some(renderer);
            result?;
        }
        self.reset_counter_queue(queue)?;
        self.reset_async_queue(queue);
        self.retire_texture_candidates()
    }
}

impl Executor {
    fn open(
        mut gpu: vk::GameRenderer,
        translator: &Path,
        cache: &Path,
        texture_owners: crate::texture_lifetime::Owners,
        window: preparation::Window,
        prepare_sources: impl FnOnce(
            &mut dyn FnMut(usize, usize) -> Result<(), Error>,
        ) -> Result<(), Error>,
        prepare_archives: bool,
    ) -> Result<Self, Error> {
        let preparation_started = std::time::Instant::now();
        let capture_only = std::env::var("ZELDA_SHADER_CAPTURE_MIGRATION").as_deref() == Ok("1");
        if capture_only {
            eprintln!(
                "nvn: CAPTURE-ONLY shader migration; unresolved legacy inputs may run to capture current native provenance; NOT a readiness or performance check; remove ZELDA_SHADER_CAPTURE_MIGRATION after this capture"
            );
        } else {
            eprintln!(
                "nvn: pipeline preparation PREPARING; discovering archive programs and validating static eligibility, known dependencies and graphics recipes"
            );
        }
        let mut screen = preparation::Screen::new(window, capture_only);
        screen.show(&mut gpu, "SHADER ARCHIVES", 0, 0)?;
        prepare_sources(&mut |done, total| screen.show(&mut gpu, "SHADER ARCHIVES", done, total))?;
        let caps = gpu.compute_caps();
        eprintln!(
            "nvn: bounded physical storage loads {} (BDA + shaderInt64); subword/write/atomic operations use SSBOs",
            if gpu.buffer_device_address_supported() {
                "enabled"
            } else {
                "unavailable, using SSBOs"
            }
        );
        let mut shaders = shader::ShaderService::open(shader::ServicePaths {
            translator: translator.into(),
            cache_dir: cache.into(),
            identity: None,
        });
        shaders.set_host(shader::HostCaps {
            physical_storage: gpu.buffer_device_address_supported(),
            float64: caps.float64,
            storage_align: caps.storage_alignment,
            subgroup: shader::SubgroupSizes {
                vertex: caps.subgroup_size,
                fragment: caps.subgroup_size,
                // Native matrix lowering requires the translator's 32-lane
                // ABI. The backend pins compute to 32 when this is enabled;
                // only actual matrix shaders require full subgroups.
                compute: if caps.matrix_max_shared_memory != 0 {
                    32
                } else {
                    caps.subgroup_size
                },
            },
            gather_bits: caps.gather_bits,
        });
        // Configure before the first lookup: TKHM and the shared-memory limit
        // are part of ShaderService's translation/cache identity.
        shaders.set_matrix_host(caps.matrix_max_shared_memory);
        // Preparation is a startup boundary, not an opportunistic timeout.
        // Every known source and captured pipeline recipe must finish before
        // interactive replay. First-ever state combinations remain discoverable
        // only when the game actually supplies their render/texture answers.
        let pipeline_recipes = graphics::Recipes::open(cache)?;
        let prepared = if !prepare_archives {
            shaders
                .require_variants(&pipeline_recipes.required_variants())
                .map_err(Error::Shader)?;
            shaders
                .prepare_known_with_progress(|done, total| {
                    screen
                        .show(&mut gpu, "SHADER SOURCES", done, total)
                        .map_err(|error| {
                            shader::ServiceError::PreparationFailed(format!(
                                "preparation display: {error:?}"
                            ))
                        })
                })
                .map_err(Error::Shader)?
        } else {
            // Original sources are discovered once by the host. Native game
            // startup must not also lower/translate every source through the
            // portable service before compiling the very same guest program.
            Vec::new()
        };
        let mut native_compiler = shader::native::Compiler::default();
        native_compiler.set_directory(&cache.join("native-source"));
        let mut executor = Self {
            texture_owners,
            audit: audit::Audit::from_env()?,
            gpu,
            shaders,
            native_compiler,
            native_fault_source: storage_fault::capture_source_from_env()?,
            native_pipelines: HashMap::new(),
            native_pipeline_counts: [0; 2],
            native_directories: Default::default(),
            native_constants: Default::default(),
            native_texel_views: HashMap::new(),
            native_mesh_pairs: HashMap::new(),
            native_mesh_arguments: None,
            compute_sources: Default::default(),
            graphics_sources: Default::default(),
            installed: HashMap::new(),
            graphics_pipelines: HashMap::new(),
            preparation_capture_only: capture_only,
            pipeline_recipes,
            preparation: Some(screen),
            pools: HashMap::new(),
            readonly_storage: Default::default(),
            next_id: 0,
            program: None,
            producer_command: None,
            producer_compute_key: None,
            producer_native_sources: Vec::new(),
            producer_native_draw: None,
            visual_capture: None,
            ubos: [[Range::default(); 18]; 8],
            ssbos: [[Range::default(); 16]; 8],
            roots: [[[0; 64]; 8]; 8],
            storage_alignment: caps.storage_alignment,
            faulted: false,
            textures: HashMap::new(),
            texture_cache: Default::default(),
            texture_coverage: HashMap::new(),
            texture_residents: HashSet::new(),
            graphics: graphics::State::default(),
            viewport_size: [0.; 2],
            point_size: 1.,
            storage_addresses: vec![0; storage_fault::SUPPORT_BYTES],
            images: images::Images::default(),
            bindless: Default::default(),
            window_origin_upper: false,
            depth_minus_w: true,
            queues: HashMap::new(),
            pending: HashMap::new(),
            copy_strides: [0; 2],
            counter_reports: Default::default(),
            submitted_counters: None,
            release_events: Vec::new(),
            release_epoch: None,
            recording_mode: 0,
            reported_draw: false,
            reported_dispatch: false,
            recorded_buffer_writebacks: Vec::new(),
            image_writebacks: Vec::new(),
            recorded_image_writebacks: Vec::new(),
            buffer_writebacks: Vec::new(),
            recorded_storage_faults: Vec::new(),
            storage_faults: Vec::new(),
            operation_textures: Vec::new(),
            source_observation: Default::default(),
            source_epoch: 0,
            cpu_materialization_required: false,
            cpu_buffer_reads: Vec::new(),
            canonical_release_pending: false,
            recording_budget_yield: false,
        };
        executor.preparation_progress("NATIVE HELPERS", 0, 1)?;
        executor
            .gpu
            .prepare_builtin_pipelines()
            .map_err(Error::Renderer)?;
        executor.preparation_progress("NATIVE HELPERS", 1, 1)?;
        executor
            .gpu
            .begin_pipeline_preparation()
            .map_err(Error::Renderer)?;
        let preparation = (|| {
            executor.prepare_compute(prepared)?;
            if prepare_archives {
                executor.prepare_archive_native(&cache.join("native-source"))?;
            } else {
                eprintln!(
                    "nvn: archive native preparation not requested by captured-only renderer entry; whole-world coverage not claimed"
                );
            }
            if !prepare_archives {
                executor.prepare_graphics_recipes()?;
            }
            Ok(())
        })();
        executor.shaders.finish_preparation();
        executor.gpu.finish_pipeline_preparation();
        preparation?;
        let count = executor.installed.len()
            + executor.graphics_pipelines.len()
            + executor.native_pipelines.len();
        if capture_only {
            eprintln!(
                "nvn: CAPTURE-ONLY migration active compute={} graphics={} elapsed_ms={}; recording live current inputs/recipes; NOT READY and not performance acceptance; unresolved legacy dependencies remain preserved",
                executor.installed.len(),
                executor.graphics_pipelines.len(),
                preparation_started.elapsed().as_millis()
            );
            executor.preparation_progress("CAPTURE ACTIVE", count, count)?;
        } else {
            eprintln!(
                "nvn: pipeline preparation finished portable_compute={} portable_graphics={} original_ampere={} elapsed_ms={}; source-independent native pipelines retained; live typed specializations and reported compiler gaps are not whole-game readiness",
                executor.installed.len(),
                executor.graphics_pipelines.len(),
                executor.native_pipelines.len(),
                preparation_started.elapsed().as_millis()
            );
            executor.preparation_progress("READY", count, count)?;
        }
        if let Some(screen) = executor.preparation.take() {
            screen.finish(&mut executor.gpu)?;
        }
        Ok(executor)
    }

    fn id(&mut self) -> Result<u64, Error> {
        self.next_id = self.next_id.checked_add(1).ok_or(Error::Argument)?;
        Ok(self.next_id)
    }

    fn command(&mut self, runtime: &Runtime, command: &Body) -> Result<(), Error> {
        self.operation_textures.clear();
        if matches!(
            command,
            Body::Barrier(_)
                | Body::CopyB2B(_)
                | Body::ClearBuf(_)
                | Body::UpdateUb(_)
                | Body::CopyB2T(_)
                | Body::CopyT2B(_)
                | Body::ClearTex(_)
        ) {
            self.begin_source_observation(runtime);
        }
        if let Body::BindState(bind) = command {
            if bind.kind == crate::record::BindStateKind::RecordingMode {
                let mode = u32::from_le_bytes(bind.bytes[..4].try_into().unwrap());
                if mode > 4 {
                    return Err(Error::Argument);
                }
                if mode != self.recording_mode {
                    // Engine transitions order GPU work without a host wait.
                    self.gpu.synchronize_engines().map_err(Error::Renderer)?;
                    self.recording_mode = mode;
                }
                return Ok(());
            }
        }
        if self.counter_command(runtime, command)? {
            return Ok(());
        }
        if self.buffer_transfer_command(runtime, command)? {
            return Ok(());
        }
        if self.transfer_command(runtime, command)? {
            return Ok(());
        }
        if self.graphics_command(runtime, command)? {
            return Ok(());
        }
        match command {
            Body::Begin | Body::End | Body::Barrier(_) => {}
            Body::BindProgram(binding) => {
                if binding.stages & (1 << 5) != 0 {
                    self.program = Some(binding.program.value());
                }
                if binding.stages & !(1 << 5) != 0 {
                    return Err(Error::Unsupported("graphics stage binding".into()));
                }
            }
            Body::BindUbo(binding) => self.bind(binding, false)?,
            Body::BindSsbo(binding) => self.bind(binding, true)?,
            Body::SetTexPool(pool) => self.images.texture_pool = Some(pool.pool),
            Body::SetSampPool(pool) => self.images.sampler_pool = Some(pool.pool),
            Body::BindTex(binding) => self.bind_handles(binding, false, false)?,
            Body::BindImg(binding) => self.bind_handles(binding, true, false)?,
            Body::BindSamp(binding) => self.bind_handles(binding, false, true)?,
            Body::Dispatch(dispatch) => {
                let groups = [dispatch.x, dispatch.y, dispatch.z].map(u32::try_from);
                let _step = self.compute(
                    runtime,
                    [
                        groups[0].map_err(|_| Error::Argument)?,
                        groups[1].map_err(|_| Error::Argument)?,
                        groups[2].map_err(|_| Error::Argument)?,
                    ],
                )?;
            }
            Body::DispatchInd(dispatch) => {
                let _step = self.compute_indirect(runtime, dispatch.indirect.value())?;
            }
            Body::PushConst(push) => {
                let table = usize::try_from(push.table).map_err(|_| Error::Argument)?;
                let offset = usize::try_from(push.offset).map_err(|_| Error::Argument)? / 4;
                let count = usize::try_from(push.bytes).map_err(|_| Error::Argument)? / 4;
                let crate::record::Operand::Immediate(words) = &push.words else {
                    return Err(Error::Unsupported("deferred push was not prepared".into()));
                };
                let stages: &[usize] = if push.compute {
                    &[5]
                } else {
                    &[0, 1, 2, 3, 4, 6, 7]
                };
                for &stage in stages {
                    self.roots[stage]
                        .get_mut(table)
                        .and_then(|root| root.get_mut(offset..offset + count))
                        .ok_or(Error::Argument)?
                        .copy_from_slice(&words[..count]);
                }
            }
            other => {
                return Err(Error::Unsupported(format!(
                    "GPU opcode {}",
                    other.op().name()
                )));
            }
        }
        Ok(())
    }
}
