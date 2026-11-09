//! Public shader service.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::lowerer::Lowerer;

use super::error::{AsyncLookup, ServiceCounts, ServiceError, ServicePaths};
use super::input::resolve_identity;
use super::resolve::resolve;
use super::state::{self, Shared, State};
use crate::identity;
use crate::types::{CONTROL_BYTES, InputId, ShaderRequest, TranslatedShader};

/// Shader service. Host setters are recorded and, when they are not the
/// translator defaults, folded into the cache identity.
pub struct ShaderService {
    shared: Arc<Shared>,
}

impl Default for ShaderService {
    fn default() -> Self {
        Self::new()
    }
}

impl ShaderService {
    pub fn new() -> Self {
        Self::open(ServicePaths {
            translator: PathBuf::new(),
            cache_dir: PathBuf::new(),
            identity: Some("00".repeat(32)),
        })
    }

    pub fn open(paths: ServicePaths) -> Self {
        let identity = resolve_identity(&paths);
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                host: None,
                host_applied: false,
                geometry_subgroup: None,
                matrix_max_shared: None,
                identity,
                cache_dir: paths.cache_dir,
                activity: false,
                host_fault: None,
                cache: HashMap::new(),
                uses: HashMap::new(),
                failed: HashSet::new(),
                lowerer: Lowerer::new(paths.translator),
                translated: 0,
                failures: 0,
                async_done: 0,
                queue: VecDeque::new(),
                waits: HashMap::new(),
                worker: None,
                shutdown: false,
            }),
            work: Condvar::new(),
            done: Condvar::new(),
        });
        Self { shared }
    }

    pub fn set_host(&mut self, caps: crate::types::HostCaps) {
        let mut state = self.guard();
        if state.host_applied {
            return;
        }
        state.host_applied = true;
        state.host = Some(caps);
        let plain = caps.float64
            && caps.storage_align == 0
            && caps.subgroup.vertex == 32
            && caps.subgroup.fragment == 32
            && caps.subgroup.compute == 32
            && caps.gather_bits == 0;
        if !plain {
            identity::fold_host(&mut state.identity, &caps);
        }
    }

    pub fn set_geometry_host(&mut self, subgroup: u32) {
        let mut state = self.guard();
        if state.geometry_subgroup == Some(subgroup) {
            return;
        }
        if !subgroup.is_power_of_two() || state.geometry_subgroup.is_some() || state.activity {
            state.host_fault = Some(ServiceError::HostContract);
            return;
        }
        state.geometry_subgroup = Some(subgroup);
        if subgroup != 32 {
            identity::fold_tag(&mut state.identity, b"TKHG", subgroup);
        }
    }

    /// `0` disables the native cooperative-matrix contract and does not change cache keys.
    pub fn set_matrix_host(&mut self, max_shared_memory: u32) {
        let mut state = self.guard();
        if state.matrix_max_shared == Some(max_shared_memory) {
            return;
        }
        let current = state.matrix_max_shared.unwrap_or(0);
        if current == max_shared_memory {
            state.matrix_max_shared = Some(max_shared_memory);
            return;
        }
        if current != 0 || state.activity {
            state.host_fault = Some(ServiceError::HostContract);
            return;
        }
        state.matrix_max_shared = Some(max_shared_memory);
        if max_shared_memory != 0 {
            identity::fold_tag(&mut state.identity, b"TKHM", max_shared_memory);
        }
    }

    pub fn host(&self) -> Option<crate::types::HostCaps> {
        self.guard().host
    }

    pub fn geometry_subgroup(&self) -> Option<u32> {
        self.guard().geometry_subgroup
    }

    pub fn matrix_max_shared(&self) -> Option<u32> {
        self.guard().matrix_max_shared
    }

    pub fn get(&mut self, request: &ShaderRequest<'_>) -> Result<TranslatedShader, ServiceError> {
        self.gate(request)?;
        let mut state = self.guard();
        resolve(&mut state, request).map(|outcome| outcome.shader())
    }

    pub fn get_async(&mut self, request: &ShaderRequest<'_>) -> Result<AsyncLookup, ServiceError> {
        self.gate(request)?;
        super::lookup::enqueue(&self.shared, request)
    }

    pub fn await_shader(
        &mut self,
        request: &ShaderRequest<'_>,
    ) -> Result<TranslatedShader, ServiceError> {
        if let AsyncLookup::Ready(shader) = self.get_async(request)? {
            return Ok(shader);
        }
        super::lookup::promote(&self.shared, request)?;
        self.get(request)
    }

    /// Load by input id. `translate` asks for a miss to be translated from a stored `.in`.
    pub fn load_input(
        &mut self,
        id: InputId,
        translate: bool,
    ) -> Result<Option<TranslatedShader>, ServiceError> {
        super::lookup::by_input(&mut self.guard(), id, translate)
    }

    pub fn counts(&self) -> ServiceCounts {
        let state = self.guard();
        ServiceCounts {
            keys: state.cache.len() as u64,
            translated: state.translated,
            async_done: state.async_done,
            failures: state.failures,
        }
    }

    fn gate(&self, request: &ShaderRequest<'_>) -> Result<(), ServiceError> {
        let state = self.guard();
        if state.host.is_none() {
            return Err(ServiceError::HostUnset);
        }
        if let Some(err) = &state.host_fault {
            return Err(err.clone());
        }
        if request.control.len() != CONTROL_BYTES {
            return Err(ServiceError::BadControl);
        }
        Ok(())
    }

    fn guard(&self) -> MutexGuard<'_, State> {
        state::lock(&self.shared)
    }
}

impl Drop for ShaderService {
    fn drop(&mut self) {
        let worker = {
            let mut state = self.guard();
            state.shutdown = true;
            state.queue.clear();
            self.shared.work.notify_all();
            state.worker.take()
        };
        if let Some(worker) = worker {
            let _ = worker.join();
        }
    }
}
