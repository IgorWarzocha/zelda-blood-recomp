//! Native guest bridge. The host executes returned callbacks without holding
//! its runtime lock, then resumes the suspended operation. Guest callbacks may
//! reenter this runtime to supply command/control memory.

mod admin;
mod asynchronous;
mod command_mode;
mod command_store;
mod commands;
mod constant_window;
mod cpu_calls;
mod descriptor;
mod descriptor_slot;
mod device;
mod events;
mod fast_map;
mod frame_dump;
mod interval_tree;
mod lifecycle;
mod lifetime;
mod memory;
mod names;
mod objects;
mod present;
mod program;
mod program_builder;
mod program_data;
mod program_load;
mod provenance;
mod query;
mod queue;
mod range_versions;
mod record;
mod record_arrays;
mod record_counter;
mod record_event;
mod record_float;
mod record_handles;
mod record_hints;
mod record_immediate;
mod record_memory;
mod record_multi;
mod record_operands;
mod record_state;
mod record_stream;
mod record_texture;
mod record_transfer;
mod replay;
mod replay_catalog;
pub use asynchronous::{
    CompletionResult, CompletionWork, CpuAccess, CpuAccessReservations, CpuVisibilityAdmission,
    CpuVisibilityRelease, PreparationAnalysis, PreparationAnalyzed, PreparationCompletion,
    PreparationWork, ReplayCompletion, ReplayEpoch, ReplayWork, ShutdownCompletion, ShutdownWork,
    VisibilityCompletion, VisibilityWork,
};
mod sampler;
mod source_receipt;
mod state;
mod texture;
mod texture_region;
mod texture_view;
mod virtual_pool;
mod window;
pub use cpu_calls::{CpuApi, cpu_operand_ranges};
pub use present::{AfterPresent, BeforePresent, PresentOverlay, PresentTimings};
pub use replay::ReplayProgress;
pub use replay::phase_profile::first_displayed_present_time;
pub use replay::{
    CpuPreparationReport, CpuPreparationTarget, NativePreparationScope, native_preparation_worker,
    prepare_native_cpu, stream_native_cpu,
};
pub use vk::SceneSettings;
pub use vk::install_host_overlay_hooks;
pub mod astc;
pub mod texture_layout;

use crate::Recordings;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

pub use names::PROCEDURES;

#[derive(Clone, Debug)]
pub enum Error {
    Context {
        operation: String,
        source: Box<Error>,
    },
    Unsupported(String),
    Memory {
        address: u64,
        size: usize,
    },
    ConcurrentWrite {
        address: u64,
        size: usize,
    },
    /// Internal replay cut, never a failed GPU command or a CPU wait.
    ReplayDependency(ReplayEpoch, &'static std::panic::Location<'static>),
    /// Code preparation owns no guest command or renderer loan while pending.
    NativeCompilationPending(std::sync::Arc<std::sync::atomic::AtomicBool>),
    Object(u64),
    Argument,
    Recording(crate::RecordError),
    Renderer(vk::Error),
    PresentHook(String),
    FrameDump(String),
}

impl Error {
    pub(super) fn native_compilation_pending(
        &self,
    ) -> Option<&std::sync::Arc<std::sync::atomic::AtomicBool>> {
        match self {
            Self::NativeCompilationPending(ready) => Some(ready),
            Self::Context { source, .. } => source.native_compilation_pending(),
            _ => None,
        }
    }

    pub(super) fn replay_dependency(&self) -> Option<ReplayEpoch> {
        self.replay_dependency_site().map(|(epoch, _)| epoch)
    }

    #[track_caller]
    pub(super) fn blocked_on_replay(epoch: ReplayEpoch) -> Self {
        Self::ReplayDependency(epoch, std::panic::Location::caller())
    }

    pub(super) fn replay_dependency_site(
        &self,
    ) -> Option<(ReplayEpoch, &'static std::panic::Location<'static>)> {
        match self {
            Self::ReplayDependency(epoch, site) => Some((*epoch, *site)),
            Self::Context { source, .. } => source.replay_dependency_site(),
            _ => None,
        }
    }
    pub(super) fn renderer_failure(&self) -> bool {
        match self {
            Self::Renderer(_) => true,
            Self::Context { source, .. } => source.renderer_failure(),
            _ => false,
        }
    }
    pub(super) fn context(self, operation: impl Into<String>) -> Self {
        Self::Context {
            operation: operation.into(),
            source: Box::new(self),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Done,
    EndRecording(u64),
}

#[derive(Debug)]
pub enum Outcome {
    Done,
    Callback {
        address: u64,
        args: [u64; 4],
        resume: Resume,
    },
    Finish {
        queue: u64,
    },
    /// Owned records already retained; only CPU-visible deferred sources
    /// require these exact producer waits before final guest-thread capture.
    Prepare {
        id: u64,
        waits: Vec<u64>,
    },
    /// Explicit CPU sync wait, never a queue's recorded event wait.
    Wait {
        ticket: u64,
        timeout_ns: u64,
        success: u64,
    },
}

pub struct Runtime {
    memory: Arc<Mutex<::memory::AddressSpace>>,
    commands: command_store::CommandStore,
    recordings: Recordings,
    objects: HashMap<u64, objects::Object>,
    programs: replay_catalog::Catalog<u64, program::Program>,
    next_program: u64,
    // Renderer loans move this unique handle, never the executor's large
    // register/state arrays. Keep the allocation through every return path.
    renderer: Option<Box<replay::Executor>>,
    textures: replay_catalog::Catalog<u64, texture::Texture>,
    descriptors: replay_catalog::Catalog<descriptor_slot::Key, descriptor_slot::Registration>,
    present_hooks: Option<(BeforePresent, AfterPresent)>,
    window_extent: Option<[u32; 2]>,
    replay_ns: u64,
    replayed_submissions: BTreeSet<u64>,
    replay_frontier: u64,
    live_textures: HashMap<u64, crate::texture_lifetime::Leases>,
    texture_owners: crate::texture_lifetime::Owners,
    cpu_api: CpuApi,
    virtual_pools: Arc<std::sync::RwLock<virtual_pool::Pools>>,
    asynchronous: asynchronous::Scheduler,
    frame_dump: Option<frame_dump::FrameDump>,
    canonical_completion: bool,
    canonical_source_ticket: Option<u64>,
    replay_recording: bool,
    /// CPU visibility records its prefix, then the completion worker waits.
    defer_canonical_publication: bool,
}

impl Runtime {
    pub fn new(memory: Arc<Mutex<::memory::AddressSpace>>) -> Self {
        let recordings = Recordings::new();
        let texture_owners = recordings.texture_owners.clone();
        let commands = command_store::CommandStore::default();
        Self {
            texture_owners,
            cpu_api: CpuApi::new(memory.clone(), commands.clone()),
            memory,
            commands,
            recordings,
            objects: HashMap::new(),
            programs: Default::default(),
            next_program: 0,
            renderer: None,
            textures: Default::default(),
            descriptors: Default::default(),
            present_hooks: None,
            window_extent: None,
            replay_ns: 0,
            replayed_submissions: BTreeSet::new(),
            replay_frontier: 0,
            live_textures: HashMap::new(),
            virtual_pools: Default::default(),
            asynchronous: Default::default(),
            frame_dump: None,
            canonical_completion: false,
            canonical_source_ticket: None,
            replay_recording: false,
            defer_canonical_publication: false,
        }
    }

    pub fn procedures() -> &'static [&'static str] {
        PROCEDURES
    }

    pub fn cpu_api(&self) -> CpuApi {
        self.cpu_api.clone()
    }

    pub fn set_window_extent(&mut self, width: u32, height: u32) -> Result<(), Error> {
        if width == 0 || height == 0 {
            return Err(Error::Argument);
        }
        self.window_extent = Some([width, height]);
        Ok(())
    }

    pub fn invoke(&mut self, name: &str, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        if self.preparation_blocks_call(name) {
            return Err(Error::Unsupported(format!(
                "{name} requires input capture admission"
            )));
        }
        if self.frontend_replay_barrier(name, cpu)?.is_some() {
            return Err(Error::Unsupported(format!(
                "{name} requires renderer epoch admission"
            )));
        }
        let packaged_texture = name == "nvnTextureInitialize"
            && u64::from_le_bytes(
                self.read(cpu.x[1].checked_add(80).ok_or(Error::Argument)?, 8)?
                    .try_into()
                    .unwrap(),
            ) != 0;
        if packaged_texture
            || matches!(
                name,
                "nvnTextureWriteTexels"
                    | "nvnTextureWriteTexelsStrided"
                    | "nvnTextureFlushTexels"
                    | "nvnTextureInvalidateTexels"
                    | "nvnMemoryPoolInitialize"
                    | "nvnMemoryPoolMapVirtual"
                    | "nvnMemoryPoolFinalize"
                    | "nvnMemoryPoolFlushMappedRange"
                    | "nvnBufferFlushMappedRange"
            )
        {
            self.publish_cpu_sources();
        }
        let pool_object = cpu.x[0];
        let replaced_pool = if matches!(name, "nvnMemoryPoolInitialize" | "nvnMemoryPoolFinalize") {
            self.pool_info(pool_object).ok()
        } else {
            None
        };
        if let Some(outcome) = self.pool_api(name, cpu)? {
            if let Some(old) = replaced_pool {
                if !self
                    .pool_info(pool_object)
                    .is_ok_and(|new| new.serial == old.serial)
                {
                    self.retire_pool_descriptors(old)?;
                }
            }
            return Ok(outcome);
        }
        if let Some(outcome) = self.admin(name, cpu)? {
            return Ok(outcome);
        }
        if let Some(outcome) = self.texture_region_api(name, cpu)? {
            return Ok(outcome);
        }
        if let Some(outcome) = self.query(name, cpu)? {
            return Ok(outcome);
        }
        if let Some(outcome) = self.event_api(name, cpu)? {
            return Ok(outcome);
        }
        if name.starts_with("nvnCommandBuffer") {
            return self.command(name, cpu);
        }
        if name.starts_with("nvnProgramBuilder") || name == "nvnProgramInitializeFromBuilder" {
            return self.program_builder(name, cpu);
        }
        if name.starts_with("nvnProgram") {
            return self.program(name, cpu);
        }
        if name.starts_with("nvnWindow") {
            return self.window(name, cpu);
        }
        if name.starts_with("nvnSampler") && !name.starts_with("nvnSamplerPool") {
            return self.sampler(name, cpu);
        }
        if name.starts_with("nvnTexturePool")
            || name.starts_with("nvnSamplerPool")
            || matches!(
                name,
                "nvnDeviceGetTextureHandle"
                    | "nvnDeviceGetImageHandle"
                    | "nvnDeviceGetTexelFetchHandle"
            )
        {
            return self.descriptor(name, cpu);
        }
        if name.starts_with("nvnTextureView") {
            return self.texture_view(name, cpu);
        }
        if name.starts_with("nvnTexture") && !name.starts_with("nvnTexturePool") {
            return self.texture(name, cpu);
        }
        if name.contains("StateSet") {
            return self.state_object(name, cpu);
        }
        match name {
            "nvnQueueSubmitCommands" => self.submit(cpu),
            "nvnQueuePresentTexture" => self.present(cpu),
            "nvnQueueFinish" => Ok(Outcome::Finish { queue: cpu.x[0] }),
            name if name.starts_with("nvnQueue") || name.starts_with("nvnSync") => {
                self.queue(name, cpu)
            }
            name if name.starts_with("nvnDevice") => self.device(name, cpu),
            _ => self.object(name, cpu),
        }
    }

    pub fn resume(&mut self, resume: Resume, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        match resume {
            Resume::Done => Ok(Outcome::Done),
            Resume::EndRecording(address) => {
                let handle = self.commands.with(address, |command| {
                    command
                        .end_recording(&self.recordings, |_, _| {})
                        .map_err(Error::Recording)
                })?;
                self.write(
                    address.checked_add(4).ok_or(Error::Argument)?,
                    &0u32.to_le_bytes(),
                )?;
                cpu.x[0] = handle.value();
                Ok(Outcome::Done)
            }
        }
    }
}
