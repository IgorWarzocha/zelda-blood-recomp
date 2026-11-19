//! GPU recording and submission behind asynchronous guest queues. Physical and
//! canonical completion is owned independently; ordinary operations do not wait.
mod answers;
mod audit;
mod backing_index;
pub(in crate::native) mod binding_arrays;
mod bindings;
mod blit;
mod buffer_inputs;
mod buffer_transfer;
mod buffer_visibility;
pub(in crate::native) mod canonical;
mod comparison;
mod compute;
pub(in crate::native) mod counter;
mod coverage;
mod descriptors;
mod events;
mod graphics;
mod image_consumer;
mod image_receipt;
mod images;
mod indirect;
mod initialization;
mod live_compilation;
pub(in crate::native) mod native_shader;
mod operation_textures;
pub(super) mod phase_profile;
pub(in crate::native) mod pools;
mod preparation;
mod present;
mod progress;
mod provenance;
mod queue_state;
mod readonly_storage;
mod registers;
mod retire;
mod scene;
mod staging;
mod startup;
pub(in crate::native) mod storage_fault;
mod texels;
pub(super) mod textures;
mod transfer;
mod visibility_textures;
mod workload;
mod world_preparation;
pub use progress::ReplayProgress;
pub(in crate::native) use staging::{RecordedFaults, SubmittedReplayParts};
pub(in crate::native) use visibility_textures::VisibilityTextures;
pub use world_preparation::{
    CpuPreparationReport, CpuPreparationTarget, NativePreparationScope, native_preparation_worker,
    prepare_native_cpu, stream_native_cpu,
};

use super::fast_map::FastMap;
use super::{Error, Runtime};
use crate::record::Body;

#[derive(Clone, Copy, Default)]
pub(super) struct Range {
    pub address: u64,
    pub size: u64,
}

pub(super) struct Executor {
    audit: audit::Audit,
    texture_owners: crate::texture_lifetime::Owners,
    // Join driver creation before renderer-owned objects are torn down.
    native_pipelines: native_shader::pipeline::Pipelines,
    gpu: vk::GameRenderer,
    native_compiler: shader::native::Compiler,
    native_cold_compiler: world_preparation::LiveCompiler,
    native_compute_recipes: native_shader::recipes::Recipes,
    native_fault_source: Option<[u8; 32]>,
    native_products: native_shader::metadata::Products,
    native_scalar_bounds: native_shader::ScalarBounds,
    native_fault_mappings: storage_fault::NativeMappings,
    native_input_admission: native_shader::Admission,
    buffer_inputs: buffer_inputs::Inputs,
    native_draw_recipes: graphics::NativeRecipes,
    native_index_bounds: graphics::IndexBounds,
    native_pipeline_counts: [u64; 2],
    native_directories: native_shader::images::Directories,
    native_image_plans: native_shader::images::Plans,
    native_constants: native_shader::constants::Constants,
    native_texel_views: FastMap<(u64, u64, u64, u64, i32), u64>,
    native_mesh_pairs:
        FastMap<([u8; 32], Option<[u8; 32]>), std::sync::Arc<shader::native::Source>>,
    native_mesh_arguments: Option<u64>,
    preparation_capture_only: bool,
    preparation: Option<preparation::Screen>,
    pools: pools::Registry,
    readonly_storage: readonly_storage::Cache,
    native_pointer_reads: native_shader::PointerReads,
    next_id: u64,
    program: Option<u64>,
    producer_command: Option<crate::native::provenance::Command>,
    producer_compute_key: Option<shader::CacheKey>,
    producer_native_sources: Vec<(shader::native::Stage, [u8; 32])>,
    producer_native_pipeline: Option<std::sync::Arc<crate::native::provenance::NativePipeline>>,
    visual_capture: Option<provenance::visual::Capture>,
    ubos: Box<[[Range; 18]; 8]>,
    ssbos: Box<[[Range; 16]; 8]>,
    roots: Box<[[[u32; 64]; 8]; 8]>,
    native_bank_bytes: native_shader::BankBytes,
    storage_alignment: u32,
    faulted: bool,
    textures: textures::Registry,
    texture_cache: textures::TextureCache,
    texture_coverage: FastMap<[u32; 14], std::sync::Arc<[std::ops::Range<usize>]>>,
    // Only eligible physical image owners, so source binds need not scan the
    // entire sampled-texture catalog to resolve deferred aliases.
    texture_residents: backing_index::BackingIndex,
    bridge_scratch: textures::resident::Scratch,
    graphics: graphics::State,
    scene: scene::State,
    images: images::Images,
    window_origin_upper: bool,
    depth_minus_w: bool,
    queues: FastMap<u64, queue_state::QueueState>,
    pending: FastMap<u64, progress::Pending>,
    image_consumers: image_consumer::Consumers,
    command_cursor: Option<image_consumer::CommandKey>,
    queued_input_scope: Option<pools::InputScope>,
    preparing_image_consumer: bool,
    copy_strides: [u64; 2],
    counter_reports: std::collections::VecDeque<counter::Report>,
    submitted_counters: Vec<counter::Submitted>,
    release_events: Vec<crate::record::SignalEvent>,
    release_epoch: Option<crate::native::ReplayEpoch>,
    recording_mode: u32,
    reported_draw: bool,
    reported_dispatch: bool,
    recorded_publications: canonical::Recorded,
    publications: Vec<canonical::Publication>,
    recorded_storage_faults: Vec<storage_fault::Recorded>,
    storage_faults: Vec<storage_fault::Submitted>,
    operation_textures: operation_textures::OperationTextures,
    source_observation: ::memory::CpuWriteObservation,
    source_epoch: u64,
    cpu_materialization_required: bool,
    cpu_buffer_reads: Vec<crate::native::virtual_pool::Span>,
    canonical_release_pending: bool,
    recording_budget_yield: Option<&'static str>,
    /// Set once this command has recorded its guest GPU operation. Later
    /// materialize must not suspend, or the operation would be issued again.
    guest_operation_recorded: bool,
    /// Post-operation canonical snapshots block the queue after this command
    /// commits, instead of waiting for hardware on the recording thread.
    canonical_pause: Option<crate::native::ReplayEpoch>,
    deferred_textures: VisibilityTextures,
    workload: workload::Workload,
}

impl Runtime {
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
    fn id(&mut self) -> Result<u64, Error> {
        self.next_id = self.next_id.checked_add(1).ok_or(Error::Argument)?;
        Ok(self.next_id)
    }

    fn command(
        &mut self,
        runtime: &Runtime,
        command: &Body,
        launch: Option<&crate::recording::Launch>,
    ) -> Result<(), Error> {
        self.guest_operation_recorded = false;
        self.canonical_pause = None;
        self.clear_operation_textures();
        if let Some(launch) = launch {
            self.native_draw_recipes.note_tape_launch();
            use crate::recording::Launch::*;
            return match launch {
                Normalized(draw_stream::Launch::Draw(draw)) => {
                    self.linked_draw(runtime, command, draw)
                }
                Normalized(draw_stream::Launch::Dispatch(groups)) => {
                    self.compute(runtime, *groups).map(|_| ())
                }
                Normalized(draw_stream::Launch::Invalid) => Err(Error::Argument),
                IndexedIndirect(draw) => self.indexed_indirect(runtime, command, draw),
                Mesh(draw) => self.graphics_mesh(runtime, draw),
                MeshIndirect(draw) => self.graphics_mesh_indirect(runtime, draw),
                DispatchIndirect(address) => self.compute_indirect(runtime, *address).map(|_| ()),
            };
        }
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
        match command {
            Body::Barrier(_) => {}
            Body::ResetCounter(_) | Body::ReportCounter(_) => {
                self.counter_command(runtime, command)?
            }
            Body::CopyB2B(_) | Body::ClearBuf(_) | Body::UpdateUb(_) => {
                self.buffer_transfer_command(runtime, command)?
            }
            Body::CopyStride(_)
            | Body::CopyB2T(_)
            | Body::CopyT2B(_)
            | Body::CopyT2T(_)
            | Body::ClearTex(_) => self.transfer_command(runtime, command)?,
            Body::ClearColor(clear) => self.graphics_clear_color(runtime, clear)?,
            Body::ClearDs(clear) => self.graphics_clear_depth(runtime, clear)?,
            Body::DiscardColor(index) => self.graphics_discard(runtime, Some(*index))?,
            Body::DiscardDs => self.graphics_discard(runtime, None)?,
            binding => self.apply_binding(runtime, binding)?,
        }
        Ok(())
    }
}
