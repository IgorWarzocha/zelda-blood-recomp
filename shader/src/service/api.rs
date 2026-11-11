//! Public shader service.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::lowerer::Lowerer;

use super::error::{AsyncLookup, ServiceCounts, ServiceError, ServicePaths};
use super::input::resolve_identity;
use super::state::{self, Shared, State};
use crate::identity;
use crate::types::{CONTROL_BYTES, InputId, ShaderRequest, TranslatedShader};

/// Shader service. Host setters are recorded and, when they are not the
/// translator defaults, folded into the cache identity.
pub struct ShaderService {
    pub(super) shared: Arc<Shared>,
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
            state: Mutex::new(State::new(
                identity,
                paths.cache_dir,
                Lowerer::new(paths.translator),
            )),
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
        self.await_shader(request)
    }

    pub fn get_async(&mut self, request: &ShaderRequest<'_>) -> Result<AsyncLookup, ServiceError> {
        self.gate(request)?;
        super::lookup::enqueue(&self.shared, request)
    }

    /// Attach the current request's exact full-Answers recipe when a caller's
    /// own artifact cache bypasses `get`. A cached shader's old token is not it.
    pub fn capture_variant(
        &mut self,
        request: &ShaderRequest<'_>,
    ) -> Result<[u8; 32], ServiceError> {
        self.gate(request)?;
        let mut state = self.guard();
        let (prepared, c1) = super::resolve::prepare_in(&mut state, request)?;
        super::variants::remember(
            &mut state,
            request.control,
            request.code,
            &c1,
            request.answers,
            &prepared,
        )
    }

    pub fn await_shader(
        &mut self,
        request: &ShaderRequest<'_>,
    ) -> Result<TranslatedShader, ServiceError> {
        self.gate(request)?;
        loop {
            let (result, ticket) = super::lookup::enqueue_tracked(&self.shared, request)?;
            if let AsyncLookup::Ready(shader) = result {
                return Ok(shader);
            }
            super::lookup::promote_ticket(&self.shared, ticket)?;
        }
    }

    /// Load by input id. `translate` asks for a miss to be translated from a stored `.in`.
    pub fn load_input(
        &mut self,
        id: InputId,
        translate: bool,
    ) -> Result<Option<TranslatedShader>, ServiceError> {
        let mut state = self.guard();
        if translate && state.host.is_none() {
            return Err(ServiceError::HostUnset);
        }
        let mut result = super::lookup::by_input(&mut state, id)?;
        if state.host.is_some() {
            if let Some(shader) = result.as_mut() {
                if let Some(stored) = super::input::read_input(&state.cache_dir, &id) {
                    let request = ShaderRequest {
                        stage: stored.stage,
                        control: &stored.control,
                        code: &stored.code,
                        c1: &stored.c1,
                        answers: &stored.answers,
                    };
                    let (prepared, c1) = super::resolve::prepare_in(&mut state, &request)?;
                    shader.source_variant = super::variants::remember(
                        &mut state,
                        &stored.control,
                        &stored.code,
                        &c1,
                        &stored.answers,
                        &prepared,
                    )?;
                }
            }
        }
        if result.is_some() || !translate {
            return Ok(result);
        }
        let stored = super::input::read_input(&state.cache_dir, &id);
        drop(state);
        let Some(stored) = stored else {
            return Ok(None);
        };
        let shader = self.get(&ShaderRequest {
            stage: stored.stage,
            control: &stored.control,
            code: &stored.code,
            c1: &stored.c1,
            answers: &stored.answers,
        })?;
        Ok((shader.input_id == id).then_some(shader))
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

    /// Complete source manifest, including all stages and old compiler identities.
    /// These are real captured requests, not every possible variant in the game.
    pub fn known_inputs(&self) -> Result<Vec<InputId>, ServiceError> {
        super::manifest::known_inputs(&self.guard().cache_dir)
    }

    /// Rebuild a portable recipe dependency with today's compiler/host identity.
    /// The returned input id may differ when compiler answer-use analysis changes.
    pub fn prepare_input(&mut self, id: InputId) -> Result<TranslatedShader, ServiceError> {
        super::prewarm::prepare_input(&self.shared, id)
    }

    /// Resolve every dependency, preserving caller order (including aliases).
    /// Missing/corrupt inputs or any translation failure prevent readiness.
    pub fn prepare_inputs(
        &mut self,
        ids: &[InputId],
    ) -> Result<Vec<TranslatedShader>, ServiceError> {
        super::prewarm::prepare_inputs(&self.shared, ids)
    }

    /// Rehydrate exact ordered full-source variants. Never expand an old masked
    /// InputId into invented combinations of independently captured stages.
    pub fn prepare_variants(
        &mut self,
        variants: &[[u8; 32]],
    ) -> Result<Vec<TranslatedShader>, ServiceError> {
        self.guard()
            .required_variants
            .extend(variants.iter().copied());
        super::prewarm::prepare_variants(&self.shared, variants)
    }

    /// Native recipe owners register all validated current exact dependencies
    /// before source preparation/version migration. Those files cannot be pruned.
    pub fn require_variants(&mut self, variants: &[[u8; 32]]) -> Result<(), ServiceError> {
        let mut state = self.guard();
        if state.activity || state.source_manifest_current || variants.contains(&[0; 32]) {
            return Err(ServiceError::PreparationFailed(
                "exact dependency setup after source activity, or zero source token".into(),
            ));
        }
        state.required_variants = variants.iter().copied().collect();
        Ok(())
    }

    /// Finish every known real source dependency, without time/count cutoffs.
    /// Returns unique current artifacts for native graphics/compute preparation;
    /// only the native pipeline owner can report final rendering readiness.
    pub fn prepare_known(&mut self) -> Result<Vec<TranslatedShader>, ServiceError> {
        super::prewarm::run(&self.shared)
    }

    /// Same readiness contract, with visible progress/event pumping owned by
    /// the caller. A failed callback cancels preparation, never reports ready.
    pub fn prepare_known_with_progress(
        &mut self,
        mut progress: impl FnMut(usize, usize) -> Result<(), ServiceError>,
    ) -> Result<Vec<TranslatedShader>, ServiceError> {
        super::prewarm::run_with_progress(&self.shared, &mut progress)
    }

    /// Release preparation compiler heaps and redundant CPU source/artifact
    /// copies. Returned modules are independently owned; checked disk artifacts
    /// and native GPU objects remain available. Live requests reload on demand.
    pub fn finish_preparation(&mut self) {
        super::translate::stop_workers(&self.shared, false, false);
        let (artifacts, sources, lowerer) = {
            let mut state = self.guard();
            let lowerer = state.lowerer.fork();
            (
                std::mem::take(&mut state.cache),
                std::mem::take(&mut state.rebased_sources),
                std::mem::replace(&mut state.lowerer, lowerer),
            )
        };
        let spirv_bytes: usize = artifacts
            .values()
            .map(|entry| entry.shader.spirv.capacity() * std::mem::size_of::<u32>())
            .sum();
        let source_bytes: usize = sources
            .values()
            .map(|source| source.control.capacity() + source.code.capacity())
            .sum();
        if !artifacts.is_empty() || !sources.is_empty() {
            eprintln!(
                "shader: preparation CPU copies released artifacts={} spirv_bytes={spirv_bytes} rebased_sources={} source_bytes={source_bytes}; reflection also released, checked disk artifacts/native GPU objects retained",
                artifacts.len(),
                sources.len(),
            );
        }
        // Drop potentially large owned vectors and the synchronous compiler
        // outside the service mutex. Keep small use/variant identity indexes.
        drop((artifacts, sources, lowerer));
    }

    /// Compile independent live stages together, preserving exact request order.
    pub fn get_many(
        &mut self,
        requests: &[ShaderRequest<'_>],
    ) -> Result<Vec<TranslatedShader>, ServiceError> {
        for request in requests {
            self.gate(request)?;
        }
        let jobs = requests
            .iter()
            .map(|r| {
                super::preparation::Dependency::Request(ShaderRequest {
                    stage: r.stage,
                    control: r.control,
                    code: r.code,
                    c1: r.c1,
                    answers: r.answers,
                })
            })
            .collect();
        super::preparation::run(&self.shared, jobs, false, &mut |_, _| Ok(()))
    }

    /// Compatibility entry point for callers migrating to `prepare_known`.
    pub fn prewarm(&mut self) -> Result<Vec<TranslatedShader>, ServiceError> {
        self.prepare_known()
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
        super::translate::stop_workers(&self.shared, true, true);
    }
}
