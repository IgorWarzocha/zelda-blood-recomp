//! One device owns the guest address space, published objects and coherence
//! services from first API call through the last physical completion.
use super::*;
pub(super) struct DeviceOwners {
    pub memory: Arc<Mutex<::memory::AddressSpace>>,
    pub commands: command_store::CommandStore,
    pub recordings: Recordings,
    pub programs: replay_catalog::Catalog<u64, program::Program>,
    pub textures: replay_catalog::Catalog<u64, texture::Texture>,
    pub descriptors: replay_catalog::Catalog<descriptor_slot::Key, descriptor_slot::Registration>,
    pub texture_owners: crate::texture_lifetime::Owners,
    pub cpu_api: CpuApi,
    pub virtual_pools: std::sync::RwLock<virtual_pool::Pools>,
    pub sync: asynchronous::Services,
}
impl DeviceOwners {
    pub fn new(memory: Arc<Mutex<::memory::AddressSpace>>) -> Self {
        let recordings = Recordings::new();
        let texture_owners = Default::default();
        let commands = command_store::CommandStore::default();
        let cpu_api = CpuApi::new(memory.clone(), commands.clone());
        Self {
            memory,
            recordings,
            texture_owners,
            commands,
            cpu_api,
            programs: Default::default(),
            textures: Default::default(),
            descriptors: Default::default(),
            virtual_pools: Default::default(),
            sync: Default::default(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Frontend,
    Capture,
    Recording,
    Completion(u64),
    Visibility { deferred: bool },
    Shutdown,
}
impl Phase {
    pub fn recording(self) -> bool {
        matches!(self, Self::Recording)
    }
    pub fn canonical(self) -> bool {
        matches!(
            self,
            Self::Completion(_) | Self::Visibility { .. } | Self::Shutdown
        )
    }
    pub fn deferred(self) -> bool {
        matches!(self, Self::Visibility { deferred: true })
    }
    pub fn source_ticket(self) -> Option<u64> {
        if let Self::Completion(source) = self {
            Some(source)
        } else {
            None
        }
    }
}
/// A worker can use the shared device and its own renderer loan, never a
/// shadow queue scheduler or a second frontend object registry.
pub struct DeviceSession {
    pub(super) shared: Arc<DeviceOwners>,
    pub(super) phase: Phase,
    pub(super) loan_epoch: Option<ReplayEpoch>,
    pub(super) renderer: Option<Box<replay::Executor>>,
    pub(super) present_hooks: Option<(BeforePresent, AfterPresent)>,
    pub(super) window_extent: Option<[u32; 2]>,
    pub(super) replay_ns: u64,
    pub(super) frame_dump: Option<frame_dump::FrameDump>,
    pub(super) reclamation_generation: u64,
    pub(super) present_result: Option<present::Pending>,
    pub(super) recorded_faults: Vec<Arc<Mutex<replay::RecordedFaults>>>,
}
impl DeviceSession {
    pub(super) fn new(shared: Arc<DeviceOwners>, phase: Phase) -> Self {
        Self {
            shared,
            phase,
            loan_epoch: None,
            renderer: None,
            present_hooks: None,
            window_extent: None,
            replay_ns: 0,
            frame_dump: None,
            reclamation_generation: 0,
            present_result: None,
            recorded_faults: Vec::new(),
        }
    }
    pub(super) fn worker(&self, phase: Phase) -> Self {
        let mut worker = Self::new(self.shared.clone(), phase);
        worker.reclamation_generation = self.reclamation_generation;
        worker
    }
}
