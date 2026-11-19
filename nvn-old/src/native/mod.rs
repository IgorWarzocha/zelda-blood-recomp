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
mod dispatch;
pub use dispatch::Route;
mod events;
mod fast_map;
mod frame_dump;
mod interval_tree;
mod lifecycle;
mod lifetime;
mod memory;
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
mod session;
pub use session::DeviceSession;
use session::{DeviceOwners, Phase};
mod source_receipt;
mod state;
mod texture;
mod texture_region;
mod texture_view;
mod virtual_pool;
mod window;
pub use cpu_calls::{CpuApi, RecordCall, cpu_value_ranges};
pub use present::{AfterPresent, BeforePresent, PresentOverlay, PresentTimings};
pub use replay::PreparationScreen;
pub use replay::ReplayProgress;
pub use replay::phase_profile::first_displayed_present_time;
pub use replay::{
    CpuPreparationReport, CpuPreparationTarget, NativePreparationScope, native_preparation_worker,
    prepare_native_cpu, stream_native_cpu,
};
pub use vk::SceneSettings;
pub use vk::install_host_overlay_hooks;
pub mod astc;
pub use nvn::guest_layout as texture_layout;

use crate::Recordings;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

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
    session: DeviceSession,
    next_program: u64,
    live_textures: HashMap<u64, crate::texture_lifetime::Leases>,
    asynchronous: asynchronous::Scheduler,
}
impl std::ops::Deref for Runtime {
    type Target = DeviceSession;
    fn deref(&self) -> &DeviceSession {
        &self.session
    }
}
impl std::ops::DerefMut for Runtime {
    fn deref_mut(&mut self) -> &mut DeviceSession {
        &mut self.session
    }
}
impl Runtime {
    pub fn new(memory: Arc<Mutex<::memory::AddressSpace>>) -> Self {
        Self {
            session: DeviceSession::new(Arc::new(DeviceOwners::new(memory)), Phase::Frontend),
            next_program: 0,
            live_textures: Default::default(),
            asynchronous: Default::default(),
        }
    }
    pub fn cpu_api(&self) -> CpuApi {
        self.shared.cpu_api.clone()
    }

    pub fn set_window_extent(&mut self, width: u32, height: u32) -> Result<(), Error> {
        if width == 0 || height == 0 {
            return Err(Error::Argument);
        }
        self.window_extent = Some([width, height]);
        Ok(())
    }

    pub fn resume(&mut self, resume: Resume, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        match resume {
            Resume::Done => Ok(Outcome::Done),
            Resume::EndRecording(address) => {
                let handle = self.shared.commands.with(address, |command| {
                    command
                        .end_recording(&self.shared.recordings, |_, _| {})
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
